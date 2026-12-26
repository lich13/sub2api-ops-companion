//! Automatic upstream discovery.
//!
//! Sub2Ops, the host, lists every API-key account with its effective base URL,
//! API key and, when stored there, the new-api access token. Accounts in scope
//! (see `scope`) are identified by probing the upstream: `/api/status` with a positive
//! `quota_per_unit` means new-api, a numeric `effective_rate_multiplier` from
//! `/v1/sub2api/billing` means sub2api, anything else is unsupported. Results are
//! cached per account, address and credential fingerprint for six hours.
//!
//! Only a different kind or origin starts a new generation; new keys or tokens and
//! switching between token and key mode keep the feed. Accounts that leave the list
//! have their source disabled; stored records stay. An account that leaves the scope
//! keeps its source and records untouched and resumes from them when it returns.
//! Credentials are sealed with the session keyring and never logged or returned.
//!
//! Sub2Ops keeps an access token per account, not per site. A token is therefore
//! bound to the origin it was first seen with (by fingerprint) and never sent to
//! another one: after an origin change the same token leaves the source in key mode
//! (`token_origin_changed`) until Sub2Ops lists a different token.
use super::*;
use futures_util::{StreamExt, stream};
use sha2::{Digest, Sha256};

const IDENTITY_TTL: Duration = Duration::from_secs(6 * 3600);
/// Accounts probed at the same time in one discovery round.
const DISCOVERY_CONCURRENCY: usize = 4;

/// Cached identification of one account.
pub(crate) struct Identity {
    base_url: String,
    fingerprint: [u8; 32],
    kind: Option<Kind>,
    checked: std::time::Instant,
}

/// Outcome of the latest credential listing, for the operations page.
#[derive(Default)]
pub(crate) struct CompanionState {
    last_attempt_at: Option<String>,
    last_success_at: Option<String>,
    last_error_code: Option<Code>,
    accounts: Option<usize>,
}

fn fingerprint(listed: &UpstreamAccount) -> [u8; 32] {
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

/// Accounts whose upstream is discovered, polled and listed: root accounts with an
/// open cycle of their own. Cycles of an account group never use an upstream feed.
pub(super) async fn scope(db: &mut Db) -> Result<BTreeSet<i64>> {
    Ok(sqlx::query_scalar(
        "SELECT c.account_id FROM cycles c JOIN accounts a ON a.id=c.account_id AND a.root_id=a.id \
         WHERE c.status='open' AND c.vendor_period_id IS NULL",
    )
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .collect())
}

/// Transport failures leave an identification open; any definite answer that is
/// neither upstream kind means the account is unsupported.
fn inconclusive(result: &std::result::Result<Value, Code>) -> Option<Code> {
    match result {
        Err(code @ ("timeout" | "network" | "http_5xx" | "http_429" | "too_large")) => Some(code),
        _ => None,
    }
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
    /// Run discovery with the host's credential list; nothing to do without one.
    pub async fn discover_configured(&self, store: &Store) -> Result<()> {
        match &self.discovery {
            Some(hooks) => self.discover(store, hooks.as_ref()).await.map(drop),
            None => Ok(()),
        }
    }

    /// Identify listed accounts that have never been looked at, before their
    /// cycles are calculated: opening a cycle only asks the background for a round.
    pub(crate) async fn discover_new(&self, store: &Store, accounts: &[i64]) -> Result<()> {
        let Some(hooks) = &self.discovery else {
            return Ok(());
        };
        let mut db = store.read().await?;
        let new: Vec<i64> = sqlx::query_scalar(
            "SELECT value FROM json_each(?) \
             EXCEPT SELECT account_id FROM upstream_sources EXCEPT SELECT account_id FROM upstream_discovery",
        )
        .bind(serde_json::to_string(accounts)?)
        .fetch_all(&mut *db)
        .await?;
        db.commit().await?;
        // Accounts the host does not list have no upstream to ask.
        let listed = !new.is_empty()
            && hooks
                .upstream_accounts()
                .await
                .is_ok_and(|all| all.iter().any(|a| new.contains(&a.account_id)));
        if listed {
            self.discover(store, hooks.as_ref()).await?;
        }
        Ok(())
    }

    /// Read the host's credential list and bring every in-scope account's
    /// source up to date. Returns per-status counts.
    pub async fn discover(&self, store: &Store, hooks: &dyn Hooks) -> Result<Value> {
        let _running = self.discovering.lock().await;
        let started = time::now();
        let listing = hooks.upstream_accounts().await.map(|accounts| {
            accounts
                .into_iter()
                .map(|account| (account.account_id, account))
                .collect::<BTreeMap<_, _>>()
        });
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
        let in_scope = scope(&mut db).await?;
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
        // Outcomes of accounts that left the scope say nothing any more.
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
                account_id,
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
                account_id,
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
        listed: &UpstreamAccount,
    ) -> Result<Option<&'static str>> {
        let Ok(base_url) = normalize_base_url(&listed.base_url, self.allow_loopback) else {
            self.disable(store, account_id).await?;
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

    /// Record a discovery outcome without touching the source.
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
             ON CONFLICT(account_id) DO UPDATE SET origin=excluded.origin,kind=excluded.kind,auth=NULL,status=excluded.status,error=excluded.error,checked_at=excluded.checked_at,updated_at=excluded.updated_at",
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

    /// An in-scope account missing from the host's list (deleted, no longer an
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
        listed: &UpstreamAccount,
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

    /// The latest credential listing for the operations page.
    pub(crate) fn companion_status(&self) -> Value {
        let state = self
            .companion_state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        json!({
            "enabled": self.discovery.is_some(),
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
    Option<i64>,
    Option<String>,
    i64,
    i64,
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

/// Accounts in scope that discovery has an outcome for or that have an enabled
/// source; an OAuth account has neither. Nothing a disabled source read or
/// reported is returned.
pub(crate) async fn status_list(db: &mut Db) -> Result<Vec<Value>> {
    let rows = sqlx::query_as::<_, StatusValues>(
        "SELECT ids.value,a.name,d.status,d.error,d.origin,d.checked_at,s.kind,s.base_url,s.generation,s.auth, \
                s.access_token IS NOT NULL,s.credential IS NOT NULL,s.token_origin \
         FROM json_each(?) ids \
         LEFT JOIN accounts a ON a.id=ids.value \
         LEFT JOIN upstream_discovery d ON d.account_id=ids.value \
         LEFT JOIN upstream_sources s ON s.account_id=ids.value AND s.enabled=1 \
         WHERE d.account_id IS NOT NULL OR s.account_id IS NOT NULL \
         ORDER BY ids.value",
    )
    .bind(serde_json::to_string(&scope(db).await?)?)
    .fetch_all(&mut *db)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for (
        account_id,
        account_name,
        found,
        found_error,
        found_origin,
        checked_at,
        kind,
        base_url,
        generation,
        auth,
        has_token,
        has_key,
        token_origin,
    ) in rows
    {
        // A token bound to another origin is never used (see `adopt`).
        let source_origin = base_url.as_deref().and_then(site);
        let has_token =
            has_token == 1 && token_origin.or_else(|| source_origin.clone()) == source_origin;
        let kind = kind.as_deref().and_then(Kind::parse);
        let mode = kind.and_then(|k| {
            mode_of(
                k,
                auth.as_deref().and_then(Auth::parse),
                has_token,
                has_key == 1,
            )
        });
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
        let (from, until) = if kind == Some(Kind::NewApi) && !key_mode {
            (refund_from, refund_until)
        } else {
            (from, until)
        };
        let covered_all = from.as_deref() == Some(stamp(UNBOUNDED_FROM)?.as_str());
        let state = match (generation.is_some(), found.as_deref()) {
            (_, Some("error")) => "error",
            (true, _) if until.is_some() => "ok",
            (true, _) => "pending",
            (false, Some("unsupported")) => "unsupported",
            (false, _) => "disabled",
        };
        // Address and time of the latest identification, where there is one.
        let (origin, checked_at) = match state {
            "disabled" => (None, None),
            _ => (found_origin.or(source_origin), checked_at),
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
        out.push(json!({
            "account_id": account_id,
            "account_name": account_name,
            "kind": kind.map(Kind::as_str),
            "auth": mode.map(Auth::as_str),
            "discovery": state,
            "discovery_error": found_error,
            "origin": origin,
            "generation": generation,
            "covered_from": from.filter(|_| !covered_all),
            "covered_until": until,
            "covered_all": covered_all,
            "last_success_at": success,
            "last_error_code": error,
            "latest_rate": span.or(daily_rate),
            "latest_record_at": latest,
            "refunds_available": kind == Some(Kind::NewApi) && mode == Some(Auth::AccessToken),
            "daily_days": (kind == Some(Kind::Sub2apiRate)).then_some(days),
            "checked_at": checked_at,
        }));
    }
    Ok(out)
}
