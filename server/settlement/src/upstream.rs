//! Upstream deduction feeds: new-api request logs and sub2api rate observations.
//!
//! Sources are discovered automatically from the host's credential list (see
//! `discovery`) and kept in the ledger (`upstream_sources`); credentials are
//! stored as keyring ciphertext and decrypted only to build an outgoing request.
//! Failures are recorded as short codes. Response bodies and credentials never
//! reach logs, audit rows, snapshots or API responses.
mod attempts;
mod discovery;
mod leftover;

use crate::{
    billing::{self, BillRow, Place, RequestDetail, Signature, UsageRow},
    embedded::{FailedAttempt, Hooks, UpstreamAccount},
    error::{Error, Result},
    json::{digest, digest_typed},
    key_requests::{self, KeyRequests},
    keys::Keyring,
    money::{Decimal, from_ratio_ints, valid_decimal_ascii},
    store::{Store, unpack},
    time,
};
pub(crate) use attempts::AttemptFeed;
pub(crate) use discovery::status_list;
pub(crate) use leftover::{CLUE_SPAN, PAIR_SLACK};
use num_bigint::BigInt;
use num_traits::{Signed, Zero};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

type Db = sqlx::SqliteConnection;
type Code = &'static str;

/// Overlap with the previous forward window so late inserts are fetched again.
const OVERLAP: i64 = 120;
/// Upstream writes the log when the request settles; leave a short delay.
const SETTLE_DELAY: i64 = 5;
/// Read-only views tolerate this much lag before reporting a stale feed.
pub(crate) const VIEW_GRACE: i64 = 180;
const DAY: i64 = 86_400;
const PAGE_SIZE: u64 = 100;
/// new-api caps listing totals; a window this large is split before fetching.
const MAX_WINDOW_ROWS: u64 = 10_000;
/// Smallest window (seconds) a too-large listing is split into before giving up.
const MIN_SPLIT: i64 = 60;
const MAX_PAGES: u64 = 200;
/// Equal rate observations at most this far apart (microseconds) extend one span.
const RATE_SPAN_GAP: i64 = 300_000_000;
const MAX_BODY: usize = 16 * 1024 * 1024;
/// Upper bound on the size of an imported CSV file.
pub const MAX_IMPORT_BYTES: u64 = 64 * 1024 * 1024;
/// Background polling: each source on its own schedule, a few at a time.
const POLL_SECONDS: u64 = 60;
const POLL_BACKOFF_SECONDS: u64 = 30;
const POLL_CONCURRENCY: usize = 4;
/// new-api key mode (`/api/log/token`) returns at most this many recent rows.
const KEY_LOG_LIMIT: usize = 1000;
/// The key-mode route is heavily rate limited: poll it every two minutes and never
/// more than once a minute, whoever asks.
const KEY_POLL_SECONDS: u64 = 120;
const KEY_MIN_GAP: Duration = Duration::from_secs(60);
/// Coverage start of a key-mode listing that holds every row the key ever made.
const UNBOUNDED_FROM: i64 = 0;
/// sub2api daily usage (`/v1/usage`) is fetched at most this often.
const DAILY_GAP: Duration = Duration::from_secs(600);
/// The key-mode route; requests to it are counted per site (`key_requests`).
const KEY_LOG: &str = "/api/log/token";
/// Fallback and ceiling for a `Retry-After` pause.
const RETRY_AFTER_DEFAULT: u64 = 60;
const RETRY_AFTER_MAX: u64 = 1200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    NewApi,
    Sub2apiRate,
}

impl Kind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "new_api" => Some(Self::NewApi),
            "sub2api_rate" => Some(Self::Sub2apiRate),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NewApi => "new_api",
            Self::Sub2apiRate => "sub2api_rate",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::NewApi => "上游实扣",
            Self::Sub2apiRate => "倍率估算",
        }
    }
}

/// How a new-api source reads its logs: the account's access token (full history,
/// refunds) or the API key itself (recent consumption only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    AccessToken,
    ApiKey,
}

impl Auth {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "access_token" => Some(Self::AccessToken),
            "api_key" => Some(Self::ApiKey),
            _ => None,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AccessToken => "access_token",
            Self::ApiKey => "api_key",
        }
    }
}

/// Upstream URL for `path`: new-api routes (`/api/...`) hang off the base without a
/// trailing `/v1`; OpenAI-style routes (`/v1/...`) reuse a `/v1` base as is.
fn endpoint(base_url: &str, path: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let prefix = base.strip_suffix("/v1").unwrap_or(base);
    format!("{prefix}{path}")
}

/// Accept only HTTPS origins without embedded credentials (loopback HTTP in tests).
pub fn normalize_base_url(raw: &str, allow_loopback: bool) -> Result<String> {
    let invalid = || Error::invalid("上游地址须为不含登录凭据的 HTTPS 地址");
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 512 {
        return Err(invalid());
    }
    let url = reqwest::Url::parse(raw).map_err(|_| invalid())?;
    let loopback = url.host_str().is_some_and(|host| {
        host.trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    });
    if !(url.scheme() == "https" || (allow_loopback && url.scheme() == "http" && loopback))
        || url.host_str().is_none_or(str::is_empty)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Plain decimal text without exponent or trailing zeros ("0" for zero).
pub fn plain(value: &Decimal) -> String {
    let coeff = value.coeff_bigint();
    if coeff.is_zero() {
        return "0".to_owned();
    }
    let sign = if coeff.is_negative() { "-" } else { "" };
    let mut digits = coeff.abs().to_string();
    let mut scale = value.scale();
    while scale > 0 && digits.ends_with('0') {
        digits.pop();
        scale -= 1;
    }
    if scale <= 0 {
        digits.push_str(&"0".repeat(scale.unsigned_abs() as usize));
        return format!("{sign}{digits}");
    }
    let scale = scale as usize;
    if digits.len() > scale {
        let point = digits.len() - scale;
        format!("{sign}{}.{}", &digits[..point], &digits[point..])
    } else {
        format!("{sign}0.{}{digits}", "0".repeat(scale - digits.len()))
    }
}

fn divide(numer: &Decimal, denom: &Decimal, precision: u32) -> Decimal {
    let scale = numer.scale().max(denom.scale());
    from_ratio_ints(
        &numer.scaled_bigint(scale),
        &denom.scaled_bigint(scale),
        precision,
    )
}

fn quota_amount(quota: i64, per_unit: &BigInt) -> String {
    plain(&from_ratio_ints(&BigInt::from(quota), per_unit, 40))
}

fn integer(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| {
            value
                .as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0 && f.abs() < 9.0e15)
                .map(|f| f as i64)
        })
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
}

fn stamp(seconds: i64) -> Result<String> {
    time::OffsetDateTime::from_unix_timestamp(seconds)
        .map(time::format)
        .map_err(|_| Error::invalid("时间超出范围"))
}

fn unix(value: &str) -> Result<i64> {
    Ok(time::parse(value)?.unix_timestamp())
}

fn now_unix() -> u64 {
    time::OffsetDateTime::now_utc().unix_timestamp().max(0) as u64
}

/// Full-precision instant in microseconds (rate observations keep sub-second time).
fn micros(value: &str) -> Result<i64> {
    Ok(time::timestamp_micros(time::parse(value)?))
}

fn shift(value: &str, seconds: i64) -> Result<String> {
    Ok(time::format(
        time::parse(value)? + time::Duration::seconds(seconds),
    ))
}

/// Scheme, host and port: a credential is only ever sent to the site it was entered for.
pub fn site(base_url: &str) -> Option<String> {
    let url = reqwest::Url::parse(base_url).ok()?;
    Some(format!(
        "{}://{}:{}",
        url.scheme(),
        url.host_str()?,
        url.port_or_known_default()?
    ))
}

/// One refund per original request and refund second, whichever source reported it.
pub(crate) fn refund_key(original_request_id: &str, created_unix: i64) -> String {
    format!("{original_request_id}:{created_unix}")
}

/// Where a stored row came from: API values carry full precision and win over CSV.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    Api,
    Csv,
}

impl Origin {
    fn as_str(self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Csv => "csv",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Record {
    pub request_id: String,
    pub created_at: String,
    pub model: String,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub amount: String,
    /// Tool-call surcharges included in `amount` (USD), not recorded locally;
    /// `None` when unknown (rows stored before schema 11, CSV without 详情).
    pub tool_amount: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refund {
    pub refund_key: String,
    pub original_request_id: String,
    pub refund_amount: String,
    pub created_at: String,
}

#[derive(Default)]
struct WriteStats {
    inserted: u64,
    updated: u64,
    unchanged: u64,
    refunds_inserted: u64,
    refunds_updated: u64,
    refunds_duplicate: u64,
}

impl WriteStats {
    fn changed(&self) -> bool {
        self.inserted + self.updated + self.refunds_inserted + self.refunds_updated > 0
    }
}

type RecordValues = (String, String, i64, i64, i64, i64, String, Option<String>);
type StoredRecord = (
    String,
    String,
    i64,
    i64,
    i64,
    i64,
    String,
    Option<String>,
    String,
);

/// Upsert one generation's rows. API rows replace CSV rows (full precision);
/// CSV rows never overwrite what the API reported. A CSV only fills in a tool fee
/// that is still unknown (`NULL`) and never replaces a known one.
async fn write_records(
    db: &mut Db,
    (account_id, generation): (i64, i64),
    records: &[Record],
    refunds: &[Refund],
    origin: Origin,
) -> Result<WriteStats> {
    let mut stats = WriteStats::default();
    let mut seen = HashSet::new();
    for r in records {
        if !seen.insert(r.request_id.as_str()) {
            stats.unchanged += 1;
            continue;
        }
        let current = sqlx::query_as::<_, StoredRecord>(
            "SELECT created_at,model,input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,amount,tool_amount,origin FROM upstream_records WHERE generation=? AND request_id=?",
        )
        .bind(generation)
        .bind(&r.request_id)
        .fetch_optional(&mut *db)
        .await?;
        match current {
            Some((a, b, c, d, e, f, g, h, stored)) => {
                if origin == Origin::Csv && stored == "api" {
                    if h.is_none() && r.tool_amount.is_some() {
                        sqlx::query(
                            "UPDATE upstream_records SET tool_amount=? WHERE generation=? AND request_id=?",
                        )
                        .bind(&r.tool_amount)
                        .bind(generation)
                        .bind(&r.request_id)
                        .execute(&mut *db)
                        .await?;
                        stats.updated += 1;
                    } else {
                        stats.unchanged += 1;
                    }
                    continue;
                }
                let tool = match origin {
                    Origin::Api => r.tool_amount.clone().or_else(|| h.clone()),
                    Origin::Csv => h.clone().or_else(|| r.tool_amount.clone()),
                };
                let wanted: RecordValues = (
                    r.created_at.clone(),
                    r.model.clone(),
                    r.input_tokens,
                    r.output_tokens,
                    r.cache_read_tokens,
                    r.cache_creation_tokens,
                    r.amount.clone(),
                    tool.clone(),
                );
                let same = (a, b, c, d, e, f, g, h) == wanted;
                if same && stored == origin.as_str() {
                    stats.unchanged += 1;
                    continue;
                }
                sqlx::query(
                    "UPDATE upstream_records SET created_at=?,model=?,input_tokens=?,output_tokens=?,cache_read_tokens=?,cache_creation_tokens=?,amount=?,tool_amount=?,origin=? WHERE generation=? AND request_id=?",
                )
                .bind(&r.created_at)
                .bind(&r.model)
                .bind(r.input_tokens)
                .bind(r.output_tokens)
                .bind(r.cache_read_tokens)
                .bind(r.cache_creation_tokens)
                .bind(&r.amount)
                .bind(&tool)
                .bind(origin.as_str())
                .bind(generation)
                .bind(&r.request_id)
                .execute(&mut *db)
                .await?;
                if same {
                    stats.unchanged += 1;
                } else {
                    stats.updated += 1;
                }
            }
            None => {
                sqlx::query(
                    "INSERT INTO upstream_records(account_id,generation,request_id,created_at,model,input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,amount,tool_amount,origin) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                )
                .bind(account_id)
                .bind(generation)
                .bind(&r.request_id)
                .bind(&r.created_at)
                .bind(&r.model)
                .bind(r.input_tokens)
                .bind(r.output_tokens)
                .bind(r.cache_read_tokens)
                .bind(r.cache_creation_tokens)
                .bind(&r.amount)
                .bind(&r.tool_amount)
                .bind(origin.as_str())
                .execute(&mut *db)
                .await?;
                stats.inserted += 1;
            }
        }
    }
    let mut seen = HashSet::new();
    for f in refunds {
        if !seen.insert(f.refund_key.as_str()) {
            stats.refunds_duplicate += 1;
            continue;
        }
        let current = sqlx::query_as::<_, (String, String)>(
            "SELECT refund_amount,origin FROM upstream_refunds WHERE generation=? AND refund_key=?",
        )
        .bind(generation)
        .bind(&f.refund_key)
        .fetch_optional(&mut *db)
        .await?;
        match current {
            None => {
                sqlx::query(
                    "INSERT INTO upstream_refunds(account_id,generation,refund_key,original_request_id,refund_amount,created_at,origin) VALUES(?,?,?,?,?,?,?)",
                )
                .bind(account_id)
                .bind(generation)
                .bind(&f.refund_key)
                .bind(&f.original_request_id)
                .bind(&f.refund_amount)
                .bind(&f.created_at)
                .bind(origin.as_str())
                .execute(&mut *db)
                .await?;
                stats.refunds_inserted += 1;
            }
            Some((amount, stored))
                if origin == Origin::Api && (stored != "api" || amount != f.refund_amount) =>
            {
                sqlx::query(
                    "UPDATE upstream_refunds SET refund_amount=?,origin='api' WHERE generation=? AND refund_key=?",
                )
                .bind(&f.refund_amount)
                .bind(generation)
                .bind(&f.refund_key)
                .execute(&mut *db)
                .await?;
                if amount == f.refund_amount {
                    stats.refunds_duplicate += 1;
                } else {
                    stats.refunds_updated += 1;
                }
            }
            Some(_) => stats.refunds_duplicate += 1,
        }
    }
    Ok(stats)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct State {
    pub version: i64,
    /// Consumption coverage: what status and settlement checks rely on.
    pub covered_from: Option<String>,
    pub covered_until: Option<String>,
    /// The part of the coverage that includes refunds (token fetches and CSV
    /// imports); key-mode listings extend only the consumption coverage.
    pub refund_from: Option<String>,
    pub refund_until: Option<String>,
    pub last_error_code: Option<String>,
}

type StateValues = (
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Fetch coverage of one source generation.
async fn load_state(db: &mut Db, generation: i64) -> Result<Option<State>> {
    Ok(sqlx::query_as::<_, StateValues>(
        "SELECT version,covered_from,covered_until,refund_from,refund_until FROM upstream_state WHERE generation=?",
    )
    .bind(generation)
    .fetch_optional(&mut *db)
    .await?
    .map(
        |(version, covered_from, covered_until, refund_from, refund_until)| State {
            version,
            covered_from,
            covered_until,
            refund_from,
            refund_until,
            last_error_code: None,
        },
    ))
}

/// Coverage to store: consumption always, refunds only when the fetch saw them.
struct Coverage<'a> {
    covered: (&'a str, &'a str),
    refunds: Option<(&'a str, &'a str)>,
}

async fn save_state(
    db: &mut Db,
    (account_id, generation): (i64, i64),
    kind: Kind,
    coverage: Coverage<'_>,
    changed: bool,
) -> Result<()> {
    let (refund_from, refund_until) = coverage.refunds.unzip();
    sqlx::query(
        "INSERT INTO upstream_state(generation,account_id,kind,covered_from,covered_until,refund_from,refund_until,version) VALUES(?,?,?,?,?,?,?,?) \
         ON CONFLICT(generation) DO UPDATE SET covered_from=excluded.covered_from,covered_until=excluded.covered_until, \
         refund_from=CASE WHEN ? THEN excluded.refund_from ELSE upstream_state.refund_from END, \
         refund_until=CASE WHEN ? THEN excluded.refund_until ELSE upstream_state.refund_until END, \
         version=upstream_state.version+excluded.version",
    )
    .bind(generation)
    .bind(account_id)
    .bind(kind.as_str())
    .bind(coverage.covered.0)
    .bind(coverage.covered.1)
    .bind(refund_from)
    .bind(refund_until)
    .bind(i64::from(changed))
    .bind(coverage.refunds.is_some())
    .bind(coverage.refunds.is_some())
    .execute(&mut *db)
    .await?;
    Ok(())
}

/// Outcome of the sub2api daily-usage request, kept apart from the rate request.
async fn mark_daily(store: &Store, source: &SourceRow, error: Option<Code>) -> Result<()> {
    let mut db = store.write().await?;
    sqlx::query(
        "INSERT INTO upstream_state(generation,account_id,kind,daily_error_code) VALUES(?,?,?,?) \
         ON CONFLICT(generation) DO UPDATE SET daily_error_code=excluded.daily_error_code",
    )
    .bind(source.generation)
    .bind(source.account_id)
    .bind(source.kind.as_str())
    .bind(error)
    .execute(&mut *db)
    .await?;
    db.commit().await?;
    Ok(())
}

async fn mark_attempt(store: &Store, source: &SourceRow, error: Option<Code>) -> Result<()> {
    let now = time::now();
    let mut db = store.write().await?;
    sqlx::query(
        "INSERT INTO upstream_state(generation,account_id,kind,last_attempt_at,last_success_at,last_error_code) VALUES(?,?,?,?,?,?) \
         ON CONFLICT(generation) DO UPDATE SET last_attempt_at=excluded.last_attempt_at,last_success_at=coalesce(excluded.last_success_at,upstream_state.last_success_at),last_error_code=excluded.last_error_code",
    )
    .bind(source.generation)
    .bind(source.account_id)
    .bind(source.kind.as_str())
    .bind(&now)
    .bind(error.is_none().then_some(&now))
    .bind(error)
    .execute(&mut *db)
    .await?;
    db.commit().await?;
    Ok(())
}

#[derive(Clone)]
struct SourceRow {
    account_id: i64,
    kind: Kind,
    base_url: String,
    /// Sealed API key (`sk-…`): sub2api requests and new-api key mode.
    credential: Option<String>,
    /// Sealed new-api access token for `/api/log/self`.
    access_token: Option<String>,
    auth: Option<Auth>,
    /// Origin the access token was issued for (`None`: the stored base URL's).
    token_origin: Option<String>,
    token_name: Option<String>,
    user_id: Option<String>,
    enabled: bool,
    version: i64,
    generation: i64,
}

impl SourceRow {
    /// The access token is only ever sent to the site it was stored for.
    fn token_usable(&self) -> bool {
        self.access_token.is_some()
            && self.token_origin.clone().or_else(|| site(&self.base_url)) == site(&self.base_url)
    }
    /// The log mode a fetch uses now: the access token unless it was rejected.
    fn mode(&self) -> Option<Auth> {
        mode_of(
            self.kind,
            self.auth,
            self.token_usable(),
            self.credential.is_some(),
        )
    }
}

/// Log mode from stored settings: the access token unless it was rejected (or is
/// missing), then the API key; sub2api always reads with its key.
fn mode_of(kind: Kind, auth: Option<Auth>, token: bool, key: bool) -> Option<Auth> {
    match kind {
        Kind::Sub2apiRate => key.then_some(Auth::ApiKey),
        Kind::NewApi if token && (auth != Some(Auth::ApiKey) || !key) => Some(Auth::AccessToken),
        Kind::NewApi => key.then_some(Auth::ApiKey),
    }
}

type SourceValues = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
    i64,
);

async fn load_source(db: &mut Db, account_id: i64) -> Result<Option<SourceRow>> {
    let row = sqlx::query_as::<_, SourceValues>(
        "SELECT kind,base_url,credential,access_token,auth,token_origin,token_name,user_id,enabled,version,generation FROM upstream_sources WHERE account_id=?",
    )
    .bind(account_id)
    .fetch_optional(&mut *db)
    .await?;
    Ok(row.and_then(
        |(
            kind,
            base_url,
            credential,
            access_token,
            auth,
            token_origin,
            token_name,
            user_id,
            enabled,
            version,
            generation,
        )| {
            Some(SourceRow {
                account_id,
                kind: Kind::parse(&kind)?,
                base_url,
                credential,
                access_token,
                auth: auth.as_deref().and_then(Auth::parse),
                token_origin,
                token_name,
                user_id,
                enabled: enabled == 1,
                version,
                generation,
            })
        },
    ))
}

/// A fetch belongs to the source version it started with: results for a source
/// that was re-pointed, switched between token and key mode, re-enabled, deleted
/// or disabled in the meantime are discarded.
async fn source_current(db: &mut Db, source: &SourceRow) -> Result<bool> {
    Ok(sqlx::query_as::<_, (i64, i64)>(
        "SELECT generation,version FROM upstream_sources WHERE account_id=? AND enabled=1",
    )
    .bind(source.account_id)
    .fetch_optional(&mut *db)
    .await?
        == Some((source.generation, source.version)))
}

/// Earliest instant still needed by an open cycle that allocates by upstream deductions.
async fn needed_from(db: &mut Db, account_id: i64) -> Result<Option<i64>> {
    let start = sqlx::query_scalar::<_, Option<String>>(
        "SELECT MIN(start) FROM cycles WHERE account_id=? AND status='open' AND vendor_period_id IS NULL AND cost_source='manual' AND manual_basis_id IS NULL AND upstream_basis='auto'",
    )
    .bind(account_id)
    .fetch_one(&mut *db)
    .await?;
    start.map(|s| Ok(unix(&s)? - PAIR_SLACK)).transpose()
}

fn segments(from: i64, to: i64) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    let mut a = from;
    while a <= to {
        let b = (a + DAY).min(to);
        out.push((a, b));
        if b == to {
            break;
        }
        a = b;
    }
    out
}

fn parse_other(value: &Value) -> std::result::Result<Value, Code> {
    match value {
        Value::Null => Ok(json!({})),
        Value::String(s) if s.trim().is_empty() => Ok(json!({})),
        Value::String(s) => serde_json::from_str::<Value>(s)
            .ok()
            .filter(Value::is_object)
            .ok_or("bad_json"),
        Value::Object(_) => Ok(value.clone()),
        _ => Err("bad_json"),
    }
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// A JSON number or numeric string as an exact decimal.
fn decimal(value: &Value) -> Option<Decimal> {
    let raw = match value {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_owned(),
        _ => return None,
    };
    Decimal::parse(&raw).ok()
}

fn non_negative(value: &Decimal) -> bool {
    value.positive() || value.is_zero()
}

fn whole(value: i64) -> Decimal {
    Decimal::parse(&value.to_string()).unwrap_or_else(|_| Decimal::zero())
}

/// Tool-call surcharges of one new-api log row in USD:
/// `Σ count × price / 1000 × group ratio`, where `price` is per thousand calls and
/// the group ratio is `user_group_ratio` unless that is unset (-1), else `group_ratio`.
/// Never more than the row's whole amount.
fn tool_surcharge(other: &Value, gross: &Decimal) -> Decimal {
    let Some(items) = other["tool_surcharges"].as_array() else {
        return Decimal::zero();
    };
    let mut total = Decimal::zero();
    for item in items {
        let count = integer(&item["count"]).unwrap_or(0).max(0);
        if let Some(price) = decimal(&item["price"]).filter(non_negative) {
            total.add(&price.multiply(&whole(count)));
        }
    }
    if total.is_zero() {
        return total;
    }
    let ratio = decimal(&other["user_group_ratio"])
        .filter(non_negative)
        .or_else(|| decimal(&other["group_ratio"]).filter(non_negative))
        .unwrap_or_else(|| whole(1));
    let tool = divide(&total.multiply(&ratio), &whole(1000), 40);
    if non_negative(&gross.subtract(&tool)) {
        tool
    } else {
        gross.clone()
    }
}

/// Tool-call fees in a CSV detail cell: every `<name> 调用 <N> 次，调用花费 [$＄]<amount>`.
/// The amount must be a plain decimal (at most six places) ending the cell or
/// followed by a separator; anything else makes the cell invalid.
fn csv_tool_amount(detail: &str) -> Option<Decimal> {
    let mut total = Decimal::zero();
    for part in detail.split("调用花费").skip(1) {
        let rest = part.trim_start();
        let rest = rest.strip_prefix('$').or_else(|| rest.strip_prefix('＄'))?;
        let end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let (number, tail) = rest.split_at(end);
        if !valid_decimal_ascii(number, 12, 6, false)
            || !(tail.is_empty()
                || tail.starts_with(|c: char| c.is_whitespace() || "，,；;。、|".contains(c)))
        {
            return None;
        }
        total.add(&Decimal::parse(number).ok()?);
    }
    Some(total)
}

fn parse_consumption(item: &Value, per_unit: &BigInt) -> std::result::Result<Record, Code> {
    let request_id = nonempty(&item["request_id"]).ok_or("missing_request_id")?;
    let created = integer(&item["created_at"]).ok_or("bad_json")?;
    let quota = integer(&item["quota"])
        .filter(|q| *q >= 0)
        .ok_or("bad_json")?;
    let other = parse_other(&item["other"])?;
    let amount = from_ratio_ints(&BigInt::from(quota), per_unit, 40);
    let tool = tool_surcharge(&other, &amount);
    let count = |v: &Value| integer(v).unwrap_or(0).max(0);
    let prompt = count(&item["prompt_tokens"]);
    let cache_read = count(&other["cache_tokens"]);
    let anthropic = other["claude"] == true || other["usage_semantic"] == "anthropic";
    Ok(Record {
        request_id: request_id.to_owned(),
        created_at: stamp(created).map_err(|_| "bad_json")?,
        model: item["model_name"].as_str().unwrap_or("").to_owned(),
        input_tokens: if anthropic {
            prompt
        } else {
            (prompt - cache_read).max(0)
        },
        output_tokens: count(&item["completion_tokens"]),
        cache_read_tokens: cache_read,
        cache_creation_tokens: count(&other["cache_creation_tokens"]),
        amount: plain(&amount),
        tool_amount: Some(plain(&tool)),
    })
}

fn parse_refund(item: &Value, per_unit: &BigInt) -> std::result::Result<Refund, Code> {
    let other = parse_other(&item["other"])?;
    let original = nonempty(&other["original_request_id"])
        .or_else(|| nonempty(&item["request_id"]))
        .ok_or("missing_request_id")?;
    let created = integer(&item["created_at"]).ok_or("bad_json")?;
    let quota = integer(&other["refund_quota"])
        .or_else(|| integer(&item["quota"]))
        .filter(|q| *q >= 0)
        .ok_or("bad_json")?;
    Ok(Refund {
        refund_key: refund_key(original, created),
        original_request_id: original.to_owned(),
        refund_amount: quota_amount(quota, per_unit),
        created_at: stamp(created).map_err(|_| "bad_json")?,
    })
}

/// new-api `/api/status`: a positive `data.quota_per_unit` (an explicit
/// `success: false` is a failure). Identification and fetches share this rule.
fn parse_quota_per_unit(body: &Value) -> std::result::Result<BigInt, Code> {
    if body["success"] == false {
        return Err("success_false");
    }
    integer(&body["data"]["quota_per_unit"])
        .filter(|v| *v > 0)
        .map(BigInt::from)
        .ok_or("bad_status")
}

/// A refusal of the access token itself (not of the request): new-api answers
/// 401/403, or `success: false` with a login or access-token message.
fn denied_message(body: &Value) -> bool {
    let message = body["message"].as_str().unwrap_or("").to_lowercase();
    [
        "access token",
        "access_token",
        "未登录",
        "无权进行此操作",
        "unauthorized",
        "new-api-user",
    ]
    .iter()
    .any(|needle| message.contains(needle))
}

/// One page of a paginated new-api log listing: `(items, total, page)`.
fn log_page(body: &Value) -> std::result::Result<(Vec<Value>, u64, Option<u64>), Code> {
    if body["success"] != true {
        return Err("success_false");
    }
    let data = body["data"].as_object().ok_or("bad_json")?;
    let items = data
        .get("items")
        .and_then(Value::as_array)
        .ok_or("bad_json")?;
    let number = |key: &str| {
        data.get(key)
            .and_then(integer)
            .and_then(|v| u64::try_from(v).ok())
    };
    let total = number("total").ok_or("bad_json")?;
    Ok((items.clone(), total, number("page")))
}

/// Identity of a listed row across pages: consumption rows by request ID; refund
/// rows by their whole content (several refunds may share one original request).
fn row_identity(log_type: u8, item: &Value) -> std::result::Result<String, Code> {
    if log_type == 2 {
        return nonempty(&item["request_id"])
            .map(str::to_owned)
            .ok_or("missing_request_id");
    }
    let mut row = item.clone();
    if let Some(object) = row.as_object_mut() {
        object.remove("id");
    }
    Ok(digest(&row))
}

/// sub2api `/v1/sub2api/billing`; identification and fetches share this rule.
fn parse_rate(body: &Value) -> std::result::Result<(String, String), Code> {
    if body
        .get("object")
        .is_some_and(|o| o != "sub2api.key_billing")
    {
        return Err("bad_json");
    }
    let raw = match &body["effective_rate_multiplier"] {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.trim().to_owned(),
        _ => return Err("bad_json"),
    };
    let rate = Decimal::parse(&raw).map_err(|_| "bad_json")?;
    let observed = body["observed_at"]
        .as_str()
        .and_then(|s| time::parse(s).ok())
        .map(time::format)
        .ok_or("bad_json")?;
    Ok((plain(&rate), observed))
}

/// Record an observed rate. Whether it can change a result: extending a span only
/// does once the ledger holds a record in the time it adds, and a record that
/// arrives later raises the version of its root.
async fn record_rate(db: &mut Db, source: &SourceRow, rate: &str, observed: &str) -> Result<bool> {
    let last = sqlx::query_as::<_, (i64, String, String)>(
        "SELECT id,rate,end_at FROM upstream_rate_spans WHERE generation=? ORDER BY end_at DESC,id DESC LIMIT 1",
    )
    .bind(source.generation)
    .fetch_optional(&mut *db)
    .await?;
    let observed_at = micros(observed)?;
    match last {
        Some((_, _, end)) if observed_at <= micros(&end)? => Ok(false),
        Some((id, last_rate, end))
            if last_rate == rate && observed_at - micros(&end)? <= RATE_SPAN_GAP =>
        {
            sqlx::query("UPDATE upstream_rate_spans SET end_at=? WHERE id=?")
                .bind(observed)
                .bind(id)
                .execute(&mut *db)
                .await?;
            Ok(sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM usage WHERE root_id=? AND created_at>? AND created_at<=?)",
            )
            .bind(source.account_id)
            .bind(end)
            .bind(observed)
            .fetch_one(&mut *db)
            .await?)
        }
        _ => {
            sqlx::query(
                "INSERT INTO upstream_rate_spans(account_id,generation,rate,start_at,end_at) VALUES(?,?,?,?,?)",
            )
            .bind(source.account_id)
            .bind(source.generation)
            .bind(rate)
            .bind(observed)
            .bind(observed)
            .execute(&mut *db)
            .await?;
            Ok(true)
        }
    }
}

type Fetched<T> = Result<std::result::Result<T, Code>>;

/// Next value of the ledger-wide sequence: versions and generations are never reused,
/// so fetches or previews aimed at a disabled or re-pointed source cannot match a new one.
pub(crate) async fn next_sequence(db: &mut Db) -> Result<i64> {
    Ok(sqlx::query_scalar::<_, i64>(
        "UPDATE upstream_sequence SET value=value+1 WHERE id=1 RETURNING value",
    )
    .fetch_one(&mut *db)
    .await?)
}

/// One day of sub2api usage for the key (`/v1/usage` `daily_usage[]`).
struct Daily {
    date: String,
    requests: i64,
    cost: String,
    actual_cost: String,
}

fn parse_daily(body: &Value) -> std::result::Result<Vec<Daily>, Code> {
    let days = body["daily_usage"].as_array().ok_or("bad_json")?;
    days.iter()
        .map(|day| {
            let date = day["date"]
                .as_str()
                .and_then(time::parse_date)
                .map(time::format_date)
                .ok_or("bad_json")?;
            let amount = |key: &str| {
                decimal(&day[key])
                    .filter(non_negative)
                    .map(|v| plain(&v))
                    .ok_or("bad_json")
            };
            Ok(Daily {
                date,
                requests: integer(&day["requests"]).unwrap_or(0).max(0),
                cost: amount("cost")?,
                actual_cost: amount("actual_cost")?,
            })
        })
        .collect()
}

/// Background polling state of one source, kept in memory.
struct Due {
    next: std::time::Instant,
    failures: u32,
    running: bool,
}

/// In-memory request pacing of one source.
#[derive(Default)]
struct Pace {
    /// `Retry-After` from the upstream: no request before this instant.
    retry_until: Option<std::time::Instant>,
    key_fetched: Option<std::time::Instant>,
    daily_fetched: Option<std::time::Instant>,
}

pub struct Upstream {
    cipher: Arc<Keyring>,
    client: reqwest::Client,
    allow_loopback: bool,
    discovery: Option<Arc<dyn Hooks>>,
    locks: std::sync::Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>,
    schedule: std::sync::Mutex<HashMap<i64, Due>>,
    permits: Arc<tokio::sync::Semaphore>,
    pace: std::sync::Mutex<HashMap<i64, Pace>>,
    identities: std::sync::Mutex<HashMap<i64, discovery::Identity>>,
    companion_state: std::sync::Mutex<discovery::CompanionState>,
    discovering: tokio::sync::Mutex<()>,
    attempts: Option<Arc<dyn Hooks>>,
    /// Held while the log is read, with requests of the host that are not saved yet.
    reading_attempts: tokio::sync::Mutex<Vec<FailedAttempt>>,
    /// Shared with the host, which asks the same sites about its keys.
    pub key_requests: Arc<KeyRequests>,
}

/// Join new coverage with the stored one when they overlap or touch (whole
/// seconds); of two disjoint ranges the one reaching later is kept.
fn combine(stored: (Option<i64>, Option<i64>), (from, until): (i64, i64)) -> (i64, i64) {
    match stored {
        (Some(f), Some(u)) if from <= u + 1 && f <= until + 1 => (f.min(from), u.max(until)),
        (Some(f), Some(u)) if u > until => (f, u),
        _ => (from, until),
    }
}

fn seconds(from: Option<&str>, until: Option<&str>) -> Result<(Option<i64>, Option<i64>)> {
    Ok((from.map(unix).transpose()?, until.map(unix).transpose()?))
}

/// Refusals of the access token by `/api/log/self`: the source falls back to key mode.
fn token_rejected(code: Code) -> bool {
    matches!(code, "token_http_401" | "token_http_403" | "token_denied")
}

/// Seconds asked for by a `Retry-After` header; a bare 429 waits for `bare`.
fn retry_after(headers: &reqwest::header::HeaderMap, status: u16, bare: u64) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| key_requests::retry_after(v, std::time::SystemTime::now()))
        .or((status == 429).then_some(bare))
}

impl Upstream {
    pub fn new(
        cipher: Arc<Keyring>,
        allow_loopback: bool,
        discovery: Option<Arc<dyn Hooks>>,
    ) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(5))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| {
                tracing::error!(error = %err, "upstream http client initialization failed");
                Error::unavailable()
            })?;
        Ok(Self {
            cipher,
            client,
            allow_loopback,
            discovery,
            locks: std::sync::Mutex::new(HashMap::new()),
            schedule: std::sync::Mutex::new(HashMap::new()),
            permits: Arc::new(tokio::sync::Semaphore::new(POLL_CONCURRENCY)),
            pace: std::sync::Mutex::new(HashMap::new()),
            identities: std::sync::Mutex::new(HashMap::new()),
            companion_state: std::sync::Mutex::new(discovery::CompanionState::default()),
            discovering: tokio::sync::Mutex::new(()),
            attempts: None,
            reading_attempts: Default::default(),
            key_requests: Default::default(),
        })
    }
    pub fn allow_loopback(&self) -> bool {
        self.allow_loopback
    }
    /// Whether automatic discovery is configured for this instance.
    pub(crate) fn discovers(&self) -> bool {
        self.discovery.is_some()
    }
    pub(crate) fn seal(&self, credential: &str) -> String {
        self.cipher.encrypt(credential.as_bytes())
    }
    fn open(&self, sealed: Option<&str>) -> Option<String> {
        sealed
            .and_then(|s| self.cipher.decrypt(s).ok())
            .and_then(|plain| String::from_utf8(plain).ok())
    }
    fn lock(&self, account_id: i64) -> Arc<tokio::sync::Mutex<()>> {
        self.locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(account_id)
            .or_default()
            .clone()
    }
    fn with_pace<R>(&self, account_id: i64, f: impl FnOnce(&mut Pace) -> R) -> R {
        f(self
            .pace
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(account_id)
            .or_default())
    }
    fn paused_until(&self, account_id: i64) -> Option<std::time::Instant> {
        self.with_pace(account_id, |p| p.retry_until)
            .filter(|until| *until > std::time::Instant::now())
    }
    fn pause(&self, account_id: i64, seconds: u64) {
        let pause = Duration::from_secs(seconds.clamp(1, RETRY_AFTER_MAX));
        self.with_pace(account_id, |p| {
            p.retry_until = Some(std::time::Instant::now() + pause);
        });
    }
    /// Whether a paced request may go out: the last one is at least `gap` old.
    fn due(
        &self,
        account_id: i64,
        gap: Duration,
        slot: fn(&mut Pace) -> &mut Option<std::time::Instant>,
    ) -> bool {
        self.with_pace(account_id, |p| slot(p).is_none_or(|at| at.elapsed() >= gap))
    }
    /// Note a paced request as it is sent.
    fn sent(&self, account_id: i64, slot: fn(&mut Pace) -> &mut Option<std::time::Instant>) {
        self.with_pace(account_id, |p| *slot(p) = Some(std::time::Instant::now()));
    }
    /// Poll interval for the source's current read mode.
    async fn interval(&self, store: &Store, account_id: i64) -> u64 {
        let source = match store.read().await {
            Ok(mut db) => {
                let source = load_source(&mut db, account_id).await.ok().flatten();
                let _ = db.commit().await;
                source
            }
            Err(_) => None,
        };
        match source {
            Some(s) if s.kind == Kind::NewApi && s.mode() == Some(Auth::ApiKey) => KEY_POLL_SECONDS,
            _ => POLL_SECONDS,
        }
    }

    /// Start a poll for every enabled source in scope with a credential whose own
    /// schedule is due. Each source backs off on its own failures and honours `Retry-After`;
    /// key-mode new-api sources poll every two minutes, the others every minute.
    /// At most a few run at once, so a slow or failing source never delays the
    /// others. Returns the started tasks without waiting for them.
    pub async fn tick(self: &Arc<Self>, store: &Store) -> Result<Vec<tokio::task::JoinHandle<()>>> {
        let mut db = store.read().await?;
        let in_scope = discovery::scope(&mut db).await?;
        let mut ids: Vec<i64> = sqlx::query_scalar(
            "SELECT account_id FROM upstream_sources WHERE enabled=1 AND (credential IS NOT NULL OR access_token IS NOT NULL) ORDER BY account_id",
        )
        .fetch_all(&mut *db)
        .await?;
        db.commit().await?;
        ids.retain(|id| in_scope.contains(id));
        let now = std::time::Instant::now();
        let mut started = Vec::new();
        let mut schedule = self.schedule.lock().unwrap_or_else(|e| e.into_inner());
        let active: HashSet<i64> = ids.iter().copied().collect();
        schedule.retain(|id, due| due.running || active.contains(id));
        for id in ids {
            let due = schedule.entry(id).or_insert(Due {
                next: now,
                failures: 0,
                running: false,
            });
            if due.running || due.next > now {
                continue;
            }
            due.running = true;
            let this = self.clone();
            let store = store.clone();
            started.push(tokio::spawn(async move {
                let ok = match this.permits.clone().acquire_owned().await {
                    Ok(_permit) => this.refresh(&store, id).await.is_ok(),
                    Err(_) => false,
                };
                // Schedule by the mode the source reads with now (a fetch may
                // have fallen back from token to key mode).
                let interval = this.interval(&store, id).await;
                let paused = this.paused_until(id);
                let mut schedule = this.schedule.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(due) = schedule.get_mut(&id) {
                    due.running = false;
                    due.failures = if ok { 0 } else { (due.failures + 1).min(4) };
                    let next = std::time::Instant::now()
                        + Duration::from_secs(
                            interval + u64::from(due.failures) * POLL_BACKOFF_SECONDS,
                        );
                    due.next = paused.map_or(next, |until| until.max(next));
                }
            }));
        }
        Ok(started)
    }

    /// Fetch what open cycles still need. Concurrent calls for one source are
    /// serialized and a later caller skips work an earlier call already covered.
    /// Key-mode new-api sources are asked at most once a minute, and no request
    /// is sent while an upstream `Retry-After` pause lasts.
    pub async fn refresh(&self, store: &Store, account_id: i64) -> Result<()> {
        let requested = unix(&time::now())? - SETTLE_DELAY;
        let lock = self.lock(account_id);
        let _guard = lock.lock().await;
        let mut db = store.read().await?;
        let source = load_source(&mut db, account_id).await?;
        let Some((source, mode)) = source
            .filter(|s| s.enabled)
            .and_then(|s| s.mode().map(|mode| (s, mode)))
        else {
            db.commit().await?;
            return Ok(());
        };
        let state = load_state(&mut db, source.generation).await?;
        let needed = needed_from(&mut db, account_id).await?;
        db.commit().await?;
        if self.paused_until(account_id).is_some() {
            return Ok(());
        }
        let mut source = source;
        let outcome = match (source.kind, mode) {
            (Kind::NewApi, Auth::AccessToken) => {
                let Some(token) = self.open(source.access_token.as_deref()) else {
                    return self.fail(store, &source, "credential_unreadable").await;
                };
                match self
                    .refresh_new_api(store, &source, &token, state.clone(), needed, requested)
                    .await?
                {
                    Err(code) if token_rejected(code) && source.credential.is_some() => {
                        // Read with the key from now on; the source version changes,
                        // so continue with the stored row as it is now.
                        if !self.reject_token(store, &source, code).await? {
                            return Ok(());
                        }
                        let mut db = store.read().await?;
                        let reloaded = load_source(&mut db, account_id).await?;
                        db.commit().await?;
                        let Some(reloaded) = reloaded.filter(|s| s.enabled) else {
                            return Ok(());
                        };
                        source = reloaded;
                        let Some(key) = self.open(source.credential.as_deref()) else {
                            return self.fail(store, &source, "credential_unreadable").await;
                        };
                        self.refresh_key_mode(store, &source, &key, needed).await?
                    }
                    other => other,
                }
            }
            (Kind::NewApi, Auth::ApiKey) => {
                let Some(key) = self.open(source.credential.as_deref()) else {
                    return self.fail(store, &source, "credential_unreadable").await;
                };
                self.refresh_key_mode(store, &source, &key, needed).await?
            }
            (Kind::Sub2apiRate, _) => {
                let Some(key) = self.open(source.credential.as_deref()) else {
                    return self.fail(store, &source, "credential_unreadable").await;
                };
                // The rate and the daily summary are due and recorded separately;
                // only a `Retry-After` pause is shared.
                let rate = self.refresh_rate(store, &source, &key, state).await?;
                match self.refresh_daily(store, &source, &key).await? {
                    Ok(Some(())) => mark_daily(store, &source, None).await?,
                    Ok(None) => {}
                    Err(code) => {
                        tracing::warn!(account_id, code, "upstream daily usage fetch failed");
                        mark_daily(store, &source, Some(code)).await?;
                    }
                }
                rate
            }
        };
        match outcome {
            Ok(true) => mark_attempt(store, &source, None).await,
            Ok(false) => Ok(()),
            Err(code) => self.fail(store, &source, code).await,
        }
    }

    async fn fail(&self, store: &Store, source: &SourceRow, code: Code) -> Result<()> {
        tracing::warn!(
            account_id = source.account_id,
            kind = source.kind.as_str(),
            code,
            "upstream fetch failed"
        );
        mark_attempt(store, source, Some(code)).await?;
        Err(Error::new(503, "上游记录抓取失败"))
    }

    /// The access token was refused: read with the API key from now on (until the
    /// next identification or a new token) and say why.
    async fn reject_token(&self, store: &Store, source: &SourceRow, code: Code) -> Result<bool> {
        tracing::warn!(
            account_id = source.account_id,
            code,
            "upstream access token rejected; using key mode"
        );
        let mut db = store.write().await?;
        let current = source_current(&mut db, source).await?;
        if current {
            let version = next_sequence(&mut db).await?;
            sqlx::query(
                "UPDATE upstream_sources SET auth='api_key',version=?,updated_at=? WHERE account_id=?",
            )
            .bind(version)
            .bind(time::now())
            .bind(source.account_id)
            .execute(&mut *db)
            .await?;
            sqlx::query(
                "UPDATE upstream_discovery SET auth='api_key',error=?,updated_at=? WHERE account_id=?",
            )
            .bind(format!(
                "token_rejected:{}",
                code.strip_prefix("token_").unwrap_or(code)
            ))
            .bind(time::now())
            .bind(source.account_id)
            .execute(&mut *db)
            .await?;
        }
        db.commit().await?;
        Ok(current)
    }

    fn get(&self, source: &SourceRow, path: &str, token: Option<&str>) -> reqwest::RequestBuilder {
        self.request(&source.base_url, path, token, source.user_id.as_deref())
    }

    fn request(
        &self,
        base_url: &str,
        path: &str,
        token: Option<&str>,
        user_id: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .get(endpoint(base_url, path))
            .header("Accept", "application/json");
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(user_id) = user_id {
            request = request.header("New-Api-User", user_id);
        }
        request
    }

    /// Send a request and read a JSON body of bounded size. A `Retry-After` (or a
    /// bare 429) pauses every request to this source for that long.
    async fn send(
        &self,
        account_id: i64,
        request: reqwest::RequestBuilder,
    ) -> std::result::Result<Value, Code> {
        self.send_counted(account_id, request, None).await
    }

    /// Like `send`, for a request to the key-mode route of `key_site`: without room
    /// there the source pauses as after a 429, and a 429 pauses the whole site.
    async fn send_counted(
        &self,
        account_id: i64,
        request: reqwest::RequestBuilder,
        key_site: Option<&str>,
    ) -> std::result::Result<Value, Code> {
        let failure = |err: reqwest::Error| {
            if err.is_timeout() {
                "timeout"
            } else {
                "network"
            }
        };
        // Every request to an account honours its `Retry-After` pause.
        if self.paused_until(account_id).is_some() {
            return Err("http_429");
        }
        if let Some(site) = key_site {
            let now = now_unix();
            if let Err(until) = self.key_requests.take(site, false, now) {
                self.pause(account_id, until.saturating_sub(now));
                return Err("http_429");
            }
        }
        let mut response = request.send().await.map_err(failure)?;
        let status = response.status();
        if !status.is_success() {
            let bare = if key_site.is_some() {
                key_requests::COOLDOWN
            } else {
                RETRY_AFTER_DEFAULT
            };
            if let Some(wait) = retry_after(response.headers(), status.as_u16(), bare) {
                self.pause(account_id, wait);
                if let (Some(site), 429) = (key_site, status.as_u16()) {
                    tracing::warn!(
                        account_id,
                        endpoint = KEY_LOG,
                        retry_seconds = wait,
                        "upstream rate limited"
                    );
                    let now = now_unix();
                    self.key_requests.pause(site, now.saturating_add(wait));
                }
            }
            return Err(match status.as_u16() {
                401 => "http_401",
                403 => "http_403",
                404 => "http_404",
                429 => "http_429",
                500..=599 => "http_5xx",
                _ => "http_4xx",
            });
        }
        if response
            .content_length()
            .is_some_and(|len| len > MAX_BODY as u64)
        {
            return Err("too_large");
        }
        // Read chunk by chunk so a body without Content-Length cannot grow past the limit.
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failure)? {
            if bytes.len() + chunk.len() > MAX_BODY {
                return Err("too_large");
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| "bad_json")
    }

    async fn quota_per_unit(&self, source: &SourceRow) -> std::result::Result<BigInt, Code> {
        let body = self
            .send(source.account_id, self.get(source, "/api/status", None))
            .await?;
        parse_quota_per_unit(&body)
    }

    async fn fetch_logs(
        &self,
        source: &SourceRow,
        token: &str,
        log_type: u8,
        from: i64,
        to: i64,
    ) -> std::result::Result<Vec<Value>, Code> {
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let mut expected: Option<u64> = None;
        for page in 1..=MAX_PAGES {
            let mut query = vec![
                ("type", log_type.to_string()),
                ("start_timestamp", from.to_string()),
                ("end_timestamp", to.to_string()),
                ("p", page.to_string()),
                ("page_size", PAGE_SIZE.to_string()),
            ];
            if let Some(name) = &source.token_name {
                query.push(("token_name", name.clone()));
            }
            let body = self
                .send(
                    source.account_id,
                    self.get(source, "/api/log/self", Some(token)).query(&query),
                )
                .await
                .map_err(|code| match code {
                    "http_401" => "token_http_401",
                    "http_403" => "token_http_403",
                    other => other,
                })?;
            if body["success"] == false && denied_message(&body) {
                return Err("token_denied");
            }
            let (page_items, total, returned_page) = log_page(&body)?;
            if total >= MAX_WINDOW_ROWS {
                return Err("window_too_large");
            }
            if returned_page != Some(page) || expected.is_some_and(|t| t != total) {
                return Err("incomplete_pages");
            }
            expected = Some(total);
            for item in &page_items {
                if !seen.insert(row_identity(log_type, item)?) {
                    return Err("incomplete_pages");
                }
            }
            let empty = page_items.is_empty();
            items.extend(page_items);
            if items.len() as u64 >= total || empty {
                break;
            }
        }
        if items.len() as u64 != expected.unwrap_or(0) {
            return Err("incomplete_pages");
        }
        Ok(items)
    }

    /// A listing too large for one window is split in halves (inclusive whole
    /// seconds, no overlap) down to `MIN_SPLIT` seconds.
    async fn fetch_split(
        &self,
        source: &SourceRow,
        token: &str,
        log_type: u8,
        from: i64,
        to: i64,
    ) -> std::result::Result<Vec<Value>, Code> {
        let mut pending = vec![(from, to)];
        let mut items = Vec::new();
        while let Some((a, b)) = pending.pop() {
            match self.fetch_logs(source, token, log_type, a, b).await {
                Ok(found) => items.extend(found),
                Err("window_too_large") if b - a + 1 >= 2 * MIN_SPLIT => {
                    let mid = a + (b - a) / 2;
                    pending.push((mid + 1, b));
                    pending.push((a, mid));
                }
                Err(code) => return Err(code),
            }
        }
        Ok(items)
    }

    async fn fetch_window(
        &self,
        source: &SourceRow,
        token: &str,
        from: i64,
        to: i64,
        per_unit: &BigInt,
    ) -> std::result::Result<(Vec<Record>, Vec<Refund>), Code> {
        let consumption = self.fetch_split(source, token, 2, from, to).await?;
        let refunds = self.fetch_split(source, token, 6, from, to).await?;
        let of_type =
            |item: &&Value, expected: i64| integer(&item["type"]).is_none_or(|t| t == expected);
        let records = consumption
            .iter()
            .filter(|item| of_type(item, 2))
            .map(|item| parse_consumption(item, per_unit))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let refunds = refunds
            .iter()
            .filter(|item| of_type(item, 6))
            .map(|item| parse_refund(item, per_unit))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok((records, refunds))
    }

    /// Store one fetched batch. Token listings carry refunds, so their range also
    /// becomes the refund coverage; consumption coverage joins the stored one.
    async fn commit(
        store: &Store,
        source: &SourceRow,
        batch: (Vec<Record>, Vec<Refund>),
        range: (i64, i64),
        refunds: bool,
    ) -> Result<bool> {
        let mut db = store.write().await?;
        if !source_current(&mut db, source).await? {
            return Ok(false);
        }
        let state = load_state(&mut db, source.generation)
            .await?
            .unwrap_or_default();
        let covered = combine(
            seconds(
                state.covered_from.as_deref(),
                state.covered_until.as_deref(),
            )?,
            range,
        );
        let key = (source.account_id, source.generation);
        let stats = write_records(&mut db, key, &batch.0, &batch.1, Origin::Api).await?;
        let (from, until) = (stamp(covered.0)?, stamp(covered.1)?);
        let (refund_from, refund_until) = (stamp(range.0)?, stamp(range.1)?);
        save_state(
            &mut db,
            key,
            source.kind,
            Coverage {
                covered: (&from, &until),
                refunds: refunds.then_some((refund_from.as_str(), refund_until.as_str())),
            },
            stats.changed(),
        )
        .await?;
        db.commit().await?;
        Ok(true)
    }

    /// Token mode: consumption and refunds from the cycle start. What is still to
    /// fetch follows the refund coverage, so ranges that only key mode listed are
    /// read again (with their refunds); the consumption coverage they gave stays
    /// in place meanwhile.
    async fn refresh_new_api(
        &self,
        store: &Store,
        source: &SourceRow,
        token: &str,
        state: Option<State>,
        needed: Option<i64>,
        requested: i64,
    ) -> Fetched<bool> {
        let Some(needed) = needed else {
            return Ok(Ok(false));
        };
        let state = state.unwrap_or_default();
        let (from, until) = seconds(state.refund_from.as_deref(), state.refund_until.as_deref())?;
        if let (Some(f), Some(u)) = (from, until)
            && f <= needed
            && u >= requested
        {
            return Ok(Ok(false));
        }
        let end = unix(&time::now())? - SETTLE_DELAY;
        let per_unit = match self.quota_per_unit(source).await {
            Ok(value) => value,
            Err(code) => return Ok(Err(code)),
        };
        let (mut covered_from, mut covered_until) = match (from, until) {
            (Some(f), Some(u)) => (f, u),
            _ => {
                for (a, b) in segments(needed, end) {
                    let batch = match self.fetch_window(source, token, a, b, &per_unit).await {
                        Ok(batch) => batch,
                        Err(code) => return Ok(Err(code)),
                    };
                    if !Self::commit(store, source, batch, (needed, b), true).await? {
                        return Ok(Ok(false));
                    }
                }
                return Ok(Ok(true));
            }
        };
        if needed < covered_from {
            for (a, b) in segments(needed, covered_from + OVERLAP).into_iter().rev() {
                let batch = match self.fetch_window(source, token, a, b, &per_unit).await {
                    Ok(batch) => batch,
                    Err(code) => return Ok(Err(code)),
                };
                covered_from = covered_from.min(a);
                if !Self::commit(store, source, batch, (covered_from, covered_until), true).await? {
                    return Ok(Ok(false));
                }
            }
        }
        for (a, b) in segments(covered_until - OVERLAP, end) {
            let batch = match self.fetch_window(source, token, a, b, &per_unit).await {
                Ok(batch) => batch,
                Err(code) => return Ok(Err(code)),
            };
            covered_until = covered_until.max(b);
            if !Self::commit(store, source, batch, (covered_from, covered_until), true).await? {
                return Ok(Ok(false));
            }
        }
        Ok(Ok(true))
    }

    /// new-api key mode: the key's most recent consumption rows (no refunds, no
    /// history). A listing below the row limit holds everything the key ever made,
    /// so coverage has no lower bound; a full listing covers from the second after
    /// its oldest row. Coverage ends five seconds before the request, and joins the
    /// stored coverage when they overlap or touch; otherwise the newer part is kept.
    /// The rate limit counts from the moment the listing request goes out, together
    /// with the host's quota queries to the same site.
    async fn refresh_key_mode(
        &self,
        store: &Store,
        source: &SourceRow,
        key: &str,
        needed: Option<i64>,
    ) -> Fetched<bool> {
        let slot: fn(&mut Pace) -> &mut Option<std::time::Instant> = |p| &mut p.key_fetched;
        if needed.is_none() || !self.due(source.account_id, KEY_MIN_GAP, slot) {
            return Ok(Ok(false));
        }
        let per_unit = match self.quota_per_unit(source).await {
            Ok(value) => value,
            Err(code) => return Ok(Err(code)),
        };
        let started = unix(&time::now())?;
        self.sent(source.account_id, slot);
        let body = match self
            .send_counted(
                source.account_id,
                self.get(source, KEY_LOG, Some(key)),
                site(&source.base_url).as_deref(),
            )
            .await
        {
            Ok(body) => body,
            Err(code) => return Ok(Err(code)),
        };
        if body["success"] != true {
            return Ok(Err("success_false"));
        }
        let Some(items) = body["data"].as_array() else {
            return Ok(Err("bad_json"));
        };
        let mut records = Vec::new();
        let mut oldest: Option<i64> = None;
        for item in items {
            if integer(&item["type"]).is_some_and(|t| t != 2) {
                continue;
            }
            let record = match parse_consumption(item, &per_unit) {
                Ok(record) => record,
                Err(code) => return Ok(Err(code)),
            };
            let at = unix(&record.created_at)?;
            oldest = Some(oldest.map_or(at, |o| o.min(at)));
            records.push(record);
        }
        let until = started - SETTLE_DELAY;
        let from = match oldest {
            Some(o) if items.len() >= KEY_LOG_LIMIT => (o + 1).min(until),
            _ => UNBOUNDED_FROM,
        };
        if !Self::commit(store, source, (records, Vec::new()), (from, until), false).await? {
            return Ok(Ok(false));
        }
        Ok(Ok(true))
    }

    async fn refresh_rate(
        &self,
        store: &Store,
        source: &SourceRow,
        token: &str,
        state: Option<State>,
    ) -> Fetched<bool> {
        if let Some(until) = state.as_ref().and_then(|s| s.covered_until.as_deref())
            && micros(until)? >= micros(&time::now())? - SETTLE_DELAY * 1_000_000
        {
            return Ok(Ok(false));
        }
        let body = match self
            .send(
                source.account_id,
                self.get(source, "/v1/sub2api/billing", Some(token)),
            )
            .await
        {
            Ok(body) => body,
            Err(code) => return Ok(Err(code)),
        };
        let (rate, observed) = match parse_rate(&body) {
            Ok(value) => value,
            Err(code) => return Ok(Err(code)),
        };
        let mut db = store.write().await?;
        if !source_current(&mut db, source).await? {
            return Ok(Ok(false));
        }
        let changed = record_rate(&mut db, source, &rate, &observed).await?;
        let state = load_state(&mut db, source.generation)
            .await?
            .unwrap_or_default();
        let observed_at = micros(&observed)?;
        let mut from = observed.clone();
        if let Some(f) = state.covered_from
            && micros(&f)? <= observed_at
        {
            from = f;
        }
        let mut until = observed.clone();
        if let Some(u) = state.covered_until
            && micros(&u)? >= observed_at
        {
            until = u;
        }
        save_state(
            &mut db,
            (source.account_id, source.generation),
            source.kind,
            Coverage {
                covered: (&from, &until),
                refunds: None,
            },
            changed,
        )
        .await?;
        db.commit().await?;
        Ok(Ok(true))
    }

    /// sub2api daily usage (`/v1/usage`, the last few days by Beijing date): keep the
    /// latest figures per day so the history accumulates beyond the upstream window.
    /// Due every ten minutes on its own; `Ok(None)` when nothing was requested.
    async fn refresh_daily(
        &self,
        store: &Store,
        source: &SourceRow,
        key: &str,
    ) -> Fetched<Option<()>> {
        let slot: fn(&mut Pace) -> &mut Option<std::time::Instant> = |p| &mut p.daily_fetched;
        if self.paused_until(source.account_id).is_some()
            || !self.due(source.account_id, DAILY_GAP, slot)
        {
            return Ok(Ok(None));
        }
        self.sent(source.account_id, slot);
        let body = match self
            .send(source.account_id, self.get(source, "/v1/usage", Some(key)))
            .await
        {
            Ok(body) => body,
            Err(code) => return Ok(Err(code)),
        };
        let days = match parse_daily(&body) {
            Ok(days) => days,
            Err(code) => return Ok(Err(code)),
        };
        let observed = time::now();
        let mut db = store.write().await?;
        if !source_current(&mut db, source).await? {
            return Ok(Ok(None));
        }
        let mut changed = false;
        for day in &days {
            let affected = sqlx::query(
                "INSERT INTO upstream_daily_rates(generation,account_id,date,requests,cost,actual_cost,observed_at) VALUES(?,?,?,?,?,?,?) \
                 ON CONFLICT(generation,date) DO UPDATE SET requests=excluded.requests,cost=excluded.cost,actual_cost=excluded.actual_cost,observed_at=excluded.observed_at \
                 WHERE upstream_daily_rates.requests IS NOT excluded.requests OR upstream_daily_rates.cost IS NOT excluded.cost OR upstream_daily_rates.actual_cost IS NOT excluded.actual_cost",
            )
            .bind(source.generation)
            .bind(source.account_id)
            .bind(&day.date)
            .bind(day.requests)
            .bind(&day.cost)
            .bind(&day.actual_cost)
            .bind(&observed)
            .execute(&mut *db)
            .await?
            .rows_affected();
            changed |= affected > 0;
        }
        if changed {
            sqlx::query(
                "INSERT INTO upstream_state(generation,account_id,kind,version) VALUES(?,?,?,1) \
                 ON CONFLICT(generation) DO UPDATE SET version=upstream_state.version+1",
            )
            .bind(source.generation)
            .bind(source.account_id)
            .bind(source.kind.as_str())
            .execute(&mut *db)
            .await?;
        }
        db.commit().await?;
        Ok(Ok(Some(())))
    }
}

/// An enabled source and its fetch coverage, as the calculation sees it.
#[derive(Clone, Debug)]
pub(crate) struct SourceState {
    pub kind: Kind,
    /// Log mode of a new-api source (sub2api reads with its key).
    pub auth: Option<Auth>,
    pub source_version: i64,
    pub generation: i64,
    pub state: Option<State>,
}

impl SourceState {
    /// new-api key mode cannot reach back in time and sees no refunds.
    fn key_mode(&self) -> bool {
        self.kind == Kind::NewApi && self.auth == Some(Auth::ApiKey)
    }
    fn refunds_available(&self) -> bool {
        self.kind == Kind::NewApi && self.auth != Some(Auth::ApiKey)
    }
    /// The coverage a result relies on: what the token (or CSV) fetched with
    /// refunds for new-api outside key mode, the consumption coverage otherwise.
    fn coverage(&self) -> (Option<&str>, Option<&str>) {
        let Some(state) = self.state.as_ref() else {
            return (None, None);
        };
        if self.kind == Kind::NewApi && !self.key_mode() {
            (state.refund_from.as_deref(), state.refund_until.as_deref())
        } else {
            (
                state.covered_from.as_deref(),
                state.covered_until.as_deref(),
            )
        }
    }
    /// The credential the feed reads with (`None` for an import-only new-api source).
    fn auth_label(&self) -> Option<&'static str> {
        match self.kind {
            Kind::Sub2apiRate => Some(Auth::ApiKey.as_str()),
            Kind::NewApi => self.auth.map(Auth::as_str),
        }
    }
}

type SourceStateValues = (
    i64,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

const SOURCE_STATE_SQL: &str = "SELECT s.account_id,s.kind,s.base_url,s.auth,s.access_token,s.token_origin,s.credential,s.version,s.generation, \
            st.version,st.covered_from,st.covered_until,st.refund_from,st.refund_until,st.last_error_code \
     FROM upstream_sources s LEFT JOIN upstream_state st ON st.generation=s.generation \
     WHERE s.enabled=1 AND s.account_id IN (SELECT value FROM json_each(?))";

/// Enabled sources of the given accounts and their current-generation coverage, in one query.
pub(crate) async fn source_states(
    db: &mut Db,
    account_ids: &[i64],
) -> Result<BTreeMap<i64, SourceState>> {
    if account_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query_as::<_, SourceStateValues>(SOURCE_STATE_SQL)
        .bind(serde_json::to_string(account_ids)?)
        .fetch_all(&mut *db)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(
            |(
                account_id,
                kind,
                base_url,
                auth,
                access_token,
                token_origin,
                credential,
                source_version,
                generation,
                version,
                covered_from,
                covered_until,
                refund_from,
                refund_until,
                last_error_code,
            )| {
                let kind = Kind::parse(&kind)?;
                let origin = site(&base_url);
                let auth = mode_of(
                    kind,
                    auth.as_deref().and_then(Auth::parse),
                    access_token.is_some() && token_origin.or_else(|| origin.clone()) == origin,
                    credential.is_some(),
                );
                Some((
                    account_id,
                    SourceState {
                        kind,
                        auth,
                        source_version,
                        generation,
                        state: version.map(|version| State {
                            version,
                            covered_from,
                            covered_until,
                            refund_from,
                            refund_until,
                            last_error_code,
                        }),
                    },
                ))
            },
        )
        .collect())
}

pub(crate) async fn source_state(db: &mut Db, account_id: i64) -> Result<Option<SourceState>> {
    Ok(source_states(db, &[account_id]).await?.remove(&account_id))
}

/// Whether a cycle's split can depend on an upstream feed (now or once one is added).
pub(crate) fn eligible(cycle: &Value) -> bool {
    cycle["vendor_period_id"].is_null()
        && cycle["cost_source"] == "manual"
        && cycle["manual_basis_id"].is_null()
        && cycle["upstream_basis"] != "local"
}

/// Source and fetch versions of the given accounts, `None` where no source is
/// enabled; any difference between read and write means the result is stale,
/// including a source added or disabled in between.
pub(crate) async fn versions(
    db: &mut Db,
    account_ids: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, Option<(i64, i64)>>> {
    let ids: Vec<i64> = account_ids.iter().copied().collect();
    let states = source_states(db, &ids).await?;
    Ok(ids
        .into_iter()
        .map(|id| {
            let version = states
                .get(&id)
                .map(|m| (m.source_version, m.state.as_ref().map_or(-1, |s| s.version)));
            (id, version)
        })
        .collect())
}

pub(crate) struct Span {
    start: String,
    end: String,
    rate: Decimal,
}

/// Upstream data for one cycle window, loaded inside the caller's read transaction.
pub(crate) struct Context {
    pub meta: SourceState,
    records: Vec<BillRow>,
    attempts: attempts::Attempts,
    /// Tool-call surcharges by request ID (net of refunds, never above the row).
    tools: HashMap<String, Decimal>,
    refund_total: Decimal,
    over_refunded: u64,
    spans: Vec<Span>,
    /// sub2api daily usage `(actual_cost, cost)` by Beijing date, days with cost
    /// only: the day's rate is their exact ratio.
    daily: BTreeMap<String, (Decimal, Decimal)>,
}

type RecordRefundValues = (
    String,
    String,
    String,
    i64,
    i64,
    i64,
    i64,
    String,
    Option<String>,
    Option<String>,
);

/// Beijing calendar date of an instant: sub2api daily usage is split this way.
fn local_date(at: &str) -> Result<String> {
    Ok(time::format_date(
        time::parse(at)?.to_offset(time::LOCAL_OFFSET).date(),
    ))
}

/// Current-generation upstream data for one cycle window of an account.
pub(crate) async fn load_context(
    db: &mut Db,
    account_id: i64,
    meta: SourceState,
    start: &str,
    end: &str,
) -> Result<Context> {
    let generation = meta.generation;
    let mut context = Context {
        meta,
        records: Vec::new(),
        attempts: attempts::Attempts::default(),
        tools: HashMap::new(),
        refund_total: Decimal::zero(),
        over_refunded: 0,
        spans: Vec::new(),
        daily: BTreeMap::new(),
    };
    match context.meta.kind {
        Kind::NewApi => {
            let packed = sqlx::query_scalar(
                "SELECT '['||group_concat(json_array(r.request_id,r.created_at,r.model,r.input_tokens,r.output_tokens,r.cache_read_tokens,r.cache_creation_tokens,r.amount,r.tool_amount,f.refund_amount))||']' \
                 FROM upstream_records r LEFT JOIN upstream_refunds f ON f.generation=r.generation AND f.original_request_id=r.request_id \
                 WHERE r.generation=? AND r.created_at>=? AND r.created_at<?",
            )
            .bind(generation)
            .bind(shift(start, -PAIR_SLACK)?)
            .bind(shift(end, PAIR_SLACK)?)
            .fetch_one(&mut *db)
            .await?;
            let mut rows: Vec<RecordRefundValues> = unpack(packed).await?;
            rows.sort_unstable_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
            let mut grouped: Vec<(BillRow, Decimal, Decimal)> = Vec::new();
            for (
                request_id,
                created_at,
                model,
                input,
                output,
                read,
                creation,
                amount,
                tool,
                refund,
            ) in rows
            {
                if grouped
                    .last()
                    .is_none_or(|(r, _, _)| r.request_id != request_id)
                {
                    let row = grouped.len() as i64 + 1;
                    grouped.push((
                        BillRow {
                            amount,
                            cache_creation_tokens: creation,
                            cache_read_tokens: read,
                            created_at,
                            input_tokens: input,
                            model,
                            output_tokens: output,
                            request_id,
                            row,
                        },
                        Decimal::zero(),
                        // An unknown tool fee (older rows) counts as none.
                        tool.as_deref()
                            .map(Decimal::parse)
                            .transpose()?
                            .unwrap_or_else(Decimal::zero),
                    ));
                }
                if let Some(refund) = refund
                    && let Some((_, total, _)) = grouped.last_mut()
                {
                    total.add(&Decimal::parse(&refund)?);
                }
            }
            for (mut row, refunded, tool) in grouped {
                let gross = Decimal::parse(&row.amount)?;
                let net = gross.subtract(&refunded);
                let in_window = row.created_at.as_str() >= start && row.created_at.as_str() < end;
                let net = if non_negative(&net) {
                    if in_window {
                        context.refund_total.add(&refunded);
                    }
                    net
                } else {
                    if in_window {
                        context.refund_total.add(&gross);
                        context.over_refunded += 1;
                    }
                    Decimal::zero()
                };
                let tool = if non_negative(&net.subtract(&tool)) {
                    tool
                } else {
                    net.clone()
                };
                if tool.positive() {
                    context.tools.insert(row.request_id.clone(), tool);
                }
                row.amount = plain(&net);
                context.records.push(row);
            }
            context.attempts = attempts::load(db, account_id, generation, start, end).await?;
        }
        Kind::Sub2apiRate => {
            let rows = sqlx::query_as::<_, (String, String, String)>(
                "SELECT start_at,end_at,rate FROM upstream_rate_spans WHERE generation=? AND end_at>=? AND start_at<? ORDER BY start_at,id",
            )
            .bind(generation)
            .bind(start)
            .bind(end)
            .fetch_all(&mut *db)
            .await?;
            for (start, end, rate) in rows {
                context.spans.push(Span {
                    start,
                    end,
                    rate: Decimal::parse(&rate)?,
                });
            }
            let days = sqlx::query_as::<_, (String, String, String)>(
                "SELECT date,cost,actual_cost FROM upstream_daily_rates WHERE generation=? AND date>=? AND date<=? ORDER BY date",
            )
            .bind(generation)
            .bind(local_date(start)?)
            .bind(local_date(end)?)
            .fetch_all(&mut *db)
            .await?;
            for (date, cost, actual) in days {
                let cost = Decimal::parse(&cost)?;
                if cost.positive() {
                    context.daily.insert(date, (Decimal::parse(&actual)?, cost));
                }
            }
        }
    }
    Ok(context)
}

fn span_rate<'a>(spans: &'a [Span], at: &str) -> Option<&'a Decimal> {
    let index = spans.partition_point(|s| s.start.as_str() <= at);
    spans[..index]
        .iter()
        .rev()
        .find(|s| at <= s.end.as_str())
        .map(|s| &s.rate)
}

/// Result of matching local records to upstream deductions for one cycle.
pub(crate) struct Evaluation {
    pub upstream: Value,
    /// Allocation weights when upstream deductions drive the split.
    pub weights: Option<BTreeMap<i64, Decimal>>,
    pub local: BTreeMap<i64, Decimal>,
    pub matched: BTreeMap<i64, Decimal>,
    pub estimated: BTreeMap<i64, Decimal>,
    /// Tool-call surcharges within `matched`, by user.
    pub tools: BTreeMap<i64, Decimal>,
    /// Matched requests that carried a tool-call surcharge, by user.
    pub tool_counts: BTreeMap<i64, u64>,
    /// Deductions of failed requests by user, whether or not the split uses them;
    /// `None` without any such deduction.
    pub attributed: Option<BTreeMap<i64, Decimal>>,
    pub blocked: bool,
}

/// Deductions that are only counted.
struct Tally {
    count: u64,
    amount: Decimal,
}

impl Default for Tally {
    fn default() -> Self {
        Self {
            count: 0,
            amount: Decimal::zero(),
        }
    }
}

impl Tally {
    fn add(&mut self, amount: &str) -> Result<()> {
        self.count += 1;
        self.amount.add(&Decimal::parse(amount)?);
        Ok(())
    }
}

/// How a sub2api local record got its rate.
enum Rate<'a> {
    Span(&'a Decimal),
    Day(String),
}

/// Match the cycle's local records to upstream deductions. `boundary` holds local
/// records just outside the cycle (`CLUE_SPAN` before, `PAIR_SLACK` after): they
/// compete for the widened upstream window so a deduction next to a boundary is
/// matched once across adjacent cycles, but only matches of the cycle's own
/// records count here.
///
/// Tool-call surcharges stay with the request that incurred them; unmatched local
/// records are estimated with the token-only ratio `(M − T) / L`.
///
/// A deduction that a failed local request explains (see `attempts`) goes to that
/// user and takes no part in the matching; so does one that the conversation it
/// belongs to explains (see `leftover`). Such deductions `a` count when every
/// local record is matched, or when the unmatched ones have a usable ratio; they
/// never enter the ratio. Otherwise they are only reported. Deductions of the
/// host's own requests are nobody's.
///
/// Daily sub2api rates are exact fractions `actual / cost`: deductions and weights
/// are kept multiplied by the product `D` of the costs of the days used, so the
/// split stays exact; reported amounts divide `D` back out.
pub(crate) fn evaluate(
    context: &Context,
    rows: &[UsageRow],
    boundary: &[UsageRow],
    details: &BTreeMap<i64, RequestDetail>,
    start: &str,
    end: &str,
) -> Result<Evaluation> {
    let meta = &context.meta;
    let kind = meta.kind;
    let mut applied: BTreeMap<i64, Decimal> = BTreeMap::new();
    let mut applied_tools: HashMap<i64, Decimal> = HashMap::new();
    // What each matched record contributes: the deduction and its tool fee, or
    // the rate (exact fraction for a daily rate).
    let mut applied_digest: Vec<(i64, String, String)> = Vec::new();
    let one = Decimal::parse("1")?;
    let mut scale = one.clone();
    let mut exact = true;
    let mut upstream_only = Tally::default();
    let mut daily_matched = 0_u64;
    let mut attributed: Vec<(&str, i64, &str)> = Vec::new();
    let mut by_context = Tally::default();
    let mut own_requests = Tally::default();
    match kind {
        Kind::NewApi => {
            let in_window = |at: &str| at >= start && at < end;
            let mut conversations = leftover::Conversations::default();
            let mut records: Vec<&BillRow> = Vec::with_capacity(context.records.len());
            if context.attempts.users.is_empty() {
                records.extend(&context.records);
            } else {
                let succeeded: HashSet<&str> = details
                    .values()
                    .flat_map(RequestDetail::unique_request_ids)
                    .chain(context.attempts.succeeded.iter().map(String::as_str))
                    .collect();
                for r in &context.records {
                    let user = context.attempts.users.get(&r.request_id).copied();
                    let Some(user) = user.filter(|_| !succeeded.contains(r.request_id.as_str()))
                    else {
                        records.push(r);
                        continue;
                    };
                    // Beyond a boundary it belongs to the adjacent cycle.
                    let counts = in_window(&r.created_at);
                    if user == attempts::OWN_REQUESTS {
                        if counts {
                            own_requests.add(&r.amount)?;
                        }
                        continue;
                    }
                    conversations.add_record(r, user)?;
                    if counts {
                        attributed.push((&r.request_id, user, &r.amount));
                    }
                }
            }
            let candidates: Vec<&UsageRow> = rows.iter().chain(boundary).collect();
            // A record's row is its place in the context, counted from 1.
            let record = |row: i64| &context.records[row as usize - 1];
            let mut matched = Vec::with_capacity(records.len());
            let mut left = Vec::new();
            let mut missing = HashSet::new();
            let mut taken = vec![false; candidates.len()];
            let places = billing::match_rows(&records, &candidates, details)?;
            for (r, place) in records.into_iter().zip(places) {
                if let Place::Usage(local) = place {
                    taken[local] = true;
                    matched.push((candidates[local].id, r));
                    continue;
                }
                if let Place::Missing = place {
                    missing.insert(r.row);
                }
                left.push(r);
            }
            let free: Vec<&UsageRow> = candidates
                .iter()
                .zip(taken)
                .filter(|(_, taken)| !taken)
                .map(|(u, _)| *u)
                .collect();
            let late = leftover::pair_late(&left, &missing, &free, details)?;
            for u in &candidates {
                // Later records would keep changing the result up to `end`.
                if u.created_at.as_str() < end
                    && let Some(detail) = details.get(&u.id)
                {
                    conversations.add_local(u, detail)?;
                }
            }
            let unexplained: Vec<&BillRow> = left
                .iter()
                .filter(|r| missing.contains(&r.row) && !late.local.contains(&r.row))
                .copied()
                .collect();
            let placed = conversations.place(&unexplained, end)?;
            let outside: HashSet<i64> = boundary.iter().map(|r| r.id).collect();
            let paired = late.pairs.iter().map(|(row, id)| (*id, record(*row)));
            for (id, r) in matched.into_iter().chain(paired) {
                if outside.contains(&id) {
                    continue;
                }
                let amount = Decimal::parse(&r.amount)?;
                let tool = context.tools.get(&r.request_id);
                applied_digest.push((
                    id,
                    plain(&amount),
                    tool.map_or_else(|| "0".to_owned(), plain),
                ));
                if let Some(tool) = tool {
                    applied_tools.insert(id, tool.clone());
                }
                applied.insert(id, amount);
            }
            for r in left {
                if !in_window(&r.created_at) || late.pairs.contains_key(&r.row) {
                    continue;
                }
                if let Some(user) = placed.get(&r.row) {
                    attributed.push((&r.request_id, *user, &r.amount));
                    by_context.add(&r.amount)?;
                } else {
                    upstream_only.add(&r.amount)?;
                }
            }
        }
        Kind::Sub2apiRate => {
            let mut picked = Vec::new();
            let mut days = BTreeSet::new();
            for r in rows {
                match span_rate(&context.spans, &r.created_at) {
                    Some(rate) => picked.push((r, Rate::Span(rate))),
                    None => {
                        let date = local_date(&r.created_at)?;
                        if context.daily.contains_key(&date) {
                            daily_matched += 1;
                            days.insert(date.clone());
                            picked.push((r, Rate::Day(date)));
                        }
                    }
                }
            }
            // D, and D / cost of each day as the product of the other days' costs.
            let product = |skip: Option<&String>| {
                days.iter()
                    .filter(|d| Some(*d) != skip)
                    .fold(one.clone(), |acc, d| acc.multiply(&context.daily[d].1))
            };
            scale = product(None);
            exact = days.is_empty();
            let others: HashMap<&String, Decimal> =
                days.iter().map(|d| (d, product(Some(d)))).collect();
            for (r, rate) in picked {
                let amount = Decimal::parse(&r.amount)?;
                let scaled = match &rate {
                    Rate::Span(rate) => {
                        applied_digest.push((r.id, plain(rate), String::new()));
                        amount.multiply(rate).multiply(&scale)
                    }
                    Rate::Day(date) => {
                        let (actual, cost) = &context.daily[date];
                        applied_digest.push((r.id, plain(actual), plain(cost)));
                        amount.multiply(actual).multiply(&others[date])
                    }
                };
                applied.insert(r.id, scaled);
            }
        }
    }
    applied_digest.sort();
    attributed.sort();
    // Reported amounts: deductions with `D` divided back out.
    let unscale = |value: &Decimal| {
        if exact {
            value.clone()
        } else {
            divide(value, &scale, 28)
        }
    };
    let mut local: BTreeMap<i64, Decimal> = BTreeMap::new();
    let mut matched_by_user: BTreeMap<i64, Decimal> = BTreeMap::new();
    let mut unmatched_by_user: BTreeMap<i64, Decimal> = BTreeMap::new();
    let mut tools_by_user: BTreeMap<i64, Decimal> = BTreeMap::new();
    let mut tool_counts: BTreeMap<i64, u64> = BTreeMap::new();
    let (mut l_sum, mut m_sum, mut t_sum, mut unmatched_sum) = (
        Decimal::zero(),
        Decimal::zero(),
        Decimal::zero(),
        Decimal::zero(),
    );
    let (mut matched_count, mut unmatched_count, mut tool_count) = (0_u64, 0_u64, 0_u64);
    let mut last_local: Option<&str> = None;
    for r in rows {
        let amount = Decimal::parse(&r.amount)?;
        let weight = local.entry(r.user_id).or_insert_with(Decimal::zero);
        weight.add_str(&r.amount)?;
        weight.round_in_place(60);
        if last_local.is_none_or(|at| r.created_at.as_str() > at) {
            last_local = Some(&r.created_at);
        }
        if let Some(a) = applied.get(&r.id) {
            matched_count += 1;
            l_sum.add(&amount);
            m_sum.add(a);
            matched_by_user
                .entry(r.user_id)
                .or_insert_with(Decimal::zero)
                .add(a);
            if let Some(tool) = applied_tools.get(&r.id) {
                tool_count += 1;
                *tool_counts.entry(r.user_id).or_default() += 1;
                t_sum.add(tool);
                tools_by_user
                    .entry(r.user_id)
                    .or_insert_with(Decimal::zero)
                    .add(tool);
            }
        } else {
            unmatched_count += 1;
            unmatched_sum.add(&amount);
            unmatched_by_user
                .entry(r.user_id)
                .or_insert_with(Decimal::zero)
                .add(&amount);
        }
    }
    // Tool fees belong to the requests that incurred them; estimates use tokens only.
    // `token_sum`, `m_sum` and the matched amounts carry the factor `D`.
    let token_sum = m_sum.subtract(&t_sum.multiply(&scale));
    let l_scaled = l_sum.multiply(&scale);
    let mut attributed_by_user: BTreeMap<i64, Decimal> = BTreeMap::new();
    let mut a_sum = Decimal::zero();
    for (_, user, amount) in &attributed {
        let amount = Decimal::parse(amount)?;
        a_sum.add(&amount);
        attributed_by_user
            .entry(*user)
            .or_insert_with(Decimal::zero)
            .add(&amount);
    }
    let attributed_applied = !attributed.is_empty()
        && if unmatched_count == 0 {
            m_sum.positive() || a_sum.positive()
        } else {
            token_sum.positive() && l_sum.positive()
        };
    // What the upstream charged for each user's own requests: `m`, or `m + a`.
    let mut charged = matched_by_user.clone();
    if attributed_applied {
        for (user, amount) in &attributed_by_user {
            charged
                .entry(*user)
                .or_insert_with(Decimal::zero)
                .add(amount);
        }
    }
    let mut estimated = BTreeMap::new();
    let (status, weights, blocked) = if attributed_applied && unmatched_count == 0 {
        ("ok", Some(charged), false)
    } else if matched_count == 0 {
        ("no_match", None, false)
    } else if !m_sum.positive() {
        ("zero_upstream", None, false)
    } else if unmatched_count == 0 {
        ("ok", Some(charged), false)
    } else if l_sum.positive() {
        let mut weights = BTreeMap::new();
        for uid in local.keys().chain(charged.keys()).collect::<BTreeSet<_>>() {
            let mut w = charged
                .get(uid)
                .map(|m| l_sum.multiply(m))
                .unwrap_or_else(Decimal::zero);
            if let Some(u) = unmatched_by_user.get(uid) {
                let scaled = token_sum.multiply(u);
                estimated.insert(*uid, divide(&scaled, &l_scaled, 28));
                w.add(&scaled);
            }
            weights.insert(*uid, w);
        }
        ("partial", Some(weights), false)
    } else {
        ("blocked", None, true)
    };
    let covered_until = meta.coverage().1.map(str::to_owned);
    // Cycles without attribution keep the digest they always had.
    let evidence = if attributed.is_empty() {
        digest_typed(&(kind.as_str(), applied_digest))
    } else {
        digest_typed(&(kind.as_str(), applied_digest, &attributed))
    };
    let mut upstream = json!({
        "kind": kind.as_str(),
        "label": kind.label(),
        "status": status,
        "basis": "auto",
        "auth": meta.auth_label(),
        "available": true,
        "refunds_available": meta.refunds_available(),
        "covered_until": covered_until,
        "matched_count": matched_count,
        "matched_local_amount": plain(&l_sum),
        "matched_upstream_amount": plain(&unscale(&m_sum)),
        "unmatched_local_count": unmatched_count,
        "unmatched_local_amount": plain(&unmatched_sum),
        "upstream_only_count": upstream_only.count,
        "upstream_only_amount": plain(&upstream_only.amount),
        "refund_amount": plain(&context.refund_total),
        "over_refund_count": context.over_refunded,
        "tool_amount": plain(&t_sum),
        "tool_count": tool_count,
        "daily_matched_count": daily_matched,
        "ratio": if l_sum.positive() { json!(plain(&divide(&token_sum, &l_scaled, 12))) } else { Value::Null },
        "digest": evidence,
        "_last_local_at": last_local.max(context.attempts.last_at.as_deref()),
    });
    if !attributed.is_empty() {
        upstream["attributed_count"] = json!(attributed.len());
        upstream["attributed_amount"] = json!(plain(&a_sum));
        upstream["attributed_applied"] = json!(attributed_applied);
    }
    for (name, tally) in [("context", by_context), ("own_request", own_requests)] {
        if tally.count > 0 {
            upstream[format!("{name}_count")] = json!(tally.count);
            upstream[format!("{name}_amount")] = json!(plain(&tally.amount));
        }
    }
    Ok(Evaluation {
        upstream,
        weights,
        local,
        matched: matched_by_user
            .iter()
            .map(|(uid, m)| (*uid, unscale(m)))
            .collect(),
        estimated,
        tools: tools_by_user,
        tool_counts,
        attributed: (!attributed.is_empty()).then_some(attributed_by_user),
        blocked,
    })
}

/// Summary for a cycle that the administrator switched to local proportions.
pub(crate) fn local_basis(meta: &SourceState) -> Value {
    json!({
        "kind": meta.kind.as_str(),
        "label": meta.kind.label(),
        "status": null,
        "basis": "local",
        "auth": meta.auth_label(),
        "available": true,
        "refunds_available": meta.refunds_available(),
        "covered_until": meta.coverage().1,
        "matched_count": null,
        "matched_local_amount": null,
        "matched_upstream_amount": null,
        "unmatched_local_count": null,
        "unmatched_local_amount": null,
        "upstream_only_count": null,
        "upstream_only_amount": null,
        "refund_amount": null,
        "tool_amount": null,
        "tool_count": null,
        "daily_matched_count": null,
        "ratio": null,
    })
}

/// Fold live fetch coverage into a (possibly cached) calculation.
///
/// A new-api source read with its access token backfills from the cycle start;
/// until then the cycle is `backfilling`. Key mode cannot reach back, so records
/// before its coverage simply stay unmatched (estimated); only an uncovered tail
/// (local requests after `covered_until`) blocks settlement as `stale`. So does a
/// host whose failed requests have not been read up to the end.
pub(crate) fn apply_health(
    calc: &mut Value,
    meta: Option<&SourceState>,
    attempts: &AttemptFeed,
    start: &str,
    end: &str,
    grace: i64,
) -> Result<()> {
    let Some(upstream) = calc.get_mut("upstream").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let last_request = upstream
        .remove("_last_local_at")
        .and_then(|v| v.as_str().map(str::to_owned));
    let Some(meta) = meta else {
        return Ok(());
    };
    let state = meta.state.as_ref();
    let (covered_from, covered_until) = meta.coverage();
    upstream.insert("covered_until".into(), json!(covered_until));
    upstream.insert("auth".into(), json!(meta.auth_label()));
    upstream.insert("refunds_available".into(), json!(meta.refunds_available()));
    if upstream.get("basis").and_then(Value::as_str) == Some("local") {
        return Ok(());
    }
    let backfilling = last_request.is_some()
        && meta.kind == Kind::NewApi
        && !meta.key_mode()
        && match covered_from {
            None => true,
            Some(from) => micros(from)? > micros(start)? - PAIR_SLACK * 1_000_000,
        };
    // new-api logs carry whole seconds, so coverage through second `until` includes
    // everything before `until + 1s`; rate observations keep full precision.
    let covered_before = |until: &str| -> Result<i64> {
        let exclusive = if meta.kind == Kind::NewApi {
            1_000_000
        } else {
            1
        };
        Ok(micros(until)? + exclusive + grace * 1_000_000)
    };
    let stale = !backfilling
        && match (&last_request, covered_until) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(at), Some(until)) => until < end && micros(at)? >= covered_before(until)?,
        };
    let limited = state.and_then(|s| s.last_error_code.as_deref()) == Some("http_429");
    let (status, warning) = if backfilling {
        ("backfilling", "上游实扣记录正在回补，请稍后重新预览")
    } else if stale && limited {
        (
            "stale",
            "上游接口限流，记录尚未覆盖到结束时间，请稍后重新预览",
        )
    } else if stale {
        ("stale", "上游实扣记录尚未覆盖到结束时间，请重新抓取并核算")
    } else if meta.kind == Kind::NewApi && !attempts.covers(end, grace)? {
        ("stale", "失败请求记录尚未读取到结束时间，请稍后重新预览")
    } else {
        return Ok(());
    };
    upstream.insert("status".into(), json!(status));
    calc["can_settle"] = json!(false);
    if calc["cost_warning"].is_null() {
        calc["cost_warning"] = json!(warning);
    }
    Ok(())
}

/// Fields a non-administrator may see.
pub(crate) fn public(upstream: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in ["kind", "label", "status", "basis", "covered_until"] {
        out.insert(
            key.into(),
            upstream.get(key).cloned().unwrap_or(Value::Null),
        );
    }
    if let Some(applied) = upstream.get("attributed_applied") {
        out.insert("attributed_applied".into(), applied.clone());
    }
    Value::Object(out)
}

pub fn parse_utc_offset(raw: &str) -> Result<time::UtcOffset> {
    let invalid = || Error::invalid("时区偏移须为 +HH:MM 或 -HH:MM");
    let bytes = raw.as_bytes();
    if bytes.len() != 6 || !matches!(bytes[0], b'+' | b'-') || bytes[3] != b':' {
        return Err(invalid());
    }
    let hours: i8 = raw[1..3].parse().map_err(|_| invalid())?;
    let minutes: i8 = raw[4..6].parse().map_err(|_| invalid())?;
    if hours > 14 || minutes > 59 {
        return Err(invalid());
    }
    let sign = if bytes[0] == b'-' { -1 } else { 1 };
    time::UtcOffset::from_hms(sign * hours, sign * minutes, 0).map_err(|_| invalid())
}

fn local_unix(raw: &str, offset: time::UtcOffset) -> Option<i64> {
    let (date, clock) = raw.trim().split_once(' ')?;
    let date = time::parse_date(date)?;
    let mut parts = clock.split(':');
    let (h, m, s) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || [h, m, s].iter().any(|p| p.len() != 2) {
        return None;
    }
    let clock = time::Time::from_hms(h.parse().ok()?, m.parse().ok()?, s.parse().ok()?).ok()?;
    Some(
        time::PrimitiveDateTime::new(date, clock)
            .assume_offset(offset)
            .unix_timestamp(),
    )
}

const CSV_COLUMNS: [&str; 9] = [
    "时间",
    "类型",
    "模型",
    "输入 Token",
    "输出 Token",
    "缓存读取",
    "缓存写入",
    "费用",
    "请求 ID",
];

/// Import a new-api console CSV export for one account in a single write transaction.
/// Any invalid row rejects the whole file; errors name the line and column only.
/// Rows go to the source's current generation; when the source filters by token
/// name, rows of other tokens are ignored.
pub async fn import_csv(
    store: &Store,
    account_id: i64,
    input: &[u8],
    offset: time::UtcOffset,
    covered_from: Option<&str>,
    covered_until: Option<&str>,
) -> Result<Value> {
    if input.len() as u64 > MAX_IMPORT_BYTES {
        return Err(Error::invalid("CSV 不能超过 64 MiB"));
    }
    let mut db = store.write().await?;
    let source = load_source(&mut db, account_id)
        .await?
        .filter(|s| s.kind == Kind::NewApi)
        .ok_or_else(|| Error::invalid("该账号未配置 new_api 上游来源"))?;
    let input = input.strip_prefix(b"\xef\xbb\xbf").unwrap_or(input);
    let mut reader = csv::ReaderBuilder::new().flexible(false).from_reader(input);
    let header = reader
        .headers()
        .map_err(|_| Error::invalid("CSV 表头无效"))?
        .clone();
    let mut columns = HashMap::new();
    for (index, name) in header.iter().enumerate() {
        if columns.insert(name.trim(), index).is_some() {
            return Err(Error::invalid("CSV 列名重复"));
        }
    }
    for name in CSV_COLUMNS {
        if !columns.contains_key(name) {
            return Err(Error::invalid(format!("CSV 缺少必要字段：{name}")));
        }
    }
    let detail_column = columns.get("详情").copied();
    let token_column = match &source.token_name {
        Some(_) => Some(
            *columns
                .get("令牌")
                .ok_or_else(|| Error::invalid("CSV 缺少必要字段：令牌"))?,
        ),
        None => None,
    };
    let mut records: Vec<Record> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut refunds: Vec<Refund> = Vec::new();
    let mut ignored = 0_u64;
    let (mut first, mut last): (Option<i64>, Option<i64>) = (None, None);
    let (mut consumption_total, mut refund_total) = (Decimal::zero(), Decimal::zero());
    for (index, row) in reader.records().enumerate() {
        let row = row.map_err(|err| {
            let line = err.position().map_or(index as u64 + 2, |p| p.line());
            Error::invalid(format!("第 {line} 行格式无效"))
        })?;
        let line = row.position().map_or(index as u64 + 2, |p| p.line());
        let bad = |name: &str| Error::invalid(format!("第 {line} 行字段「{name}」无效"));
        let field = |name: &str| row.get(columns[name]).unwrap_or("").trim();
        let at = local_unix(field("时间"), offset).ok_or_else(|| bad("时间"))?;
        first = Some(first.map_or(at, |v| v.min(at)));
        last = Some(last.map_or(at, |v| v.max(at)));
        let kind = field("类型");
        let other_token = token_column
            .zip(source.token_name.as_deref())
            .is_some_and(|(column, name)| row.get(column).unwrap_or("").trim() != name);
        if (kind != "消耗" && kind != "退款") || other_token {
            ignored += 1;
            continue;
        }
        let request_id = field("请求 ID");
        if request_id.is_empty() || request_id.len() > 256 {
            return Err(bad("请求 ID"));
        }
        let fee = field("费用");
        let fee = fee.strip_prefix('$').unwrap_or(fee);
        if !valid_decimal_ascii(fee, 12, 6, false) {
            return Err(bad("费用"));
        }
        let fee = Decimal::parse(fee).map_err(|_| bad("费用"))?;
        let amount = plain(&fee);
        let created_at = stamp(at).map_err(|_| bad("时间"))?;
        if kind == "退款" {
            refund_total.add(&fee);
            refunds.push(Refund {
                refund_key: refund_key(request_id, at),
                original_request_id: request_id.to_owned(),
                refund_amount: amount,
                created_at,
            });
            continue;
        }
        let tokens = |name: &str| -> Result<i64> {
            field(name)
                .parse::<i64>()
                .ok()
                .filter(|v| *v >= 0)
                .ok_or_else(|| bad(name))
        };
        let input_total = tokens("输入 Token")?;
        let cache_read = tokens("缓存读取")?;
        // Without a 详情 column the tool fee stays unknown.
        let tool = match detail_column {
            Some(column) => {
                Some(csv_tool_amount(row.get(column).unwrap_or("")).ok_or_else(|| bad("详情"))?)
            }
            None => None,
        };
        let tool = tool.map(|tool| {
            if non_negative(&fee.subtract(&tool)) {
                tool
            } else {
                fee.clone()
            }
        });
        let record = Record {
            request_id: request_id.to_owned(),
            created_at,
            model: field("模型").to_owned(),
            input_tokens: (input_total - cache_read).max(0),
            output_tokens: tokens("输出 Token")?,
            cache_read_tokens: cache_read,
            cache_creation_tokens: tokens("缓存写入")?,
            amount,
            tool_amount: tool.as_ref().map(plain),
        };
        if let Some(previous) = seen.get(request_id) {
            if records[*previous] != record {
                return Err(Error::invalid(format!(
                    "第 {line} 行请求 ID 与前面的记录重复且内容不同"
                )));
            }
            continue;
        }
        consumption_total.add(&fee);
        seen.insert(request_id.to_owned(), records.len());
        records.push(record);
    }
    let from = match covered_from {
        Some(raw) => unix(&time::instant(raw)?)?,
        None => first.ok_or_else(|| Error::invalid("CSV 没有记录"))?,
    };
    let until = match covered_until {
        Some(raw) => unix(&time::instant(raw)?)?,
        None => last.ok_or_else(|| Error::invalid("CSV 没有记录"))?,
    };
    if from > until {
        return Err(Error::invalid("覆盖起点不能晚于覆盖终点"));
    }
    let key = (account_id, source.generation);
    let state = load_state(&mut db, source.generation)
        .await?
        .unwrap_or_default();
    let (new_from, new_until) = match (
        state.covered_from.as_deref().map(unix).transpose()?,
        state.covered_until.as_deref().map(unix).transpose()?,
    ) {
        (Some(f), Some(u)) => {
            if until < f - 1 || from > u + 1 {
                return Err(Error::conflict(
                    "导入范围与已覆盖范围不相接，请补齐中间记录后再导入",
                ));
            }
            (from.min(f), until.max(u))
        }
        _ => (from, until),
    };
    // The file lists refunds too: its range joins the refund coverage.
    let refunds_covered = combine(
        seconds(state.refund_from.as_deref(), state.refund_until.as_deref())?,
        (from, until),
    );
    let stats = write_records(&mut db, key, &records, &refunds, Origin::Csv).await?;
    let (new_from, new_until) = (stamp(new_from)?, stamp(new_until)?);
    let (refund_from, refund_until) = (stamp(refunds_covered.0)?, stamp(refunds_covered.1)?);
    let coverage_changed = state.covered_from.as_deref() != Some(new_from.as_str())
        || state.covered_until.as_deref() != Some(new_until.as_str());
    save_state(
        &mut db,
        key,
        Kind::NewApi,
        Coverage {
            covered: (&new_from, &new_until),
            refunds: Some((&refund_from, &refund_until)),
        },
        stats.changed() || coverage_changed,
    )
    .await?;
    db.commit().await?;
    Ok(json!({
        "status": "imported",
        "account_id": account_id,
        "consumption": {"inserted": stats.inserted, "updated": stats.updated, "unchanged": stats.unchanged},
        "refunds": {"inserted": stats.refunds_inserted, "duplicate": stats.refunds_duplicate},
        "ignored": ignored,
        "covered_from": new_from,
        "covered_until": new_until,
        "consumption_amount": plain(&consumption_total),
        "refund_amount": plain(&refund_total),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_decimal_text_never_uses_exponents() {
        for (raw, expected) in [
            ("0", "0"),
            ("0.000000", "0"),
            ("0.0000001", "0.0000001"),
            ("1.500", "1.5"),
            ("12e2", "1200"),
            ("0.022862", "0.022862"),
        ] {
            assert_eq!(plain(&Decimal::parse(raw).unwrap()), expected, "{raw}");
        }
        let per_unit = BigInt::from(500_000);
        assert_eq!(quota_amount(11_431, &per_unit), "0.022862");
        assert_eq!(quota_amount(94, &per_unit), "0.000188");
        assert_eq!(quota_amount(0, &per_unit), "0");
        assert_eq!(
            quota_amount(1, &BigInt::from(3)),
            plain(&from_ratio_ints(&BigInt::from(1), &BigInt::from(3), 40))
        );
    }

    #[test]
    fn base_urls_require_https_without_credentials() {
        assert_eq!(
            normalize_base_url(" https://example.invalid/ ", false).unwrap(),
            "https://example.invalid"
        );
        assert_eq!(
            normalize_base_url("https://example.invalid/api/", false).unwrap(),
            "https://example.invalid/api"
        );
        assert_eq!(
            normalize_base_url("http://127.0.0.1:9/", true).unwrap(),
            "http://127.0.0.1:9"
        );
        for raw in [
            "http://example.invalid",
            "http://127.0.0.1:9",
            "https://user:pass@example.invalid",
            "https://example.invalid/?token=1",
            "ftp://example.invalid",
            "",
        ] {
            assert!(normalize_base_url(raw, false).is_err(), "{raw}");
        }
    }

    #[test]
    fn day_segments_cover_the_window_contiguously() {
        assert_eq!(segments(10, 5), vec![]);
        assert_eq!(segments(10, 10), vec![(10, 10)]);
        assert_eq!(
            segments(0, DAY * 2 + 5),
            vec![(0, DAY), (DAY, DAY * 2), (DAY * 2, DAY * 2 + 5)]
        );
    }

    #[test]
    fn utc_offsets_parse_strictly() {
        assert_eq!(parse_utc_offset("+08:00").unwrap().whole_seconds(), 28_800);
        assert_eq!(parse_utc_offset("-05:30").unwrap().whole_seconds(), -19_800);
        for raw in ["+8:00", "08:00", "+08", "+24:00", "+08:60"] {
            assert!(parse_utc_offset(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn rate_responses_normalize_value_and_time() {
        let (rate, observed) = parse_rate(&json!({
            "object":"sub2api.key_billing","effective_rate_multiplier":0.06,
            "observed_at":"2026-12-18T02:13:09.407128564Z"
        }))
        .unwrap();
        assert_eq!(rate, "0.06");
        assert_eq!(observed, "2026-12-18T02:13:09.407128+00:00");
        assert_eq!(
            parse_rate(
                &json!({"object":"other","effective_rate_multiplier":1,"observed_at":"2026-12-18T02:13:09Z"})
            ),
            Err("bad_json")
        );
    }

    #[test]
    fn endpoints_follow_the_companion_path_rules() {
        for (base, path, expected) in [
            (
                "https://example.invalid",
                "/api/status",
                "https://example.invalid/api/status",
            ),
            (
                "https://example.invalid/v1",
                "/api/status",
                "https://example.invalid/api/status",
            ),
            (
                "https://example.invalid/relay/v1",
                "/v1/usage",
                "https://example.invalid/relay/v1/usage",
            ),
            (
                "https://example.invalid/relay",
                "/api/log/token",
                "https://example.invalid/relay/api/log/token",
            ),
        ] {
            assert_eq!(endpoint(base, path), expected, "{base}");
        }
    }

    #[test]
    fn tool_fees_use_the_group_ratio_and_stay_within_the_deduction() {
        let other = json!({
            "tool_surcharges": [{"name":"web_search","count":5,"price":10}, {"name":"file_search","count":2,"price":2.5}],
            "group_ratio": 0.15, "user_group_ratio": -1,
        });
        // (5 × 10 + 2 × 2.5) / 1000 × 0.15
        assert_eq!(plain(&tool_surcharge(&other, &whole(1))), "0.00825");
        let mut own = other.clone();
        own["user_group_ratio"] = json!(0.5);
        assert_eq!(plain(&tool_surcharge(&own, &whole(1))), "0.0275");
        let capped = Decimal::parse("0.001").unwrap();
        assert_eq!(plain(&tool_surcharge(&other, &capped)), "0.001");
        assert!(tool_surcharge(&json!({}), &whole(1)).is_zero());

        for (detail, expected) in [
            ("", Some("0")),
            ("web_search 调用 5 次，调用花费 ＄0.007500", Some("0.0075")),
            (
                "web_search 调用 1 次，调用花费 $0.001500；file_search 调用 2 次，调用花费 ＄0.0001",
                Some("0.0016"),
            ),
            ("GPT 缓存补差：已退 $0.000188", Some("0")),
            (
                "web_search 调用 1 次，调用花费 $0.0015 输入 12",
                Some("0.0015"),
            ),
            ("web_search 调用 1 次，调用花费 ＄abc", None),
            ("web_search 调用 1 次，调用花费 ＄0.0000001", None),
            // The whole amount must be a plain decimal followed by a separator.
            ("web_search 调用 1 次，调用花费 $1e-3", None),
            ("web_search 调用 1 次，调用花费 $1.5x", None),
            ("web_search 调用 1 次，调用花费 $1.2.3", None),
            ("web_search 调用 1 次，调用花费 0.0015", None),
            ("web_search 调用 1 次，调用花费 $", None),
        ] {
            assert_eq!(
                csv_tool_amount(detail).map(|v| plain(&v)).as_deref(),
                expected,
                "{detail}"
            );
        }
    }

    #[test]
    fn coverage_joins_touching_ranges_and_keeps_the_newer_one() {
        assert_eq!(combine((None, None), (100, 200)), (100, 200));
        assert_eq!(combine((Some(50), Some(120)), (100, 200)), (50, 200));
        assert_eq!(combine((Some(50), Some(99)), (100, 200)), (50, 200));
        assert_eq!(combine((Some(50), Some(98)), (100, 200)), (100, 200));
        assert_eq!(combine((Some(0), Some(150)), (0, 200)), (0, 200));
        // An older disjoint range (e.g. a token backfill) leaves newer coverage alone.
        assert_eq!(combine((Some(300), Some(400)), (100, 200)), (300, 400));
    }

    #[test]
    fn identification_and_fetches_share_response_rules() {
        // A rate given as a string is accepted by both.
        let rate = json!({"object":"sub2api.key_billing","effective_rate_multiplier":"0.06","observed_at":"2026-12-18T02:13:09.407128564Z"});
        assert_eq!(parse_rate(&rate).unwrap().0, "0.06");
        // `/api/status` without a `success` field still counts.
        let status = json!({"data":{"quota_per_unit":500000}});
        assert_eq!(parse_quota_per_unit(&status), Ok(BigInt::from(500000)));
        assert_eq!(
            parse_quota_per_unit(&json!({"success":false,"data":{"quota_per_unit":1}})),
            Err("success_false")
        );
        assert_eq!(
            parse_quota_per_unit(&json!({"success":true,"data":{"quota_per_unit":0}})),
            Err("bad_status")
        );
        assert!(denied_message(
            &json!({"success":false,"message":"无权进行此操作，access token 无效"})
        ));
        assert!(!denied_message(
            &json!({"success":false,"message":"page_size 无效"})
        ));
    }

    #[test]
    fn daily_usage_keeps_dates_and_costs() {
        let days = parse_daily(&json!({"daily_usage": [
            {"date":"2026-12-17","requests":324,"cost":1.5,"actual_cost":0.09},
            {"date":"2026-12-18","requests":0,"cost":0,"actual_cost":0},
        ]}))
        .unwrap();
        assert_eq!(days.len(), 2);
        assert_eq!(
            (
                days[0].date.as_str(),
                days[0].requests,
                days[0].cost.as_str(),
                days[0].actual_cost.as_str()
            ),
            ("2026-12-17", 324, "1.5", "0.09")
        );
        for body in [
            json!({}),
            json!({"daily_usage":[{"date":"12/17","cost":1,"actual_cost":1}]}),
            json!({"daily_usage":[{"date":"2026-12-17","cost":-1,"actual_cost":1}]}),
        ] {
            assert!(parse_daily(&body).is_err(), "{body}");
        }
    }
}
