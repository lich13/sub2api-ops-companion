//! Read-only API Key billing protocols ported from lich13-switch.
//! Credentials stay on the server; display evidence never changes scheduling.
use crate::{
    compat::{config_revision, integer, string as text_value},
    error::{Error, Result},
    store::{valid_object, Store},
};
use ::settlement::{
    key_requests::{self, KeyRequests},
    upstream::site,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::{watch, Semaphore};
const LIMIT: usize = 2_000_000;
/// Limited per site together with `/api/log/token`; see `KeyRequests`.
const KEY_ENDPOINT: &str = "/api/usage/token/";
/// A key's automatic interval (seconds) for each key in use at its site.
const KEY_INTERVAL: u64 = 200;
/// How long the unit conversion of a site is kept (seconds).
const UNITS_TTL: u64 = 6 * 3600;
/// Quota as new-api counts it, before the site's conversion.
const RAW_UNIT: &str = "额度单位";
fn unix(clock: &crate::compat::WallClock) -> u64 {
    (clock)().timestamp().max(0) as u64
}
#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct Plan {
    pub name: String,
    pub remaining: Option<f64>,
    pub used: Option<f64>,
    pub total: Option<f64>,
    pub unit: String,
    pub unlimited: bool,
    pub reset_at: Option<String>,
}
#[derive(Clone, Serialize, PartialEq)]
pub(crate) struct Subscription {
    name: Option<String>,
    status: Option<String>,
    expires_at: Option<String>,
    active: Option<bool>,
    plans: Vec<Plan>,
}
#[derive(Clone, Serialize, Default)]
pub(crate) struct Usage {
    pub requests: Option<f64>,
    pub tokens: Option<f64>,
    pub cost: Option<f64>,
}
#[derive(Clone, Serialize)]
pub(crate) struct QuotaView {
    #[serde(skip_serializing)]
    pub version: String,
    pub state: String,
    pub source: Option<String>,
    pub checked_at: Option<u64>,
    pub success_at: Option<u64>,
    /// When the key's own quota was read; it is asked for less often than the rest.
    pub key_success_at: Option<u64>,
    pub retry_at: Option<u64>,
    pub next_refresh_at: Option<u64>,
    pub stale: bool,
    pub error: Option<String>,
    pub key_status: Option<String>,
    pub plans: Vec<Plan>,
    pub subscriptions: Vec<Subscription>,
    pub expires_at: Option<String>,
    pub expires_at_unix: Option<i64>,
    pub today: Option<Usage>,
    pub total_usage: Option<Usage>,
}
impl QuotaView {
    fn empty(version: &str) -> Self {
        Self {
            version: version.into(),
            state: "idle".into(),
            source: None,
            checked_at: None,
            success_at: None,
            key_success_at: None,
            retry_at: None,
            next_refresh_at: None,
            stale: false,
            error: None,
            key_status: None,
            plans: vec![],
            subscriptions: vec![],
            expires_at: None,
            expires_at_unix: None,
            today: None,
            total_usage: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtocolKind {
    Sub2Api,
    NewApi,
}

/// The result of one query.
#[derive(Clone)]
struct Outcome {
    view: QuotaView,
    /// An automatic query left the key's quota for later.
    key_skipped: bool,
}

struct Flight {
    claimed_http: Arc<AtomicBool>,
    has_manual_worker: bool,
    workers: Arc<AtomicUsize>,
    tx: Arc<watch::Sender<Option<Outcome>>>,
    rx: watch::Receiver<Option<Outcome>>,
}

struct Entry {
    view: QuotaView,
    flight: Option<Flight>,
    key: Option<KeyId>,
    /// The key counts as in use until then: accounts nobody asks about drop out.
    active_until: u64,
}
impl Entry {
    fn new(input: &Query) -> Self {
        Self {
            view: QuotaView::empty(&input.version),
            flight: None,
            key: input.key.clone(),
            active_until: 0,
        }
    }
}

/// One API key at one address; the accounts that use it share what it reports.
#[derive(Clone, PartialEq, Eq, Hash)]
struct KeyId {
    site: String,
    url: String,
    token: String,
}
#[derive(Default)]
struct KeyState {
    sent_at: Option<u64>,
    answered: Option<Instant>,
    info: KeyInfo,
}
#[derive(Clone, Default)]
struct KeyInfo {
    /// The last quota read, in the site's own units, and when.
    reading: Option<(Data, u64)>,
    /// Why the last request brought none. A 429 says nothing about the key.
    failure: Option<KeyFailure>,
}
impl KeyInfo {
    /// What a query shows that did not get to ask: a connection that failed earlier
    /// has been reported, and says nothing against the last reading.
    fn without_request(&self) -> Self {
        let mut info = self.clone();
        if info.reading.is_some() && matches!(info.failure, Some(KeyFailure::Failed(_))) {
            info.failure = None;
        }
        info
    }
}
#[derive(Clone)]
enum KeyFailure {
    Refused { status: u16, denied: bool },
    Failed(Failure),
}
#[derive(Clone, Default)]
struct SiteUnits {
    units: Option<(Units, u64)>,
    failure: Option<Failure>,
}

struct Shared {
    entries: Mutex<HashMap<String, Entry>>,
    /// Each state is locked while its request runs, so accounts never ask twice.
    keys: Mutex<HashMap<KeyId, Arc<tokio::sync::Mutex<KeyState>>>>,
    /// By `/api/status` address.
    units: Mutex<HashMap<String, SiteUnits>>,
    protocols: Mutex<HashMap<(String, bool), ProtocolKind>>,
    auto_permits: Semaphore,
    manual_permits: Semaphore,
    key_requests: Arc<KeyRequests>,
}
#[derive(Clone)]
pub struct Service {
    pub(crate) clock: crate::compat::WallClock,
    shared: Arc<Shared>,
    config: Store,
    client: reqwest::Client,
    tasks: crate::tasks::Tasks,
}
#[derive(Clone)]
pub struct Query {
    clock: crate::compat::WallClock,
    pub id: String,
    pub version: String,
    pub base: String,
    pub token: String,
    pub quota_access_token: Option<String>,
    key: Option<KeyId>,
    client: reqwest::Client,
    shared: Arc<Shared>,
}
fn seconds(raw: &Value) -> Result<u64> {
    raw["seconds"]
        .as_u64()
        .filter(|n| *n == 0 || (10..=86400).contains(n))
        .ok_or_else(|| Error::new(503, "余额刷新配置无效"))
}
fn token(raw: &Value, id: i64) -> Result<Option<String>> {
    match raw["accounts"].get(id.to_string()) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value))
            if !value.is_empty()
                && value.len() <= 8192
                && value.bytes().all(|b| b.is_ascii_graphic()) =>
        {
            Ok(Some(value.clone()))
        }
        _ => Err(Error::new(503, "余额查询凭据配置无效")),
    }
}
/// The credentials an API Key account calls upstream with: a child account
/// (`parent_account_id` column or `extra.parent_account_id`) uses its parent's.
/// Returns the declared parent ID with the effective credentials.
pub(crate) fn effective_credentials(row: &Value) -> Result<(Option<i64>, &Value)> {
    let parent =
        integer(&row["parent_account_id"]).or_else(|| integer(&row["extra"]["parent_account_id"]));
    if parent.is_some() && row["effective_parent_id"].is_null() {
        return Err(Error::new(409, "父账号不可用，请检查账号配置"));
    }
    Ok((
        parent,
        if parent.is_some() {
            &row["parent_credentials"]
        } else {
            &row["credentials"]
        },
    ))
}
/// Base URL (without trailing slashes) and key of effective credentials.
pub(crate) fn upstream(credentials: &Value) -> (String, String) {
    (
        text_value(&credentials["base_url"])
            .trim_end_matches('/')
            .to_owned(),
        text_value(&credentials["api_key"]).to_owned(),
    )
}
pub fn settings_request(value: &Value, account: bool) -> Result<()> {
    use sub2ops_protocol::messages::{AccountQuotaBody, GlobalQuotaBody};
    if account {
        let body: AccountQuotaBody =
            serde::Deserialize::deserialize(value).map_err(|_| Error::invalid())?;
        if body.expected_revision.chars().count() != 64
            || value.get("access_token").is_some_and(Value::is_null)
        {
            return Err(Error::invalid());
        }
        if let Some(v) = body.access_token {
            if v.len() > 8192 || !v.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(Error::new(422, "账户访问令牌格式无效"));
            }
        }
    } else {
        let body: GlobalQuotaBody =
            serde::Deserialize::deserialize(value).map_err(|_| Error::invalid())?;
        if body.expected_revision.chars().count() != 64 {
            return Err(Error::invalid());
        }
        if body.seconds != 0 && !(10..=86400).contains(&body.seconds) {
            return Err(Error::new(422, "余额刷新间隔需为 10–86400 秒，或 0 关闭"));
        }
    }
    Ok(())
}
impl Service {
    pub fn new(path: PathBuf) -> Result<Self> {
        let service = Self {
            clock: Arc::new(chrono::Utc::now),
            shared: Arc::new(Shared {
                entries: Mutex::new(HashMap::new()),
                keys: Mutex::new(HashMap::new()),
                units: Mutex::new(HashMap::new()),
                protocols: Mutex::new(HashMap::new()),
                auto_permits: Semaphore::new(3),
                manual_permits: Semaphore::new(6),
                key_requests: Default::default(),
            }),
            config: Store::new(path, json!({"seconds":60,"accounts":{}}), valid_object),
            tasks: crate::tasks::Tasks::default(),
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .build()?,
        };
        service.settings()?;
        Ok(service)
    }
    pub(crate) fn supervise(&mut self, supervisor: crate::supervision::Supervisor) {
        self.tasks = crate::tasks::Tasks::supervised(supervisor);
    }
    /// Requests to the key endpoints per site, counted together with settlement's.
    pub(crate) fn key_requests(&self) -> Arc<KeyRequests> {
        self.shared.key_requests.clone()
    }
    pub async fn close(&self) {
        self.shared.auto_permits.close();
        self.shared.manual_permits.close();
        self.tasks.close(0).await;
        self.shared
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.shared
            .keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.shared
            .units
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.shared
            .protocols
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
    pub fn forget(&self, id: i64) {
        self.shared
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id.to_string());
    }
    pub fn remove_account_settings(&self, id: i64) -> Result<()> {
        let key = id.to_string();
        if self
            .config
            .read_shared()?
            .get("accounts")
            .and_then(Value::as_object)
            .is_none_or(|accounts| !accounts.contains_key(&key))
        {
            return Ok(());
        }
        self.config.transaction(|raw| {
            if let Some(accounts) = raw["accounts"].as_object_mut() {
                accounts.remove(&key);
            }
            Ok(())
        })
    }
    /// Accounts that have a saved quota access token.
    pub(crate) fn configured_account_ids(&self) -> Result<Vec<i64>> {
        Ok(self
            .config
            .read_shared()?
            .get("accounts")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(id, _)| id.parse().ok())
            .collect())
    }
    pub(crate) fn remove_deleted_accounts(&self, deleted_ids: &BTreeSet<i64>) -> Result<()> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let keys: Vec<String> = deleted_ids.iter().map(i64::to_string).collect();
        {
            let mut entries = self
                .shared
                .entries
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for key in &keys {
                entries.remove(key);
            }
        }
        let has_saved = self
            .config
            .read_shared()?
            .get("accounts")
            .and_then(Value::as_object)
            .is_some_and(|accounts| keys.iter().any(|k| accounts.contains_key(k)));
        if !has_saved {
            return Ok(());
        }
        self.config.transaction(|raw| {
            if let Some(accounts) = raw["accounts"].as_object_mut() {
                for key in &keys {
                    accounts.remove(key);
                }
            }
            Ok(())
        })
    }
    pub(crate) fn retain_accounts(&self, rows: &[Value]) {
        let ids: std::collections::HashSet<String> = rows
            .iter()
            .filter_map(|row| row["id"].as_i64().map(|id| id.to_string()))
            .collect();
        self.shared
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, _| ids.contains(id));
    }
    pub fn settings(&self) -> Result<Value> {
        let raw = self.config.read_shared()?;
        let seconds = seconds(&raw)?;
        if !raw["accounts"].is_object() {
            return Err(Error::new(503, "余额查询配置无效"));
        }
        Ok(json!(sub2ops_protocol::messages::GlobalQuotaReply {
            seconds: seconds as i64,
            revision: config_revision(&json!(seconds))
        }))
    }
    pub(crate) fn account_settings(&self, id: i64) -> Result<Value> {
        let token = token(self.config.read_shared()?.as_ref(), id)?;
        Ok(json!(sub2ops_protocol::messages::AccountQuotaReply {
            account_id: id,
            has_access_token: token.is_some(),
            revision: config_revision(&json!([id, token]))
        }))
    }
    pub fn account_access_token(&self, id: i64) -> Result<Value> {
        let value = token(self.config.read_shared()?.as_ref(), id)?
            .ok_or_else(|| Error::new(404, "尚未配置账户访问令牌"))?;
        Ok(json!(sub2ops_protocol::dto::AccountTokenReply {
            account_id: id,
            access_token: value
        }))
    }
    /// Saved account access tokens, all read from one snapshot of the config.
    pub(crate) fn access_tokens(&self) -> Result<impl Fn(i64) -> Result<Option<String>>> {
        let raw = self.config.read_shared()?;
        if !raw["accounts"].is_object() {
            return Err(Error::new(503, "余额查询配置无效"));
        }
        Ok(move |id| token(&raw, id))
    }

    pub(crate) fn save_settings_validated(&self, value: &Value, id: Option<i64>) -> Result<Value> {
        let changed = self.config.transaction(|raw| {
            let revision = if let Some(id) = id {
                config_revision(&json!([id, token(raw, id)?]))
            } else {
                config_revision(&json!(seconds(raw)?))
            };
            if value["expected_revision"] != revision {
                return Err(Error::new(409, "余额设置已变化，请重新读取后保存"));
            }
            if let Some(id) = id {
                if let Some(value) = value.get("access_token") {
                    let accounts = raw["accounts"]
                        .as_object_mut()
                        .ok_or_else(|| Error::new(503, "余额查询配置无效"))?;
                    if value == "" {
                        accounts.remove(&id.to_string());
                    } else {
                        accounts.insert(id.to_string(), value.clone());
                    }
                }
            } else {
                raw["seconds"] = value["seconds"].clone();
            }
            Ok(if let Some(id) = id {
                config_revision(&json!([id, token(raw, id)?])) != revision
            } else {
                false
            })
        })?;
        if let Some(id) = id {
            if changed {
                self.shared
                    .entries
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id.to_string());
            }
            self.account_settings(id)
        } else {
            self.settings()
        }
    }
    pub fn input(&self, id: i64, credentials: &Value, owner: &Value) -> Result<Query> {
        let access = token(self.config.read_shared()?.as_ref(), id)?;
        let (base, key) = upstream(credentials);
        let key_id = urls(&base)
            .ok()
            .filter(|_| !key.is_empty())
            .and_then(|(_, url, _)| {
                Some(KeyId {
                    site: site(&url)?,
                    url,
                    token: key.clone(),
                })
            });
        Ok(Query {
            clock: self.clock.clone(),
            id: id.to_string(),
            version: config_revision(&json!([owner, base, key, access])),
            base,
            token: key,
            quota_access_token: access,
            key: key_id,
            client: self.client.clone(),
            shared: self.shared.clone(),
        })
    }
    fn schedule(view: &mut QuotaView, interval: u64) {
        view.next_refresh_at = (interval > 0).then(|| {
            view.checked_at
                .unwrap_or(0)
                .saturating_add(interval)
                .max(view.retry_at.unwrap_or(0))
        });
        view.stale =
            view.success_at.is_some() && (view.state == "error" || view.state == "unsupported");
    }
    pub(crate) fn cached(&self, input: &Query) -> Result<Option<QuotaView>> {
        let interval = self.settings()?["seconds"].as_u64().unwrap();
        let mut entries = self
            .shared
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let Some(e) = entries.get_mut(&input.id) else {
            return Ok(None);
        };
        if e.view.version != input.version {
            *e = Entry::new(input);
            return Ok(None);
        }
        Self::schedule(&mut e.view, interval);
        if e.view.checked_at.is_none() && e.view.state == "idle" {
            return Ok(None);
        }
        Ok(Some(e.view.clone()))
    }
    #[allow(clippy::too_many_arguments)]
    fn spawn_worker(
        &self,
        input: Query,
        previous: QuotaView,
        interval: u64,
        manual: bool,
        claimed_http: Arc<AtomicBool>,
        workers: Arc<AtomicUsize>,
        tx: Arc<watch::Sender<Option<Outcome>>>,
        flight: watch::Receiver<Option<Outcome>>,
    ) -> Result<()> {
        workers.fetch_add(1, Ordering::AcqRel);
        let cleanup_workers = workers.clone();
        let service = self.clone();
        if let Err(error) = self.tasks.spawn(async move {
            let shared = service.shared.clone();
            let id = input.id.clone();
            let _cleanup = crate::supervision::on_drop(move || {
                if cleanup_workers.fetch_sub(1, Ordering::AcqRel) == 1 {
                    if let Some(entry) = shared
                        .entries
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .get_mut(&id)
                    {
                        if entry
                            .flight
                            .as_ref()
                            .is_some_and(|current| current.rx.same_channel(&flight))
                        {
                            entry.flight = None;
                        }
                    }
                }
            });
            let semaphore = if manual {
                &service.shared.manual_permits
            } else {
                &service.shared.auto_permits
            };
            let Ok(_permit) = semaphore.acquire().await else {
                return;
            };
            if service.tasks.is_closed() {
                return;
            }
            if claimed_http
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return;
            }
            let mut key_skipped = false;
            let result = if input.token.is_empty() {
                Err(Failure::new("账号 API Key 未配置"))
            } else {
                fetch(&input, manual, &mut key_skipped).await
            };
            let mut view = previous;
            let now = unix(&service.clock);
            view.checked_at = Some(now);
            view.retry_at = None;
            match result {
                Ok(Some(data)) => {
                    view.source = Some(data.source.into());
                    view.plans = data.plans;
                    view.subscriptions = data.subscriptions;
                    view.key_status = data.key_status;
                    view.expires_at = data.expires_at;
                    view.expires_at_unix = data.expires_at_unix;
                    view.today = data.today;
                    view.total_usage = data.total_usage;
                    view.state = "ok".into();
                    view.error = data.warning;
                    view.success_at = data.read_at.or(view.checked_at);
                    view.key_success_at = data.key_read_at;
                }
                Ok(None) => {
                    view.state = "unsupported".into();
                    view.error = Some("不可查询：未识别 Sub2API 或 New API 额度接口".into());
                }
                Err(error) => {
                    view.state = "error".into();
                    view.error = Some(error.message);
                    view.retry_at = error.retry_at.filter(|at| *at > now);
                }
            }
            Self::schedule(&mut view, interval);
            if let Some(e) = service
                .shared
                .entries
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&input.id)
                .filter(|e| {
                    e.view.version == input.version
                        && e.flight
                            .as_ref()
                            .is_some_and(|current| current.rx.same_channel(&tx.subscribe()))
                })
            {
                e.view = view.clone();
                e.flight = None;
            }
            tx.send_replace(Some(Outcome { view, key_skipped }));
        }) {
            workers.fetch_sub(1, Ordering::AcqRel);
            return Err(error);
        }
        Ok(())
    }
    pub(crate) async fn query(&self, input: Query, force: bool) -> Result<QuotaView> {
        let outcome = self.run(input.clone(), force).await?;
        // A manual query that joined an automatic one still wants the key's quota,
        // unless the site has no room for it or the credentials were replaced meanwhile.
        let current = || {
            let entries = self
                .shared
                .entries
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let entry = entries.get(&input.id);
            entry.is_some_and(|e| e.view.version == input.version)
        };
        let missed = force
            && outcome.key_skipped
            && current()
            && input.key.as_ref().is_some_and(|key| {
                let now = unix(&self.clock);
                let requests = &self.shared.key_requests;
                requests.blocked_until(&key.site, false, now).is_none()
            });
        if missed {
            return Ok(self.run(input, true).await?.view);
        }
        Ok(outcome.view)
    }
    async fn run(&self, input: Query, force: bool) -> Result<Outcome> {
        if self.tasks.is_closed() {
            return Err(Error::new(503, "服务正在停止"));
        }
        let interval = self.settings()?["seconds"].as_u64().unwrap();
        let mut rx = {
            let mut entries = self
                .shared
                .entries
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let e = entries
                .entry(input.id.clone())
                .or_insert_with(|| Entry::new(&input));
            if e.view.version != input.version {
                *e = Entry::new(&input);
            }
            // Clients ask again every interval, give or take half a minute.
            e.active_until = unix(&self.clock) + 2 * interval + 60;
            Self::schedule(&mut e.view, interval);
            if let Some(flight) = &mut e.flight {
                if force
                    && !flight.has_manual_worker
                    && !flight.claimed_http.load(Ordering::Acquire)
                {
                    let previous = e.view.clone();
                    let claimed_http = flight.claimed_http.clone();
                    let workers = flight.workers.clone();
                    let tx = flight.tx.clone();
                    let rx = flight.rx.clone();
                    flight.has_manual_worker = true;
                    if let Err(error) = self.spawn_worker(
                        input,
                        previous,
                        interval,
                        true,
                        claimed_http,
                        workers,
                        tx,
                        rx.clone(),
                    ) {
                        if let Some(f) = &mut e.flight {
                            f.has_manual_worker = false;
                        }
                        return Err(error);
                    }
                    rx
                } else {
                    flight.rx.clone()
                }
            } else if e.view.retry_at.is_some_and(|at| at > unix(&self.clock))
                || (!force
                    && (interval == 0
                        || e.view
                            .next_refresh_at
                            .is_some_and(|at| at > unix(&self.clock))))
            {
                return Ok(Outcome {
                    view: e.view.clone(),
                    key_skipped: false,
                });
            } else {
                let previous = e.view.clone();
                let (tx, rx) = watch::channel(None);
                let tx = Arc::new(tx);
                let claimed_http = Arc::new(AtomicBool::new(false));
                let workers = Arc::new(AtomicUsize::new(0));
                e.flight = Some(Flight {
                    claimed_http: claimed_http.clone(),
                    has_manual_worker: force,
                    workers: workers.clone(),
                    tx: tx.clone(),
                    rx: rx.clone(),
                });
                if let Err(error) = self.spawn_worker(
                    input,
                    previous,
                    interval,
                    force,
                    claimed_http,
                    workers,
                    tx,
                    rx.clone(),
                ) {
                    e.flight = None;
                    return Err(error);
                }
                rx
            }
        };
        loop {
            if let Some(outcome) = rx.borrow().clone() {
                return Ok(outcome);
            }
            rx.changed()
                .await
                .map_err(|_| Error::new(502, "余额查询已中断，请重试"))?;
        }
    }
}
#[derive(Clone)]
struct Failure {
    message: String,
    retry_at: Option<u64>,
    /// The upstream answered 429.
    limited: bool,
}
impl Failure {
    fn new(s: &str) -> Self {
        Self {
            message: s.into(),
            retry_at: None,
            limited: false,
        }
    }
}
struct Reply {
    status: u16,
    body: Option<Value>,
}

/// `endpoint` names the route for the log, without the site or its prefix.
async fn get(
    input: &Query,
    endpoint: &'static str,
    url: String,
    token: Option<&str>,
) -> std::result::Result<Reply, Failure> {
    let request = async {
        let mut req = input
            .client
            .get(url)
            .header("Accept", "application/json")
            .header("Accept-Encoding", "identity")
            .header("User-Agent", concat!("Sub2Ops/", env!("CARGO_PKG_VERSION")));
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        let response = req
            .send()
            .await
            .map_err(|_| Failure::new("额度接口连接失败，请检查网络或证书"))?;
        let status = response.status().as_u16();
        if status == 429 || (status >= 400 && response.headers().contains_key("retry-after")) {
            let limited = status == 429;
            let seconds = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| key_requests::retry_after(v, SystemTime::from((input.clock)())))
                .unwrap_or(if limited && endpoint == KEY_ENDPOINT {
                    key_requests::COOLDOWN
                } else {
                    60
                });
            if limited {
                tracing::warn!(
                    account_id = input.id,
                    endpoint,
                    retry_seconds = seconds,
                    "upstream rate limited"
                );
            }
            return Err(Failure {
                message: if limited {
                    "额度查询被限流"
                } else {
                    "额度服务暂时不可用"
                }
                .into(),
                retry_at: Some(unix(&input.clock).saturating_add(seconds)),
                limited,
            });
        }
        if (300..400).contains(&status) {
            return Err(Failure::new("额度接口要求跳转，已停止发送凭据"));
        }
        let bytes = crate::upstream::read_limited(response, LIMIT)
            .await
            .map_err(|error| {
                Failure::new(
                    if error.detail.as_str().is_some_and(|s| s.contains("超过")) {
                        "额度响应超过 2 MB"
                    } else {
                        "额度响应中断"
                    },
                )
            })?;
        Ok(Reply {
            status,
            body: serde_json::from_slice(&bytes).ok().map(|mut value| {
                redact_echoed_key(&mut value, &input.token);
                if let Some(token) = &input.quota_access_token {
                    redact_echoed_key(&mut value, token);
                }
                value
            }),
        })
    };
    tokio::time::timeout(Duration::from_secs(10), request)
        .await
        .map_err(|_| Failure::new("额度查询超时"))?
}
fn redact_echoed_key(value: &mut Value, key: &str) {
    if key.is_empty() {
        return;
    }
    match value {
        Value::String(s) => *s = s.replace(key, "[已隐藏]"),
        Value::Array(values) => values.iter_mut().for_each(|v| redact_echoed_key(v, key)),
        Value::Object(values) => values.values_mut().for_each(|v| redact_echoed_key(v, key)),
        _ => {}
    }
}
fn urls(base: &str) -> std::result::Result<(String, String, String), Failure> {
    let mut u = reqwest::Url::parse(base).map_err(|_| Failure::new("供应商地址无效"))?;
    if !matches!(u.scheme(), "http" | "https")
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err(Failure::new("供应商地址无效"));
    }
    let path = u.path().trim_end_matches('/').to_owned();
    let prefix = path.strip_suffix("/v1").unwrap_or(&path);
    let sub = if path.ends_with("/v1") {
        format!("{path}/usage")
    } else {
        format!("{path}/v1/usage")
    };
    u.set_path(&sub);
    let a = u.to_string();
    u.set_path(&format!("{prefix}/api/usage/token/"));
    let b = u.to_string();
    u.set_path(&format!("{prefix}/api/status"));
    Ok((a, b, u.to_string()))
}
#[derive(Clone, Default)]
struct Data {
    source: &'static str,
    plans: Vec<Plan>,
    subscriptions: Vec<Subscription>,
    key_status: Option<String>,
    expires_at: Option<String>,
    expires_at_unix: Option<i64>,
    today: Option<Usage>,
    total_usage: Option<Usage>,
    warning: Option<String>,
    /// When this was read, if not just now.
    read_at: Option<u64>,
    key_read_at: Option<u64>,
}
fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|x| x.is_finite())
}
fn n(v: &Value, k: &str) -> Option<f64> {
    number(&v[k])
}
fn string_field(v: &Value, k: &str) -> Option<String> {
    v[k].as_str()
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().filter(|c| !c.is_control()).take(120).collect())
}
fn metadata_text(v: &Value, key: &str) -> Option<String> {
    let text = v[key].as_str()?.trim();
    if text.chars().count() > 80 || text.chars().any(char::is_control) {
        return None;
    }
    let safe = crate::security::clean(&json!(text), 320);
    (!safe.is_empty() && safe == text && !safe.contains("[已隐藏]")).then_some(safe)
}
fn subscription_expiry(value: &Value) -> Option<String> {
    if let Some(seconds) = value.as_i64().filter(|s| *s > 0) {
        return chrono::DateTime::from_timestamp(seconds, 0).map(|d| d.to_rfc3339());
    }
    chrono::DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|d| d.to_rfc3339())
}
// Explicit subscription metadata only. A token's name, balance or expiration
// never proves which subscription it belongs to.
fn subscriptions(value: &Value, unit: &str) -> Vec<Subscription> {
    let nodes: Vec<&Value> = if let Some(items) = value["subscriptions"].as_array() {
        items.iter().filter(|v| v.is_object()).take(32).collect()
    } else if value["subscription"].is_object() {
        vec![&value["subscription"]]
    } else if metadata_text(value, "planName")
        .or_else(|| metadata_text(value, "plan_name"))
        .is_some()
    {
        vec![value]
    } else {
        vec![]
    };
    let single = nodes.len() == 1;
    nodes
        .into_iter()
        .map(|node| {
            let sub = node
                .get("subscription")
                .filter(|v| v.is_object())
                .unwrap_or(node);
            let root = std::ptr::eq(node, value);
            let name = metadata_text(node, "planName")
                .or_else(|| metadata_text(node, "plan_name"))
                .or_else(|| metadata_text(&node["plan"], "name"))
                .or_else(|| metadata_text(&node["plan"], "title"))
                .or_else(|| (!root).then(|| metadata_text(sub, "name")).flatten())
                .or_else(|| {
                    single
                        .then(|| {
                            metadata_text(value, "planName")
                                .or_else(|| metadata_text(value, "plan_name"))
                        })
                        .flatten()
                });
            let status = (!root).then(|| metadata_text(sub, "status")).flatten();
            let active =
                (!root)
                    .then(|| sub["active"].as_bool())
                    .flatten()
                    .or(match status.as_deref() {
                        Some("active") => Some(true),
                        Some("expired" | "disabled" | "cancelled" | "canceled") => Some(false),
                        _ => None,
                    });
            let expires_at = (!root)
                .then(|| {
                    ["expires_at", "expiresAt", "end_time"]
                        .iter()
                        .find_map(|key| subscription_expiry(&sub[*key]))
                })
                .flatten();
            let mut plans = Vec::new();
            for (label, used, total) in [
                ("每日", "daily_usage_usd", "daily_limit_usd"),
                ("每周", "weekly_usage_usd", "weekly_limit_usd"),
                ("每月", "monthly_usage_usd", "monthly_limit_usd"),
            ] {
                if let Some(total) = n(sub, total).filter(|v| *v >= 0.) {
                    let used = n(sub, used);
                    plans.push(plan(
                        label,
                        used.map(|u| (total - u).max(0.)),
                        used,
                        Some(total),
                        "USD",
                        false,
                    ));
                }
            }
            if let Some(total) = n(sub, "amount_total") {
                let used = n(sub, "amount_used");
                plans.push(plan(
                    "套餐额度",
                    used.map(|u| (total - u).max(0.)),
                    used,
                    Some(total),
                    &metadata_text(sub, "unit").unwrap_or_else(|| unit.into()),
                    false,
                ));
            }
            Subscription {
                name,
                status,
                expires_at,
                active,
                plans,
            }
        })
        .collect()
}
fn plan(
    name: &str,
    remaining: Option<f64>,
    used: Option<f64>,
    total: Option<f64>,
    unit: &str,
    unlimited: bool,
) -> Plan {
    Plan {
        name: name.into(),
        remaining: if unlimited { None } else { remaining },
        used,
        total,
        unit: unit.into(),
        unlimited,
        reset_at: None,
    }
}
fn usage(v: &Value) -> Option<Usage> {
    if !v.is_object() {
        return None;
    }
    let u = Usage {
        requests: n(v, "requests"),
        tokens: n(v, "total_tokens"),
        cost: n(v, "actual_cost").or_else(|| n(v, "cost")),
    };
    (u.requests.is_some() || u.tokens.is_some() || u.cost.is_some()).then_some(u)
}
fn sub2(v: &Value) -> Option<Data> {
    if !v.is_object() || v.get("error").is_some() {
        return None;
    }
    let status = v["status"].as_str().unwrap_or("");
    let known_status = matches!(
        status,
        "active" | "disabled" | "expired" | "quota_exhausted"
    );
    if !(v["subscription"].is_object()
        || v["subscriptions"].is_array()
        || v["quota"].is_object()
        || v["rate_limits"].is_array()
        || n(v, "remaining").is_some()
        || n(v, "balance").is_some()
        || (known_status && v["isValid"].is_boolean()))
    {
        return None;
    }
    let unit = string_field(v, "unit").unwrap_or_else(|| "USD".into());
    let mut d = Data {
        source: "sub2api",
        subscriptions: subscriptions(v, &unit),
        expires_at: string_field(v, "expires_at"),
        today: usage(&v["usage"]["today"]),
        total_usage: usage(&v["usage"]["total"]),
        ..Default::default()
    };
    d.key_status = match status {
        "disabled" => Some("已禁用"),
        "expired" => Some("已到期"),
        "quota_exhausted" => Some("额度用尽"),
        _ if v["isValid"] == false => Some("Key 无效"),
        _ => None,
    }
    .map(str::to_owned);
    if v["subscription"].is_object() {
        let sub = &v["subscription"];
        let mut windows = vec![];
        for (label, u, l) in [
            ("每日", "daily_usage_usd", "daily_limit_usd"),
            ("每周", "weekly_usage_usd", "weekly_limit_usd"),
            ("每月", "monthly_usage_usd", "monthly_limit_usd"),
        ] {
            if let Some(limit) = n(sub, l).filter(|x| *x > 0.) {
                let used = n(sub, u).unwrap_or(0.);
                windows.push(plan(
                    label,
                    Some((limit - used).max(0.)),
                    Some(used),
                    Some(limit),
                    &unit,
                    false,
                ));
            }
        }
        let unlimited = n(v, "remaining").is_some_and(|n| n < 0.);
        let worst = windows.iter().max_by(|a, b| {
            (a.used.unwrap_or(0.) / a.total.unwrap())
                .total_cmp(&(b.used.unwrap_or(0.) / b.total.unwrap()))
        });
        let remaining = n(v, "remaining")
            .or_else(|| windows.iter().filter_map(|p| p.remaining).reduce(f64::min));
        d.plans.push(plan(
            &d.subscriptions
                .first()
                .and_then(|s| s.name.clone())
                .unwrap_or_else(|| "订阅".into()),
            remaining,
            worst.and_then(|p| p.used),
            worst.and_then(|p| p.total),
            &unit,
            unlimited,
        ));
        d.plans.extend(windows);
    } else if v["quota"].is_object() || v["rate_limits"].is_array() {
        if v["quota"].is_object() {
            let q = &v["quota"];
            let total = n(q, "limit");
            let used = n(q, "used");
            let remaining = n(q, "remaining").or_else(|| Some((total? - used?).max(0.)));
            d.plans.push(plan(
                "API Key 配额",
                remaining,
                used,
                total,
                &string_field(q, "unit").unwrap_or_else(|| unit.clone()),
                total.is_some_and(|n| n <= 0.),
            ));
        }
        if let Some(rates) = v["rate_limits"].as_array() {
            let mut rates: Vec<_> = rates.iter().filter(|r| r.is_object()).collect();
            rates.sort_by_key(|r| match r["window"].as_str() {
                Some("5h") => 0,
                Some("1d") => 1,
                Some("7d") => 2,
                _ => 3,
            });
            for r in rates {
                let label = match r["window"].as_str() {
                    Some("5h") => "5 小时",
                    Some("1d") => "1 天",
                    Some("7d") => "7 天",
                    _ => "用量窗口",
                };
                let used = n(r, "used").unwrap_or(0.);
                let total = n(r, "limit");
                let remaining = n(r, "remaining").or_else(|| total.map(|t| (t - used).max(0.)));
                let mut p = plan(
                    label,
                    remaining,
                    Some(used),
                    total,
                    &string_field(r, "unit").unwrap_or_else(|| unit.clone()),
                    false,
                );
                p.reset_at = string_field(r, "reset_at");
                d.plans.push(p);
            }
        }
    } else if let Some(amount) = n(v, "remaining").or_else(|| n(v, "balance")) {
        d.plans.push(plan(
            "钱包余额",
            Some(amount),
            None,
            None,
            &unit,
            amount < 0.,
        ));
    }
    Some(d)
}
#[cfg(test)]
fn newapi(v: &Value) -> Option<Data> {
    newapi_at(v, 1_700_000_000)
}
fn newapi_at(v: &Value, now: i64) -> Option<Data> {
    let body = &v["data"];
    if !(v["code"] == true || v["success"] == true) || body["object"] != "token_usage" {
        return None;
    }
    let unlimited = body["unlimited_quota"] == true;
    let remaining = n(body, "total_available");
    let used = n(body, "total_used");
    let total = n(body, "total_granted");
    if !unlimited && remaining.is_none() {
        return None;
    }
    let expires = body["expires_at"].as_i64().filter(|t| *t > 0);
    let mut data = Data {
        source: "newapi",
        subscriptions: subscriptions(body, RAW_UNIT),
        plans: vec![plan(
            "Key 额度",
            remaining,
            used,
            total,
            RAW_UNIT,
            unlimited,
        )],
        expires_at_unix: expires,
        key_status: expires.filter(|t| *t < now).map(|_| "已到期".into()),
        ..Default::default()
    };
    if let Some(remaining) = n(&body["user_quota"], "total_available") {
        data.plans.insert(
            0,
            plan(
                "账户余额",
                Some(remaining),
                n(&body["user_quota"], "total_used"),
                None,
                RAW_UNIT,
                false,
            ),
        );
    }
    Some(data)
}
/// How a site shows its quota: `per` of its own units are `rate` of these.
#[derive(Clone)]
struct Units {
    name: String,
    per: f64,
    rate: f64,
}
/// `None` when `/api/status` does not say all that the conversion takes.
fn units_of(status: &Value) -> Option<Units> {
    let s = &status["data"];
    let per = n(s, "quota_per_unit").filter(|n| *n > 0.)?;
    let kind = s["quota_display_type"]
        .as_str()
        .or_else(|| (s["display_in_currency"] == true).then_some("USD"))?;
    let (name, rate) = match kind {
        "USD" => ("USD".to_string(), 1.),
        "CNY" => ("CNY".to_string(), n(s, "usd_exchange_rate")?),
        "CUSTOM" => (
            string_field(s, "custom_currency_symbol").unwrap_or_else(|| "自定义单位".into()),
            n(s, "custom_currency_exchange_rate")?,
        ),
        _ => return None,
    };
    (rate > 0.).then_some(Units { name, per, rate })
}
fn convert(d: &mut Data, units: &Units) {
    let own = d
        .subscriptions
        .iter_mut()
        .flat_map(|s| s.plans.iter_mut().filter(|p| p.unit == RAW_UNIT));
    for p in d.plans.iter_mut().chain(own) {
        p.unit = units.name.clone();
        for value in [&mut p.remaining, &mut p.used, &mut p.total] {
            *value = value.map(|n| n / units.per * units.rate);
        }
    }
}
/// Show `data` in the site's display units. They are kept for six hours, and longer
/// while `/api/status` fails or says nothing; settings without a conversion mean that
/// the raw unit is shown. A 429 there pauses only that route.
async fn apply_units(input: &Query, url: String, data: &mut Data, what: &str) {
    let sites = || input.shared.units.lock().unwrap_or_else(|e| e.into_inner());
    let known = sites().get(&url).cloned().unwrap_or_default();
    let now = unix(&input.clock);
    let fresh = matches!(&known.units, Some((_, at)) if at + UNITS_TTL > now);
    let paused = matches!(&known.failure, Some(f) if f.retry_at > Some(now));
    let site = if fresh || paused {
        known
    } else {
        let reply = get(input, "/api/status", url.clone(), None).await;
        // Another account may have asked too; a failure leaves the units it got.
        let mut sites = sites();
        let site = sites.entry(url).or_default();
        site.failure = None;
        match reply {
            Ok(Reply {
                status: 200,
                body: Some(body),
            }) if body["data"].is_object() => {
                site.units = units_of(&body).map(|u| (u, now));
            }
            Ok(_) => {}
            Err(failure) => site.failure = Some(failure),
        }
        site.clone()
    };
    match site {
        SiteUnits {
            units: Some((units, _)),
            ..
        } => convert(data, &units),
        SiteUnits {
            failure: Some(failure),
            ..
        } if data.warning.is_none() => {
            data.warning = Some(format!("{what}已更新，单位查询失败：{}", failure.message));
        }
        _ => {}
    }
}
/// What is known about the key, asked for now when that is allowed. An automatic
/// query waits its turn: every key in use at a site is read equally often. A
/// manual one only needs room at the site. Also tells when the next request may
/// go out if the site has no room.
async fn read_key(
    input: &Query,
    key: &KeyId,
    manual: bool,
    skipped: &mut bool,
) -> (KeyInfo, Option<u64>) {
    let asked = Instant::now();
    let requests = &input.shared.key_requests;
    let (state, in_use) = {
        let entries = input
            .shared
            .entries
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut keys = input.shared.keys.lock().unwrap_or_else(|e| e.into_inner());
        // Replaced keys go together with what they reported.
        keys.retain(|id, _| entries.values().any(|e| e.key.as_ref() == Some(id)));
        let now = unix(&input.clock);
        let in_use = entries
            .values()
            .filter(|e| e.active_until > now)
            .filter_map(|e| e.key.as_ref())
            .filter(|id| id.site == key.site)
            .collect::<HashSet<_>>()
            .len()
            .max(1) as u64;
        (keys.entry(key.clone()).or_default().clone(), in_use)
    };
    let mut state = state.lock().await;
    let now = unix(&input.clock);
    let due = if manual {
        // Another account may have just asked while this one waited.
        state.answered.is_none_or(|at| at < asked)
    } else {
        state
            .sent_at
            .is_none_or(|at| at + KEY_INTERVAL * in_use <= now)
    };
    let paused =
        matches!(&state.info.failure, Some(KeyFailure::Failed(f)) if f.retry_at > Some(now));
    if paused {
        return (state.info.clone(), None);
    }
    if !due {
        *skipped = !manual;
        // For an account that waited, what just came back is its own answer.
        let info = if manual {
            state.info.clone()
        } else {
            state.info.without_request()
        };
        return (info, None);
    }
    if requests.take(&key.site, !manual, now).is_err() {
        *skipped = !manual;
        let until = requests.blocked_until(&key.site, false, now);
        return (state.info.without_request(), until);
    }
    let last = state.sent_at.replace(now);
    let reply = get(input, KEY_ENDPOINT, key.url.clone(), Some(&key.token)).await;
    state.answered = Some(Instant::now());
    match reply {
        Ok(Reply { status, body }) => {
            let at = (input.clock)().timestamp();
            let data = body
                .as_ref()
                .filter(|_| (200..300).contains(&status))
                .and_then(|value| newapi_at(value, at));
            if let Some(data) = data {
                state.info.reading = Some((data, at.max(0) as u64));
                state.info.failure = None;
            } else {
                let denied = body.is_some_and(|v| v["success"] == false || v["code"] == false);
                state.info.failure = Some(KeyFailure::Refused { status, denied });
            }
        }
        Err(failure) if failure.limited => {
            // The key keeps its turn for when the pause is over.
            state.sent_at = last;
            requests.pause(&key.site, failure.retry_at.unwrap_or(now));
            return (state.info.without_request(), failure.retry_at);
        }
        Err(failure) => state.info.failure = Some(KeyFailure::Failed(failure)),
    }
    (state.info.clone(), None)
}
async fn fetch(
    input: &Query,
    manual: bool,
    key_skipped: &mut bool,
) -> std::result::Result<Option<Data>, Failure> {
    let (sub, _, status) = urls(&input.base)?;
    let key = input
        .key
        .as_ref()
        .ok_or_else(|| Failure::new("供应商地址无效"))?;
    if let Some(token) = input.quota_access_token.as_deref() {
        let account = format!("{}/user/self", status.trim_end_matches("/status"));
        let response = get(input, "/api/user/self", account, Some(token)).await?;
        let body = response.body.as_ref();
        let message = match response.status {
            401 => "账户余额认证失败，请更新账号访问令牌",
            403 => "账号访问令牌无账户余额查询权限",
            500..=599 => "账户余额服务暂时不可用",
            _ => "账户余额接口未返回有效额度，请检查账号访问令牌",
        };
        let value = body
            .filter(|v| (200..300).contains(&response.status) && v["success"] == true)
            .ok_or_else(|| Failure::new(message))?;
        let remaining = n(&value["data"], "quota").ok_or_else(|| Failure::new(message))?;
        let used = n(&value["data"], "used_quota");
        let mut data = Data {
            source: "newapi",
            plans: vec![plan(
                "账户余额",
                Some(remaining),
                used,
                None,
                RAW_UNIT,
                false,
            )],
            total_usage: Some(Usage {
                requests: n(&value["data"], "request_count"),
                ..Default::default()
            }),
            read_at: Some(unix(&input.clock)),
            ..Default::default()
        };
        // The balance never depends on the key's turn or on the site's limit.
        let (info, _) = read_key(input, key, manual, key_skipped).await;
        if let Some((key, at)) = info.reading {
            data.plans
                .extend(key.plans.into_iter().filter(|p| p.name == "Key 额度"));
            data.expires_at_unix = key.expires_at_unix;
            data.key_status = key.key_status;
            data.subscriptions = key.subscriptions;
            data.key_read_at = Some(at);
        }
        data.warning = info.failure.map(|failure| match failure {
            KeyFailure::Refused { .. } => "账户余额已更新，Key 配额查询失败".into(),
            KeyFailure::Failed(f) => format!("账户余额已更新，Key 配额查询失败：{}", f.message),
        });
        apply_units(input, status, &mut data, "账户余额").await;
        return Ok(Some(data));
    }
    let cache_key = (input.base.clone(), false);
    let protocols = || {
        input
            .shared
            .protocols
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    };
    let remember = |kind: ProtocolKind| {
        let mut protocols = protocols();
        if protocols.len() >= 1024 && !protocols.contains_key(&cache_key) {
            protocols.clear();
        }
        protocols.insert(cache_key.clone(), kind);
    };
    let probe = || async {
        let reply = get(input, "/v1/usage", sub.clone(), Some(&input.token)).await?;
        let answered = (200..300).contains(&reply.status) || [401, 403].contains(&reply.status);
        let data = reply.body.as_ref().filter(|_| answered).and_then(sub2);
        if data.is_some() {
            remember(ProtocolKind::Sub2Api);
        }
        Ok::<_, Failure>((reply.status, data))
    };
    let known_newapi = protocols().get(&cache_key) == Some(&ProtocolKind::NewApi);
    let mut first = 0;
    if !known_newapi {
        let (status, data) = probe().await?;
        if data.is_some() {
            return Ok(data);
        }
        first = status;
    }
    let (info, retry_at) = read_key(input, key, manual, key_skipped).await;
    let (second, denied) = match (info.failure, info.reading) {
        (None, Some((mut data, at))) => {
            remember(ProtocolKind::NewApi);
            data.read_at = Some(at);
            data.key_read_at = Some(at);
            apply_units(input, status, &mut data, "额度").await;
            return Ok(Some(data));
        }
        // Nothing was ever read from this key, and it cannot be asked now.
        (None, None) => {
            return Err(Failure {
                message: "额度查询被限流".into(),
                retry_at,
                limited: true,
            })
        }
        (Some(KeyFailure::Failed(failure)), _) => return Err(failure),
        (Some(KeyFailure::Refused { status, denied }), _) => (status, denied),
    };
    if known_newapi {
        protocols().remove(&cache_key);
        let (status, data) = probe().await?;
        if data.is_some() {
            return Ok(data);
        }
        first = status;
    }
    if [first, second].iter().any(|s| [401, 403].contains(s)) {
        return Err(Failure::new("额度接口认证失败，请检查 Key 或访问权限"));
    }
    if [first, second].iter().any(|s| *s >= 500 && *s != 501) {
        return Err(Failure::new("额度服务暂时不可用"));
    }
    if denied {
        return Err(Failure::new("额度接口拒绝查询，请检查 Key 状态"));
    }
    Ok(None)
}

#[cfg(test)]
#[path = "key_quota_subscription_tests.rs"]
mod quota_subscription_v021_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn show(data: &mut Data, status: &Value) {
        if let Some(units) = units_of(status) {
            convert(data, &units);
        }
    }
    #[test]
    fn protocol_urls_preserve_deployment_prefix() {
        for base in [
            "https://example.invalid/site",
            "https://example.invalid/site/v1",
            "https://example.invalid/site/v1/",
        ] {
            assert_eq!(
                urls(base).unwrap_or_else(|_| panic!("url")),
                (
                    "https://example.invalid/site/v1/usage".into(),
                    "https://example.invalid/site/api/usage/token/".into(),
                    "https://example.invalid/site/api/status".into()
                )
            );
        }
    }
    #[test]
    fn sub2_wallet_subscription_key_and_rate_windows() {
        let wallet=sub2(&json!({"isValid":true,"mode":"balance","balance":3.25,"usage":{"today":{"requests":3,"actual_cost":0.15,"total_tokens":12000}}})).unwrap();
        assert_eq!(wallet.plans[0].remaining, Some(3.25));
        assert_eq!(wallet.today.unwrap().cost, Some(0.15));
        let subscription=sub2(&json!({"remaining":5,"subscription":{"daily_limit_usd":10,"daily_usage_usd":5,"weekly_limit_usd":100,"weekly_usage_usd":30,"monthly_limit_usd":300,"monthly_usage_usd":60}})).unwrap();
        assert_eq!(subscription.plans.len(), 4);
        assert_eq!(subscription.plans[0].used, Some(5.));
        let key=sub2(&json!({"quota":{"limit":20,"used":7.5},"rate_limits":[{"window":"7d","limit":100,"used":12},{"window":"5h","limit":10,"used":8,"reset_at":"2026-09-28T12:00:00Z"}]})).unwrap();
        assert_eq!(key.plans[0].remaining, Some(12.5));
        assert_eq!(key.plans[1].name, "5 小时");
        assert!(key.plans[1].reset_at.is_some());
        for v in [
            json!({"remaining":-1}),
            json!({"subscription":{},"remaining":-1}),
            json!({"quota":{"limit":0}}),
        ] {
            assert!(sub2(&v).unwrap().plans[0].unlimited);
        }
        let empty = sub2(&json!({"quota":{"limit":10,"used":10,"remaining":0}})).unwrap();
        assert_eq!(empty.plans[0].remaining, Some(0.));
    }
    #[test]
    fn invalid_key_state_is_recognized_without_fabricating_balance() {
        let data = sub2(&json!({"isValid":false,"status":"disabled"})).unwrap();
        assert_eq!(data.key_status.as_deref(), Some("已禁用"));
        assert!(data.plans.is_empty());
        for v in [
            json!({}),
            json!({"data":{"balance":50}}),
            json!({"error":{"message":"secret"}}),
            json!("html"),
        ] {
            assert!(sub2(&v).is_none());
        }
    }
    #[test]
    fn newapi_units_expiry_and_unlimited_are_not_assumed() {
        let body = json!({"code":true,"data":{"object":"token_usage","total_available":1000,"total_used":500,"total_granted":1500,"unlimited_quota":false,"expires_at":1}});
        let d = newapi(&body).unwrap();
        assert_eq!(d.key_status.as_deref(), Some("已到期"));
        assert_eq!(d.plans[0].unit, "额度单位");
        for (kind, unit, remaining) in [
            ("USD", "USD", 10.),
            ("CNY", "CNY", 70.),
            ("CUSTOM", "点", 20.),
            ("TOKENS", "额度单位", 1000.),
        ] {
            let mut d = newapi(&body).unwrap();
            show(
                &mut d,
                &json!({"data":{"quota_per_unit":100,"quota_display_type":kind,"usd_exchange_rate":7,"custom_currency_symbol":"点","custom_currency_exchange_rate":2}}),
            );
            assert_eq!(d.plans[0].unit, unit);
            assert_eq!(d.plans[0].remaining, Some(remaining));
        }
        let mut d = newapi(&body).unwrap();
        show(
            &mut d,
            &json!({"data":{"quota_per_unit":0,"quota_display_type":"USD"}}),
        );
        assert_eq!(d.plans[0].unit, "额度单位");
        assert!(
            newapi(&json!({"success":true,"data":{"object":"token_usage","unlimited_quota":true}}))
                .unwrap()
                .plans[0]
                .unlimited
        );
        assert!(newapi(
            &json!({"success":false,"data":{"object":"token_usage","total_available":10}})
        )
        .is_none());
    }

    #[test]
    fn newapi_user_quota_is_account_balance_not_unlimited_key_placeholder() {
        for kind in ["USD", "CNY", "CUSTOM", "TOKENS"] {
            let mut value = json!({"code":true,"data":{"object":"token_usage","unlimited_quota":true,"total_available":100000000,"user_quota":{"total_available":1000,"total_used":500}}});
            let mut data = newapi(&value).unwrap();
            show(
                &mut data,
                &json!({"data":{"quota_per_unit":100,"quota_display_type":kind,"usd_exchange_rate":7,"custom_currency_symbol":"点","custom_currency_exchange_rate":2}}),
            );
            assert_eq!(data.plans[0].name, "账户余额");
            assert!(!data.plans[0].unlimited);
            assert_eq!(
                data.plans[0].remaining,
                Some(match kind {
                    "USD" => 10.,
                    "CNY" => 70.,
                    "CUSTOM" => 20.,
                    _ => 1000.,
                })
            );
            assert!(data.plans[1].unlimited);
            value["data"].as_object_mut().unwrap().remove("user_quota");
            let key_only = newapi(&value).unwrap();
            assert_eq!(key_only.plans.len(), 1);
            assert_eq!(key_only.plans[0].name, "Key 额度");
        }
        assert!(
            newapi(&json!({"object":"billing_subscription","hard_limit_usd":100000000})).is_none()
        );
    }
}

impl crate::runtime::Runtime {
    pub(crate) fn key_quota_input_from_row(&self, row: &Value) -> Result<Query> {
        let id = integer(&row["id"]).ok_or_else(Error::invalid)?;
        if row["type"] != "apikey" {
            return Err(Error::new(422, "该账号不是 API Key 账号"));
        }
        let (parent, credentials) = effective_credentials(row)?;
        self.key_quota.input(
            id,
            credentials,
            &json!({"id":row["id"],"platform":row["platform"],"type":row["type"],
                "parent_account_id":parent,"effective_parent_id":row["effective_parent_id"]}),
        )
    }
    pub(crate) async fn key_quota_input(&self, id: i64) -> Result<Query> {
        self.key_quota_input_from_row(&self.usage_row(id, false).await?)
    }
    pub async fn key_quota_settings(&self, id: i64, value: Option<&Value>) -> Result<Value> {
        self.key_quota_input(id).await?;
        if let Some(value) = value {
            self.key_quota.save_settings_validated(value, Some(id))
        } else {
            self.key_quota.account_settings(id)
        }
    }
}

#[cfg(test)]
#[path = "key_quota_tests.rs"]
mod service_tests;
