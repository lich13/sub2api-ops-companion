//! Upstream deduction feeds: new-api request logs and sub2api rate observations.
//!
//! Source settings live in the ledger (`upstream_sources`); credentials are
//! stored as keyring ciphertext and decrypted only to build an outgoing request.
//! Failures are recorded as short codes. Response bodies and credentials never
//! reach logs, audit rows, snapshots or API responses.
use crate::{
    billing::{self, BillRow, RequestDetail, UsageRow},
    error::{Error, Result},
    json::{array, digest, text},
    keys::Keyring,
    money::{Decimal, from_ratio_ints, valid_decimal_ascii},
    store::Store,
    time,
};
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
/// Candidate upstream rows extend this far beyond both cycle boundaries.
pub(crate) const WINDOW_SLACK: i64 = 10;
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
pub(crate) fn site(base_url: &str) -> Option<String> {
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

type RecordValues = (String, String, i64, i64, i64, i64, String);

/// Upsert one generation's rows. API rows replace CSV rows (full precision);
/// CSV rows never overwrite what the API reported.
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
        let current = sqlx::query_as::<_, (String, String, i64, i64, i64, i64, String, String)>(
            "SELECT created_at,model,input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,amount,origin FROM upstream_records WHERE generation=? AND request_id=?",
        )
        .bind(generation)
        .bind(&r.request_id)
        .fetch_optional(&mut *db)
        .await?;
        let wanted: RecordValues = (
            r.created_at.clone(),
            r.model.clone(),
            r.input_tokens,
            r.output_tokens,
            r.cache_read_tokens,
            r.cache_creation_tokens,
            r.amount.clone(),
        );
        match current {
            Some((a, b, c, d, e, f, g, stored)) => {
                let same = (a, b, c, d, e, f, g) == wanted;
                if origin == Origin::Csv && stored == "api" {
                    stats.unchanged += 1;
                    continue;
                }
                if same && stored == origin.as_str() {
                    stats.unchanged += 1;
                    continue;
                }
                sqlx::query(
                    "UPDATE upstream_records SET created_at=?,model=?,input_tokens=?,output_tokens=?,cache_read_tokens=?,cache_creation_tokens=?,amount=?,origin=? WHERE generation=? AND request_id=?",
                )
                .bind(&r.created_at)
                .bind(&r.model)
                .bind(r.input_tokens)
                .bind(r.output_tokens)
                .bind(r.cache_read_tokens)
                .bind(r.cache_creation_tokens)
                .bind(&r.amount)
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
                    "INSERT INTO upstream_records(account_id,generation,request_id,created_at,model,input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,amount,origin) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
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
    pub covered_from: Option<String>,
    pub covered_until: Option<String>,
}

/// Fetch coverage of one source generation.
async fn load_state(db: &mut Db, generation: i64) -> Result<Option<State>> {
    Ok(sqlx::query_as::<_, (i64, Option<String>, Option<String>)>(
        "SELECT version,covered_from,covered_until FROM upstream_state WHERE generation=?",
    )
    .bind(generation)
    .fetch_optional(&mut *db)
    .await?
    .map(|(version, covered_from, covered_until)| State {
        version,
        covered_from,
        covered_until,
    }))
}

async fn save_state(
    db: &mut Db,
    (account_id, generation): (i64, i64),
    kind: Kind,
    covered: (Option<&str>, Option<&str>),
    changed: bool,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO upstream_state(generation,account_id,kind,covered_from,covered_until,version) VALUES(?,?,?,?,?,?) \
         ON CONFLICT(generation) DO UPDATE SET covered_from=excluded.covered_from,covered_until=excluded.covered_until,version=upstream_state.version+excluded.version",
    )
    .bind(generation)
    .bind(account_id)
    .bind(kind.as_str())
    .bind(covered.0)
    .bind(covered.1)
    .bind(i64::from(changed))
    .execute(&mut *db)
    .await?;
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
    credential: Option<String>,
    token_name: Option<String>,
    user_id: Option<String>,
    enabled: bool,
    generation: i64,
}

type SourceValues = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
);

async fn load_source(db: &mut Db, account_id: i64) -> Result<Option<SourceRow>> {
    let row = sqlx::query_as::<_, SourceValues>(
        "SELECT kind,base_url,credential,token_name,user_id,enabled,generation FROM upstream_sources WHERE account_id=?",
    )
    .bind(account_id)
    .fetch_optional(&mut *db)
    .await?;
    Ok(row.and_then(
        |(kind, base_url, credential, token_name, user_id, enabled, generation)| {
            Some(SourceRow {
                account_id,
                kind: Kind::parse(&kind)?,
                base_url,
                credential,
                token_name,
                user_id,
                enabled: enabled == 1,
                generation,
            })
        },
    ))
}

/// A fetch belongs to the generation it started with; results for a source that
/// was re-pointed, deleted or disabled in the meantime are discarded.
async fn source_current(db: &mut Db, source: &SourceRow) -> Result<bool> {
    Ok(sqlx::query_scalar::<_, i64>(
        "SELECT generation FROM upstream_sources WHERE account_id=? AND enabled=1",
    )
    .bind(source.account_id)
    .fetch_optional(&mut *db)
    .await?
        == Some(source.generation))
}

/// Earliest instant still needed by an open cycle that allocates by upstream deductions.
async fn needed_from(db: &mut Db, account_id: i64) -> Result<Option<i64>> {
    let start = sqlx::query_scalar::<_, Option<String>>(
        "SELECT MIN(start) FROM cycles WHERE account_id=? AND status='open' AND vendor_period_id IS NULL AND cost_source='manual' AND manual_basis_id IS NULL AND upstream_basis='auto'",
    )
    .bind(account_id)
    .fetch_one(&mut *db)
    .await?;
    start.map(|s| Ok(unix(&s)? - WINDOW_SLACK)).transpose()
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

fn parse_consumption(item: &Value, per_unit: &BigInt) -> std::result::Result<Record, Code> {
    let request_id = nonempty(&item["request_id"]).ok_or("missing_request_id")?;
    let created = integer(&item["created_at"]).ok_or("bad_json")?;
    let quota = integer(&item["quota"])
        .filter(|q| *q >= 0)
        .ok_or("bad_json")?;
    let other = parse_other(&item["other"])?;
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
        amount: quota_amount(quota, per_unit),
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
            Ok(true)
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

/// Background polling state of one source, kept in memory.
struct Due {
    next: std::time::Instant,
    failures: u32,
    running: bool,
}

pub struct Upstream {
    cipher: Arc<Keyring>,
    client: reqwest::Client,
    allow_loopback: bool,
    locks: std::sync::Mutex<HashMap<i64, Arc<tokio::sync::Mutex<()>>>>,
    schedule: std::sync::Mutex<HashMap<i64, Due>>,
    permits: Arc<tokio::sync::Semaphore>,
}

impl Upstream {
    pub fn new(cipher: Arc<Keyring>, allow_loopback: bool) -> Result<Self> {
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
            locks: std::sync::Mutex::new(HashMap::new()),
            schedule: std::sync::Mutex::new(HashMap::new()),
            permits: Arc::new(tokio::sync::Semaphore::new(POLL_CONCURRENCY)),
        })
    }
    pub fn allow_loopback(&self) -> bool {
        self.allow_loopback
    }
    pub(crate) fn seal(&self, credential: &str) -> String {
        self.cipher.encrypt(credential.as_bytes())
    }
    fn lock(&self, account_id: i64) -> Arc<tokio::sync::Mutex<()>> {
        self.locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(account_id)
            .or_default()
            .clone()
    }

    /// Start a poll for every enabled source with a credential whose own schedule
    /// is due (import-only sources are skipped). Each source backs off on its own
    /// failures, and at most a few run at once, so a slow or failing source never
    /// delays the others. Returns the started tasks without waiting for them.
    pub async fn tick(self: &Arc<Self>, store: &Store) -> Result<Vec<tokio::task::JoinHandle<()>>> {
        let mut db = store.read().await?;
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT account_id FROM upstream_sources WHERE enabled=1 AND credential IS NOT NULL ORDER BY account_id",
        )
        .fetch_all(&mut *db)
        .await?;
        db.commit().await?;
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
                let mut schedule = this.schedule.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(due) = schedule.get_mut(&id) {
                    due.running = false;
                    due.failures = if ok { 0 } else { (due.failures + 1).min(4) };
                    due.next = std::time::Instant::now()
                        + Duration::from_secs(
                            POLL_SECONDS + u64::from(due.failures) * POLL_BACKOFF_SECONDS,
                        );
                }
            }));
        }
        Ok(started)
    }

    /// Fetch what open cycles still need. Concurrent calls for one source are
    /// serialized and a later caller skips work an earlier call already covered.
    pub async fn refresh(&self, store: &Store, account_id: i64) -> Result<()> {
        let requested = unix(&time::now())? - SETTLE_DELAY;
        let lock = self.lock(account_id);
        let _guard = lock.lock().await;
        let mut db = store.read().await?;
        let source = load_source(&mut db, account_id).await?;
        let Some(source) = source.filter(|s| s.enabled && s.credential.is_some()) else {
            db.commit().await?;
            return Ok(());
        };
        let state = load_state(&mut db, source.generation).await?;
        let needed = needed_from(&mut db, account_id).await?;
        db.commit().await?;
        let token = source
            .credential
            .as_deref()
            .and_then(|sealed| self.cipher.decrypt(sealed).ok())
            .and_then(|plain| String::from_utf8(plain).ok());
        let Some(token) = token else {
            return self.fail(store, &source, "credential_unreadable").await;
        };
        let outcome = match source.kind {
            Kind::NewApi => {
                self.refresh_new_api(store, &source, &token, state, needed, requested)
                    .await?
            }
            Kind::Sub2apiRate => self.refresh_rate(store, &source, &token, state).await?,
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

    fn get(&self, source: &SourceRow, path: &str, token: Option<&str>) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .get(format!("{}{path}", source.base_url))
            .header("Accept", "application/json");
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(user_id) = &source.user_id {
            request = request.header("New-Api-User", user_id);
        }
        request
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> std::result::Result<Value, Code> {
        let failure = |err: reqwest::Error| {
            if err.is_timeout() {
                "timeout"
            } else {
                "network"
            }
        };
        let mut response = request.send().await.map_err(failure)?;
        let status = response.status();
        if !status.is_success() {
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
        let body = self.send(self.get(source, "/api/status", None)).await?;
        if body["success"] == false {
            return Err("success_false");
        }
        integer(&body["data"]["quota_per_unit"])
            .filter(|v| *v > 0)
            .map(BigInt::from)
            .ok_or("bad_status")
    }

    /// Every page of one listing. Coverage only advances when the pages provably
    /// add up: each response is the requested page, the total never changes, no
    /// row repeats across pages and the row count equals the total.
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
                .send(self.get(source, "/api/log/self", Some(token)).query(&query))
                .await?;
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

    async fn commit(
        store: &Store,
        source: &SourceRow,
        batch: (Vec<Record>, Vec<Refund>),
        covered: (i64, i64),
    ) -> Result<bool> {
        let mut db = store.write().await?;
        if !source_current(&mut db, source).await? {
            return Ok(false);
        }
        let key = (source.account_id, source.generation);
        let stats = write_records(&mut db, key, &batch.0, &batch.1, Origin::Api).await?;
        let (from, until) = (stamp(covered.0)?, stamp(covered.1)?);
        save_state(
            &mut db,
            key,
            source.kind,
            (Some(&from), Some(&until)),
            stats.changed(),
        )
        .await?;
        db.commit().await?;
        Ok(true)
    }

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
        let from = state.covered_from.as_deref().map(unix).transpose()?;
        let until = state.covered_until.as_deref().map(unix).transpose()?;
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
                    if !Self::commit(store, source, batch, (needed, b)).await? {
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
                if !Self::commit(store, source, batch, (covered_from, covered_until)).await? {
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
            if !Self::commit(store, source, batch, (covered_from, covered_until)).await? {
                return Ok(Ok(false));
            }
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
            .send(self.get(source, "/v1/sub2api/billing", Some(token)))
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
            (Some(&from), Some(&until)),
            changed,
        )
        .await?;
        db.commit().await?;
        Ok(Ok(true))
    }
}

/// An enabled source and its fetch coverage, as the calculation sees it.
#[derive(Clone, Debug)]
pub(crate) struct SourceState {
    pub kind: Kind,
    pub source_version: i64,
    pub generation: i64,
    pub state: Option<State>,
}

type SourceStateValues = (
    i64,
    String,
    i64,
    i64,
    Option<i64>,
    Option<String>,
    Option<String>,
);

const SOURCE_STATE_SQL: &str = "SELECT s.account_id,s.kind,s.version,s.generation,st.version,st.covered_from,st.covered_until \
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
                source_version,
                generation,
                version,
                covered_from,
                covered_until,
            )| {
                Some((
                    account_id,
                    SourceState {
                        kind: Kind::parse(&kind)?,
                        source_version,
                        generation,
                        state: version.map(|version| State {
                            version,
                            covered_from,
                            covered_until,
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
    refund_total: Decimal,
    over_refunded: u64,
    spans: Vec<Span>,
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
);

/// Current-generation upstream data for one cycle window.
pub(crate) async fn load_context(
    db: &mut Db,
    meta: SourceState,
    start: &str,
    end: &str,
) -> Result<Context> {
    let generation = meta.generation;
    let mut context = Context {
        meta,
        records: Vec::new(),
        refund_total: Decimal::zero(),
        over_refunded: 0,
        spans: Vec::new(),
    };
    match context.meta.kind {
        Kind::NewApi => {
            let rows = sqlx::query_as::<_, RecordRefundValues>(
                "SELECT r.request_id,r.created_at,r.model,r.input_tokens,r.output_tokens,r.cache_read_tokens,r.cache_creation_tokens,r.amount,f.refund_amount \
                 FROM upstream_records r LEFT JOIN upstream_refunds f ON f.generation=r.generation AND f.original_request_id=r.request_id \
                 WHERE r.generation=? AND r.created_at>=? AND r.created_at<? ORDER BY r.created_at,r.request_id",
            )
            .bind(generation)
            .bind(shift(start, -WINDOW_SLACK)?)
            .bind(shift(end, WINDOW_SLACK)?)
            .fetch_all(&mut *db)
            .await?;
            let mut grouped: Vec<(BillRow, Decimal)> = Vec::new();
            for (request_id, created_at, model, input, output, read, creation, amount, refund) in
                rows
            {
                if grouped
                    .last()
                    .is_none_or(|(r, _)| r.request_id != request_id)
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
                    ));
                }
                if let Some(refund) = refund
                    && let Some((_, total)) = grouped.last_mut()
                {
                    total.add(&Decimal::parse(&refund)?);
                }
            }
            for (mut row, refunded) in grouped {
                let gross = Decimal::parse(&row.amount)?;
                let net = gross.subtract(&refunded);
                let in_window = row.created_at.as_str() >= start && row.created_at.as_str() < end;
                if net.positive() || net.is_zero() {
                    if in_window {
                        context.refund_total.add(&refunded);
                    }
                    row.amount = plain(&net);
                } else {
                    if in_window {
                        context.refund_total.add(&gross);
                        context.over_refunded += 1;
                    }
                    row.amount = "0".to_owned();
                }
                context.records.push(row);
            }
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
    pub blocked: bool,
}

/// Match the cycle's local records to upstream deductions. `boundary` holds local
/// records within `WINDOW_SLACK` outside the cycle: they compete for the widened
/// upstream window so a deduction next to a boundary is matched once across
/// adjacent cycles, but only matches of the cycle's own records count here.
pub(crate) fn evaluate(
    context: &Context,
    rows: &[UsageRow],
    boundary: &[UsageRow],
    details: &BTreeMap<i64, RequestDetail>,
    start: &str,
    end: &str,
) -> Result<Evaluation> {
    let kind = context.meta.kind;
    let mut applied: BTreeMap<i64, Decimal> = BTreeMap::new();
    let mut applied_digest: Vec<(i64, String)> = Vec::new();
    let mut upstream_only_count = 0_u64;
    let mut upstream_only_amount = Decimal::zero();
    match kind {
        Kind::NewApi => {
            let candidates: Vec<UsageRow> = rows.iter().chain(boundary).cloned().collect();
            let own: HashSet<i64> = rows.iter().map(|r| r.id).collect();
            let (result, matched) = billing::reconcile_compact(
                &context.records,
                &candidates,
                details,
                &shift(start, -WINDOW_SLACK)?,
                &shift(end, WINDOW_SLACK)?,
                "proportional",
                true,
            )?;
            for m in matched.into_iter().filter(|m| own.contains(&m.usage_id)) {
                applied_digest.push((m.usage_id, plain(&m.amount)));
                applied.insert(m.usage_id, m.amount);
            }
            for row in array(&result["unmatched"]) {
                let at = text(row, "created_at");
                if at >= start && at < end {
                    upstream_only_count += 1;
                    upstream_only_amount.add(&Decimal::parse(text(row, "amount"))?);
                }
            }
        }
        Kind::Sub2apiRate => {
            for r in rows {
                if let Some(rate) = span_rate(&context.spans, &r.created_at) {
                    applied_digest.push((r.id, plain(rate)));
                    applied.insert(r.id, Decimal::parse(&r.amount)?.multiply(rate));
                }
            }
        }
    }
    applied_digest.sort();
    let mut local: BTreeMap<i64, Decimal> = BTreeMap::new();
    let mut matched_by_user: BTreeMap<i64, Decimal> = BTreeMap::new();
    let mut unmatched_by_user: BTreeMap<i64, Decimal> = BTreeMap::new();
    let (mut l_sum, mut m_sum, mut unmatched_sum) =
        (Decimal::zero(), Decimal::zero(), Decimal::zero());
    let (mut matched_count, mut unmatched_count) = (0_u64, 0_u64);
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
        } else {
            unmatched_count += 1;
            unmatched_sum.add(&amount);
            unmatched_by_user
                .entry(r.user_id)
                .or_insert_with(Decimal::zero)
                .add(&amount);
        }
    }
    let mut estimated = BTreeMap::new();
    let (status, weights, blocked) = if matched_count == 0 {
        ("no_match", None, false)
    } else if !m_sum.positive() {
        ("zero_upstream", None, false)
    } else if unmatched_count == 0 {
        ("ok", Some(matched_by_user.clone()), false)
    } else if l_sum.positive() {
        let mut weights = BTreeMap::new();
        for uid in local.keys() {
            let mut w = matched_by_user
                .get(uid)
                .map(|m| l_sum.multiply(m))
                .unwrap_or_else(Decimal::zero);
            if let Some(u) = unmatched_by_user.get(uid) {
                let scaled = m_sum.multiply(u);
                estimated.insert(*uid, divide(&scaled, &l_sum, 28));
                w.add(&scaled);
            }
            weights.insert(*uid, w);
        }
        ("partial", Some(weights), false)
    } else {
        ("blocked", None, true)
    };
    let covered_until = context
        .meta
        .state
        .as_ref()
        .and_then(|s| s.covered_until.clone());
    let upstream = json!({
        "kind": kind.as_str(),
        "label": kind.label(),
        "status": status,
        "basis": "auto",
        "available": true,
        "covered_until": covered_until,
        "matched_count": matched_count,
        "matched_local_amount": plain(&l_sum),
        "matched_upstream_amount": plain(&m_sum),
        "unmatched_local_count": unmatched_count,
        "unmatched_local_amount": plain(&unmatched_sum),
        "upstream_only_count": upstream_only_count,
        "upstream_only_amount": plain(&upstream_only_amount),
        "refund_amount": plain(&context.refund_total),
        "over_refund_count": context.over_refunded,
        "ratio": if l_sum.positive() { json!(plain(&divide(&m_sum, &l_sum, 12))) } else { Value::Null },
        "digest": digest(&json!([kind.as_str(), applied_digest])),
        "_last_local_at": last_local,
    });
    Ok(Evaluation {
        upstream,
        weights,
        local,
        matched: matched_by_user,
        estimated,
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
        "available": true,
        "covered_until": meta.state.as_ref().and_then(|s| s.covered_until.clone()),
        "matched_count": null,
        "matched_local_amount": null,
        "matched_upstream_amount": null,
        "unmatched_local_count": null,
        "unmatched_local_amount": null,
        "upstream_only_count": null,
        "upstream_only_amount": null,
        "refund_amount": null,
        "ratio": null,
    })
}

/// Fold live fetch coverage into a (possibly cached) calculation.
pub(crate) fn apply_health(
    calc: &mut Value,
    meta: Option<&SourceState>,
    start: &str,
    end: &str,
    grace: i64,
) -> Result<()> {
    let Some(upstream) = calc.get_mut("upstream").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let last_local = upstream
        .remove("_last_local_at")
        .and_then(|v| v.as_str().map(str::to_owned));
    let Some(meta) = meta else {
        return Ok(());
    };
    let state = meta.state.as_ref();
    let covered_until = state.and_then(|s| s.covered_until.clone());
    upstream.insert("covered_until".into(), json!(covered_until));
    if upstream.get("basis").and_then(Value::as_str) == Some("local") {
        return Ok(());
    }
    let Some(last_local) = last_local else {
        return Ok(());
    };
    let backfilling = meta.kind == Kind::NewApi
        && match state.and_then(|s| s.covered_from.as_deref()) {
            None => true,
            Some(from) => micros(from)? > micros(start)? - WINDOW_SLACK * 1_000_000,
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
        && match covered_until.as_deref() {
            None => true,
            Some(until) => until < end && micros(&last_local)? >= covered_before(until)?,
        };
    let (status, warning) = if backfilling {
        ("backfilling", "上游实扣记录正在回补，请稍后重新预览")
    } else if stale {
        ("stale", "上游实扣记录尚未覆盖到结束时间，请重新抓取并核算")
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
    Value::Object(out)
}

/// Administrator view of configured sources, without credentials.
pub(crate) async fn list(db: &mut Db, account_id: Option<i64>) -> Result<Vec<Value>> {
    let rows = crate::store::all(
        db,
        "SELECT s.account_id,a.name AS account_name,s.kind,s.base_url,s.credential IS NOT NULL AS has_credential,s.token_name,s.user_id,s.enabled,s.version,s.generation,s.updated_at, \
                st.covered_from,st.covered_until,st.last_attempt_at,st.last_success_at,st.last_error_code, \
                (SELECT rate FROM upstream_rate_spans r WHERE r.generation=s.generation ORDER BY r.end_at DESC,r.id DESC LIMIT 1) AS latest_rate, \
                (SELECT MAX(created_at) FROM upstream_records u WHERE u.generation=s.generation) AS latest_record_at \
         FROM upstream_sources s LEFT JOIN accounts a ON a.id=s.account_id LEFT JOIN upstream_state st ON st.generation=s.generation \
         WHERE ? IS NULL OR s.account_id=? ORDER BY s.account_id",
        &[json!(account_id), json!(account_id)],
    )
    .await?;
    Ok(rows
        .into_iter()
        .map(|mut row| {
            for key in ["has_credential", "enabled"] {
                row[key] = json!(row[key].as_i64() == Some(1));
            }
            row
        })
        .collect())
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
        let record = Record {
            request_id: request_id.to_owned(),
            created_at,
            model: field("模型").to_owned(),
            input_tokens: (input_total - cache_read).max(0),
            output_tokens: tokens("输出 Token")?,
            cache_read_tokens: cache_read,
            cache_creation_tokens: tokens("缓存写入")?,
            amount,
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
    let stats = write_records(&mut db, key, &records, &refunds, Origin::Csv).await?;
    let (new_from, new_until) = (stamp(new_from)?, stamp(new_until)?);
    let coverage_changed = state.covered_from.as_deref() != Some(new_from.as_str())
        || state.covered_until.as_deref() != Some(new_until.as_str());
    save_state(
        &mut db,
        key,
        Kind::NewApi,
        (Some(&new_from), Some(&new_until)),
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
}
