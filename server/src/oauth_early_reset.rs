//! One quota observer per known OAuth plan, using the existing recovery workers.
use crate::{
    compat::{datetime, integer, parse_datetime, string, truthy},
    error::Result,
    oauth_admission,
    oauth_monitor::Monitor,
    oauth_queries::{QueryOptions, Source},
    quota, recovery_events, recovery_rules,
};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::{borrow::Borrow, collections::BTreeMap, time::Instant};

#[derive(Default)]
pub(crate) struct State {
    representatives: BTreeMap<String, Representative>,
}
struct Representative {
    id: i64,
    baseline: Value,
    last_attempt: Option<DateTime<Utc>>,
    paused_until: Option<DateTime<Utc>>,
}
/// Every detection is settled within this time, whatever its accounts wait for.
const TASK_MINUTES: i64 = 30;
const RATE_LIMIT_PAUSE_MINUTES: i64 = 5;
/// A window about to end anyway did not end early.
const REGULAR_RESET_SECONDS: i64 = 60;
/// Someone stepped in, so there is no outcome to report.
const SILENT: [&str; 3] = [
    "account_deleted",
    "early_reset_disabled",
    "manual_intervention",
];

pub fn pending(intent: &Value) -> bool {
    intent["kind"] == "early_reset"
        && !matches!(
            string(&intent["status"]),
            "recovered" | "cancelled" | "blocked" | "auth_failed" | "retry_exhausted"
        )
}

/// A check already sent out owns the task until it reports back.
pub fn dispatched(intent: &Value) -> bool {
    intent["status"] == "testing"
        || matches!(
            string(&intent["waiting_reason"]),
            "model_verification_pending" | "account_busy"
        )
}

fn expired(intent: &Value, at: DateTime<Utc>) -> bool {
    !dispatched(intent)
        && parse_datetime(&intent["detected_at"])
            .is_none_or(|detected| at >= detected + Duration::minutes(TASK_MINUTES))
}

pub(crate) fn reason(code: &str) -> &'static str {
    match code {
        "quota_not_released" => "额度尚未释放",
        "quota_recheck" => "额度状态仍在变化",
        "recovery_state_changed" => "账号状态已变化",
        "detection_held" => "账号已由模型检测接管",
        "account_read_failed" => "读取账号状态失败",
        "worker_slots" => "执行名额已满",
        "test_slots" => "测试名额已满",
        "account_busy" => "账号正被其他操作占用",
        "model_busy" => "该账号的其他模型测试尚未结束",
        "model_cooldown" => "模型验证仍在冷却",
        "early_reset_timeout" => "未能开始测试",
        _ => quota::query_error(code),
    }
}

pub fn eligible(row: &Value, meta: &Value, at: DateTime<Utc>) -> bool {
    let card = &meta["auto_reset_credit"];
    oauth_admission::automatic_eligible(row, at)
        && parse_datetime(&row["expires_at"]).is_none_or(|expiry| expiry > at)
        && !truthy(&row["parent_account_id"])
        && !truthy(&row["extra"]["parent_account_id"])
        && !(truthy(&card["owns_pause"])
            || truthy(&card["attempt_at"])
                && !matches!(string(&card["stage"]), "finished" | "closed" | "recovered"))
        && meta["quota_query"]["auth_fingerprint"] != oauth_admission::credential_fingerprint(row)
        && (truthy(&meta["quota_query"]["auth_fingerprint"])
            || !oauth_admission::AUTH_ERRORS.contains(&string(&meta["last_error_code"])))
}

fn known_plan(row: &Value) -> Option<String> {
    let plan = quota::account_plan(row);
    matches!(
        plan.as_str(),
        "free" | "plus" | "pro" | "team" | "enterprise"
    )
    .then_some(plan)
}

fn complete_evidence(row: &Value, result: &Value) -> bool {
    if result["success"] != true
        || result["account_id"] != row["id"]
        || result["oauth_quota"]["plan_type"] != quota::account_plan(row)
    {
        return false;
    }
    let summary = quota::summary_from_result(row, result);
    let windows = quota::windows_by_key(&summary["ui_windows"]);
    quota::required_windows(&summary["plan_type"])
        .iter()
        .all(|key| {
            let window = windows.get(*key).unwrap_or(&Value::Null);
            let data = &result["data"][if *key == "codex_5h" {
                "five_hour"
            } else {
                "seven_day"
            }];
            let used = data
                .get("utilization")
                .or_else(|| data.get("used_percent"))
                .or_else(|| data.get("used"))
                .unwrap_or(&window["used_percent"]);
            // A window nobody has used yet has no reset time.
            quota::percent(used).is_some_and(|used| {
                (0.0..=100.0).contains(&used)
                    && (used == 0.0 || parse_datetime(&window["reset_at"]).is_some())
            })
        })
}

fn decrease(row: &Value, before: &Value, after: &Value, at: DateTime<Utc>) -> bool {
    let (Some(old_at), Some(new_at)) = (
        parse_datetime(&before["queried_at"]),
        parse_datetime(&after["queried_at"]),
    ) else {
        return false;
    };
    if old_at >= new_at
        || new_at > at
        || before["oauth_quota"]["plan_type"] != after["oauth_quota"]["plan_type"]
        || before["upstream_plan_type"] != after["upstream_plan_type"]
        || !complete_evidence(row, before)
        || !complete_evidence(row, after)
    {
        return false;
    }
    let old = quota::summary_from_result(row, before);
    let new = quota::summary_from_result(row, after);
    let previous = quota::windows_by_key(&old["ui_windows"]);
    let current = quota::windows_by_key(&new["ui_windows"]);
    quota::required_windows(&new["plan_type"])
        .iter()
        .any(|key| {
            let a = previous.get(*key).unwrap_or(&Value::Null);
            let b = current.get(*key).unwrap_or(&Value::Null);
            parse_datetime(&a["reset_at"])
                .is_some_and(|reset| reset - new_at >= Duration::seconds(REGULAR_RESET_SECONDS))
                && quota::percent(&a["used_percent"])
                    .zip(quota::percent(&b["used_percent"]))
                    .is_some_and(|(old, new)| old - new >= 1.0)
        })
}

fn released(row: &Value, result: &Value, at: DateTime<Utc>) -> bool {
    let summary = quota::summary_from_result(row, result);
    let threshold = recovery_rules::threshold_descriptor(row, &summary, at);
    recovery_rules::all_available(&summary)
        && (!truthy(&threshold) || recovery_rules::threshold_available(&summary, &threshold))
}

/// Traffic after the query may already have used the quota up again.
pub(crate) fn exhausted_since(row: &Value, queried: DateTime<Utc>, at: DateTime<Utc>) -> bool {
    let passive = quota::quota_windows(row, None);
    parse_datetime(&row["rate_limited_at"]).is_some_and(|limited| limited > queried)
        || parse_datetime(&passive["updated_at"]).is_some_and(|seen| seen > queried)
            && truthy(&recovery_rules::quota_descriptor(&passive, at))
}

/// Needs an answer from an active query: the snapshots saved on the account do
/// not say which account and plan they belong to.
pub fn quota_ready(row: &Value, result: &Value, meta: &Value, at: DateTime<Utc>) -> bool {
    let intent = &meta["recovery_intent"];
    intent["kind"] == "early_reset"
        && intent["plan_type"] == quota::account_plan(row)
        && eligible(row, meta, at)
        && complete_evidence(row, result)
        && oauth_admission::fresh_quota(row, result, at)
        && released(row, result, at)
        && parse_datetime(&result["queried_at"])
            .zip(parse_datetime(&intent["observed_at"]))
            .is_some_and(|(queried, detected)| {
                queried >= detected && !exhausted_since(row, queried, at)
            })
        && parse_datetime(&row["overload_until"]).is_none_or(|until| until <= at)
}

/// What changed in each window, for the notification.
fn window_changes(row: &Value, before: &Value, after: &Value) -> Vec<Value> {
    let old = quota::summary_from_result(row, before);
    let new = quota::summary_from_result(row, after);
    let previous = quota::windows_by_key(&old["ui_windows"]);
    let current = quota::windows_by_key(&new["ui_windows"]);
    quota::required_windows(&new["plan_type"])
        .iter()
        .filter_map(|key| {
            let (a, b) = (previous.get(*key)?, current.get(*key)?);
            Some(json!({
                "label":quota::window_label(key, &b["window_minutes"]),
                "old_used_percent":a["used_percent"], "new_used_percent":b["used_percent"],
                "old_reset_at":a["reset_at"], "new_reset_at":b["reset_at"],
            }))
        })
        .collect()
}

impl Monitor {
    pub(crate) async fn tick_early_reset(
        &self,
        rows: &[impl Borrow<Value>],
        config: &Value,
        at: DateTime<Utc>,
        limit: usize,
    ) -> Result<()> {
        let state = self.shared_state()?;
        let enabled = config["oauth_early_reset_enabled"] == true;
        if !enabled {
            self.early_reset.lock().await.representatives.clear();
            let cancellable = |intent: &Value| pending(intent) && !dispatched(intent);
            if state["scheduler"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
                .any(|m| cancellable(&m["recovery_intent"]))
            {
                self.store.transaction(|data| {
                    for meta in data["scheduler"]
                        .as_object_mut()
                        .into_iter()
                        .flat_map(|m| m.values_mut())
                    {
                        if cancellable(&meta["recovery_intent"]) {
                            meta["recovery_intent"]["status"] = "cancelled".into();
                            meta["recovery_intent"]["last_error_code"] =
                                "early_reset_disabled".into();
                        }
                    }
                    Ok(())
                })?;
            }
        }

        let mut workers = self.workers.lock().await;
        for (id, meta) in state["scheduler"].as_object().into_iter().flatten() {
            let intent = &meta["recovery_intent"];
            let Ok(id) = id.parse::<i64>() else { continue };
            if !pending(intent)
                || !enabled && !dispatched(intent)
                || workers.contains_key(&id)
                || workers.len() >= limit
                || parse_datetime(&intent["next_retry_at"]).is_some_and(|due| at < due)
                    && !expired(intent, at)
            {
                continue;
            }
            let this = self.clone();
            workers.insert(
                id,
                self.actions
                    .supervisor
                    .spawn_result("oauth_early_recovery", async move {
                        this.run_early_recovery(id).await
                    }),
            );
        }
        if !enabled {
            return Ok(());
        }
        let mut groups: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
        for row in rows {
            let row = row.borrow();
            let id = integer(&row["id"]).unwrap_or(0);
            if let Some(plan) =
                known_plan(row).filter(|_| eligible(row, &state["scheduler"][id.to_string()], at))
            {
                if !self.hooks.detection_held(id)? {
                    groups.entry(plan).or_default().push(row);
                }
            }
        }
        let interval = Duration::seconds(
            integer(&config["oauth_early_reset_interval_seconds"])
                .unwrap_or(60)
                .clamp(2, i64::MAX / 1000),
        );
        let mut observers = self.early_reset.lock().await;
        observers
            .representatives
            .retain(|plan, _| groups.contains_key(plan));
        for (plan, members) in groups {
            let existing = observers.representatives.get(&plan);
            if !existing.is_some_and(|old| {
                members
                    .iter()
                    .any(|row| integer(&row["id"]) == Some(old.id))
            }) {
                let row = members
                    .iter()
                    .min_by_key(|row| {
                        let id = integer(&row["id"]).unwrap_or(0);
                        let result =
                            quota::latest_result(row, &state["oauth_results"][id.to_string()], at);
                        let descriptor = recovery_rules::quota_descriptor(
                            &quota::summary_from_result(row, &result),
                            at,
                        );
                        (
                            !parse_datetime(&descriptor["due_at"]).is_some_and(|due| due > at),
                            id,
                        )
                    })
                    .expect("nonempty plan group");
                observers.representatives.insert(
                    plan.clone(),
                    Representative {
                        id: integer(&row["id"]).unwrap(),
                        baseline: Value::Null,
                        last_attempt: None,
                        paused_until: None,
                    },
                );
            }
            if state["scheduler"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
                .any(|meta| {
                    pending(&meta["recovery_intent"])
                        && meta["recovery_intent"]["plan_type"] == plan
                })
            {
                continue;
            }
            let observer = observers.representatives.get_mut(&plan).unwrap();
            if workers.contains_key(&observer.id)
                || workers.len() >= limit
                || observer
                    .last_attempt
                    .is_some_and(|last| at >= last && at.signed_duration_since(last) < interval)
                || observer.paused_until.is_some_and(|until| at < until)
            {
                continue;
            }
            observer.last_attempt = Some(at);
            let id = observer.id;
            let this = self.clone();
            workers.insert(
                id,
                self.actions
                    .supervisor
                    .spawn_result("oauth_early_probe", async move {
                        this.run_early_probe(id, plan).await
                    }),
            );
        }
        Ok(())
    }

    async fn run_early_probe(&self, id: i64, plan: String) -> Result<Value> {
        let row = self.row(id).await?;
        let state = self.shared_state()?;
        if self.config.current()?["oauth_early_reset_enabled"] != true
            || known_plan(&row).as_ref() != Some(&plan)
            || !eligible(&row, &state["scheduler"][id.to_string()], self.now())
            || self.hooks.detection_held(id)?
        {
            return Ok(json!({"skipped":true}));
        }
        let Ok(_permit) = self.budget.clone().try_acquire_owned() else {
            return Ok(json!({"deferred":true}));
        };
        let Ok(_lease) = self.lease(&row) else {
            return Ok(json!({"deferred":true}));
        };
        let generation = self.generation(id)?;
        let result = self
            .queries
            .query(
                id,
                &self.store.admin_token()?,
                QueryOptions {
                    source: Source::EarlyReset,
                    reason: "early_reset_probe".into(),
                    at: self.now(),
                    requested_at: Some(Instant::now()),
                    generation: Some(generation),
                    ..QueryOptions::default()
                },
            )
            .await;
        if result["error_code"] == "http_429" {
            let until = self.now() + Duration::minutes(RATE_LIMIT_PAUSE_MINUTES);
            if let Some(observer) = self.early_reset.lock().await.representatives.get_mut(&plan) {
                observer.paused_until = Some(until);
            }
        }
        if result["success"] != true
            || self.generation(id)? != generation
            || self.config.current()?["oauth_early_reset_enabled"] != true
        {
            return Ok(result);
        }
        let fresh = self.row(id).await?;
        if !eligible(
            &fresh,
            &self.shared_state()?["scheduler"][id.to_string()],
            self.now(),
        ) || self.hooks.detection_held(id)?
            || known_plan(&fresh).as_ref() != Some(&plan)
        {
            return Ok(result);
        }
        let baseline = {
            let observers = self.early_reset.lock().await;
            let Some(observer) = observers
                .representatives
                .get(&plan)
                .filter(|entry| entry.id == id)
            else {
                return Ok(result);
            };
            observer.baseline.clone()
        };
        if decrease(&fresh, &baseline, &result, self.now()) {
            self.start_early_recovery(id, &plan, &fresh, &baseline, &result)
                .await?;
        }
        // Moving on only after the detection is saved lets the next probe find
        // it again when saving fails.
        if let Some(observer) = self
            .early_reset
            .lock()
            .await
            .representatives
            .get_mut(&plan)
            .filter(|entry| entry.id == id)
        {
            observer.baseline = result.clone();
        }
        Ok(result)
    }

    /// Queues every account of the plan for a check and announces the reset.
    async fn start_early_recovery(
        &self,
        observer: i64,
        plan: &str,
        observed: &Value,
        before: &Value,
        after: &Value,
    ) -> Result<()> {
        let rows = self.inventory(true).await?;
        let fingerprint = format!(
            "early_reset:{plan}:{observer}:{}",
            string(&after["queried_at"])
        );
        let current = self.shared_state()?;
        let now = self.now();
        let selected = rows
            .iter()
            .filter(|row| known_plan(row).as_deref() == Some(plan))
            .filter_map(|row| {
                let id = integer(&row["id"])?;
                let meta = &current["scheduler"][id.to_string()];
                (eligible(row, meta, now) && !self.hooks.detection_held(id).unwrap_or(true))
                    .then_some((id, row, self.generation(id).ok()?))
            })
            .collect::<Vec<_>>();
        self.store.transaction(|data| {
            let mut queued = 0;
            for (id, row, generation) in &selected {
                let meta = &mut data["scheduler"][id.to_string()];
                let previous = &meta["recovery_intent"];
                if integer(&meta["manual_control"]["generation"]).unwrap_or(0) != *generation
                    || !eligible(row, meta, now)
                    || pending(previous)
                    || previous["status"] == "testing"
                    || recovery_events::verification_waiting(previous)
                {
                    continue;
                }
                queued += 1;
                meta["recovery_intent"] = recovery_events::new_intent(
                    &json!({
                        "kind":"early_reset", "plan_type":plan, "fingerprint":fingerprint,
                        "observed_at":after["queried_at"], "due_at":after["queried_at"],
                        "early_reset_detected":true, "detected_at":datetime(now),
                        "manual_generation":generation, "account_name":row["name"],
                        "window_keys":quota::required_windows(&json!(plan)),
                    }),
                    "waiting_quota",
                    Some(now),
                );
            }
            data["pending_events"][&fingerprint] = json!({
                "kind":"early_reset", "dedupe_key":fingerprint, "account_id":observer,
                "account_name":observed["name"], "plan_type":plan,
                "windows":window_changes(observed, before, after),
                "queued_accounts":queued, "detected_at":datetime(now),
            });
            Ok(())
        })
    }

    /// Settles one account of a detection and reports the outcome once.
    pub(crate) fn finish_early(
        &self,
        id: i64,
        intent: &Value,
        code: &str,
        error: &str,
        generation: i64,
        method_generation: i64,
    ) -> Result<Value> {
        let mut next = intent.clone();
        next["status"] = "blocked".into();
        next["last_error_code"] = code.into();
        next["last_error"] = error.into();
        next["next_retry_at"] = "".into();
        next["waiting_reason"] = "".into();
        // The regular recovery may take the same block from here.
        next["block_signature"] = "".into();
        let event = (!SILENT.contains(&code)).then(|| {
            let row = json!({"name":intent["account_name"],"quota_plan_type":intent["plan_type"]});
            self.recovery_event(
                id,
                &row,
                intent,
                &json!({"error":error}),
                "recovery_failed",
                code,
            )
        });
        self.save_intent_with(id, intent, &next, event, generation, method_generation)?;
        Ok(json!({"success":false,"skipped":true,"error_code":code}))
    }

    /// Tries again later; the tick settles the task once its time is up.
    pub(crate) fn postpone_early(
        &self,
        id: i64,
        intent: &Value,
        code: &str,
        generation: i64,
        method_generation: i64,
    ) -> Result<Value> {
        let mut next = intent.clone();
        let failures = integer(&intent["wait_failures"]).unwrap_or(0);
        let delay = match code {
            // Free again any moment, so the next tick looks.
            "worker_slots" | "account_busy" | "query_slots" => None,
            "http_429" => Some(RATE_LIMIT_PAUSE_MINUTES * 60),
            _ => Some([30, 60, 120, 300][failures.clamp(0, 3) as usize]),
        };
        if delay.is_some() {
            next["wait_failures"] = (failures + 1).into();
            // Waiting for something else than a check now, so the time limit applies.
            next["waiting_reason"] = "".into();
        }
        if next["status"] == "testing" {
            next["status"] = "retry".into();
        }
        next["next_retry_at"] = delay
            .map(|seconds| datetime(self.now() + Duration::seconds(seconds)))
            .unwrap_or_default()
            .into();
        next["last_error_code"] = code.into();
        next["last_error"] = reason(code).into();
        if next != *intent {
            self.save_intent(id, intent, &next, generation, method_generation)?;
        }
        Ok(json!({"success":false,"deferred":true,"error_code":code}))
    }

    async fn run_early_recovery(&self, id: i64) -> Result<Value> {
        let state = self.shared_state()?;
        let meta = &state["scheduler"][id.to_string()];
        let intent = meta["recovery_intent"].clone();
        let generation = self.generation(id)?;
        if !pending(&intent) {
            return Ok(json!({"skipped":true}));
        }
        let method_generation = integer(&meta["recovery_method_generation"]).unwrap_or(0);
        let finish = |code: &str| {
            self.finish_early(
                id,
                &intent,
                code,
                reason(code),
                generation,
                method_generation,
            )
        };
        let postpone =
            |code: &str| self.postpone_early(id, &intent, code, generation, method_generation);
        if expired(&intent, self.now()) {
            let waiting = string(&intent["waiting_reason"]);
            let (code, error) = match string(&intent["last_error"]) {
                _ if !waiting.is_empty() => (waiting, reason(waiting)),
                "" => ("early_reset_timeout", reason("early_reset_timeout")),
                error => (string(&intent["last_error_code"]), error),
            };
            return self.finish_early(
                id,
                &intent,
                code,
                &format!("{error}，{TASK_MINUTES} 分钟内未能完成"),
                generation,
                method_generation,
            );
        }
        let row = match self.row(id).await {
            Ok(row) => row,
            Err(error) if error.status.as_u16() == 404 => return finish("account_deleted"),
            Err(_) => return postpone("account_read_failed"),
        };
        let config = self.config.current()?;
        let Some(method) = recovery_rules::intent_method(&config, id, &intent) else {
            return Ok(json!({"skipped":true}));
        };
        if intent["manual_generation"] != generation {
            return finish("manual_intervention");
        }
        if self.hooks.detection_held(id)? {
            return finish("detection_held");
        }
        if !eligible(&row, meta, self.now()) || intent["plan_type"] != quota::account_plan(&row) {
            return finish("recovery_state_changed");
        }
        let Ok(_permit) = self.budget.clone().try_acquire_owned() else {
            return postpone("worker_slots");
        };
        let Ok(lease) = self.lease(&row) else {
            return postpone("account_busy");
        };
        let saved = &state["oauth_results"][id.to_string()];
        if quota_ready(&row, saved, meta, self.now()) {
            return self
                .verify_recovery(
                    id,
                    &intent,
                    saved,
                    generation,
                    method_generation,
                    method,
                    lease,
                    Some(row),
                )
                .await;
        }
        if config["oauth_early_reset_enabled"] != true {
            return finish("early_reset_disabled");
        }
        let result = self
            .queries
            .query_prepared(
                row,
                &self.store.admin_token()?,
                QueryOptions {
                    source: Source::EarlyReset,
                    reason: "early_reset_recovery".into(),
                    at: self.now(),
                    requested_at: Some(Instant::now()),
                    generation: Some(generation),
                    ..QueryOptions::default()
                },
            )
            .await;
        if result["success"] != true {
            let code = string(&result["error_code"]);
            return if oauth_admission::AUTH_ERRORS.contains(&code) {
                finish(code)
            } else {
                postpone(code)
            };
        }
        let current = match self.row(id).await {
            Ok(row) => row,
            Err(error) if error.status.as_u16() == 404 => return finish("account_deleted"),
            Err(_) => return postpone("account_read_failed"),
        };
        if !released(&current, &result, self.now()) {
            return finish("quota_not_released");
        }
        let state = self.shared_state()?;
        if !quota_ready(
            &current,
            &result,
            &state["scheduler"][id.to_string()],
            self.now(),
        ) {
            return postpone("quota_recheck");
        }
        self.verify_recovery(
            id,
            &intent,
            &result,
            generation,
            method_generation,
            method,
            lease,
            Some(current),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn early_decrease_requires_matching_complete_evidence_before_the_old_deadline() {
        let at = Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap();
        let row = json!({"id":1,"credentials":{"plan_type":"plus"}});
        let evidence = |when, used| {
            let data = json!({"five_hour":{"utilization":used,"resets_at":datetime(at+Duration::hours(5))},"seven_day":{"utilization":25,"resets_at":datetime(at+Duration::days(7))}});
            json!({"account_id":1,"success":true,"queried_at":datetime(when),"oauth_quota":quota::from_usage_data(&data,&row,when)})
        };
        let baseline = evidence(at, 100);
        let now = at + Duration::seconds(60);
        let restored = evidence(now, 15);
        assert!(decrease(&row, &baseline, &restored, now));
        // A window nobody has used since the reset has no reset time yet.
        let mut unused = evidence(now, 0);
        unused["oauth_quota"]["ui_windows"][0]
            .as_object_mut()
            .unwrap()
            .shift_remove("reset_at");
        assert!(decrease(&row, &baseline, &unused, now));
        let ending = at + Duration::hours(5) - Duration::seconds(60);
        assert!(decrease(&row, &baseline, &evidence(ending, 15), ending));
        let ending = ending + Duration::seconds(1);
        assert!(!decrease(&row, &baseline, &evidence(ending, 15), ending));
        let mut renewed = restored.clone();
        renewed["upstream_plan_type"] = "pro".into();
        assert!(!decrease(&row, &baseline, &renewed, now));
        let mut rounded = evidence(now, 100);
        rounded["oauth_quota"]["ui_windows"][0]["used_percent"] = json!(99.5);
        assert!(!decrease(&row, &baseline, &rounded, now));
        for (before, after, check_at) in [
            (Value::Null, restored.clone(), now),
            (baseline.clone(), evidence(now, 100), now),
            (baseline.clone(), evidence(at, 15), now),
            (baseline.clone(), restored.clone(), at),
            (
                baseline.clone(),
                evidence(at + Duration::hours(5), 15),
                at + Duration::hours(5),
            ),
            (
                baseline.clone(),
                {
                    let mut v = restored.clone();
                    v["success"] = false.into();
                    v
                },
                now,
            ),
            (
                baseline.clone(),
                {
                    let mut v = restored.clone();
                    v["oauth_quota"]["plan_type"] = "pro".into();
                    v
                },
                now,
            ),
            (
                baseline.clone(),
                {
                    let mut v = restored.clone();
                    v["oauth_quota"]["ui_windows"] = json!([]);
                    v
                },
                now,
            ),
        ] {
            assert!(!decrease(&row, &before, &after, check_at));
        }
        for plan in ["", "oauth", "unknown", "unrecognized-plan"] {
            assert!(known_plan(&json!({"credentials":{"plan_type":plan}})).is_none());
        }
    }
}

#[cfg(test)]
mod eligibility_tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn early_recovery_preserves_manual_expiry_auth_and_credit_holds() {
        let at = Utc.with_ymd_and_hms(2026, 10, 1, 0, 0, 0).unwrap();
        let row = json!({"id":1,"platform":"openai","type":"oauth","status":"active","schedulable":true,"credentials":{"plan_type":"plus","access_token":"fixture"}});
        assert!(eligible(&row, &json!({}), at));
        for (key, value) in [
            ("schedulable", json!(false)),
            ("status", json!("disabled")),
            ("expires_at", json!(datetime(at))),
            ("parent_account_id", json!(2)),
            ("deleted_at", json!(datetime(at))),
        ] {
            let mut changed = row.clone();
            changed[key] = value;
            assert!(!eligible(&changed, &json!({}), at), "{key}");
        }
        for meta in [
            json!({"auto_reset_credit":{"owns_pause":true}}),
            json!({"auto_reset_credit":{"attempt_at":datetime(at),"stage":"testing"}}),
            json!({"quota_query":{"auth_fingerprint":oauth_admission::credential_fingerprint(&row)}}),
        ] {
            assert!(!eligible(&row, &meta, at));
        }
        let config = json!({"oauth_early_reset_enabled":true,"oauth_recovery_monitor_enabled":false,"oauth_recovery_connection_account_ids":[],"oauth_recovery_model_account_ids":[1]});
        let intent = json!({"kind":"early_reset"});
        assert_eq!(
            recovery_rules::intent_method(&config, 1, &intent),
            Some("model")
        );
        assert_eq!(
            recovery_rules::intent_method(&config, 2, &intent),
            Some("connection")
        );
        let mut off = config;
        off["oauth_early_reset_enabled"] = false.into();
        assert_eq!(recovery_rules::intent_method(&off, 1, &intent), None);
        assert_eq!(
            recovery_rules::intent_method(
                &off,
                1,
                &json!({"kind":"early_reset","waiting_reason":"model_verification_pending"})
            ),
            Some("model")
        );
    }
}
