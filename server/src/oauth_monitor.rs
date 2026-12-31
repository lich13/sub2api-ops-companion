use crate::{
    actions::Actions,
    compat::{datetime, integer, parse_datetime, string, truthy},
    config_service::ConfigService,
    credit,
    credit::{CreditController, Hooks},
    error::{Error, Result},
    oauth_admission,
    oauth_daily::Schedule,
    oauth_queries::{Coordinator, QueryOptions, Source},
    oauth_state::{OAuthState, Update},
    operations::TestSlots,
    quota, recovery_events, recovery_rules,
};
use chrono::{DateTime, Duration, Utc};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};
use tokio::sync::{watch, Mutex, Semaphore};

type Inventory = (Option<Instant>, Arc<Vec<Value>>);

pub trait RecoveryHooks: Hooks {
    fn model_notification(&self, _job_id: &str, _suppressed: bool) -> Result<()> {
        Ok(())
    }
    fn model_recovery(
        &self,
        id: i64,
        fingerprint: String,
        attempt: i64,
    ) -> BoxFuture<'_, Result<Value>>;
}
#[derive(Clone)]
pub struct Monitor {
    pub actions: Actions,
    pub store: OAuthState,
    pub config: ConfigService,
    pub queries: Coordinator,
    pub hooks: Arc<dyn RecoveryHooks>,
    pub credits: CreditController,
    pub slots: TestSlots,
    pub budget: Arc<Semaphore>,
    pub clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    pub schedule: Schedule,
    pub(crate) cycle: Arc<Mutex<()>>,
    inventory: Arc<Mutex<Inventory>>,
    pub(crate) early_reset: Arc<Mutex<crate::oauth_early_reset::State>>,
    pub(crate) workers: Arc<Mutex<BTreeMap<i64, tokio::task::JoinHandle<Result<Value>>>>>,
    daily: Arc<Mutex<Option<tokio::task::JoinHandle<Result<()>>>>>,
    closed: Arc<AtomicBool>,
}
impl Monitor {
    pub fn new(
        actions: Actions,
        config: ConfigService,
        queries: Coordinator,
        hooks: Arc<dyn RecoveryHooks>,
        credits: CreditController,
        slots: TestSlots,
        budget: Arc<Semaphore>,
    ) -> Self {
        let store = actions.queries.oauth.clone();
        Self {
            schedule: Schedule::new(store.clone()),
            store,
            actions,
            config,
            queries,
            hooks,
            credits,
            slots,
            budget,
            clock: Arc::new(Utc::now),
            cycle: Arc::new(Mutex::new(())),
            inventory: Arc::new(Mutex::new((None, Arc::new(vec![])))),
            early_reset: Arc::new(Mutex::new(crate::oauth_early_reset::State::default())),
            workers: Arc::new(Mutex::new(BTreeMap::new())),
            daily: Arc::new(Mutex::new(None)),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }
    pub fn now(&self) -> DateTime<Utc> {
        (self.clock)()
    }
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire) || self.actions.supervisor.is_stopping()
    }
    pub(crate) fn processing(&self, id: i64) -> bool {
        self.workers
            .try_lock()
            .map(|workers| workers.contains_key(&id))
            .unwrap_or(true)
    }
    pub fn shared_state(&self) -> Result<Arc<Value>> {
        self.store.shared_snapshot()
    }
    pub fn generation(&self, id: i64) -> Result<i64> {
        Ok(credit::generation(self.shared_state()?.as_ref(), id))
    }
    pub fn model(&self) -> Result<String> {
        Ok(string(&self.config.current()?["oauth_recovery_test_model_id"]).to_owned())
    }
    pub fn audit(&self, event: &str, value: Value) {
        self.actions.audit(event, value);
    }
    pub async fn row(&self, id: i64) -> Result<Value> {
        credit::account_with_last_success(&self.actions.queries.db, id).await
    }
    pub fn lease(&self, row: &Value) -> Result<crate::account_locks::Lease> {
        self.actions.locks.try_account(row)
    }
    pub async fn inventory(&self, refresh: bool) -> Result<Arc<Vec<Value>>> {
        let mut cache = self.inventory.lock().await;
        if refresh || cache.0.is_none_or(|at| at.elapsed().as_secs() >= 60) {
            let mut rows = self
                .actions
                .queries
                .db
                .all_with_columns(
                    |cols| {
                        credit::account_select_sql(
                            cols,
                            true,
                            "AND lower(coalesce(platform,''))='openai' AND lower(coalesce(type,''))='oauth' ORDER BY id",
                        )
                    },
                    &[],
                )
                .await?;
            for row in &mut rows {
                let fp = oauth_admission::credential_fingerprint(row);
                let identity = credit::identity(row);
                let plan = quota::account_plan(row);
                if let Some(obj) = row.as_object_mut() {
                    obj.insert("credential_fingerprint".into(), Value::String(fp));
                    obj.entry("account_identity").or_insert(identity);
                    if !truthy(obj.get("quota_plan_type").unwrap_or(&Value::Null)) {
                        obj.insert("quota_plan_type".into(), Value::String(plan));
                    }
                    obj.shift_remove("credentials");
                }
            }
            self.config.reconcile(&rows).await?;
            self.initialize_queries(&rows)?;
            self.queries.retain_accounts(&rows);
            *cache = (Some(Instant::now()), Arc::new(rows));
        }
        Ok(cache.1.clone())
    }
    fn initialize_queries(&self, rows: &[Value]) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let shared = self.store.shared_snapshot()?;
        if rows.iter().all(|row| {
            let id = integer(&row["id"]).unwrap_or(0).to_string();
            shared["scheduler"][&id]["quota_query"].is_object()
        }) {
            return Ok(());
        }
        self.store.transaction(|state| {
            for row in rows {
                let id = integer(&row["id"]).unwrap_or(0).to_string();
                let saved = state["oauth_results"][&id].clone();
                let meta = &mut state["scheduler"][&id];
                if !meta.is_object() {
                    *meta = json!({});
                }
                if meta["quota_query"].is_object() {
                    continue;
                }
                let mut query = crate::oauth_state::query_metadata(meta, &saved)?;
                let last = [
                    &meta["last_attempt_at"],
                    &meta["last_success_at"],
                    &saved["queried_at"],
                ]
                .into_iter()
                .filter_map(parse_datetime)
                .max();
                if let Some(last) = last {
                    query["last_query_at"] = datetime(last).into();
                    query["automatic_attempts"] = json!([datetime(last)]);
                }
                if !recovery_events::auth_code(string(&meta["last_error_code"])).is_empty() {
                    query["auth_fingerprint"] = oauth_admission::credential_fingerprint(row).into();
                }
                meta["quota_query"] = query;
            }
            Ok(())
        })
    }
    #[cfg(test)]
    pub(crate) async fn live_rows<'a>(
        &self,
        rows: &'a [Value],
    ) -> Result<Vec<std::borrow::Cow<'a, Value>>> {
        let state = self.shared_state()?;
        self.live_rows_with_state(rows, &state).await
    }
    async fn live_rows_with_state<'a>(
        &self,
        rows: &'a [Value],
        state: &Value,
    ) -> Result<Vec<std::borrow::Cow<'a, Value>>> {
        if rows.is_empty() {
            return Ok(vec![]);
        }
        let now = self.now();
        let needs_live = |task: &Value| -> bool {
            if !truthy(task) || credit::rules::manual(task) {
                return false;
            }
            match string(&task["stage"]) {
                "waiting" | "confirming" | "resetting" | "uncertain" | "testing" | "restoring"
                | "retry" => true,
                "blocked" | "manual" => {
                    truthy(&task["owns_pause"])
                        || truthy(&task["degradation_pending"])
                        || credit::rules::expired(task, now)
                        || (!truthy(&task["completed_at"]) && !truthy(&task["credit_gate_skipped"]))
                }
                "finished" | "recovered" | "closed" => false,
                _ => true,
            }
        };
        let ids = rows
            .iter()
            .filter_map(|v| integer(&v["id"]))
            .filter(|id| needs_live(&state["scheduler"][id.to_string()]["auto_reset_credit"]))
            .collect::<Vec<_>>();
        if ids.is_empty() {
            return Ok(rows.iter().map(std::borrow::Cow::Borrowed).collect());
        }
        // Credit ownership can change between inventory refreshes. Refresh
        // those accounts while keeping ordinary idle ticks on the cache.
        let projection=self.actions.queries.db.all("SELECT id,updated_at,status,schedulable,rate_limited_at,rate_limit_reset_at,temp_unschedulable_until,temp_unschedulable_reason,overload_until,expires_at,auto_pause_on_expired,extra AS recovery_extra FROM accounts WHERE deleted_at IS NULL AND platform='openai' AND type='oauth' AND id=ANY($1) ORDER BY id",&[crate::db::Param::Ints(ids)]).await?;
        let mut by_id = projection
            .into_iter()
            .filter_map(|row| integer(&row["id"]).map(|id| (id, row)))
            .collect::<BTreeMap<_, _>>();
        let mut live = vec![];
        for original in rows {
            let id = integer(&original["id"]).unwrap_or(0);
            let task = &state["scheduler"][id.to_string()]["auto_reset_credit"];
            if !needs_live(task) {
                live.push(std::borrow::Cow::Borrowed(original));
                continue;
            }
            if let Some(mut current) = by_id.remove(&id) {
                let mut row = original.clone();
                let extra = current
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("recovery_extra")
                    .unwrap_or(json!({}));
                row.as_object_mut()
                    .unwrap()
                    .extend(current.as_object().unwrap().clone());
                row["extra"] = extra;
                live.push(std::borrow::Cow::Owned(row));
            }
        }
        Ok(live)
    }
    pub async fn startup(&self) -> Result<()> {
        self.shared_state()?;
        self.store.recover_interrupted(None)?;
        self.inventory(true).await?;
        self.schedule.startup(&self.config.current()?, self.now())?;
        Ok(())
    }
    pub fn waiting(
        &self,
        id: i64,
        reason: &str,
        until: Option<DateTime<Utc>>,
        generation: i64,
    ) -> Result<()> {
        let until = until.map(datetime).unwrap_or_default();
        let snapshot = self.shared_state()?;
        let intent = &snapshot["scheduler"][id.to_string()]["recovery_intent"];
        if intent["waiting_reason"] == reason && string(&intent["waiting_until"]) == until {
            return Ok(());
        }
        self.store.transaction(|state| {
            if credit::generation(state, id) != generation {
                return Ok(());
            }
            let intent = &mut state["scheduler"][id.to_string()]["recovery_intent"];
            if intent.is_object()
                && !matches!(
                    string(&intent["status"]),
                    "recovered" | "blocked" | "auth_failed" | "cancelled" | "retry_exhausted"
                )
            {
                intent["waiting_reason"] = reason.into();
                intent["waiting_until"] = until.into();
            }
            Ok(())
        })
    }
    pub(crate) fn idle_schedule_delay(
        &self,
        default_interval: std::time::Duration,
        real_wall_clock: bool,
    ) -> Option<std::time::Duration> {
        if !real_wall_clock {
            return Some(default_interval);
        }
        if self.workers.try_lock().map_or(true, |w| !w.is_empty())
            || self.daily.try_lock().map_or(true, |d| d.is_some())
        {
            return Some(default_interval);
        }
        let Ok(config) = self.config.current_shared() else {
            return Some(default_interval);
        };
        if config["oauth_recovery_monitor_enabled"] == true
            || config["oauth_early_reset_enabled"] == true
            || config["oauth_auto_reset_credit_enabled"] == true
        {
            return Some(default_interval);
        }
        let Ok(state) = self.shared_state() else {
            return Some(default_interval);
        };
        let now = self.now();
        if state["daily_test"]["batches"]
            .as_object()
            .into_iter()
            .flatten()
            .any(|(_, b)| b["status"] == "queued" || b["status"] == "running")
        {
            return Some(default_interval);
        }
        let has_active_scheduler =
            state["scheduler"]
                .as_object()
                .into_iter()
                .flatten()
                .any(|(_, meta)| {
                    let intent = &meta["recovery_intent"];
                    let active_intent = intent.is_object()
                        && !matches!(
                            string(&intent["status"]),
                            "" | "recovered"
                                | "blocked"
                                | "auth_failed"
                                | "cancelled"
                                | "retry_exhausted"
                        );
                    let task = &meta["auto_reset_credit"];
                    let active_credit = truthy(task)
                        && !credit::rules::manual(task)
                        && !matches!(string(&task["stage"]), "finished" | "recovered" | "closed")
                        && (!matches!(string(&task["stage"]), "blocked" | "manual")
                            || truthy(&task["owns_pause"])
                            || truthy(&task["degradation_pending"])
                            || credit::rules::expired(task, now)
                            || (!truthy(&task["completed_at"])
                                && !truthy(&task["credit_gate_skipped"])));
                    active_intent || active_credit
                });
        if has_active_scheduler {
            Some(default_interval)
        } else {
            Some(std::time::Duration::from_secs(15))
        }
    }
    pub async fn tick(&self) -> Result<()> {
        self.tick_inner(true).await
    }
    pub(crate) async fn tick_background(&self) -> Result<()> {
        self.tick_inner(false).await
    }
    async fn tick_inner(&self, force_schedule: bool) -> Result<()> {
        if self.is_closed() {
            return Ok(());
        }
        let (config, limits) = self.config.current_with_limits()?;
        let now = self.now();
        // In background runtime mode, the dedicated `daily` task drives `schedule.tick`
        // at exact `next_run_at` wakeups; only invoke it here when called directly (tests)
        // or if a scheduled daily window has already arrived.
        let should_tick_schedule = force_schedule || {
            match self.shared_state() {
                Ok(snap) => {
                    let daily = &snap["daily_test"];
                    if !daily.is_object() {
                        true
                    } else if daily["enabled"] == false {
                        false
                    } else {
                        parse_datetime(&daily["next_run_at"]).is_none_or(|due| now >= due)
                    }
                }
                Err(_) => true,
            }
        };
        if should_tick_schedule {
            self.schedule.tick(&config, now)?;
        }
        let Ok(_cycle) = self.cycle.try_lock() else {
            return Ok(());
        };
        let completed = {
            let mut workers = self.workers.lock().await;
            let ids = workers
                .iter()
                .filter(|(_, handle)| handle.is_finished())
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            ids.into_iter()
                .filter_map(|id| workers.remove(&id).map(|handle| (id, handle)))
                .collect::<Vec<_>>()
        };
        for (id, handle) in completed {
            if !matches!(handle.await, Ok(Ok(_))) {
                self.store.recover_interrupted(Some(id))?;
            }
        }
        {
            let mut daily = self.daily.lock().await;
            if daily.as_ref().is_some_and(|handle| handle.is_finished()) {
                let handle = daily.take().unwrap();
                if !matches!(handle.await, Ok(Ok(()))) {
                    self.audit(
                        "oauth_daily_test_error",
                        json!({"error_code":"daily_cycle_failed"}),
                    );
                }
            }
        }
        let inventory = self.inventory(false).await?;
        let pre_state = self.shared_state()?;
        let all_live = self.live_rows_with_state(&inventory, &pre_state).await?;
        self.credits.sweep(&all_live, now).await?;
        self.tick_early_reset(&all_live, &config, now, limits.usage + limits.recovery)
            .await?;
        let state_after_early = self.shared_state()?;
        let methods = recovery_rules::MethodIndex::from_config(&config);
        let rows = all_live
            .into_iter()
            .filter(|row| {
                let id = integer(&row["id"]).unwrap_or(0);
                methods.method(id).is_some()
                    && !crate::oauth_early_reset::pending(
                        &state_after_early["scheduler"][id.to_string()]["recovery_intent"],
                    )
            })
            .collect::<Vec<_>>();
        let enabled = config["oauth_recovery_monitor_enabled"] != false;
        self.queries.observe_gates(
            &rows,
            &state_after_early["oauth_results"],
            &state_after_early["scheduler"],
            now,
        )?;
        let state = if enabled {
            recovery_events::discover(&self.store, &rows, &config, now)?;
            self.shared_state()?
        } else {
            state_after_early
        };
        let mut candidates = recovery_rules::candidates(
            &rows,
            &state["oauth_results"],
            &state["scheduler"],
            now,
            enabled,
        )?;
        candidates.retain(|item| {
            let credit = &state["scheduler"][integer(&item["account_id"]).unwrap_or(0).to_string()]
                ["auto_reset_credit"];
            !((truthy(&credit["owns_pause"])
                || truthy(&credit["attempt_at"]) && credit["stage"] != "finished")
                && !matches!(string(&credit["stage"]), "recovered" | "closed"))
        });
        let limit = limits.usage + limits.recovery;
        let mut workers = self.workers.lock().await;
        let mut cycle_results = BTreeMap::new();
        if self.is_closed() {
            return Ok(());
        }
        let queued = candidates
            .iter()
            .filter_map(|item| integer(&item["account_id"]))
            .filter(|id| !workers.contains_key(id))
            .skip(limit.saturating_sub(workers.len()))
            .collect::<BTreeSet<_>>();
        let mut waiting = Update::default();
        let mut generations = BTreeMap::new();
        let mut methods = BTreeMap::new();
        for row in &rows {
            let id = integer(&row["id"]).unwrap_or(0);
            if workers.contains_key(&id) {
                continue;
            }
            let meta = &state["scheduler"][id.to_string()];
            let intent = &meta["recovery_intent"];
            if !intent.is_object()
                || matches!(
                    string(&intent["status"]),
                    "cancelled" | "recovered" | "blocked" | "auth_failed" | "retry_exhausted"
                )
            {
                continue;
            }
            let saved = quota::latest_result(row, &state["oauth_results"][id.to_string()], now);
            let (mut reason, mut until) =
                oauth_admission::automatic_gate(row, &saved, meta, now, false, false)?;
            if matches!(reason, "query_cooldown" | "query_budget" | "query_backoff")
                && recovery_rules::quota_ready(row, &saved, meta, now)
            {
                reason = "";
                until = None;
            }
            let retry_reason = match string(&intent["waiting_reason"]) {
                value @ ("model_cooldown"
                | "model_busy"
                | "test_slots"
                | "model_verification_pending") => value,
                _ => "verification_backoff",
            };
            let boundary = recovery_rules::reset_not_before(row, &saved, meta, now);
            let retry = parse_datetime(&intent["next_retry_at"]);
            if let Some((at, bound)) = [
                (until, reason),
                (boundary, "waiting_reset"),
                (retry, retry_reason),
            ]
            .into_iter()
            .filter_map(|(at, why)| at.filter(|at| *at > now).map(|at| (at, why)))
            .max()
            {
                reason = bound;
                until = Some(at);
            } else if matches!(
                string(&intent["waiting_reason"]),
                "account_busy" | "query_slots" | "test_slots" | "incomplete_quota"
            ) {
                reason = string(&intent["waiting_reason"]);
                until = None;
            } else if queued.contains(&id) {
                reason = "worker_slots";
                until = None;
            } else if reason.is_empty() {
                until = None;
            }
            let mut next = intent.clone();
            next["waiting_reason"] = reason.into();
            next["waiting_until"] = json!(until.map(datetime));
            if &next != intent {
                waiting
                    .scheduler
                    .insert(id, json!({"recovery_intent":next}));
                generations.insert(
                    id,
                    integer(&meta["manual_control"]["generation"]).unwrap_or(0),
                );
                methods.insert(
                    id,
                    integer(&meta["recovery_method_generation"]).unwrap_or(0),
                );
            }
        }
        let waiting_committed = !waiting.scheduler.is_empty();
        if waiting_committed {
            waiting.generations = Some(generations);
            waiting.methods = Some(methods);
            self.store.commit(waiting)?;
        }
        for item in candidates {
            if self.is_closed() {
                break;
            }
            let id = integer(&item["account_id"]).unwrap_or(0);
            if workers.contains_key(&id) {
                continue;
            }
            if workers.len() >= limit {
                continue;
            }
            let this = self.clone();
            let (send, receive) = watch::channel(None);
            cycle_results.insert(id, receive);
            workers.insert(
                id,
                self.actions
                    .supervisor
                    .spawn_result("oauth_worker", async move {
                        let result = this.run_item(item, Source::Automatic, true).await;
                        let receipt = result.as_ref().cloned().unwrap_or_else(|_| {
                        json!({"success":false,"skipped":true,"error_code":"recovery_uncertain"})
                    });
                        let _ = send.send(Some(receipt));
                        result
                    }),
            );
        }
        drop(workers);
        let mut credit_rows = rows;
        credit_rows.sort_by_key(|row| {
            let id = integer(&row["id"]).unwrap_or(0);
            (
                string(&state["scheduler"][id.to_string()]["auto_reset_credit"]["next_at"])
                    .to_owned(),
                id,
            )
        });
        let credit_state = if waiting_committed {
            self.shared_state()?
        } else {
            state
        };
        let prefetched_depletion = self
            .credits
            .depletion_batch_for(&credit_rows, now, &credit_state)
            .await?;
        for row in credit_rows {
            let id = integer(&row["id"]).unwrap_or(0);
            {
                let workers = self.workers.lock().await;
                if self.is_closed() {
                    break;
                }
                if workers.contains_key(&id) || workers.len() >= limit {
                    continue;
                }
            }
            if self
                .credits
                .candidate_ready_with_depletion(&row, now, Some(&prefetched_depletion))
                .await?
            {
                let mut workers = self.workers.lock().await;
                if self.is_closed() {
                    break;
                }
                if workers.contains_key(&id) || workers.len() >= limit {
                    continue;
                }
                let this = self.clone();
                let row = row.into_owned();
                workers.insert(
                    id,
                    self.actions
                        .supervisor
                        .spawn_result("credit_worker", async move {
                            this.credits.run_account(&row, this.now()).await?;
                            Ok(json!({}))
                        }),
                );
            }
        }
        {
            let mut daily = self.daily.lock().await;
            if !self.is_closed() && daily.is_none() {
                if let Some(batch) = self.schedule.claim(&config, now)? {
                    let this = self.clone();
                    *daily = Some(self.actions.supervisor.spawn_result(
                        "daily_worker",
                        async move {
                            this.run_daily_with_recovery(batch, inventory, cycle_results)
                                .await
                        },
                    ));
                }
            }
        }
        Ok(())
    }
    pub async fn run_item(
        &self,
        mut item: Value,
        source: Source,
        recovery_enabled: bool,
    ) -> Result<Value> {
        if self.is_closed() {
            return Ok(json!({"success":false,"skipped":true,"error_code":"service_stopping"}));
        }
        let started = Instant::now();
        let id = integer(&item["account_id"]).ok_or_else(Error::invalid)?;
        let row = self.row(id).await?;
        item["row"] = row.clone();
        let generation = self.generation(id)?;
        let Ok(_permit) = self.budget.clone().try_acquire_owned() else {
            self.waiting(id, "worker_slots", None, generation)?;
            return Ok(json!({"success":false,"skipped":true,"error_code":"worker_slots"}));
        };
        let lease = match self.lease(&row) {
            Ok(lease) => lease,
            Err(e) if e.status.as_u16() == 409 => {
                self.waiting(
                    id,
                    "account_busy",
                    Some(self.now() + Duration::seconds(2)),
                    generation,
                )?;
                return Ok(json!({"success":false,"skipped":true,"error_code":"account_busy"}));
            }
            Err(e) => return Err(e),
        };
        let key = self.store.admin_token()?;
        if key.is_empty() {
            return Ok(
                json!({"success":false,"error_code":"admin_token_missing","error":"尚未设置管理员凭据"}),
            );
        }
        let config = self.config.current()?;
        let method_generation = integer(
            &self.shared_state()?["scheduler"][id.to_string()]["recovery_method_generation"],
        )
        .unwrap_or(0);
        let result = if truthy(&item["reuse_quota"]) {
            item["reuse_quota"].clone()
        } else {
            self.queries
                .query_prepared(
                    row,
                    &key,
                    QueryOptions {
                        source,
                        reason: string(&item["reason"]).into(),
                        at: self.now(),
                        requested_at: Some(started),
                        timeout: crate::oauth_queries::AUTOMATIC_TIMEOUT,
                        generation: Some(generation),
                    },
                )
                .await
        };
        if generation != self.generation(id)? {
            return Ok(json!({"success":false,"skipped":true,"error_code":"manual_intervention"}));
        }
        let current = self.shared_state()?;
        let (mut update, intent, depleted) = recovery_events::quota_update(
            &item,
            &result,
            &current,
            self.now(),
            recovery_enabled,
            truthy(&item["reuse_quota"]),
        );
        update.generations = Some(BTreeMap::from([(id, generation)]));
        update.methods = Some(BTreeMap::from([(id, method_generation)]));
        self.store.commit(update)?;
        let tested = if let Some(intent) = intent {
            if let Some(method) = recovery_rules::method(&config, id) {
                self.verify_recovery(
                    id,
                    &intent,
                    &result,
                    generation,
                    method_generation,
                    method,
                    lease,
                    None,
                )
                .await?
            } else {
                drop(lease);
                Value::Null
            }
        } else {
            drop(lease);
            Value::Null
        };
        Ok(
            json!({"account_id":id,"success":truthy(&result["success"]),"usage":result,"test":tested,"depleted":depleted,"recovered":tested["recovered"]==true,"reused":truthy(&item["reuse_quota"]),"duration_ms":started.elapsed().as_millis()}),
        )
    }
    pub async fn deliver(&self) -> Result<()> {
        if self.is_closed() {
            return Ok(());
        }
        let config = self.config.bark.runtime();
        if !config.valid {
            return Ok(());
        }
        let events = self.shared_state()?["pending_events"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in events {
            let state = self.shared_state()?;
            let event = &state["pending_events"][&key];
            if !event.is_object() {
                continue;
            }
            if !config.enabled {
                self.store
                    .mark_delivered(std::slice::from_ref(event), true, self.now())?;
                if let Some(job) = event["model_test_job_id"].as_str() {
                    if self.hooks.model_notification(job, true).is_err() {
                        eprintln!("detection_log_diagnostic reason=notification_write_failed");
                    }
                }
            } else {
                let delivered = self
                    .config
                    .bark
                    .notify_oauth(std::slice::from_ref(event), Some(&config))
                    .await;
                self.store.mark_delivered(&delivered, false, self.now())?;
                for event in &delivered {
                    if let Some(job) = event["model_test_job_id"].as_str() {
                        if self.hooks.model_notification(job, false).is_err() {
                            eprintln!("detection_log_diagnostic reason=notification_write_failed");
                        }
                    }
                }
            }
        }
        Ok(())
    }
    pub async fn drain(&self, seconds: u64) {
        self.closed.store(true, Ordering::Release);
        let drain_workers = async {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(seconds), async {
                loop {
                    let idle = self
                        .workers
                        .lock()
                        .await
                        .values()
                        .all(|task| task.is_finished())
                        && self
                            .daily
                            .lock()
                            .await
                            .as_ref()
                            .is_none_or(|task| task.is_finished());
                    if idle {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            })
            .await;
            let workers = std::mem::take(&mut *self.workers.lock().await);
            let daily = self.daily.lock().await.take();
            for task in workers.values() {
                task.abort();
            }
            if let Some(task) = &daily {
                task.abort();
            }
            for (_, task) in workers {
                let _ = task.await;
            }
            if let Some(task) = daily {
                let _ = task.await;
            }
        };
        tokio::join!(drain_workers, self.queries.drain(seconds));
    }
}
