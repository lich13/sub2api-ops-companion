use crate::{
    account_locks::AccountLocks,
    account_templates::Templates,
    actions::Actions,
    bark::Bark,
    capacity_alerts::CapacityAlerts,
    config_service::ConfigService,
    credit::CreditController,
    db::Database,
    error::{Error, Result},
    fingerprint_bank::FingerprintBank,
    keepalive::Keepalive,
    model_detection::Detection,
    model_tests::ModelTests,
    oauth_monitor::Monitor,
    oauth_queries::Coordinator,
    oauth_state::OAuthState,
    operations::Operations,
    operations::{DiskLease, TestSlots},
    proxy_diagnostics::ProxyDiagnostics,
    queries::Queries,
    runtime_hooks::Hooks,
    settings::Settings,
    upstream::Upstream,
};
use serde_json::{json, Value};
use std::{
    future::{Future, IntoFuture},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tokio::{
    sync::{watch, Semaphore},
    task::JoinHandle,
};

fn startup<T>(stage: &'static str, result: Result<T>) -> Result<T> {
    if let Err(error) = &result {
        eprintln!(
            "Sub2Ops startup stage {stage} failed ({})",
            error.status.as_u16()
        );
    }
    result
}

pub struct Runtime {
    pub settings: Arc<Settings>,
    pub db: Database,
    pub upstream: Upstream,
    pub actions: Actions,
    pub config: ConfigService,
    pub monitor: Monitor,
    pub tests: ModelTests,
    pub detection: Detection,
    pub keepalive: Keepalive,
    pub operations: Arc<Operations>,
    pub priorities: Arc<crate::priority_orders::PriorityOrders>,
    pub(crate) proxies: ProxyDiagnostics,
    pub(crate) sub2api_config: crate::sub2api_config::service::Service,
    pub(crate) key_quota: crate::key_quota::Service,
    /// Set by `serve` when settlement is enabled.
    pub(crate) settlement: OnceLock<Arc<::settlement::Embedded>>,
    /// Set with it when the App has an administrator; see `settlement_admin`.
    pub settlement_admin: OnceLock<Arc<dyn crate::settlement_admin::Admin>>,
    pub slots: TestSlots,
    pub budget: Arc<Semaphore>,
    pub(crate) closing: AtomicBool,
    pub(crate) snapshot: tokio::sync::Mutex<crate::snapshot::Cache>,
    pub(crate) cache_epoch: AtomicU64,
    pub(crate) stats_epoch: AtomicU64,
    pub(crate) quota_batch: Mutex<Value>,
    pub(crate) quota_task: Mutex<Option<JoinHandle<()>>>,
    pub(crate) usage_flights:
        Mutex<std::collections::BTreeMap<i64, crate::manual_actions::UsageFlight>>,
    pub(crate) requests: crate::tasks::Tasks,
    real_wall_clock: bool,
    last_orphan_reconcile: Mutex<Option<std::time::Instant>>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    stop: watch::Sender<bool>,
    _instance: DiskLease,
}

fn clamp_due(
    due: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
    real_wall_clock: bool,
) -> Duration {
    if !real_wall_clock {
        return Duration::from_secs(2);
    }
    (due - now)
        .to_std()
        .unwrap_or(Duration::from_millis(50))
        .clamp(Duration::from_millis(50), Duration::from_secs(300))
}

/// Delay until the earliest pending notice is due: at once when one is already due
/// or Bark is disabled, `None` when nothing is pending.
fn pending_notice_delay<'a>(
    pending: impl IntoIterator<Item = &'a Value>,
    bark_enabled: bool,
    now: chrono::DateTime<chrono::Utc>,
    real_wall_clock: bool,
) -> Option<Duration> {
    let mut earliest: Option<chrono::DateTime<chrono::Utc>> = None;
    for notice in pending {
        if !bark_enabled {
            return Some(Duration::from_millis(100));
        }
        match crate::compat::parse_datetime(&notice["next_at"]) {
            Some(due) if due > now => earliest = Some(earliest.map_or(due, |prev| prev.min(due))),
            _ => return Some(Duration::from_millis(100)),
        }
    }
    earliest.map(|due| clamp_due(due, now, real_wall_clock))
}

fn disposition_schedule_delay(
    snap: &Value,
    bark_valid: bool,
    bark_enabled: bool,
    now: chrono::DateTime<chrono::Utc>,
    real_wall_clock: bool,
) -> Option<Duration> {
    if !bark_valid {
        return None;
    }
    pending_notice_delay(
        snap["disposition_notifications"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(_, notice)| notice)
            .filter(|notice| {
                matches!(crate::compat::string(&notice["status"]), "queued" | "retry")
            }),
        bark_enabled,
        now,
        real_wall_clock,
    )
}

impl Runtime {
    pub async fn new(settings: Settings) -> Result<Arc<Self>> {
        Self::new_inner(
            settings,
            Arc::new(chrono::Utc::now),
            Arc::new(std::time::Instant::now),
            true,
        )
        .await
    }

    /// Share the scheduler clock before constructing hooks and task owners.
    pub async fn new_with_clock(
        settings: Settings,
        clock: Arc<dyn Fn() -> chrono::DateTime<chrono::Utc> + Send + Sync>,
    ) -> Result<Arc<Self>> {
        Self::new_inner(settings, clock, Arc::new(std::time::Instant::now), false).await
    }

    /// Keep cache expiry monotonic while allowing deterministic lifecycle tests.
    pub async fn new_with_clocks(
        settings: Settings,
        clock: Arc<dyn Fn() -> chrono::DateTime<chrono::Utc> + Send + Sync>,
        monotonic: Arc<dyn Fn() -> std::time::Instant + Send + Sync>,
    ) -> Result<Arc<Self>> {
        Self::new_inner(settings, clock, monotonic, false).await
    }

    async fn new_inner(
        settings: Settings,
        clock: Arc<dyn Fn() -> chrono::DateTime<chrono::Utc> + Send + Sync>,
        monotonic: Arc<dyn Fn() -> std::time::Instant + Send + Sync>,
        real_wall_clock: bool,
    ) -> Result<Arc<Self>> {
        let settings = Arc::new(settings);
        for (resource, path) in [
            ("oauth_state", settings.usage_path.clone()),
            ("oauth_config", settings.oauth_path.clone()),
            ("bark_config", settings.bark_path.clone()),
            ("connection_config", settings.connection_path.clone()),
            ("keepalive", settings.keepalive_path.clone()),
            ("audit", settings.audit_path.clone()),
            (
                "priority_orders_v2",
                settings
                    .usage_path
                    .with_file_name("account-priority-orders-v2.json"),
            ),
            (
                "operations",
                settings
                    .usage_path
                    .with_file_name("account-operations.json"),
            ),
            (
                "capacity",
                settings
                    .usage_path
                    .with_file_name("capacity-alert-state.json"),
            ),
            (
                "model_tests",
                settings.data_dir().join("model-test-results.json"),
            ),
            (
                "detection",
                settings.data_dir().join("model-detection-state.json"),
            ),
            (
                "fingerprints",
                settings.data_dir().join("modeltrace-bank-state.json"),
            ),
            (
                "templates",
                settings.data_dir().join("account-templates.json"),
            ),
            (
                "key_quota_config",
                settings.data_dir().join("api-key-quota-config.json"),
            ),
            (
                "model_cache",
                settings.data_dir().join("account-model-cache.json"),
            ),
            (
                "lm_detector_state",
                settings.data_dir().join("lm-detector").join("state.json"),
            ),
        ] {
            crate::store::diagnose_permissions(&path, resource);
        }
        let instance = DiskLease::try_acquire(&settings.usage_path, "companion-instance")?;
        let db = Database::open(&settings.database_url).await?;
        let upstream = startup(
            "upstream",
            Upstream::with_clock(settings.clone(), clock.clone()),
        )?;
        let oauth = OAuthState::new(settings.usage_path.clone());
        let queries = Queries {
            db: db.clone(),
            oauth,
        };
        let templates = Templates::new(settings.data_dir().join("account-templates.json"));
        let mut actions = Actions::new(
            queries.clone(),
            upstream.clone(),
            AccountLocks::default(),
            templates,
            settings.clone(),
        )?;
        actions.clock = clock.clone();
        actions.priorities.clock = clock.clone();
        actions.candidates =
            crate::model_candidates::Candidates::with_clock(actions.supervisor.clone(), monotonic)
                .persisted(&settings)?;
        let mut bark = Bark::new(settings.clone())?;
        bark.supervise(actions.supervisor.clone());
        let mut config = ConfigService::new(settings.clone(), bark.clone(), queries);
        config.clock = clock.clone();
        let hooks = Arc::new(Hooks(OnceLock::new()));
        let config_for_slots = config.clone();
        let slots = TestSlots::new(Arc::new(move || {
            Ok(config_for_slots.concurrency()?.recovery)
        }));
        let config_for_queries = config.clone();
        let mut coordinator = Coordinator::new(
            actions.clone(),
            Arc::new(move || Ok(config_for_queries.concurrency()?.usage)),
        );
        coordinator.clock = clock.clone();
        let budget = Arc::new(Semaphore::new(24));
        let mut credits = CreditController::new(
            actions.clone(),
            coordinator.clone(),
            hooks.clone(),
            slots.clone(),
            budget.clone(),
        );
        credits.clock = clock.clone();
        let mut monitor = Monitor::new(
            actions.clone(),
            config.clone(),
            coordinator,
            hooks.clone(),
            credits,
            slots.clone(),
            budget.clone(),
        );
        monitor.clock = clock.clone();
        let mut bank = startup(
            "fingerprints",
            FingerprintBank::with_clock(settings.clone(), clock.clone()),
        )?;
        bank.supervise(actions.supervisor.clone());
        let mut tests = ModelTests::new(actions.clone(), bank, hooks.clone(), budget.clone());
        tests.clock = clock.clone();
        tests.lm_bank.clock = clock.clone();
        let mut capacity = CapacityAlerts::new(db.clone(), &settings);
        capacity.clock = clock.clone();
        let mut detection = Detection::new(
            actions.clone(),
            tests.clone(),
            monitor.clone(),
            capacity,
            bark,
        );
        detection.clock = clock.clone();
        let operations = startup(
            "operations",
            Operations::new_deferred(actions.clone(), hooks.clone(), budget.clone()),
        )?;
        let keepalive = Keepalive::new(detection.clone(), operations.clone(), budget.clone());
        let priorities =
            crate::priority_orders::PriorityOrders::new(actions.clone(), operations.clone());
        let proxies = ProxyDiagnostics::new(actions.clone());
        let mut key_quota = startup(
            "key_quota",
            crate::key_quota::Service::new(settings.data_dir().join("api-key-quota-config.json")),
        )?;
        key_quota.clock = clock;
        key_quota.supervise(actions.supervisor.clone());
        let requests = crate::tasks::Tasks::supervised(actions.supervisor.clone());
        let (stop, _) = watch::channel(false);
        let runtime = Arc::new(Self {
            settings,
            db,
            upstream,
            actions,
            config,
            monitor,
            tests,
            detection,
            keepalive,
            operations,
            priorities,
            proxies,
            sub2api_config: Default::default(),
            key_quota,
            settlement: OnceLock::new(),
            settlement_admin: OnceLock::new(),
            slots,
            budget,
            closing: AtomicBool::new(false),
            snapshot: tokio::sync::Mutex::new(crate::snapshot::Cache::default()),
            cache_epoch: AtomicU64::new(0),
            stats_epoch: AtomicU64::new(0),
            quota_batch: Mutex::new(json!({"status":"idle","items":[],"total":0,"completed":0})),
            quota_task: Mutex::new(None),
            usage_flights: Mutex::new(Default::default()),
            requests,
            real_wall_clock,
            last_orphan_reconcile: Mutex::new(None),
            tasks: Mutex::new(vec![]),
            stop,
            _instance: instance,
        });
        hooks
            .0
            .set(Arc::downgrade(&runtime))
            .expect("new runtime hooks are initialized once");
        startup("preflight", runtime.preflight().await)?;
        Ok(runtime)
    }

    /// Startup validation. It performs no business writes, task dispatch or
    /// state-file creation.
    pub async fn preflight(&self) -> Result<()> {
        startup("oauth_state", self.actions.queries.oauth.shared_snapshot())?;
        startup("oauth_config", self.config.snapshot(None))?;
        startup("model_tests", self.tests.shared_data())?;
        startup("detection", self.detection.store.read_shared())?;
        startup("keepalive", self.keepalive.store.read_shared())?;
        startup("capacity", self.detection.capacity.store.shared_snapshot())?;
        startup("operations", self.operations.store.read_shared())?;
        startup("priority_orders_v2", self.priorities.store.read_shared())?;
        startup(
            "templates",
            self.actions
                .templates
                .store
                .read_shared()
                .and_then(|v| crate::account_templates::normalize((*v).clone())),
        )?;
        startup("connection_config", self.settings.connection_config())?;
        let accounts = self.actions.queries.accounts().await?;
        self.actions.queries.groups(&accounts).await?;
        self.actions.queries.errors(None, None, 1, None).await?;
        Ok(())
    }

    pub(crate) fn idle_task_schedule(
        &self,
        kind: &str,
        default_interval: Duration,
    ) -> Option<Duration> {
        let now = self.monitor.now();
        match kind {
            "operations" => self
                .operations
                .idle_schedule_delay(default_interval, self.real_wall_clock),
            "priority_orders" => self
                .priorities
                .has_pending_work()
                .then_some(default_interval),
            "oauth" => self
                .monitor
                .idle_schedule_delay(default_interval, self.real_wall_clock),
            "capacity" => self
                .detection
                .capacity
                .idle_schedule_delay(default_interval, self.real_wall_clock),
            "daily" => {
                if !self.real_wall_clock {
                    return Some(default_interval);
                }
                let Ok(snap) = self.monitor.store.shared_snapshot() else {
                    return Some(default_interval);
                };
                let daily = &snap["daily_test"];
                if daily["enabled"] == false {
                    return None;
                }
                match crate::compat::parse_datetime(&daily["next_run_at"]) {
                    Some(target) => Some(
                        (target - now)
                            .to_std()
                            .unwrap_or(Duration::from_millis(50))
                            .clamp(Duration::from_millis(50), Duration::from_secs(60)),
                    ),
                    None => Some(default_interval),
                }
            }
            "notifications" => {
                if !self.config.bark.runtime().valid {
                    return None;
                }
                let Ok(snap) = self.monitor.store.shared_snapshot() else {
                    return Some(default_interval);
                };
                snap["pending_events"]
                    .as_object()
                    .is_some_and(|m| !m.is_empty())
                    .then_some(default_interval)
            }
            "credit_notifications" => {
                let bark = self.config.bark.runtime();
                if !bark.valid {
                    return None;
                }
                let Ok(snap) = self.monitor.store.shared_snapshot() else {
                    return Some(default_interval);
                };
                pending_notice_delay(
                    snap["scheduler"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .flat_map(|(_, meta)| {
                            meta["credit_result_notifications"]
                                .as_object()
                                .into_iter()
                                .flatten()
                        })
                        .map(|(_, notice)| notice)
                        .filter(|notice| notice["status"] == "pending"),
                    bark.enabled,
                    now,
                    self.real_wall_clock,
                )
            }
            "keepalive_notifications" => {
                let bark = self.config.bark.runtime();
                if !bark.valid {
                    return None;
                }
                let Ok(snap) = self.keepalive.store.read_shared() else {
                    return Some(default_interval);
                };
                pending_notice_delay(
                    snap["accounts"]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .flat_map(|(_, account)| {
                            account["notifications"].as_array().into_iter().flatten()
                        })
                        .filter(|notice| notice["status"] == "pending"),
                    bark.enabled,
                    now,
                    self.real_wall_clock,
                )
            }
            "keepalive" => self
                .keepalive
                .idle_schedule_delay(default_interval, self.real_wall_clock),
            "detection" => self
                .detection
                .idle_schedule_delay(default_interval, self.real_wall_clock),
            "disposition" => {
                let bark = self.config.bark.runtime();
                if !bark.valid {
                    return None;
                }
                let Ok(snap) = self.detection.store.read_shared() else {
                    return Some(default_interval);
                };
                disposition_schedule_delay(
                    &snap,
                    bark.valid,
                    bark.enabled,
                    now,
                    self.real_wall_clock,
                )
            }
            _ => Some(default_interval),
        }
    }

    async fn reconcile_deleted_accounts(&self) {
        let due = {
            let mut guard = self
                .last_orphan_reconcile
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.is_some_and(|last| last.elapsed() < Duration::from_secs(300)) {
                false
            } else {
                *guard = Some(std::time::Instant::now());
                true
            }
        };
        if !due {
            return;
        }
        let mut candidate_ids = std::collections::BTreeSet::new();
        if let Ok(snap) = self.keepalive.store.read_shared() {
            candidate_ids.extend(
                snap["accounts"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, _)| k.parse::<i64>().ok()),
            );
        }
        if let Ok(snap) = self.detection.store.read_shared() {
            for field in ["accounts", "automatic_starts"] {
                candidate_ids.extend(
                    snap[field]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .filter_map(|(k, _)| k.parse::<i64>().ok()),
                );
            }
        }
        if let Ok(snap) = self.detection.capacity.store.shared_snapshot() {
            for field in ["marks", "slow_ttft"] {
                candidate_ids.extend(
                    snap[field]
                        .as_object()
                        .into_iter()
                        .flatten()
                        .filter_map(|(k, _)| k.parse::<i64>().ok()),
                );
            }
        }
        if let Ok(ids) = self.key_quota.configured_account_ids() {
            candidate_ids.extend(ids);
        }
        if candidate_ids.is_empty() {
            return;
        }
        let candidates: Vec<i64> = candidate_ids.into_iter().collect();
        let Ok(rows) = self
            .db
            .all(
                "SELECT id FROM accounts WHERE id = ANY($1) AND deleted_at IS NOT NULL",
                &[crate::db::Param::Ints(candidates)],
            )
            .await
        else {
            return;
        };
        let deleted: std::collections::BTreeSet<String> = rows
            .iter()
            .filter_map(|r| crate::compat::integer(&r["id"]).map(|id| id.to_string()))
            .collect();
        if deleted.is_empty() {
            return;
        }
        if let Ok(snap) = self.keepalive.store.read_shared() {
            if snap["accounts"]
                .as_object()
                .is_some_and(|m| m.keys().any(|k| deleted.contains(k)))
            {
                if let Err(err) = self.keepalive.store.transaction(|data| {
                    if let Some(m) = data["accounts"].as_object_mut() {
                        m.retain(|k, _| !deleted.contains(k));
                    }
                    Ok(())
                }) {
                    tracing::warn!(%err, "keepalive_orphan_reconcile_failed");
                }
            }
        }
        if let Ok(snap) = self.detection.store.read_shared() {
            let has_orphan = snap["accounts"]
                .as_object()
                .is_some_and(|m| m.keys().any(|k| deleted.contains(k)))
                || snap["automatic_starts"]
                    .as_object()
                    .is_some_and(|m| m.keys().any(|k| deleted.contains(k)));
            if has_orphan {
                if let Err(err) = self.detection.store.transaction(|data| {
                    if let Some(m) = data["accounts"].as_object_mut() {
                        m.retain(|k, v| {
                            !deleted.contains(k) || v["disposition"]["status"] == "pending"
                        });
                    }
                    if let Some(m) = data["automatic_starts"].as_object_mut() {
                        m.retain(|k, _| !deleted.contains(k));
                    }
                    Ok(())
                }) {
                    tracing::warn!(%err, "detection_orphan_reconcile_failed");
                }
                if let Some(samples) = self
                    .detection
                    .frequency_samples
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                {
                    samples.retain(|id, _| !deleted.contains(&id.to_string()));
                }
            }
        }
        if let Ok(snap) = self.detection.capacity.store.shared_snapshot() {
            let has_orphan = snap["marks"]
                .as_object()
                .is_some_and(|m| m.keys().any(|k| deleted.contains(k)))
                || snap["slow_ttft"]
                    .as_object()
                    .is_some_and(|m| m.keys().any(|k| deleted.contains(k)));
            if has_orphan {
                if let Err(err) = self.detection.capacity.store.transaction(|data| {
                    if let Some(m) = data["marks"].as_object_mut() {
                        m.retain(|k, _| !deleted.contains(k));
                    }
                    if let Some(m) = data["slow_ttft"].as_object_mut() {
                        m.retain(|k, _| !deleted.contains(k));
                    }
                    Ok(())
                }) {
                    tracing::warn!(%err, "capacity_orphan_reconcile_failed");
                }
            }
        }
        let deleted_ids: std::collections::BTreeSet<i64> = deleted
            .iter()
            .filter_map(|s| s.parse::<i64>().ok())
            .collect();
        if let Err(err) = self.key_quota.remove_deleted_accounts(&deleted_ids) {
            tracing::warn!(%err, "key_quota_orphan_reconcile_failed");
        }
    }

    pub async fn start(self: &Arc<Self>) -> Result<()> {
        startup("operations", self.operations.store.recover_startup())?;
        startup("priority_orders", self.priorities.recover_startup())?;
        startup("model_tests", self.tests.startup())?;
        startup("lm_detector", self.tests.lm_bank.migrate_bundled())?;
        startup("fingerprints", self.tests.bank.adopt_bundled())?;
        startup(
            "capacity",
            self.detection.capacity.initialize(self.detection.now()),
        )?;
        startup("monitor", self.monitor.startup().await)?;
        self.refresh_route().await;
        self.tests.resume()?;
        for (kind, milliseconds) in [
            ("operations", 250),
            ("priority_orders", 1000),
            ("oauth", 2000),
            ("daily", 1000),
            ("notifications", 2000),
            ("credit_notifications", 2000),
            ("capacity", 2000),
            ("detection", 2000),
            ("keepalive", 2000),
            ("keepalive_notifications", 2000),
            ("disposition", 2000),
            ("route", 30000),
            ("bank", 300000),
        ] {
            let runtime = self.clone();
            let mut stop = self.stop.subscribe();
            let handle = self.actions.supervisor.spawn(kind, async move {
                let mut failures = 0_u32;
                loop {
                    if *stop.borrow() || runtime.actions.supervisor.is_stopping() {
                        break;
                    }
                    let started = std::time::Instant::now();
                    let result: Result<()> = match kind {
                        "operations" => runtime.operations.tick().await,
                        "priority_orders" => runtime.priorities.tick().await,
                        "oauth" => runtime.monitor.tick_background().await,
                        "daily" => runtime.config.current_shared().and_then(|config| {
                            runtime
                                .monitor
                                .schedule
                                .tick(&config, runtime.monitor.now())
                                .map(|_| ())
                        }),
                        "notifications" => runtime.monitor.deliver().await,
                        "credit_notifications" => {
                            runtime
                                .monitor
                                .credits
                                .deliver_results(&runtime.config.bark)
                                .await
                        }
                        "capacity" => runtime.detection.capacity.poll().await,
                        "detection" => runtime.detection.tick().await,
                        "keepalive" => runtime.keepalive.tick().await,
                        "keepalive_notifications" => runtime.keepalive.deliver().await,
                        "disposition" => runtime.detection.deliver_notifications().await,
                        "route" => {
                            runtime.refresh_route().await;
                            runtime.reconcile_deleted_accounts().await;
                            Ok(())
                        }
                        "bank" => {
                            runtime
                                .tests
                                .lm_bank
                                .evict_idle(crate::lm_detector::IDLE_TTL);
                            runtime.tests.bank.sync(false).await;
                            // Both calls evict idle banks; glibc keeps the freed pages in
                            // its arenas unless asked to hand them back to the kernel.
                            #[cfg(all(target_os = "linux", target_env = "gnu"))]
                            unsafe {
                                libc::malloc_trim(0);
                            }
                            Ok(())
                        }
                        _ => unreachable!(),
                    };
                    if result.is_err() {
                        failures = (failures + 1).min(4);
                        runtime.actions.audit(
                            "runtime_task_error",
                            json!({"task":kind,"error_code":"cycle_failed"}),
                        );
                    } else {
                        failures = 0;
                    }
                    let interval = Duration::from_millis(milliseconds);
                    let primary_wake = match kind {
                        "operations" => Some(runtime.operations.wake.notified()),
                        "priority_orders" => Some(runtime.priorities.wake.notified()),
                        "oauth" => Some(runtime.monitor.store.0.notified()),
                        "daily" => Some(runtime.config.oauth.notified()),
                        "notifications" | "credit_notifications" => {
                            Some(runtime.monitor.store.0.notified())
                        }
                        "keepalive" | "keepalive_notifications" => {
                            Some(runtime.keepalive.store.notified())
                        }
                        "detection" | "disposition" => Some(runtime.detection.store.notified()),
                        _ => None,
                    };
                    let secondary_wake = match kind {
                        "operations" | "daily" => Some(runtime.monitor.store.0.notified()),
                        "oauth" => Some(runtime.config.oauth.notified()),
                        "detection" => Some(runtime.detection.capacity.store.0.notified()),
                        "notifications"
                        | "credit_notifications"
                        | "keepalive_notifications"
                        | "disposition" => Some(runtime.config.bark.wake.notified()),
                        _ => None,
                    };
                    tokio::pin!(primary_wake);
                    tokio::pin!(secondary_wake);
                    if let Some(w) = primary_wake.as_mut().as_pin_mut() {
                        w.enable();
                    }
                    if let Some(w) = secondary_wake.as_mut().as_pin_mut() {
                        w.enable();
                    }
                    let scheduled = if failures == 0 {
                        match kind {
                            "oauth" => runtime.idle_task_schedule(kind, interval).map(|delay| {
                                if delay <= interval {
                                    interval
                                        .saturating_sub(started.elapsed())
                                        .max(Duration::from_millis(50))
                                } else {
                                    delay
                                }
                            }),
                            _ => runtime.idle_task_schedule(kind, interval),
                        }
                    } else if kind == "capacity" {
                        Some(Duration::from_secs((1_u64 << (failures + 1)).min(30)))
                    } else {
                        Some(interval)
                    };
                    tokio::select! {
                        _ = async {
                            match scheduled {
                                Some(delay) => tokio::time::sleep(delay).await,
                                None => std::future::pending::<()>().await,
                            }
                        } => {},
                        _ = stop.changed() => {},
                        _ = async {
                            match primary_wake.as_mut().as_pin_mut() {
                                Some(w) => w.await,
                                None => std::future::pending::<()>().await,
                            }
                        } => {},
                        _ = async {
                            match secondary_wake.as_mut().as_pin_mut() {
                                Some(w) => w.await,
                                None => std::future::pending::<()>().await,
                            }
                        } => {},
                    }
                }
            });
            self.tasks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(handle);
        }
        Ok(())
    }

    /// The entrypoint owns shutdown; a failed worker only closes admission and
    /// signals this owner, so no worker can end up waiting for its own handle.
    pub async fn serve(
        self: &Arc<Self>,
        listener: tokio::net::TcpListener,
        shutdown: impl Future<Output = ()>,
    ) -> Result<()> {
        let started = async {
            self.start().await?;
            self.start_settlement().await
        };
        if let Err(error) = started.await {
            self.close().await;
            return Err(error);
        }
        use axum::serve::ListenerExt;
        let (stop, receive) = tokio::sync::oneshot::channel();
        let server = axum::serve(
            listener.tap_io(|tcp_stream| {
                let _ = tcp_stream.set_nodelay(true);
            }),
            crate::api::router(self.clone())
                .into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(async {
            let _ = receive.await;
        })
        .into_future();
        tokio::pin!(server);
        tokio::select! {
            result = &mut server => { self.close().await; result?; },
            _ = shutdown => {
                let _ = stop.send(());
                let _ = tokio::time::timeout(Duration::from_secs(60), async {
                    tokio::join!(self.close(), &mut server)
                }).await;
            },
            _ = self.actions.supervisor.failed() => {
                let _ = stop.send(());
                let _ = tokio::time::timeout(Duration::from_secs(60), async {
                    tokio::join!(self.close(), &mut server)
                }).await;
            },
        }
        if self.actions.supervisor.has_failed() {
            Err(Error::internal())
        } else {
            Ok(())
        }
    }

    async fn start_settlement(self: &Arc<Self>) -> Result<()> {
        let Some(settings) = &self.settings.settlement else {
            return Ok(());
        };
        let service = crate::settlement::start(self, settings).await?;
        if let Some(admin_id) = settings.app_admin_id {
            let admin = crate::settlement::AppAdmin {
                service: service.clone(),
                admin_id,
            };
            let _ = self.settlement_admin.set(Arc::new(admin));
        }
        let _ = self.settlement.set(service);
        Ok(())
    }

    async fn refresh_route(&self) {
        if let Ok(key) = self.actions.queries.oauth.admin_token() {
            if !key.is_empty() {
                let _ = self.upstream.authenticate(&key, false).await;
            }
        }
    }

    pub fn writable(&self) -> Result<()> {
        if self.closing.load(Ordering::Acquire) || self.actions.supervisor.is_stopping() {
            Err(Error::new(503, "服务正在停止"))
        } else {
            Ok(())
        }
    }

    pub async fn authenticate(&self, key: &str, fresh: bool) -> Result<()> {
        if self.actions.supervisor.is_stopping() {
            return Err(Error::new(503, "服务正在停止"));
        }
        self.upstream.authenticate(key, fresh).await?;
        self.actions.queries.oauth.save_admin_token(key)?;
        Ok(())
    }

    pub async fn close(&self) {
        if self.closing.swap(true, Ordering::AcqRel) {
            return;
        }
        self.actions.supervisor.stop();
        let _ = self.stop.send(true);
        let mut tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
        let quota = self
            .quota_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(quota) = quota {
            tasks.push(quota);
        }
        let aborts = tasks
            .iter()
            .map(JoinHandle::abort_handle)
            .collect::<Vec<_>>();
        let background = async {
            let _ = tokio::time::timeout(Duration::from_secs(55), async {
                for task in tasks {
                    let _ = task.await;
                }
            })
            .await;
            for abort in &aborts {
                abort.abort();
            }
        };
        let settlement = async {
            if let Some(service) = self.settlement.get() {
                let _ = tokio::time::timeout(Duration::from_secs(55), service.shutdown()).await;
            }
        };
        tokio::join!(
            settlement,
            self.operations.close(),
            self.priorities.close(55),
            self.monitor.drain(55),
            self.tests.close(),
            self.keepalive.close(),
            self.requests.close(55),
            self.proxies.close(55),
            self.key_quota.close(),
            self.actions.candidates.close(),
            self.tests.bank.close(55),
            self.tests.lm_bank.close(55),
            background
        );
        for abort in aborts {
            abort.abort();
        }
        self.usage_flights
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        let _ = tokio::time::timeout(Duration::from_secs(2), self.db.close()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::disposition_schedule_delay;
    use chrono::{Duration as ChronoDuration, TimeZone, Utc};
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn disposition_retry_schedule_reads_next_at_and_sleeps_until_due() {
        let now = Utc.with_ymd_and_hms(2026, 11, 26, 5, 0, 0).unwrap();
        let future = crate::compat::datetime(now + ChronoDuration::seconds(30));
        let snap = json!({
            "disposition_notifications": {
                "job-retry-1": {
                    "status": "retry",
                    "next_at": future,
                }
            }
        });
        assert_eq!(
            disposition_schedule_delay(&snap, true, true, now, true),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            disposition_schedule_delay(&snap, true, false, now, true),
            Some(Duration::from_millis(100))
        );
        assert_eq!(
            disposition_schedule_delay(
                &json!({"disposition_notifications": {"job-retry-1": {"status": "suppressed", "next_at": future}}}),
                true,
                false,
                now,
                true,
            ),
            None
        );
    }

    #[tokio::test]
    async fn reconcile_deleted_accounts_skips_empty_candidates_and_filters_by_candidate_ids() {
        let dir = tempfile::tempdir().unwrap();
        let settings = crate::settings::Settings {
            database_url: std::env::var("DATABASE_URL").unwrap(),
            bind: "127.0.0.1:0".into(),
            audit_path: dir.path().join("audit.jsonl"),
            usage_path: dir.path().join("oauth-state.json"),
            oauth_path: dir.path().join("oauth-config.json"),
            bark_path: dir.path().join("bark-config.json"),
            connection_path: dir.path().join("sub2api-config.json"),
            keepalive_path: dir.path().join("keepalive-state.json"),
            oauth: json!({
                "oauth_auto_reset_credit_enabled": false,
                "oauth_daily_test_enabled": false,
                "oauth_daily_test_time": "23:59",
                "oauth_recovery_connection_account_ids": [],
                "oauth_recovery_model_account_ids": [],
                "oauth_recovery_monitor_enabled": false,
                "oauth_recovery_test_concurrency": 1,
                "oauth_recovery_test_model_id": "gpt-5.4",
                "oauth_usage_refresh_concurrency": 1,
            }),
            bark: json!({"enabled": false}),
            bark_valid: true,
            base_url: "http://127.0.0.1:9".into(),
            verify_url: String::new(),
            settlement: None,
        };
        let runtime = super::Runtime::new(settings).await.unwrap();

        // When local stores have no candidate accounts, reconcile must skip querying `accounts`
        // (verified by holding ACCESS EXCLUSIVE lock on `accounts` and confirming instant return).
        let mut blocker = runtime.db.pool.begin().await.unwrap();
        sqlx::query("LOCK TABLE accounts IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), runtime.reconcile_deleted_accounts())
            .await
            .expect("empty local candidate set must return without querying accounts");
        blocker.rollback().await.unwrap();

        sqlx::query("INSERT INTO accounts (id,name,platform,type,status,schedulable,deleted_at) VALUES (9101,'live','openai','apikey','active',true,NULL),(9102,'gone','openai','apikey','active',true,now()),(9103,'quota-only','openai','apikey','active',true,now())")
            .execute(&runtime.db.pool)
            .await
            .unwrap();
        // A deleted account known only to the key-quota settings is a candidate too.
        let revision = runtime.key_quota.account_settings(9103).unwrap()["revision"].clone();
        runtime
            .key_quota
            .save_settings_validated(
                &json!({"expected_revision": revision, "access_token": "fixture-quota-token"}),
                Some(9103),
            )
            .unwrap();
        for id in [9101_i64, 9102] {
            let ver = crate::capacity_alerts::mark_view(id, &serde_json::Value::Null)["version"]
                .as_str()
                .unwrap()
                .to_owned();
            runtime
                .detection
                .capacity
                .store
                .set_mark(id, true, &ver, chrono::Utc::now(), None)
                .unwrap();
            runtime
                .detection
                .update(id, json!({"enabled": true, "status": "waiting"}))
                .unwrap();
        }
        *runtime.detection.frequency_samples.lock().unwrap() =
            Some(std::collections::BTreeMap::from([
                (9101, chrono::Utc::now()),
                (9102, chrono::Utc::now()),
            ]));
        *runtime.last_orphan_reconcile.lock().unwrap() = None;
        runtime.reconcile_deleted_accounts().await;

        let marks = runtime.detection.capacity.store.shared_snapshot().unwrap();
        assert!(marks["marks"].get("9101").is_some());
        assert!(marks["marks"].get("9102").is_none());
        let samples = runtime
            .detection
            .frequency_samples
            .lock()
            .unwrap()
            .clone()
            .unwrap();
        assert!(samples.contains_key(&9101));
        assert!(!samples.contains_key(&9102));
        assert_eq!(
            runtime.key_quota.account_settings(9103).unwrap()["has_access_token"],
            false
        );

        sqlx::query("DELETE FROM accounts WHERE id IN (9101, 9102, 9103)")
            .execute(&runtime.db.pool)
            .await
            .unwrap();
        runtime.close().await;
    }
}
