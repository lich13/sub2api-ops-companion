use crate::{
    compat::{datetime, integer, parse_datetime, string, truthy},
    error::{Error, Result},
    oauth_admission::{self, MIN_QUERY_SECONDS},
    oauth_state::query_metadata,
    quota,
};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};

pub const CONNECTION_IDS: &str = "oauth_recovery_connection_account_ids";
pub const MODEL_IDS: &str = "oauth_recovery_model_account_ids";
pub const SEEN_IDS: &str = "oauth_recovery_seen_account_ids";

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Policy {
    pub interval_seconds: i64,
    pub max_retries: i64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            interval_seconds: 10,
            max_retries: 3,
        }
    }
}
impl Policy {
    pub fn config(config: &Value) -> Result<Self> {
        let defaults = Self::default();
        let policy = Self {
            interval_seconds: integer(&config["connection_test_retry_interval_seconds"])
                .unwrap_or(defaults.interval_seconds),
            max_retries: integer(&config["connection_test_max_retries"])
                .unwrap_or(defaults.max_retries),
        };
        policy.validate()?;
        Ok(policy)
    }
    pub fn saved(value: &Value) -> Result<Option<Self>> {
        value
            .get("retry_policy")
            .map(|raw| {
                let policy: Self = serde_json::from_value(raw.clone())
                    .map_err(|_| Error::new(503, "连接测试重试配置无效"))?;
                policy.validate()?;
                Ok(policy)
            })
            .transpose()
    }
    fn validate(self) -> Result<()> {
        if (1..=3600).contains(&self.interval_seconds) && (0..=10).contains(&self.max_retries) {
            Ok(())
        } else {
            Err(Error::new(503, "连接测试重试配置无效"))
        }
    }
    pub fn next(self, completed_attempts: i64, at: DateTime<Utc>) -> Option<String> {
        (completed_attempts <= self.max_retries)
            .then(|| datetime(at + Duration::seconds(self.interval_seconds)))
    }
}

pub fn retryable(result: &Value) -> bool {
    let code = string(&result["error_code"]).trim().to_ascii_lowercase();
    result["success"] == false
        && !truthy(&result["uncertain"])
        && !truthy(&result["skipped"])
        && crate::recovery_events::auth_code(&code).is_empty()
        && !matches!(
            code.as_str(),
            "403"
                | "http_403"
                | "account_not_found"
                | "manual_intervention"
                | "invalid_grant"
                | "unauthorized"
        )
}

pub struct MethodIndex {
    default_connection: bool,
    models: HashSet<i64>,
    connections: HashSet<i64>,
}

impl MethodIndex {
    pub fn from_config(config: &Value) -> Self {
        let default_connection = config[CONNECTION_IDS].is_null() && config[MODEL_IDS].is_null();
        let models = config[MODEL_IDS]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(integer)
            .collect();
        let connections = config[CONNECTION_IDS]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(integer)
            .collect();
        Self {
            default_connection,
            models,
            connections,
        }
    }

    pub fn method(&self, id: i64) -> Option<&'static str> {
        if self.default_connection {
            return Some("connection");
        }
        if self.models.contains(&id) {
            Some("model")
        } else if self.connections.contains(&id) {
            Some("connection")
        } else {
            None
        }
    }
}

pub fn account_ids(value: &Value) -> Result<BTreeSet<i64>> {
    let items = value
        .as_array()
        .ok_or_else(|| Error::new(422, "恢复账号必须为正整数 ID 列表"))?;
    items
        .iter()
        .map(|v| {
            integer(v)
                .filter(|id| v.is_i64() && *id > 0)
                .ok_or_else(|| Error::new(422, "恢复账号必须为正整数 ID 列表"))
        })
        .collect()
}
pub fn method(config: &Value, id: i64) -> Option<&'static str> {
    if config[CONNECTION_IDS].is_null() && config[MODEL_IDS].is_null() {
        return Some("connection");
    }
    if config[MODEL_IDS]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| integer(v) == Some(id)))
    {
        Some("model")
    } else if config[CONNECTION_IDS]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| integer(v) == Some(id)))
    {
        Some("connection")
    } else {
        None
    }
}
pub fn intent_method(config: &Value, id: i64, intent: &Value) -> Option<&'static str> {
    if intent["kind"] == "early_reset" {
        (config["oauth_early_reset_enabled"] == true
            || crate::oauth_early_reset::dispatched(intent))
        .then(|| method(config, id).unwrap_or("connection"))
    } else {
        method(config, id)
    }
}
pub fn eligible_ids(rows: &[Value]) -> BTreeSet<i64> {
    rows.iter()
        .filter(|row| {
            row["platform"] == "openai"
                && row["type"] == "oauth"
                && !truthy(&row["deleted_at"])
                && !truthy(&row["parent_account_id"])
                && !truthy(&row["extra"]["parent_account_id"])
        })
        .filter_map(|row| integer(&row["id"]))
        .collect()
}
pub fn threshold(value: &Value) -> Value {
    let payload: Value = serde_json::from_str(string(value).trim()).unwrap_or(Value::Null);
    if !payload.is_object()
        || string(&payload["source"]).trim() != "account_scheduling_threshold"
        || !string(&payload["platform"])
            .trim()
            .eq_ignore_ascii_case("openai")
    {
        return json!({});
    }
    let window = string(&payload["window"]).trim().to_lowercase();
    let window = window.strip_prefix("codex_").unwrap_or(&window);
    let Some(percent) =
        quota::percent(&payload["threshold_percent"]).filter(|v| *v > 0.0 && *v <= 100.0)
    else {
        return json!({});
    };
    if !matches!(window, "5h" | "7d")
        || payload["until_unix"].is_boolean()
        || quota::percent(&payload["until_unix"]).is_none()
    {
        return json!({});
    }
    let Some(until) = parse_datetime(&payload["until_unix"]) else {
        return json!({});
    };
    json!({"window_key":format!("codex_{window}"),"threshold_percent":percent,"until_at":datetime(until)})
}
pub fn eligible(row: &Value, windows: &[String], at: DateTime<Utc>) -> bool {
    if integer(&row["id"]).unwrap_or(0) <= 0
        || !string(&row["platform"]).eq_ignore_ascii_case("openai")
        || !string(&row["type"]).eq_ignore_ascii_case("oauth")
        || (!row["deleted_at"].is_null() && row["deleted_at"] != "")
        || !string(&row["status"]).eq_ignore_ascii_case("active")
        || row["schedulable"] != true
    {
        return false;
    }
    let reason = string(&row["temp_unschedulable_reason"]).trim();
    let info = threshold(&json!(reason));
    if !oauth_admission::temporary_block_expired(row, at)
        && (!reason.is_empty() && !truthy(&info)
            || !row["temp_unschedulable_until"].is_null()
                && row["temp_unschedulable_until"] != ""
                && !truthy(&info))
    {
        return false;
    }
    let until = parse_datetime(&row["temp_unschedulable_until"]);
    if until
        .zip(parse_datetime(&info["until_at"]))
        .is_some_and(|(a, b)| (a - b).num_milliseconds().abs() > 1000)
    {
        return false;
    }
    if truthy(&row["rate_limited_at"]) || truthy(&row["rate_limit_reset_at"]) {
        return true;
    }
    until.is_some()
        && truthy(&info)
        && !windows.is_empty()
        && windows
            .iter()
            .all(|v| matches!(v.as_str(), "codex_5h" | "codex_7d"))
        && windows.iter().any(|v| v == string(&info["window_key"]))
}
pub fn confirmed(row: &Value) -> bool {
    integer(&row["id"]).is_some_and(|id| id > 0)
        && string(&row["platform"]).eq_ignore_ascii_case("openai")
        && string(&row["type"]).eq_ignore_ascii_case("oauth")
        && (row["deleted_at"].is_null() || row["deleted_at"] == "")
        && string(&row["status"]).eq_ignore_ascii_case("active")
        && row["schedulable"] == true
        && [
            "rate_limited_at",
            "rate_limit_reset_at",
            "overload_until",
            "temp_unschedulable_until",
            "temp_unschedulable_reason",
        ]
        .iter()
        .all(|key| !truthy(&row[key]))
}
pub fn quota_descriptor(summary: &Value, at: DateTime<Utc>) -> Value {
    let windows = quota::windows_by_key(&summary["ui_windows"]);
    let depleted = quota::required_windows(&summary["plan_type"])
        .iter()
        .filter_map(|key| {
            windows
                .get(*key)
                .filter(|win| quota::percent(&win["used_percent"]).is_some_and(|v| v >= 100.0))
                .map(|win| (*key, win, parse_datetime(&win["reset_at"])))
        })
        .collect::<Vec<_>>();
    if depleted.is_empty() {
        return Value::Null;
    }
    let parsed = depleted
        .iter()
        .filter_map(|(_, _, t)| *t)
        .collect::<Vec<_>>();
    let due = if parsed.len() == depleted.len() {
        *parsed.iter().max().unwrap()
    } else {
        at
    };
    json!({"fingerprint":depleted.iter().map(|(key,_,t)|format!("{key}@{}",t.map(datetime).unwrap_or_else(||"unknown".into()))).collect::<Vec<_>>().join("|"),"due_at":datetime(due),"source":if depleted.iter().all(|(_,win,_)|!truthy(&win["reset_source"]) || win["reset_source"]=="server_exact") {"server_exact"} else {"estimated_from_remaining"},"window_keys":depleted.iter().map(|(key,_,_)|*key).collect::<Vec<_>>(),"kind":"quota_exhausted"})
}
pub fn threshold_descriptor(row: &Value, summary: &Value, at: DateTime<Utc>) -> Value {
    let info = threshold(&row["temp_unschedulable_reason"]);
    let key = string(&info["window_key"]);
    let Some(due) = parse_datetime(&row["temp_unschedulable_until"]) else {
        return Value::Null;
    };
    if key.is_empty() || !eligible(row, &[key.into()], at) {
        return Value::Null;
    }
    let windows = quota::windows_by_key(&summary["ui_windows"]);
    let win = windows.get(key).unwrap_or(&Value::Null);
    json!({"fingerprint":format!("{key}@{}",datetime(due)),"due_at":datetime(due),"source":if truthy(&win["reset_source"]) {string(&win["reset_source"])} else {"server_exact"},"window_keys":[key],"kind":"account_scheduling_threshold","threshold_percent":info["threshold_percent"]})
}
pub fn threshold_available(summary: &Value, descriptor: &Value) -> bool {
    let Some(keys) = descriptor["window_keys"]
        .as_array()
        .filter(|a| a.len() == 1)
    else {
        return false;
    };
    let windows = quota::windows_by_key(&summary["ui_windows"]);
    quota::percent(&windows.get(string(&keys[0])).unwrap_or(&Value::Null)["used_percent"])
        .is_some_and(|used| {
            used < quota::percent(&descriptor["threshold_percent"]).unwrap_or(100.0)
        })
}
pub fn all_available(summary: &Value) -> bool {
    let windows = quota::windows_by_key(&summary["ui_windows"]);
    quota::required_windows(&summary["plan_type"])
        .iter()
        .all(|key| {
            quota::percent(&windows.get(*key).unwrap_or(&Value::Null)["used_percent"])
                .is_some_and(|used| used < 100.0)
        })
}
pub fn rate_descriptor(row: &Value, summary: &Value, at: DateTime<Utc>) -> Value {
    let windows = quota::required_windows(&summary["plan_type"]);
    if !(truthy(&row["rate_limited_at"]) || truthy(&row["rate_limit_reset_at"]))
        || !all_available(summary)
        || stale_rate_block(row, summary, at)
        || !eligible(
            row,
            &windows.iter().map(|v| (*v).into()).collect::<Vec<_>>(),
            at,
        )
    {
        return Value::Null;
    }
    let Some(blocked) = parse_datetime(&row["rate_limited_at"])
        .or_else(|| parse_datetime(&row["rate_limit_reset_at"]))
    else {
        return Value::Null;
    };
    let deadline = parse_datetime(&row["rate_limit_reset_at"]).unwrap_or(blocked);
    json!({"fingerprint":windows.iter().map(|key|format!("{key}@{}:{}",datetime(blocked),datetime(deadline))).collect::<Vec<_>>().join("|"),"due_at":datetime(deadline),"source":"server_exact","window_keys":windows,"kind":"rate_limit_block"})
}
/// Successful traffic after an expired rate limit supersedes its stale fields.
/// Quota exhaustion and scheduling thresholds keep their own recovery policy.
pub fn stale_rate_block(row: &Value, summary: &Value, at: DateTime<Utc>) -> bool {
    let Some(deadline) = parse_datetime(&row["rate_limit_reset_at"]) else {
        return false;
    };
    let boundary =
        parse_datetime(&row["rate_limited_at"]).map_or(deadline, |blocked| blocked.max(deadline));
    deadline <= at
        && boundary <= at
        && all_available(summary)
        && !truthy(&threshold(&row["temp_unschedulable_reason"]))
        && parse_datetime(&row["last_success_at"])
            .is_some_and(|success| success > boundary && success <= at)
}
pub fn obsolete_rate_intent(
    row: &Value,
    summary: &Value,
    intent: &Value,
    at: DateTime<Utc>,
) -> bool {
    intent["kind"] == "rate_limit_block"
        && intent["status"] != "testing"
        && !crate::recovery_events::verification_waiting(intent)
        && !matches!(string(&intent["status"]), "recovered" | "cancelled")
        && stale_rate_block(row, summary, at)
}
pub fn cancel_obsolete_rate_intent(intent: &Value) -> Value {
    let mut next = intent.clone();
    next["status"] = "cancelled".into();
    next["waiting_reason"] = "".into();
    next["next_retry_at"] = "".into();
    next["last_error_code"] = "already_serving".into();
    next["last_error"] = "限制到期后已有成功调用，无需恢复测试".into();
    next
}
/// A fresh, complete quota observation and an unblocked account supersede a
/// pending recovery, including when the provider releases quota before due_at.
pub fn obsolete_healthy_intent(
    row: &Value,
    result: &Value,
    meta: &Value,
    at: DateTime<Utc>,
) -> bool {
    let intent = &meta["recovery_intent"];
    matches!(
        string(&intent["status"]),
        "pending" | "ready" | "retry" | "waiting_quota"
    ) && !crate::recovery_events::verification_waiting(intent)
        && confirmed(row)
        && oauth_admission::fresh_quota(row, result, at)
        && all_available(&quota::summary_from_result(row, result))
        && parse_datetime(&result["queried_at"]).is_some_and(|observed| {
            parse_datetime(&meta["last_error_at"]).is_none_or(|failed| observed > failed)
        })
}
pub fn cancel_healthy_intent(intent: &Value) -> Value {
    let mut next = cancel_obsolete_rate_intent(intent);
    next["waiting_until"] = "".into();
    next["due_at"] = "".into();
    next["deferred_until"] = "".into();
    next["last_error"] = "额度已可用且账号限制已解除，无需恢复测试".into();
    next
}
pub fn quota_release(row: &Value, result: &Value, meta: &Value, at: DateTime<Utc>) -> bool {
    let intent = &meta["recovery_intent"];
    let summary = quota::summary_from_result(row, result);
    let Some(observed) = parse_datetime(&result["queried_at"]) else {
        return false;
    };
    if !matches!(
        string(&intent["kind"]),
        "quota_exhausted" | "account_scheduling_threshold"
    ) || matches!(
        string(&intent["status"]),
        "cancelled" | "recovered" | "blocked" | "auth_failed"
    ) || !oauth_admission::automatic_eligible(row, at)
        || !oauth_admission::fresh_quota(row, result, at)
        || !all_available(&summary)
        || [&row["rate_limited_at"], &meta["last_error_at"]]
            .into_iter()
            .filter_map(parse_datetime)
            .any(|changed| changed >= observed)
        || intent["status"] == "retry"
            && parse_datetime(&intent["test_completed_at"]).is_some_and(|failed| failed >= observed)
        || parse_datetime(&row["overload_until"]).is_some_and(|until| until > at)
    {
        return false;
    }
    let threshold = threshold_descriptor(row, &summary, at);
    if truthy(&threshold) && !threshold_available(&summary, &threshold) {
        return false;
    }
    let windows = quota::windows_by_key(&summary["ui_windows"]);
    let mut changed = false;
    let mut old_boundaries = vec![];
    for part in string(&intent["fingerprint"])
        .trim_start_matches("early:")
        .split('|')
    {
        let Some((key, old_reset)) = part.split_once('@') else {
            return false;
        };
        let Some(old_reset) = crate::compat::parse_datetime_text(old_reset) else {
            return false;
        };
        let Some(window) = windows.get(key) else {
            return false;
        };
        // An active query shows a window nobody has used since its reset at 0%,
        // without a reset time.
        let new_reset = parse_datetime(&window["reset_at"]);
        if new_reset.is_none()
            && (result["source"] == "passive"
                || quota::percent(&window["used_percent"]) != Some(0.0))
        {
            return false;
        }
        changed |= observed < old_reset && new_reset != Some(old_reset);
        old_boundaries.push(old_reset);
    }
    let Some(last) = old_boundaries.into_iter().max() else {
        return false;
    };
    // A late response can persist older quota headers after a 429. Before the
    // old reset boundary, only active usage can confirm an early release.
    (observed >= last || changed && result["source"] != "passive")
        && parse_datetime(&row["rate_limited_at"])
            .is_none_or(|limited| limited < observed.min(last))
        && parse_datetime(&row["temp_unschedulable_until"])
            .is_none_or(|until| until <= at || truthy(&threshold))
}
pub fn reset_not_before(
    row: &Value,
    result: &Value,
    meta: &Value,
    at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if quota_release(row, result, meta, at) {
        None
    } else {
        // Query the depleted quota at its own boundary. A later rate-limit
        // estimate is considered again when deciding whether to lift the block.
        oauth_admission::quota_reset_not_before(row, result)
            .filter(|reset| {
                parse_datetime(&row["rate_limited_at"]).is_none_or(|limited| limited < *reset)
            })
            .or_else(|| oauth_admission::reset_not_before(row, result))
    }
}
pub fn retry_at(at: DateTime<Utc>, attempt: i64) -> String {
    datetime(
        at + Duration::seconds(
            [60, 300, 900, 1800][attempt.saturating_sub(1).clamp(0, 3) as usize],
        ),
    )
}
pub fn quota_ready(row: &Value, result: &Value, meta: &Value, at: DateTime<Utc>) -> bool {
    if meta["recovery_intent"]["kind"] == "early_reset" {
        return crate::oauth_early_reset::quota_ready(row, result, meta, at);
    }
    let Some(observed) = parse_datetime(&result["queried_at"]) else {
        return false;
    };
    if !truthy(&result["success"])
        || observed > at
        || (at - observed).num_milliseconds() > MIN_QUERY_SECONDS * 1000
        || !oauth_admission::quota_complete(row, result)
        || parse_datetime(&row["overload_until"]).is_some_and(|until| until > at)
    {
        return false;
    }
    let summary = quota::summary_from_result(row, result);
    if !all_available(&summary) {
        return false;
    }
    if !quota_release(row, result, meta, at)
        && [
            &row["rate_limit_reset_at"],
            &row["temp_unschedulable_until"],
            &meta["recovery_intent"]["due_at"],
        ]
        .into_iter()
        .filter_map(parse_datetime)
        .any(|boundary| observed < boundary)
    {
        return false;
    }
    if parse_datetime(&meta["last_error_at"]).is_some_and(|failed| observed <= failed)
        && truthy(&meta["last_error_code"])
    {
        return false;
    }
    let threshold = threshold_descriptor(row, &summary, at);
    !truthy(&threshold) || threshold_available(&summary, &threshold)
}
pub fn control_allows(row: &Value, result: &Value, meta: &Value, at: DateTime<Utc>) -> bool {
    let control = &meta["manual_control"];
    let Some(changed) = parse_datetime(&control["at"]) else {
        return true;
    };
    if row["schedulable"] != true {
        return false;
    }
    if parse_datetime(&row["rate_limited_at"]).is_some_and(|blocked| blocked > changed) {
        return true;
    }
    let cancelled = &meta["recovery_intent"];
    // Only the cancelled intent belongs to the old manual intervention.
    if cancelled["status"] != "cancelled" {
        return true;
    }
    let Some(_) = parse_datetime(&result["queried_at"]).filter(|observed| {
        *observed > changed
            && *observed <= at
            && parse_datetime(&control["evidence_at"]).is_none_or(|base| *observed > base)
    }) else {
        return false;
    };
    if quota_ready(row, result, meta, at) {
        return true;
    }
    if !oauth_admission::quota_complete(row, result) {
        return false;
    }
    let summary = quota::summary_from_result(row, result);
    let descriptor = quota_descriptor(&summary, at);
    let descriptor = if truthy(&descriptor) {
        descriptor
    } else {
        threshold_descriptor(row, &summary, at)
    };
    if !truthy(&descriptor) {
        return false;
    }
    if descriptor["fingerprint"] == cancelled["fingerprint"] {
        return false;
    }
    string(&descriptor["fingerprint"]).split('|').any(|part| {
        let Some((key, next)) = part.split_once('@') else {
            return false;
        };
        let previous = string(&cancelled["fingerprint"])
            .trim_start_matches("early:")
            .split('|')
            .filter_map(|part| part.split_once('@'))
            .find(|(old_key, _)| *old_key == key);
        match previous {
            None => true,
            Some((_, previous)) => {
                crate::compat::parse_datetime_text(previous).is_none_or(|previous| {
                    crate::compat::parse_datetime_text(next).is_some_and(|next| next > previous)
                })
            }
        }
    })
}
pub fn candidates(
    rows: &[impl std::borrow::Borrow<Value>],
    results: &Value,
    scheduler: &Value,
    at: DateTime<Utc>,
    enabled: bool,
) -> Result<Vec<Value>> {
    if !enabled {
        return Ok(vec![]);
    }
    let mut candidates = vec![];
    for row in rows {
        let row = row.borrow();
        let id = integer(&row["id"]).unwrap_or(0);
        if id <= 0 {
            continue;
        }
        let result = quota::latest_result(row, &results[id.to_string()], at);
        let meta = &scheduler[id.to_string()];
        if obsolete_healthy_intent(row, &result, meta, at) {
            continue;
        }
        if !control_allows(row, &result, meta, at) {
            continue;
        }
        let (blocked, _) = oauth_admission::automatic_gate(row, &result, meta, at, true, false)?;
        if matches!(blocked, "account_ineligible" | "auth_paused") {
            continue;
        }
        let summary = quota::summary_from_result(row, &result);
        let intent = &meta["recovery_intent"];
        if intent["status"] == "blocked"
            && intent["block_signature"] == crate::oauth_state::block_signature(row)
        {
            continue;
        }
        if obsolete_rate_intent(row, &summary, intent, at) {
            continue;
        }
        let status = string(&intent["status"]);
        let due = parse_datetime(
            &intent[if matches!(status, "retry" | "waiting_quota" | "testing") {
                "next_retry_at"
            } else {
                "due_at"
            }],
        );
        let descriptor = quota_descriptor(&summary, at);
        let descriptor = if descriptor.is_null() {
            threshold_descriptor(row, &summary, at)
        } else {
            descriptor
        };
        if reset_not_before(row, &result, meta, at).is_some_and(|due| at < due) {
            continue;
        }
        let reusable = quota_ready(row, &result, meta, at);
        let due = if status == "waiting_quota" && reusable {
            Some(at)
        } else {
            due
        };
        let (reason, priority) = if matches!(
            status,
            "pending" | "ready" | "retry" | "waiting_quota" | "testing"
        ) && due.is_none_or(|due| at >= due)
        {
            ("recovery_intent", 0)
        } else if truthy(&descriptor) {
            ("exact_reset", 0)
        } else if !truthy(&result["success"]) {
            ("bootstrap", 1)
        } else if truthy(&meta["quota_query"]["auth_fingerprint"])
            && meta["quota_query"]["auth_fingerprint"]
                != oauth_admission::credential_fingerprint(row)
        {
            ("credential_changed", 1)
        } else {
            ("", 99)
        };
        if reason.is_empty() || !(blocked.is_empty() || reason == "recovery_intent" && reusable) {
            continue;
        }
        candidates.push(json!({"account_id":id,"row":row,"reason":reason,"priority":priority,"exact_fingerprint":string(&if truthy(&descriptor) {&descriptor} else {intent}["fingerprint"]),"previous_summary":summary,"reuse_quota":if reason=="recovery_intent" && reusable {result} else {Value::Null}}));
    }
    let mut sort_values = std::collections::BTreeMap::new();
    for candidate in &candidates {
        let id = integer(&candidate["account_id"]).unwrap();
        let query = query_metadata(&scheduler[id.to_string()], &results[id.to_string()])?;
        sort_values.insert(id, string(&query["last_query_at"]).to_owned());
    }
    candidates.sort_by_key(|v| {
        let id = integer(&v["account_id"]).unwrap();
        (
            integer(&v["priority"]).unwrap_or(99),
            sort_values.get(&id).cloned().unwrap_or_default(),
            id,
        )
    });
    Ok(candidates)
}
