//! Automatic upstream discovery.
//!
//! The companion service (Sub2Ops) lists every API-key account with its effective
//! base URL, API key and, when stored there, the new-api access token. Accounts in
//! scope (root accounts with an open cycle, and accounts that already have a source)
//! are identified by probing the upstream: `/api/status` with a positive
//! `quota_per_unit` means new-api, a numeric `effective_rate_multiplier` from
//! `/v1/sub2api/billing` means sub2api, anything else is unsupported. Results are
//! cached per account, address and credential fingerprint for six hours.
//!
//! Only a different kind or origin starts a new generation; new keys or tokens and
//! switching between token and key mode keep the feed. Accounts that leave the list
//! have their source disabled; stored records stay. Credentials are sealed with the
//! session keyring and never logged or returned.
//!
//! Sub2Ops keeps an access token per account, not per site. A token is therefore
//! bound to the origin it was first seen with (by fingerprint) and never sent to
//! another one: after an origin change the same token leaves the source in key mode
//! (`token_origin_changed`) until Sub2Ops lists a different token.
use super::*;
use futures_util::{StreamExt, stream};
use sha2::{Digest, Sha256};

const COMPANION_PATH: &str = "/api/internal/v1/settlement/upstream-credentials";
const IDENTITY_TTL: Duration = Duration::from_secs(6 * 3600);
/// Accounts probed at the same time in one discovery round.
const DISCOVERY_CONCURRENCY: usize = 4;

/// Where to read upstream credentials from: `SETTLEMENT_COMPANION_URL` (the
/// companion's root including its base path) and `SETTLEMENT_COMPANION_TOKEN`.
#[derive(Clone)]
pub struct Companion {
    url: String,
    token: String,
}

impl std::fmt::Debug for Companion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Companion")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// Plain HTTP is accepted only inside a private network: loopback or private
/// addresses, or a single-label host such as a container name.
fn private_host(url: &reqwest::Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    match host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
    {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        Ok(std::net::IpAddr::V6(ip)) => ip.is_loopback() || (ip.segments()[0] & 0xfe00) == 0xfc00,
        Err(_) => !host.is_empty() && !host.contains('.'),
    }
}

impl Companion {
    pub fn new(url: &str, token: &str) -> Result<Self> {
        let invalid_url = || {
            Error::invalid(
                "SETTLEMENT_COMPANION_URL 须为 HTTPS 地址（内网主机可用 HTTP），且不含登录凭据、查询参数",
            )
        };
        let parsed = reqwest::Url::parse(url.trim()).map_err(|_| invalid_url())?;
        if !(parsed.scheme() == "https" || (parsed.scheme() == "http" && private_host(&parsed)))
            || parsed.host_str().is_none_or(str::is_empty)
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err(invalid_url());
        }
        let token = token.trim();
        if token.is_empty()
            || token.len() > 4096
            || token.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(Error::invalid("SETTLEMENT_COMPANION_TOKEN 无效"));
        }
        Ok(Self {
            url: parsed.as_str().trim_end_matches('/').to_owned(),
            token: token.to_owned(),
        })
    }

    /// Both variables or neither; discovery stays off in read-only and test instances.
    pub fn environment(test: bool, read_only: bool) -> Result<Option<Self>> {
        let get = |key: &str| std::env::var(key).unwrap_or_default();
        let (url, token) = (
            get("SETTLEMENT_COMPANION_URL"),
            get("SETTLEMENT_COMPANION_TOKEN"),
        );
        match (url.trim().is_empty(), token.trim().is_empty()) {
            (true, true) => Ok(None),
            (false, false) => {
                let companion = Self::new(&url, &token)?;
                Ok((!test && !read_only).then_some(companion))
            }
            _ => Err(Error::invalid(
                "SETTLEMENT_COMPANION_URL 与 SETTLEMENT_COMPANION_TOKEN 须同时设置",
            )),
        }
    }
}

/// Cached identification of one account.
pub(crate) struct Identity {
    base_url: String,
    fingerprint: [u8; 32],
    kind: Option<Kind>,
    checked: std::time::Instant,
}

/// Outcome of the latest companion request, for the operations page.
#[derive(Default)]
pub(crate) struct CompanionState {
    last_attempt_at: Option<String>,
    last_success_at: Option<String>,
    last_error_code: Option<Code>,
    accounts: Option<usize>,
}

/// One API-key account as listed by the companion.
struct Listed {
    base_url: String,
    api_key: String,
    access_token: Option<String>,
}

fn fingerprint(listed: &Listed) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(listed.api_key.as_bytes());
    hasher.update([0]);
    hasher.update(listed.access_token.as_deref().unwrap_or("").as_bytes());
    hasher.finalize().into()
}

/// Fingerprint binding an access token to an origin (domain-separated SHA-256).
fn token_print(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"sub2api-settlement upstream access token\0");
    hasher.update(token.as_bytes());
    let bytes: [u8; 32] = hasher.finalize().into();
    hex::encode(bytes)
}

/// Transport failures leave an identification open; any definite answer that is
/// neither upstream kind means the account is unsupported.
fn inconclusive(result: &std::result::Result<Value, Code>) -> Option<Code> {
    match result {
        Err(code @ ("timeout" | "network" | "http_5xx" | "http_429" | "too_large")) => Some(code),
        _ => None,
    }
}

fn parse_listing(body: &Value) -> std::result::Result<BTreeMap<i64, Listed>, Code> {
    let accounts = body["accounts"].as_array().ok_or("bad_json")?;
    let mut out = BTreeMap::new();
    for account in accounts {
        let (Some(id), Some(base_url), Some(api_key)) = (
            integer(&account["account_id"]).filter(|id| *id > 0),
            nonempty(&account["base_url"]),
            nonempty(&account["api_key"]),
        ) else {
            continue;
        };
        out.insert(
            id,
            Listed {
                base_url: base_url.to_owned(),
                api_key: api_key.to_owned(),
                access_token: nonempty(&account["access_token"]).map(str::to_owned),
            },
        );
    }
    Ok(out)
}

type ExistingSource = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
    i64,
    Option<String>,
    Option<String>,
);

impl Upstream {
    /// Run discovery with the configured companion; nothing to do without one.
    pub async fn discover_configured(&self, store: &Store) -> Result<()> {
        match self.companion.clone() {
            Some(companion) => self.discover(store, &companion).await.map(drop),
            None => Ok(()),
        }
    }

    /// Read the companion's credential list and bring every in-scope account's
    /// source up to date. Returns per-status counts.
    pub async fn discover(&self, store: &Store, companion: &Companion) -> Result<Value> {
        let _running = self.discovering.lock().await;
        let started = time::now();
        let listing = self
            .send(
                None,
                self.client
                    .get(format!("{}{COMPANION_PATH}", companion.url))
                    .header("Accept", "application/json")
                    .bearer_auth(&companion.token),
            )
            .await
            .and_then(|body| parse_listing(&body));
        {
            let mut state = self
                .companion_state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.last_attempt_at = Some(started.clone());
            match &listing {
                Ok(accounts) => {
                    state.last_success_at = Some(started.clone());
                    state.last_error_code = None;
                    state.accounts = Some(accounts.len());
                }
                Err(code) => state.last_error_code = Some(code),
            }
        }
        let listing = match listing {
            Ok(listing) => listing,
            Err(code) => {
                tracing::warn!(code, "upstream credential listing failed");
                return Err(Error::new(503, "Sub2Ops 上游凭据读取失败"));
            }
        };
        let mut db = store.read().await?;
        let in_scope: BTreeSet<i64> = sqlx::query_scalar(
            "SELECT c.account_id FROM cycles c JOIN accounts a ON a.id=c.account_id AND a.root_id=a.id WHERE c.status='open' \
             UNION SELECT account_id FROM upstream_sources",
        )
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .collect();
        let known: BTreeSet<i64> = sqlx::query_scalar("SELECT account_id FROM upstream_discovery")
            .fetch_all(&mut *db)
            .await?
            .into_iter()
            .collect();
        db.commit().await?;
        // Each account once per round, a few probed at a time.
        let outcomes: Vec<Result<Option<&'static str>>> = stream::iter(in_scope.iter().copied())
            .map(|account_id| {
                let listed = listing.get(&account_id);
                async move {
                    match listed {
                        Some(listed) => self.discover_one(store, account_id, listed).await,
                        None => self.retire(store, account_id).await,
                    }
                }
            })
            .buffer_unordered(DISCOVERY_CONCURRENCY)
            .collect()
            .await;
        let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
        for outcome in outcomes {
            if let Some(status) = outcome? {
                *counts.entry(status).or_default() += 1;
            }
        }
        // Accounts that left the scope and never had a source drop off the list.
        let stale: Vec<i64> = known.difference(&in_scope).copied().collect();
        if !stale.is_empty() {
            let mut db = store.write().await?;
            sqlx::query("DELETE FROM upstream_discovery WHERE account_id IN (SELECT value FROM json_each(?))")
                .bind(serde_json::to_string(&stale)?)
                .execute(&mut *db)
                .await?;
            db.commit().await?;
        }
        self.identities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|id, _| in_scope.contains(id));
        Ok(json!({"listed": listing.len(), "statuses": counts}))
    }

    async fn identify(
        &self,
        account_id: i64,
        base_url: &str,
        key: &str,
    ) -> std::result::Result<Option<Kind>, Code> {
        let status = self
            .send(
                Some(account_id),
                self.request(base_url, "/api/status", None, None),
            )
            .await;
        // The same response checks as the fetches use.
        if let Ok(body) = &status
            && parse_quota_per_unit(body).is_ok()
        {
            return Ok(Some(Kind::NewApi));
        }
        let billing = self
            .send(
                Some(account_id),
                self.request(base_url, "/v1/sub2api/billing", Some(key), None),
            )
            .await;
        if let Ok(body) = &billing
            && parse_rate(body).is_ok()
        {
            return Ok(Some(Kind::Sub2apiRate));
        }
        match inconclusive(&status).or_else(|| inconclusive(&billing)) {
            Some(code) => Err(code),
            None => Ok(None),
        }
    }

    async fn discover_one(
        &self,
        store: &Store,
        account_id: i64,
        listed: &Listed,
    ) -> Result<Option<&'static str>> {
        let Ok(base_url) = normalize_base_url(&listed.base_url, self.allow_loopback) else {
            self.note(
                store,
                account_id,
                None,
                None,
                "error",
                Some("invalid_base_url"),
            )
            .await?;
            return Ok(Some("error"));
        };
        let origin = site(&base_url);
        let print = fingerprint(listed);
        let cached = self
            .identities
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&account_id)
            .filter(|i| {
                i.base_url == base_url
                    && i.fingerprint == print
                    && i.checked.elapsed() < IDENTITY_TTL
            })
            .map(|i| i.kind);
        let (kind, fresh) = match cached {
            Some(kind) => (kind, false),
            None => match self.identify(account_id, &base_url, &listed.api_key).await {
                Ok(kind) => {
                    self.identities
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(
                            account_id,
                            Identity {
                                base_url: base_url.clone(),
                                fingerprint: print,
                                kind,
                                checked: std::time::Instant::now(),
                            },
                        );
                    (kind, true)
                }
                Err(code) => {
                    self.note(
                        store,
                        account_id,
                        origin.as_deref(),
                        None,
                        "error",
                        Some(code),
                    )
                    .await?;
                    return Ok(Some("error"));
                }
            },
        };
        match kind {
            None => {
                self.disable(store, account_id).await?;
                self.note(
                    store,
                    account_id,
                    origin.as_deref(),
                    None,
                    "unsupported",
                    None,
                )
                .await?;
                Ok(Some("unsupported"))
            }
            Some(kind) => {
                self.adopt(
                    store,
                    account_id,
                    kind,
                    &base_url,
                    origin.as_deref(),
                    listed,
                    fresh,
                )
                .await?;
                Ok(Some("ok"))
            }
        }
    }

    /// Record a discovery outcome that leaves the source as it is.
    async fn note(
        &self,
        store: &Store,
        account_id: i64,
        origin: Option<&str>,
        kind: Option<Kind>,
        status: &str,
        error: Option<&str>,
    ) -> Result<()> {
        let now = time::now();
        let mut db = store.write().await?;
        sqlx::query(
            "INSERT INTO upstream_discovery(account_id,origin,kind,auth,status,error,checked_at,updated_at) VALUES(?,?,?,NULL,?,?,?,?) \
             ON CONFLICT(account_id) DO UPDATE SET origin=coalesce(excluded.origin,upstream_discovery.origin),kind=excluded.kind,auth=NULL,status=excluded.status,error=excluded.error,checked_at=excluded.checked_at,updated_at=excluded.updated_at",
        )
        .bind(account_id)
        .bind(origin)
        .bind(kind.map(Kind::as_str))
        .bind(status)
        .bind(error)
        .bind(&now)
        .bind(&now)
        .execute(&mut *db)
        .await?;
        db.commit().await?;
        Ok(())
    }

    /// Disable an enabled source (stored rows stay); a new version invalidates previews.
    async fn disable(&self, store: &Store, account_id: i64) -> Result<bool> {
        let mut db = store.write().await?;
        let enabled =
            sqlx::query_scalar::<_, i64>("SELECT enabled FROM upstream_sources WHERE account_id=?")
                .bind(account_id)
                .fetch_optional(&mut *db)
                .await?;
        let disabled = enabled == Some(1);
        if disabled {
            let version = next_sequence(&mut db).await?;
            sqlx::query(
                "UPDATE upstream_sources SET enabled=0,version=?,updated_at=?,updated_by=NULL WHERE account_id=?",
            )
            .bind(version)
            .bind(time::now())
            .bind(account_id)
            .execute(&mut *db)
            .await?;
            tracing::info!(account_id, "upstream source disabled");
        }
        db.commit().await?;
        Ok(disabled)
    }

    /// An in-scope account missing from the companion list (deleted, no longer an
    /// API-key account, or without a usable address or key).
    async fn retire(&self, store: &Store, account_id: i64) -> Result<Option<&'static str>> {
        self.disable(store, account_id).await?;
        let mut db = store.write().await?;
        let tracked = sqlx::query_scalar::<_, i64>(
            "SELECT 1 FROM upstream_sources WHERE account_id=? UNION SELECT 1 FROM upstream_discovery WHERE account_id=?",
        )
        .bind(account_id)
        .bind(account_id)
        .fetch_optional(&mut *db)
        .await?
        .is_some();
        if tracked {
            let now = time::now();
            sqlx::query(
                "INSERT INTO upstream_discovery(account_id,status,error,updated_at) VALUES(?,'disabled','not_listed',?) \
                 ON CONFLICT(account_id) DO UPDATE SET status='disabled',auth=NULL,error='not_listed',updated_at=excluded.updated_at",
            )
            .bind(account_id)
            .bind(&now)
            .execute(&mut *db)
            .await?;
        }
        db.commit().await?;
        Ok(tracked.then_some("disabled"))
    }

    /// Create or update the source of an identified account. Credentials are only
    /// re-sealed when they change; only a new kind or origin starts a generation.
    /// Switching between token and key mode keeps the stored coverage: token mode
    /// reads again what only key mode listed (see `State::refund_from`).
    #[allow(clippy::too_many_arguments)]
    async fn adopt(
        &self,
        store: &Store,
        account_id: i64,
        kind: Kind,
        base_url: &str,
        origin: Option<&str>,
        listed: &Listed,
        fresh: bool,
    ) -> Result<()> {
        let now = time::now();
        let mut db = store.write().await?;
        let existing = sqlx::query_as::<_, ExistingSource>(
            "SELECT kind,base_url,credential,access_token,auth,enabled,version,generation,token_origin,token_fingerprint FROM upstream_sources WHERE account_id=?",
        )
        .bind(account_id)
        .fetch_optional(&mut *db)
        .await?;
        let same_key = existing
            .as_ref()
            .and_then(|e| self.open(e.2.as_deref()))
            .is_some_and(|key| key == listed.api_key);
        // The stored token's fingerprint and the origin it is bound to. A token
        // stored before fingerprints existed belongs to the source's origin then;
        // one that can no longer be read stays bound there too.
        let had_token = existing
            .as_ref()
            .is_some_and(|e| e.3.is_some() || e.9.is_some());
        let stored_print = existing.as_ref().and_then(|e| {
            e.9.clone()
                .or_else(|| self.open(e.3.as_deref()).map(|t| token_print(&t)))
        });
        let stored_origin = existing
            .as_ref()
            .filter(|_| had_token)
            .and_then(|e| e.8.clone().or_else(|| site(&e.1)));
        let listed_print = listed.access_token.as_deref().map(token_print);
        let same_token = listed_print == stored_print;
        let (token_origin, token_fingerprint) = match &listed_print {
            // Keep the binding for when the token is listed again.
            None => (stored_origin, stored_print),
            Some(print) if same_token || (had_token && stored_print.is_none()) => {
                (stored_origin, Some(print.clone()))
            }
            // A token not seen before belongs to the current origin.
            Some(print) => (origin.map(str::to_owned), Some(print.clone())),
        };
        let token_moved = kind == Kind::NewApi
            && listed.access_token.is_some()
            && token_origin.as_deref() != origin;
        if token_moved {
            tracing::warn!(
                account_id,
                "upstream origin changed but the access token did not; using key mode"
            );
        }
        let auth = match (kind, &listed.access_token) {
            (Kind::Sub2apiRate, _) | (Kind::NewApi, None) => Auth::ApiKey,
            _ if token_moved => Auth::ApiKey,
            // A new token, or a periodic re-identification, tries token mode again.
            _ if fresh || !same_token => Auth::AccessToken,
            _ => existing
                .as_ref()
                .and_then(|e| e.4.as_deref())
                .and_then(Auth::parse)
                .unwrap_or(Auth::AccessToken),
        };
        let same_feed = existing
            .as_ref()
            .is_some_and(|e| Kind::parse(&e.0) == Some(kind) && site(&e.1).as_deref() == origin);
        let credential = match &existing {
            Some(e) if same_key => e.2.clone(),
            _ => Some(self.seal(&listed.api_key)),
        };
        let access_token = match (&existing, &listed.access_token) {
            (_, None) => None,
            (Some(e), Some(_)) if same_token && e.3.is_some() => e.3.clone(),
            (_, Some(token)) => Some(self.seal(token)),
        };
        match &existing {
            Some(e) if same_feed => {
                let reenabled = e.5 != 1;
                let auth_changed = e.4.as_deref() != Some(auth.as_str());
                let rebound = e.8 != token_origin || e.9 != token_fingerprint;
                let version = if reenabled || auth_changed {
                    next_sequence(&mut db).await?
                } else {
                    e.6
                };
                if reenabled
                    || auth_changed
                    || rebound
                    || !same_key
                    || e.3 != access_token
                    || e.1 != base_url
                {
                    sqlx::query(
                        "UPDATE upstream_sources SET base_url=?,credential=?,access_token=?,auth=?,token_origin=?,token_fingerprint=?,enabled=1,version=?,updated_at=?,updated_by=NULL WHERE account_id=?",
                    )
                    .bind(base_url)
                    .bind(&credential)
                    .bind(&access_token)
                    .bind(auth.as_str())
                    .bind(&token_origin)
                    .bind(&token_fingerprint)
                    .bind(version)
                    .bind(&now)
                    .bind(account_id)
                    .execute(&mut *db)
                    .await?;
                }
            }
            _ => {
                let generation = next_sequence(&mut db).await?;
                sqlx::query(
                    "INSERT INTO upstream_generations(generation,account_id,kind,base_url,created_at) VALUES(?,?,?,?,?)",
                )
                .bind(generation)
                .bind(account_id)
                .bind(kind.as_str())
                .bind(base_url)
                .bind(&now)
                .execute(&mut *db)
                .await?;
                sqlx::query(
                    "INSERT INTO upstream_sources(account_id,kind,base_url,credential,access_token,auth,token_origin,token_fingerprint,token_name,user_id,enabled,version,generation,created_at,updated_at,updated_by) \
                     VALUES(?,?,?,?,?,?,?,?,NULL,NULL,1,?,?,?,?,NULL) \
                     ON CONFLICT(account_id) DO UPDATE SET kind=excluded.kind,base_url=excluded.base_url,credential=excluded.credential,access_token=excluded.access_token,auth=excluded.auth, \
                     token_origin=excluded.token_origin,token_fingerprint=excluded.token_fingerprint, \
                     token_name=NULL,user_id=NULL,enabled=1,version=excluded.version,generation=excluded.generation,updated_at=excluded.updated_at,updated_by=NULL",
                )
                .bind(account_id)
                .bind(kind.as_str())
                .bind(base_url)
                .bind(&credential)
                .bind(&access_token)
                .bind(auth.as_str())
                .bind(&token_origin)
                .bind(&token_fingerprint)
                .bind(generation)
                .bind(generation)
                .bind(&now)
                .bind(&now)
                .execute(&mut *db)
                .await?;
                tracing::info!(
                    account_id,
                    kind = kind.as_str(),
                    generation,
                    "upstream source generation started"
                );
            }
        }
        // A rejected token's error stays until the token changes or is retried.
        let keep_error = !token_moved && !fresh && same_token;
        let error = token_moved.then_some("token_origin_changed");
        sqlx::query(
            "INSERT INTO upstream_discovery(account_id,origin,kind,auth,status,error,checked_at,updated_at) VALUES(?,?,?,?,'ok',?,?,?) \
             ON CONFLICT(account_id) DO UPDATE SET origin=excluded.origin,kind=excluded.kind,auth=excluded.auth,status='ok', \
             error=CASE WHEN ? AND upstream_discovery.status='ok' THEN upstream_discovery.error ELSE excluded.error END, \
             checked_at=CASE WHEN ? THEN excluded.checked_at ELSE coalesce(upstream_discovery.checked_at,excluded.checked_at) END, \
             updated_at=excluded.updated_at",
        )
        .bind(account_id)
        .bind(origin)
        .bind(kind.as_str())
        .bind(auth.as_str())
        .bind(error)
        .bind(&now)
        .bind(&now)
        .bind(keep_error)
        .bind(fresh)
        .execute(&mut *db)
        .await?;
        db.commit().await?;
        Ok(())
    }

    /// Companion reachability for the operations page.
    pub(crate) fn companion_status(&self) -> Value {
        let state = self
            .companion_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        json!({
            "enabled": self.companion.is_some(),
            "last_attempt_at": state.last_attempt_at,
            "last_success_at": state.last_success_at,
            "last_error_code": state.last_error_code,
            "accounts": state.accounts,
        })
    }
}

type StatusValues = (
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<String>,
    Option<i64>,
    Option<i64>,
    Option<String>,
);

type CoverageValues = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
);

/// Every account discovery knows about or that has a source, with its feed state.
pub(crate) async fn status_list(db: &mut Db) -> Result<Vec<Value>> {
    let rows = sqlx::query_as::<_, StatusValues>(
        "SELECT ids.account_id,a.name,d.status,d.error,d.origin,d.kind,d.checked_at,s.kind,s.base_url,s.enabled,s.generation,s.auth, \
                s.access_token IS NOT NULL,s.credential IS NOT NULL,s.token_origin \
         FROM (SELECT account_id FROM upstream_discovery UNION SELECT account_id FROM upstream_sources) ids \
         LEFT JOIN accounts a ON a.id=ids.account_id \
         LEFT JOIN upstream_discovery d ON d.account_id=ids.account_id \
         LEFT JOIN upstream_sources s ON s.account_id=ids.account_id \
         ORDER BY ids.account_id",
    )
    .fetch_all(&mut *db)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for (
        account_id,
        account_name,
        discovery,
        discovery_error,
        found_origin,
        found_kind,
        checked_at,
        source_kind,
        base_url,
        enabled,
        generation,
        auth,
        has_token,
        has_key,
        token_origin,
    ) in rows
    {
        let enabled = enabled == Some(1);
        // A token bound to another origin is never used (see `adopt`).
        let source_origin = base_url.as_deref().and_then(site);
        let has_token =
            has_token == Some(1) && token_origin.or_else(|| source_origin.clone()) == source_origin;
        let source_kind = source_kind.as_deref().and_then(Kind::parse);
        let kind = if enabled {
            source_kind
        } else if discovery.as_deref() == Some("ok") {
            found_kind.as_deref().and_then(Kind::parse)
        } else {
            None
        };
        let mode = source_kind.filter(|_| enabled).and_then(|k| {
            mode_of(
                k,
                auth.as_deref().and_then(Auth::parse),
                has_token,
                has_key == Some(1),
            )
        });
        let discovery =
            discovery.unwrap_or_else(|| if enabled { "pending" } else { "disabled" }.to_owned());
        let coverage = match generation {
            Some(generation) => sqlx::query_as::<_, CoverageValues>(
                "SELECT st.covered_from,st.covered_until,st.refund_from,st.refund_until,st.last_success_at,st.last_error_code,st.daily_error_code, \
                        (SELECT rate FROM upstream_rate_spans r WHERE r.generation=g.generation ORDER BY r.end_at DESC,r.id DESC LIMIT 1), \
                        (SELECT cost FROM upstream_daily_rates x WHERE x.generation=g.generation ORDER BY x.date DESC LIMIT 1), \
                        (SELECT actual_cost FROM upstream_daily_rates x WHERE x.generation=g.generation ORDER BY x.date DESC LIMIT 1), \
                        (SELECT MAX(created_at) FROM upstream_records u WHERE u.generation=g.generation), \
                        (SELECT COUNT(*) FROM upstream_daily_rates x WHERE x.generation=g.generation) \
                 FROM (SELECT ? AS generation) g LEFT JOIN upstream_state st ON st.generation=g.generation",
            )
            .bind(generation)
            .fetch_optional(&mut *db)
            .await?,
            None => None,
        };
        let (
            from,
            until,
            refund_from,
            refund_until,
            success,
            error,
            daily_error,
            span,
            cost,
            actual,
            latest,
            days,
        ) = coverage.unwrap_or_default();
        // The coverage results rely on: with refunds outside new-api key mode.
        let key_mode = mode == Some(Auth::ApiKey)
            || (mode.is_none() && auth.as_deref() == Some(Auth::ApiKey.as_str()));
        let (from, until) = if source_kind == Some(Kind::NewApi) && !key_mode {
            (refund_from, refund_until)
        } else {
            (from, until)
        };
        // The rate request's error first; a failing daily summary shows otherwise.
        let error = error.or_else(|| daily_error.map(|code| format!("daily:{code}")));
        let daily_rate = match (cost, actual) {
            (Some(cost), Some(actual)) => {
                let cost = Decimal::parse(&cost)?;
                cost.positive()
                    .then(|| Decimal::parse(&actual).map(|a| plain(&divide(&a, &cost, 12))))
                    .transpose()?
            }
            _ => None,
        };
        let sub2api = kind == Some(Kind::Sub2apiRate);
        out.push(json!({
            "account_id": account_id,
            "account_name": account_name,
            "kind": kind.map(Kind::as_str),
            "auth": mode.map(Auth::as_str),
            "discovery": discovery,
            "discovery_error": discovery_error,
            "origin": found_origin.or(source_origin),
            "generation": generation,
            "covered_from": from,
            "covered_until": until,
            "last_success_at": success,
            "last_error_code": error,
            "latest_rate": span.or(daily_rate),
            "latest_record_at": latest,
            "refunds_available": enabled && source_kind == Some(Kind::NewApi) && mode == Some(Auth::AccessToken),
            "daily_days": sub2api.then_some(days),
            "checked_at": checked_at,
        }));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn companion_addresses_allow_plain_http_only_inside_private_networks() {
        for url in [
            "https://example.invalid",
            "https://example.invalid/ops/",
            "http://sub2api-ops-companion:18081",
            "http://127.0.0.1:18081/ops",
            "http://10.0.0.5:18081",
            "http://192.168.1.2",
            "http://[::1]:18081",
        ] {
            assert!(Companion::new(url, "token-1").is_ok(), "{url}");
        }
        for url in [
            "http://example.invalid",
            "http://8.8.8.8",
            "https://user:pass@example.invalid",
            "https://example.invalid/?a=1",
            "ftp://example.invalid",
            "",
        ] {
            assert!(Companion::new(url, "token-1").is_err(), "{url}");
        }
        assert!(Companion::new("https://example.invalid", " ").is_err());
        assert!(Companion::new("https://example.invalid", "a b").is_err());
        let companion = Companion::new("https://example.invalid/ops/", "token-1").unwrap();
        assert_eq!(companion.url, "https://example.invalid/ops");
        assert!(!format!("{companion:?}").contains("token-1"));
    }

    #[test]
    fn listings_skip_incomplete_accounts() {
        let listed = parse_listing(&json!({"accounts": [
            {"account_id": 1, "base_url": "https://example.invalid", "api_key": "sk-1", "access_token": null},
            {"account_id": 2, "base_url": "", "api_key": "sk-2"},
            {"account_id": 3, "base_url": "https://example.invalid", "api_key": "sk-3", "access_token": "nap-3"},
            {"account_id": "x", "base_url": "https://example.invalid", "api_key": "sk-4"},
        ]}))
        .unwrap();
        assert_eq!(listed.keys().copied().collect::<Vec<_>>(), [1, 3]);
        assert!(listed[&1].access_token.is_none());
        assert_eq!(listed[&3].access_token.as_deref(), Some("nap-3"));
        assert_eq!(parse_listing(&json!({})).err(), Some("bad_json"));
    }
}
