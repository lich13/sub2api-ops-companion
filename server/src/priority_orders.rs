//! Durable, platform-scoped priority ordering. Dispatched writes are reconciled,
//! never replayed, and legacy priority operations share the same admission gate.
use crate::{
    actions::Actions,
    compat::{digest, integer, parse_datetime, priority_version, string},
    error::{Error, Result},
    operations::{self, Operations, PENDING},
    queries::settings_capabilities,
    security::clean,
    settings::Settings,
    store::Store,
    validation,
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

tokio::task_local! { static ORDER: String; }
const ACTIVE: &[&str] = &["queued", "running", "checking"];
async fn account_rows(db: &crate::db::Database, platform: Option<&str>) -> Result<Vec<Value>> {
    let build = |cols: crate::db::OptionalColumns, filter: &str| {
        let parent_col = if cols.account_parent_id {
            "nullif(parent_account_id::text,'')::bigint"
        } else {
            "NULL::bigint"
        };
        std::borrow::Cow::Owned(format!(
            "SELECT id,name,platform,type,priority,status,schedulable,extra,{parent_col} AS parent_account_id FROM accounts WHERE deleted_at IS NULL {filter} ORDER BY id"
        ))
    };
    match platform {
        Some(platform) => {
            db.all_with_columns(|cols| build(cols, "AND platform=$1"), &[platform.into()])
                .await
        }
        None => db.all_with_columns(|cols| build(cols, ""), &[]).await,
    }
}
fn platform_valid(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= 64)
}
pub fn upgrade_required() -> Error {
    Error::new(
        422,
        json!({"code":"client_upgrade_required","message":"请升级客户端以按平台排序"}),
    )
}

fn invalid_state() -> Error {
    Error::new(503, "优先级排序状态无法读取")
}
fn busy() -> Error {
    Error::new(
        409,
        json!({"code":"priority_order_busy","message":"优先级排序正在执行，请等待结果或停止剩余修改"}),
    )
}
fn id_valid(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
fn active(data: &Value) -> Option<&str> {
    data["active_id"].as_str()
}
fn task_terminal(status: &str) -> bool {
    !ACTIVE.contains(&status)
}

fn validate_header(data: &Value) -> Result<()> {
    if data["version"] != 2 || !data["jobs"].is_object() || !data["requests"].is_object() {
        return Err(invalid_state());
    }
    if data.get("parallelism").is_some_and(|values| {
        !values.as_object().is_some_and(|values| {
            values.iter().all(|(platform, value)| {
                platform_valid(&Value::String(platform.clone()))
                    && value.as_u64().is_some_and(|value| (1..=8).contains(&value))
            })
        })
    }) {
        return Err(invalid_state());
    }
    for field in ["active_id", "last_id"] {
        if data.get(field).is_none()
            || !data[field].is_null()
                && !data[field]
                    .as_str()
                    .is_some_and(|id| id_valid(id) && data["jobs"].get(id).is_some())
        {
            return Err(invalid_state());
        }
    }
    if let Some(id) = active(data) {
        if task_terminal(string(&data["jobs"][id]["status"])) {
            return Err(invalid_state());
        }
    }
    Ok(())
}

fn validate_job(data: &Value, id: &str, job: &Value) -> Result<()> {
    if !id_valid(id)
        || job["id"] != *id
        || !job["status"].as_str().is_some_and(|s| {
            [
                "queued",
                "running",
                "checking",
                "completed",
                "failed",
                "cancelled",
                "needs_confirmation",
            ]
            .contains(&s)
        })
        || !job["cancel_requested"].is_boolean()
        || validation::hex(&job["request_hash"], 64).is_err()
        || validation::request_id(&job["client_id"]).is_err()
        || validation::request_id(&job["request_id"]).is_err()
        || !job["reason"].is_string()
        || parse_datetime(&job["created_at"]).is_none()
        || parse_datetime(&job["updated_at"]).is_none()
        || if task_terminal(string(&job["status"])) {
            parse_datetime(&job["completed_at"]).is_none()
        } else {
            !job["completed_at"].is_null()
        }
        || data["requests"][string(&job["request_id"])] != *id
        || !job["items"].is_array()
    {
        return Err(invalid_state());
    }
    if !platform_valid(&job["platform"])
        || job["base"] != 1
        || job
            .get("parallelism")
            .is_some_and(|value| !value.as_u64().is_some_and(|value| (1..=8).contains(&value)))
        || !job["waiting_reason"].is_string()
        || !job["waiting_account_ids"].as_array().is_some_and(|ids| {
            let accounts: HashSet<_> = job["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|item| item["account_id"].as_i64())
                .collect();
            let mut seen = HashSet::new();
            ids.iter().all(|id| {
                id.as_i64()
                    .is_some_and(|n| n > 0 && seen.insert(n) && accounts.contains(&n))
            })
        })
    {
        return Err(invalid_state());
    }
    let mut ids = BTreeSet::new();
    let mut target_counts = HashMap::<i64, usize>::new();
    for (index, item) in job["items"].as_array().unwrap().iter().enumerate() {
        let target = item["target_priority"].as_i64();
        let target_valid = if job.get("parallelism").is_some() {
            target.is_some_and(|value| (0..=i32::MAX as i64).contains(&value))
        } else {
            item["target_priority"].as_u64() == Some(index as u64 + 1)
        };
        if let Some(target) = target {
            *target_counts.entry(target).or_default() += 1;
        }
        if !item["account_id"]
            .as_i64()
            .is_some_and(|id| id > 0 && ids.insert(id))
            || !target_valid
            || item["platform"] != job["platform"]
            || !item["original_priority"].is_i64()
            || validation::hex(&item["expected_version"], 64).is_err()
            || validation::hex(&item["identity"], 64).is_err()
            || !item["account_name"].is_string()
            || !item["capability"]["editable"].is_boolean()
            || !item["capability"]["reason"].is_string()
            || !item["observed_priority"].is_null() && !item["observed_priority"].is_i64()
            || !item["status"]
                .as_str()
                .is_some_and(|s| ["pending", "unchanged", "dispatched", "verified"].contains(&s))
            || item["status"] == "verified"
                && (validation::hex(&item["verified_version"], 64).is_err()
                    || item["observed_priority"] != item["target_priority"])
            || item["status"] == "unchanged"
                && (item["original_priority"] != item["target_priority"]
                    || item["observed_priority"] != item["target_priority"])
            || item["status"] == "dispatched" && parse_datetime(&item["started_at"]).is_none()
            || job["status"] == "completed"
                && !matches!(string(&item["status"]), "verified" | "unchanged")
        {
            return Err(invalid_state());
        }
    }
    if job.get("parallelism").is_some() {
        let capacity = job["parallelism"].as_u64().unwrap_or(1) as usize;
        if target_counts.values().any(|count| *count > capacity) {
            return Err(invalid_state());
        }
    }
    if job["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["status"] == "dispatched")
        .count()
        > 1
    {
        return Err(invalid_state());
    }
    if ACTIVE.contains(&string(&job["status"])) && active(data) != Some(id) {
        return Err(invalid_state());
    }
    Ok(())
}

fn validate_store(data: &Value) -> Result<()> {
    validate_header(data)?;
    for (id, job) in data["jobs"].as_object().ok_or_else(invalid_state)? {
        validate_job(data, id, job)?;
    }
    for (request, id) in data["requests"].as_object().ok_or_else(invalid_state)? {
        if !id
            .as_str()
            .is_some_and(|id| data["jobs"][id]["request_id"] == *request)
        {
            return Err(invalid_state());
        }
    }
    Ok(())
}

fn validate_store_incremental(before: &Value, after: &Value) -> Result<()> {
    validate_header(after)?;
    let before_jobs = before["jobs"].as_object();
    let after_jobs = after["jobs"].as_object().ok_or_else(invalid_state)?;
    let before_active = active(before);
    let after_active = active(after);
    for (id, job) in after_jobs {
        if before_jobs.and_then(|m| m.get(id)) != Some(job)
            || before_active == Some(id.as_str())
            || after_active == Some(id.as_str())
        {
            validate_job(after, id, job)?;
        }
    }
    let before_reqs = before["requests"].as_object();
    let after_reqs = after["requests"].as_object().ok_or_else(invalid_state)?;
    if let Some(prev_jobs) = before_jobs {
        for (id, prev_job) in prev_jobs {
            if after_jobs.get(id) != Some(prev_job) {
                let old_req = string(&prev_job["request_id"]);
                if let Some(mapped) = after_reqs.get(old_req) {
                    if !mapped.as_str().is_some_and(|jid| {
                        after_jobs
                            .get(jid)
                            .is_some_and(|j| j["request_id"] == old_req)
                    }) {
                        return Err(invalid_state());
                    }
                }
            }
        }
    }
    for (request, id) in after_reqs {
        if before_reqs.and_then(|m| m.get(request)) != Some(id)
            && !id.as_str().is_some_and(|id| {
                after_jobs
                    .get(id)
                    .is_some_and(|j| j["request_id"] == *request)
            })
        {
            return Err(invalid_state());
        }
    }
    Ok(())
}

fn edit_priority_store<T>(
    store: &Store,
    action: impl FnOnce(&mut Value) -> Result<T>,
) -> Result<T> {
    store.transaction_diff_validated(action, validate_store_incremental)
}

#[derive(Clone)]
pub struct PriorityGate {
    pub store: Store,
    pub(crate) clock: crate::compat::WallClock,
    admission: Arc<RwLock<()>>,
}
impl PriorityGate {
    pub fn new(settings: &Settings) -> Self {
        let path = settings
            .usage_path
            .with_file_name("account-priority-orders-v2.json");
        let lock = path.with_extension("lock");
        Self {
            store: Store::with_lock(
                path,
                lock,
                json!({"version":2,"active_id":null,"last_id":null,"jobs":{},"requests":{},"parallelism":{}}),
                validate_store,
            ),
            clock: Arc::new(chrono::Utc::now),
            admission: Arc::new(RwLock::new(())),
        }
    }
    pub async fn enter(&self) -> Result<OwnedRwLockReadGuard<()>> {
        let guard = self.admission.clone().read_owned().await;
        let data = self.store.read_shared()?;
        if let Some(id) = active(&data) {
            if !ORDER.try_with(|owner| owner == id).unwrap_or(false) {
                return Err(busy());
            }
            let job = data["jobs"].get(id).ok_or_else(invalid_state)?;
            if job["cancel_requested"] == true {
                return Err(Error::new(409, "已停止剩余优先级修改"));
            }
        } else if ORDER.try_with(|_| ()).is_ok() {
            return Err(Error::new(409, "排序任务已结束"));
        }
        Ok(guard)
    }
    /// Called with the priority gate and account lease held, immediately before
    /// the only upstream write. A busy account has not reached this boundary.
    pub async fn before_write(
        &self,
        db: &crate::db::Database,
        account_id: i64,
        expected: &str,
        target: &Value,
    ) -> Result<()> {
        let Ok(owner) = ORDER.try_with(Clone::clone) else {
            return Ok(());
        };
        let data = self.store.read_shared()?;
        let rows = account_rows(db, Some(string(&data["jobs"][&owner]["platform"]))).await?;
        if active(&data) != Some(owner.as_str())
            || !PriorityOrders::matches(&data["jobs"][&owner], &rows)
        {
            return Err(Error::new(
                409,
                "账号集合、优先级或编辑资格已变化，剩余修改未执行",
            ));
        }
        edit_priority_store(&self.store, |data| {
            if active(data) != Some(owner.as_str())
                || data["jobs"][&owner]["cancel_requested"] == true
            {
                return Err(Error::new(409, "已停止剩余优先级修改"));
            }
            let job = &mut data["jobs"][&owner];
            let item = job["items"]
                .as_array_mut()
                .ok_or_else(invalid_state)?
                .iter_mut()
                .find(|item| item["account_id"] == account_id)
                .ok_or_else(invalid_state)?;
            if item["status"] != "pending"
                || item["expected_version"] != expected
                || item["target_priority"] != *target
            {
                return Err(Error::new(409, "排序请求已变化，未重复派发"));
            }
            item["status"] = "dispatched".into();
            item["started_at"] = crate::compat::datetime((self.clock)()).into();
            job["status"] = "running".into();
            job["reason"] = "正在保存".into();
            job["waiting_reason"] = "".into();
            job["waiting_account_ids"] = json!([]);
            job["updated_at"] = crate::compat::datetime((self.clock)()).into();
            Ok(())
        })
    }
    pub fn after_write(&self, account_id: i64, row: &Value) -> Result<()> {
        let Ok(owner) = ORDER.try_with(Clone::clone) else {
            return Ok(());
        };
        record_verified(
            &self.store,
            &owner,
            account_id,
            row,
            crate::compat::datetime((self.clock)()),
        )
    }
}

pub struct PriorityOrders {
    pub store: Store,
    actions: Actions,
    operations: Arc<Operations>,
    running: Arc<AtomicBool>,
    tasks: crate::tasks::Tasks,
    pub(crate) wake: tokio::sync::Notify,
}
fn version(row: &Value) -> Value {
    priority_version(row).into()
}
fn identity(row: &Value) -> String {
    crate::compat::priority_identity(row)
}
fn list_version<'a>(rows: impl IntoIterator<Item = &'a Value>, parallelism: u64) -> String {
    let entries = json!(rows
        .into_iter()
        .map(|row| json!([
            row["id"],
            version(row),
            settings_capabilities(row)["priority"]
        ]))
        .collect::<Vec<_>>());
    if parallelism == 1 {
        digest(&entries)
    } else {
        digest(&json!([parallelism, entries]))
    }
}
fn parallelism(data: &Value, platform: &str) -> u64 {
    data["parallelism"][platform]
        .as_u64()
        .filter(|value| (1..=8).contains(value))
        .unwrap_or(1)
}
fn public_item(row: &Value) -> Value {
    let capability = settings_capabilities(row)["priority"].clone();
    json!({"id":row["id"],"name":clean(&row["name"],200),"platform":clean(&row["platform"],64),"type":clean(&row["type"],60),
        "priority":integer(&row["priority"]).unwrap_or(0),"version":version(row),"editable":capability["editable"],"reason":capability["reason"],
        "status":clean(&row["status"],60),"schedulable":row["schedulable"]==true})
}
fn public_job(job: &Value, details: bool) -> Value {
    let Some(items) = job["items"].as_array() else {
        return Value::Null;
    };
    let mut result = json!({"id":job["id"],"status":job["status"],"cancel_requested":job["cancel_requested"],"reason":job["reason"],
        "total":items.len(),"change_count":items.iter().filter(|i|i["original_priority"]!=i["target_priority"]).count(),
        "verified_count":items.iter().filter(|i|matches!(string(&i["status"]),"verified"|"unchanged")).count(),
        "created_at":job["created_at"],"updated_at":job["updated_at"],"completed_at":job["completed_at"]});
    if details {
        result["items"] = json!(items.iter().map(|item| json!({"account_id":item["account_id"],"account_name":item["account_name"],
        "original_priority":item["original_priority"],"target_priority":item["target_priority"],"observed_priority":item["observed_priority"],"status":item["status"],
        "platform":job["platform"]})).collect::<Vec<_>>());
    }
    result["platform"] = job["platform"].clone();
    result["base"] = job["base"].clone();
    if let Some(parallelism) = job.get("parallelism") {
        result["parallelism"] = parallelism.clone();
    }
    result["waiting_reason"] = job["waiting_reason"].clone();
    result["waiting_account_ids"] = job["waiting_account_ids"].clone();
    result
}
fn record_verified(
    store: &Store,
    id: &str,
    account_id: i64,
    row: &Value,
    stamp: String,
) -> Result<()> {
    edit_priority_store(store, |data| {
        if active(data) != Some(id) {
            return Err(Error::new(409, "排序任务已结束"));
        }
        let job = data["jobs"].get_mut(id).ok_or_else(invalid_state)?;
        let item = job["items"]
            .as_array_mut()
            .ok_or_else(invalid_state)?
            .iter_mut()
            .find(|item| item["account_id"] == account_id)
            .ok_or_else(invalid_state)?;
        let target_priority = item["target_priority"].as_i64().ok_or_else(invalid_state)?;
        if item["status"] != "dispatched"
            || row["priority"].as_i64() != Some(target_priority)
            || identity(row) != item["identity"]
        {
            return Err(Error::new(409, "已派发账号身份或优先级尚未确认"));
        }
        item["status"] = "verified".into();
        item["verified_version"] = version(row);
        item["observed_priority"] = target_priority.into();
        job["updated_at"] = stamp.into();
        Ok(())
    })
}

pub fn validate_request(request: &Value) -> Result<()> {
    validation::fields(
        request,
        &[
            "platform",
            "ordered_account_ids",
            "target_priorities",
            "parallelism",
            "expected_version",
            "request_id",
            "client_id",
        ],
        &[
            "platform",
            "ordered_account_ids",
            "expected_version",
            "request_id",
            "client_id",
        ],
    )?;
    if !platform_valid(&request["platform"]) {
        return Err(Error::invalid());
    }
    validation::hex(&request["expected_version"], 64)?;
    validation::request_id(&request["request_id"])?;
    validation::request_id(&request["client_id"])?;
    let ids = request["ordered_account_ids"]
        .as_array()
        .filter(|ids| ids.len() <= i32::MAX as usize)
        .ok_or_else(Error::invalid)?;
    let mut seen = BTreeSet::new();
    for id in ids {
        let id = validation::integer_in_range(id, 1, 9_007_199_254_740_991)?;
        if !seen.insert(id) {
            return Err(Error::new(422, "账号编号不能重复"));
        }
    }
    if let Some(parallelism) = request.get("parallelism") {
        validation::integer_in_range(parallelism, 1, 8)?;
    }
    if let Some(targets) = request.get("target_priorities") {
        let targets = targets
            .as_array()
            .filter(|targets| targets.len() == ids.len())
            .ok_or_else(Error::invalid)?;
        for target in targets {
            validation::integer_in_range(target, 0, i32::MAX as i64)?;
        }
    }
    Ok(())
}

pub fn validate_parallelism_request(request: &Value) -> Result<()> {
    validation::fields(
        request,
        &["platform", "parallelism", "expected_version"],
        &["platform", "parallelism", "expected_version"],
    )?;
    if !platform_valid(&request["platform"]) {
        return Err(Error::invalid());
    }
    validation::integer_in_range(&request["parallelism"], 1, 8)?;
    validation::hex(&request["expected_version"], 64).map(|_| ())
}
impl PriorityOrders {
    pub fn new(actions: Actions, operations: Arc<Operations>) -> Arc<Self> {
        let tasks = crate::tasks::Tasks::supervised(actions.supervisor.clone());
        Arc::new(Self {
            store: actions.priorities.store.clone(),
            actions,
            operations,
            running: Arc::new(AtomicBool::new(false)),
            tasks,
            wake: tokio::sync::Notify::new(),
        })
    }
    pub async fn close(&self, seconds: u64) {
        self.tasks.close(seconds).await;
    }
    async fn rows(&self, platform: Option<&str>) -> Result<Vec<Value>> {
        account_rows(&self.actions.queries.db, platform).await
    }
    pub async fn view(&self) -> Result<Value> {
        let rows = self.rows(None).await?;
        let data = self.store.read_shared()?;
        let jobs = data["jobs"].as_object().ok_or_else(invalid_state)?;
        let mut groups: BTreeMap<&str, (Vec<Value>, Vec<&Value>)> = BTreeMap::new();
        for row in &rows {
            let entry = groups.entry(string(&row["platform"])).or_default();
            entry.0.push(public_item(row));
            entry.1.push(row);
        }
        // Keep a deleted platform's last task reachable for reconciliation.
        let mut latest_jobs: BTreeMap<&str, &Value> = BTreeMap::new();
        for job in jobs.values() {
            let platform = string(&job["platform"]);
            groups.entry(platform).or_default();
            let key = (string(&job["created_at"]), string(&job["id"]));
            latest_jobs
                .entry(platform)
                .and_modify(|prev| {
                    if key >= (string(&prev["created_at"]), string(&prev["id"])) {
                        *prev = job;
                    }
                })
                .or_insert(job);
        }
        let platforms: Vec<_> = groups
            .into_iter()
            .map(|(platform, (items, raw_rows))| {
                let width = parallelism(&data, platform);
                let last = latest_jobs.get(platform).map(|job| public_job(job, false));
                json!({
                    "platform": platform,
                    "items": items,
                    "parallelism": width,
                    "version": list_version(raw_rows.iter().copied(), width),
                    "last_task": last,
                })
            })
            .collect();
        Ok(json!({
            "platforms": platforms,
            "active_task": active(&data).map(|id| public_job(&data["jobs"][id], false))
        }))
    }
    pub fn get(&self, id: &str, details: bool) -> Result<Value> {
        let missing = || Error::new(404, "优先级排序任务不存在");
        if !id_valid(id) {
            return Err(missing());
        }
        let data = self.store.read_shared()?;
        data["jobs"]
            .get(id)
            .map(|job| public_job(job, details))
            .ok_or_else(missing)
    }
    pub async fn submit_validated(&self, request: &Value) -> Result<Value> {
        let _submit = self.operations.submit_lock.lock().await;
        let _gate = self.actions.priorities.admission.write().await;
        let data = self.store.read_shared()?;
        let rid = string(&request["request_id"]);
        let mut request_identity = vec![
            request["platform"].clone(),
            request["client_id"].clone(),
            request["ordered_account_ids"].clone(),
            request["expected_version"].clone(),
        ];
        if request.get("parallelism").is_some() || request.get("target_priorities").is_some() {
            request_identity.extend([
                request["parallelism"].clone(),
                request["target_priorities"].clone(),
            ]);
        }
        let signature = digest(&json!(request_identity));
        if let Some(id) = data["requests"][rid].as_str() {
            let job = &data["jobs"][id];
            if job["request_hash"] != signature || job["client_id"] != request["client_id"] {
                return Err(Error::new(409, "请求 ID 已用于其他排序"));
            }
            return Ok(public_job(job, true));
        }
        if active(&data).is_some() {
            return Err(busy());
        }
        if self.operations.store.read_shared()?["jobs"]
            .as_object()
            .ok_or_else(invalid_state)?
            .values()
            .any(|job| job["action"] == "priority" && PENDING.contains(&string(&job["status"])))
        {
            return Err(Error::new(409, "请先完成或取消操作待办中的优先级请求"));
        }
        let platform = string(&request["platform"]);
        let rows = self.rows(Some(platform)).await?;
        let width = parallelism(&data, platform);
        if request
            .get("parallelism")
            .is_some_and(|value| value.as_u64() != Some(width))
        {
            return Err(Error::new(409, "平台并列值已变化，请重新核对"));
        }
        let by_id: HashMap<i64, &Value> = rows
            .iter()
            .map(|row| (integer(&row["id"]).unwrap(), row))
            .collect();
        let ids = request["ordered_account_ids"].as_array().unwrap();
        if rows.is_empty()
            || !(1..=8).contains(&width)
            || list_version(&rows, width) != request["expected_version"]
            || ids.len() != rows.len()
            || ids
                .iter()
                .any(|id| !by_id.contains_key(&integer(id).unwrap()))
        {
            return Err(Error::new(409, "账号集合或优先级已变化，请重新核对"));
        }
        let targets = request["target_priorities"].as_array();
        let mut target_counts = HashMap::<i64, usize>::new();
        let mut items = Vec::new();
        for (index, id) in ids.iter().enumerate() {
            let row = by_id[&integer(id).unwrap()];
            let original = integer(&row["priority"]).unwrap_or(0);
            let target = targets
                .and_then(|targets| targets.get(index))
                .and_then(Value::as_i64)
                .unwrap_or(index as i64 / width as i64 + 1);
            *target_counts.entry(target).or_default() += 1;
            let changed = original != target;
            if changed && settings_capabilities(row)["priority"]["editable"] != true {
                return Err(Error::new(409, "排序包含不可修改的账号，请重新核对"));
            }
            items.push(json!({"account_id":id,"account_name":clean(&row["name"],200),"original_priority":original,"target_priority":target,"platform":platform,
                "expected_version":version(row),"identity":identity(row),"capability":settings_capabilities(row)["priority"],"status":if changed {"pending"} else {"unchanged"},
                "observed_priority":if changed {Value::Null} else {json!(original)}}));
        }
        if target_counts.values().any(|count| *count > width as usize) {
            return Err(Error::new(422, "并列槽位数量超过平台设置"));
        }
        let id = operations::id();
        let created = self.actions.timestamp();
        let job = json!({"id":id,"platform":platform,"base":1,"parallelism":width,"waiting_reason":"","waiting_account_ids":[],"status":"queued","reason":"等待执行","cancel_requested":false,"items":items,
            "request_id":rid,"client_id":request["client_id"],"request_hash":signature,"created_at":created,"updated_at":created,"completed_at":null});
        edit_priority_store(&self.store, |data| {
            if active(data).is_some() {
                return Err(busy());
            }
            data["jobs"][&id] = job.clone();
            data["requests"][rid] = id.clone().into();
            data["active_id"] = id.clone().into();
            data["last_id"] = id.clone().into();
            Ok(())
        })?;
        self.wake.notify_one();
        Ok(public_job(&job, true))
    }

    pub(crate) async fn set_parallelism_validated(&self, request: &Value) -> Result<Value> {
        let _gate = self.actions.priorities.admission.write().await;
        let data = self.store.read_shared()?;
        if active(&data).is_some() {
            return Err(busy());
        }
        let platform = string(&request["platform"]);
        let rows = self.rows(Some(platform)).await?;
        let current = parallelism(&data, platform);
        if rows.is_empty() || list_version(&rows, current) != request["expected_version"] {
            return Err(Error::new(409, "账号集合或优先级已变化，请重新核对"));
        }
        let width = request["parallelism"].as_u64().unwrap();
        edit_priority_store(&self.store, |data| {
            if active(data).is_some() {
                return Err(busy());
            }
            if !data["parallelism"].is_object() {
                data["parallelism"] = json!({});
            }
            data["parallelism"][platform] = width.into();
            Ok(())
        })?;
        self.view().await
    }
    fn finish(&self, id: &str, status: &str, reason: &str) -> Result<()> {
        let mut changed = false;
        edit_priority_store(&self.store, |data| {
            if active(data) != Some(id) {
                return Ok(());
            }
            changed = true;
            let job = &mut data["jobs"][id];
            job["status"] = status.into();
            job["reason"] = reason.into();
            job["updated_at"] = self.actions.timestamp().into();
            job["completed_at"] = self.actions.timestamp().into();
            job["waiting_reason"] = "".into();
            job["waiting_account_ids"] = json!([]);
            data["active_id"] = Value::Null;
            Ok(())
        })?;
        if changed {
            self.operations.backend.invalidate_snapshot();
        }
        Ok(())
    }
    pub fn cancel(&self, id: &str) -> Result<Value> {
        self.get(id, true)?;
        let mut notified = false;
        edit_priority_store(&self.store, |data| {
            if active(data) == Some(id) {
                data["jobs"][id]["cancel_requested"] = true.into();
                data["jobs"][id]["reason"] = "正在停止，已派发项仍需核对".into();
                data["jobs"][id]["updated_at"] = self.actions.timestamp().into();
                notified = true;
            }
            Ok(())
        })?;
        if notified {
            self.wake.notify_one();
        }
        self.get(id, true)
    }
    pub fn recover_startup(&self) -> Result<()> {
        let data = self.store.read_shared()?;
        if active(&data).is_some() {
            edit_priority_store(&self.store, |data| {
                if let Some(id) = active(data).map(str::to_owned) {
                    data["jobs"][&id]["status"] = "checking".into();
                    data["jobs"][&id]["reason"] = "服务重启，正在核对排序进度".into();
                }
                Ok(())
            })?;
        }
        Ok(())
    }
    fn waiting(&self, id: &str, ids: &[i64]) -> Result<()> {
        let value = json!(ids);
        if self.store.read_shared()?["jobs"][id]["waiting_account_ids"] == value {
            return Ok(());
        }
        edit_priority_store(&self.store, |data| {
            if active(data) == Some(id) {
                data["jobs"][id]["waiting_reason"] = if ids.is_empty() {
                    ""
                } else {
                    "等待账号空闲"
                }
                .into();
                data["jobs"][id]["waiting_account_ids"] = value.clone();
                data["jobs"][id]["updated_at"] = self.actions.timestamp().into();
            }
            Ok(())
        })
    }
    fn matches(job: &Value, rows: &[Value]) -> bool {
        let items = job["items"].as_array().unwrap();
        let by_id: HashMap<i64, &Value> = rows
            .iter()
            .map(|row| (integer(&row["id"]).unwrap(), row))
            .collect();
        items.len() == rows.len()
            && by_id.len() == rows.len()
            && items.iter().all(|item| {
                by_id
                    .get(&integer(&item["account_id"]).unwrap())
                    .is_some_and(|row| {
                        let priority_cap = settings_capabilities(row)["priority"].clone();
                        let expected_ver = if item["status"] == "verified" {
                            &item["verified_version"]
                        } else {
                            &item["expected_version"]
                        };
                        identity(row) == item["identity"]
                            && priority_cap == item["capability"]
                            && (item["original_priority"] == item["target_priority"]
                                || priority_cap["editable"] == true)
                            && (item["status"] == "dispatched"
                                || priority_version(row) == string(expected_ver))
                    })
            })
    }
    async fn run(&self, id: &str) -> Result<()> {
        let mut key = None;
        let mut busy_ids = BTreeSet::new();
        loop {
            if self.actions.supervisor.is_stopping() {
                return Ok(());
            }
            let data = self.store.read_shared()?;
            if active(&data) != Some(id) {
                return Ok(());
            }
            let job = &data["jobs"][id];
            let items = job["items"].as_array().unwrap();
            if let Some(item) = items.iter().find(|item| item["status"] == "dispatched") {
                let rows = self.rows(Some(string(&job["platform"]))).await?;
                let Some(row) = rows.iter().find(|row| row["id"] == item["account_id"]) else {
                    return self.finish(id, "needs_confirmation", "已派发账号无法读取，请重新核对");
                };
                let _gate = self.actions.priorities.admission.read().await;
                let _lease = match self.actions.locks.try_account(row) {
                    Ok(v) => v,
                    Err(error) if error.detail["code"] == "account_busy" => {
                        self.waiting(id, &[integer(&item["account_id"]).unwrap()])?;
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
                let aid = integer(&row["id"]).unwrap();
                let fresh = self.rows(Some(string(&job["platform"]))).await?;
                let Some(row) = fresh.iter().find(|row| row["id"] == aid) else {
                    return self.finish(id, "needs_confirmation", "已派发账号无法读取，请重新核对");
                };
                if row["priority"] != item["target_priority"] || identity(row) != item["identity"] {
                    edit_priority_store(&self.store, |data| {
                        let item = data["jobs"][id]["items"]
                            .as_array_mut()
                            .unwrap()
                            .iter_mut()
                            .find(|item| item["account_id"] == aid)
                            .unwrap();
                        item["observed_priority"] = row["priority"].clone();
                        Ok(())
                    })?;
                    return self.finish(
                        id,
                        "needs_confirmation",
                        "已派发写入未确认，未重复执行；请重新核对",
                    );
                }
                record_verified(&self.store, id, aid, row, self.actions.timestamp())?;
                continue;
            }
            if job["cancel_requested"] == true {
                return self.finish(id, "cancelled", "剩余修改已停止，已完成的优先级保持不变");
            }
            let Some(item) = items.iter().find(|item| {
                item["status"] == "pending"
                    && !busy_ids.contains(&integer(&item["account_id"]).unwrap())
            }) else {
                if items.iter().any(|item| item["status"] == "pending") {
                    self.waiting(id, &busy_ids.iter().copied().collect::<Vec<_>>())?;
                    return Ok(());
                }
                let rows = self.rows(Some(string(&job["platform"]))).await?;
                if !Self::matches(job, &rows) {
                    return self.finish(
                        id,
                        "needs_confirmation",
                        "账号集合、优先级或编辑资格已变化，剩余修改未执行",
                    );
                }
                if items
                    .iter()
                    .all(|item| item["observed_priority"] == item["target_priority"])
                {
                    return self.finish(id, "completed", "该平台全部优先级已回读确认");
                }
                return self.finish(id, "needs_confirmation", "最终优先级核验不一致，请重新核对");
            };
            let aid = integer(&item["account_id"]).unwrap();
            if key.is_none() {
                let token = self.actions.queries.oauth.admin_token()?;
                if token.is_empty() {
                    return self.finish(
                        id,
                        "needs_confirmation",
                        "管理员授权不可用，请重新连接后核对",
                    );
                }
                self.actions.upstream.authenticate(&token, false).await?;
                key = Some(token);
            }
            let result = ORDER
                .scope(
                    id.to_owned(),
                    self.actions.apply_setting(
                        aid,
                        "priority",
                        &json!({"priority":item["target_priority"]}),
                        string(&item["expected_version"]),
                        key.as_deref().unwrap(),
                    ),
                )
                .await;
            match result {
                Ok(_) => {}
                Err(error) if error.detail["code"] == "account_busy" => {
                    busy_ids.insert(aid);
                }
                Err(error) => {
                    let current = self.store.read_shared()?;
                    if current["jobs"][id]["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|item| item["status"] == "dispatched")
                    {
                        continue;
                    }
                    if current["jobs"][id]["cancel_requested"] == true {
                        return self.finish(
                            id,
                            "cancelled",
                            "剩余修改已停止，已完成的优先级保持不变",
                        );
                    }
                    return self.finish(
                        id,
                        if matches!(error.status.as_u16(), 404 | 409) {
                            "needs_confirmation"
                        } else {
                            "failed"
                        },
                        &crate::security::safe_error(&error.detail, 300),
                    );
                }
            }
        }
    }
    pub(crate) fn has_pending_work(&self) -> bool {
        if self.running.load(Ordering::Acquire) {
            return true;
        }
        self.store
            .read_shared()
            .map_or(true, |data| active(&data).is_some())
    }
    pub async fn tick(self: &Arc<Self>) -> Result<()> {
        if self.actions.supervisor.is_stopping() || self.running.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(id) = active(self.store.read_shared()?.as_ref()).map(str::to_owned) else {
            return Ok(());
        };
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(());
        }
        let this = self.clone();
        let cleanup_self = self.clone();
        let cleanup_id = id.clone();
        let running = self.running.clone();
        let cleanup = crate::supervision::on_drop(move || {
            running.store(false, Ordering::Release);
            let next_order_waiting = cleanup_self
                .store
                .read_shared()
                .ok()
                .and_then(|data| active(&data).map(str::to_owned))
                .is_some_and(|act| act != cleanup_id);
            if next_order_waiting {
                cleanup_self.wake.notify_one();
            }
        });
        let _ = self.tasks.spawn(async move {
            let _cleanup = cleanup;
            if let Err(error) = this.run(&id).await {
                if let Err(write_error) = this.finish(
                    &id,
                    "needs_confirmation",
                    &crate::security::safe_error(&error.detail, 300),
                ) {
                    tracing::warn!(
                        category = "priority_orders",
                        job_id = %id,
                        status = write_error.status.as_u16(),
                        reason = %crate::security::safe_error(&write_error.detail, 200),
                        "priority_order_error_persist_failed"
                    );
                }
            }
        });
        Ok(())
    }
}

#[cfg(test)]
mod view_tests {
    use super::*;

    #[tokio::test]
    async fn view_selects_latest_task_per_platform_and_retains_deleted_platform_history() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Arc::new(
            crate::settings::Settings::from_env(&std::collections::BTreeMap::from([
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
        sqlx::query("INSERT INTO accounts (id,name,platform,type,priority,status,schedulable) VALUES (987101,'oa-1','view-openai','oauth',0,'active',true),(987102,'gr-1','view-grok','oauth',0,'active',true)")
            .execute(&db.pool)
            .await
            .unwrap();
        let oauth = crate::oauth_state::OAuthState::new(settings.usage_path.clone());
        let queries = crate::queries::Queries {
            db: db.clone(),
            oauth,
        };
        let upstream = crate::upstream::Upstream::new(settings.clone()).unwrap();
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
        struct NoopBackend;
        impl crate::operations::Backend for NoopBackend {
            fn mark(&self, _id: i64) -> Result<Value> {
                Ok(json!({"version": "0".repeat(64)}))
            }
            fn dispatch<'a>(
                &'a self,
                _row: &'a Value,
                _job: &'a Value,
                _key: &'a str,
            ) -> futures_util::future::BoxFuture<'a, Result<Value>> {
                Box::pin(async { Ok(json!({})) })
            }
            fn model_get(&self, _id: &str) -> Result<Value> {
                Err(Error::new(404, "absent"))
            }
            fn model_jobs(&self) -> Result<Vec<Value>> {
                Ok(Vec::new())
            }
            fn model_cancel<'a>(
                &'a self,
                _id: &'a str,
            ) -> futures_util::future::BoxFuture<'a, Result<Value>> {
                Box::pin(async { Err(Error::new(404, "absent")) })
            }
            fn test_config(&self) -> Result<(String, usize)> {
                Ok(("gpt-5.4".into(), 1))
            }
        }
        let ops = Operations::new(
            actions.clone(),
            Arc::new(NoopBackend),
            Arc::new(tokio::sync::Semaphore::new(1)),
        )
        .unwrap();
        let orders = PriorityOrders::new(actions, ops);

        let v0 = orders.view().await.unwrap();
        let grok_ver = v0["platforms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["platform"] == "view-grok")
            .unwrap()["version"]
            .as_str()
            .unwrap()
            .to_owned();
        let grok_job = orders
            .submit_validated(&json!({
                "platform": "view-grok",
                "ordered_account_ids": [987102],
                "expected_version": grok_ver,
                "request_id": "fixture-view-grok-req-0001",
                "client_id": "fixture-view-client-0001",
            }))
            .await
            .unwrap();
        let retired_id = grok_job["id"].as_str().unwrap().to_owned();
        orders.cancel(&retired_id).unwrap();
        orders.run(&retired_id).await.unwrap();
        sqlx::query("DELETE FROM accounts WHERE id=987102")
            .execute(&db.pool)
            .await
            .unwrap();

        let oa_ver1 = orders.view().await.unwrap()["platforms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["platform"] == "view-openai")
            .unwrap()["version"]
            .as_str()
            .unwrap()
            .to_owned();
        let oa_job1 = orders
            .submit_validated(&json!({
                "platform": "view-openai",
                "ordered_account_ids": [987101],
                "expected_version": oa_ver1,
                "request_id": "fixture-view-openai-req-0001",
                "client_id": "fixture-view-client-0001",
            }))
            .await
            .unwrap();
        let old_id = oa_job1["id"].as_str().unwrap().to_owned();
        orders.cancel(&old_id).unwrap();
        orders.run(&old_id).await.unwrap();
        let oa_ver2 = orders.view().await.unwrap()["platforms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["platform"] == "view-openai")
            .unwrap()["version"]
            .as_str()
            .unwrap()
            .to_owned();
        let oa_job2 = orders
            .submit_validated(&json!({
                "platform": "view-openai",
                "ordered_account_ids": [987101],
                "expected_version": oa_ver2,
                "request_id": "fixture-view-openai-req-0002",
                "client_id": "fixture-view-client-0001",
            }))
            .await
            .unwrap();
        let new_id = oa_job2["id"].as_str().unwrap().to_owned();

        let view = orders.view().await.unwrap();
        let platforms = view["platforms"].as_array().unwrap();
        let grok = platforms
            .iter()
            .find(|p| p["platform"] == "view-grok")
            .unwrap();
        assert_eq!(grok["items"], json!([]));
        assert_eq!(grok["last_task"]["id"], retired_id);
        let openai = platforms
            .iter()
            .find(|p| p["platform"] == "view-openai")
            .unwrap();
        assert_eq!(openai["items"].as_array().unwrap().len(), 1);
        assert_eq!(openai["last_task"]["id"], new_id);
        sqlx::query("DELETE FROM accounts WHERE id=987101")
            .execute(&db.pool)
            .await
            .unwrap();
        db.close().await;
    }
}
