use super::*;
use crate::{compat::parse_datetime, credit, quota, runtime::Runtime};
use chrono::{DateTime, Duration as TimeDelta, Timelike, Utc};

pub struct CycleObservation {
    pub row: Value,
    pub windows: Vec<Value>,
    pub stopped: bool,
}

fn cycle_saved(row: &Value, state: &Value, at: DateTime<Utc>) -> Result<Value> {
    let id = integer(&row["id"]).unwrap_or(0).to_string();
    let meta = &state["scheduler"][&id];
    if meta["quota_query"]["auth_fingerprint"]
        == crate::oauth_admission::credential_fingerprint(row)
        || !truthy(&meta["quota_query"]["auth_fingerprint"])
            && crate::oauth_admission::AUTH_ERRORS.contains(&string(&meta["last_error_code"]))
    {
        return Err(Error::new(422, "账号授权失效，请更新授权后重新预约"));
    }
    Ok(quota::latest_result(row, &state["oauth_results"][&id], at))
}

fn cycle_needs_evidence(row: &Value, saved: &Value) -> bool {
    let summary = quota::summary_from_result(row, saved);
    let windows = quota::windows_by_key(&summary["ui_windows"]);
    quota::percent(&windows.get("codex_7d").unwrap_or(&Value::Null)["used_percent"])
        .is_some_and(|used| used >= 100.0)
}

pub(crate) async fn runtime_cycle_observation(
    runtime: &Arc<Runtime>,
    id: i64,
    key: &str,
) -> Result<CycleObservation> {
    let mut row = runtime.actions.queries.private_account_metadata(id).await?;
    if row["platform"] != "openai" || row["type"] != "oauth" {
        return Err(Error::new(422, "持续预约仅支持 OpenAI OAuth 账号"));
    }
    {
        let state = runtime.monitor.store.shared_snapshot()?;
        let saved = cycle_saved(&row, &state, runtime.monitor.now())?;
        if cycle_needs_evidence(&row, &saved) {
            let evidence =
                credit::rules::upstream_evidence(&runtime.db, &row, runtime.monitor.now()).await?;
            let observation = observe_cycle(&row, &saved, &evidence, runtime.monitor.now())?;
            if observation.stopped {
                return Ok(observation);
            }
        }
        let refreshed = runtime
            .usage_action_result(
                id,
                &json!({"action":"query_usage","expected_version":crate::compat::account_version(&row)}),
                key,
                None,
            )
            .await?;
        row = refreshed.row.clone();
    }
    let at = runtime.monitor.now();
    let state = runtime.monitor.store.shared_snapshot()?;
    let saved = cycle_saved(&row, &state, at)?;
    let evidence = if cycle_needs_evidence(&row, &saved) {
        credit::rules::upstream_evidence(&runtime.db, &row, at).await?
    } else {
        Value::Null
    };
    observe_cycle(&row, &saved, &evidence, at)
}

pub(crate) async fn runtime_cycle_observations(
    runtime: &Arc<Runtime>,
    accounts: &[i64],
) -> Result<BTreeMap<i64, Result<CycleObservation>>> {
    let rows = runtime
        .db
        .all_with_columns(
            |cols| credit::account_select_sql(cols, false, "AND id=ANY($1)"),
            &[crate::db::Param::Ints(accounts.to_vec())],
        )
        .await?;
    let at = runtime.monitor.now();
    let state = runtime.monitor.store.shared_snapshot()?;
    let mut observations = BTreeMap::new();
    let mut saved_rows = Vec::new();
    for row in rows {
        let id = integer(&row["id"]).unwrap_or(0);
        match cycle_saved(&row, &state, at) {
            Ok(saved) => saved_rows.push((row, saved)),
            Err(error) => {
                observations.insert(id, Err(error));
            }
        }
    }
    let evidence_rows = saved_rows
        .iter()
        .filter(|(row, saved)| cycle_needs_evidence(row, saved))
        .map(|(row, _)| row.clone())
        .collect::<Vec<_>>();
    let evidence = credit::rules::upstream_evidence_batch(&runtime.db, &evidence_rows, at).await?;
    for (row, saved) in saved_rows {
        let id = integer(&row["id"]).unwrap_or(0);
        observations.insert(
            id,
            observe_cycle(&row, &saved, evidence.get(&id).unwrap_or(&Value::Null), at),
        );
    }
    Ok(observations)
}

/// Use the same current-window quota and upstream-limit evidence as credit recovery,
/// independently of whether automatic credit consumption is enabled.
pub fn observe_cycle(
    row: &Value,
    saved: &Value,
    evidence: &Value,
    at: DateTime<Utc>,
) -> Result<CycleObservation> {
    if row["platform"] != "openai" || row["type"] != "oauth" {
        return Err(Error::new(422, "持续预约仅支持 OpenAI OAuth 账号"));
    }
    let summary = quota::summary_from_result(row, saved);
    let windows = quota::windows_by_key(&summary["ui_windows"]);
    let seven = windows.get("codex_7d").unwrap_or(&Value::Null);
    if saved["success"] != true
        || parse_datetime(&saved["queried_at"]).is_none_or(|stamp| stamp > at)
        || quota::percent(&seven["used_percent"]).is_none()
        || parse_datetime(&seven["reset_at"]).is_none()
    {
        return Err(Error::new(
            422,
            "无法确认 7d 额度周期，请查询用量后重新预约",
        ));
    }
    Ok(CycleObservation {
        row: row.clone(),
        windows: windows.into_iter().map(|(_, window)| window).collect(),
        stopped: credit::rules::depletion_evidence(row, saved, evidence, at).is_object(),
    })
}

pub(super) fn next_cycle(
    observation: &CycleObservation,
    at: DateTime<Utc>,
    previous: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    observation
        .windows
        .iter()
        .filter_map(|window| {
            quota::percent(&window["used_percent"])?;
            let reset = parse_datetime(&window["reset_at"])?;
            let rounded =
                reset.with_nanosecond(0)? + TimeDelta::seconds(i64::from(reset.nanosecond() != 0));
            let due = rounded.checked_add_signed(TimeDelta::seconds(3))?;
            (due > at && previous.is_none_or(|previous| due > previous)).then_some(due)
        })
        .min()
}

pub fn repeat_open(job: &Value) -> bool {
    job["repeat"] == "quota_cycle"
        && matches!(
            string(&job["repeat_state"]),
            "active" | "needs_confirmation"
        )
}

pub(super) fn pending(job: &Value) -> bool {
    PENDING.contains(&string(&job["status"])) || repeat_open(job)
}

const DEPLETED: &str = "7d 额度已满 100% 且存在有效上游 429，连续预约已停止";

fn leaf(data: &Value, jid: &str) -> Result<String> {
    let mut current = jid;
    let mut visited = BTreeSet::new();
    loop {
        if !visited.insert(current) {
            return Err(Error::new(503, "连续预约关联无法读取"));
        }
        let job = data["jobs"]
            .get(current)
            .ok_or_else(|| Error::new(404, "操作不存在"))?;
        match job["next_operation_id"].as_str() {
            Some(next) => current = next,
            None => return Ok(current.to_owned()),
        }
    }
}

impl Operations {
    pub(super) fn stop_repeat(&self, jid: &str, reason: &str, cancelled: bool) -> Result<Value> {
        let job = self.store.transaction(|data| {
            let current = leaf(data, jid)?;
            let job = &mut data["jobs"][&current];
            if repeat_open(job) {
                if cancelled {
                    job["notification_suppressed"] = true.into();
                }
                job["repeat_state"] = "stopped".into();
                job["repeat_reason"] = reason.into();
                if matches!(string(&job["status"]), "queued" | "needs_confirmation") {
                    job["status"] = if !cancelled
                        && job["status"] == "queued"
                        && integer(&job["attempt_count"]).unwrap_or(0) > 0
                        && job["result"]["success"] == false
                    {
                        "completed"
                    } else {
                        "cancelled"
                    }
                    .into();
                    job["reason"] = reason.into();
                }
                job["updated_at"] = crate::compat::datetime(self.backend.now()).into();
            }
            Ok(job.clone())
        })?;
        self.wake.notify_one();
        Ok(self.public(&job, false, 0))
    }

    pub(super) fn pause_repeat(&self, jid: &str, reason: &str) -> Result<()> {
        self.store.transaction(|data| {
            let job = &mut data["jobs"][jid];
            if job["repeat_state"] == "active" {
                job["repeat_state"] = "needs_confirmation".into();
                job["repeat_reason"] = reason.into();
                if job["status"] == "queued" {
                    job["status"] = "needs_confirmation".into();
                    job["reason"] = reason.into();
                }
                job["updated_at"] = crate::compat::datetime(self.backend.now()).into();
            }
            Ok(())
        })
    }

    pub(super) async fn cycle_allowed(&self, job: &Value) -> Result<Option<CycleObservation>> {
        let jid = string(&job["id"]);
        if job["repeat_state"] != "active" {
            return Ok(None);
        }
        let observation = self
            .backend
            .cycle_observation(integer(&job["account_id"]).unwrap(), &self.key(jid)?)
            .await;
        self.apply_cycle_observation(job, observation.as_ref())?;
        Ok(observation.ok().filter(|obs| !obs.stopped))
    }

    fn apply_cycle_observation(
        &self,
        job: &Value,
        observation: std::result::Result<&CycleObservation, &Error>,
    ) -> Result<bool> {
        let jid = string(&job["id"]);
        match observation {
            Ok(observation) if observation.stopped => {
                self.stop_repeat(jid, DEPLETED, false)?;
                Ok(true)
            }
            Ok(_) => Ok(false),
            Err(error) if error.detail["code"] == "account_busy" => Ok(false),
            Err(error) => {
                self.pause_repeat(jid, &crate::security::safe_error(&error.detail, 240))?;
                Ok(true)
            }
        }
    }

    pub(super) async fn prepare_cycles(&self, ops_rev: u64, data: &Arc<Value>) -> Result<bool> {
        {
            let cache = self
                .active_scan_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if cache.rev == ops_rev && !cache.has_active_cycle {
                return Ok(false);
            }
        }
        let mut prepared = false;
        let now = self.backend.now();
        let mut waiting = Vec::new();
        let mut any_due = false;
        let mut has_completed_active = false;
        for job in data["jobs"].as_object().unwrap().values() {
            if job["repeat_state"] != "active" {
                continue;
            }
            if job["status"] == "queued" {
                waiting.push(integer(&job["account_id"]).unwrap());
                if parse_datetime(&job["scheduled_at"]).is_none_or(|due| due <= now) {
                    any_due = true;
                }
            } else if job["status"] == "completed" {
                has_completed_active = true;
            }
        }
        if waiting.is_empty() && !has_completed_active {
            return Ok(false);
        }
        let oauth_rev = self.actions.queries.oauth.0.cache_revision()?;
        let should_poll = !waiting.is_empty()
            && (any_due
                || self
                    .cycle_poll_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_none_or(|(prev_ops, prev_oauth, prev_at)| {
                        prev_ops != ops_rev
                            || prev_oauth != oauth_rev
                            || now >= prev_at + TimeDelta::seconds(2)
                            || now < prev_at
                    }));
        let observations = if should_poll {
            let fetched = self.backend.cycle_observations(&waiting).await;
            if fetched.is_ok() {
                *self
                    .cycle_poll_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some((ops_rev, oauth_rev, now));
            }
            Some(fetched)
        } else {
            None
        };
        let missing = Error::new(404, "账号不存在");
        for job in data["jobs"]
            .as_object()
            .unwrap()
            .values()
            .filter(|job| job["repeat_state"] == "active")
        {
            if job["status"] == "queued" {
                let Some(observations) = &observations else {
                    continue;
                };
                let observation = match observations {
                    Ok(all) => all
                        .get(&integer(&job["account_id"]).unwrap())
                        .map(Result::as_ref)
                        .unwrap_or(Err(&missing)),
                    Err(error) => Err(error),
                };
                prepared |= self.apply_cycle_observation(job, observation)?;
            } else if job["status"] == "completed" {
                prepared |= self.advance_cycle(job).await?;
            }
        }
        Ok(prepared)
    }

    async fn advance_cycle(&self, previous: &Value) -> Result<bool> {
        let _submit = self.submit_lock.lock().await;
        let jid = string(&previous["id"]);
        if self.store.read_shared()?["jobs"][jid]["repeat_state"] != "active" {
            return Ok(false);
        }
        let Some(observation) = self.cycle_allowed(previous).await? else {
            return Ok(self.store.read_shared()?["jobs"][jid]["repeat_state"] != "active");
        };
        let aid = integer(&previous["account_id"]).unwrap();
        let key = self.key(jid)?;
        let Some(due) = next_cycle(
            &observation,
            self.backend.now(),
            parse_datetime(&previous["scheduled_at"]),
        ) else {
            self.pause_repeat(jid, "暂无可用的新周期重置时间，请查询用量后重新预约")?;
            return Ok(true);
        };
        let next_id = id();
        let mut next = json!({"id":next_id,"account_id":aid,"account_name":previous["account_name"],
            "action":"test","payload":previous["payload"],"expected_version":previous["expected_version"],
            "client_id":previous["client_id"],"parent_account_id":previous["parent_account_id"],
            "created_at":crate::compat::datetime(self.backend.now()),"updated_at":crate::compat::datetime(self.backend.now()),"status":"queued","reason":"等待预约时间","result":null,
            "scheduled_at":crate::compat::datetime(due),"repeat":"quota_cycle",
            "repeat_series_id":previous["repeat_series_id"],"repeat_state":"active"});
        next["payload"]["prompt"] = "".into();
        // Pre-register authorization before persisting the successor so a
        // concurrent dispatcher sees the key immediately without holding the
        // mutex across file I/O.
        self.keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(next_id.clone(), key);
        let inserted = match self.store.transaction(|data| {
            let old = &mut data["jobs"][jid];
            if old["repeat_state"] != "active" || old["status"] != "completed" {
                return Ok(false);
            }
            old["repeat_state"] = "continued".into();
            old["next_operation_id"] = next_id.clone().into();
            data["jobs"][&next_id] = next;
            Ok(true)
        }) {
            Ok(inserted) => inserted,
            Err(err) => {
                self.keys
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&next_id);
                return Err(err);
            }
        };
        let mut keys = self.keys.lock().unwrap_or_else(|e| e.into_inner());
        if inserted {
            keys.remove(jid);
        } else {
            keys.remove(&next_id);
        }
        Ok(inserted)
    }

    pub(super) async fn initialize_cycle(&self, job: &mut Value, key: &str) -> Result<()> {
        job["repeat"] = "quota_cycle".into();
        job["repeat_series_id"] = job["id"].clone();
        job["repeat_state"] = "active".into();
        if job["status"] == "needs_confirmation" {
            job["repeat_state"] = "needs_confirmation".into();
            job["repeat_reason"] = job["reason"].clone();
            return Ok(());
        }
        let observation = self
            .backend
            .cycle_observation(integer(&job["account_id"]).unwrap(), key)
            .await;
        let reason = match observation {
            Ok(observation) if observation.stopped => {
                job["repeat_state"] = "stopped".into();
                job["status"] = "cancelled".into();
                DEPLETED.to_owned()
            }
            Ok(observation) => match next_cycle(&observation, self.backend.now(), None) {
                Some(due) => {
                    job["scheduled_at"] = crate::compat::datetime(due).into();
                    job["reason"] = "等待预约时间".into();
                    return Ok(());
                }
                None => "暂无可用的周期重置时间，请查询用量后重新预约".into(),
            },
            Err(error) => crate::security::safe_error(&error.detail, 240),
        };
        if job["repeat_state"] != "stopped" {
            job["repeat_state"] = "needs_confirmation".into();
            job["status"] = "needs_confirmation".into();
        }
        job["reason"] = reason.clone().into();
        job["repeat_reason"] = reason.into();
        Ok(())
    }
}
