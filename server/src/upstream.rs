use crate::{
    compat::{datetime, sha256, WallClock},
    error::{Error, Result},
    settings::Settings,
};
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Clone)]
pub struct Probe {
    pub state: String,
    pub endpoint: String,
    pub status: Option<u16>,
    pub message: String,
    pub retryable: bool,
    pub checked_at: String,
}
impl Probe {
    fn new(
        clock: &WallClock,
        state: &str,
        endpoint: &str,
        status: Option<u16>,
        message: &str,
        retryable: bool,
    ) -> Self {
        Self {
            state: state.into(),
            endpoint: endpoint.into(),
            status,
            message: message.into(),
            retryable,
            checked_at: datetime(clock()),
        }
    }
    pub fn reply(&self) -> sub2ops_protocol::dto::ConnectionReply {
        sub2ops_protocol::dto::ConnectionReply {
            state: self.state.clone(),
            endpoint: self.endpoint.clone(),
            http_status: self.status,
            message: self.message.clone(),
            retryable: self.retryable,
            checked_at: Some(self.checked_at.clone()),
        }
    }
    pub fn public(&self) -> Value {
        json!(self.reply())
    }
    pub fn error(&self) -> Error {
        Error::new(
            if self.state == "auth_rejected" {
                401
            } else {
                502
            },
            json!({"code":self.state,"message":self.message,"connection":self.public()}),
        )
    }
}

const PROBE_CONNECT_TIMEOUT: Duration = Duration::from_millis(1500);
const FALLBACK_PUBLIC_TTL: Duration = Duration::from_secs(15);
const VERIFIED_AUTH_TTL: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct VerifiedAuth {
    key_sha256: String,
    connection_stamp: Option<crate::store::FileStamp>,
    signature: String,
    verified_at: Instant,
}

type CandidatePairs = Vec<(String, String)>;
type CachedCandidates = Option<(Option<crate::store::FileStamp>, CandidatePairs)>;

struct Cache {
    active: Option<String>,
    status: Probe,
    auth: Option<(String, Instant)>,
    failure: Option<(String, Probe, u32, Instant)>,
    completed_probe: Option<(String, Probe, Instant)>,
    candidates: CachedCandidates,
    prefer_public: Option<(Option<crate::store::FileStamp>, Instant)>,
}

impl Cache {
    fn cached(&self, signature: &str) -> Option<Result<Probe>> {
        if self.status.state == "ok"
            && self
                .auth
                .as_ref()
                .is_some_and(|(digest, until)| digest == signature && *until > Instant::now())
        {
            return Some(Ok(self.status.clone()));
        }
        self.failure
            .as_ref()
            .and_then(|(digest, result, _, until)| {
                (digest == signature && *until > Instant::now()).then(|| Err(result.error()))
            })
    }
}

#[derive(Clone)]
pub struct Upstream {
    clock: WallClock,
    settings: Arc<Settings>,
    cache: Arc<Mutex<Cache>>,
    probe_lock: Arc<tokio::sync::Mutex<()>>,
    probe_client: reqwest::Client,
    pub client: reqwest::Client,
}

impl Upstream {
    pub fn new(settings: Arc<Settings>) -> Result<Self> {
        Self::with_clock(settings, Arc::new(chrono::Utc::now))
    }
    pub(crate) fn with_clock(settings: Arc<Settings>, clock: WallClock) -> Result<Self> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        let probe_client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .tcp_nodelay(true)
            .connect_timeout(PROBE_CONNECT_TIMEOUT)
            .build()?;
        Ok(Self {
            clock: clock.clone(),
            settings,
            client,
            probe_client,
            probe_lock: Arc::new(tokio::sync::Mutex::new(())),
            cache: Arc::new(Mutex::new(Cache {
                active: None,
                auth: None,
                failure: None,
                completed_probe: None,
                candidates: None,
                prefer_public: None,
                status: Probe::new(
                    &clock,
                    "network_unreachable",
                    "none",
                    None,
                    "尚未检查上游",
                    false,
                ),
            })),
        })
    }

    fn connection_stamp(&self) -> std::result::Result<Option<crate::store::FileStamp>, ()> {
        match std::fs::metadata(&self.settings.connection_path) {
            Ok(metadata) => Ok(Some(crate::store::FileStamp::from(&metadata))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(()),
        }
    }

    fn candidates_with_stamp(
        &self,
    ) -> (
        Option<Option<crate::store::FileStamp>>,
        Vec<(String, String)>,
    ) {
        let Ok(stamp) = crate::store::blocking_file_io(|| self.connection_stamp()) else {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.candidates = None;
            cache.prefer_public = None;
            return (None, vec![]);
        };
        if let Some((cached_stamp, pairs)) = &self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .candidates
        {
            if *cached_stamp == stamp {
                return (Some(stamp), pairs.clone());
            }
        }
        let Ok(config) = crate::store::blocking_file_io(|| self.settings.connection_config())
        else {
            return (Some(stamp), vec![]);
        };
        let mut values = Vec::new();
        for (kind, key) in [("verify", "verify_base_url"), ("public", "base_url")] {
            let value = config[key].as_str().unwrap_or("");
            if !value.is_empty() && !values.iter().any(|(_, v)| v == value) {
                values.push((kind.to_owned(), value.to_owned()));
            }
        }
        if crate::store::blocking_file_io(|| self.connection_stamp()) == Ok(stamp.clone()) {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if cache
                .prefer_public
                .as_ref()
                .is_some_and(|(prev_stamp, _)| *prev_stamp != stamp)
            {
                cache.prefer_public = None;
            }
            cache.candidates = Some((stamp.clone(), values.clone()));
            return (Some(stamp), values);
        }
        (None, values)
    }

    fn candidates(&self) -> Vec<(String, String)> {
        self.candidates_with_stamp().1
    }

    pub fn active_url(&self) -> String {
        let values = self.candidates();
        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(active) = &cache.active {
            if values.iter().any(|(_, v)| v == active) {
                return active.clone();
            }
        }
        values.first().map(|(_, v)| v.clone()).unwrap_or_default()
    }
    pub fn connection(&self) -> sub2ops_protocol::dto::ConnectionReply {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status
            .reply()
    }
    pub fn invalidate(&self) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.active = None;
        cache.auth = None;
        cache.failure = None;
        cache.completed_probe = None;
        cache.candidates = None;
        cache.prefer_public = None;
    }

    async fn probe(&self, endpoint: &str, base: &str, key: &str) -> Probe {
        let request = self
            .probe_client
            .get(format!("{base}/api/v1/admin/groups/all"))
            .header("x-api-key", key)
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(5));
        let response = request.send().await;
        let Ok(response) = response else {
            return Probe::new(
                &self.clock,
                "network_unreachable",
                endpoint,
                None,
                "无法连接 Sub2API 上游",
                true,
            );
        };
        let status = response.status().as_u16();
        match status {
            401 | 403 => {
                return Probe::new(
                    &self.clock,
                    "auth_rejected",
                    endpoint,
                    Some(status),
                    "管理员 API Key 被上游拒绝，请重新连接",
                    false,
                )
            }
            404 => {
                return Probe::new(
                    &self.clock,
                    "route_not_found",
                    endpoint,
                    Some(status),
                    "Sub2API 管理接口路径不存在",
                    true,
                )
            }
            200..=299 => (),
            _ => {
                return Probe::new(
                    &self.clock,
                    "upstream_error",
                    endpoint,
                    Some(status),
                    &format!("Sub2API 返回 HTTP {status}"),
                    status >= 500,
                )
            }
        }
        enum GroupsProbeShape {
            Ok,
            NonZeroCode,
            Mismatch,
        }

        struct JsonArrayFlag(bool);

        impl<'de> serde::Deserialize<'de> for JsonArrayFlag {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                struct Vis;
                impl<'de> serde::de::Visitor<'de> for Vis {
                    type Value = JsonArrayFlag;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("any JSON value")
                    }
                    fn visit_bool<E>(self, _: bool) -> std::result::Result<Self::Value, E> {
                        Ok(JsonArrayFlag(false))
                    }
                    fn visit_i64<E>(self, _: i64) -> std::result::Result<Self::Value, E> {
                        Ok(JsonArrayFlag(false))
                    }
                    fn visit_u64<E>(self, _: u64) -> std::result::Result<Self::Value, E> {
                        Ok(JsonArrayFlag(false))
                    }
                    fn visit_f64<E>(self, _: f64) -> std::result::Result<Self::Value, E> {
                        Ok(JsonArrayFlag(false))
                    }
                    fn visit_str<E>(self, _: &str) -> std::result::Result<Self::Value, E> {
                        Ok(JsonArrayFlag(false))
                    }
                    fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
                        Ok(JsonArrayFlag(false))
                    }
                    fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                        Ok(JsonArrayFlag(false))
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(
                        self,
                        mut seq: A,
                    ) -> std::result::Result<Self::Value, A::Error> {
                        while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                        Ok(JsonArrayFlag(true))
                    }
                    fn visit_map<A: serde::de::MapAccess<'de>>(
                        self,
                        mut map: A,
                    ) -> std::result::Result<Self::Value, A::Error> {
                        while map
                            .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                            .is_some()
                        {}
                        Ok(JsonArrayFlag(false))
                    }
                }
                deserializer.deserialize_any(Vis)
            }
        }

        impl<'de> serde::Deserialize<'de> for GroupsProbeShape {
            fn deserialize<D: serde::Deserializer<'de>>(
                deserializer: D,
            ) -> std::result::Result<Self, D::Error> {
                struct Vis;
                impl<'de> serde::de::Visitor<'de> for Vis {
                    type Value = GroupsProbeShape;
                    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                        f.write_str("JSON array or envelope object")
                    }
                    fn visit_bool<E>(self, _: bool) -> std::result::Result<Self::Value, E> {
                        Ok(GroupsProbeShape::Mismatch)
                    }
                    fn visit_i64<E>(self, _: i64) -> std::result::Result<Self::Value, E> {
                        Ok(GroupsProbeShape::Mismatch)
                    }
                    fn visit_u64<E>(self, _: u64) -> std::result::Result<Self::Value, E> {
                        Ok(GroupsProbeShape::Mismatch)
                    }
                    fn visit_f64<E>(self, _: f64) -> std::result::Result<Self::Value, E> {
                        Ok(GroupsProbeShape::Mismatch)
                    }
                    fn visit_str<E>(self, _: &str) -> std::result::Result<Self::Value, E> {
                        Ok(GroupsProbeShape::Mismatch)
                    }
                    fn visit_none<E>(self) -> std::result::Result<Self::Value, E> {
                        Ok(GroupsProbeShape::Mismatch)
                    }
                    fn visit_unit<E>(self) -> std::result::Result<Self::Value, E> {
                        Ok(GroupsProbeShape::Mismatch)
                    }
                    fn visit_seq<A: serde::de::SeqAccess<'de>>(
                        self,
                        mut seq: A,
                    ) -> std::result::Result<Self::Value, A::Error> {
                        while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                        Ok(GroupsProbeShape::Ok)
                    }
                    fn visit_map<A: serde::de::MapAccess<'de>>(
                        self,
                        mut map: A,
                    ) -> std::result::Result<Self::Value, A::Error> {
                        let mut code: Option<Value> = None;
                        let mut data_is_array = false;
                        while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                            match key.as_ref() {
                                "code" => code = Some(map.next_value::<Value>()?),
                                "data" => data_is_array = map.next_value::<JsonArrayFlag>()?.0,
                                _ => {
                                    map.next_value::<serde::de::IgnoredAny>()?;
                                }
                            }
                        }
                        if code
                            .as_ref()
                            .and_then(Value::as_i64)
                            .is_some_and(|v| v != 0)
                        {
                            Ok(GroupsProbeShape::NonZeroCode)
                        } else if code.as_ref().and_then(Value::as_i64) == Some(0) && data_is_array
                        {
                            Ok(GroupsProbeShape::Ok)
                        } else {
                            Ok(GroupsProbeShape::Mismatch)
                        }
                    }
                }
                deserializer.deserialize_any(Vis)
            }
        }

        let shape = read_limited(response, 2_000_000)
            .await
            .and_then(|v| serde_json::from_slice::<GroupsProbeShape>(&v).map_err(Into::into));
        let Ok(shape) = shape else {
            return Probe::new(
                &self.clock,
                "protocol_mismatch",
                endpoint,
                Some(status),
                "Sub2API 返回内容不是有效 JSON",
                false,
            );
        };
        match shape {
            GroupsProbeShape::NonZeroCode => {
                return Probe::new(
                    &self.clock,
                    "upstream_error",
                    endpoint,
                    Some(status),
                    "Sub2API 管理接口返回错误",
                    false,
                );
            }
            GroupsProbeShape::Mismatch => {
                return Probe::new(
                    &self.clock,
                    "protocol_mismatch",
                    endpoint,
                    Some(status),
                    "Sub2API 管理响应结构不兼容",
                    false,
                );
            }
            GroupsProbeShape::Ok => {}
        }
        Probe::new(
            &self.clock,
            "ok",
            endpoint,
            Some(status),
            "Sub2API 管理权限已验证",
            false,
        )
    }

    fn validate_key_format(&self, key: &str) -> Result<()> {
        if key.is_empty() || key.chars().count() > 4096 || key.chars().any(|c| (c as u32) < 33) {
            let result = Probe::new(
                &self.clock,
                "auth_rejected",
                "none",
                Some(401),
                "管理员 API Key 无效",
                false,
            );
            // Isolate empty/malformed key probes so they never evict a valid
            // admin session cache or poison global /connection-status.
            return Err(result.error());
        }
        Ok(())
    }

    pub async fn authenticate(&self, key: &str, fresh: bool) -> Result<Probe> {
        self.authenticate_with_token(key, fresh)
            .await
            .map(|(probe, _)| probe)
    }

    pub async fn authenticate_verified(
        &self,
        key: &str,
        verified: Option<&VerifiedAuth>,
    ) -> Result<Probe> {
        self.validate_key_format(key)?;
        if let Some(token) = verified {
            if Instant::now().saturating_duration_since(token.verified_at) <= VERIFIED_AUTH_TTL
                && token.key_sha256 == sha256(key)
            {
                let (stamp_ok, candidates) = self.candidates_with_stamp();
                if stamp_ok == Some(token.connection_stamp.clone()) {
                    let signature = sha256(format!(
                        "{}\0{key}",
                        candidates
                            .iter()
                            .map(|(_, v)| v.as_str())
                            .collect::<Vec<_>>()
                            .join("\0")
                    ));
                    if token.signature == signature {
                        let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                        if cache.status.state == "ok"
                            && cache.auth.as_ref().is_some_and(|(digest, until)| {
                                digest == &signature && *until > Instant::now()
                            })
                        {
                            return Ok(cache.status.clone());
                        }
                    }
                }
            }
        }
        self.authenticate(key, true).await
    }

    pub async fn authenticate_with_token(
        &self,
        key: &str,
        fresh: bool,
    ) -> Result<(Probe, Option<VerifiedAuth>)> {
        let requested = Instant::now();
        self.validate_key_format(key)?;
        let (stamp_ok, candidates) = self.candidates_with_stamp();
        let signature = sha256(format!(
            "{}\0{key}",
            candidates
                .iter()
                .map(|(_, v)| v.as_str())
                .collect::<Vec<_>>()
                .join("\0")
        ));
        // Cached reads must not wait behind a slow, fresh write authorization.
        if !fresh {
            if let Some(result) = self
                .cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .cached(&signature)
            {
                return result.map(|probe| (probe, None));
            }
        }
        let _guard = self.probe_lock.lock().await;
        {
            let cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            // Only a probe completed after this request began can authorize a
            // fresh caller. Sequential writes still perform a fresh check.
            if let Some((digest, result, completed)) = &cache.completed_probe {
                if digest == &signature && *completed >= requested {
                    return if result.state == "ok" {
                        let token = if fresh
                            && Instant::now().saturating_duration_since(*completed)
                                <= VERIFIED_AUTH_TTL
                        {
                            stamp_ok.clone().map(|connection_stamp| VerifiedAuth {
                                key_sha256: sha256(key),
                                connection_stamp,
                                signature: signature.clone(),
                                verified_at: *completed,
                            })
                        } else {
                            None
                        };
                        Ok((result.clone(), token))
                    } else {
                        Err(result.error())
                    };
                }
            }
            if !fresh {
                if let Some(result) = cache.cached(&signature) {
                    return result.map(|probe| (probe, None));
                }
            }
        }
        if candidates.is_empty() {
            let result = Probe::new(
                &self.clock,
                "network_unreachable",
                "none",
                None,
                "未配置 Sub2API 服务地址",
                false,
            );
            self.cache.lock().unwrap_or_else(|e| e.into_inner()).status = result.clone();
            return Err(result.error());
        }
        let using_prefer_public = candidates.len() == 2
            && stamp_ok.as_ref().is_some_and(|stamp| {
                self.cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .prefer_public
                    .as_ref()
                    .is_some_and(|(pref_stamp, until)| {
                        pref_stamp == stamp && *until > Instant::now()
                    })
            });
        let mut ordered = candidates;
        if using_prefer_public {
            ordered.reverse();
        }
        let mut last = Probe::new(
            &self.clock,
            "network_unreachable",
            &ordered[0].0,
            None,
            "无法连接 Sub2API 上游",
            true,
        );
        for (idx, (endpoint, base)) in ordered.into_iter().enumerate() {
            last = self.probe(&endpoint, &base, key).await;
            if last.state == "ok" {
                let completed_at = Instant::now();
                let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
                cache.active = Some(base);
                cache.status = last.clone();
                cache.auth = Some((signature.clone(), completed_at + Duration::from_secs(15)));
                cache.completed_probe = Some((signature.clone(), last.clone(), completed_at));
                cache.failure = None;
                if !using_prefer_public && idx == 1 && endpoint == "public" {
                    if let Some(stamp) = &stamp_ok {
                        cache.prefer_public =
                            Some((stamp.clone(), completed_at + FALLBACK_PUBLIC_TTL));
                    }
                } else if endpoint == "verify" {
                    cache.prefer_public = None;
                }
                let token = if fresh {
                    stamp_ok.map(|connection_stamp| VerifiedAuth {
                        key_sha256: sha256(key),
                        connection_stamp,
                        signature,
                        verified_at: completed_at,
                    })
                } else {
                    None
                };
                return Ok((last, token));
            }
            if !matches!(
                last.state.as_str(),
                "network_unreachable" | "route_not_found"
            ) {
                break;
            }
        }
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let preserve_valid_admin = last.state == "auth_rejected"
            && cache
                .auth
                .as_ref()
                .is_some_and(|(digest, until)| digest != &signature && *until > Instant::now());
        if !preserve_valid_admin {
            cache.status = last.clone();
            cache.auth = None;
            cache.prefer_public = None;
            cache.completed_probe = Some((signature.clone(), last.clone(), Instant::now()));
        }
        cache.failure = if last.retryable {
            let count = cache
                .failure
                .as_ref()
                .filter(|(digest, _, _, _)| digest == &signature)
                .map(|(_, _, count, _)| count.saturating_add(1))
                .unwrap_or(1);
            let until =
                Instant::now() + Duration::from_secs((5 * 2u64.pow((count - 1).min(4))).min(60));
            Some((signature, last.clone(), count, until))
        } else {
            None
        };
        Err(last.error())
    }

    /// One dispatch only. Failover is an authentication decision and never a
    /// retry of an uncertain business write.
    pub async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        key: &str,
        body: Option<Value>,
        timeout: Duration,
    ) -> Result<reqwest::Response> {
        let base = self.active_url();
        if base.is_empty() {
            return Err(Error::new(502, "未配置 Sub2API 服务地址"));
        }
        let mut request = self
            .client
            .request(method, format!("{base}{path}"))
            .header("x-api-key", key)
            .header("Accept", "application/json")
            .timeout(timeout);
        if let Some(body) = body {
            request = request.json(&body);
        }
        Ok(request.send().await?)
    }
}

pub async fn read_limited(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if body.len() + chunk.len() > limit {
            return Err(Error::new(502, "上游响应超过限制"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

impl crate::runtime::Runtime {
    pub(crate) async fn authenticate_with_token(
        &self,
        key: &str,
        fresh: bool,
    ) -> Result<Option<VerifiedAuth>> {
        if self.actions.supervisor.is_stopping() {
            return Err(Error::new(503, "服务正在停止"));
        }
        let (_, token) = self.upstream.authenticate_with_token(key, fresh).await?;
        self.actions.queries.oauth.save_admin_token(key)?;
        Ok(token)
    }
}
