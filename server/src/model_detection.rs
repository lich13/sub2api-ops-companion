use crate::{
    actions::{self, Actions},
    bark::Bark,
    capacity_alerts::{mark_view, CapacityAlerts},
    compat::{datetime, digest, integer, operation_versions, parse_datetime, pick, string, truthy},
    detection_quota,
    error::{Error, Result},
    model_target,
    model_tests::{ModelTests, ACTIVE},
    model_verdict::{is_downgrade, valid_report},
    oauth_monitor::Monitor,
    store::Store,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::sync::Arc;

pub use crate::model_verdict::LEGACY_TARGET as TARGET;
pub fn defaults() -> Value {
    json!({
        "enabled":false, "interval_minutes":15, "model_id":crate::settings::DEFAULT_DETECTION_MODEL, "model_override":null,
        "verdict_mode":"strict", "degraded_model_id":TARGET,
        "generation":0, "next_at":null, "status":"disabled", "reason":"",
        "job_id":null, "hold":false,
        "schedule_mode":"smart", "min_interval_minutes":5,
        "schedule_anchor_at":null, "schedule_idle_paused":false,
        "recent_request_count":null, "frequency_sampled_at":null
    })
}
pub fn version(value: &Value) -> String {
    digest(&pick(
        value,
        &[
            "enabled",
            "interval_minutes",
            "schedule_mode",
            "min_interval_minutes",
            "model_id",
            "model_override",
            "verdict_mode",
            "degraded_model_id",
            "generation",
        ],
    ))
}
fn validate(value: &Value) -> Result<()> {
    if value["version"] != 1 || !value["consumed"].is_object() || !value["accounts"].is_object() {
        return Err(Error::new(503, "模型检测状态无效"));
    }
    for control in value["accounts"].as_object().unwrap().values() {
        crate::model_verdict::validate(control).map_err(|_| Error::new(503, "模型判定设置无效"))?;
        if control["enabled"].as_bool().is_none()
            || control["hold"].as_bool().is_none()
            || control["generation"].as_i64().is_none()
            || !control["interval_minutes"]
                .as_i64()
                .is_some_and(|n| (1..=525600).contains(&n))
            || control
                .get("schedule_mode")
                .is_some_and(|v| v != "fixed" && v != "smart")
            || control
                .get("min_interval_minutes")
                .is_some_and(|v| !v.as_i64().is_some_and(|n| (5..=30).contains(&n)))
            || !crate::account_templates::MODEL_ID.is_match(string(&control["model_id"]))
            || (!control["model_override"].is_null()
                && !crate::account_templates::MODEL_ID.is_match(string(&control["model_override"])))
        {
            return Err(Error::new(503, "模型检测控制状态无效"));
        }
    }
    Ok(())
}
type WaitingSweepCache = std::sync::Mutex<Option<((u64, u64, u64, u64), DateTime<Utc>)>>;
type FrequencySamples = std::sync::Mutex<Option<std::collections::BTreeMap<i64, DateTime<Utc>>>>;
type CandidateRechecks = std::sync::Mutex<std::collections::BTreeMap<i64, DateTime<Utc>>>;

#[derive(Clone)]
pub struct Detection {
    pub actions: Actions,
    pub tests: ModelTests,
    pub monitor: Monitor,
    pub capacity: CapacityAlerts,
    pub bark: Bark,
    pub store: Store,
    pub clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    pub(crate) tick_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) notice_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) frequency_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) frequency_samples: Arc<FrequencySamples>,
    pub(crate) candidate_rechecks: Arc<CandidateRechecks>,
    pub(crate) waiting_sweep_cache: Arc<WaitingSweepCache>,
}
impl Detection {
    pub fn new(
        actions: Actions,
        tests: ModelTests,
        monitor: Monitor,
        capacity: CapacityAlerts,
        bark: Bark,
    ) -> Self {
        let store = Store::new(
            actions
                .settings
                .data_dir()
                .join("model-detection-state.json"),
            json!({"version":1,"accounts":{},"consumed":{}}),
            validate,
        );
        Self {
            actions,
            tests,
            monitor,
            capacity,
            bark,
            store,
            clock: Arc::new(Utc::now),
            tick_lock: Arc::new(tokio::sync::Mutex::new(())),
            notice_lock: Arc::new(tokio::sync::Mutex::new(())),
            frequency_lock: Arc::new(tokio::sync::Mutex::new(())),
            frequency_samples: Arc::new(std::sync::Mutex::new(None)),
            candidate_rechecks: Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
            waiting_sweep_cache: Arc::new(std::sync::Mutex::new(None)),
        }
    }
    pub fn model_id(&self) -> Result<String> {
        crate::settings::detection_model(
            &self.monitor.config.current()?["model_detection_model_id"],
        )
    }
    pub(crate) fn effective_model(&self, value: &Value, row: &Value) -> Result<String> {
        match value["model_override"].as_str() {
            Some(model) => Ok(model.to_owned()),
            None if row["platform"] == "openai" => self.model_id(),
            None => Ok(String::new()),
        }
    }
    fn effective_version(value: &Value, model: &str) -> String {
        let mut effective = value.clone();
        crate::model_verdict::copy(value, &mut effective);
        effective["model_id"] = model.into();
        effective
            .as_object_mut()
            .unwrap()
            .entry("schedule_mode")
            .or_insert(json!("smart"));
        effective
            .as_object_mut()
            .unwrap()
            .entry("min_interval_minutes")
            .or_insert(json!(5));
        version(&effective)
    }
    pub fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }
    pub fn control(&self, id: i64) -> Result<Value> {
        let mut value = self.store.read_shared()?["accounts"]
            .get(id.to_string())
            .cloned()
            .unwrap_or_else(defaults);
        value
            .as_object_mut()
            .unwrap()
            .entry("schedule_mode")
            .or_insert(json!("smart"));
        value
            .as_object_mut()
            .unwrap()
            .entry("min_interval_minutes")
            .or_insert(json!(5));
        Ok(value)
    }
    pub fn mark(&self, id: i64) -> Result<Value> {
        Ok(mark_view(
            id,
            &self.capacity.store.shared_snapshot()?["marks"][id.to_string()],
        ))
    }
    pub fn held(&self, id: i64) -> bool {
        self.control(id).map(|v| v["hold"] == true).unwrap_or(true)
    }
    pub(crate) fn recovery_held(&self, id: i64) -> bool {
        self.held(id) || self.mark(id).map(|v| v["marked"] == true).unwrap_or(true)
    }
    pub(crate) fn credit_control_version(&self, id: i64) -> Result<Value> {
        Ok(digest(&json!([
            self.control(id)?["generation"],
            self.mark(id)?["version"]
        ]))
        .into())
    }
    pub fn update(&self, id: i64, changes: Value) -> Result<Value> {
        let updated = self.store.transaction(|data| {
            let value = data["accounts"]
                .as_object_mut()
                .unwrap()
                .entry(id.to_string())
                .or_insert_with(defaults);
            value
                .as_object_mut()
                .unwrap()
                .extend(changes.as_object().cloned().ok_or_else(Error::invalid)?);
            Ok(value.clone())
        })?;
        if let Some(raw_sampled) = changes.get("frequency_sampled_at") {
            if let Some(samples) = self
                .frequency_samples
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
            {
                if let Some(ts) = parse_datetime(raw_sampled) {
                    samples.insert(id, ts);
                } else {
                    samples.remove(&id);
                }
            }
        }
        if let Some(raw_recheck) = changes.get("candidate_recheck_at") {
            let mut rechecks = self
                .candidate_rechecks
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(ts) = parse_datetime(raw_recheck) {
                rechecks.insert(id, ts);
            } else {
                rechecks.remove(&id);
            }
        }
        Ok(updated)
    }
    pub(crate) fn candidate_recheck_at(&self, id: i64, value: &Value) -> Option<DateTime<Utc>> {
        self.candidate_rechecks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .copied()
            .or_else(|| parse_datetime(&value["candidate_recheck_at"]))
    }
    pub(crate) async fn bank_ready(&self, use_lm: bool, control: &Value) -> Result<bool> {
        if use_lm {
            Ok(self
                .tests
                .lm_bank
                .load(self.tests.lm_bank.revision()?)
                .await
                .is_ok_and(|bank| {
                    !crate::model_verdict::relaxed(control)
                        || crate::model_verdict::lm_contains(&bank, control)
                }))
        } else {
            let compiled = self.tests.bank.compiled();
            Ok(if crate::model_verdict::relaxed(control) {
                compiled.contains_policy(control)
            } else {
                compiled.contains_exact(TARGET)
            })
        }
    }
    pub fn audit(&self, event: &str, value: Value) {
        self.actions.audit(event, value);
    }
    pub async fn view(&self, id: i64) -> Result<Value> {
        let row = model_target::account(&self.actions, id).await?;
        self.view_account(&row)
    }
    fn view_account(&self, row: &Value) -> Result<Value> {
        let data = self.store.read_shared()?;
        let config = self.monitor.config.current()?;
        let sampled = self.frequency_sampled_map(&data);
        Self::project_account(row, &data, &config, &sampled)
    }
    pub(crate) fn project_account(
        row: &Value,
        data: &Value,
        config: &Value,
        sampled: &std::collections::BTreeMap<i64, DateTime<Utc>>,
    ) -> Result<Value> {
        let id = integer(&row["id"]).ok_or_else(Error::invalid)?;
        let mut value = data["accounts"]
            .get(id.to_string())
            .cloned()
            .unwrap_or_else(defaults);
        if let Some(sampled_at) = sampled.get(&id) {
            value["frequency_sampled_at"] = datetime(*sampled_at).into();
        }
        value
            .as_object_mut()
            .unwrap()
            .entry("schedule_mode")
            .or_insert(json!("smart"));
        value
            .as_object_mut()
            .unwrap()
            .entry("min_interval_minutes")
            .or_insert(json!(5));
        let global_model = if row["platform"] == "openai" {
            crate::settings::detection_model(&config["model_detection_model_id"])?
        } else {
            String::new()
        };
        let model = value["model_override"]
            .as_str()
            .unwrap_or(&global_model)
            .to_owned();
        value["version"] = Self::effective_version(&value, &model).into();
        value["model_id"] = model.into();
        value["model_source"] =
            if row["platform"] != "openai" || value["model_override"].is_string() {
                "account"
            } else {
                "global"
            }
            .into();
        value["model_override"] = value["model_override"].clone();
        value["global_model_id"] = global_model.into();
        let policy = value.clone();
        crate::model_verdict::copy(&policy, &mut value);
        value["account_id"] = id.into();
        let platform = &config["model_detection_platforms"][string(&row["platform"])];
        value["engine"] = platform["engine"].clone();
        value["sample_count"] = if platform["engine"] == crate::lm_detector::ENGINE {
            platform["sample_count"].clone()
        } else {
            json!(3)
        };
        value["last_automatic_started_at"] =
            data["automatic_starts"][id.to_string()]["started_at"].clone();
        value["next_allowed_at"] = Self::next_allowed_in(data, id)?;
        value["recent_request_count"] = value["recent_request_count"].clone();
        value["effective_interval_minutes"] =
            crate::detection_schedule::effective_interval(&value).into();
        value["disposition_notification"] =
            data["disposition_notifications"][string(&value["disposition"]["job_id"])].clone();
        value["recovery_notification"] =
            data["disposition_notifications"][string(&value["recheck_recovery"]["job_id"])].clone();
        Ok(value)
    }
    pub fn human_control(&self, id: i64, release: bool) -> Result<()> {
        self.store.transaction(|data| {
            let value = data["accounts"]
                .as_object_mut()
                .unwrap()
                .entry(id.to_string())
                .or_insert_with(defaults);
            value["generation"] = json!(integer(&value["generation"]).unwrap_or(0) + 1);
            value.as_object_mut().unwrap().extend(
                json!({
                    "pending_request_id": null,
                    "status": "paused",
                    "reason": "人工操作后重新核对",
                    "next_at": null,
                })
                .as_object()
                .unwrap()
                .clone(),
            );
            if release {
                value["hold"] = false.into();
                if truthy(&value["disposition"]) {
                    value["disposition"]["status"] = "overridden".into();
                    value["disposition"]["reason"] = "人工操作已优先处理".into();
                }
            }
            Ok(())
        })
    }
    pub async fn save_validated(&self, id: i64, request: &Value) -> Result<Value> {
        let row = model_target::account(&self.actions, id).await?;
        if request.get("model_override").is_some() && row["type"] != "apikey" {
            return Err(Error::new(422, "仅 API Key 账号可单独指定检测模型"));
        }
        let current = self.control(id)?;
        let mut candidate = current.clone();
        for field in [
            "schedule_mode",
            "min_interval_minutes",
            "verdict_mode",
            "degraded_model_id",
        ] {
            if let Some(value) = request.get(field) {
                candidate[field] = value.clone();
            }
        }
        if !request.get("enabled").is_some_and(Value::is_boolean) {
            let _config = self.monitor.config.lock.lock().await;
            let _guard = self.actions.locks.control(id).await;
            self.store.transaction(|data| {
                let value = data["accounts"]
                    .as_object_mut()
                    .unwrap()
                    .entry(id.to_string())
                    .or_insert_with(defaults);
                if Self::effective_version(value, &self.effective_model(value, &row)?)
                    != request["expected_version"]
                {
                    return Err(Error::new(409, "检测设置已变化，请重新读取"));
                }
                if crate::model_verdict::relaxed(value) != crate::model_verdict::relaxed(&candidate)
                    || crate::model_verdict::target(value)
                        != crate::model_verdict::target(&candidate)
                {
                    crate::model_verdict::copy(&candidate, value);
                    value["generation"] = json!(integer(&value["generation"]).unwrap_or(0) + 1);
                    value["pending_request_id"] = Value::Null;
                }
                Ok(())
            })?;
            return self.view_account(&row);
        }
        if let Some(model) = request.get("model_override") {
            candidate["model_override"] = model.clone();
        }
        let model = self.effective_model(&candidate, &row)?;
        if request["enabled"] == true && model.is_empty() {
            return Err(Error::new(422, "请先选择该账号的检测模型"));
        }
        let allowed = if request["enabled"] == true {
            self.actions.model_allowed(&row, &model).await
        } else {
            Ok(true)
        };
        let _config = self.monitor.config.lock.lock().await;
        if !allowed? {
            return Err(Error::new(422, "所选模型不在当前账号上游模型目录中"));
        }
        let _guard = self.actions.locks.control(id).await;
        self.store.transaction(|data| {
            let value = data["accounts"]
                .as_object_mut()
                .unwrap()
                .entry(id.to_string())
                .or_insert_with(defaults);
            if Self::effective_version(value, &self.effective_model(value, &row)?)
                != request["expected_version"]
            {
                return Err(Error::new(409, "检测设置已变化，请重新读取"));
            }
            value["generation"] = json!(integer(&value["generation"]).unwrap_or(0) + 1);
            let enabled = request["enabled"] == true;
            let smart = crate::detection_schedule::smart(&candidate);
            let next_at = if enabled && !smart {
                json!(datetime(
                    self.now() + Duration::minutes(integer(&request["interval_minutes"]).unwrap())
                ))
            } else {
                Value::Null
            };
            let changes = json!({
                "enabled": request["enabled"],
                "interval_minutes": request["interval_minutes"],
                "schedule_mode": candidate["schedule_mode"],
                "min_interval_minutes": candidate["min_interval_minutes"],
                "schedule_anchor_at": datetime(if value["enabled"] == true || truthy(&value["last_result"]) { parse_datetime(&value["schedule_anchor_at"]).or_else(|| parse_datetime(&value["last_result"]["completed_at"])).unwrap_or_else(|| self.now()) } else { self.now() }),
                "schedule_idle_paused": if crate::detection_schedule::smart(&candidate) { value["schedule_idle_paused"].clone() } else { json!(false) },
                "model_override": candidate["model_override"],
                "pending_request_id": null,
                "candidate_blocked": false,
                "candidate_recheck_at": null,
                "status": if enabled { "waiting" } else { "disabled" },
                "reason": "",
                "next_at": next_at,
            });
            value
                .as_object_mut()
                .unwrap()
                .extend(changes.as_object().unwrap().clone());
            crate::model_verdict::copy(&candidate, value);
            Ok(())
        })?;
        self.candidate_rechecks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        if crate::detection_schedule::smart(&candidate) && request["enabled"] == true {
            self.refresh_call_frequency().await?;
            self.update_smart_schedule(id, &self.control(id)?)?;
        }
        self.view_account(&row)
    }
    pub async fn reason(&self, row: &Value, mark: &Value, recheck: bool) -> Result<String> {
        if !model_target::supported(row) || truthy(&row["deleted_at"]) {
            return Ok("账号已删除或不支持检测".into());
        }
        let id = integer(&row["id"]).ok_or_else(Error::invalid)?;
        if recheck && (self.control(id)?["enabled"] != true || mark["marked"] != true) {
            return Ok("定时复查设置或降智标记已变化".into());
        }
        if mark["marked"] == true && !recheck {
            return Ok("已标记降智".into());
        }
        if row["status"] != "active" {
            return Ok("账号停用或认证异常".into());
        }
        if row["schedulable"] != true {
            return Ok("调度已关闭".into());
        }
        let state = self.monitor.shared_state()?;
        let result = &state["oauth_results"][id.to_string()];
        if row["type"] == "oauth" {
            let auth = &state["scheduler"][id.to_string()]["quota_query"]["auth_fingerprint"];
            if truthy(auth) {
                let identity = if row.get("credentials").is_some() {
                    row.clone()
                } else {
                    self.monitor.row(id).await?
                };
                if auth == &json!(crate::oauth_admission::credential_fingerprint(&identity)) {
                    return Ok("认证异常，等待凭据更新".into());
                }
            }
        }
        Ok(detection_quota::reason(row, self.now(), result).into())
    }
    pub async fn guard(&self, job: &Value) -> Result<Value> {
        self.guard_row(job, None).await
    }
    pub(crate) async fn guard_row(&self, job: &Value, row: Option<Value>) -> Result<Value> {
        let id = integer(&job["account_id"]).ok_or_else(Error::invalid)?;
        let row = match row {
            Some(row) => row,
            None => crate::model_target::account(&self.actions, id).await?,
        };
        let value = self.control(id)?;
        let mark = self.mark(id)?;
        if value["generation"] != job["detection_generation"]
            || mark["version"] != job["detection_mark_version"]
        {
            return Err(Error::new(409, "检测已被新的人工操作替代"));
        }
        self.check_smart_dispatch(job).await?;
        let context = &job["recovery_context"];
        let recheck = job["degradation_recheck"] == true;
        if recheck && self.recheck_target_changed(&row, &value, job) {
            return Err(Error::new(409, "复查目标或调度状态已变化"));
        }
        let reason = if truthy(context) {
            self.recovery_reason(
                &row,
                context,
                truthy(&context["consume"]) && !truthy(&job["attempts"]),
                None,
            )
            .await?
        } else {
            self.reason(&row, &mark, recheck).await?
        };
        if !reason.is_empty() {
            return Err(Error::new(409, reason));
        }
        Ok(row)
    }
    pub fn clue_status(
        &self,
        causes: &[String],
        status: &str,
        reason: &str,
        job: Option<&str>,
    ) -> Result<()> {
        let clues = causes
            .iter()
            .filter(|cause| cause.starts_with("error:") || cause.starts_with("slow:"))
            .collect::<Vec<_>>();
        if clues.is_empty() {
            return Ok(());
        }
        if status == "ignored" {
            let snap = self.capacity.store.shared_snapshot()?;
            let now = self.now();
            let all_recent = clues.iter().all(|key| {
                let existing = &snap["detection_clues"][key.as_str()];
                existing["status"] == "ignored"
                    && existing["reason"] == reason
                    && existing["job_id"].as_str() == job
                    && parse_datetime(&existing["updated_at"])
                        .is_some_and(|t| now - t < Duration::seconds(30))
            });
            if all_recent {
                return Ok(());
            }
        }
        self.capacity.store.transaction(|data| {
            for field in ["detection_clues", "notifications"] {
                if !data[field].is_object() {
                    data[field] = json!({});
                }
            }
            for key in &clues {
                let record = json!({
                    "status": status,
                    "reason": reason,
                    "job_id": job,
                    "updated_at": datetime(self.now()),
                });
                let clues_map = data["detection_clues"].as_object_mut().unwrap();
                clues_map.shift_remove(key.as_str());
                clues_map.insert((*key).clone(), record.clone());
                if let Some(key) = key.strip_prefix("error:") {
                    data["notifications"][key] = record;
                }
            }
            let clues_map = data["detection_clues"].as_object_mut().unwrap();
            if clues_map.len() > 10000 {
                let mut drop_count = clues_map.len() - 10000;
                clues_map.retain(|_, _| {
                    if drop_count > 0 {
                        drop_count -= 1;
                        false
                    } else {
                        true
                    }
                });
            }
            Ok(())
        })?;

        self.audit(
            "model_detection_clue",
            json!({"triggers":clues,"result":status,"reason":reason,"job_id":job}),
        );
        Ok(())
    }
    pub async fn trigger(&self, id: i64, causes: &[String]) -> Result<Value> {
        let value = self.control(id)?;
        if let Some(request) = value["pending_request_id"]
            .as_str()
            .filter(|v| !v.is_empty())
        {
            let jobs = self.tests.shared_data()?;
            if let Some(job_id) = jobs["requests"][request].as_str() {
                let job = self.tests.get(job_id)?;
                if job["account_id"] != id || job["automatic"] != true {
                    return Err(Error::new(503, "自动检测幂等状态无效"));
                }
                self.update(id, json!({"job_id":job["id"],"pending_request_id":null,"status":job["status"],"reason":job["error"]}))?;
                return Ok(job);
            }
        }
        if let Some(job) = value["job_id"]
            .as_str()
            .and_then(|id| self.tests.get(id).ok())
            .filter(|job| ACTIVE.contains(&string(&job["status"])))
        {
            self.clue_status(causes, "ignored", "已有检测排队或运行", None)?;
            return Ok(job);
        }
        let latest = self.tests.latest(id)?;
        if ACTIVE.contains(&string(&latest["status"])) {
            self.clue_status(causes, "ignored", "已有模型测试排队或运行", None)?;
            return Ok(latest);
        }
        if let Some(allowed) =
            parse_datetime(&self.next_allowed_at(id)?).filter(|at| *at > self.now())
        {
            if causes.iter().any(|v| v == "scheduled") {
                self.update(
                    id,
                    json!({
                        "status":"waiting", "next_at":datetime(allowed), "reason":"等待自动检测冷却"
                    }),
                )?;
            }
            self.audit(
                "model_detection_cooldown",
                json!({
                    "account_id":id, "triggers":causes,
                    "result":if causes.iter().any(|v|v=="scheduled") {"deferred"}else {"ignored"}
                }),
            );
            self.clue_status(causes, "ignored", "五分钟冷却中", None)?;
            return Ok(Value::Null);
        }
        if causes.len() == 1 && causes[0] == "scheduled" && crate::detection_schedule::smart(&value)
        {
            self.refresh_call_frequency().await?;
            let value = self.control(id)?;
            let due = self.update_smart_schedule(id, &value)?;
            if due.is_none_or(|at| at > self.now()) {
                return Ok(Value::Null);
            }
        }
        let row = self.actions.account(id, None).await?;
        if row["platform"] != "openai" && causes != ["scheduled"] {
            return Ok(Value::Null);
        }
        let mark = self.mark(id)?;
        let recheck = causes.iter().any(|v| v == "scheduled")
            && value["enabled"] == true
            && mark["marked"] == true;
        let reason = self.reason(&row, &mark, recheck).await?;
        if !reason.is_empty() {
            self.update(
                id,
                json!({"status":"paused","reason":reason,"next_at":null}),
            )?;
            self.clue_status(causes, "ignored", &reason, None)?;
            return Ok(Value::Null);
        }
        let request = value["pending_request_id"]
            .as_str()
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
        let model = self.effective_model(&value, &row)?;
        let allowed = self.actions.model_allowed(&row, &model).await?;
        let platform = self.monitor.config.current()?["model_detection_platforms"]
            [string(&row["platform"])]
        .clone();
        let lm = causes == ["scheduled"] && platform["engine"] == crate::lm_detector::ENGINE;
        let engine = if lm {
            crate::lm_detector::ENGINE
        } else {
            "modeltrace"
        };
        let count = if lm {
            platform["sample_count"].clone()
        } else {
            json!(3)
        };
        let ready = self.bank_ready(lm, &value).await?;
        if !allowed || !ready {
            let reason = if !allowed {
                "所选模型不在当前账号上游模型目录中"
            } else {
                "当前指纹库缺少降智判定模型"
            };
            self.update(
                id,
                json!({
                    "status":"paused", "reason":reason, "next_at":null, "candidate_blocked":true,
                    "candidate_recheck_at":datetime(self.now()+Duration::minutes(1))
                }),
            )?;
            self.clue_status(causes, "failed", reason, None)?;
            return Ok(Value::Null);
        }
        self.update(
            id,
            json!({
                "pending_request_id": request,
                "candidate_blocked": false,
                "candidate_recheck_at": null,
                "triggers": causes,
                "status": "queued",
                "reason": "等待检测",
                "next_at": null,
            }),
        )?;

        let job = self
            .tests
            .start(
                id,
                &json!({
                    "model_id": model,
                    "expected_operation_version": operation_versions(&row)["model_test"],
                    "request_id": request,
                    "concurrency": 1, "engine":engine, "sample_count":count,
                }),
                Some(&json!({
                        "detection_generation": value["generation"],
                        "detection_mark_version": mark["version"],
                        "triggers": causes,
                        "degradation_recheck": recheck,
                        "recheck_account_version": if recheck { operation_versions(&row)["model_test"].clone()} else { Value::Null},
                        "recheck_schedulable": if recheck { row["schedulable"].clone()} else { Value::Null},
                    })),
            )
            .await?;

        self.store.transaction(|data| {
            let current = data["accounts"]
                .as_object_mut()
                .unwrap()
                .entry(id.to_string())
                .or_insert_with(defaults);
            current["job_id"] = job["id"].clone();
            if current["pending_request_id"] == request {
                current["pending_request_id"] = Value::Null;
                if current["status"] == "queued" {
                    current["status"] = job["status"].clone();
                    current["reason"] = job["error"].clone();
                }
            }
            Ok(())
        })?;
        self.clue_status(causes, "testing", "", job["id"].as_str())?;
        Ok(job)
    }
    pub async fn verdict(&self, job: &Value, report: &Value) -> Result<Value> {
        // The runner supplies either the independent first group or the final aggregate.
        let degraded = if crate::model_verdict::uses_unified_classify(job) {
            crate::model_verdict::classify(job)["outcome"] == "degraded"
        } else {
            valid_report(report)
                && is_downgrade(
                    string(&job["requested_model"]),
                    string(&report["prediction"]),
                )
        };
        if !degraded {
            return Ok(Value::Null);
        }
        let id = integer(&job["account_id"]).ok_or_else(Error::invalid)?;
        let _control = self.actions.locks.control(id).await;
        let row = self.guard(job).await?;
        if job["degradation_recheck"] == true {
            return Ok(
                json!({"kind":"recheck","status":"still_degraded","mark_cleared":false,"reason":"仍符合降智特征","basis":job["disposition_basis"].as_str().unwrap_or("first_group")}),
            );
        }
        let value = self.control(id)?;
        let mark = self.mark(id)?;
        let mut disposition = json!({
            "status": "pending",
            "basis": job["disposition_basis"].as_str().unwrap_or("first_group"),
            "group_indexes": job["classification"]["group_indexes"],
            "engine": job["engine"],
            "sample_count": job["planned_groups"],
            "group_predictions": job["groups"].as_array().into_iter().flatten().filter(|g|job["classification"]["group_indexes"].as_array().is_some_and(|ids|ids.contains(&g["index"]))).map(|g|json!({"index":g["index"],"prediction":g["report"]["prediction_name"]})).collect::<Vec<_>>(),
            "job_id": job["id"],
            "generation": value["generation"],
            "mark_version": mark["version"],
            "marked": false,
            "schedule_verified": false,
            "created_at": datetime(self.now()),
            "model_id": job["requested_model"],
            "prediction": report["prediction"],
            "probability": report["probability"],
            "triggers": job["triggers"],
        });

        if job["recovery_context"]["kind"] == "credit" {
            disposition["credit_episode"] = job["recovery_context"]["fingerprint"].clone();
            let task = self.monitor.credits.state(id)?;
            if truthy(&task["policy_version"]) {
                self.monitor
                    .credits
                    .save(id, &task, json!({"degradation_pending":job["id"]}))?;
            }
        }
        self.finish_disposition_locked(id, &row, disposition).await
    }
    pub async fn finish_disposition(&self, id: i64) -> Result<Value> {
        let _control = self.actions.locks.control(id).await;
        let disposition = self.control(id)?["disposition"].clone();
        if disposition["status"] != "pending" {
            return Ok(disposition);
        }
        let row = crate::model_target::account(&self.actions, id).await?;
        self.finish_disposition_locked(id, &row, disposition).await
    }
    async fn finish_disposition_locked(&self, id: i64, row: &Value, mut d: Value) -> Result<Value> {
        let value = self.control(id)?;
        if d["generation"] != value["generation"] {
            d["status"] = "overridden".into();
            d["reason"] = "人工操作已变化".into();
            self.update(id, json!({"disposition":d}))?;
            return Ok(d);
        }
        if !model_target::supported(row) {
            d["status"] = "needs_confirmation".into();
            d["reason"] = "账号资格已变化".into();
            self.update(id, json!({"disposition":d}))?;
            return Ok(d);
        }
        if d["marked"] != true {
            let current = self.mark(id)?;
            if current["version"] != d["mark_version"] {
                d["status"] = "needs_confirmation".into();
                d["reason"] = "降智标记已变化".into();
                self.update(id, json!({"disposition":d}))?;
                return Ok(d);
            }
            if current["marked"] != true {
                self.capacity.store.set_mark(
                    id,
                    true,
                    string(&current["version"]),
                    self.now(),
                    d["job_id"].as_str(),
                )?;
            }
            d["marked"] = true.into();
        }
        if row["type"] == "oauth" && d["recovery_revoked"] != true {
            let state = self.monitor.shared_state()?;
            let control = &state["scheduler"][id.to_string()]["manual_control"];
            if control["enabled"] != false || control["origin"] != "model_detection" {
                self.monitor
                    .store
                    .manual_control(row, false, self.now(), "model_detection")?;
            }
            d["recovery_revoked"] = true.into();
        }
        if row["schedulable"] == false {
            d["status"] = "completed".into();
            d["schedule_verified"] = true.into();
            d["reason"] = "".into();
        } else {
            let key = self.monitor.store.admin_token()?;
            if key.is_empty() {
                d["status"] = "needs_confirmation".into();
                d["reason"] = "管理员授权不可用".into();
            } else {
                let _ = actions::set_schedulable(&self.actions, id, false, &key, 3).await;
                let live = match self.actions.account(id, None).await {
                    Ok(row) => row,
                    Err(error) => {
                        d["status"] = "pending".into();
                        d["reason"] = "停调度待核对".into();
                        self.commit_disposition(id, &d, row).await?;
                        return Err(error);
                    }
                };
                if live["schedulable"] == false {
                    d["status"] = "completed".into();
                    d["schedule_verified"] = true.into();
                    d["reason"] = "".into();
                } else {
                    d["status"] = "pending".into();
                    d["reason"] = "停调度待核对".into();
                }
            }
        }
        self.commit_disposition(id, &d, row).await?;
        self.audit(
            "model_detection_disposition",
            json!({
                "account_id": id,
                "job_id": d["job_id"],
                "marked": d["marked"],
                "schedule_verified": d["schedule_verified"],
                "status": d["status"],
            }),
        );

        Ok(d)
    }
}
pub fn detection_request(payload: &Value) -> Result<Value> {
    let body: sub2ops_protocol::messages::DetectionUpdateBody =
        serde::Deserialize::deserialize(payload).map_err(|_| Error::invalid())?;
    if body.expected_version.chars().count() != 64
        || payload.get("enabled").is_some_and(Value::is_null)
    {
        return Err(Error::invalid());
    }
    let mut value = payload.clone();
    if let Some(model) = value.get_mut("degraded_model_id") {
        *model = crate::model_verdict::normalize(model.as_str().ok_or_else(Error::invalid)?).into();
    }
    crate::model_verdict::validate(&value)?;
    if value.get("enabled").is_none() {
        if !["verdict_mode", "degraded_model_id"]
            .iter()
            .any(|key| value.get(*key).is_some())
            || value.as_object().is_some_and(|fields| {
                fields.keys().any(|key| {
                    !["expected_version", "verdict_mode", "degraded_model_id"]
                        .contains(&key.as_str())
                })
            })
        {
            return Err(Error::invalid());
        }
        return Ok(value);
    }
    if value
        .get("schedule_mode")
        .is_some_and(|v| v != "fixed" && v != "smart")
        || value
            .get("min_interval_minutes")
            .is_some_and(|v| !v.as_i64().is_some_and(|n| (5..=30).contains(&n)))
    {
        return Err(Error::invalid());
    }
    if let Some(model) = value.get_mut("model_override") {
        if !model.is_null() {
            let normalized = model.as_str().map(str::trim).ok_or_else(Error::invalid)?;
            if !crate::account_templates::MODEL_ID.is_match(normalized) {
                return Err(Error::invalid());
            }
            *model = normalized.into();
        }
    }
    if value
        .as_object_mut()
        .unwrap()
        .shift_remove("model_id")
        .is_some()
    {
        eprintln!("model_detection_diagnostic level=debug reason=legacy_model_ignored");
    }
    if value.get("interval_minutes").is_none() {
        value["interval_minutes"] = 15.into();
    }
    if !value["interval_minutes"]
        .as_i64()
        .is_some_and(|v| (1..=525600).contains(&v))
    {
        return Err(Error::invalid());
    }
    Ok(value)
}
