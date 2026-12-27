//! Durable intents. A dispatched request is reconciled by reading its result;
//! losing a response never turns it back into a new upstream request.
use crate::{
    account_templates,
    actions::{current_value, target_reached, Actions, OperationContext, EDIT_ACTIONS, OPERATION},
    compat::{account_version, digest, integer, operation_versions, pick, string, truthy},
    error::{Error, Result},
    queries::{recoverable, settings_capabilities},
    security::clean,
    store::Store,
    validation,
};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::{
    sync::{Mutex as AsyncMutex, Semaphore},
    task::JoinHandle,
};

mod batches;
pub(crate) mod cycle;
mod execution;
pub use cycle::{observe_cycle, repeat_open, CycleObservation};
pub(crate) use execution::retry_delay;
pub use execution::{DiskLease, TestPermit, TestSlots};

pub(crate) const PENDING: &[&str] = &["queued", "running", "checking", "needs_confirmation"];
const SUPERSEDE: &[&str] = &[
    "priority",
    "concurrency",
    "load_factor",
    "model_config",
    "proxy",
    "groups",
    "schedulable",
    "degradation_mark",
];
/// Finished jobs kept beyond pending ones, open repeat series and active batches.
const MAX_TERMINAL_JOBS: usize = 1_000;
pub(crate) fn short(job: &Value) -> bool {
    matches!(string(&job["action"]), "schedulable" | "degradation_mark")
}
pub fn connection_test(job: &Value) -> bool {
    job["action"] == "test"
        && (truthy(&job["batch_id"])
            || job["scheduled_at"].is_string()
            || job["repeat"] == "quota_cycle")
}
pub fn native(job: &Value) -> bool {
    truthy(&job["batch_id"])
        && matches!(
            string(&job["action"]),
            "proxy" | "account_template" | "delete" | "groups"
        )
        && matches!(string(&job["status"]), "queued" | "checking")
}
pub fn id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
pub fn scheduled_time(value: &Value) -> Result<chrono::DateTime<chrono::Utc>> {
    use chrono::Timelike;
    let at = value
        .as_str()
        .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
        .ok_or_else(Error::invalid)?;
    if at.nanosecond() != 0 {
        return Err(Error::new(422, "预约时间须精确到秒"));
    }
    Ok(at.with_timezone(&chrono::Utc))
}
fn validate_job(data: &Value, job: &Value) -> Result<()> {
    let error = || Error::new(503, "操作状态无法读取");
    crate::recovery_rules::Policy::saved(job)?;
    if job
        .get("attempt_count")
        .is_some_and(|v| v.as_u64().is_none())
        || job
            .get("next_retry_at")
            .is_some_and(|v| !v.is_null() && crate::compat::parse_datetime(v).is_none())
    {
        return Err(error());
    }
    if !job.is_object()
        || !job["account_id"].is_i64()
        || !job["payload"].is_object()
        || !job["status"].is_string()
        || job
            .get("scheduled_at")
            .is_some_and(|value| job["action"] != "test" || scheduled_time(value).is_err())
    {
        return Err(error());
    }
    if job.get("repeat").is_some()
        && (job["repeat"] != "quota_cycle"
            || job["action"] != "test"
            || validation::hex(&job["repeat_series_id"], 32).is_err()
            || !matches!(
                string(&job["repeat_state"]),
                "active" | "continued" | "stopped" | "needs_confirmation"
            ))
    {
        return Err(error());
    }
    if let Some(next) = job.get("next_operation_id") {
        let successor = &data["jobs"][string(next)];
        if validation::hex(next, 32).is_err()
            || successor["account_id"] != job["account_id"]
            || successor["repeat_series_id"] != job["repeat_series_id"]
            || job["repeat_state"] != "continued"
        {
            return Err(error());
        }
    }
    Ok(())
}
fn validate_store_envelope(data: &Value) -> Result<()> {
    let error = || Error::new(503, "操作状态无法读取");
    if data["version"] != 1 || !data["jobs"].is_object() || !data["requests"].is_object() {
        return Err(error());
    }
    for field in ["batches", "batch_requests"] {
        if data.get(field).is_some_and(|v| !v.is_object()) {
            return Err(error());
        }
    }
    Ok(())
}

fn validate_batch_entry(data: &Value, bid: &str, batch: &Value) -> Result<()> {
    let error = || Error::new(503, "操作状态无法读取");
    if let Some(chunks) = batch.get("chunks").filter(|c| !c.is_null()) {
        if !chunks.as_array().is_some_and(|arr| {
            arr.iter()
                .all(|chunk| chunk.is_object() && chunk["status"].is_string())
        }) {
            return Err(error());
        }
    }
    if !batch["job_ids"].as_array().is_some_and(|v| {
        v.iter().all(|j| {
            j.as_str().is_some_and(|jid| {
                data["jobs"].get(jid).is_some() && data["jobs"][jid]["batch_id"] == bid
            })
        })
    }) {
        return Err(error());
    }
    Ok(())
}

pub fn validate_store(data: &Value) -> Result<()> {
    let error = || Error::new(503, "操作状态无法读取");
    validate_store_envelope(data)?;
    if data["requests"]
        .as_object()
        .ok_or_else(error)?
        .values()
        .any(|id| !id.is_string())
    {
        return Err(error());
    }
    for job in data["jobs"].as_object().ok_or_else(error)?.values() {
        validate_job(data, job)?;
    }
    for (bid, batch) in data["batches"].as_object().into_iter().flatten() {
        validate_batch_entry(data, bid, batch)?;
    }
    if data["batch_requests"]
        .as_object()
        .into_iter()
        .flat_map(|v| v.values())
        .any(|id| {
            id.as_str()
                .is_none_or(|id| data["batches"].get(id).is_none())
        })
    {
        return Err(error());
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct TouchedEntries {
    pub jobs: BTreeSet<String>,
    pub batches: BTreeSet<String>,
    pub requests: BTreeSet<String>,
    pub batch_requests: BTreeSet<String>,
}

fn validate_store_incremental(
    before: &Value,
    after: &Value,
    pruned: bool,
    touched: Option<&TouchedEntries>,
) -> Result<()> {
    let error = || Error::new(503, "操作状态无法读取");
    if pruned {
        return validate_store(after);
    }
    if let Some(touched) = touched {
        validate_store_envelope(after)?;
        let prev_req = before["requests"].as_object();
        let after_req = after["requests"].as_object().ok_or_else(error)?;
        for req in &touched.requests {
            let Some(id) = after_req.get(req) else {
                return validate_store(after);
            };
            if prev_req.and_then(|m| m.get(req)) != Some(id) && !id.is_string() {
                return Err(error());
            }
        }
        let prev_jobs = before["jobs"].as_object();
        let after_jobs = after["jobs"].as_object().ok_or_else(error)?;
        for jid in &touched.jobs {
            let Some(job) = after_jobs.get(jid) else {
                return validate_store(after);
            };
            let prev_job = prev_jobs.and_then(|m| m.get(jid));
            if prev_job != Some(job) {
                if let Some(old_job) = prev_job {
                    if old_job["account_id"] != job["account_id"]
                        || old_job["repeat_series_id"] != job["repeat_series_id"]
                    {
                        return validate_store(after);
                    }
                    if old_job["batch_id"] != job["batch_id"] {
                        if let Some((old_bid, batch)) = old_job["batch_id"]
                            .as_str()
                            .and_then(|bid| after["batches"].get(bid).map(|b| (bid, b)))
                        {
                            validate_batch_entry(after, old_bid, batch)?;
                        }
                    }
                }
                validate_job(after, job)?;
            }
        }
        let prev_batches = before["batches"].as_object();
        for bid in &touched.batches {
            let Some(batch) = after["batches"].get(bid) else {
                return validate_store(after);
            };
            if prev_batches.and_then(|m| m.get(bid)) != Some(batch) {
                validate_batch_entry(after, bid, batch)?;
            }
        }
        let prev_breq = before["batch_requests"].as_object();
        for req in &touched.batch_requests {
            let Some(id) = after["batch_requests"].get(req) else {
                return validate_store(after);
            };
            if prev_breq.and_then(|m| m.get(req)) != Some(id)
                && id
                    .as_str()
                    .is_none_or(|id| after["batches"].get(id).is_none())
            {
                return Err(error());
            }
        }
        return Ok(());
    }
    if before["jobs"]
        .as_object()
        .is_some_and(|prev| prev.keys().any(|k| after["jobs"].get(k).is_none()))
        || before["batches"]
            .as_object()
            .is_some_and(|prev| prev.keys().any(|k| after["batches"].get(k).is_none()))
    {
        return validate_store(after);
    }
    validate_store_envelope(after)?;
    let prev_req = before["requests"].as_object();
    for (req, id) in after["requests"].as_object().ok_or_else(error)? {
        if prev_req.and_then(|m| m.get(req)) != Some(id) && !id.is_string() {
            return Err(error());
        }
    }
    let prev_jobs = before["jobs"].as_object();
    for (jid, job) in after["jobs"].as_object().ok_or_else(error)? {
        let prev_job = prev_jobs.and_then(|m| m.get(jid));
        if prev_job != Some(job) {
            if let Some(old_job) = prev_job {
                if old_job["account_id"] != job["account_id"]
                    || old_job["repeat_series_id"] != job["repeat_series_id"]
                {
                    return validate_store(after);
                }
                if old_job["batch_id"] != job["batch_id"] {
                    if let Some((old_bid, batch)) = old_job["batch_id"]
                        .as_str()
                        .and_then(|bid| after["batches"].get(bid).map(|b| (bid, b)))
                    {
                        validate_batch_entry(after, old_bid, batch)?;
                    }
                }
            }
            validate_job(after, job)?;
        }
    }
    let prev_batches = before["batches"].as_object();
    for (bid, batch) in after["batches"].as_object().into_iter().flatten() {
        if prev_batches.and_then(|m| m.get(bid)) != Some(batch) {
            validate_batch_entry(after, bid, batch)?;
        }
    }
    let prev_breq = before["batch_requests"].as_object();
    for (req, id) in after["batch_requests"].as_object().into_iter().flatten() {
        if prev_breq.and_then(|m| m.get(req)) != Some(id)
            && id
                .as_str()
                .is_none_or(|id| after["batches"].get(id).is_none())
        {
            return Err(error());
        }
    }
    Ok(())
}

pub(crate) fn edit_operation_store<T>(
    store: &OperationStore,
    may_add_terminal: bool,
    f: impl FnOnce(&mut Value, &mut TouchedEntries) -> Result<T>,
) -> Result<T> {
    let pruned = std::cell::Cell::new(false);
    let touched = std::cell::RefCell::new(TouchedEntries::default());
    store.0.transaction_diff_validated(
        |data| {
            OperationStore::normalize(data);
            let out = f(data, &mut touched.borrow_mut())?;
            if may_add_terminal {
                pruned.set(OperationStore::prune_terminal_jobs(data));
            }
            Ok(out)
        },
        |before, after| {
            let borrowed = touched.borrow();
            validate_store_incremental(before, after, pruned.get(), Some(&borrowed))
        },
    )
}

#[derive(Clone)]
pub struct OperationStore(pub Store, Arc<AtomicBool>);
impl OperationStore {
    pub fn new(path: PathBuf) -> Self {
        let lock = path.with_extension("lock");
        Self::with_lock(path, lock)
    }
    pub fn with_lock(path: PathBuf, lock: PathBuf) -> Self {
        Self(
            Store::with_lock(
                path,
                lock,
                json!({"version":1,"jobs":{},"requests":{},"batches":{},"batch_requests":{}}),
                validate_store,
            ),
            Arc::new(AtomicBool::new(false)),
        )
    }
    pub(crate) fn is_recovered(&self) -> bool {
        self.1.load(Ordering::Acquire)
    }
    fn normalize(data: &mut Value) {
        for field in ["batches", "batch_requests"] {
            if data.get(field).is_none() {
                data[field] = json!({});
            }
        }
    }
    pub fn read_shared(&self) -> Result<Arc<Value>> {
        Ok(self.read_shared_versioned()?.1)
    }
    pub(crate) fn read_shared_versioned(&self) -> Result<(u64, Arc<Value>)> {
        let (rev, mut data) = self.0.read_shared_versioned()?;
        if data.get("batches").is_none() || data.get("batch_requests").is_none() {
            Self::normalize(Arc::make_mut(&mut data));
        }
        Ok((rev, data))
    }
    pub fn transaction<T>(&self, f: impl FnOnce(&mut Value) -> Result<T>) -> Result<T> {
        let pruned = std::cell::Cell::new(false);
        self.0.transaction_diff_validated(
            |data| {
                Self::normalize(data);
                let out = f(data)?;
                pruned.set(Self::prune_terminal_jobs(data));
                Ok(out)
            },
            |before, after| validate_store_incremental(before, after, pruned.get(), None),
        )
    }
    /// The account in the result of a job is read once, when the job has
    /// just finished. After five minutes it leaves with the next update of any
    /// job; a submission alone does not clear it, the run that follows does.
    fn drop_read_accounts(data: &mut Value, now: chrono::DateTime<chrono::Utc>) {
        let before = crate::compat::datetime(now - chrono::Duration::minutes(5));
        for (_, job) in data["jobs"].as_object_mut().into_iter().flatten() {
            if !PENDING.contains(&string(&job["status"]))
                && !repeat_open(job)
                && string(&job["updated_at"]) < before.as_str()
            {
                if let Some(result) = job.get_mut("result").and_then(Value::as_object_mut) {
                    result.shift_remove("account");
                }
            }
        }
    }
    fn prune_terminal_jobs(data: &mut Value) -> bool {
        let Some(jobs) = data["jobs"].as_object() else {
            return false;
        };
        let jobs_len = jobs.len();
        if jobs_len <= MAX_TERMINAL_JOBS {
            return false;
        }
        let non_pending_upper_bound = jobs
            .values()
            .filter(|job| !PENDING.contains(&string(&job["status"])) && !repeat_open(job))
            .count();
        if non_pending_upper_bound <= MAX_TERMINAL_JOBS {
            return false;
        }
        let mut open_series = BTreeSet::new();
        for job in jobs.values() {
            if repeat_open(job) {
                let series = string(&job["repeat_series_id"]);
                if !series.is_empty() {
                    open_series.insert(series.to_owned());
                }
            }
        }
        let mut active_batches = BTreeSet::new();
        for (bid, batch) in data["batches"].as_object().into_iter().flatten() {
            let has_pending = batch["job_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .any(|jid| {
                    jobs.get(jid)
                        .is_some_and(|job| PENDING.contains(&string(&job["status"])))
                });
            if has_pending {
                active_batches.insert(bid.clone());
            }
        }
        let mut protected = BTreeSet::new();
        let mut terminal_candidates = Vec::new();
        // A finished batch ages as one unit, from when its last job finished: a batch
        // as large as the limit keeps every result while it is the most recent work.
        let mut batch_stamps: BTreeMap<&str, &str> = BTreeMap::new();
        for (jid, job) in jobs {
            let is_pending = PENDING.contains(&string(&job["status"]));
            let in_open_series =
                repeat_open(job) || open_series.contains(string(&job["repeat_series_id"]));
            let batch = string(&job["batch_id"]);
            if is_pending || in_open_series || active_batches.contains(batch) {
                protected.insert(jid.clone());
            } else {
                let stamp = job["updated_at"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| job["created_at"].as_str())
                    .unwrap_or("");
                if !batch.is_empty() {
                    let latest = batch_stamps.entry(batch).or_insert(stamp);
                    *latest = stamp.max(*latest);
                }
                terminal_candidates.push((stamp, batch, jid.clone()));
            }
        }
        if terminal_candidates.len() <= MAX_TERMINAL_JOBS {
            return false;
        }
        let mut terminal_candidates: Vec<(&str, String)> = terminal_candidates
            .into_iter()
            .map(|(stamp, batch, jid)| (batch_stamps.get(batch).copied().unwrap_or(stamp), jid))
            .collect();
        terminal_candidates.sort();
        let skip = terminal_candidates.len() - MAX_TERMINAL_JOBS;
        let mut retain_ids = protected;
        for (_, jid) in terminal_candidates.into_iter().skip(skip) {
            retain_ids.insert(jid);
        }
        let mut worklist: Vec<String> = retain_ids.iter().cloned().collect();
        while let Some(jid) = worklist.pop() {
            if let Some(next_id) = jobs
                .get(&jid)
                .and_then(|j| j.get("next_operation_id"))
                .and_then(Value::as_str)
            {
                if jobs.contains_key(next_id) && retain_ids.insert(next_id.to_owned()) {
                    worklist.push(next_id.to_owned());
                }
            }
        }
        if retain_ids.len() == jobs_len {
            return false;
        }
        data["jobs"]
            .as_object_mut()
            .unwrap()
            .retain(|jid, _| retain_ids.contains(jid));
        if let Some(batches) = data["batches"].as_object_mut() {
            batches.retain(|_, batch| {
                if let Some(job_ids) = batch["job_ids"].as_array_mut() {
                    job_ids.retain(|j| j.as_str().is_some_and(|jid| retain_ids.contains(jid)));
                    !job_ids.is_empty()
                } else {
                    false
                }
            });
        }
        let surviving_batches: BTreeSet<String> = data["batches"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(bid, _)| bid.clone())
            .collect();
        if let Some(batch_requests) = data["batch_requests"].as_object_mut() {
            batch_requests
                .retain(|_, bid| bid.as_str().is_some_and(|b| surviving_batches.contains(b)));
        }
        if let Some(requests) = data["requests"].as_object_mut() {
            requests.retain(|_, jid| jid.as_str().is_some_and(|j| retain_ids.contains(j)));
        }
        true
    }
    pub fn recover_startup(&self) -> Result<()> {
        let raw = self.read_shared()?;
        let jobs = raw["jobs"]
            .as_object()
            .ok_or_else(|| Error::new(503, "操作状态无法读取"))?;
        let needs_recovery = jobs.values().any(|job| job["status"] == "running")
            || raw["batches"]
                .as_object()
                .into_iter()
                .flat_map(|batches| batches.values())
                .filter_map(|batch| batch["chunks"].as_array())
                .flatten()
                .any(|chunk| chunk["status"] == "dispatched");
        if needs_recovery {
            edit_operation_store(self, false, |state, touched| {
                if let Some(jobs) = state["jobs"].as_object_mut() {
                    for (jid, job) in jobs
                        .iter_mut()
                        .filter(|(_, job)| job["status"] == "running")
                    {
                        job["status"] = "checking".into();
                        job["reason"] = "服务重启，核对已派发请求".into();
                        touched.jobs.insert(jid.clone());
                    }
                }
                if let Some(batches) = state["batches"].as_object_mut() {
                    for (bid, batch) in batches.iter_mut() {
                        let mut changed = false;
                        for chunk in batch["chunks"]
                            .as_array_mut()
                            .into_iter()
                            .flatten()
                            .filter(|chunk| chunk["status"] == "dispatched")
                        {
                            chunk["status"] = "checking".into();
                            changed = true;
                        }
                        if changed {
                            touched.batches.insert(bid.clone());
                        }
                    }
                }
                Ok(())
            })?;
        }
        self.1.store(true, Ordering::Release);
        Ok(())
    }
}

/// Domain controllers implement the remaining operations without delegating to
/// another service or a legacy runtime. Shared guards survive native requests.
pub trait Backend: Send + Sync {
    fn now(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now()
    }
    fn mark(&self, id: i64) -> Result<Value>;
    fn dispatch<'a>(
        &'a self,
        row: &'a Value,
        job: &'a Value,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Value>>;
    fn model_get(&self, id: &str) -> Result<Value>;
    fn model_jobs(&self) -> Result<Vec<Value>>;
    fn model_cancel<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Value>>;
    fn test_config(&self) -> Result<(String, usize)>;
    fn retry_config(&self) -> Result<crate::recovery_rules::Policy> {
        Ok(crate::recovery_rules::Policy::default())
    }
    fn cycle_observation<'a>(
        &'a self,
        _id: i64,
        _key: &'a str,
    ) -> BoxFuture<'a, Result<CycleObservation>> {
        Box::pin(async { Err(Error::new(422, "此服务不支持持续预约")) })
    }
    fn cycle_observations<'a>(
        &'a self,
        _accounts: &'a [i64],
    ) -> BoxFuture<'a, Result<BTreeMap<i64, Result<CycleObservation>>>> {
        Box::pin(async { Err(Error::new(422, "此服务不支持持续预约")) })
    }
    fn test_slots(&self) -> Option<TestSlots> {
        None
    }
    fn account_deleted(&self, _id: i64) {}
    fn invalidate_snapshot(&self) {}
}

const MAX_EVENT_BUFFER_ITEMS: usize = 4_096;
const MAX_EVENT_BUFFER_BYTES: usize = 8 * 1024 * 1024;
const MAX_MEDIA_EVENT_ITEMS: usize = 8;
const MAX_MEDIA_EVENT_BYTES: usize = 96 * 1024 * 1024;
const MAX_TOTAL_EVENT_BUFFER_BYTES: usize = 128 * 1024 * 1024;

fn estimate_value_bytes(value: &Value) -> usize {
    match value {
        Value::Null => 4,
        Value::Bool(b) => {
            if *b {
                4
            } else {
                5
            }
        }
        Value::Number(_) => 16,
        Value::String(s) => s.len().saturating_add(2),
        Value::Array(items) => items.iter().fold(2usize, |acc, item| {
            acc.saturating_add(estimate_value_bytes(item))
                .saturating_add(1)
        }),
        Value::Object(map) => map.iter().fold(2usize, |acc, (k, v)| {
            acc.saturating_add(k.len())
                .saturating_add(4)
                .saturating_add(estimate_value_bytes(v))
        }),
    }
}

struct EventBuffer {
    items: Vec<Value>,
    bytes: usize,
    media_items: usize,
    media_bytes: usize,
    truncated_text: bool,
    truncated_media: bool,
    terminal_at: Option<chrono::DateTime<chrono::Utc>>,
    last_push_at: chrono::DateTime<chrono::Utc>,
}

impl EventBuffer {
    fn total_bytes(&self) -> usize {
        self.bytes.saturating_add(self.media_bytes)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct ActiveScanSummary {
    pub rev: u64,
    pub has_immediate: bool,
    pub has_active_queued_or_checking: bool,
    pub has_active_cycle: bool,
    pub has_waiting_cycle: bool,
    pub earliest_due: Option<chrono::DateTime<chrono::Utc>>,
}

pub struct Operations {
    pub actions: Actions,
    pub store: OperationStore,
    pub backend: Arc<dyn Backend>,
    pub submit_lock: AsyncMutex<()>,
    pub keys: Mutex<BTreeMap<String, String>>,
    verified_auths: Mutex<BTreeMap<String, crate::upstream::VerifiedAuth>>,
    events: Mutex<BTreeMap<String, EventBuffer>>,
    tasks: Mutex<BTreeMap<String, JoinHandle<()>>>,
    pub budget: Arc<Semaphore>,
    pub(crate) wake: tokio::sync::Notify,
    progress_wake: tokio::sync::Notify,
    closing: AtomicBool,
    pub(super) cycle_poll_cache: Mutex<Option<(u64, u64, chrono::DateTime<chrono::Utc>)>>,
    scheduled_results_cache: Mutex<(u64, u64)>,
    pub(super) active_scan_cache: Mutex<ActiveScanSummary>,
}
impl Operations {
    pub fn new(
        actions: Actions,
        backend: Arc<dyn Backend>,
        budget: Arc<Semaphore>,
    ) -> Result<Arc<Self>> {
        let queue = Self::new_deferred(actions, backend, budget)?;
        queue.store.recover_startup()?;
        Ok(queue)
    }
    pub fn new_deferred(
        actions: Actions,
        backend: Arc<dyn Backend>,
        budget: Arc<Semaphore>,
    ) -> Result<Arc<Self>> {
        let store = OperationStore::new(
            actions
                .settings
                .usage_path
                .with_file_name("account-operations.json"),
        );
        store.read_shared()?;
        Ok(Arc::new(Self {
            actions,
            store,
            backend,
            submit_lock: AsyncMutex::new(()),
            keys: Mutex::new(BTreeMap::new()),
            verified_auths: Mutex::new(BTreeMap::new()),
            events: Mutex::new(BTreeMap::new()),
            tasks: Mutex::new(BTreeMap::new()),
            budget,
            wake: tokio::sync::Notify::new(),
            progress_wake: tokio::sync::Notify::new(),
            closing: AtomicBool::new(false),
            cycle_poll_cache: Mutex::new(None),
            scheduled_results_cache: Mutex::new((0, 0)),
            active_scan_cache: Mutex::new(ActiveScanSummary::default()),
        }))
    }
    pub fn public(&self, job: &Value, detail: bool, after: usize) -> Value {
        let mut out: Value = job
            .as_object()
            .unwrap()
            .iter()
            .filter(|(field, _)| {
                !matches!(
                    field.as_str(),
                    "client_id"
                        | "request_id"
                        | "request_hash"
                        | "expected_version"
                        | "payload"
                        | "template_target"
                        | "managed_child_ids"
                        | "detached"
                        | "retry_policy"
                        | "notification_suppressed"
                )
            })
            .map(|(field, value)| (field.clone(), value.clone()))
            .collect::<serde_json::Map<_, _>>()
            .into();
        let requested = match &job["payload"] {
            Value::Object(map) => map
                .iter()
                .filter(|(field, _)| {
                    !matches!(
                        field.as_str(),
                        "prompt"
                            | "image_data_url"
                            | "audio_data_url"
                            | "expected_version"
                            | "detach_managed"
                    )
                })
                .map(|(field, value)| (field.clone(), value.clone()))
                .collect::<serde_json::Map<_, _>>()
                .into(),
            value => value.clone(),
        };
        out["requested"] = requested;
        if let Some(result) = out["result"].as_object_mut() {
            result.shift_remove("detached");
        }
        if detail && job["action"] == "test" {
            let events = self.events.lock().unwrap_or_else(|e| e.into_inner());
            let values = events
                .get(string(&job["id"]))
                .map(|buf| buf.items.as_slice())
                .unwrap_or(&[]);
            out["events"] = json!(values.iter().skip(after).take(100).collect::<Vec<_>>());
            out["next_event"] = json!(values.len().min(after.saturating_add(100)));
        }
        out
    }
    /// A job as the lists show it: only a read of the job itself answers with
    /// the account in its result.
    fn listed(&self, job: &Value) -> Value {
        let mut out = self.public(job, false, 0);
        if let Some(result) = out["result"].as_object_mut() {
            result.shift_remove("account");
        }
        out
    }
    pub fn model_view(job: &Value) -> Value {
        json!({
            "id": job["id"],
            "account_id": job["account_id"],
            "account_name": job["account_name"],
            "action": "model_test",
            "status": if job["status"]=="retrying" {json!("running")} else {job["status"].clone()},
            "reason": job.get("error").cloned().unwrap_or(json!("")),
            "requested": {"model_id":job["requested_model"],"concurrency":job["concurrency"]}
        })
    }
    pub fn get(&self, jid: &str, after: usize) -> Result<Value> {
        if validation::hex(&json!(jid), 32).is_err() {
            return Err(Error::new(404, "操作不存在"));
        }
        let data = self.store.read_shared()?;
        if let Some(job) = data["jobs"].get(jid) {
            Ok(self.public(job, true, after))
        } else {
            Ok(Self::model_view(&self.backend.model_get(jid)?))
        }
    }
    pub async fn get_wait(&self, jid: &str, after: Option<usize>, wait_ms: u64) -> Result<Value> {
        let cursor = after.unwrap_or(0);
        if wait_ms == 0 {
            return self.get(jid, cursor);
        }
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        let mut initial_view: Option<Value> = None;
        loop {
            let store_notified = self.store.0.notified();
            let event_notified = self.progress_wake.notified();
            tokio::pin!(store_notified);
            tokio::pin!(event_notified);
            store_notified.as_mut().enable();
            event_notified.as_mut().enable();

            let view = self.get(jid, cursor)?;
            let status = string(&view["status"]);
            if !matches!(status, "queued" | "running" | "checking") {
                return Ok(view);
            }
            if let Some(after_cursor) = after {
                if view["next_event"]
                    .as_u64()
                    .is_some_and(|next| (next as usize) > after_cursor)
                {
                    return Ok(view);
                }
            }
            if let Some(prev) = &initial_view {
                let changed = if after.is_some() {
                    prev != &view
                } else {
                    prev["status"] != view["status"] || prev["reason"] != view["reason"]
                };
                if changed {
                    return Ok(view);
                }
            } else {
                initial_view = Some(view.clone());
            }
            let now = Instant::now();
            if now >= deadline
                || self.closing.load(Ordering::Acquire)
                || self.actions.supervisor.is_stopping()
            {
                return Ok(view);
            }
            tokio::select! {
                _ = store_notified => {}
                _ = event_notified => {}
                _ = tokio::time::sleep(deadline - now) => {
                    return self.get(jid, cursor);
                }
            }
        }
    }
    pub async fn listing_wait(&self, bid: Option<&str>, wait_ms: u64) -> Result<Value> {
        let Some(bid) = bid.filter(|_| wait_ms > 0) else {
            return self.listing(bid);
        };
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        let mut initial_view: Option<Value> = None;
        loop {
            let store_notified = self.store.0.notified();
            let event_notified = self.progress_wake.notified();
            tokio::pin!(store_notified);
            tokio::pin!(event_notified);
            store_notified.as_mut().enable();
            event_notified.as_mut().enable();

            let view = self.listing(Some(bid))?;
            let has_active =
                view["items"].as_array().into_iter().flatten().any(|item| {
                    matches!(string(&item["status"]), "queued" | "running" | "checking")
                });
            if !has_active {
                return Ok(view);
            }
            if let Some(prev) = &initial_view {
                if prev != &view {
                    return Ok(view);
                }
            } else {
                initial_view = Some(view.clone());
            }
            let now = Instant::now();
            if now >= deadline
                || self.closing.load(Ordering::Acquire)
                || self.actions.supervisor.is_stopping()
            {
                return Ok(view);
            }
            tokio::select! {
                _ = store_notified => {}
                _ = event_notified => {}
                _ = tokio::time::sleep(deadline - now) => {
                    return self.listing(Some(bid));
                }
            }
        }
    }
    pub fn listing(&self, bid: Option<&str>) -> Result<Value> {
        let data = self.store.read_shared()?;
        if let Some(bid) = bid {
            if validation::hex(&json!(bid), 32).is_err() || data["batches"].get(bid).is_none() {
                return Err(Error::new(404, "批量操作不存在"));
            }
            let items: Vec<_> = data["batches"][bid]["job_ids"]
                .as_array()
                .ok_or_else(|| Error::new(503, "操作状态无法读取"))?
                .iter()
                .map(|j| self.listed(&data["jobs"][string(j)]))
                .collect();
            return Ok(
                json!({"batch_id":bid,"pending":items.iter().filter(|v|PENDING.contains(&string(&v["status"]))).count(),"items":items}),
            );
        }
        let mut pending = Vec::new();
        let mut recent: Vec<&Value> = Vec::with_capacity(31);
        for job in data["jobs"].as_object().unwrap().values() {
            if cycle::pending(job) {
                pending.push(job);
            } else if job["repeat_state"] != "continued" {
                // Insert after equal timestamps to preserve the stable order
                // of the previous full-history sort.
                let index = recent.partition_point(|item| {
                    string(&item["created_at"]) >= string(&job["created_at"])
                });
                if index < 30 {
                    recent.insert(index, job);
                    recent.truncate(30);
                }
            }
        }
        pending.sort_by(|a, b| string(&b["created_at"]).cmp(string(&a["created_at"])));
        let mut items: Vec<_> = pending
            .into_iter()
            .chain(recent)
            .map(|job| self.listed(job))
            .collect();
        items.extend(
            self.backend
                .model_jobs()?
                .iter()
                .filter(|j| {
                    matches!(
                        string(&j["status"]),
                        "queued" | "running" | "retrying" | "needs_confirmation"
                    )
                })
                .map(Self::model_view),
        );
        Ok(json!({"pending":items.iter().filter(|v|cycle::pending(v)).count(),"items":items}))
    }
    pub fn update(&self, jid: &str, changes: Value) -> Result<Value> {
        self.update_many(&[(jid, changes)])?
            .pop()
            .ok_or_else(Error::internal)
    }
    pub(crate) fn update_many(&self, changes: &[(&str, Value)]) -> Result<Vec<Value>> {
        let guarded: Vec<(&str, Option<&str>, Value)> = changes
            .iter()
            .map(|(jid, patch)| (*jid, None, patch.clone()))
            .collect();
        self.update_many_inner(&guarded).map(|(updated, _)| updated)
    }

    pub(crate) fn update_many_matching(
        &self,
        changes: &[(&str, &str, Value)],
    ) -> Result<BTreeSet<String>> {
        let guarded: Vec<(&str, Option<&str>, Value)> = changes
            .iter()
            .map(|(jid, expected, patch)| (*jid, Some(*expected), patch.clone()))
            .collect();
        self.update_many_inner(&guarded).map(|(_, applied)| applied)
    }

    fn update_many_inner(
        &self,
        changes: &[(&str, Option<&str>, Value)],
    ) -> Result<(Vec<Value>, BTreeSet<String>)> {
        let became_terminal = std::cell::Cell::new(false);
        let pruned = std::cell::Cell::new(false);
        let touched = std::cell::RefCell::new(TouchedEntries::default());
        let (updated, applied) = self.store.0.transaction_diff_validated(
            |data| {
                OperationStore::normalize(data);
                let now = self.backend.now();
                let at = crate::compat::datetime(now);
                let mut updated = Vec::with_capacity(changes.len());
                let mut applied = BTreeSet::new();
                let mut touched_ref = touched.borrow_mut();
                for (jid, expected_status, changes) in changes {
                    let job = data["jobs"]
                        .get_mut(*jid)
                        .ok_or_else(|| Error::new(404, "操作不存在"))?;
                    let was_pending = PENDING.contains(&string(&job["status"])) || repeat_open(job);
                    let status_ok =
                        expected_status.is_none_or(|expected| string(&job["status"]) == expected);
                    if status_ok && !(job["action"] == "test" && job["status"] == "cancelled") {
                        job.as_object_mut()
                            .ok_or_else(|| Error::new(503, "操作状态无法读取"))?
                            .extend(changes.as_object().cloned().ok_or_else(Error::invalid)?);
                        job["updated_at"] = at.clone().into();
                        if job["repeat_state"] == "stopped" && job["status"] == "queued" {
                            job["status"] = "cancelled".into();
                            job["reason"] = job["repeat_reason"].clone();
                        }
                        if job["repeat_state"] == "active"
                            && matches!(string(&job["status"]), "failed" | "needs_confirmation")
                        {
                            job["repeat_state"] = "needs_confirmation".into();
                            job["repeat_reason"] = job["reason"].clone();
                        }
                        if !PENDING.contains(&string(&job["status"])) {
                            for name in ["prompt", "image_data_url", "audio_data_url"] {
                                job["payload"]
                                    .as_object_mut()
                                    .ok_or_else(|| Error::new(503, "操作状态无法读取"))?
                                    .shift_remove(name);
                            }
                        }
                        touched_ref.jobs.insert((*jid).to_owned());
                        applied.insert((*jid).to_owned());
                    }
                    let is_pending = PENDING.contains(&string(&job["status"])) || repeat_open(job);
                    if was_pending && !is_pending {
                        became_terminal.set(true);
                    }
                    updated.push(job.clone());
                }
                drop(touched_ref);
                if !applied.is_empty() {
                    OperationStore::drop_read_accounts(data, now);
                }
                if became_terminal.get() {
                    pruned.set(OperationStore::prune_terminal_jobs(data));
                }
                Ok((updated, applied))
            },
            |before, after| {
                let borrowed = touched.borrow();
                validate_store_incremental(before, after, pruned.get(), Some(&borrowed))
            },
        )?;
        let mut keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        let mut verified = self
            .verified_auths
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for job in &updated {
            if !Self::needs_key(job) {
                let id = string(&job["id"]);
                keys.remove(id);
                verified.remove(id);
            }
        }
        Ok((updated, applied))
    }
    pub fn fingerprint(&self, row: &Value, job: &Value) -> Result<String> {
        let id = integer(&row["id"]).ok_or_else(Error::invalid)?;
        if job["action"] == "account_template" {
            return Ok(string(&account_templates::account_version(row)).to_owned());
        }
        if job["action"] == "degradation_mark" {
            return Ok(string(&self.backend.mark(id)?["version"]).to_owned());
        }
        Ok(string(&operation_versions(row)[string(&job["action"])]).to_owned())
    }
    pub fn current(&self, row: &Value, job: &Value) -> Result<Value> {
        let action = string(&job["action"]);
        if EDIT_ACTIONS.contains(&action) {
            return current_value(row, action);
        }
        if matches!(action, "groups" | "schedulable") {
            let field = if action == "groups" {
                "group_ids"
            } else {
                action
            };
            return Ok(json!({field:row[field]}));
        }
        Ok(pick(row, &["id", "name", "platform", "type", "status"]))
    }
    fn achieved(&self, row: Option<&Value>, job: &Value) -> Result<bool> {
        let action = string(&job["action"]);
        let p = &job["payload"];
        if action == "delete" {
            return Ok(row.is_none());
        }
        let Some(row) = row else {
            return Ok(false);
        };
        if EDIT_ACTIONS.contains(&action) {
            return Ok(target_reached(row, action, p));
        }
        let id = integer(&row["id"]).ok_or_else(Error::invalid)?;
        Ok(match action {
            "schedulable" => row[action] == p[action],
            "groups" => {
                let current = ids(&row["group_ids"]);
                let scope = ids(&p["scope_group_ids"]);
                current
                    .intersection(&scope)
                    .copied()
                    .collect::<BTreeSet<_>>()
                    == ids(&p["group_ids"])
            }
            "recover" => !recoverable(row, self.backend.now()),
            "account_template" => {
                let target = if job["status"] == "checking" && job["template_target"].is_object() {
                    job["template_target"].clone()
                } else {
                    self.actions.templates.desired(p)?
                };
                account_templates::eligible(row)
                    && !account_templates::passthrough(row)
                    && row["model_mapping"]
                        .as_object()
                        .cloned()
                        .unwrap_or_default()
                        == target.as_object().cloned().unwrap_or_default()
            }
            "degradation_mark" => truthy(&self.backend.mark(id)?["marked"]) == truthy(&p["marked"]),
            _ => false,
        })
    }
    pub fn audit(&self, job: &Value, result: &str) {
        self.actions.audit(
            "desktop_operation",
            json!({"operation_id":job["id"],"account_id":job["account_id"],"action":job["action"],"result":result}),
        );
    }
    async fn read_account(&self, id: i64) -> Result<Option<Value>> {
        match self.actions.account_metadata(id, None).await {
            Ok(row) => Ok(Some(row)),
            Err(e) if e.status.as_u16() == 404 => Ok(None),
            Err(e) => Err(e),
        }
    }
    fn resolve_test_model(&self, row: &Value, payload: &mut Value) -> Result<()> {
        if row["platform"] == "openai" && string(&payload["model_id"]).trim().is_empty() {
            let model = self.backend.test_config()?.0;
            if !account_templates::MODEL_ID.is_match(&model) {
                return Err(Error::new(422, "测活模型配置无效"));
            }
            payload["model_id"] = model.into();
        }
        Ok(())
    }
    fn try_launch_immediate(self: &Arc<Self>, job: &Value, row: &Value) -> Result<bool> {
        if job["status"] != "queued"
            || job["scheduled_at"].is_string()
            || job.get("repeat").is_some()
            || job["next_retry_at"].is_string()
        {
            return Ok(false);
        }
        if short(job) {
            self.launch(job.clone(), None, None);
            return Ok(true);
        }
        let jid = string(&job["id"]);
        let lock_set = crate::account_locks::lock_ids(row);
        {
            let data = self.store.read_shared()?;
            let jobs = data["jobs"]
                .as_object()
                .ok_or_else(|| Error::new(503, "操作状态无法读取"))?;
            let running = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            if running.contains_key(jid) || running.len() >= 8 {
                return Ok(false);
            }
            let occupied = running
                .keys()
                .filter_map(|id| jobs.get(id))
                .filter(|j| !short(j))
                .flat_map(|j| {
                    [
                        integer(&j["account_id"]).unwrap_or(0),
                        integer(&j["parent_account_id"]).unwrap_or(0),
                    ]
                })
                .filter(|id| *id > 0)
                .any(|id| lock_set.contains(&id));
            if occupied {
                return Ok(false);
            }
        }
        if self.actions.locks.try_ids(lock_set).is_err() {
            return Ok(false);
        }
        let Ok(permit) = self.budget.clone().try_acquire_owned() else {
            return Ok(false);
        };
        let test_permit = if job["action"] == "test" {
            match self.backend.test_slots() {
                Some(slots) => match slots.acquire()? {
                    Some(tp) => Some(tp),
                    None => return Ok(false),
                },
                None => None,
            }
        } else {
            None
        };
        self.launch(job.clone(), Some(permit), test_permit);
        Ok(true)
    }
    pub async fn submit_validated(
        self: &Arc<Self>,
        aid: i64,
        request: crate::request_schema::Submission<'_>,
        key: &str,
    ) -> Result<Value> {
        self.submit_validated_inner(aid, request, key, None, false)
            .await
    }
    pub(crate) async fn submit_http(
        self: &Arc<Self>,
        aid: i64,
        request: crate::request_schema::Submission<'_>,
        key: &str,
        verified_auth: Option<crate::upstream::VerifiedAuth>,
    ) -> Result<Value> {
        let live = self.store.is_recovered();
        self.submit_validated_inner(aid, request, key, verified_auth.filter(|_| live), live)
            .await
    }
    async fn submit_validated_inner(
        self: &Arc<Self>,
        aid: i64,
        request: crate::request_schema::Submission<'_>,
        key: &str,
        verified_auth: Option<crate::upstream::VerifiedAuth>,
        immediate_dispatch: bool,
    ) -> Result<Value> {
        if aid < 1 {
            return Err(Error::new(422, "账号编号无效"));
        }
        let crate::request_schema::Submission {
            action,
            rid,
            client,
            expected,
            payload,
            scheduled,
            repeat,
        } = request;
        let mut payload = validation::operation_payload(action, payload.unwrap_or(&json!({})))?;
        if (scheduled.is_some() || repeat.is_some())
            && (action != "test"
                || !matches!(string(&payload["mode"]), "default" | "text")
                || repeat.is_some() && payload["mode"] != "default"
                || truthy(&payload["prompt"])
                || truthy(&payload["image_data_url"])
                || truthy(&payload["audio_data_url"]))
        {
            return Err(Error::new(422, "预约仅支持普通测试连接"));
        }
        let signature = if let Some(repeat) = repeat {
            digest(&json!([action, payload, expected, repeat]))
        } else if let Some(at) = scheduled {
            digest(&json!([
                action,
                payload,
                expected,
                crate::compat::datetime(at)
            ]))
        } else {
            digest(&json!([action, payload, expected]))
        };
        let submit = self.submit_lock.lock().await;
        let data = self.store.read_shared()?;
        if data["batch_requests"].get(rid).is_some() {
            return Err(idempotency("请求 ID 已用于批量操作"));
        }
        if let Some(jid) = data["requests"].get(rid).and_then(Value::as_str) {
            let old = &data["jobs"][jid];
            if old["account_id"] != aid
                || old["action"] != action
                || old["client_id"] != client
                || old["request_hash"] != signature
            {
                return Err(idempotency("请求 ID 已用于其他操作"));
            }
            self.keys
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(jid.into(), key.into());
            if let Some(verified) = verified_auth {
                self.verified_auths
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(jid.into(), verified);
            }
            return Ok(self.public(old, false, 0));
        }
        if scheduled.is_some_and(|at| at <= self.backend.now()) {
            return Err(Error::new(422, "预约时间须晚于当前时间"));
        }
        let priority = if action == "priority" {
            Some(self.actions.priorities.enter().await?)
        } else {
            None
        };
        let row = self.actions.account_metadata(aid, None).await?;
        if repeat.is_some() {
            if row["platform"] != "openai" || row["type"] != "oauth" {
                return Err(Error::new(422, "持续预约仅支持 OpenAI OAuth 账号"));
            }
            if data["jobs"]
                .as_object()
                .unwrap()
                .values()
                .any(|job| job["account_id"] == aid && repeat_open(job))
            {
                return Err(Error::new(409, "此账号已有连续预约，请先停止现有预约"));
            }
        }
        if action == "test" {
            self.resolve_test_model(&row, &mut payload)?;
        }
        let jid = id();
        let mut job = json!({
            "id": jid,
            "account_id": aid,
            "account_name": row["name"],
            "action": action,
            "payload": payload,
            "expected_version": expected,
            "client_id": client,
            "request_id": rid,
            "request_hash": signature,
            "parent_account_id": row["parent_account_id"],
            "created_at": crate::compat::datetime(self.backend.now()),
            "updated_at": crate::compat::datetime(self.backend.now()),
            "status": "queued",
            "reason": "等待执行",
            "result": null
        });
        if let Some(at) = scheduled {
            job["scheduled_at"] = crate::compat::datetime(at).into();
            job["reason"] = "等待预约时间".into();
        }
        if action == "account_template" {
            match self.actions.templates.desired(&payload) {
                Ok(target) => job["template_target"] = target,
                Err(e) if e.status.as_u16() == 409 => {
                    job["status"] = "needs_confirmation".into();
                    job["reason"] = e.detail;
                }
                Err(e) => return Err(e),
            }
        }
        if self.fingerprint(&row, &job)? != expected {
            job["status"] = "needs_confirmation".into();
            job["reason"] = "相关字段已变化，请核对后重新提交".into();
            job["current"] = self.current(&row, &job)?;
        }
        if repeat.is_some() {
            self.initialize_cycle(&mut job, key).await?;
        }
        {
            self.keys
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(jid.clone(), key.into());
            if let Some(verified) = verified_auth {
                self.verified_auths
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(jid.clone(), verified);
            }
            let may_add_terminal = !PENDING.contains(&string(&job["status"])) && !repeat_open(&job);
            let tx_result = edit_operation_store(&self.store, may_add_terminal, |data, touched| {
                if SUPERSEDE.contains(&action) {
                    let at = crate::compat::datetime(self.backend.now());
                    for (old_id, old) in data["jobs"].as_object_mut().unwrap().iter_mut() {
                        if old["account_id"] == aid
                            && old["client_id"] == client
                            && old["action"] == action
                            && matches!(string(&old["status"]), "queued" | "needs_confirmation")
                        {
                            old["status"] = "superseded".into();
                            old["reason"] = "已由本客户端的新请求替代".into();
                            old["updated_at"] = at.clone().into();
                            touched.jobs.insert(old_id.clone());
                        }
                    }
                }
                data["jobs"][&jid] = job.clone();
                data["requests"][rid] = jid.clone().into();
                touched.jobs.insert(jid.clone());
                touched.requests.insert(rid.to_owned());
                Ok(())
            });
            if let Err(err) = tx_result {
                self.keys
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&jid);
                self.verified_auths
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&jid);
                return Err(err);
            }
        }
        self.audit(&job, "accepted");
        drop(priority);
        drop(submit);
        if short(&job) && job["status"] == "queued" {
            self.launch(job.clone(), None, None);
        } else if immediate_dispatch
            && scheduled.is_none()
            && repeat.is_none()
            && job["status"] == "queued"
        {
            if !self.try_launch_immediate(&job, &row)? {
                self.wake.notify_one();
            }
        } else {
            self.wake.notify_one();
        }
        Ok(self.public(&job, false, 0))
    }
    #[cfg(any(test, feature = "test-fixtures"))]
    pub async fn submit_batch_validated(
        &self,
        request: &Value,
        key: &str,
        template: bool,
    ) -> Result<Value> {
        self.submit_batch_validated_inner(request, key, template, None)
            .await
    }
    pub(crate) async fn submit_batch_http(
        &self,
        request: &Value,
        key: &str,
        template: bool,
        verified_auth: Option<crate::upstream::VerifiedAuth>,
    ) -> Result<Value> {
        let live = self.store.is_recovered();
        self.submit_batch_validated_inner(request, key, template, verified_auth.filter(|_| live))
            .await
    }
    async fn submit_batch_validated_inner(
        &self,
        request: &Value,
        key: &str,
        template: bool,
        verified_auth: Option<crate::upstream::VerifiedAuth>,
    ) -> Result<Value> {
        let action = if template {
            "account_template"
        } else {
            string(&request["action"])
        };
        let rid = string(&request["request_id"]);
        let client = string(&request["client_id"]);
        let accepted = request["accounts"].as_array().ok_or_else(Error::invalid)?;
        let seen: BTreeSet<_> = accepted
            .iter()
            .filter_map(|v| v["account_id"].as_i64())
            .collect();
        if seen.len() != accepted.len() {
            return Err(Error::new(422, "批量账号不能重复"));
        }
        let mut canonical = request.clone();
        let mut sorted = accepted.clone();
        sorted.sort_by_key(|v| v["account_id"].as_i64());
        canonical["accounts"] = sorted.into();
        canonical
            .as_object_mut()
            .ok_or_else(Error::invalid)?
            .shift_remove("request_id");
        let signature = digest(&canonical);
        let payload = &request["payload"];
        if action == "test" && payload["confirmed"] != true {
            return Err(Error::new(422, "请先确认连接测试"));
        }
        if action == "delete" && *payload != json!({"confirmed":true})
            || action == "groups" && *payload != json!({})
        {
            return Err(Error::new(422, "请确认删除，或核对批量操作参数"));
        }
        let item_payloads = if matches!(action, "groups" | "delete") {
            accepted
                .iter()
                .map(|item| validation::operation_payload(action, &item["payload"]))
                .collect::<Result<Vec<_>>>()?
        } else {
            Vec::new()
        };
        let _submit = self.submit_lock.lock().await;
        let data = self.store.read_shared()?;
        if data["requests"].get(rid).is_some() {
            return Err(idempotency("请求 ID 已用于其他操作"));
        }
        if let Some(bid) = data["batch_requests"].get(rid).and_then(Value::as_str) {
            if data["batches"][bid]["request_hash"] != signature {
                return Err(idempotency("请求 ID 已用于其他批量操作"));
            }
            let ids = data["batches"][bid]["job_ids"]
                .as_array()
                .ok_or_else(|| Error::new(503, "操作状态无法读取"))?;
            let ids = ids
                .iter()
                .map(|jid| {
                    jid.as_str()
                        .filter(|jid| {
                            data["jobs"]
                                .get(*jid)
                                .is_some_and(|job| job["batch_id"] == bid)
                        })
                        .ok_or_else(|| Error::new(503, "操作状态无法读取"))
                })
                .collect::<Result<Vec<_>>>()?;
            let mut keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
            let mut verified_map = self
                .verified_auths
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            for jid in ids {
                keys.insert(jid.into(), key.into());
                if let Some(verified) = &verified_auth {
                    verified_map.insert(jid.into(), verified.clone());
                }
            }
            drop((verified_map, keys));
            return self.listing(Some(bid));
        }
        let model = if action == "test" {
            let model = self.backend.test_config()?.0;
            if !account_templates::MODEL_ID.is_match(&model) {
                return Err(Error::new(422, "测活模型配置无效"));
            }
            model
        } else {
            String::new()
        };
        let (target, template_version) = if template {
            let target = self.actions.templates.desired(request)?;
            let view = self.actions.templates.view(None)?;
            let selected = &view["templates"][string(&request["template_id"])];
            if selected.is_null() || account_templates::combine(selected)? != target {
                return Err(Error::new(409, "模板内容已变化，请重新预览"));
            }
            (
                target,
                view["template_versions"][string(&request["template_id"])].clone(),
            )
        } else {
            (Value::Null, Value::Null)
        };
        let choices = if action == "proxy" && !payload["proxy_id"].is_null() {
            self.actions.proxies(key).await?
        } else {
            vec![]
        };
        let proxy_available = payload["proxy_id"].is_null()
            || choices
                .iter()
                .any(|p| p["id"] == payload["proxy_id"] && p["status"] == "active");
        let rows: BTreeMap<_, _> = self
            .actions
            .accounts(&seen.iter().copied().collect::<Vec<_>>())
            .await?
            .into_iter()
            .filter_map(|r| integer(&r["id"]).map(|id| (id, r)))
            .collect();
        let descendants = if action == "delete" {
            self.children(&seen.iter().copied().collect::<Vec<_>>())
                .await?
        } else {
            BTreeMap::new()
        };
        let bid = id();
        let created = crate::compat::datetime(self.backend.now());
        let mut jobs = vec![];
        for (index, item) in accepted.iter().enumerate() {
            let aid = item["account_id"].as_i64().ok_or_else(Error::invalid)?;
            let row = rows.get(&aid).unwrap_or(&Value::Null);
            let grok = row["platform"] == "grok";
            let p = match action {
                "test" => {
                    json!({"confirmed":true,"mode":if grok {"text"} else {"default"},"model_id":if grok {""} else {&model}})
                }
                "account_template" => {
                    json!({"template_id":request["template_id"],"template_version":template_version})
                }
                "delete" | "groups" => item_payloads[index].clone(),
                _ => payload.clone(),
            };
            let mut job = json!({
                "id": id(),
                "batch_id": bid,
                "account_id": aid,
                "account_name": clean(&row.get("name").cloned().filter(truthy).unwrap_or(json!(format!("#{aid}"))),200),
                "action": action,
                "payload": p,
                "expected_version": item["expected_version"],
                "client_id": client,
                "request_id": id(),
                "request_hash": if matches!(action,"test"|"account_template") {digest(&json!([p,item["expected_version"]]))} else {digest(&json!([action,p,item["expected_version"]]))},
                "parent_account_id": if action=="proxy" && !truthy(&row["parent_account_id"]) {row["extra"]["parent_account_id"].clone()} else {row["parent_account_id"].clone()},
                "created_at": created,
                "updated_at": created,
                "status": "queued",
                "reason": "等待执行",
                "result": null
            });
            if template {
                job["template_target"] = target.clone();
            }
            if action == "delete" {
                let children = descendants.get(&aid).cloned().unwrap_or_default();
                job["child_account_ids"] = json!(children);
            }
            self.evaluate_batch_job(&mut job, row, action, proxy_available)?;
            jobs.push(job);
        }
        {
            {
                let mut keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
                let mut verified_map = self
                    .verified_auths
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                for job in &jobs {
                    let jid = string(&job["id"]);
                    keys.insert(jid.into(), key.into());
                    if let Some(verified) = &verified_auth {
                        verified_map.insert(jid.into(), verified.clone());
                    }
                }
            }
            let has_terminal = jobs
                .iter()
                .any(|job| !PENDING.contains(&string(&job["status"])));
            let tx_result = edit_operation_store(&self.store, has_terminal, |data, touched| {
                let mut batch = json!({
                    "id":bid, "request_hash":signature, "client_id":client, "request_id":rid, "created_at":created,
                    "job_ids": jobs.iter().map(|job| &job["id"]).collect::<Vec<_>>()
                });
                if action == "test" {
                    batch["action"] = "test".into();
                }
                data["batches"][&bid] = batch;
                data["batch_requests"][rid] = bid.clone().into();
                touched.batches.insert(bid.clone());
                touched.batch_requests.insert(rid.to_owned());
                if matches!(action, "proxy" | "groups") {
                    let supersede_aids: BTreeSet<i64> = jobs
                        .iter()
                        .filter(|job| job["status"] == "queued")
                        .filter_map(|job| integer(&job["account_id"]))
                        .collect();
                    if !supersede_aids.is_empty() {
                        for (old_id, old) in data["jobs"]
                            .as_object_mut()
                            .ok_or_else(Error::internal)?
                            .iter_mut()
                        {
                            if integer(&old["account_id"])
                                .is_some_and(|aid| supersede_aids.contains(&aid))
                                && old["client_id"] == client
                                && old["action"] == action
                                && matches!(string(&old["status"]), "queued" | "needs_confirmation")
                            {
                                old["status"] = "superseded".into();
                                old["reason"] = "已由本客户端的新请求替代".into();
                                old["updated_at"] = created.clone().into();
                                touched.jobs.insert(old_id.clone());
                            }
                        }
                    }
                }
                for job in &jobs {
                    let jid = string(&job["id"]).to_owned();
                    let jreq = string(&job["request_id"]).to_owned();
                    data["jobs"][&jid] = job.clone();
                    data["requests"][&jreq] = job["id"].clone();
                    touched.jobs.insert(jid);
                    touched.requests.insert(jreq);
                }
                Ok(())
            });
            if let Err(err) = tx_result {
                let mut keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
                let mut verified_map = self
                    .verified_auths
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                for job in &jobs {
                    let jid = string(&job["id"]);
                    keys.remove(jid);
                    verified_map.remove(jid);
                }
                return Err(err);
            }
        }
        let audit_records: Vec<(&str, Value)> = jobs
            .iter()
            .map(|job| {
                (
                    "desktop_operation",
                    json!({"operation_id":job["id"],"account_id":job["account_id"],"action":job["action"],"result":"accepted"}),
                )
            })
            .collect();
        self.actions.audit_many(&audit_records);
        self.wake.notify_one();
        self.listing(Some(&bid))
    }
    fn evaluate_batch_job(
        &self,
        job: &mut Value,
        row: &Value,
        action: &str,
        proxy_available: bool,
    ) -> Result<()> {
        let mut change = None;
        if action == "test" {
            change = if row.is_null() || truthy(&row["deleted_at"]) {
                Some(("failed", "账号不存在或已删除"))
            } else if !matches!(string(&row["platform"]), "openai" | "grok")
                || !matches!(string(&row["type"]), "oauth" | "apikey")
            {
                Some(("failed", "此账号不支持连接测试"))
            } else if operation_versions(row)["test"] != job["expected_version"] {
                Some((
                    "needs_confirmation",
                    "账号凭据、代理或模型配置已变化，请刷新后重新选择",
                ))
            } else {
                None
            };
        } else if action == "account_template" {
            if !account_templates::eligible(row) {
                change = Some(("failed", "仅可应用到未删除的独立 OpenAI OAuth 或 Key 账号"));
            } else if account_templates::passthrough(row) {
                change = Some((
                    "needs_confirmation",
                    "透传模式会绕过模型限制，请先处理透传设置",
                ));
            } else if native_reached(Some(row), job) {
                job["status"] = "completed".into();
                job["reason"] = "".into();
                job["result"] = json!({"verified":true,"unchanged":true});
            } else if self.fingerprint(row, job)? != string(&job["expected_version"]) {
                change = Some(("needs_confirmation", "账号模型配置或凭据已变化，请重新预览"));
            }
        } else if action == "proxy" {
            if row.is_null() || truthy(&row["deleted_at"]) {
                change = Some(("failed", "账号已删除或不存在"));
            } else {
                let proxy_cap = settings_capabilities(row)["proxy"].clone();
                if proxy_cap["editable"] != true {
                    job["status"] = "failed".into();
                    job["reason"] = proxy_cap["reason"].clone();
                } else if target_reached(row, "proxy", &job["payload"]) {
                    job["status"] = "completed".into();
                    job["reason"] = "".into();
                    job["result"] = json!({"verified":true,"unchanged":true,"proxy_id":job["payload"]["proxy_id"]});
                } else if !proxy_available {
                    change = Some(("needs_confirmation", "所选代理已不可用，请重新选择"));
                } else if self.fingerprint(row, job)? != string(&job["expected_version"]) {
                    change = Some(("needs_confirmation", "代理或继承关系已变化，请重新预览"));
                    job["current"] = json!({"proxy_id":row["proxy_id"]});
                }
            }
        } else if action == "recover" {
            if row.is_null() || truthy(&row["deleted_at"]) {
                change = Some(("failed", "账号已删除或不存在"));
            } else if self.fingerprint(row, job)? != string(&job["expected_version"]) {
                change = Some(("needs_confirmation", "账号恢复状态已变化，请刷新后重新选择"));
            } else if !recoverable(row, self.backend.now()) {
                job["status"] = "completed".into();
                job["reason"] = "无需恢复".into();
                job["result"] =
                    json!({"verified":true,"account_id":job["account_id"],"unchanged":true});
            }
        } else if native_reached((!row.is_null()).then_some(row), job) {
            job["status"] = "completed".into();
            job["reason"] = "".into();
            job["result"] = native_confirmed((!row.is_null()).then_some(row), job, true);
        } else if row.is_null() || self.fingerprint(row, job)? != string(&job["expected_version"]) {
            change = Some(("needs_confirmation", "相关字段或账号资格已变化，请重新预览"));
        }
        if let Some((status, reason)) = change {
            job["status"] = status.into();
            job["reason"] = reason.into();
        }
        Ok(())
    }

    pub async fn cancel_batch(&self, bid: &str) -> Result<Value> {
        if validation::hex(&json!(bid), 32).is_err() {
            return Err(Error::new(404, "批量测试不存在"));
        }
        let _submit = self.submit_lock.lock().await;
        edit_operation_store(&self.store, true, |data, touched| {
            if data["batches"][bid]["action"] != "test" {
                return Err(Error::new(404, "批量测试不存在"));
            }
            let ids = data["batches"][bid]["job_ids"]
                .as_array()
                .ok_or_else(|| Error::new(503, "操作状态无法读取"))?
                .clone();
            let at = crate::compat::datetime(self.backend.now());
            for jid in ids {
                let id_str = string(&jid).to_owned();
                let job = &mut data["jobs"][&id_str];
                if matches!(string(&job["status"]), "queued" | "needs_confirmation")
                    && !truthy(&job["started_at"])
                {
                    job["status"] = "cancelled".into();
                    job["reason"] = "已停止，未派发测试".into();
                    job["updated_at"] = at.clone().into();
                    touched.jobs.insert(id_str);
                }
            }
            Ok(())
        })?;
        self.wake.notify_one();
        self.listing(Some(bid))
    }
    pub async fn cancel(&self, jid: &str) -> Result<Value> {
        let data = self.store.read_shared()?;
        let Some(job) = data["jobs"].get(jid) else {
            return Ok(Self::model_view(&self.backend.model_cancel(jid).await?));
        };
        if job["repeat"] == "quota_cycle" {
            return self.stop_repeat(jid, "已停止连续预约；已派发的测试保留结果", true);
        }
        if connection_test(job) && truthy(&job["started_at"]) && job["status"] != "queued" {
            return self.get(jid, 0);
        }
        if matches!(string(&job["status"]), "queued" | "needs_confirmation") {
            self.update(jid, json!({"status":"cancelled","reason":"已取消"}))?;
            self.wake.notify_one();
        } else if job["status"] == "running" && job["action"] == "test" {
            if let Some(task) = self
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(jid)
            {
                task.abort();
            }
            self.update(
                jid,
                json!({"status":"cancelled","reason":"请求已停止；已派发写入仍需核对"}),
            )?;
            self.wake.notify_one();
        } else if matches!(string(&job["status"]), "running" | "checking") {
            self.update(jid, json!({"reason":"请求已派发，等待核对结果"}))?;
        }
        self.get(jid, 0)
    }
    fn scan_active_summary(&self, ops_rev: u64, data: &Value) -> ActiveScanSummary {
        {
            let cache = self
                .active_scan_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if cache.rev == ops_rev {
                return *cache;
            }
        }
        let mut summary = ActiveScanSummary {
            rev: ops_rev,
            ..Default::default()
        };
        if let Some(jobs) = data["jobs"].as_object() {
            for job in jobs.values() {
                let status = string(&job["status"]);
                let active_cycle = job["repeat_state"] == "active";
                if active_cycle {
                    summary.has_active_cycle = true;
                    if status == "queued" {
                        summary.has_waiting_cycle = true;
                    } else if status == "completed" {
                        summary.has_immediate = true;
                    }
                }
                if status == "checking" {
                    summary.has_active_queued_or_checking = true;
                    summary.has_immediate = true;
                } else if status == "queued" {
                    summary.has_active_queued_or_checking = true;
                    let due = crate::compat::parse_datetime(&job["next_retry_at"])
                        .or_else(|| crate::compat::parse_datetime(&job["scheduled_at"]));
                    match due {
                        Some(at) => {
                            summary.earliest_due =
                                Some(summary.earliest_due.map_or(at, |prev| prev.min(at)));
                        }
                        None => {
                            summary.has_immediate = true;
                        }
                    }
                }
            }
        }
        *self
            .active_scan_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = summary;
        summary
    }
    pub(crate) fn idle_schedule_delay(
        &self,
        default_interval: Duration,
        real_wall_clock: bool,
    ) -> Option<Duration> {
        if !self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
        {
            return Some(default_interval);
        }
        let Ok((ops_rev, data)) = self.store.read_shared_versioned() else {
            return Some(default_interval);
        };
        let Ok(oauth_rev) = self.actions.queries.oauth.0.cache_revision() else {
            return Some(default_interval);
        };
        if *self
            .scheduled_results_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            != (ops_rev, oauth_rev)
        {
            return Some(default_interval);
        }
        let summary = self.scan_active_summary(ops_rev, &data);
        if summary.has_immediate {
            return Some(default_interval);
        }
        let now = self.backend.now();
        let mut next_wake: Option<chrono::DateTime<chrono::Utc>> = None;
        if let Some(due) = summary.earliest_due {
            if due <= now {
                return Some(default_interval);
            }
            next_wake = Some(due);
        }
        if summary.has_waiting_cycle {
            let poll_due = self
                .cycle_poll_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .and_then(|(prev_ops, prev_oauth, prev_at)| {
                    (prev_ops == ops_rev && prev_oauth == oauth_rev && now >= prev_at)
                        .then_some(prev_at + chrono::Duration::seconds(2))
                });
            match poll_due {
                Some(at) if at > now => {
                    next_wake = Some(next_wake.map_or(at, |prev| prev.min(at)));
                }
                _ => return Some(default_interval),
            }
        }
        let event_expiry = {
            let events = self.events.lock().unwrap_or_else(|e| e.into_inner());
            let mut earliest: Option<chrono::DateTime<chrono::Utc>> = None;
            for buf in events.values() {
                let Some(done_at) = buf.terminal_at else {
                    return Some(default_interval);
                };
                let expires_at = done_at + chrono::Duration::seconds(60);
                earliest = Some(earliest.map_or(expires_at, |prev| prev.min(expires_at)));
            }
            earliest
        };
        if let Some(expiry) = event_expiry {
            next_wake = Some(next_wake.map_or(expiry, |prev| prev.min(expiry)));
        }
        let wake_at = next_wake?;
        if !real_wall_clock {
            return Some(Duration::from_secs(2));
        }
        Some(
            (wake_at - now)
                .to_std()
                .unwrap_or(Duration::from_millis(50))
                .clamp(Duration::from_millis(50), Duration::from_secs(60)),
        )
    }
    pub async fn tick(self: &Arc<Self>) -> Result<()> {
        if self.closing.load(Ordering::Acquire) || self.actions.supervisor.is_stopping() {
            return Ok(());
        }
        let (mut ops_rev, mut data) = self.store.read_shared_versioned()?;
        if self.prepare_cycles(ops_rev, &data).await? || self.store.0.cache_revision()? != ops_rev {
            (ops_rev, data) = self.store.read_shared_versioned()?;
        }
        let jobs = data["jobs"].as_object().unwrap();
        {
            let mut keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
            if !keys.is_empty() {
                keys.retain(|id, _| jobs.get(id).is_none_or(Self::needs_key));
            }
            let mut verified = self
                .verified_auths
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !verified.is_empty() {
                verified.retain(|id, _| jobs.get(id).is_none_or(Self::needs_key));
            }
        }
        self.evict_events(Some(jobs));
        self.record_scheduled_results(ops_rev, jobs.values())?;
        let summary = self.scan_active_summary(ops_rev, &data);
        if !summary.has_active_queued_or_checking {
            return Ok(());
        }
        let mut running: BTreeSet<_> = self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        for bid in jobs
            .values()
            .filter(|j| native(j))
            .map(|j| string(&j["batch_id"]))
            .collect::<BTreeSet<_>>()
        {
            if running.contains(bid) {
                continue;
            }
            if running.len() >= 8 {
                break;
            }
            let Ok(permit) = self.budget.clone().try_acquire_owned() else {
                break;
            };
            self.launch_native(bid.to_owned(), permit);
            running.insert(bid.to_owned());
        }
        let mut occupied: BTreeSet<_> = running
            .iter()
            .filter_map(|jid| jobs.get(jid))
            .filter(|j| !short(j))
            .flat_map(|j| {
                [
                    integer(&j["account_id"]).unwrap_or(0),
                    integer(&j["parent_account_id"]).unwrap_or(0),
                ]
            })
            .filter(|id| *id > 0)
            .collect();
        let mut active_tests = running
            .iter()
            .filter_map(|jid| jobs.get(jid))
            .filter(|j| connection_test(j))
            .count();
        let mut test_limit = None;
        let mut waiting = BTreeMap::new();
        for job in jobs.values() {
            let jid = string(&job["id"]);
            let aid = integer(&job["account_id"]).unwrap();
            if !matches!(string(&job["status"]), "queued" | "checking") || running.contains(jid) {
                continue;
            }
            if native(job) {
                if !running.contains(string(&job["batch_id"])) {
                    waiting.insert(jid, "等待操作执行容量");
                }
                continue;
            }
            if job["status"] == "queued"
                && crate::compat::parse_datetime(&job["next_retry_at"])
                    .is_some_and(|at| at > self.backend.now())
            {
                waiting.insert(jid, "等待连接测试重试");
                continue;
            }
            if job["status"] == "queued"
                && crate::compat::parse_datetime(&job["scheduled_at"])
                    .is_some_and(|at| at > self.backend.now())
            {
                waiting.insert(jid, "等待预约时间");
                continue;
            }
            if connection_test(job) && job["status"] == "queued" {
                let limit = match test_limit {
                    Some(limit) => limit,
                    None => {
                        let limit = self.backend.test_config()?.1.clamp(1, 8);
                        test_limit = Some(limit);
                        limit
                    }
                };
                if active_tests >= limit {
                    waiting.insert(jid, "等待测试执行容量");
                    continue;
                }
            }
            if !short(job) && running.len() >= 8 {
                waiting.insert(jid, "等待操作执行容量");
                continue;
            }
            let account_ids = [aid, integer(&job["parent_account_id"]).unwrap_or(0)];
            if !short(job) && account_ids.iter().any(|id| occupied.contains(id)) {
                waiting.insert(jid, "等待账号空闲");
                continue;
            }
            if !short(job)
                && job["status"] == "queued"
                && self.actions.locks.try_ids(account_ids).is_err()
            {
                waiting.insert(jid, "等待账号空闲");
                continue;
            }
            let permit = if short(job) {
                None
            } else {
                match self.budget.clone().try_acquire_owned() {
                    Ok(p) => Some(p),
                    Err(_) => {
                        waiting.insert(jid, "等待操作执行容量");
                        continue;
                    }
                }
            };
            let test_permit = if job["action"] == "test" && job["status"] == "queued" {
                match self.backend.test_slots() {
                    Some(slots) => match slots.acquire()? {
                        Some(permit) => Some(permit),
                        None => {
                            waiting.insert(jid, "等待测试执行容量");
                            continue;
                        }
                    },
                    None => None,
                }
            } else {
                None
            };
            self.launch(job.clone(), permit, test_permit);
            running.insert(jid.into());
            if !short(job) {
                occupied.extend(account_ids.into_iter().filter(|id| *id > 0));
            }
            if connection_test(job) {
                active_tests += 1;
            }
        }
        waiting.retain(|id, reason| jobs[*id]["reason"] != *reason);
        if !waiting.is_empty() {
            edit_operation_store(&self.store, false, |data, touched| {
                for (id, reason) in &waiting {
                    if data["jobs"][*id]["status"] == "queued"
                        && data["jobs"][*id]["reason"] != *reason
                    {
                        data["jobs"][*id]["reason"] = (*reason).into();
                        touched.jobs.insert((*id).to_owned());
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }
    fn record_scheduled_results<'a>(
        &self,
        ops_rev: u64,
        jobs: impl Iterator<Item = &'a Value>,
    ) -> Result<()> {
        // Connection-test receipts need no legacy recovery normalization.
        let (oauth_rev, state) = self.actions.queries.oauth.0.read_shared_versioned()?;
        if *self
            .scheduled_results_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            == (ops_rev, oauth_rev)
        {
            return Ok(());
        }
        let mut jobs = jobs
            .filter(|job| {
                (job["scheduled_at"].is_string() || job["repeat"] == "quota_cycle")
                    && !matches!(string(&job["status"]), "queued" | "running" | "checking")
            })
            .peekable();
        if jobs.peek().is_none() {
            *self
                .scheduled_results_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = (ops_rev, oauth_rev);
            return Ok(());
        }
        let mut history = BTreeMap::new();
        let mut pending = BTreeMap::new();
        for job in jobs {
            let key = format!("connection-test:{}", string(&job["id"]));
            if state["recovery_history"]
                .get(&key)
                .is_some_and(Value::is_object)
            {
                continue;
            }
            let result = &job["result"];
            let status = if job["status"] == "completed" && result["success"] != true {
                "failed"
            } else {
                string(&job["status"])
            };
            let entry = json!({
                "account_id": job["account_id"],
                "account_name": job["account_name"],
                "model_id": result["actual_model"].as_str().unwrap_or(string(&job["payload"]["model_id"])),
                "test_completed_at": result["completed_at"].as_str().unwrap_or(string(&job["updated_at"])),
                "recovered_at": null,
                "legacy": false,
                "kind": "connection_test",
                "result_status": status,
                "attempt_count": job.get("attempt_count").cloned().unwrap_or_else(|| if status == "cancelled" && !truthy(&job["started_at"]) { json!(0) } else { Value::Null })
            });
            if matches!(status, "completed" | "failed" | "needs_confirmation")
                && job["notification_suppressed"] != true
            {
                let mut event = entry.clone();
                event["dedupe_key"] = key.clone().into();
                event["duration_ms"] = result["duration_ms"].clone();
                event["error"] = crate::security::safe_error(
                    if truthy(&result["error"]) {
                        &result["error"]
                    } else {
                        &job["reason"]
                    },
                    400,
                )
                .into();
                pending.insert(key.clone(), event);
            }
            history.insert(key, entry);
        }
        let next_oauth_rev = if !history.is_empty() {
            self.actions
                .queries
                .oauth
                .commit(crate::oauth_state::Update {
                    history,
                    pending,
                    ..Default::default()
                })?;
            self.backend.invalidate_snapshot();
            self.actions.queries.oauth.0.cache_revision()?
        } else {
            oauth_rev
        };
        *self
            .scheduled_results_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = (ops_rev, next_oauth_rev);
        Ok(())
    }
    fn launch(
        self: &Arc<Self>,
        job: Value,
        permit: Option<tokio::sync::OwnedSemaphorePermit>,
        test_permit: Option<crate::operations::TestPermit>,
    ) {
        let jid = string(&job["id"]).to_owned();
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if self.closing.load(Ordering::Acquire)
            || self.actions.supervisor.is_stopping()
            || tasks.contains_key(&jid)
        {
            return;
        }
        let queue = self.clone();
        let task_id = jid.clone();
        let (send, ready) = tokio::sync::oneshot::channel();
        let cleanup = self.clone();
        let cleanup_id = jid.clone();
        let registration = crate::supervision::on_drop(move || {
            cleanup
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&cleanup_id);
            let progressed = cleanup
                .store
                .read_shared()
                .ok()
                .is_some_and(|data| job_should_wake_next(&data["jobs"][&cleanup_id]));
            if progressed {
                cleanup.wake.notify_one();
            }
        });
        let task = self.actions.supervisor.spawn("operation", async move {
            let _registration = registration;
            let _ = ready.await;
            let _permit = permit;
            let _test_permit = test_permit;
            let result = queue
                .actions
                .supervisor
                .guard("operation", queue.run(&task_id))
                .await;
            if let Some(Err(error)) = result {
                if let Err(write_error) = queue.run_error(&task_id, error) {
                    tracing::warn!(
                        category = "operations",
                        job_id = %task_id,
                        status = write_error.status.as_u16(),
                        reason = %crate::security::safe_error(&write_error.detail, 200),
                        "operation_error_persist_failed"
                    );
                }
            }
        });
        tasks.insert(jid, task);
        drop(tasks);
        let _ = send.send(());
    }
    fn launch_native(self: &Arc<Self>, bid: String, permit: tokio::sync::OwnedSemaphorePermit) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        if self.closing.load(Ordering::Acquire)
            || self.actions.supervisor.is_stopping()
            || tasks.contains_key(&bid)
        {
            return;
        }
        let queue = self.clone();
        let task_id = bid.clone();
        let (send, ready) = tokio::sync::oneshot::channel();
        let cleanup = self.clone();
        let cleanup_id = bid.clone();
        let registration = crate::supervision::on_drop(move || {
            cleanup
                .tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&cleanup_id);
            let progressed = cleanup.store.read_shared().ok().is_some_and(|data| {
                data["batches"][&cleanup_id]["job_ids"]
                    .as_array()
                    .is_some_and(|ids| {
                        ids.iter()
                            .all(|jid| data["jobs"][string(jid)]["status"] != "queued")
                    })
            });
            if progressed {
                cleanup.wake.notify_one();
            }
        });
        let task = self.actions.supervisor.spawn("native_batch", async move {
            let _registration = registration;
            let _ = ready.await;
            let _permit = permit;
            let result = queue.actions.supervisor.guard("native_batch", queue.run_native(&task_id)).await;
            if let Some(Err(error)) = result {
                match queue.store.read_shared() {
                    Ok(data) => {
                        let reason = crate::security::safe_error(&error.detail, 600);
                        let updates: Vec<(&str, Value)> = data["batches"][&task_id]["job_ids"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|jid| {
                                let jid = string(jid);
                                let status = string(&data["jobs"][jid]["status"]);
                                matches!(status, "queued" | "running").then(|| {
                                    (
                                        jid,
                                        json!({
                                            "status": if status == "running" { "checking" } else { "needs_confirmation" },
                                            "reason": reason,
                                        }),
                                    )
                                })
                            })
                            .collect();
                        if !updates.is_empty() {
                            if let Err(write_error) = queue.update_many(&updates) {
                                tracing::warn!(
                                    category = "operations",
                                    batch_id = %task_id,
                                    status = write_error.status.as_u16(),
                                    reason = %crate::security::safe_error(&write_error.detail, 200),
                                    "native_batch_error_persist_failed"
                                );
                            }
                        }
                    }
                    Err(read_error) => {
                        tracing::warn!(
                            category = "operations",
                            batch_id = %task_id,
                            status = read_error.status.as_u16(),
                            reason = %crate::security::safe_error(&read_error.detail, 200),
                            "native_batch_error_read_failed"
                        );
                    }
                }
            }
            if let Err(refresh_error) = queue.refresh_chunks(&task_id) {
                tracing::warn!(
                    category = "operations",
                    batch_id = %task_id,
                    status = refresh_error.status.as_u16(),
                    reason = %crate::security::safe_error(&refresh_error.detail, 200),
                    "native_batch_chunk_refresh_failed"
                );
            }
            queue.backend.invalidate_snapshot();
        });
        tasks.insert(bid, task);
        drop(tasks);
        let _ = send.send(());
    }
    async fn run(&self, jid: &str) -> Result<()> {
        if self.actions.supervisor.is_stopping() {
            return Ok(());
        }
        let job = self.store.read_shared()?["jobs"][jid].clone();
        if !matches!(string(&job["status"]), "queued" | "checking") {
            return Ok(());
        }
        let aid = integer(&job["account_id"]).unwrap();
        let mut row = self.read_account(aid).await?;
        if self.achieved(row.as_ref(), &job)? {
            let mut result = if let Some(row) = &row {
                self.current(row, &job)?
            } else {
                json!({"deleted":true})
            };
            result["verified"] = true.into();
            if job["action"] == "recover" && job["status"] == "queued" {
                result["unchanged"] = true.into();
            }
            if let Some(row) = &row {
                result["version"] = account_version(row).into();
                if job["action"] == "degradation_mark" {
                    result["degradation_mark"] = self.backend.mark(aid)?;
                }
                if EDIT_ACTIONS.contains(&string(&job["action"])) {
                    let versions = operation_versions(row);
                    result["field_version"] = versions[string(&job["action"])].clone();
                    result["settings_versions"] = pick(&versions, EDIT_ACTIONS);
                }
            }
            self.update(
                jid,
                json!({"status":"completed","reason":"","result":result}),
            )?;
            if job["action"] != "test" {
                self.backend.invalidate_snapshot();
            }
            return Ok(());
        }
        if job["status"] == "checking" {
            self.update(jid,json!({"status":"needs_confirmation","reason":"已派发请求的结果未确认，未重复执行","current":self.current(row.as_ref().unwrap_or(&json!({})),&job)?}))?;
            return Ok(());
        }
        let scheduled = job["scheduled_at"].is_string();
        if row.is_none()
            || !scheduled
                && self.fingerprint(row.as_ref().unwrap(), &job)?
                    != string(&job["expected_version"])
        {
            self.update(jid,json!({"status":"needs_confirmation","reason":"相关字段、凭据或资格已变化","current":self.current(row.as_ref().unwrap_or(&json!({})),&job)?}))?;
            return Ok(());
        }
        let key = self.key(jid)?;
        if key.is_empty() {
            self.update(jid,json!({"status":"needs_confirmation","reason":"管理员授权不可用，请重新连接后提交"}))?;
            return Ok(());
        }
        let verified = self
            .verified_auths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(jid)
            .cloned();
        self.actions
            .upstream
            .authenticate_verified(&key, verified.as_ref())
            .await?;
        if job["repeat"] == "quota_cycle" {
            let Some(observation) = self.cycle_allowed(&job).await? else {
                return Ok(());
            };
            row = Some(observation.row);
        }
        if self.actions.supervisor.is_stopping() {
            return Ok(());
        }
        if self.store.read_shared()?["jobs"][jid]["status"] != "queued" {
            return Ok(());
        }
        let mut started = json!({"status":"running","reason":"","started_at":crate::compat::datetime(self.backend.now())});
        if job["action"] == "test" {
            let mut payload = job["payload"].clone();
            self.resolve_test_model(row.as_ref().unwrap(), &mut payload)?;
            started["payload"] = payload;
        }
        if scheduled {
            // A future connection test follows this account's current credentials,
            // including routine OAuth refreshes since the appointment was created.
            started["expected_version"] = self.fingerprint(row.as_ref().unwrap(), &job)?.into();
            let policy = if integer(&job["attempt_count"]).unwrap_or(0) == 0 {
                self.backend.retry_config()?
            } else {
                match crate::recovery_rules::Policy::saved(&job)? {
                    Some(policy) => policy,
                    None => self.backend.retry_config()?,
                }
            };
            started["retry_policy"] = serde_json::to_value(policy)?;
            started["attempt_count"] = (integer(&job["attempt_count"]).unwrap_or(0) + 1).into();
            started["next_retry_at"] = Value::Null;
        }
        let job = self.update(jid, started)?;
        if job["status"] != "running" {
            return Ok(());
        }
        let row = row.unwrap();
        let context = OperationContext {
            action: string(&job["action"]).into(),
            expected: string(&job["expected_version"]).into(),
        };
        let result = OPERATION
            .scope(context, self.dispatch(&row, &job, &key))
            .await?;
        let uncertain = connection_test(&job) && truthy(&result["uncertain"]);
        if scheduled && self.retry_scheduled(&job, &result).await? {
            return Ok(());
        }
        self.persist_receipt(
            jid,
            json!({
                "status": if uncertain { "needs_confirmation" } else { "completed" },
                "reason": if uncertain {
                    result.get("error").cloned().unwrap_or(json!(""))
                } else {
                    json!("")
                },
                "result": result,
            }),
        )
        .await?;
        self.audit(&job, "completed");
        Ok(())
    }
    async fn persist_receipt(&self, jid: &str, changes: Value) -> Result<Value> {
        let mut retries = 0usize;
        loop {
            match self.update(jid, changes.clone()) {
                Ok(updated) => return Ok(updated),
                Err(error) if retries < 3 && error.status.is_server_error() => {
                    retries += 1;
                    tracing::warn!(
                        category = "operations",
                        job_id = %jid,
                        retry = retries,
                        status = error.status.as_u16(),
                        reason = %crate::security::safe_error(&error.detail, 200),
                        "operation_receipt_persist_retry"
                    );
                    tokio::time::sleep(Duration::from_millis(50 * retries as u64)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
    pub fn key(&self, jid: &str) -> Result<String> {
        if let Some(key) = self.keys.lock().unwrap_or_else(|e| e.into_inner()).get(jid) {
            return Ok(key.clone());
        }
        self.actions.queries.oauth.admin_token()
    }
    fn run_error(&self, jid: &str, error: Error) -> Result<()> {
        let job = self.store.read_shared()?["jobs"][jid].clone();
        let message = if error.detail.is_object() {
            error
                .detail
                .get("message")
                .cloned()
                .unwrap_or(json!("操作失败"))
        } else {
            error.detail.clone()
        };
        // Usage jobs only query, count or probe (consuming a card is the separate
        // reset_quota action), so a failed one leaves no write to confirm.
        let read_only = job["action"] == "usage";
        let mut changes = if error.detail["code"] == "account_busy" {
            json!({"status":"queued","reason":"等待账号空闲"})
        } else if error.status.as_u16() == 409 {
            json!({"status":"needs_confirmation","reason":message})
        } else if read_only {
            json!({"status":"failed","reason":message})
        } else if matches!(error.status.as_u16(), 502 | 504) {
            json!({"status":"checking","reason":message})
        } else if error.status.is_server_error() {
            json!({"status":"needs_confirmation","reason":"操作状态无法确认，未重复执行"})
        } else {
            json!({"status":"failed","reason":message})
        };
        if connection_test(&job)
            && (error.detail["code"] == "account_busy" || error.status.as_u16() == 409)
        {
            changes["started_at"] = Value::Null;
            if job["status"] == "running" && job["retry_policy"].is_object() {
                let attempts = integer(&job["attempt_count"])
                    .unwrap_or(1)
                    .saturating_sub(1);
                changes["attempt_count"] = attempts.into();
            }
        }
        self.update(jid, changes)?;
        Ok(())
    }
    async fn dispatch(&self, row: &Value, job: &Value, key: &str) -> Result<Value> {
        let aid = integer(&row["id"]).unwrap();
        let action = string(&job["action"]);
        let mut payload = job["payload"].clone();
        payload["expected_version"] = account_version(row).into();
        if action == "account_template" {
            payload["expected_version"] = job["expected_version"].clone();
            let result = self.actions.apply_template(aid, &payload, key).await;
            self.backend.invalidate_snapshot();
            return result;
        }
        if EDIT_ACTIONS.contains(&action) {
            let result = self
                .actions
                .apply_setting(
                    aid,
                    action,
                    &job["payload"],
                    string(&job["expected_version"]),
                    key,
                )
                .await;
            self.backend.invalidate_snapshot();
            return result;
        }
        if action == "groups" {
            let result = self.actions.set_groups(aid, &payload, key).await;
            self.backend.invalidate_snapshot();
            return result;
        }
        if action != "test" {
            return self.backend.dispatch(row, job, key).await;
        }
        let summary = connection_test(job);
        let lease = self.actions.prepare_test(aid, &payload).await?;
        let start = Instant::now();
        let mut stream = self
            .actions
            .test_stream(aid, payload.clone(), key.into(), lease, summary);
        let mut result = if summary {
            json!({"requested_model":payload["model_id"],"actual_model":null,"success":false})
        } else {
            json!({"success":false})
        };
        let mut terminal = false;
        let mut truncated_media = false;
        let event_id = string(&job["id"]).to_owned();
        if !summary {
            let at = self.backend.now();
            self.evict_events(None);
            self.events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    event_id.clone(),
                    EventBuffer {
                        items: vec![],
                        bytes: 0,
                        media_items: 0,
                        media_bytes: 0,
                        truncated_text: false,
                        truncated_media: false,
                        terminal_at: None,
                        last_push_at: at,
                    },
                );
        }
        while let Some(event) = stream.recv().await {
            if !summary && self.push_event(&event_id, &event) {
                truncated_media = true;
            }
            match string(&event["type"]) {
                "test_start" if summary && event["model"].is_string() => {
                    result["actual_model"] = clean(&event["model"], 200).into()
                }
                "test_complete" => {
                    terminal = true;
                    if !summary && truncated_media {
                        result["success"] = false.into();
                        result["error"] = "测试返回的媒体输出超过缓冲上限，结果已截断".into();
                        result["truncated"] = true.into();
                    } else {
                        result["success"] = (event["success"] == true).into();
                    }
                    if summary {
                        if result["success"] != true {
                            result["error"] = "上游未确认测试通过".into();
                        }
                        break;
                    }
                    result["duration_ms"] = event["duration_ms"].clone();
                }
                "error" => {
                    terminal = true;
                    result["success"] = false.into();
                    result["error"] =
                        clean(&event["error"], if summary { 240 } else { 16000 }).into();
                    if summary && event["error_code"].is_string() {
                        result["error_code"] = event["error_code"].clone();
                    }
                    if event["uncertain"] == true {
                        result["uncertain"] = true.into();
                    }
                    if summary {
                        break;
                    }
                }
                _ => {}
            }
        }
        if !summary {
            let at = self.backend.now();
            if let Some(buf) = self
                .events
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&event_id)
            {
                buf.terminal_at = Some(at);
            }
            self.evict_events(None);
            self.progress_wake.notify_waiters();
        }
        if summary {
            if !terminal {
                result["uncertain"] = true.into();
                result["error"] = "连接结束，未收到测试完成结果；未重放请求".into();
            }
            result["duration_ms"] =
                json!((start.elapsed().as_secs_f64() * 1000.0).round_ties_even() as u64);
            result["completed_at"] = crate::compat::datetime(self.backend.now()).into();
        }
        Ok(result)
    }
    fn push_event(&self, event_id: &str, event: &Value) -> bool {
        let at = self.backend.now();
        let kind = string(&event["type"]);
        let is_terminal = matches!(kind, "test_complete" | "error");
        let is_media = matches!(kind, "image" | "audio" | "video");
        let approx_bytes = estimate_value_bytes(event);
        let mut truncated_media = false;
        {
            let mut events = self.events.lock().unwrap_or_else(|e| e.into_inner());
            let mut total_bytes: usize = events.values().map(EventBuffer::total_bytes).sum();
            if !is_terminal
                && total_bytes.saturating_add(approx_bytes) > MAX_TOTAL_EVENT_BUFFER_BYTES
            {
                let mut lru_terminals: Vec<_> = events
                    .iter()
                    .filter(|(jid, buf)| jid.as_str() != event_id && buf.terminal_at.is_some())
                    .map(|(jid, buf)| {
                        (
                            buf.last_push_at,
                            buf.terminal_at.unwrap(),
                            jid.clone(),
                            buf.total_bytes(),
                        )
                    })
                    .collect();
                lru_terminals.sort();
                for (_, _, jid, buf_bytes) in lru_terminals {
                    if total_bytes.saturating_add(approx_bytes) <= MAX_TOTAL_EVENT_BUFFER_BYTES {
                        break;
                    }
                    if events.remove(&jid).is_some() {
                        total_bytes = total_bytes.saturating_sub(buf_bytes);
                    }
                }
            }
            let global_fits =
                total_bytes.saturating_add(approx_bytes) <= MAX_TOTAL_EVENT_BUFFER_BYTES;
            let entry = events
                .entry(event_id.to_owned())
                .or_insert_with(|| EventBuffer {
                    items: vec![],
                    bytes: 0,
                    media_items: 0,
                    media_bytes: 0,
                    truncated_text: false,
                    truncated_media: false,
                    terminal_at: None,
                    last_push_at: at,
                });
            if is_terminal {
                let pushed = if kind == "test_complete" && entry.truncated_media {
                    json!({
                        "type": "error",
                        "error": "测试返回的媒体输出超过缓冲上限，结果已截断",
                        "duration_ms": event["duration_ms"].clone(),
                        "completed_at": event["completed_at"].clone(),
                    })
                } else {
                    event.clone()
                };
                entry.bytes = entry.bytes.saturating_add(estimate_value_bytes(&pushed));
                entry.items.push(pushed);
            } else if is_media {
                if global_fits
                    && entry.media_items < MAX_MEDIA_EVENT_ITEMS
                    && entry.media_bytes.saturating_add(approx_bytes) <= MAX_MEDIA_EVENT_BYTES
                {
                    entry.media_items += 1;
                    entry.media_bytes = entry.media_bytes.saturating_add(approx_bytes);
                    entry.items.push(event.clone());
                } else {
                    entry.truncated_media = true;
                    truncated_media = true;
                }
            } else if global_fits
                && entry.items.len() < MAX_EVENT_BUFFER_ITEMS
                && entry.bytes.saturating_add(approx_bytes) <= MAX_EVENT_BUFFER_BYTES
            {
                entry.bytes = entry.bytes.saturating_add(approx_bytes);
                entry.items.push(event.clone());
            } else if !entry.truncated_text {
                entry.truncated_text = true;
                let marker1 = json!({
                    "type": "content",
                    "text": "\n\n[输出超过缓冲上限，后续文本已截断]"
                });
                let marker2 = json!({
                    "type": "status",
                    "text": "输出超过缓冲上限，部分文本已截断"
                });
                entry.bytes = entry
                    .bytes
                    .saturating_add(estimate_value_bytes(&marker1))
                    .saturating_add(estimate_value_bytes(&marker2));
                entry.items.push(marker1);
                entry.items.push(marker2);
            }
            entry.last_push_at = at;
        }
        self.progress_wake.notify_waiters();
        truncated_media
    }
    fn evict_events(&self, jobs: Option<&serde_json::Map<String, Value>>) {
        const MAX_TERMINAL_EVENT_BUFFERS: usize = 64;
        let mut events = self.events.lock().unwrap_or_else(|e| e.into_inner());
        if events.is_empty() {
            return;
        }
        let now = self.backend.now();
        if let Some(jobs) = jobs {
            for (jid, buf) in events.iter_mut() {
                if buf.terminal_at.is_none()
                    && jobs
                        .get(jid)
                        .is_none_or(|job| !PENDING.contains(&string(&job["status"])))
                {
                    buf.terminal_at = Some(now);
                }
            }
        }
        events.retain(|_, buf| {
            buf.terminal_at
                .is_none_or(|done_at| now < done_at + chrono::Duration::seconds(60))
        });
        let terminal_count = events
            .values()
            .filter(|buf| buf.terminal_at.is_some())
            .count();
        if terminal_count > MAX_TERMINAL_EVENT_BUFFERS {
            let mut ranked: Vec<_> = events
                .iter()
                .filter_map(|(jid, buf)| {
                    buf.terminal_at
                        .map(|done_at| (done_at, buf.last_push_at, jid.clone()))
                })
                .collect();
            ranked.sort();
            for (_, _, jid) in ranked
                .into_iter()
                .take(terminal_count - MAX_TERMINAL_EVENT_BUFFERS)
            {
                events.remove(&jid);
            }
        }
    }
    pub async fn close(&self) {
        self.closing.store(true, Ordering::Release);
        self.progress_wake.notify_waiters();
        let deadline = Instant::now() + Duration::from_secs(55);
        while !self
            .tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
            && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
        for task in tasks.values() {
            task.abort();
        }
        for (_, task) in tasks {
            let _ = task.await;
        }
        // A forced shutdown leaves running records intact for startup readback.
        self.keys.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.verified_auths
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.progress_wake.notify_waiters();
    }

    fn needs_key(job: &Value) -> bool {
        matches!(string(&job["status"]), "queued" | "running" | "checking")
            || job["status"] == "completed" && job["repeat_state"] == "active"
    }

    async fn retry_scheduled(&self, job: &Value, result: &Value) -> Result<bool> {
        if !crate::recovery_rules::retryable(result) {
            return Ok(false);
        }
        let policy = crate::recovery_rules::Policy::saved(job)?.ok_or_else(Error::internal)?;
        let attempts = integer(&job["attempt_count"]).unwrap_or(1);
        let Some(next) = policy.next(attempts, self.backend.now()) else {
            return Ok(false);
        };
        self.persist_receipt(
            string(&job["id"]),
            json!({"status":"queued","result":result,
            "next_retry_at":next,"reason":"等待连接测试重试"}),
        )
        .await?;
        Ok(true)
    }
}
fn idempotency(message: &str) -> Error {
    Error::new(
        409,
        json!({"code":"idempotency_conflict","message":message}),
    )
}
pub fn ids(value: &Value) -> BTreeSet<i64> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(integer)
        .collect()
}
pub fn native_reached(row: Option<&Value>, job: &Value) -> bool {
    if job["action"] == "delete" {
        return row.is_none();
    }
    let Some(row) = row else {
        return false;
    };
    match string(&job["action"]) {
        "account_template" => {
            account_templates::eligible(row)
                && !account_templates::passthrough(row)
                && row["model_mapping"]
                    .as_object()
                    .cloned()
                    .unwrap_or_default()
                    == job["template_target"]
                        .as_object()
                        .cloned()
                        .unwrap_or_default()
        }
        "proxy" => {
            (if truthy(&row["proxy_id"]) {
                &row["proxy_id"]
            } else {
                &Value::Null
            }) == &job["payload"]["proxy_id"]
        }
        _ => {
            if job.get("native_target").is_some() {
                ids(&row["group_ids"]) == ids(&job["native_target"]["group_ids"])
            } else {
                ids(&row["group_ids"])
                    .intersection(&ids(&job["payload"]["scope_group_ids"]))
                    .copied()
                    .collect::<BTreeSet<_>>()
                    == ids(&job["payload"]["group_ids"])
            }
        }
    }
}
pub fn native_confirmed(row: Option<&Value>, job: &Value, unchanged: bool) -> Value {
    let mut result = json!({"verified":true,"account_id":job["account_id"]});
    if unchanged {
        result["unchanged"] = true.into();
    }
    let row = row.unwrap_or(&Value::Null);
    match string(&job["action"]) {
        "delete" => {
            result["deleted"] = true.into();
        }
        "groups" => {
            result["group_ids"] = json!(row["group_ids"].as_array().cloned().unwrap_or_default())
        }
        "proxy" => {
            result["proxy_id"] = if truthy(&row["proxy_id"]) {
                row["proxy_id"].clone()
            } else {
                Value::Null
            }
        }
        _ => result["applied"] = true.into(),
    }
    result
}

fn job_should_wake_next(job: &Value) -> bool {
    !job.is_null() && (job["status"] != "queued" || job["next_retry_at"].is_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_predicate_suppresses_spin_for_requeued_busy_or_cycle_jobs() {
        assert!(!job_should_wake_next(&Value::Null));
        assert!(!job_should_wake_next(&json!({
            "status": "queued",
            "reason": "等待账号空闲",
            "next_retry_at": null,
        })));
        assert!(!job_should_wake_next(&json!({
            "status": "queued",
            "repeat": "quota_cycle",
            "next_retry_at": null,
        })));
        assert!(job_should_wake_next(&json!({
            "status": "queued",
            "next_retry_at": "2026-11-24T12:00:05Z",
        })));
        assert!(job_should_wake_next(&json!({"status": "completed"})));
        assert!(job_should_wake_next(
            &json!({"status": "needs_confirmation"})
        ));
    }

    #[test]
    fn prune_terminal_jobs_skips_when_terminal_count_within_limit_and_evicts_oldest() {
        let mut jobs = serde_json::Map::new();
        for idx in 0..MAX_TERMINAL_JOBS {
            let jid = format!("{idx:032x}");
            jobs.insert(
                jid.clone(),
                json!({
                    "id": jid,
                    "account_id": 1,
                    "action": "recover",
                    "status": "completed",
                    "payload": {},
                    "updated_at": format!("2026-04-12T00:{:02}:{:02}Z", (idx / 60) % 60, idx % 60),
                }),
            );
        }
        let pending_id = format!("{:032x}", MAX_TERMINAL_JOBS);
        jobs.insert(
            pending_id.clone(),
            json!({
                "id": pending_id,
                "account_id": 1,
                "action": "recover",
                "status": "queued",
                "payload": {},
                "updated_at": "2026-04-12T03:00:00Z",
            }),
        );
        let mut data = json!({
            "version": 1,
            "jobs": jobs,
            "requests": {},
            "batches": {},
            "batch_requests": {},
        });
        assert!(!OperationStore::prune_terminal_jobs(&mut data));
        assert_eq!(
            data["jobs"].as_object().unwrap().len(),
            MAX_TERMINAL_JOBS + 1
        );

        let extra_id = format!("{:032x}", MAX_TERMINAL_JOBS + 1);
        data["jobs"][&extra_id] = json!({
            "id": extra_id,
            "account_id": 1,
            "action": "recover",
            "status": "completed",
            "payload": {},
            "updated_at": "2026-04-12T04:00:00Z",
        });
        assert!(OperationStore::prune_terminal_jobs(&mut data));
        assert_eq!(
            data["jobs"].as_object().unwrap().len(),
            MAX_TERMINAL_JOBS + 1
        );
        assert!(data["jobs"].get(format!("{:032x}", 0usize)).is_none());
        assert!(data["jobs"].get(&pending_id).is_some());
        assert!(data["jobs"].get(&extra_id).is_some());
    }

    #[test]
    fn prune_terminal_jobs_keeps_a_just_finished_full_size_batch_whole() {
        let batch_id = "b".repeat(32);
        let stamp = |seconds: usize| {
            format!(
                "2026-04-12T{:02}:{:02}:{:02}Z",
                seconds / 3600,
                (seconds / 60) % 60,
                seconds % 60
            )
        };
        let mut jobs = serde_json::Map::new();
        let mut batch_job_ids = Vec::new();
        // The batch's jobs finish one per even second.
        for idx in 0..MAX_TERMINAL_JOBS {
            let jid = format!("{idx:032x}");
            batch_job_ids.push(jid.clone());
            jobs.insert(
                jid.clone(),
                json!({
                    "id": jid,
                    "account_id": idx,
                    "action": "test",
                    "status": "completed",
                    "payload": {},
                    "batch_id": batch_id,
                    "updated_at": stamp(idx * 2),
                }),
            );
        }
        // Unrelated work finishes while the batch runs: newer than the batch's first
        // results, older than its last.
        let unrelated: Vec<String> = (0..5)
            .map(|idx| format!("{:032x}", MAX_TERMINAL_JOBS + idx))
            .collect();
        for (idx, jid) in unrelated.iter().enumerate() {
            jobs.insert(
                jid.clone(),
                json!({
                    "id": jid,
                    "account_id": 1,
                    "action": "recover",
                    "status": "completed",
                    "payload": {},
                    "updated_at": stamp(idx * 2 + 101),
                }),
            );
        }
        let mut data = json!({
            "version": 1,
            "jobs": jobs,
            "requests": {},
            "batches": {batch_id.clone(): {"job_ids": batch_job_ids}},
            "batch_requests": {"fixture-request": batch_id.clone()},
        });
        assert!(OperationStore::prune_terminal_jobs(&mut data));
        assert_eq!(
            data["batches"][&batch_id]["job_ids"]
                .as_array()
                .unwrap()
                .len(),
            MAX_TERMINAL_JOBS,
            "every result of the batch that just finished is still there"
        );
        assert_eq!(data["batch_requests"]["fixture-request"], batch_id);
        for jid in &unrelated {
            assert!(data["jobs"].get(jid).is_none());
        }
    }

    #[test]
    fn incremental_validation_catches_cross_entry_batch_and_successor_mutations_and_typed_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let store = OperationStore::new(dir.path().join("operations.json"));
        let pred_id = "11111111111111111111111111111111";
        let succ_id = "22222222222222222222222222222222";
        let series_id = "33333333333333333333333333333333";
        let batch_id = "44444444444444444444444444444444";
        store
            .transaction(|data| {
                data["jobs"][pred_id] = json!({
                    "id": pred_id,
                    "account_id": 7,
                    "action": "test",
                    "status": "completed",
                    "payload": {},
                    "repeat": "quota_cycle",
                    "repeat_series_id": series_id,
                    "repeat_state": "continued",
                    "next_operation_id": succ_id,
                });
                data["jobs"][succ_id] = json!({
                    "id": succ_id,
                    "account_id": 7,
                    "action": "test",
                    "status": "queued",
                    "payload": {},
                    "batch_id": batch_id,
                    "repeat": "quota_cycle",
                    "repeat_series_id": series_id,
                    "repeat_state": "active",
                });
                data["batches"][batch_id] = json!({
                    "job_ids": [succ_id],
                    "chunks": [{"status": "pending"}],
                });
                data["requests"]["req-1"] = json!(succ_id);
                Ok(())
            })
            .unwrap();

        // Breaking batch.job_ids -> jobs[jid].batch_id by mutating only the job must fail
        assert!(store
            .transaction(|data| {
                data["jobs"][succ_id]["batch_id"] = json!("other-batch");
                Ok(())
            })
            .is_err());

        // Breaking predecessor.next_operation_id -> successor.account_id by mutating only successor must fail
        assert!(store
            .transaction(|data| {
                data["jobs"][succ_id]["account_id"] = json!(99);
                Ok(())
            })
            .is_err());

        // Non-string request values and malformed batch chunks must fail
        assert!(store
            .transaction(|data| {
                data["requests"]["req-bad"] = json!(123);
                Ok(())
            })
            .is_err());
        assert!(store
            .transaction(|data| {
                data["batches"][batch_id]["chunks"] = json!([{"missing_status": true}]);
                Ok(())
            })
            .is_err());

        store.recover_startup().unwrap();
    }

    #[tokio::test]
    async fn terminal_event_buffer_sleeps_until_expiry_and_wakes_on_active_work() {
        use chrono::TimeZone;

        struct ClockBackend(Mutex<chrono::DateTime<chrono::Utc>>);
        impl Backend for ClockBackend {
            fn now(&self) -> chrono::DateTime<chrono::Utc> {
                *self.0.lock().unwrap()
            }
            fn mark(&self, _id: i64) -> Result<Value> {
                Ok(json!({"version": "0".repeat(64)}))
            }
            fn dispatch<'a>(
                &'a self,
                _row: &'a Value,
                _job: &'a Value,
                _key: &'a str,
            ) -> BoxFuture<'a, Result<Value>> {
                Box::pin(async { Ok(json!({})) })
            }
            fn model_get(&self, _id: &str) -> Result<Value> {
                Err(Error::new(404, "absent"))
            }
            fn model_jobs(&self) -> Result<Vec<Value>> {
                Ok(Vec::new())
            }
            fn model_cancel<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, Result<Value>> {
                Box::pin(async { Err(Error::new(404, "absent")) })
            }
            fn test_config(&self) -> Result<(String, usize)> {
                Ok(("gpt-5.4".into(), 1))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let t0 = chrono::Utc.with_ymd_and_hms(2026, 11, 26, 5, 0, 0).unwrap();
        let settings = Arc::new(
            crate::settings::Settings::from_env(&BTreeMap::from([
                (
                    "DATABASE_URL".into(),
                    std::env::var("DATABASE_URL").unwrap(),
                ),
                (
                    "USAGE_QUERY_STATE_PATH".into(),
                    dir.path().join("oauth-state.json").to_string_lossy().into(),
                ),
            ]))
            .unwrap(),
        );
        let db = crate::db::Database::open(&settings.database_url)
            .await
            .unwrap();
        let oauth = crate::oauth_state::OAuthState::new(settings.usage_path.clone());
        let queries = crate::queries::Queries {
            db: db.clone(),
            oauth,
        };
        let upstream =
            crate::upstream::Upstream::with_clock(settings.clone(), Arc::new(move || t0)).unwrap();
        let templates =
            crate::account_templates::Templates::new(settings.data_dir().join("templates.json"));
        let actions = Actions::new(
            queries,
            upstream,
            crate::account_locks::AccountLocks::default(),
            templates,
            settings,
        )
        .unwrap();
        let backend = Arc::new(ClockBackend(Mutex::new(t0)));
        let ops = Operations::new(actions, backend.clone(), Arc::new(Semaphore::new(2))).unwrap();
        ops.tick().await.unwrap();
        assert_eq!(
            ops.idle_schedule_delay(Duration::from_millis(250), true),
            None
        );

        ops.events.lock().unwrap().insert(
            "done-1".into(),
            EventBuffer {
                items: vec![],
                bytes: 0,
                media_items: 0,
                media_bytes: 0,
                truncated_text: false,
                truncated_media: false,
                terminal_at: Some(t0),
                last_push_at: t0,
            },
        );
        *backend.0.lock().unwrap() = t0 + chrono::Duration::seconds(15);
        assert_eq!(
            ops.idle_schedule_delay(Duration::from_millis(250), true),
            Some(Duration::from_secs(45))
        );

        let jid = "11111111111111111111111111111111";
        ops.store
            .transaction(|data| {
                data["jobs"][jid] = json!({
                    "id": jid,
                    "account_id": 1,
                    "action": "schedulable",
                    "status": "queued",
                    "payload": {"schedulable": true},
                });
                Ok(())
            })
            .unwrap();
        assert_eq!(
            ops.idle_schedule_delay(Duration::from_millis(250), true),
            Some(Duration::from_millis(250))
        );

        ops.store
            .transaction(|data| {
                data["jobs"][jid]["status"] = "cancelled".into();
                Ok(())
            })
            .unwrap();
        *backend.0.lock().unwrap() = t0 + chrono::Duration::seconds(61);
        ops.tick().await.unwrap();
        assert_eq!(
            ops.idle_schedule_delay(Duration::from_millis(250), true),
            None
        );

        // Non-test job cancelled concurrently must not be overwritten by update_many_matching.
        let del_jid = "22222222222222222222222222222222";
        ops.store
            .transaction(|data| {
                data["jobs"][del_jid] = json!({
                    "id": del_jid,
                    "account_id": 2,
                    "action": "delete",
                    "status": "cancelled",
                    "reason": "已取消",
                    "payload": {},
                });
                Ok(())
            })
            .unwrap();
        let applied = ops
            .update_many_matching(&[(del_jid, "queued", json!({"status":"completed","reason":""}))])
            .unwrap();
        assert!(!applied.contains(del_jid));
        assert_eq!(
            ops.store.read_shared().unwrap()["jobs"][del_jid]["status"],
            "cancelled"
        );

        // Total event buffer cap (128 MiB) evicts LRU terminal buffers first,
        // and truncates active overflow while preserving terminal completion event and cursor.
        ops.events.lock().unwrap().insert(
            "lru-old".into(),
            EventBuffer {
                items: vec![json!({"type": "content", "text": "old"})],
                bytes: 80 * 1024 * 1024,
                media_items: 0,
                media_bytes: 0,
                truncated_text: false,
                truncated_media: false,
                terminal_at: Some(t0),
                last_push_at: t0,
            },
        );
        ops.events.lock().unwrap().insert(
            "active-heavy".into(),
            EventBuffer {
                items: vec![json!({"type": "content", "text": "heavy"})],
                bytes: 47 * 1024 * 1024,
                media_items: 0,
                media_bytes: 0,
                truncated_text: false,
                truncated_media: false,
                terminal_at: None,
                last_push_at: t0 + chrono::Duration::seconds(1),
            },
        );
        let big_chunk = "x".repeat(2 * 1024 * 1024);
        assert!(!ops.push_event("stream-1", &json!({"type": "content", "text": big_chunk})));
        assert!(
            !ops.events.lock().unwrap().contains_key("lru-old"),
            "LRU terminal buffer must be evicted to stay within 128 MiB cap"
        );
        ops.events
            .lock()
            .unwrap()
            .get_mut("active-heavy")
            .unwrap()
            .media_bytes = 82 * 1024 * 1024;
        assert!(!ops.push_event("stream-1", &json!({"type": "content", "text": big_chunk})));
        assert!(!ops.push_event(
            "stream-1",
            &json!({"type": "test_complete", "success": true, "duration_ms": 12})
        ));
        let stream_items = ops.events.lock().unwrap()["stream-1"].items.clone();
        assert_eq!(stream_items.len(), 4);
        assert_eq!(stream_items[3]["type"], "test_complete");

        db.close().await;
    }
}
