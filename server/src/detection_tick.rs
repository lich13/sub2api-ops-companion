use crate::{
    compat::{datetime, integer, parse_datetime, pick, string, truthy},
    degradation_rechecks,
    error::{Error, Result},
    model_detection::Detection,
    model_tests::ACTIVE,
    model_verdict::{is_downgrade, uses_unified_classify, valid_report},
    security::safe_error,
};
use chrono::Duration;
use serde_json::{json, Value};

impl Detection {
    pub fn idle_schedule_delay(
        &self,
        default_interval: std::time::Duration,
        real_wall_clock: bool,
    ) -> Option<std::time::Duration> {
        if !real_wall_clock {
            return Some(default_interval);
        }
        let Ok(alerts) = self.capacity.store.shared_snapshot() else {
            return Some(default_interval);
        };
        if alerts["detection_events"]
            .as_object()
            .is_some_and(|events| !events.is_empty())
        {
            return Some(default_interval);
        }
        let Ok(tests) = self.tests.shared_data() else {
            return Some(default_interval);
        };
        if tests["jobs"]
            .as_object()
            .into_iter()
            .flatten()
            .any(|(_, job)| ACTIVE.contains(&string(&job["status"])))
        {
            return Some(default_interval);
        }
        let Ok(state) = self.store.read_shared() else {
            return Some(default_interval);
        };
        let accounts = state["accounts"].as_object();
        if accounts.is_none_or(|m| m.is_empty()) {
            return None;
        }
        let now = self.now();
        let sampled = self.frequency_sampled_map(&state);
        let mut earliest: Option<chrono::DateTime<chrono::Utc>> = None;
        for (key, value) in accounts.into_iter().flatten() {
            let status = string(&value["status"]);
            let has_unhandled_job =
                truthy(&value["job_id"]) && value["handled_job"] != value["job_id"];
            if matches!(status, "queued" | "running" | "retrying")
                || value["disposition"]["status"] == "pending"
                || has_unhandled_job
            {
                return Some(default_interval);
            }
            if value["enabled"] != true {
                continue;
            }
            let Some(id) = key.parse::<i64>().ok() else {
                return Some(default_interval);
            };
            let recheck = alerts["marks"][key]["marked"] == true;
            if value["hold"] == true && !(recheck && degradation_rechecks::owns_pause(value)) {
                if status == "paused" && value["next_at"].is_null() {
                    continue;
                }
                return Some(default_interval);
            }
            if value["candidate_blocked"] == true {
                match self.candidate_recheck_at(id, value) {
                    Some(at) if at > now => {
                        earliest = Some(earliest.map_or(at, |prev| prev.min(at)));
                    }
                    _ => return Some(default_interval),
                }
            }
            if let Some(next_at) = parse_datetime(&value["next_at"]) {
                if next_at <= now {
                    return Some(default_interval);
                }
                earliest = Some(earliest.map_or(next_at, |prev| prev.min(next_at)));
            }
            if crate::detection_schedule::smart(value) {
                let mem_sample = sampled.get(&id).copied();
                let disk_sample = parse_datetime(&value["frequency_sampled_at"]);
                let due = match mem_sample.or(disk_sample) {
                    Some(sample) if sample <= now => sample + Duration::minutes(1),
                    _ => return Some(default_interval),
                };
                if due <= now {
                    return Some(default_interval);
                }
                earliest = Some(earliest.map_or(due, |prev| prev.min(due)));
            } else if status != "paused" && parse_datetime(&value["next_at"]).is_none() {
                return Some(default_interval);
            }
        }
        earliest.map(|due| {
            (due - now)
                .to_std()
                .unwrap_or(std::time::Duration::from_millis(50))
                .clamp(
                    std::time::Duration::from_millis(50),
                    std::time::Duration::from_secs(60),
                )
        })
    }

    pub async fn tick(&self) -> Result<()> {
        let Ok(_guard) = self.tick_lock.try_lock() else {
            return Ok(());
        };
        self.refresh_call_frequency().await?;
        let alerts = self.capacity.store.shared_snapshot()?;
        let mut acknowledged = std::collections::BTreeSet::new();
        if alerts["detection_events"]
            .as_object()
            .is_some_and(|events| !events.is_empty())
        {
            let tests = self.tests.shared_data()?;
            for job in tests["jobs"]
                .as_object()
                .unwrap()
                .values()
                .filter(|job| job["automatic"] == true)
            {
                if let Some(id) = integer(&job["account_id"]) {
                    for key in job["triggers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                    {
                        acknowledged.insert((id, key.to_owned()));
                    }
                }
            }
        }
        let mut processed = Vec::new();
        let consumed = self.store.read_shared()?;
        let processed_result: Result<()> = async {
            for (key, event) in alerts["detection_events"].as_object().into_iter().flatten() {
                if consumed["consumed"].get(key).is_none() {
                    let id = integer(&event["account_id"]).ok_or_else(Error::invalid)?;
                    // A persisted job is also the receipt if the process stopped
                    // between enqueueing it and acknowledging this clue.
                    let existing = acknowledged.contains(&(id, key.clone()));
                    if !existing {
                        if let Err(error) = self.trigger(id, std::slice::from_ref(key)).await {
                            if error.status.as_u16() >= 500 {
                                return Err(error);
                            }
                            let reason = safe_error(&error.detail, 200);
                            self.update(id, json!({"status":"paused","reason":reason}))?;
                            self.clue_status(std::slice::from_ref(key), "failed", &reason, None)?;
                        }
                        acknowledged.insert((id, key.clone()));
                    }
                }
                processed.push(key.clone());
            }
            Ok(())
        }
        .await;
        if !processed.is_empty() {
            let now = datetime(self.now());
            self.store.transaction(|data| {
                let consumed = data["consumed"].as_object_mut().unwrap();
                for key in &processed {
                    consumed
                        .entry(key.clone())
                        .or_insert_with(|| now.clone().into());
                }
                if consumed.len() > 10000 {
                    let mut drop_count = consumed.len() - 10000;
                    consumed.retain(|_, _| {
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
            self.capacity.store.transaction(|data| {
                for key in &processed {
                    data["detection_events"]
                        .as_object_mut()
                        .unwrap()
                        .shift_remove(key);
                }
                Ok(())
            })?;
        }
        processed_result?;
        let ids = self.store.read_shared()?["accounts"]
            .as_object()
            .unwrap()
            .keys()
            .map(|key| {
                key.parse::<i64>()
                    .map_err(|_| Error::new(503, "模型检测账号编号无效"))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut waiting = Vec::new();
        for id in ids {
            let result = self.tick_account(id).await;
            if let Ok(Some((value, mark, recheck))) = &result {
                waiting.push((id, value.clone(), mark.clone(), *recheck));
            }
            if let Err(error) = result {
                if error.status.as_u16() >= 500 {
                    return Err(error);
                }
                self.update(id,json!({"status":"paused","reason":safe_error(&error.detail,200),"next_at":null}))?;
            }
        }
        if !waiting.is_empty() {
            let now = self.now();
            let ptrs = self.waiting_state_ptrs()?;
            let full_sweep = self
                .waiting_sweep_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none_or(|(prev_ptrs, prev_at)| {
                    prev_ptrs != ptrs || now >= prev_at + Duration::seconds(30) || now < prev_at
                });
            if !full_sweep {
                let mut due_waiting = Vec::new();
                for item in waiting {
                    if self.waiting_needs_immediate_eval(item.0, &item.1, now)? {
                        due_waiting.push(item);
                    }
                }
                waiting = due_waiting;
            }
            if !waiting.is_empty() {
                let ids = waiting.iter().map(|(id, ..)| *id).collect::<Vec<_>>();
                let rows = self
                    .actions
                    .accounts(&ids)
                    .await?
                    .into_iter()
                    .filter_map(|row| integer(&row["id"]).map(|id| (id, row)))
                    .collect::<std::collections::BTreeMap<_, _>>();
                for (id, value, mark, recheck) in waiting {
                    // A manual control change during the batch read wins this tick.
                    if self.control(id)? != value {
                        continue;
                    }
                    let result = match rows.get(&id) {
                        Some(row) => self.tick_waiting(id, &value, &mark, recheck, row).await,
                        None => Err(Error::new(404, "账号不存在")),
                    };
                    if let Err(error) = result {
                        if error.status.as_u16() >= 500 {
                            return Err(error);
                        }
                        self.update(id,json!({"status":"paused","reason":safe_error(&error.detail,200),"next_at":null}))?;
                    }
                }
            }
            if full_sweep {
                let post_ptrs = self.waiting_state_ptrs()?;
                *self
                    .waiting_sweep_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some((post_ptrs, now));
            }
        }
        Ok(())
    }
    fn waiting_state_ptrs(&self) -> Result<(u64, u64, u64, u64)> {
        Ok((
            self.store.cache_revision()?,
            self.monitor.config.oauth.cache_revision()?,
            self.capacity.store.0.cache_revision()?,
            self.monitor.store.0.cache_revision()?,
        ))
    }
    fn waiting_needs_immediate_eval(
        &self,
        id: i64,
        value: &Value,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool> {
        if value["candidate_blocked"] == true
            && self
                .candidate_recheck_at(id, value)
                .is_none_or(|at| now >= at)
        {
            return Ok(true);
        }
        if crate::detection_schedule::smart(value) {
            let interval = crate::detection_schedule::effective_interval(value);
            if value["schedule_idle_paused"] == true && interval.is_some() {
                return Ok(true);
            }
            let due = self.smart_due(id, value)?;
            if due.is_some_and(|d| now >= d) {
                return Ok(true);
            }
            let expected_status = if due.is_some() { "waiting" } else { "paused" };
            Ok(value["schedule_anchor_at"].is_null()
                || value["status"] != expected_status
                || (due.is_some() && value["next_at"].is_null()))
        } else {
            let due = parse_datetime(&value["next_at"]);
            Ok(due.is_none_or(|d| now >= d) || value["status"] != "waiting")
        }
    }
    async fn guard_disqualified(&self, job: &Value) -> Result<bool> {
        match self.guard(job).await {
            Ok(_) => Ok(false),
            Err(error) if error.status.is_server_error() => Err(error),
            Err(_) => Ok(true),
        }
    }
    async fn tick_account(&self, id: i64) -> Result<Option<(Value, Value, bool)>> {
        let mut value = self.control(id)?;
        if value["disposition"]["status"] == "pending" {
            self.finish_disposition(id).await?;
            value = self.control(id)?;
        }
        let mut job = Value::Null;
        if let Some(job_id) = value["job_id"].as_str().filter(|v| !v.is_empty()) {
            match self.tests.get(job_id) {
                Ok(found) => job = found,
                Err(error) if error.status.as_u16() == 404 => {
                    self.update(id,json!({"job_id":null,"status":if value["enabled"]==true {"waiting"}else {"disabled"},"reason":""}))?;
                    value = self.control(id)?;
                }
                Err(error) => return Err(error),
            }
        }
        if ACTIVE.contains(&string(&job["status"])) {
            if value["disposition"]["job_id"] == job["id"] {
                return Ok(None);
            }
            if self.guard_disqualified(&job).await? {
                let cancel = {
                    let _control = self.actions.locks.control(id).await;
                    self.control(id)?["disposition"]["job_id"] != job["id"]
                        && self.guard_disqualified(&job).await?
                };
                if cancel {
                    self.tests.cancel(string(&job["id"])).await?;
                }
                return Ok(None);
            }
            if value["status"] != job["status"] {
                self.store.transaction(|data| {
                    let current = &mut data["accounts"][id.to_string()];
                    if current["generation"] == job["detection_generation"] {
                        current["status"] = job["status"].clone();
                    }
                    Ok(())
                })?;
            }
            return Ok(None);
        }
        if truthy(&job)
            && (value["handled_job"] != job["id"]
                || job["degradation_recheck"] == true
                    && value["handled_completed_at"] != job["completed_at"])
        {
            let recheck_reason = match self.complete_recheck(&job).await {
                Ok(receipt) => string(&receipt["reason"]).to_owned(),
                Err(error) if error.status.as_u16() < 500 => safe_error(&error.detail, 200),
                Err(error) => return Err(error),
            };
            value = self.control(id)?;
            let report = &job["report"];
            let valid = if crate::model_verdict::relaxed(&job) {
                matches!(
                    string(&crate::model_verdict::classify(&job)["outcome"]),
                    "normal" | "degraded"
                )
            } else {
                job["status"] == "completed" && valid_report(report)
            };
            // Historical aggregate summaries alone must never initiate disposition.
            let confirmed = if uses_unified_classify(&job) {
                job["automatic_disposition"].is_object()
                    && crate::model_verdict::classify(&job)["outcome"] == "degraded"
            } else {
                valid
                    && (job["first_group_valid"] == true
                        && is_downgrade(
                            string(&job["requested_model"]),
                            string(&job["first_group_prediction"]),
                        )
                        || job["automatic_disposition"]["basis"] == "aggregate"
                            && is_downgrade(
                                string(&job["requested_model"]),
                                string(&report["prediction"]),
                            ))
            };
            let triggers = job["triggers"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|v| string(v).to_owned())
                .collect::<Vec<_>>();
            self.clue_status(
                &triggers,
                if confirmed {
                    "confirmed"
                } else if valid {
                    "ignored"
                } else {
                    "failed"
                },
                if confirmed {
                    if job["automatic_disposition"]["basis"] == "sample_family" {
                        "跨家族采样确认降智"
                    } else if job["automatic_disposition"]["basis"] == "aggregate" {
                        "最终汇总确认降智"
                    } else {
                        "首组指纹确认降智"
                    }
                } else if valid {
                    "未确认降智"
                } else {
                    job["error"]
                        .as_str()
                        .filter(|v| !v.is_empty())
                        .unwrap_or("分析不足")
                },
                job["id"].as_str(),
            )?;
            let mut changes = json!({"handled_job":job["id"],"handled_completed_at":job["completed_at"],"last_result":pick(&job,&["id","status","report","completed_at","error","bank_version","engine","planned_groups","classification","verdict_mode","degraded_model_id"])});
            changes["last_result"]["disposition"] = job["automatic_disposition"].clone();
            if value["generation"] == job["detection_generation"] {
                let ended = parse_datetime(&job["completed_at"]).unwrap_or_else(|| self.now());
                if truthy(&job["started_at"]) {
                    changes["schedule_anchor_at"] = datetime(ended).into();
                }
                if value["enabled"] != true {
                    changes["status"] = "disabled".into();
                    changes["next_at"] = Value::Null;
                } else if crate::detection_schedule::smart(&value) {
                    let mut preview = value.clone();
                    if let Some(anchor) = changes.get("schedule_anchor_at") {
                        preview["schedule_anchor_at"] = anchor.clone();
                    }
                    let interval = crate::detection_schedule::effective_interval(&preview);
                    let due = self.smart_due(id, &preview)?;
                    let idle =
                        interval.is_none() && preview["recent_request_count"].as_u64() == Some(0);
                    if idle {
                        changes["schedule_idle_paused"] = true.into();
                    }
                    changes["status"] = if due.is_some() { "waiting" } else { "paused" }.into();
                    changes["next_at"] = due.map(datetime).map_or(Value::Null, Value::from);
                    if due.is_none() {
                        changes["reason"] =
                            crate::detection_schedule::pause_reason(&preview).into();
                    }
                } else {
                    let next = (ended.max(self.now())
                        + Duration::minutes(integer(&value["interval_minutes"]).unwrap_or(15)))
                    .max(parse_datetime(&self.next_allowed_at(id)?).unwrap_or(ended));
                    changes["status"] = "waiting".into();
                    changes["next_at"] = json!(datetime(next));
                }
                if job["degradation_recheck"] == true {
                    changes["reason"] = if !recheck_reason.is_empty() {
                        recheck_reason
                    } else if confirmed {
                        "仍符合降智特征".into()
                    } else {
                        job["error"]
                            .as_str()
                            .filter(|v| !v.is_empty())
                            .unwrap_or("复查分析不足，保留降智标记")
                            .into()
                    }
                    .into();
                }
            }
            self.update(id, changes)?;
            value = self.control(id)?;
        }
        if value["enabled"] != true {
            return Ok(None);
        }
        let mark = self.mark(id)?;
        let recheck = mark["marked"] == true;
        if value["hold"] == true && !(recheck && degradation_rechecks::owns_pause(&value)) {
            let d = &value["disposition"];
            let reason = if d["schedule_verified"] == true {
                "调度保持关闭"
            } else {
                d["reason"].as_str().unwrap_or("自动处置待核对")
            };
            if value["status"] != "paused" || truthy(&value["next_at"]) || value["reason"] != reason
            {
                self.update(
                    id,
                    json!({"status":"paused","next_at":null,"reason":reason}),
                )?;
            }
            return Ok(None);
        }
        if crate::detection_schedule::smart(&value)
            && crate::detection_schedule::effective_interval(&value).is_none()
        {
            self.update_smart_schedule(id, &value)?;
            return Ok(None);
        }
        Ok(Some((value, mark, recheck)))
    }
    async fn tick_waiting(
        &self,
        id: i64,
        value: &Value,
        mark: &Value,
        recheck: bool,
        row: &Value,
    ) -> Result<()> {
        let reason = self.reason(row, mark, recheck).await?;
        if !reason.is_empty() {
            if value["status"] != "paused" || value["reason"] != reason {
                self.update(
                    id,
                    json!({"status":"paused","reason":reason,"next_at":null}),
                )?;
            }
            return Ok(());
        }
        if value["candidate_blocked"] == true {
            if self
                .candidate_recheck_at(id, value)
                .is_some_and(|at| self.now() < at)
            {
                return Ok(());
            }
            let allowed = self
                .actions
                .model_allowed(row, &self.effective_model(value, row)?)
                .await?;
            let platform = self.monitor.config.current()?["model_detection_platforms"]
                [string(&row["platform"])]
            .clone();
            let ready = self
                .bank_ready(platform["engine"] == crate::lm_detector::ENGINE, value)
                .await?;
            if !allowed || !ready {
                self.candidate_rechecks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(id, self.now() + Duration::minutes(1));
                return Ok(());
            }
            self.update(
                id,
                json!({"candidate_blocked":false,"candidate_recheck_at":null}),
            )?;
        }
        if crate::detection_schedule::smart(value) {
            if self
                .update_smart_schedule(id, value)?
                .is_some_and(|due| self.now() >= due)
            {
                self.trigger(id, &["scheduled".into()]).await?;
            }
        } else if let Some(due) = parse_datetime(&value["next_at"]) {
            if self.now() >= due {
                self.trigger(id, &["scheduled".into()]).await?;
            }
        } else {
            let due =
                self.now() + Duration::minutes(integer(&value["interval_minutes"]).unwrap_or(15));
            let allowed = parse_datetime(&self.next_allowed_at(id)?).unwrap_or(due);
            self.update(
                id,
                json!({"status":"waiting","reason":"","next_at":datetime(due.max(allowed))}),
            )?;
        }
        Ok(())
    }
}
