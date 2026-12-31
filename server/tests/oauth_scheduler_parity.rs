#[path = "common/harness.rs"]
mod test_harness;
use test_harness::{
    account_path_id as account_id, json_status as json_response, method_name, openai_quota,
    quota_path_id, runtime_settings, spawn_loopback, write_loopback_config, Gate,
};

use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{header, Method, StatusCode},
    response::Response,
    Router,
};
use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::{json, Value};
use sqlx::{types::Json as SqlJson, PgPool};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    ops::Deref,
    path::PathBuf,
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::{Duration as StdDuration, Instant},
};
use sub2ops_server::{
    compat::{account_version, datetime, integer, parse_datetime},
    db::Database,
    oauth_daily::{self, Schedule},
    oauth_native,
    oauth_queries::{Coordinator, QueryOptions, Source},
    oauth_state::OAuthState,
    quota,
    runtime::Runtime,
    settings::{daily_time, Settings},
};
use tokio::task::JoinHandle;

const ADMIN_KEY: &str = "fixture-admin-oauth-scheduler";
static NEXT_ACCOUNT_ID: AtomicI64 = AtomicI64::new(9_600_000);

#[cfg(target_os = "linux")]
mod state_read_watch {
    use std::{
        ffi::CString,
        io,
        os::raw::{c_char, c_int, c_void},
        os::unix::ffi::OsStrExt,
        path::Path,
    };

    const IN_NONBLOCK: c_int = 0x800;
    const IN_CLOEXEC: c_int = 0x80000;
    const IN_ACCESS: u32 = 0x0000_0001;
    const IN_OPEN: u32 = 0x0000_0020;

    #[link(name = "c")]
    unsafe extern "C" {
        fn inotify_init1(flags: c_int) -> c_int;
        fn inotify_add_watch(fd: c_int, pathname: *const c_char, mask: u32) -> c_int;
        fn read(fd: c_int, buffer: *mut c_void, count: usize) -> isize;
        fn close(fd: c_int) -> c_int;
    }

    pub struct Watcher {
        fd: c_int,
    }

    impl Watcher {
        pub fn new(path: &Path) -> io::Result<Self> {
            let path = CString::new(path.as_os_str().as_bytes())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "state path has NUL"))?;
            let fd = unsafe { inotify_init1(IN_NONBLOCK | IN_CLOEXEC) };
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            if unsafe { inotify_add_watch(fd, path.as_ptr(), IN_OPEN | IN_ACCESS) } < 0 {
                let error = io::Error::last_os_error();
                unsafe {
                    close(fd);
                }
                return Err(error);
            }
            Ok(Self { fd })
        }

        pub fn assert_no_access(&self) -> io::Result<()> {
            let mut events = [0_u8; 4096];
            let count = unsafe { read(self.fd, events.as_mut_ptr().cast(), events.len()) };
            if count > 0 {
                return Err(io::Error::other("OAuth state file was opened or read"));
            }
            if count == 0 {
                return Ok(());
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::WouldBlock {
                Ok(())
            } else {
                Err(error)
            }
        }
    }

    impl Drop for Watcher {
        fn drop(&mut self) {
            unsafe {
                close(self.fd);
            }
        }
    }
}

fn fixture() -> Value {
    serde_json::from_str(include_str!(
        "../../tests/contracts/oauth-scheduler/fixtures.json"
    ))
    .expect("pinned OAuth scheduler fixture must parse")
}

fn reference_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 9, 29, 20, 0, 0).unwrap()
}

#[derive(Clone)]
struct Call {
    method: String,
    path: String,
    api_key: Option<String>,
    authorization: Option<String>,
    body: Value,
}

#[derive(Clone)]
struct MockUpstream {
    pool: PgPool,
    clock: Arc<StdMutex<DateTime<Utc>>>,
    calls: Arc<StdMutex<Vec<Call>>>,
    unexpected: Arc<StdMutex<Vec<String>>>,
    usage_status: Arc<StdMutex<u16>>,
    usage_by_account: Arc<StdMutex<BTreeMap<i64, (u16, Value)>>>,
    test_by_account: Arc<StdMutex<BTreeMap<i64, String>>>,
    usage_data: Arc<StdMutex<Option<Value>>>,
    usage_raw: Arc<StdMutex<Option<Vec<u8>>>>,
    usage_gate: Arc<StdMutex<Option<Gate>>>,
    usage_error: Arc<StdMutex<Value>>,
    usage_writeback: Arc<StdMutex<bool>>,
    test_sse: Arc<StdMutex<String>>,
    test_gate: Arc<StdMutex<Option<Gate>>>,
    mark_unschedulable_on_test: Arc<StdMutex<Option<i64>>>,
    clear_block_on_test: Arc<StdMutex<Option<i64>>>,
    recovery_status: Arc<StdMutex<u16>>,
    recovery_effect: Arc<StdMutex<String>>,
    clear_status: Arc<StdMutex<u16>>,
    temp_status: Arc<StdMutex<u16>>,
    readonly_after_usage: Arc<StdMutex<Option<PathBuf>>>,
    push_status: Arc<StdMutex<u16>>,
}

impl MockUpstream {
    fn new(pool: PgPool, clock: Arc<StdMutex<DateTime<Utc>>>) -> Self {
        Self {
            pool,
            clock,
            calls: Arc::new(StdMutex::new(Vec::new())),
            unexpected: Arc::new(StdMutex::new(Vec::new())),
            usage_status: Arc::new(StdMutex::new(200)),
            usage_by_account: Arc::new(StdMutex::new(BTreeMap::new())),
            test_by_account: Arc::new(StdMutex::new(BTreeMap::new())),
            usage_data: Arc::new(StdMutex::new(None)),
            usage_raw: Arc::new(StdMutex::new(None)),
            usage_gate: Arc::new(StdMutex::new(None)),
            usage_error: Arc::new(StdMutex::new(
                json!({"code":1,"message":"fixture usage failure"}),
            )),
            usage_writeback: Arc::new(StdMutex::new(false)),
            test_sse: Arc::new(StdMutex::new(
                "data: {\"type\":\"test_start\",\"model\":\"gpt-5.6-luna\"}\n\ndata: {\"type\":\"test_complete\",\"success\":true}\n\n".into(),
            )),
            test_gate: Arc::new(StdMutex::new(None)),
            mark_unschedulable_on_test: Arc::new(StdMutex::new(None)),
            clear_block_on_test: Arc::new(StdMutex::new(None)),
            recovery_status: Arc::new(StdMutex::new(200)),
            recovery_effect: Arc::new(StdMutex::new(String::new())),
            clear_status: Arc::new(StdMutex::new(200)),
            temp_status: Arc::new(StdMutex::new(200)),
            readonly_after_usage: Arc::new(StdMutex::new(None)),
            push_status: Arc::new(StdMutex::new(200)),
        }
    }

    fn count(&self, method: &str, suffix: &str) -> usize {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| {
                call.method == method
                    && call
                        .path
                        .split('?')
                        .next()
                        .unwrap_or(&call.path)
                        .ends_with(suffix)
            })
            .count()
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn unexpected(&self) -> Vec<String> {
        self.unexpected.lock().unwrap().clone()
    }

    fn set_usage(&self, status: u16, data: Option<Value>) {
        *self.usage_status.lock().unwrap() = status;
        *self.usage_data.lock().unwrap() = data;
        *self.usage_raw.lock().unwrap() = None;
    }

    fn set_account_usage(&self, id: i64, status: u16, data: Value) {
        self.usage_by_account
            .lock()
            .unwrap()
            .insert(id, (status, data));
    }

    fn set_account_test(&self, id: i64, sse: &str) {
        self.test_by_account.lock().unwrap().insert(id, sse.into());
    }

    fn set_usage_raw(&self, status: u16, body: Vec<u8>) {
        *self.usage_status.lock().unwrap() = status;
        *self.usage_raw.lock().unwrap() = Some(body);
    }

    fn set_test_sse(&self, sse: impl Into<String>) {
        *self.test_sse.lock().unwrap() = sse.into();
    }

    fn mark_unschedulable_on_test(&self, id: i64) {
        *self.mark_unschedulable_on_test.lock().unwrap() = Some(id);
    }

    fn clear_block_on_test(&self, id: i64) {
        *self.clear_block_on_test.lock().unwrap() = Some(id);
    }

    async fn wait_for(&self, method: &str, suffix: &str, expected: usize) {
        tokio::time::timeout(StdDuration::from_secs(8), async {
            loop {
                if self.count(method, suffix) >= expected {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("loopback scheduler mock did not receive the expected request");
    }
}

fn default_usage(at: DateTime<Utc>) -> Value {
    json!({
        "five_hour": {
            "utilization": 15,
            "resets_at": datetime(at + Duration::hours(5)),
            "remaining_seconds": 18000,
            "window_minutes": 300
        },
        "seven_day": {
            "utilization": 25,
            "resets_at": datetime(at + Duration::days(7)),
            "remaining_seconds": 604800,
            "window_minutes": 10080
        }
    })
}

/// Real traffic saves a snapshot on the account a moment after a query began,
/// so the passive copy is newer than the result it came with.
async fn write_back_snapshot(state: &MockUpstream, id: i64, data: &Value) {
    if !*state.usage_writeback.lock().unwrap() {
        return;
    }
    let at = {
        let mut clock = state.clock.lock().unwrap();
        *clock += Duration::seconds(1);
        *clock
    };
    let mut extra = json!({"codex_usage_updated_at":datetime(at)});
    for (source, key) in [("five_hour", "codex_5h"), ("seven_day", "codex_7d")] {
        extra[format!("{key}_used_percent")] = data[source]["utilization"].clone();
        extra[format!("{key}_reset_at")] = data[source]["resets_at"].clone();
        extra[format!("{key}_window_minutes")] = data[source]["window_minutes"].clone();
    }
    sqlx::query("UPDATE accounts SET extra=extra||$1,updated_at=$2 WHERE id=$3")
        .bind(SqlJson(extra))
        .bind(at)
        .bind(id)
        .execute(&state.pool)
        .await
        .expect("save the snapshot only on the synthetic account");
}

async fn mock_upstream(State(state): State<MockUpstream>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let method = parts.method;
    let path = parts.uri.path().to_owned();
    let path_and_query = parts
        .uri
        .path_and_query()
        .map(|value| value.as_str().to_owned())
        .unwrap_or_else(|| path.clone());
    let headers = parts.headers;
    let bytes = to_bytes(body, 2_000_000).await.unwrap_or_default();
    let payload = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
    state.calls.lock().unwrap().push(Call {
        method: method_name(&method).into(),
        path: path_and_query,
        api_key: headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        authorization: headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned),
        body: payload.clone(),
    });

    if method == Method::GET && path.ends_with("/quota") {
        let readonly_directory = { state.readonly_after_usage.lock().unwrap().take() };
        if let Some(directory) = readonly_directory {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut permissions = fs::metadata(&directory)
                    .expect("synthetic state directory exists")
                    .permissions();
                permissions.set_mode(0o500);
                fs::set_permissions(directory, permissions)
                    .expect("make only the synthetic state directory read only");
            }
        }
        let gate = { state.usage_gate.lock().unwrap().clone() };
        if let Some(gate) = gate {
            gate.entered.notify_one();
            gate.release.notified().await;
        }
        if let Some((status, data)) = quota_path_id(&path)
            .and_then(|id| state.usage_by_account.lock().unwrap().get(&id).cloned())
        {
            if let Some(id) = quota_path_id(&path).filter(|_| status == 200) {
                write_back_snapshot(&state, id, &data).await;
            }
            return json_response(
                status,
                json!({"code":if status==200 {0} else {1},"data":openai_quota(&data)}),
            );
        }
        let status = *state.usage_status.lock().unwrap();
        if status != 200 {
            return json_response(status, state.usage_error.lock().unwrap().clone());
        }
        if let Some(body) = state.usage_raw.lock().unwrap().clone() {
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .expect("fixture raw usage response");
        }
        let data = state
            .usage_data
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| default_usage(*state.clock.lock().unwrap()));
        if let Some(id) = quota_path_id(&path) {
            write_back_snapshot(&state, id, &data).await;
        }
        return json_response(200, json!({"code":0,"data":openai_quota(&data)}));
    }

    // Spark shadow accounts keep the endpoint that reports their own windows.
    if method == Method::GET && account_id(&path, "/usage").is_some() {
        let data = state
            .usage_data
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| default_usage(*state.clock.lock().unwrap()));
        return json_response(200, json!({"code":0,"data":data}));
    }

    if method == Method::POST && path.ends_with("/test") {
        let gate = { state.test_gate.lock().unwrap().clone() };
        if let Some(gate) = gate {
            gate.entered.notify_one();
            gate.release.notified().await;
        }
        if account_id(&path, "/test")
            .is_some_and(|id| *state.mark_unschedulable_on_test.lock().unwrap() == Some(id))
        {
            let id = account_id(&path, "/test").unwrap();
            let now = *state.clock.lock().unwrap();
            sqlx::query("UPDATE accounts SET schedulable=false,updated_at=$1 WHERE id=$2")
                .bind(now)
                .bind(id)
                .execute(&state.pool)
                .await
                .expect("change only the synthetic account during the loopback test response");
            *state.mark_unschedulable_on_test.lock().unwrap() = None;
        }
        if account_id(&path, "/test")
            .is_some_and(|id| *state.clear_block_on_test.lock().unwrap() == Some(id))
        {
            let id = account_id(&path, "/test").unwrap();
            let now = *state.clock.lock().unwrap();
            sqlx::query("UPDATE accounts SET rate_limited_at=NULL,rate_limit_reset_at=NULL,overload_until=NULL,temp_unschedulable_until=NULL,temp_unschedulable_reason=NULL,updated_at=$1 WHERE id=$2")
                .bind(now)
                .bind(id)
                .execute(&state.pool)
                .await
                .expect("self-heal only the synthetic account after a successful loopback test");
            *state.clear_block_on_test.lock().unwrap() = None;
        }
        let sse = account_id(&path, "/test")
            .and_then(|id| state.test_by_account.lock().unwrap().get(&id).cloned())
            .unwrap_or_else(|| state.test_sse.lock().unwrap().clone());
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(sse))
            .expect("fixture test SSE response");
    }

    if method == Method::POST && path.ends_with("/recover-state") {
        let status = *state.recovery_status.lock().unwrap();
        let effect = state.recovery_effect.lock().unwrap().clone();
        if effect == "timeout" {
            tokio::time::sleep(StdDuration::from_secs(4)).await;
            return json_response(500, json!({"code":1}));
        }
        if status == 200 && effect != "unchanged" {
            if let Some(id) = account_id(&path, "/recover-state") {
                let now = *state.clock.lock().unwrap();
                sqlx::query("UPDATE accounts SET rate_limited_at=NULL,rate_limit_reset_at=NULL,overload_until=NULL,temp_unschedulable_until=NULL,temp_unschedulable_reason=NULL,updated_at=$1 WHERE id=$2")
                    .bind(now)
                    .bind(id)
                    .execute(&state.pool)
                    .await
                    .expect("apply synthetic recovery only to temporary PostgreSQL");
            }
        }
        if effect == "read_failure" {
            sqlx::query("ALTER TABLE accounts RENAME TO fixture_unavailable_accounts")
                .execute(&state.pool)
                .await
                .unwrap();
        }
        return json_response(status, json!({"code":if status == 200 {0} else {1}}));
    }

    if method == Method::POST && path.ends_with("/clear-rate-limit") {
        return json_response(*state.clear_status.lock().unwrap(), json!({"code":0}));
    }

    if method == Method::DELETE && path.ends_with("/temp-unschedulable") {
        return json_response(*state.temp_status.lock().unwrap(), json!({"code":0}));
    }

    if method == Method::POST && path == "/push" {
        return json_response(
            *state.push_status.lock().unwrap(),
            json!({"code":200,"data":"fixture-delivered"}),
        );
    }

    if method == Method::GET && path == "/api/v1/admin/groups/all" {
        return json_response(200, json!({"code":0,"data":[]}));
    }

    state
        .unexpected
        .lock()
        .unwrap()
        .push(format!("{} {}", method_name(&method), path));
    json_response(404, json!({"code":404,"message":"fixture route missing"}))
}

struct Harness {
    _temp: tempfile::TempDir,
    runtime: RuntimeHandle,
    mock: MockUpstream,
    clock: Arc<StdMutex<DateTime<Utc>>>,
    account_ids: Arc<StdMutex<Vec<i64>>>,
    restore_http_fixture_account_4001: bool,
    server: Option<JoinHandle<()>>,
}

struct RuntimeHandle(Option<Arc<Runtime>>);

impl Deref for RuntimeHandle {
    type Target = Runtime;

    fn deref(&self) -> &Self::Target {
        self.0.as_deref().expect("harness runtime is available")
    }
}

impl Harness {
    async fn new() -> Self {
        let database_url = std::env::var("DATABASE_URL")
            .expect("scheduler contract runner must supply temporary PostgreSQL");
        let database = Database::open(&database_url)
            .await
            .expect("open runner owned PostgreSQL for loopback fixtures");
        let restore_http_fixture_account_4001: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM accounts WHERE id=4001 AND name='fixture-account-040' AND platform='openai' AND type='oauth' AND deleted_at IS NULL)",
        )
        .fetch_one(&database.pool)
        .await
        .expect("inspect only the HTTP runner's synthetic account fixture");
        if restore_http_fixture_account_4001 {
            sqlx::query(
                "UPDATE accounts SET deleted_at=now() WHERE id=4001 AND name='fixture-account-040' AND platform='openai' AND type='oauth' AND deleted_at IS NULL",
            )
            .execute(&database.pool)
            .await
            .expect("hide the unrelated HTTP fixture from OAuth scheduler inventories");
        }
        sqlx::query("DELETE FROM accounts WHERE id >= 9600000 AND id < 10000000")
            .execute(&database.pool)
            .await
            .expect("clear only stale synthetic accounts from an earlier panicked test");
        let temp = tempfile::tempdir().expect("create synthetic OAuth scheduler state directory");
        let clock = Arc::new(StdMutex::new(reference_time()));
        let account_ids = Arc::new(StdMutex::new(Vec::new()));
        let mock = MockUpstream::new(database.pool.clone(), clock.clone());
        let (base_url, server) = spawn_loopback(
            Router::new()
                .fallback(mock_upstream)
                .with_state(mock.clone()),
        )
        .await;
        let connection_path = write_loopback_config(temp.path(), &base_url);
        let oauth = json!({
            "oauth_auto_reset_credit_enabled": false,
            "oauth_daily_test_enabled": false,
            "oauth_daily_test_time": "05:00",
            "oauth_recovery_connection_account_ids": [],
            "oauth_recovery_model_account_ids": [],
            "oauth_recovery_monitor_enabled": true,
            "oauth_recovery_test_concurrency": 1,
            "oauth_recovery_test_model_id": "gpt-5.6-luna",
            "oauth_usage_refresh_concurrency": 1
        });
        let settings = Settings {
            connection_path,
            oauth,
            bark: json!({"enabled":false,"device_key":"fixture-bark-only","server_url":base_url}),
            ..runtime_settings(database_url, temp.path(), base_url.clone())
        };
        let runtime_clock = clock.clone();
        let runtime =
            Runtime::new_with_clock(settings, Arc::new(move || *runtime_clock.lock().unwrap()))
                .await
                .expect("construct real Runtime with synthetic schema and deterministic clock");
        runtime
            .monitor
            .store
            .save_admin_token(ADMIN_KEY)
            .expect("save synthetic Sub2API admin key");
        drop(database);
        Self {
            _temp: temp,
            runtime: RuntimeHandle(Some(runtime)),
            mock,
            clock,
            account_ids,
            restore_http_fixture_account_4001,
            server: Some(server),
        }
    }

    fn now(&self) -> DateTime<Utc> {
        *self.clock.lock().unwrap()
    }

    fn set_now(&self, at: DateTime<Utc>) {
        *self.clock.lock().unwrap() = at;
    }

    async fn seed_account(&self, plan: &str, token: &str, extra: Value) -> Value {
        let id = NEXT_ACCOUNT_ID.fetch_add(1, Ordering::Relaxed);
        self.track_account_id(id);
        let now = self.now();
        sqlx::query("INSERT INTO accounts (id,name,platform,type,status,schedulable,credentials,extra,updated_at) VALUES ($1,$2,'openai','oauth','active',true,$3,$4,$5)")
            .bind(id)
            .bind(format!("fixture-oauth-scheduler-{id}"))
            .bind(SqlJson(json!({"plan_type":plan,"access_token":token,"refresh_token":"fixture-refresh-token"})))
            .bind(SqlJson(extra))
            .bind(now)
            .execute(&self.runtime.db.pool)
            .await
            .expect("insert synthetic OAuth account into temporary PostgreSQL");
        self.runtime
            .monitor
            .row(id)
            .await
            .expect("read synthetic account through Runtime query projection")
    }

    async fn stop_upstream(&mut self) {
        if let Some(server) = self.server.take() {
            server.abort();
            let _ = server.await;
        }
    }

    fn track_account_id(&self, id: i64) {
        self.account_ids.lock().unwrap().push(id);
    }

    async fn restart_runtime(&mut self) {
        let mut settings = (*self.runtime.settings).clone();
        if settings.bark_path.exists() {
            settings.bark =
                serde_json::from_slice(&fs::read(&settings.bark_path).unwrap()).unwrap();
        }
        let old = self.runtime.0.take().expect("old harness Runtime exists");
        old.close().await;
        drop(old);
        let clock = self.clock.clone();
        let runtime = Runtime::new_with_clock(settings, Arc::new(move || *clock.lock().unwrap()))
            .await
            .expect("restart Runtime against the same synthetic PostgreSQL and persisted state");
        self.runtime.0 = Some(runtime);
    }

    async fn close(mut self) {
        self.runtime.monitor.drain(5).await;
        let ids = { std::mem::take(&mut *self.account_ids.lock().unwrap()) };
        if !ids.is_empty() {
            sqlx::query("DELETE FROM accounts WHERE id = ANY($1)")
                .bind(ids)
                .execute(&self.runtime.db.pool)
                .await
                .expect("remove only this harness's synthetic PostgreSQL accounts");
        }
        if self.restore_http_fixture_account_4001 {
            sqlx::query(
                "UPDATE accounts SET deleted_at=NULL WHERE id=4001 AND name='fixture-account-040' AND platform='openai' AND type='oauth'",
            )
            .execute(&self.runtime.db.pool)
            .await
            .expect("restore the HTTP runner fixture after this isolated OAuth test");
        }
        self.runtime.close().await;
        self.stop_upstream().await;
    }

    async fn cleanup_after_runtime_close(mut self) {
        let database_url = std::env::var("DATABASE_URL")
            .expect("scheduler contract runner must supply temporary PostgreSQL");
        let database = Database::open(&database_url)
            .await
            .expect("reopen only runner-owned PostgreSQL after Runtime shutdown");
        let ids = { std::mem::take(&mut *self.account_ids.lock().unwrap()) };
        if !ids.is_empty() {
            sqlx::query("DELETE FROM accounts WHERE id = ANY($1)")
                .bind(ids)
                .execute(&database.pool)
                .await
                .expect("remove only this harness's synthetic PostgreSQL accounts");
        }
        if self.restore_http_fixture_account_4001 {
            sqlx::query(
                "UPDATE accounts SET deleted_at=NULL WHERE id=4001 AND name='fixture-account-040' AND platform='openai' AND type='oauth'",
            )
            .execute(&database.pool)
            .await
            .expect("restore the HTTP runner fixture after this isolated shutdown test");
        }
        database.close().await;
        self.stop_upstream().await;
    }

    fn after_restart_coordinator(&self) -> Coordinator {
        let mut actions = self.runtime.monitor.actions.clone();
        actions.queries.oauth = OAuthState::new(self.runtime.settings.usage_path.clone());
        let clock = self.clock.clone();
        let capacity_clock = self.runtime.monitor.config.clone();
        let mut coordinator = Coordinator::new(
            actions,
            Arc::new(move || Ok(capacity_clock.concurrency()?.usage)),
        );
        coordinator.clock = Arc::new(move || *clock.lock().unwrap());
        coordinator
    }
}

fn query_options(source: Source, at: DateTime<Utc>) -> QueryOptions {
    QueryOptions {
        source,
        reason: "oauth_scheduler_parity".into(),
        at,
        requested_at: None,
        timeout: 10,
        generation: None,
    }
}

fn has_no_automatic_attempts(quota_query: &Value) -> bool {
    match quota_query.get("automatic_attempts") {
        None | Some(Value::Null) => true,
        Some(attempts) => attempts.as_array().is_some_and(|items| items.is_empty()),
    }
}

async fn wait_recovery_status(h: &Harness, id: i64, expected: &str) {
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            if h.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                ["recovery_intent"]["status"]
                == expected
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("scheduled recovery reaches its terminal status");
}

fn cached_result(row: &Value, at: DateTime<Utc>, data: Value) -> Value {
    let summary = quota::from_usage_data(&data, row, at);
    json!({
        "account_id":row["id"],
        "template_type":"oauth",
        "success":true,
        "queried_at":datetime(at),
        "data":data,
        "oauth_quota":summary,
        "source":"sub2api_admin_usage"
    })
}

async fn save_cached(harness: &Harness, id: i64, value: Value) {
    harness
        .runtime
        .monitor
        .store
        .transaction(|state| {
            state["oauth_results"][id.to_string()] = value;
            Ok(())
        })
        .expect("save synthetic quota result to runner owned state");
}

async fn manual_usage_payload(runtime: &Runtime, id: i64) -> Value {
    let row = runtime
        .actions
        .account(id, None)
        .await
        .expect("read the synthetic account before a Runtime usage action");
    json!({
        "action":"query_usage",
        "expected_version":account_version(&row)
    })
}

async fn wait_for_quota_batch_completion(harness: &Harness) -> Value {
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let progress = harness.runtime.quota_progress();
            if progress["status"] == "completed" {
                return progress;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("Runtime quota-refresh batch must reach a terminal progress state")
}

async fn prepare_expired_recovery(harness: &Harness, row: &Value, due: DateTime<Utc>) {
    let id = integer(&row["id"]).unwrap();
    let block_at = due - Duration::hours(3);
    let reset_at = due - Duration::seconds(60);
    sqlx::query(
        "UPDATE accounts SET rate_limited_at=$1,rate_limit_reset_at=$2,updated_at=$3 WHERE id=$4",
    )
    .bind(block_at)
    .bind(reset_at)
    .bind(harness.now())
    .bind(id)
    .execute(&harness.runtime.db.pool)
    .await
    .expect("seed an expired rate-limit block only in temporary PostgreSQL");

    let observed_at = due - Duration::hours(2);
    let mut depleted = default_usage(observed_at);
    depleted["five_hour"]["utilization"] = json!(100);
    depleted["five_hour"]["resets_at"] = json!(datetime(reset_at));
    save_cached(harness, id, cached_result(row, observed_at, depleted)).await;

    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_recovery_monitor_enabled"] = true.into();
            config["oauth_recovery_connection_account_ids"] = json!([id]);
            config["oauth_recovery_model_account_ids"] = json!([]);
            Ok(())
        })
        .expect("enable recovery only for the synthetic OAuth account");
}

async fn prepare_due_recovery_daily(harness: &Harness, row: &Value, due: DateTime<Utc>) {
    prepare_expired_recovery(harness, row, due).await;
    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_daily_test_enabled"] = true.into();
            config["oauth_daily_test_time"] = "05:00".into();
            Ok(())
        })
        .expect("enable the daily schedule only for synthetic accounts");
    harness.set_now(due - Duration::hours(1));
    harness
        .runtime
        .monitor
        .startup()
        .await
        .expect("initialize daily schedule on the synthetic runtime clock");
    harness.set_now(due);
}

#[test]
fn daily_time_contract_is_pinned() {
    let reference = fixture();
    assert_eq!(
        oauth_daily::next_time(reference_time(), "05:00").unwrap(),
        parse_datetime(&reference["daily"]["next_at_0500_beijing"]).unwrap()
    );
    assert_eq!(
        oauth_daily::next_time(
            parse_datetime(&reference["daily"]["before_0500_beijing"]).unwrap(),
            "05:00",
        )
        .unwrap(),
        parse_datetime(&reference["daily"]["due_0500_beijing"]).unwrap()
    );
    assert_eq!(
        oauth_daily::next_time(
            parse_datetime(&reference["daily"]["due_0500_beijing"]).unwrap(),
            "00:00",
        )
        .unwrap(),
        parse_datetime(&reference["daily"]["next_midnight_beijing"]).unwrap()
    );
    for invalid in ["5:00", "24:00", "00:60", "12:30:00", "", "abc"] {
        assert!(
            daily_time(&json!(invalid)).is_err(),
            "invalid time {invalid}"
        );
        assert!(oauth_daily::next_time(reference_time(), invalid).is_err());
    }
}

#[test]
fn current_oauth_upgrade_preserves_tasks_and_history_without_legacy_backfill() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("oauth.json");
    let raw = json!({"version":5,"settings":{"sub2api_admin_token":"fixture-admin"},
        "oauth_results":{"7":{"source":"sub2api_admin_usage","success":true}},
        "scheduler":{"7":{"auto_reset_credit":{"episode":"fixture-issued","stage":"confirming","attempt_at":"2026-10-01T00:00:00Z","consumed":true},
            "recovery_intent":{"status":"recovered","fingerprint":"fixture-old"}},
            "8":{"recovery_intent":{"status":"ready","last_error_code":"connection_failed"}}},
        "recovery_history":{"fixture-history":{"id":1,"account_id":7}},"pending_events":{}});
    fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
    let store = OAuthState::new(path.clone());
    store.transaction(|_| Ok(())).unwrap();
    let current = store.shared_snapshot().unwrap();
    assert_eq!(current["settings"]["sub2api_admin_token"], "fixture-admin");
    assert_eq!(current["oauth_results"], raw["oauth_results"]);
    assert_eq!(current["recovery_history"], raw["recovery_history"]);
    assert_eq!(
        current["scheduler"]["7"]["auto_reset_credit"]["stage"],
        "confirming"
    );
    assert_eq!(
        current["scheduler"]["7"]["auto_reset_credit"]["attempt_at"],
        raw["scheduler"]["7"]["auto_reset_credit"]["attempt_at"]
    );
    assert_eq!(
        current["scheduler"]["8"]["recovery_intent"]["status"],
        "ready"
    );
    assert_eq!(OAuthState::new(path).shared_snapshot().unwrap(), current);
}

#[tokio::test]
async fn active_usage_endpoint_budget_cooldown_manual_priority_and_free_plan_match_reference() {
    let harness = Harness::new().await;
    let plus = harness
        .seed_account("plus", "fixture-access-v1", json!({}))
        .await;
    let id = integer(&plus["id"]).unwrap();
    let start = harness.now();
    let first = harness
        .runtime
        .monitor
        .queries
        .query(id, ADMIN_KEY, query_options(Source::Automatic, start))
        .await;
    assert_eq!(first["success"], true);
    let call = harness.mock.calls().remove(0);
    assert_eq!(call.method, "GET");
    assert_eq!(
        call.path,
        format!("/api/v1/admin/openai/accounts/{id}/quota")
    );
    assert_eq!(call.api_key.as_deref(), Some(ADMIN_KEY));
    assert!(call.authorization.is_none());

    harness.set_now(start + Duration::seconds(3599));
    let blocked = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(blocked["error_code"], "query_cooldown");
    assert_eq!(harness.mock.count("GET", "/quota"), 1);

    harness.set_now(start + Duration::minutes(10));
    let manual = harness
        .runtime
        .monitor
        .queries
        .query(id, ADMIN_KEY, query_options(Source::Manual, harness.now()))
        .await;
    assert_eq!(manual["success"], true);
    let state = harness.runtime.monitor.shared_state().unwrap();
    assert_eq!(
        state["scheduler"][id.to_string()]["quota_query"]["automatic_attempts"],
        json!([datetime(start)])
    );
    assert_eq!(
        state["scheduler"][id.to_string()]["quota_query"]["last_source"],
        "manual"
    );
    harness.set_now(start + Duration::hours(1));
    let cooldown = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(cooldown["error_code"], "query_cooldown");
    assert_eq!(
        cooldown["next_query_at"],
        datetime(start + Duration::minutes(70))
    );
    harness.set_now(start + Duration::minutes(70));
    assert_eq!(
        harness
            .runtime
            .monitor
            .queries
            .query(
                id,
                ADMIN_KEY,
                query_options(Source::Automatic, harness.now()),
            )
            .await["success"],
        true
    );

    let free = harness
        .seed_account("free", "fixture-free-access", json!({}))
        .await;
    let free_id = integer(&free["id"]).unwrap();
    harness.mock.set_usage(
        200,
        Some(json!({
            "seven_day": {
                "utilization": 30,
                "resets_at": datetime(harness.now() + Duration::days(7)),
                "remaining_seconds": 604800,
                "window_minutes": 10080
            }
        })),
    );
    let result = harness
        .runtime
        .monitor
        .queries
        .query(
            free_id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(result["success"], true);
    assert_eq!(result["oauth_quota"]["plan_type"], "free");
    assert_eq!(
        result["oauth_quota"]["ui_windows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 4);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn rolling_automatic_budget_and_backoff_survive_state_reopen() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-budget-token", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let start = harness.now();
    for hour in 0..6 {
        let at = start + Duration::hours(hour);
        harness.set_now(at);
        let result = harness
            .runtime
            .monitor
            .queries
            .query(id, ADMIN_KEY, query_options(Source::Automatic, at))
            .await;
        assert_eq!(result["success"], true, "automatic request {hour}");
    }
    let reopened = harness.after_restart_coordinator();
    harness.set_now(start + Duration::hours(6));
    let blocked = reopened
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(blocked["error_code"], "query_budget");
    assert_eq!(
        blocked["next_query_at"],
        datetime(start + Duration::hours(24))
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 6);
    let automatic_attempts = harness.runtime.monitor.shared_state().unwrap()["scheduler"]
        [id.to_string()]["quota_query"]["automatic_attempts"]
        .clone();
    harness.set_now(start + Duration::hours(6) + Duration::minutes(1));
    let manual = reopened
        .query(id, ADMIN_KEY, query_options(Source::Manual, harness.now()))
        .await;
    assert_eq!(manual["success"], true);
    assert_eq!(
        harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]["quota_query"]
            ["automatic_attempts"],
        automatic_attempts
    );
    assert_eq!(
        reopened
            .query(
                id,
                ADMIN_KEY,
                query_options(Source::Automatic, harness.now()),
            )
            .await["error_code"],
        "query_budget"
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 7);
    harness.set_now(start + Duration::hours(24));
    assert_eq!(
        reopened
            .query(
                id,
                ADMIN_KEY,
                query_options(Source::Automatic, harness.now()),
            )
            .await["success"],
        true
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 8);
    assert_eq!(
        harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]["quota_query"]
            ["automatic_attempts"],
        json!([
            datetime(start + Duration::hours(1)),
            datetime(start + Duration::hours(2)),
            datetime(start + Duration::hours(3)),
            datetime(start + Duration::hours(4)),
            datetime(start + Duration::hours(5)),
            datetime(start + Duration::hours(24))
        ])
    );

    let failures = harness
        .seed_account("plus", "fixture-backoff-token", json!({}))
        .await;
    let failure_id = integer(&failures["id"]).unwrap();
    let failure_start = harness.now() + Duration::days(2);
    harness.mock.set_usage(503, None);
    let mut failure_coordinator = harness.after_restart_coordinator();
    for (index, hours) in [1_i64, 3, 6, 12, 12].into_iter().enumerate() {
        let at = if index == 0 {
            failure_start
        } else {
            harness.now()
        };
        harness.set_now(at);
        let failed = failure_coordinator
            .query(failure_id, ADMIN_KEY, query_options(Source::Automatic, at))
            .await;
        assert_eq!(failed["error_code"], "http_503");
        let retry_at = at + Duration::hours(hours);
        let state = failure_coordinator
            .actions
            .queries
            .oauth
            .shared_snapshot()
            .unwrap();
        assert_eq!(
            state["scheduler"][failure_id.to_string()]["quota_query"]["retry_at"],
            datetime(retry_at)
        );
        harness.set_now(retry_at - Duration::seconds(1));
        let blocked = failure_coordinator
            .query(
                failure_id,
                ADMIN_KEY,
                query_options(Source::Automatic, harness.now()),
            )
            .await;
        assert_eq!(blocked["skipped"], true);
        assert_eq!(blocked["next_query_at"], datetime(retry_at));
        harness.set_now(retry_at);
        if index == 0 {
            // Re-open the state file after the first durable backoff receipt.
            failure_coordinator = harness.after_restart_coordinator();
        }
    }
    assert_eq!(harness.mock.count("GET", "/quota"), 13);
    harness.close().await;
}

#[tokio::test]
async fn future_full_quota_keeps_existing_backoff_until_an_available_response() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-full-backoff", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let start = harness.now();
    harness.mock.set_usage(503, None);
    for hour in [0_i64, 1, 4] {
        let at = start + Duration::hours(hour);
        harness.set_now(at);
        let failed = harness
            .runtime
            .monitor
            .queries
            .query(id, ADMIN_KEY, query_options(Source::Automatic, at))
            .await;
        assert_eq!(failed["error_code"], "http_503");
    }
    let retry_at = start + Duration::hours(10);
    let failure_state = harness.runtime.monitor.shared_state().unwrap()["scheduler"]
        [id.to_string()]["quota_query"]
        .clone();
    assert_eq!(failure_state["failure_count"], 3);
    assert_eq!(failure_state["retry_at"], datetime(retry_at));

    let reset = start + Duration::hours(7);
    harness.set_now(start + Duration::hours(5));
    harness.mock.set_usage(
        200,
        Some(json!({
            "five_hour":{"utilization":100,"resets_at":datetime(reset)},
            "seven_day":{"utilization":30,"resets_at":datetime(start + Duration::days(7))}
        })),
    );
    let manual = harness
        .runtime
        .monitor
        .queries
        .query(id, ADMIN_KEY, query_options(Source::Manual, harness.now()))
        .await;
    assert_eq!(manual["success"], true);
    let preserved = &harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
        ["quota_query"];
    assert_eq!(preserved["failure_count"], 3);
    assert_eq!(preserved["retry_at"], datetime(retry_at));
    harness.set_now(reset + Duration::minutes(1));
    let blocked = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(blocked["error_code"], "query_backoff");
    assert_eq!(blocked["next_query_at"], datetime(retry_at));
    assert_eq!(harness.mock.count("GET", "/quota"), 4);

    harness.set_now(retry_at);
    harness.mock.set_usage(200, None);
    let available = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(available["success"], true);
    let cleared = &harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
        ["quota_query"];
    assert_eq!(cleared["failure_count"], 0);
    assert_eq!(cleared["retry_at"], "");
    assert_eq!(harness.mock.count("GET", "/quota"), 5);
    harness.close().await;
}

#[tokio::test]
async fn depleted_windows_wait_for_latest_exact_reset_and_missing_data_keeps_good_cache() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-reset-token", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let now = harness.now();
    let early = now + Duration::hours(1);
    let latest = now + Duration::hours(2);
    let depleted = json!({
        "five_hour":{"utilization":100,"resets_at":datetime(early)},
        "seven_day":{"utilization":100,"resets_at":datetime(latest)}
    });
    let good = cached_result(&row, now - Duration::hours(2), depleted.clone());
    save_cached(&harness, id, good.clone()).await;
    let blocked = harness
        .runtime
        .monitor
        .queries
        .query(id, ADMIN_KEY, query_options(Source::Automatic, now))
        .await;
    assert_eq!(blocked["error_code"], "waiting_reset");
    assert_eq!(blocked["next_query_at"], datetime(latest));
    harness.set_now(latest - Duration::seconds(1));
    assert_eq!(
        harness
            .runtime
            .monitor
            .queries
            .query(
                id,
                ADMIN_KEY,
                query_options(Source::Automatic, harness.now()),
            )
            .await["error_code"],
        "waiting_reset"
    );
    harness.set_now(latest);
    let available = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(available["success"], true);
    assert_eq!(harness.mock.count("GET", "/quota"), 1);

    let previous = cached_result(
        &row,
        harness.now() - Duration::hours(2),
        default_usage(harness.now()),
    );
    save_cached(&harness, id, previous.clone()).await;
    harness.mock.set_usage(
        200,
        Some(json!({"seven_day":{"utilization":30,"resets_at":datetime(harness.now() + Duration::days(7))}})),
    );
    harness.set_now(harness.now() + Duration::hours(1));
    let incomplete = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(incomplete["error_code"], "incomplete_quota");
    let state = harness.runtime.monitor.shared_state().unwrap();
    assert_eq!(state["oauth_results"][id.to_string()], previous);
    assert_eq!(
        state["scheduler"][id.to_string()]["quota_query"]["failure_count"],
        1
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 2);
    harness.close().await;
}

#[tokio::test]
async fn auth_pause_rotates_with_credentials_and_corrupt_state_fails_closed() {
    for status in [401_u16, 402] {
        let harness = Harness::new().await;
        let row = harness
            .seed_account("plus", "fixture-auth-token-v1", json!({}))
            .await;
        let id = integer(&row["id"]).unwrap();
        let start = harness.now();
        harness.mock.set_usage(status, None);
        let failed = harness
            .runtime
            .monitor
            .queries
            .query(id, ADMIN_KEY, query_options(Source::Automatic, start))
            .await;
        assert_eq!(failed["error_code"], format!("http_{status}"));
        let reopened = harness.after_restart_coordinator();
        harness.set_now(start + Duration::days(2));
        let paused = reopened
            .query(
                id,
                ADMIN_KEY,
                query_options(Source::Automatic, harness.now()),
            )
            .await;
        assert_eq!(paused["error_code"], "auth_paused");
        assert_eq!(harness.mock.count("GET", "/quota"), 1);
        sqlx::query("UPDATE accounts SET credentials=$1 WHERE id=$2")
            .bind(SqlJson(json!({"plan_type":"plus","access_token":"fixture-auth-token-v2","refresh_token":"fixture-refresh-token"})))
            .bind(id)
            .execute(&harness.runtime.db.pool)
            .await
            .unwrap();
        harness.mock.set_usage(200, None);
        let rotated = reopened
            .query(
                id,
                ADMIN_KEY,
                query_options(Source::Automatic, harness.now()),
            )
            .await;
        assert_eq!(rotated["success"], true);
        assert!(
            harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                ["quota_query"]
                .get("auth_fingerprint")
                .is_none()
        );
        assert_eq!(harness.mock.count("GET", "/quota"), 2);
        harness.close().await;
    }

    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-manual-auth-unpause", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let start = harness.now();
    harness.mock.set_usage(401, None);
    let failed = harness
        .runtime
        .monitor
        .queries
        .query(id, ADMIN_KEY, query_options(Source::Automatic, start))
        .await;
    assert_eq!(failed["error_code"], "http_401");
    let attempts = harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
        ["quota_query"]["automatic_attempts"]
        .clone();
    harness.set_now(start + Duration::minutes(10));
    harness.mock.set_usage(200, None);
    let manual = harness
        .runtime
        .monitor
        .queries
        .query(id, ADMIN_KEY, query_options(Source::Manual, harness.now()))
        .await;
    assert_eq!(manual["success"], true);
    let state = harness.runtime.monitor.shared_state().unwrap();
    assert_eq!(
        state["scheduler"][id.to_string()]["quota_query"]["automatic_attempts"],
        attempts
    );
    assert!(state["scheduler"][id.to_string()]["quota_query"]
        .get("auth_fingerprint")
        .is_none());
    harness.set_now(start + Duration::hours(1));
    assert_eq!(
        harness
            .runtime
            .monitor
            .queries
            .query(
                id,
                ADMIN_KEY,
                query_options(Source::Automatic, harness.now())
            )
            .await["error_code"],
        "query_cooldown"
    );
    harness.set_now(start + Duration::minutes(70));
    assert_eq!(
        harness
            .runtime
            .monitor
            .queries
            .query(
                id,
                ADMIN_KEY,
                query_options(Source::Automatic, harness.now())
            )
            .await["success"],
        true
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 3);
    harness.close().await;

    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-corrupt-token", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let state_path = harness.runtime.settings.usage_path.clone();
    for invalid in [
        br#"{not-json"#.to_vec(),
        serde_json::to_vec(&json!({"scheduler":[]})).unwrap(),
        serde_json::to_vec(&json!({"scheduler":{(id.to_string()):{"quota_query":{"automatic_attempts":"not-list"}}}})).unwrap(),
    ] {
        fs::write(&state_path, invalid).unwrap();
        for source in [Source::Automatic, Source::Manual] {
            let blocked = harness
                .runtime
                .monitor
                .queries
                .query(id, ADMIN_KEY, query_options(source, harness.now()))
                .await;
            assert_eq!(blocked["error_code"], "query_state_unavailable");
            assert!(blocked["skipped"].as_bool().unwrap_or(false));
        }
    }
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    fs::remove_file(&state_path).unwrap();
    for source in [Source::Automatic, Source::Manual] {
        let blocked = harness
            .runtime
            .monitor
            .queries
            .query(id, ADMIN_KEY, query_options(source, harness.now()))
            .await;
        assert_eq!(blocked["error_code"], "query_state_unavailable");
    }
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    harness.close().await;
}

#[tokio::test]
async fn invalid_usage_json_consumes_automatic_budget_without_replay() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-invalid-json", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    harness.mock.set_usage_raw(200, b"{not-json".to_vec());
    let first = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(first["error_code"], "usage_query_error");
    let metadata = &harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
        ["quota_query"];
    assert_eq!(metadata["automatic_attempts"].as_array().unwrap().len(), 1);
    assert_eq!(metadata["failure_count"], 1);
    let second = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(second["error_code"], "query_cooldown");
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    harness.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn reservation_write_failure_prevents_automatic_and_manual_http() {
    use std::os::unix::fs::PermissionsExt;
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-reservation-failure", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let parent = harness.runtime.settings.usage_path.parent().unwrap();
    let before = fs::metadata(parent).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(parent, fs::Permissions::from_mode(0o500)).unwrap();
    for source in [Source::Automatic, Source::Manual] {
        let result = harness
            .runtime
            .monitor
            .queries
            .query(id, ADMIN_KEY, query_options(source, harness.now()))
            .await;
        assert_eq!(result["error_code"], "query_state_unavailable");
        assert_eq!(result["skipped"], true);
    }
    fs::set_permissions(parent, fs::Permissions::from_mode(before)).unwrap();
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    assert!(harness.runtime.monitor.shared_state().is_ok());
    harness.close().await;
}

#[cfg(unix)]
#[tokio::test]
async fn reservation_precedes_http_and_failed_result_write_keeps_the_reservation() {
    use std::os::unix::fs::PermissionsExt;
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-write-token", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let path = harness.runtime.settings.usage_path.clone();
    let raw_before_request = Arc::new(StdMutex::new(None::<Value>));
    let gate = Gate::new();
    *harness.mock.usage_gate.lock().unwrap() = Some(gate.clone());
    let now = harness.now();
    let coordinator = harness.runtime.monitor.queries.clone();
    let captured = raw_before_request.clone();
    let query = tokio::spawn(async move {
        coordinator
            .query(
                id,
                ADMIN_KEY,
                QueryOptions {
                    timeout: 2,
                    ..query_options(Source::Automatic, now)
                },
            )
            .await
    });
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .expect("query must write the reservation and then dispatch HTTP");
    *captured.lock().unwrap() = Some(
        serde_json::from_slice(&fs::read(&path).unwrap()).expect("reserved state must be JSON"),
    );
    let query_result = tokio::time::timeout(StdDuration::from_secs(6), query).await;
    gate.release.notify_one();
    *harness.mock.usage_gate.lock().unwrap() = None;
    let query_result = query_result
        .expect("HTTP request timeout must return without replay")
        .unwrap();
    assert_eq!(query_result["error_code"], "timeout");
    let reserved = raw_before_request.lock().unwrap().clone().unwrap();
    assert_eq!(
        reserved["scheduler"][id.to_string()]["quota_query"]["automatic_attempts"],
        json!([datetime(now)])
    );
    assert_eq!(
        reserved["scheduler"][id.to_string()]["quota_query"]["last_source"],
        "automatic"
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 1);

    let root = harness._temp.path().to_path_buf();
    *harness.mock.readonly_after_usage.lock().unwrap() = Some(root.clone());
    harness.mock.set_usage(200, None);
    harness.set_now(now + Duration::hours(2));
    let write_failed = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    let mut permissions = fs::metadata(&root).unwrap().permissions();
    permissions.set_mode(0o700);
    fs::set_permissions(&root, permissions).unwrap();
    assert_eq!(write_failed["error_code"], "query_state_unavailable");
    assert_eq!(write_failed["skipped"], false);
    assert_eq!(harness.mock.count("GET", "/quota"), 2);
    let reopened = harness.after_restart_coordinator();
    let blocked = reopened
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(blocked["error_code"], "query_cooldown");
    assert_eq!(harness.mock.count("GET", "/quota"), 2);
    harness.close().await;
}

#[tokio::test]
async fn concurrent_automatic_and_manual_coordinator_queries_coalesce_once() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-coordinator-coalesce", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let requested_at = Instant::now();
    let start = harness.now();
    let gate = Gate::new();
    *harness.mock.usage_gate.lock().unwrap() = Some(gate.clone());

    let coordinator = harness.runtime.monitor.queries.clone();
    let owner = tokio::spawn(async move {
        coordinator
            .query(
                id,
                ADMIN_KEY,
                QueryOptions {
                    source: Source::Automatic,
                    requested_at: Some(requested_at),
                    ..query_options(Source::Automatic, start)
                },
            )
            .await
    });
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .expect("automatic coordinator owner entered the loopback usage endpoint");

    let barrier = Arc::new(tokio::sync::Barrier::new(8));
    let mut followers = Vec::new();
    for index in 0..7 {
        let barrier = barrier.clone();
        let coordinator = harness.runtime.monitor.queries.clone();
        followers.push(tokio::spawn(async move {
            barrier.wait().await;
            coordinator
                .query(
                    id,
                    ADMIN_KEY,
                    QueryOptions {
                        source: if index % 2 == 0 {
                            Source::Automatic
                        } else {
                            Source::Manual
                        },
                        requested_at: Some(requested_at),
                        ..query_options(Source::Automatic, start)
                    },
                )
                .await
        }));
    }
    barrier.wait().await;
    tokio::time::sleep(StdDuration::from_millis(25)).await;
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    *harness.mock.usage_gate.lock().unwrap() = None;
    gate.release.notify_one();

    let owner_result = owner.await.unwrap();
    let mut results = vec![owner_result];
    for follower in followers {
        results.push(follower.await.unwrap());
    }
    assert!(results.iter().all(|result| result["success"] == true));
    let coalesced_count = results
        .iter()
        .filter(|result| result["coalesced"] == true)
        .count();
    assert_eq!(coalesced_count, 7);
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(
        harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]["quota_query"]
            ["automatic_attempts"],
        json!([datetime(start)])
    );
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn deleted_account_cache_cleanup_preserves_inflight_queries_and_live_results() {
    let harness = Harness::new().await;
    let live = harness
        .seed_account("plus", "fixture-live-cache", json!({}))
        .await;
    let live_id = integer(&live["id"]).unwrap();
    let requested_at = Instant::now();
    let live_result = harness
        .runtime
        .monitor
        .queries
        .query(
            live_id,
            ADMIN_KEY,
            query_options(Source::Manual, harness.now()),
        )
        .await;
    assert_eq!(live_result["success"], true);
    let row = harness
        .seed_account("plus", "fixture-deleted-cache", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let gate = Gate::new();
    *harness.mock.usage_gate.lock().unwrap() = Some(gate.clone());
    let coordinator = harness.runtime.monitor.queries.clone();
    let options = query_options(Source::Manual, harness.now());
    let owner = tokio::spawn(async move { coordinator.query(id, ADMIN_KEY, options).await });
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET deleted_at=$1 WHERE id=$2")
        .bind(harness.now())
        .bind(id)
        .execute(&harness.runtime.db.pool)
        .await
        .unwrap();
    harness.runtime.monitor.inventory(true).await.unwrap();
    let mut follower = Box::pin(
        harness
            .runtime
            .monitor
            .queries
            .join_existing(id, requested_at),
    );
    assert!(futures_util::poll!(&mut follower).is_pending());
    *harness.mock.usage_gate.lock().unwrap() = None;
    gate.release.notify_one();
    let result = owner.await.unwrap();
    assert_eq!(result["success"], true);
    let joined = follower.await.unwrap();
    assert_eq!(joined["success"], true);
    assert_eq!(joined["coalesced"], true);
    assert_eq!(harness.mock.count("GET", "/quota"), 2);
    let persisted = harness.runtime.monitor.shared_state().unwrap()["oauth_results"].clone();
    assert!(persisted[id.to_string()].is_object());
    // A late completion may refill the cache; the next full inventory removes it.
    let (app_url, app_task) = spawn_loopback(sub2ops_server::api::router(
        harness.runtime.0.as_ref().unwrap().clone(),
    ))
    .await;
    let snap_res = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{app_url}/api/desktop/v1/snapshot"))
        .header("x-api-key", ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(snap_res.status().as_u16(), 200);
    app_task.abort();
    let _ = app_task.await;
    assert!(harness
        .runtime
        .monitor
        .queries
        .join_existing(id, requested_at)
        .await
        .is_none());
    assert!(harness
        .runtime
        .monitor
        .queries
        .join_existing(live_id, requested_at)
        .await
        .is_some());
    assert_eq!(
        harness.runtime.monitor.shared_state().unwrap()["oauth_results"],
        persisted
    );
    harness.close().await;
}

#[tokio::test]
async fn single_and_batch_runtime_queries_coalesce_and_keep_request_locks() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-coalesce-token", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let gate = Gate::new();
    *harness.mock.usage_gate.lock().unwrap() = Some(gate.clone());
    let start = harness.now();

    // Exercise the public batch entry point. The direct user action joins the
    // batch-owned usage request without reserving automatic query budget.
    let first_batch = harness
        .runtime
        .0
        .as_ref()
        .unwrap()
        .start_quota_refresh(ADMIN_KEY)
        .await
        .unwrap();
    assert_eq!(first_batch["total"], 1);
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .expect("Runtime batch entered the loopback usage endpoint");
    let runtime = harness.runtime.0.as_ref().unwrap().clone();
    let payload = manual_usage_payload(&runtime, id).await;
    let requested = Instant::now();
    let single = tokio::spawn(async move {
        runtime
            .usage_action(id, &payload, ADMIN_KEY, Some(requested))
            .await
    });
    tokio::time::sleep(StdDuration::from_millis(25)).await;
    *harness.mock.usage_gate.lock().unwrap() = None;
    gate.release.notify_one();
    let single_result = single.await.unwrap().unwrap();
    let batch_result = wait_for_quota_batch_completion(&harness).await;
    assert_eq!(single_result["account"]["id"], id);
    assert_eq!(batch_result["total"], 1);
    assert_eq!(batch_result["items"][0]["status"], "success");
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    let state = harness.runtime.monitor.shared_state().unwrap();
    let quota_query = &state["scheduler"][id.to_string()]["quota_query"];
    assert!(
        has_no_automatic_attempts(quota_query),
        "manual batch and user action must not consume automatic budget: {quota_query}"
    );

    // A later action is a new query, and a later batch is a new batch cycle.
    harness.set_now(start + Duration::hours(1));
    let runtime = harness.runtime.0.as_ref().unwrap().clone();
    let payload = manual_usage_payload(&runtime, id).await;
    runtime
        .usage_action(id, &payload, ADMIN_KEY, Some(Instant::now()))
        .await
        .unwrap();
    assert_eq!(harness.mock.count("GET", "/quota"), 2);
    harness
        .runtime
        .0
        .as_ref()
        .unwrap()
        .start_quota_refresh(ADMIN_KEY)
        .await
        .unwrap();
    let completed = wait_for_quota_batch_completion(&harness).await;
    assert_eq!(completed["total"], 1);
    assert_eq!(harness.mock.count("GET", "/quota"), 3);

    // The UI waiter can be cancelled while the Runtime-owned request keeps its
    // account lease until the already-dispatched loopback request returns.
    let cancel_gate = Gate::new();
    *harness.mock.usage_gate.lock().unwrap() = Some(cancel_gate.clone());
    harness.set_now(start + Duration::hours(2));
    let runtime = harness.runtime.0.as_ref().unwrap().clone();
    let payload = manual_usage_payload(&runtime, id).await;
    let cancelled_waiter = tokio::spawn(async move {
        runtime
            .usage_action(id, &payload, ADMIN_KEY, Some(Instant::now()))
            .await
    });
    tokio::time::timeout(StdDuration::from_secs(5), cancel_gate.entered.notified())
        .await
        .expect("cancelled user-action waiter entered loopback HTTP");
    cancelled_waiter.abort();
    let _ = cancelled_waiter.await;
    let held = match harness.runtime.monitor.lease(&row) {
        Ok(lease) => {
            drop(lease);
            panic!("cancelled UI waiter must leave the dispatched request owner holding its lease")
        }
        Err(error) => error,
    };
    assert_eq!(held.status.as_u16(), 409);
    *harness.mock.usage_gate.lock().unwrap() = None;
    cancel_gate.release.notify_one();
    tokio::time::timeout(StdDuration::from_secs(5), async {
        loop {
            if let Ok(lease) = harness.runtime.monitor.lease(&row) {
                drop(lease);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("owner must release the account lock after its dispatched request ends");
    assert_eq!(harness.mock.count("GET", "/quota"), 4);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn runtime_shutdown_waits_for_batch_request_before_releasing_account_lock() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-shutdown-batch-inflight", json!({}))
        .await;
    let gate = Gate::new();
    *harness.mock.usage_gate.lock().unwrap() = Some(gate.clone());
    let runtime = harness.runtime.0.as_ref().unwrap().clone();
    let batch = runtime.start_quota_refresh(ADMIN_KEY).await.unwrap();
    assert_eq!(batch["total"], 1);
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .expect("Runtime-owned batch request must enter loopback HTTP before shutdown");

    let runtime = harness.runtime.0.as_ref().unwrap().clone();
    let shutdown = tokio::spawn(async move { runtime.close().await });
    tokio::time::sleep(StdDuration::from_millis(25)).await;
    let shutdown_waits_for_request = !shutdown.is_finished();
    let account_lock_is_held = match harness.runtime.monitor.lease(&row) {
        Ok(lease) => {
            drop(lease);
            false
        }
        Err(error) => error.status.as_u16() == 409,
    };
    let dispatched_before_release = harness.mock.count("GET", "/quota");

    *harness.mock.usage_gate.lock().unwrap() = None;
    gate.release.notify_one();
    let shutdown_completed = tokio::time::timeout(StdDuration::from_secs(8), shutdown)
        .await
        .is_ok_and(|result| result.is_ok());
    let account_lock_released = match harness.runtime.monitor.lease(&row) {
        Ok(lease) => {
            drop(lease);
            true
        }
        Err(_) => false,
    };
    let progress = harness.runtime.quota_progress();
    let request_count_after_shutdown = harness.mock.count("GET", "/quota");
    let unexpected = harness.mock.unexpected();

    harness.cleanup_after_runtime_close().await;

    assert!(
        shutdown_waits_for_request,
        "shutdown must wait for the owner request"
    );
    assert!(
        account_lock_is_held,
        "the dispatched batch must retain its account lease"
    );
    assert_eq!(dispatched_before_release, 1);
    assert!(
        shutdown_completed,
        "Runtime shutdown must finish after the request returns"
    );
    assert!(
        account_lock_released,
        "shutdown must release the owner lease after completion"
    );
    assert_eq!(progress["status"], "completed");
    assert_eq!(progress["items"][0]["status"], "success");
    assert_eq!(
        request_count_after_shutdown, 1,
        "shutdown must not replay the query"
    );
    assert!(unexpected.is_empty());
}

#[tokio::test]
async fn runtime_batch_joins_manual_single_query_that_started_first() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-single-first-batch-join", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let gate = Gate::new();
    *harness.mock.usage_gate.lock().unwrap() = Some(gate.clone());
    let runtime = harness.runtime.0.as_ref().unwrap().clone();
    let payload = manual_usage_payload(&runtime, id).await;
    let single = tokio::spawn(async move {
        runtime
            .usage_action(id, &payload, ADMIN_KEY, Some(Instant::now()))
            .await
    });
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .expect("single Runtime usage action must own the loopback HTTP request");

    // Accept the real Runtime batch before releasing the single-action gate,
    // matching the legacy ordering where start_batch ran while the owner was
    // blocked in usage HTTP.
    let batch = harness
        .runtime
        .0
        .as_ref()
        .unwrap()
        .start_quota_refresh(ADMIN_KEY)
        .await
        .unwrap();
    assert_eq!(batch["total"], 1);
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    *harness.mock.usage_gate.lock().unwrap() = None;
    gate.release.notify_one();

    assert_eq!(single.await.unwrap().unwrap()["account"]["id"], id);
    let completed = wait_for_quota_batch_completion(&harness).await;
    assert_eq!(completed["completed"], 1);
    assert_eq!(completed["items"][0]["status"], "success");
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    let state = harness.runtime.monitor.shared_state().unwrap();
    let quota_query = &state["scheduler"][id.to_string()]["quota_query"];
    assert!(
        has_no_automatic_attempts(quota_query),
        "joining a manual single request must not reserve automatic budget: {quota_query}"
    );
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn monitor_and_direct_query_share_one_inflight_usage_request() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    for monitor_first in [true, false] {
        let harness = Harness::new().await;
        let row = harness
            .seed_account(
                "plus",
                &format!("fixture-monitor-query-join-{monitor_first}"),
                json!({}),
            )
            .await;
        let id = integer(&row["id"]).unwrap();
        harness.set_now(due - Duration::hours(1));
        harness.runtime.monitor.startup().await.unwrap();
        let baseline_attempts = harness.runtime.monitor.shared_state().unwrap()["scheduler"]
            [id.to_string()]["quota_query"]["automatic_attempts"]
            .clone();
        let baseline = baseline_attempts.as_array().cloned().unwrap_or_default();
        assert!(
            !baseline.contains(&json!(datetime(due))),
            "the injected due time must be a new automatic reservation: {baseline_attempts}"
        );
        harness.set_now(due);
        let gate = Gate::new();
        *harness.mock.usage_gate.lock().unwrap() = Some(gate.clone());

        let tick = |harness: &Harness| {
            let monitor = harness.runtime.monitor.clone();
            tokio::spawn(async move { monitor.tick().await })
        };

        let direct;
        let background;
        if monitor_first {
            background = tick(&harness);
            tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
                .await
                .expect("monitor worker must enter the loopback usage request");
            let runtime = harness.runtime.0.as_ref().unwrap().clone();
            let payload = manual_usage_payload(&runtime, id).await;
            let requested = Instant::now();
            direct = tokio::spawn(async move {
                runtime
                    .usage_action(id, &payload, ADMIN_KEY, Some(requested))
                    .await
            });
        } else {
            let runtime = harness.runtime.0.as_ref().unwrap().clone();
            let payload = manual_usage_payload(&runtime, id).await;
            let requested = Instant::now();
            direct = tokio::spawn(async move {
                runtime
                    .usage_action(id, &payload, ADMIN_KEY, Some(requested))
                    .await
            });
            tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
                .await
                .expect("direct Runtime usage action must enter the loopback usage request");
            background = tick(&harness);
        }
        tokio::time::sleep(StdDuration::from_millis(25)).await;
        *harness.mock.usage_gate.lock().unwrap() = None;
        gate.release.notify_one();
        background.await.unwrap().unwrap();
        let direct_result = direct.await.unwrap().unwrap();
        assert_eq!(direct_result["account"]["id"], id);
        let expected_usage_calls;
        if monitor_first {
            tokio::time::timeout(StdDuration::from_secs(8), async {
                loop {
                    let attempts = harness.runtime.monitor.shared_state().unwrap()["scheduler"]
                        [id.to_string()]["quota_query"]["automatic_attempts"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    let new_due_reservations = attempts
                        .iter()
                        .filter(|value| **value == json!(datetime(due)))
                        .count();
                    if attempts.len() == baseline.len() + 1 && new_due_reservations == 1 {
                        break;
                    }
                    tokio::time::sleep(StdDuration::from_millis(10)).await;
                }
            })
            .await
            .expect("monitor-owned query must consume one automatic budget reservation");
            let runtime = harness.runtime.0.as_ref().unwrap().clone();
            let payload = manual_usage_payload(&runtime, id).await;
            runtime
                .usage_action(id, &payload, ADMIN_KEY, Some(Instant::now()))
                .await
                .unwrap();
            expected_usage_calls = 2;
            let mut expected_attempts = baseline.clone();
            expected_attempts.push(json!(datetime(due)));
            assert_eq!(
                harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                    ["quota_query"]["automatic_attempts"],
                json!(expected_attempts),
                "the joined manual request must preserve the preexisting budget history"
            );
        } else {
            let state = harness.runtime.monitor.shared_state().unwrap();
            let quota_query = &state["scheduler"][id.to_string()]["quota_query"];
            assert!(
                quota_query["automatic_attempts"] == baseline_attempts,
                "a running manual action must not spend automatic budget: {quota_query}"
            );
            expected_usage_calls = 1;
        }
        assert_eq!(harness.mock.count("GET", "/quota"), expected_usage_calls);
        assert_eq!(
            harness.mock.count("POST", "/test"),
            0,
            "joining an ordinary quota query must not dispatch recovery model tests"
        );
        assert!(harness.mock.unexpected().is_empty());
        harness.close().await;
    }
}

#[tokio::test]
async fn concurrent_quota_refresh_callers_share_one_runtime_batch() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-batch-coalesce", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let gate = Gate::new();
    *harness.mock.usage_gate.lock().unwrap() = Some(gate.clone());
    let runtime = harness.runtime.0.as_ref().unwrap();
    let first = runtime.start_quota_refresh(ADMIN_KEY).await.unwrap();
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    let second = runtime.start_quota_refresh(ADMIN_KEY).await.unwrap();
    assert_eq!(first["id"], second["id"]);
    assert_eq!(second["status"], "running");
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    gate.release.notify_one();
    let report = wait_for_quota_batch_completion(&harness).await;
    assert_eq!(report["items"][0]["status"], "success");
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    let state = harness.runtime.monitor.shared_state().unwrap();
    assert!(has_no_automatic_attempts(
        &state["scheduler"][id.to_string()]["quota_query"]
    ));
    harness.close().await;
}

#[tokio::test]
async fn quota_refresh_ignores_probe_batch_cap_and_queries_all_accounts() {
    let harness = Harness::new().await;
    // Config files written before 0.1.93 can still carry this retired key.
    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_early_probe_batch_size"] = 1.into();
            Ok(())
        })
        .unwrap();
    let mut ids = Vec::new();
    for index in 0..3 {
        let row = harness
            .seed_account("plus", &format!("fixture-force-all-{index}"), json!({}))
            .await;
        ids.push(integer(&row["id"]).unwrap());
    }

    harness
        .runtime
        .0
        .as_ref()
        .unwrap()
        .start_quota_refresh(ADMIN_KEY)
        .await
        .unwrap();
    let report = wait_for_quota_batch_completion(&harness).await;
    assert_eq!(report["total"], 3);
    assert_eq!(report["completed"], 3);
    assert!(report["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["status"] == "success"));
    assert_eq!(harness.mock.count("GET", "/quota"), 3);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    let state = harness.runtime.monitor.shared_state().unwrap();
    for id in ids {
        assert_eq!(state["oauth_results"][id.to_string()]["success"], true);
        assert!(parse_datetime(&state["oauth_results"][id.to_string()]["queried_at"]).is_some());
    }
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn monitor_recovers_fresh_available_quota_once_at_0459_beijing() {
    let due = Utc.with_ymd_and_hms(2026, 9, 29, 20, 59, 0).unwrap();
    assert!(due
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .to_rfc3339()
        .contains("T04:59:00+08:00"));
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-force-recovery-0459", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    prepare_expired_recovery(&harness, &row, due).await;
    harness.set_now(due);
    harness.mock.clear_block_on_test(id);

    harness.runtime.monitor.startup().await.unwrap();
    harness.runtime.monitor.tick().await.unwrap();
    wait_recovery_status(&harness, id, "recovered").await;
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    assert_eq!(
        harness.runtime.monitor.row(id).await.unwrap()["rate_limited_at"],
        Value::Null
    );
    let state = harness.runtime.monitor.shared_state().unwrap();
    let event = state["pending_events"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    assert_eq!(event["status"], "recovered");
    assert_eq!(event["model_id"], "gpt-5.6-luna");

    harness.set_now(due + Duration::seconds(1));
    harness.runtime.monitor.tick().await.unwrap();
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    assert_eq!(
        harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
            ["recovery_intent"]["status"],
        "recovered"
    );
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn runtime_batch_waits_for_busy_account_without_spending_budget() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-batch-busy-account", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let held = harness.runtime.monitor.lease(&row).unwrap();
    let waiting = harness
        .runtime
        .0
        .as_ref()
        .unwrap()
        .start_quota_refresh(ADMIN_KEY)
        .await
        .unwrap();
    assert_eq!(waiting["total"], 1);

    let progress = tokio::time::timeout(StdDuration::from_secs(5), async {
        loop {
            let progress = harness.runtime.quota_progress();
            if progress["items"]
                .as_array()
                .is_some_and(|items| items.len() == 1 && items[0]["status"] == "queued")
            {
                break progress;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "single-account batch did not queue behind the held account lease: {}",
            harness.runtime.quota_progress()
        )
    });
    assert_eq!(progress["items"][0]["status"], "queued");
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    let state = harness.runtime.monitor.shared_state().unwrap();
    let quota_query = &state["scheduler"][id.to_string()]["quota_query"];
    assert!(
        has_no_automatic_attempts(quota_query),
        "a queued manual batch must not reserve automatic budget: {quota_query}"
    );

    drop(held);
    let completed = wait_for_quota_batch_completion(&harness).await;
    assert_eq!(completed["total"], 1);
    assert_eq!(completed["completed"], 1);
    assert_eq!(completed["items"][0]["status"], "success");
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn linked_credentials_share_locks_and_runtime_batch_ignores_probe_cap() {
    let harness = Harness::new().await;
    let parent = harness
        .seed_account("plus", "fixture-shared-credential", json!({}))
        .await;
    let child = harness
        .seed_account("plus", "fixture-shared-credential", json!({}))
        .await;
    let parent_id = integer(&parent["id"]).unwrap();
    let child_id = integer(&child["id"]).unwrap();
    sqlx::query("UPDATE accounts SET parent_account_id=$1 WHERE id=$2")
        .bind(parent_id)
        .bind(child_id)
        .execute(&harness.runtime.db.pool)
        .await
        .expect("link only synthetic OAuth rows to a shared credential owner");
    let parent_row = harness.runtime.monitor.row(parent_id).await.unwrap();
    let held = harness.runtime.monitor.lease(&parent_row).unwrap();
    let waiting = harness
        .runtime
        .0
        .as_ref()
        .unwrap()
        .start_quota_refresh(ADMIN_KEY)
        .await
        .unwrap();
    assert_eq!(waiting["total"], 2);
    let queued = tokio::time::timeout(StdDuration::from_secs(5), async {
        loop {
            let progress = harness.runtime.quota_progress();
            let queued = progress["items"].as_array().is_some_and(|items| {
                items.len() == 2
                    && items.iter().any(|item| item["status"] == "queued")
                    && items
                        .iter()
                        .all(|item| item["status"] == "queued" || item["status"] == "pending")
            });
            if queued {
                break progress;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await;
    let queued = if let Ok(queued) = queued {
        queued
    } else {
        let state = harness.runtime.monitor.shared_state().unwrap();
        let progress = harness.runtime.quota_progress();
        panic!(
            "linked batch did not reach a queued/pending state behind the shared credential lock: {}",
            json!({
                "progress":progress,
                "usage_get":harness.mock.count("GET", "/quota"),
                "parent_attempts":state["scheduler"][parent_id.to_string()]["quota_query"]["automatic_attempts"],
                "child_attempts":state["scheduler"][child_id.to_string()]["quota_query"]["automatic_attempts"]
            })
        );
    };
    assert_eq!(queued["total"], 2);
    assert_eq!(queued["completed"], 0);
    assert!(queued["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["status"] == "queued"));
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    let state = harness.runtime.monitor.shared_state().unwrap();
    for id in [parent_id, child_id] {
        let quota_query = &state["scheduler"][id.to_string()]["quota_query"];
        assert!(
            has_no_automatic_attempts(quota_query),
            "queued manual batch must not reserve automatic budget for {id}: {quota_query}"
        );
    }
    drop(held);

    let refreshed = wait_for_quota_batch_completion(&harness).await;
    assert_eq!(refreshed["total"], 2);
    assert_eq!(refreshed["completed"], 2);
    assert!(refreshed["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["status"] == "success"));
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(
        harness
            .mock
            .count("GET", &format!("/accounts/{child_id}/usage")),
        1
    );

    let third = harness
        .seed_account("plus", "fixture-third-credential", json!({}))
        .await;
    let third_id = integer(&third["id"]).unwrap();
    let all = harness
        .runtime
        .0
        .as_ref()
        .unwrap()
        .start_quota_refresh(ADMIN_KEY)
        .await
        .unwrap();
    assert_eq!(all["total"], 3);
    let all = wait_for_quota_batch_completion(&harness).await;
    assert_eq!(all["completed"], 3);
    assert_eq!(harness.mock.count("GET", "/quota"), 3);
    assert_eq!(
        harness
            .mock
            .count("GET", &format!("/accounts/{child_id}/usage")),
        2
    );
    assert_eq!(
        harness
            .mock
            .calls()
            .iter()
            .filter(|call| call.method == "GET")
            .count(),
        5
    );
    assert_eq!(
        harness.runtime.monitor.row(third_id).await.unwrap()["type"],
        "oauth"
    );
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn manual_runtime_batch_refreshes_cooldown_without_automatic_budget() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-manual-batch-cooldown", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let start = Utc::now();
    harness.set_now(start);
    let automatic = harness
        .runtime
        .monitor
        .queries
        .query(id, ADMIN_KEY, query_options(Source::Automatic, start))
        .await;
    assert_eq!(automatic["success"], true);
    let initial = harness.runtime.monitor.shared_state().unwrap();
    let initial_attempts =
        initial["scheduler"][id.to_string()]["quota_query"]["automatic_attempts"].clone();
    assert_eq!(initial_attempts, json!([datetime(start)]));

    harness
        .runtime
        .0
        .as_ref()
        .unwrap()
        .start_quota_refresh(ADMIN_KEY)
        .await
        .unwrap();
    let batch = wait_for_quota_batch_completion(&harness).await;
    assert_eq!(batch["total"], 1);
    assert_eq!(batch["items"][0]["status"], "success");
    let after_batch = harness.runtime.monitor.shared_state().unwrap();
    let query = &after_batch["scheduler"][id.to_string()]["quota_query"];
    assert_eq!(query["last_source"], "manual");
    assert_eq!(query["automatic_attempts"], initial_attempts);
    assert_eq!(harness.mock.count("GET", "/quota"), 2);

    let batch_query_at = parse_datetime(&query["last_query_at"]).unwrap();
    harness.set_now(batch_query_at + Duration::minutes(59));
    let blocked = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(blocked["error_code"], "query_cooldown");
    assert_eq!(
        blocked["next_query_at"],
        datetime(batch_query_at + Duration::hours(1))
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 2);

    harness.set_now(batch_query_at + Duration::hours(1));
    let available = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(available["success"], true);
    assert_eq!(harness.mock.count("GET", "/quota"), 3);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn daily_schedule_hot_update_eligibility_and_missed_restart_never_catch_up() {
    let harness = Harness::new().await;
    let reference = fixture();
    let before = parse_datetime(&reference["daily"]["before_0500_beijing"]).unwrap();
    let due = parse_datetime(&reference["daily"]["due_0500_beijing"]).unwrap();
    assert_eq!(oauth_daily::next_time(before, "05:00").unwrap(), due);
    assert_eq!(
        oauth_daily::next_time(due, "05:00").unwrap(),
        due + Duration::days(1)
    );
    assert_eq!(
        oauth_daily::next_time(due, "00:00").unwrap(),
        parse_datetime(&reference["daily"]["next_midnight_beijing"]).unwrap()
    );

    let now = due - Duration::seconds(1);
    harness.set_now(now);
    let config = json!({"oauth_daily_test_enabled":true,"oauth_daily_test_time":"05:00"});
    let schedule = Schedule::new(harness.runtime.monitor.store.clone());
    schedule.startup(&config, now).unwrap();
    harness.set_now(due + Duration::minutes(2));
    schedule.tick(&config, harness.now()).unwrap();
    assert!(schedule.claim(&config, harness.now()).unwrap().is_none());
    let missed = harness.runtime.monitor.shared_state().unwrap()["daily_test"]["batches"]
        ["2026-09-22"]
        .clone();
    assert_eq!(missed["status"], "missed");
    let updated = json!({"oauth_daily_test_enabled":true,"oauth_daily_test_time":"06:00"});
    schedule.tick(&updated, harness.now()).unwrap();
    let after_update = harness.runtime.monitor.shared_state().unwrap()["daily_test"].clone();
    assert_eq!(
        after_update["next_run_at"],
        datetime(due + Duration::hours(1))
    );
    schedule
        .tick(
            &json!({"oauth_daily_test_enabled":false,"oauth_daily_test_time":"06:00"}),
            harness.now(),
        )
        .unwrap();
    assert_eq!(
        harness.runtime.monitor.shared_state().unwrap()["daily_test"]["next_run_at"],
        ""
    );

    let row = harness
        .seed_account("plus", "fixture-daily-eligibility", json!({}))
        .await;
    for changes in [
        json!({"status":"paused"}),
        json!({"schedulable":false}),
        json!({"platform":"grok"}),
        json!({"type":"apikey"}),
        json!({"deleted_at":datetime(due)}),
        json!({"temp_unschedulable_until":datetime(due + Duration::minutes(1))}),
        json!({"rate_limit_reset_at":datetime(due + Duration::minutes(1))}),
        json!({"overload_until":datetime(due + Duration::minutes(1))}),
        json!({"temp_unschedulable_reason":"telegram pause by user"}),
        json!({"expires_at":datetime(due - Duration::seconds(1)),"auto_pause_on_expired":true}),
        json!({"overload_until":"invalid"}),
    ] {
        let mut candidate = row.clone();
        candidate.as_object_mut().unwrap().extend(
            changes
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
        assert!(
            !oauth_daily::eligible(&candidate, due),
            "ineligible delta {changes}"
        );
    }
    harness.close().await;
}

#[tokio::test]
async fn daily_runtime_reuses_fresh_passive_quota_tests_once_and_queues_failure_without_bark() {
    let harness = Harness::new().await;
    let now = harness.now();
    let extra = json!({
        "codex_usage_updated_at":datetime(now - Duration::minutes(10)),
        "codex_5h_used_percent":20,
        "codex_5h_reset_at":datetime(now + Duration::hours(5)),
        "codex_7d_used_percent":30,
        "codex_7d_reset_at":datetime(now + Duration::days(7))
    });
    let row = harness
        .seed_account("plus", "fixture-daily-passive", extra)
        .await;
    let id = integer(&row["id"]).unwrap();
    let batch =
        json!({"date":"2026-09-30","scheduled_at":datetime(now),"status":"running","accounts":{}});
    harness
        .runtime
        .monitor
        .run_daily_with_recovery(
            batch.clone(),
            std::sync::Arc::new(vec![row.clone()]),
            Default::default(),
        )
        .await
        .unwrap();
    let saved = harness.runtime.monitor.shared_state().unwrap()["daily_test"]["batches"]
        ["2026-09-30"]
        .clone();
    assert_eq!(saved["status"], "completed");
    assert_eq!(saved["accounts"][id.to_string()]["status"], "success");
    assert_eq!(
        saved["accounts"][id.to_string()]["model_id"],
        "gpt-5.6-luna"
    );
    let model_call = harness
        .mock
        .calls()
        .into_iter()
        .find(|call| call.method == "POST" && call.path.ends_with("/test"))
        .unwrap();
    assert_eq!(model_call.body["model_id"], "gpt-5.6-luna");
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    assert!(
        harness.runtime.monitor.shared_state().unwrap()["pending_events"]
            .as_object()
            .unwrap()
            .is_empty()
    );

    let failure = harness
        .seed_account("plus", "fixture-daily-failure", json!({}))
        .await;
    let failure_id = integer(&failure["id"]).unwrap();
    harness.mock.set_test_sse(
        "data: {\"type\":\"error\",\"code\":\"http_401\",\"message\":\"Authorization: Bearer fixture-secret-do-not-log\"}\n\n",
    );
    let failed_batch =
        json!({"date":"2026-10-01","scheduled_at":datetime(now),"status":"running","accounts":{}});
    harness
        .runtime
        .monitor
        .run_daily_with_recovery(
            failed_batch,
            std::sync::Arc::new(vec![failure.clone()]),
            Default::default(),
        )
        .await
        .unwrap();
    let after = harness.runtime.monitor.shared_state().unwrap();
    assert_eq!(
        after["daily_test"]["batches"]["2026-10-01"]["accounts"][failure_id.to_string()]["status"],
        "failed"
    );
    assert_eq!(
        after["daily_test"]["batches"]["2026-10-01"]["accounts"][failure_id.to_string()]
            ["error_code"],
        "http_401"
    );
    assert_eq!(after["pending_events"].as_object().unwrap().len(), 1);
    let serialized = after["pending_events"].to_string();
    assert!(!serialized.contains("fixture-secret-do-not-log"));
    harness.runtime.monitor.deliver().await.unwrap();
    assert_eq!(harness.mock.count("POST", "/push"), 0);
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(harness.mock.count("POST", "/test"), 2);
    let paused = harness
        .runtime
        .monitor
        .queries
        .query(
            failure_id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(paused["error_code"], "auth_paused");
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    harness.close().await;
}

#[tokio::test]
async fn daily_model_402_pauses_later_automatic_queries_without_retrying_or_barking() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-daily-model-402", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    harness.mock.set_test_sse(
        "data: {\"type\":\"error\",\"code\":\"http_402\",\"message\":\"fixture auth failure\"}\n\n",
    );
    harness
        .runtime
        .monitor
        .run_daily_with_recovery(json!({"date":"2026-10-02","scheduled_at":datetime(harness.now()),"status":"running","accounts":{}}), std::sync::Arc::new(vec![row]), Default::default())
        .await
        .unwrap();

    let state = harness.runtime.monitor.shared_state().unwrap();
    assert_eq!(
        state["daily_test"]["batches"]["2026-10-02"]["accounts"][id.to_string()]["error_code"],
        "http_402"
    );
    assert_eq!(state["pending_events"].as_object().unwrap().len(), 1);
    assert_eq!(
        state["pending_events"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()["status"],
        "auth_failed"
    );
    let blocked = harness
        .runtime
        .monitor
        .queries
        .query(
            id,
            ADMIN_KEY,
            query_options(Source::Automatic, harness.now()),
        )
        .await;
    assert_eq!(blocked["error_code"], "auth_paused");
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    assert_eq!(harness.mock.count("POST", "/push"), 0);
    harness.close().await;
}

#[tokio::test]
async fn monitor_tick_auth_usage_failures_create_events_without_model_or_recovery_calls() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    for status in [401, 402] {
        let harness = Harness::new().await;
        let row = harness
            .seed_account("plus", &format!("fixture-monitor-auth-{status}"), json!({}))
            .await;
        let id = integer(&row["id"]).unwrap();
        prepare_expired_recovery(&harness, &row, due).await;
        harness.set_now(due - Duration::hours(1));
        harness.runtime.monitor.startup().await.unwrap();
        harness.set_now(due);
        harness.mock.set_usage(status, None);
        harness.runtime.monitor.tick().await.unwrap();
        harness.mock.wait_for("GET", "/quota", 1).await;

        tokio::time::timeout(StdDuration::from_secs(8), async {
            loop {
                let state = harness.runtime.monitor.shared_state().unwrap();
                let event = state["pending_events"]
                    .as_object()
                    .and_then(|items| items.values().next());
                if event.is_some_and(|event| event["error_code"] == format!("http_{status}")) {
                    break;
                }
                tokio::time::sleep(StdDuration::from_millis(10)).await;
            }
        })
        .await
        .expect("monitor worker must persist the loopback authorization failure");

        let state = harness.runtime.monitor.shared_state().unwrap();
        assert_eq!(
            state["scheduler"][id.to_string()]["recovery_intent"]["status"],
            "auth_failed"
        );
        assert_eq!(
            state["pending_events"]
                .as_object()
                .unwrap()
                .values()
                .next()
                .unwrap()["status"],
            "auth_failed"
        );
        assert_eq!(harness.mock.count("GET", "/quota"), 1);
        assert_eq!(harness.mock.count("POST", "/test"), 0);
        assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
        assert_eq!(harness.mock.count("POST", "/push"), 0);
        harness.close().await;
    }
}

#[tokio::test]
async fn monitor_tick_self_heals_a_released_block_without_recovery_request() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-monitor-self-heal", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    prepare_expired_recovery(&harness, &row, due).await;
    harness.set_now(due - Duration::hours(1));
    harness.runtime.monitor.startup().await.unwrap();
    harness.set_now(due);
    harness.mock.set_usage(200, Some(default_usage(due)));
    harness.mock.clear_block_on_test(id);

    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("GET", "/quota", 1).await;
    harness.mock.wait_for("POST", "/test", 1).await;
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            if harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                ["recovery_intent"]["status"]
                == "recovered"
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("a successful model test and cleared block must persist recovery once");

    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    assert_eq!(
        harness.runtime.monitor.row(id).await.unwrap()["rate_limited_at"],
        Value::Null
    );
    let state = harness.runtime.monitor.shared_state().unwrap();
    let event = state["pending_events"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap();
    assert_eq!(event["status"], "recovered");
    assert_eq!(event["model_id"], "gpt-5.6-luna");
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn recovery_model_failure_is_persisted_once_and_auth_failure_does_not_retry() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    for (code, expected_status) in [("http_500", "retry"), ("http_401", "auth_failed")] {
        let harness = Harness::new().await;
        let row = harness
            .seed_account("plus", &format!("fixture-recovery-test-{code}"), json!({}))
            .await;
        let id = integer(&row["id"]).unwrap();
        prepare_expired_recovery(&harness, &row, due).await;
        harness.set_now(due - Duration::hours(1));
        harness.runtime.monitor.startup().await.unwrap();
        harness.set_now(due);
        harness.mock.set_test_sse(format!(
            "data: {{\"type\":\"error\",\"code\":\"{code}\",\"message\":\"fixture test failure\"}}\n\n"
        ));

        harness.runtime.monitor.tick().await.unwrap();
        harness.mock.wait_for("GET", "/quota", 1).await;
        harness.mock.wait_for("POST", "/test", 1).await;
        tokio::time::timeout(StdDuration::from_secs(8), async {
            loop {
                let state = harness.runtime.monitor.shared_state().unwrap();
                let intent = &state["scheduler"][id.to_string()];
                let event_status = if expected_status == "auth_failed" {
                    "auth_failed"
                } else {
                    "test_failed"
                };
                let event_committed = state["pending_events"].as_object().is_some_and(|events| {
                    events.values().any(|event| event["status"] == event_status)
                });
                if intent["recovery_intent"]["status"] == expected_status && event_committed {
                    break;
                }
                tokio::time::sleep(StdDuration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            let state = harness.runtime.monitor.shared_state().unwrap();
            let account = &state["scheduler"][id.to_string()];
            let event_status = state["pending_events"]
                .as_object()
                .and_then(|events| events.values().next())
                .map(|event| event["status"].clone())
                .unwrap_or(Value::Null);
            panic!(
                "model failure state or notification was not committed: {}",
                json!({
                    "intent_status":account["recovery_intent"]["status"],
                    "intent_error":account["recovery_intent"]["last_error_code"],
                    "next_retry_at":account["recovery_intent"]["next_retry_at"],
                    "pending_event_status":event_status,
                    "post_test":harness.mock.count("POST", "/test"),
                    "post_recover_state":harness.mock.count("POST", "/recover-state"),
                    "post_push":harness.mock.count("POST", "/push")
                })
            );
        });

        let state = harness.runtime.monitor.shared_state().unwrap();
        let intent = &state["scheduler"][id.to_string()]["recovery_intent"];
        assert_eq!(intent["status"], expected_status);
        if expected_status == "auth_failed" {
            assert_eq!(intent["last_error_code"], "http_401");
            assert_eq!(intent["next_retry_at"], "");
            let event = state["pending_events"]
                .as_object()
                .unwrap()
                .values()
                .next()
                .unwrap();
            assert_eq!(event["status"], "auth_failed");
            assert_eq!(event["error_code"], "http_401");
            assert_eq!(event["test_success"], false);
        } else {
            assert_eq!(intent["last_error_code"], "http_500");
            assert_eq!(
                intent["next_retry_at"],
                datetime(due + Duration::seconds(10))
            );
            let event = state["pending_events"]
                .as_object()
                .unwrap()
                .values()
                .next()
                .unwrap();
            assert_eq!(event["status"], "test_failed");
            assert_eq!(event["error_code"], "http_500");
            assert_eq!(event["test_success"], false);
        }
        harness.runtime.monitor.deliver().await.unwrap();
        harness.set_now(due + Duration::seconds(1));
        harness.runtime.monitor.tick().await.unwrap();
        assert_eq!(harness.mock.count("GET", "/quota"), 1);
        assert_eq!(harness.mock.count("POST", "/test"), 1);
        assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
        assert_eq!(harness.mock.count("POST", "/push"), 0);
        assert!(harness.mock.unexpected().is_empty());
        harness.close().await;
    }
}

#[tokio::test]
async fn account_read_failure_marks_retry_without_model_or_recovery_and_recovers() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-account-read-retry", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    prepare_expired_recovery(&harness, &row, due).await;
    harness.set_now(due - Duration::hours(1));
    harness.runtime.monitor.startup().await.unwrap();
    harness.set_now(due);
    let mut available = default_usage(due);
    available["five_hour"]["utilization"] = json!(0);
    available["five_hour"]["resets_at"] = json!(datetime(due + Duration::hours(5)));
    available["seven_day"]["utilization"] = json!(30);
    available["seven_day"]["resets_at"] = json!(datetime(due + Duration::days(7)));
    harness.mock.set_usage(200, Some(available));

    let gate = Gate::new();
    *harness.mock.usage_gate.lock().unwrap() = Some(gate.clone());
    let monitor = harness.runtime.monitor.clone();
    let tick = tokio::spawn(async move { monitor.tick().await });
    tokio::time::timeout(StdDuration::from_secs(8), gate.entered.notified())
        .await
        .expect("the first account lookup must reach the loopback quota request");
    tick.await
        .expect("monitor tick task must return after dispatching its worker")
        .expect("monitor tick should dispatch the scheduled recovery worker");

    // The initial scheduler lookup has completed. Hold the table only while
    // verify_recovery performs its fresh account read after the usage response.
    let mut blocker = harness.runtime.db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE accounts IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    *harness.mock.usage_gate.lock().unwrap() = None;
    gate.release.notify_one();

    let blocked_pid = tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let pid: Option<i32> = sqlx::query_scalar(
                "SELECT pid FROM pg_stat_activity WHERE datname=current_database() AND pid<>pg_backend_pid() AND wait_event_type='Lock' AND query ILIKE '%FROM accounts WHERE deleted_at IS NULL AND id=%' ORDER BY query_start DESC LIMIT 1",
            )
            .fetch_optional(&harness.runtime.db.pool)
            .await
            .unwrap();
            if let Some(pid) = pid {
                break pid;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .ok();
    let read_was_blocked = blocked_pid.is_some();
    let read_was_terminated = if let Some(pid) = blocked_pid {
        sqlx::query_scalar::<_, bool>("SELECT pg_terminate_backend($1)")
            .bind(pid)
            .fetch_one(&harness.runtime.db.pool)
            .await
            .unwrap_or(false)
    } else {
        false
    };
    blocker.commit().await.unwrap();

    let lease_released = tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            if let Ok(lease) = harness.runtime.monitor.lease(&row) {
                drop(lease);
                break true;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or(false);
    let state_after_failure = harness.runtime.monitor.shared_state().unwrap();
    let intent = &state_after_failure["scheduler"][id.to_string()]["recovery_intent"];
    let retry_state = intent.clone();
    let retry_committed = intent["status"] == "retry"
        && intent["last_error_code"] == "account_read_failed"
        && intent["next_retry_at"] == datetime(due + Duration::seconds(60));
    let events_empty = state_after_failure["pending_events"]
        .as_object()
        .is_some_and(|events| events.is_empty());
    let first_usage_calls = harness.mock.count("GET", "/quota");
    let first_test_calls = harness.mock.count("POST", "/test");
    let first_recovery_calls = harness.mock.count("POST", "/recover-state");

    harness.set_now(due + Duration::hours(1));
    harness.runtime.monitor.tick().await.unwrap();
    let retry_test_started = tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            if harness.mock.count("POST", "/test") >= 1 {
                break true;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or(false);
    let recovered = if retry_test_started {
        tokio::time::timeout(StdDuration::from_secs(8), async {
            loop {
                if harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                    ["recovery_intent"]["status"]
                    == "recovered"
                {
                    break true;
                }
                tokio::time::sleep(StdDuration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or(false)
    } else {
        false
    };
    let retry_test_calls = harness.mock.count("POST", "/test");
    let unexpected = harness.mock.unexpected();

    harness.close().await;

    assert!(
        read_was_blocked,
        "fresh recovery account lookup must reach the injected PG lock"
    );
    assert!(
        read_was_terminated,
        "terminate only the blocked account-reader backend"
    );
    assert!(
        lease_released,
        "a failed account lookup must release the account lease"
    );
    assert_eq!(first_usage_calls, 1);
    assert_eq!(first_test_calls, 0);
    assert_eq!(first_recovery_calls, 0);
    assert!(
        retry_committed,
        "account-read failure must persist the legacy +60s retry: {retry_state}"
    );
    assert!(
        events_empty,
        "account-read failure must not create a notification event"
    );
    assert!(
        retry_test_started,
        "the due retry must continue to model verification"
    );
    assert_eq!(retry_test_calls, 1);
    assert!(
        recovered,
        "the account must recover once its read path is restored"
    );
    assert!(unexpected.is_empty());
}

#[tokio::test]
async fn monitor_recovery_write_failures_use_ordinary_retry_without_replaying_quota_queries() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    for (recovery_status, effect) in [
        (200_u16, ""),
        (500, ""),
        (200, "unchanged"),
        (200, "read_failure"),
        (500, "timeout"),
        (500, "token_refresh"),
        (500, "identity_change"),
    ] {
        let mut harness = Harness::new().await;
        let row = harness
            .seed_account(
                "plus",
                &format!("fixture-recover-state-result-{recovery_status}"),
                json!({}),
            )
            .await;
        let id = integer(&row["id"]).unwrap();
        prepare_expired_recovery(&harness, &row, due).await;
        harness.set_now(due - Duration::hours(1));
        harness.runtime.monitor.startup().await.unwrap();
        let blocked_before_write = harness.runtime.monitor.row(id).await.unwrap();
        harness.set_now(due);
        *harness.mock.recovery_status.lock().unwrap() = recovery_status;
        *harness.mock.recovery_effect.lock().unwrap() = effect.into();

        harness.runtime.monitor.tick().await.unwrap();
        harness.mock.wait_for("GET", "/quota", 1).await;
        harness.mock.wait_for("POST", "/test", 1).await;
        harness.mock.wait_for("POST", "/recover-state", 1).await;
        let expected_status = if recovery_status == 200 && effect.is_empty() {
            "recovered"
        } else {
            "retry"
        };
        tokio::time::timeout(StdDuration::from_secs(8), async {
            loop {
                if harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                    ["recovery_intent"]["status"]
                    == expected_status
                {
                    break;
                }
                tokio::time::sleep(StdDuration::from_millis(10)).await;
            }
        })
        .await
        .expect("the recovery-state outcome must be committed after the model test");

        let state = harness.runtime.monitor.shared_state().unwrap();
        let intent = &state["scheduler"][id.to_string()]["recovery_intent"];
        assert_eq!(intent["status"], expected_status);
        assert_eq!(harness.mock.count("GET", "/quota"), 1);
        assert_eq!(harness.mock.count("POST", "/test"), 1);
        assert_eq!(harness.mock.count("POST", "/recover-state"), 1);
        assert_eq!(harness.mock.count("POST", "/clear-rate-limit"), 0);
        assert_eq!(harness.mock.count("DELETE", "/temp-unschedulable"), 0);
        if expected_status == "retry" {
            assert_eq!(intent["last_error_code"], "recovery_failed");
            assert_eq!(
                intent["next_retry_at"],
                datetime(due + Duration::seconds(10))
            );
            assert!(intent["successful_test"].is_null());
            assert!(intent["recovery_write_dispatched"].is_null());
            if effect == "read_failure" {
                sqlx::query("ALTER TABLE fixture_unavailable_accounts RENAME TO accounts")
                    .execute(&harness.runtime.db.pool)
                    .await
                    .unwrap();
            }
            let after_write = harness.runtime.monitor.row(id).await.unwrap();
            if effect != "read_failure" {
                assert_eq!(
                    after_write["rate_limited_at"],
                    blocked_before_write["rate_limited_at"]
                );
                assert_eq!(
                    after_write["rate_limit_reset_at"],
                    blocked_before_write["rate_limit_reset_at"]
                );
            }
            harness.set_now(due + Duration::seconds(9));
            harness.runtime.monitor.tick().await.unwrap();
            assert_eq!(harness.mock.count("POST", "/recover-state"), 1);
            if matches!(effect, "token_refresh" | "identity_change") {
                sqlx::query("UPDATE accounts SET credentials=jsonb_set(credentials,ARRAY[$1::text],to_jsonb($2::text),true),updated_at=$3 WHERE id=$4")
                    .bind(if effect == "token_refresh" { "access_token" } else { "chatgpt_account_id" })
                    .bind("fixture-renewed").bind(harness.now()).bind(id).execute(&harness.runtime.db.pool).await.unwrap();
            }
            harness.restart_runtime().await;
            *harness.mock.recovery_status.lock().unwrap() = 200;
            *harness.mock.recovery_effect.lock().unwrap() = String::new();
            harness.set_now(due + Duration::seconds(10));
            harness.runtime.monitor.startup().await.unwrap();
            harness.runtime.monitor.tick().await.unwrap();
            let retry_status = if effect == "read_failure" {
                "cancelled"
            } else {
                "recovered"
            };
            tokio::time::timeout(StdDuration::from_secs(8), async {
                loop {
                    if harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                        ["recovery_intent"]["status"]
                        == retry_status
                    {
                        break;
                    }
                    tokio::time::sleep(StdDuration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "ordinary recovery retry failed for {effect}: {}",
                    harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                        ["recovery_intent"]
                )
            });
            let restarted = harness.runtime.monitor.shared_state().unwrap();
            let restarted_intent = &restarted["scheduler"][id.to_string()]["recovery_intent"];
            assert_eq!(
                restarted_intent["status"], retry_status,
                "{restarted_intent}"
            );
            assert!(restarted_intent["successful_test"].is_null());
            assert!(harness.runtime.monitor.row(id).await.unwrap()["rate_limited_at"].is_null());
            assert_eq!(harness.mock.count("GET", "/quota"), 1);
            assert_eq!(
                harness.mock.count("POST", "/test"),
                if effect == "read_failure" { 1 } else { 2 }
            );
            assert_eq!(
                harness.mock.count("POST", "/recover-state"),
                if effect == "read_failure" { 1 } else { 2 }
            );
        } else {
            assert_eq!(
                harness.runtime.monitor.row(id).await.unwrap()["rate_limited_at"],
                Value::Null
            );
        }
        assert!(harness.mock.unexpected().is_empty());
        harness.close().await;
    }
}

#[tokio::test]
async fn monitor_recovery_accepts_refreshed_limits_and_unrelated_parameters_during_test() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-recovery-concurrency-change", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    sqlx::query("UPDATE accounts SET concurrency=2,updated_at=$1 WHERE id=$2")
        .bind(harness.now())
        .bind(id)
        .execute(&harness.runtime.db.pool)
        .await
        .unwrap();
    let initial_concurrency: Option<i32> =
        sqlx::query_scalar("SELECT concurrency FROM accounts WHERE id=$1")
            .bind(id)
            .fetch_one(&harness.runtime.db.pool)
            .await
            .unwrap();
    assert_eq!(initial_concurrency, Some(2));
    prepare_expired_recovery(&harness, &row, due).await;
    harness.set_now(due - Duration::hours(1));
    harness.runtime.monitor.startup().await.unwrap();
    harness.set_now(due);
    let gate = Gate::new();
    *harness.mock.test_gate.lock().unwrap() = Some(gate.clone());

    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("GET", "/quota", 1).await;
    let test_entered =
        tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified()).await;
    if test_entered.is_err() {
        let state = harness.runtime.monitor.shared_state().unwrap();
        let account = &state["scheduler"][id.to_string()];
        let usage = &state["oauth_results"][id.to_string()];
        panic!(
            "recovery did not dispatch model verification: {}",
            json!({
                "intent_status":account["recovery_intent"]["status"],
                "intent_error":account["recovery_intent"]["last_error_code"],
                "next_retry_at":account["recovery_intent"]["next_retry_at"],
                "usage_success":usage["success"],
                "usage_error":usage["error_code"],
                "get_usage":harness.mock.count("GET", "/quota"),
                "post_test":harness.mock.count("POST", "/test"),
                "post_recover_state":harness.mock.count("POST", "/recover-state")
            })
        );
    }
    sqlx::query("UPDATE accounts SET concurrency=concurrency+1,rate_limited_at=$1,rate_limit_reset_at=$1,overload_until=$1,updated_at=$1 WHERE id=$2")
        .bind(harness.now())
        .bind(id)
        .execute(&harness.runtime.db.pool)
        .await
        .unwrap();
    let changed_concurrency: Option<i32> =
        sqlx::query_scalar("SELECT concurrency FROM accounts WHERE id=$1")
            .bind(id)
            .fetch_one(&harness.runtime.db.pool)
            .await
            .unwrap();
    assert_eq!(changed_concurrency, Some(3));
    gate.release.notify_one();

    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            if harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                ["recovery_intent"]["status"]
                == "recovered"
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("successful test must clear refreshed limits");
    let current = harness.runtime.monitor.row(id).await.unwrap();
    assert_eq!(current["concurrency"], 3);
    assert!(sub2ops_server::recovery_rules::confirmed(&current));
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 1);
    assert_eq!(harness.mock.count("POST", "/clear-rate-limit"), 0);
    assert_eq!(harness.mock.count("DELETE", "/temp-unschedulable"), 0);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn daily_active_refresh_obeys_budget_and_known_reset_without_model_or_bark() {
    let harness = Harness::new().await;
    let account = harness
        .seed_account("plus", "fixture-daily-budget", json!({}))
        .await;
    let id = integer(&account["id"]).unwrap();
    let start = harness.now();
    for hour in 0..6 {
        let at = start + Duration::hours(hour);
        harness.set_now(at);
        let result = harness
            .runtime
            .monitor
            .queries
            .query(id, ADMIN_KEY, query_options(Source::Automatic, at))
            .await;
        assert_eq!(result["success"], true);
    }
    harness.set_now(start + Duration::hours(6) + Duration::seconds(1));
    harness
        .runtime
        .monitor
        .run_daily_with_recovery(json!({"date":"2026-10-01","scheduled_at":datetime(harness.now()),"status":"running","accounts":{}}), std::sync::Arc::new(vec![account]), Default::default())
        .await
        .unwrap();
    let state = harness.runtime.monitor.shared_state().unwrap();
    assert_eq!(
        state["daily_test"]["batches"]["2026-10-01"]["accounts"][id.to_string()]["status"],
        "skipped"
    );
    assert_eq!(
        state["daily_test"]["batches"]["2026-10-01"]["accounts"][id.to_string()]["error_code"],
        "query_budget"
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 6);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    harness.runtime.monitor.deliver().await.unwrap();
    assert_eq!(harness.mock.count("POST", "/push"), 0);

    let depleted = harness
        .seed_account("plus", "fixture-daily-reset-wait", json!({}))
        .await;
    let depleted_id = integer(&depleted["id"]).unwrap();
    let reset_at = harness.now() + Duration::hours(2);
    let old = cached_result(
        &depleted,
        harness.now() - Duration::hours(2),
        json!({
            "five_hour":{"utilization":100,"resets_at":datetime(reset_at)},
            "seven_day":{"utilization":100,"resets_at":datetime(reset_at + Duration::days(1))}
        }),
    );
    save_cached(&harness, depleted_id, old).await;
    harness
        .runtime
        .monitor
        .run_daily_with_recovery(json!({"date":"2026-10-02","scheduled_at":datetime(harness.now()),"status":"running","accounts":{}}), std::sync::Arc::new(vec![depleted]), Default::default())
        .await
        .unwrap();
    let state = harness.runtime.monitor.shared_state().unwrap();
    assert_eq!(
        state["daily_test"]["batches"]["2026-10-02"]["accounts"][depleted_id.to_string()]["status"],
        "skipped"
    );
    assert_eq!(
        state["daily_test"]["batches"]["2026-10-02"]["accounts"][depleted_id.to_string()]
            ["error_code"],
        "waiting_reset"
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 6);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    harness.runtime.monitor.deliver().await.unwrap();
    assert_eq!(harness.mock.count("POST", "/push"), 0);
    harness.close().await;
}

#[tokio::test]
async fn runtime_tick_runs_a_due_daily_batch_once_without_catching_up() {
    let harness = Harness::new().await;
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    let passive = json!({
        "codex_usage_updated_at":datetime(due - Duration::minutes(10)),
        "codex_5h_used_percent":20,
        "codex_5h_reset_at":datetime(due + Duration::hours(5)),
        "codex_7d_used_percent":30,
        "codex_7d_reset_at":datetime(due + Duration::days(7))
    });
    let row = harness
        .seed_account("plus", "fixture-daily-runtime-tick", passive)
        .await;
    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_daily_test_enabled"] = true.into();
            config["oauth_daily_test_time"] = "05:00".into();
            Ok(())
        })
        .unwrap();
    harness.set_now(due - Duration::hours(1));
    harness.runtime.monitor.startup().await.unwrap();
    harness.set_now(due);
    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("POST", "/test", 1).await;
    for _ in 0..100 {
        if harness.runtime.monitor.shared_state().unwrap()["daily_test"]["batches"]["2026-09-30"]
            ["status"]
            == "completed"
        {
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
    harness.set_now(due + Duration::seconds(1));
    harness.runtime.monitor.tick().await.unwrap();
    assert_eq!(
        harness.runtime.monitor.shared_state().unwrap()["daily_test"]["batches"]["2026-09-30"]
            ["status"],
        "completed"
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    assert_eq!(harness.mock.count("POST", "/push"), 0);
    assert!(integer(&row["id"]).unwrap() > 0);
    harness.close().await;
}

#[tokio::test]
async fn daily_cycle_lock_stays_queued_and_runs_after_due_minute() {
    let harness = Harness::new().await;
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    let local_date = due
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .date_naive()
        .to_string();
    let passive = json!({
        "codex_usage_updated_at":datetime(due - Duration::minutes(10)),
        "codex_5h_used_percent":20,
        "codex_5h_reset_at":datetime(due + Duration::hours(5)),
        "codex_7d_used_percent":30,
        "codex_7d_reset_at":datetime(due + Duration::days(7))
    });
    let row = harness
        .seed_account("plus", "fixture-daily-busy-lock", passive)
        .await;
    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_daily_test_enabled"] = true.into();
            config["oauth_daily_test_time"] = "05:00".into();
            config["oauth_recovery_monitor_enabled"] = false.into();
            Ok(())
        })
        .unwrap();
    harness.set_now(due - Duration::seconds(1));

    let mut blocker = harness.runtime.db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE accounts IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let monitor = harness.runtime.monitor.clone();
    let blocked_tick = tokio::spawn(async move { monitor.tick().await });
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND pid<>pg_backend_pid() AND wait_event_type='Lock' AND query ILIKE '%FROM accounts%'",
            )
            .fetch_one(&harness.runtime.db.pool)
            .await
            .unwrap();
            if waiting > 0 {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first monitor cycle must hold its cycle lock while inventory waits on PostgreSQL");

    harness.set_now(due);
    harness.runtime.monitor.tick().await.unwrap();
    assert_eq!(
        harness.runtime.monitor.shared_state().unwrap()["daily_test"]["batches"][&local_date]
            ["status"],
        "queued",
        "a due batch must be registered even while another whole monitor cycle owns the lock"
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);

    blocker.commit().await.unwrap();
    blocked_tick.await.unwrap().unwrap();
    harness.mock.wait_for("POST", "/test", 1).await;
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            if harness.runtime.monitor.shared_state().unwrap()["daily_test"]["batches"][&local_date]
                ["status"]
                == "completed"
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("the queued daily account must run once after the active cycle releases its lock");
    harness.set_now(due + Duration::minutes(3));
    harness.runtime.monitor.tick().await.unwrap();
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    assert_eq!(harness.mock.count("POST", "/push"), 0);
    assert!(integer(&row["id"]).unwrap() > 0);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn daily_tick_reuses_only_same_cycle_recovery_test_for_a_still_eligible_account() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    let local_date = due
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .date_naive()
        .to_string();

    for becomes_unschedulable in [false, true] {
        let harness = Harness::new().await;
        let row = harness
            .seed_account(
                "plus",
                if becomes_unschedulable {
                    "fixture-daily-recovery-ineligible"
                } else {
                    "fixture-daily-recovery-reuse"
                },
                json!({}),
            )
            .await;
        let id = integer(&row["id"]).unwrap();
        prepare_due_recovery_daily(&harness, &row, due).await;
        if becomes_unschedulable {
            harness.mock.mark_unschedulable_on_test(id);
        }

        let gate = Gate::new();
        *harness.mock.test_gate.lock().unwrap() = Some(gate.clone());
        harness.runtime.monitor.tick().await.unwrap();
        tokio::time::timeout(StdDuration::from_secs(8), gate.entered.notified())
            .await
            .expect("same-cycle recovery verification reached the loopback model test");
        assert_eq!(harness.mock.count("GET", "/quota"), 1);
        assert_eq!(harness.mock.count("POST", "/test"), 1);
        gate.release.notify_one();

        tokio::time::timeout(StdDuration::from_secs(8), async {
            loop {
                if harness.runtime.monitor.shared_state().unwrap()["daily_test"]["batches"]
                    [&local_date]["status"]
                    == "completed"
                {
                    break;
                }
                tokio::time::sleep(StdDuration::from_millis(10)).await;
            }
        })
        .await
        .expect("daily record must commit after the same-cycle recovery worker finishes");

        let state = harness.runtime.monitor.shared_state().unwrap();
        let record = &state["daily_test"]["batches"][&local_date]["accounts"][id.to_string()];
        if becomes_unschedulable {
            assert_eq!(record["status"], "skipped");
            assert_eq!(record["reused_recovery_test"], false);
            assert_eq!(
                harness.runtime.monitor.row(id).await.unwrap()["schedulable"],
                false
            );
            assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
        } else {
            assert_eq!(record["status"], "success");
            assert_eq!(record["reused_recovery_test"], true);
            assert_eq!(harness.mock.count("POST", "/recover-state"), 1);
            assert_eq!(
                state["scheduler"][id.to_string()]["recovery_intent"]["status"],
                "recovered"
            );
        }
        assert_eq!(record["model_id"], "gpt-5.6-luna");
        assert_eq!(harness.mock.count("GET", "/quota"), 1);
        assert_eq!(harness.mock.count("POST", "/test"), 1);
        assert_eq!(harness.mock.count("POST", "/push"), 0);
        assert!(harness.mock.unexpected().is_empty());
        harness.close().await;
    }
}

#[tokio::test]
async fn monitor_tick_reuses_passive_state_and_dispatches_one_bootstrap_query() {
    let harness = Harness::new().await;
    let now = harness.now();
    let passive = json!({
        "codex_usage_updated_at":datetime(now - Duration::minutes(10)),
        "codex_5h_used_percent":20,
        "codex_5h_reset_at":datetime(now + Duration::hours(5)),
        "codex_7d_used_percent":30,
        "codex_7d_reset_at":datetime(now + Duration::days(7))
    });
    let passive_row = harness
        .seed_account("plus", "fixture-monitor-passive", passive)
        .await;
    let bootstrap = harness
        .seed_account("plus", "fixture-monitor-bootstrap", json!({}))
        .await;
    let passive_id = integer(&passive_row["id"]).unwrap();
    let bootstrap_id = integer(&bootstrap["id"]).unwrap();
    harness.runtime.monitor.startup().await.unwrap();
    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("GET", "/quota", 1).await;
    for _ in 0..100 {
        if harness.runtime.monitor.shared_state().unwrap()["oauth_results"]
            [bootstrap_id.to_string()]["success"]
            == true
        {
            break;
        }
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
    harness.set_now(now + Duration::seconds(1));
    harness.runtime.monitor.tick().await.unwrap();
    let calls = harness.mock.calls();
    let usage_calls = calls
        .iter()
        .filter(|call| call.method == "GET" && call.path.ends_with("/quota"))
        .collect::<Vec<_>>();
    assert_eq!(usage_calls.len(), 1);
    assert!(usage_calls[0]
        .path
        .contains(&format!("/accounts/{bootstrap_id}/quota")));
    assert_eq!(usage_calls[0].api_key.as_deref(), Some(ADMIN_KEY));
    assert!(usage_calls[0].authorization.is_none());
    assert!(
        harness.runtime.monitor.shared_state().unwrap()["oauth_results"][passive_id.to_string()]
            .is_null()
    );
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn monitor_bootstrap_queue_is_bounded_and_advances_between_ticks() {
    let harness = Harness::new().await;
    let mut ids = Vec::new();
    for index in 0..3 {
        let row = harness
            .seed_account(
                "plus",
                &format!("fixture-bootstrap-queue-{index}"),
                json!({}),
            )
            .await;
        ids.push(integer(&row["id"]).unwrap());
    }
    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_usage_refresh_concurrency"] = 1.into();
            config["oauth_recovery_test_concurrency"] = 1.into();
            config["oauth_recovery_connection_account_ids"] = json!(ids);
            config["oauth_recovery_model_account_ids"] = json!([]);
            Ok(())
        })
        .unwrap();
    harness.runtime.monitor.startup().await.unwrap();

    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("GET", "/quota", 2).await;
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let state = harness.runtime.monitor.shared_state().unwrap();
            if ids[..2]
                .iter()
                .all(|id| state["oauth_results"][id.to_string()]["success"] == true)
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("the bounded first wave must commit both loopback results");
    assert_eq!(harness.mock.count("GET", "/quota"), 2);

    harness.set_now(harness.now() + Duration::seconds(1));
    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("GET", "/quota", 3).await;
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            if harness.runtime.monitor.shared_state().unwrap()["oauth_results"][ids[2].to_string()]
                ["success"]
                == true
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("the next tick must advance the final queued bootstrap account");
    let usage_ids = harness
        .mock
        .calls()
        .into_iter()
        .filter(|call| call.method == "GET" && call.path.ends_with("/quota"))
        .filter_map(|call| {
            call.path
                .split("/accounts/")
                .nth(1)
                .and_then(|value| value.split('/').next())
                .and_then(|value| value.parse::<i64>().ok())
        })
        .collect::<Vec<_>>();
    assert_eq!(usage_ids.len(), ids.len());
    assert_eq!(
        BTreeSet::from_iter(&usage_ids[..2]),
        BTreeSet::from_iter(&ids[..2])
    );
    assert_eq!(usage_ids[2], ids[2]);
    assert_eq!(harness.mock.count("GET", "/quota"), 3);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn fresh_seven_day_exhaustion_blocks_model_verification_until_reset() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-monitor-seven-day-wait", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    prepare_expired_recovery(&harness, &row, due).await;
    harness.set_now(due - Duration::hours(1));
    harness.runtime.monitor.startup().await.unwrap();
    harness.set_now(due);
    let mut depleted = default_usage(due);
    depleted["seven_day"]["utilization"] = json!(100);
    depleted["seven_day"]["resets_at"] = json!(datetime(due + Duration::days(7)));
    harness.mock.set_usage(200, Some(depleted));

    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("GET", "/quota", 1).await;
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let state = harness.runtime.monitor.shared_state().unwrap();
            let usage = &state["oauth_results"][id.to_string()];
            if usage["success"] == true && usage["queried_at"] == datetime(due) {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("the fresh usage result must persist before checking the legacy no-test behavior");
    let state = harness.runtime.monitor.shared_state().unwrap();
    assert_eq!(
        state["scheduler"][id.to_string()]["recovery_intent"]["status"],
        "pending",
        "a fresh future seven-day reset may leave an intent pending"
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    assert!(
        harness.runtime.monitor.shared_state().unwrap()["pending_events"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn cached_seven_day_exhaustion_does_not_probe_before_future_reset() {
    let harness = Harness::new().await;
    let now = harness.now();
    let run_at = now + Duration::seconds(60);
    let row = harness
        .seed_account("plus", "fixture-monitor-cached-seven-day", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    sqlx::query(
        "UPDATE accounts SET rate_limited_at=$1,rate_limit_reset_at=$2,updated_at=$3 WHERE id=$4",
    )
    .bind(now - Duration::minutes(5))
    .bind(now)
    .bind(now)
    .bind(id)
    .execute(&harness.runtime.db.pool)
    .await
    .unwrap();
    let mut cached = default_usage(now - Duration::hours(2));
    cached["five_hour"]["utilization"] = json!(20);
    cached["five_hour"]["resets_at"] = json!(datetime(now + Duration::hours(1)));
    cached["seven_day"]["utilization"] = json!(100);
    cached["seven_day"]["resets_at"] = json!(datetime(now + Duration::days(4)));
    let prior = cached_result(&row, now - Duration::hours(2), cached);
    save_cached(&harness, id, prior.clone()).await;
    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_recovery_monitor_enabled"] = true.into();
            config["oauth_recovery_connection_account_ids"] = json!([id]);
            config["oauth_recovery_model_account_ids"] = json!([]);
            Ok(())
        })
        .unwrap();

    harness.runtime.monitor.startup().await.unwrap();
    harness.set_now(run_at);
    harness.runtime.monitor.tick().await.unwrap();
    tokio::time::sleep(StdDuration::from_millis(150)).await;

    let state = harness.runtime.monitor.shared_state().unwrap();
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    assert_eq!(state["oauth_results"][id.to_string()], prior);
    assert!(state["pending_events"].as_object().unwrap().is_empty());
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn threshold_block_still_above_threshold_waits_one_hour() {
    let harness = Harness::new().await;
    let now = harness.now();
    let due = now + Duration::seconds(60);
    let row = harness
        .seed_account("plus", "fixture-monitor-threshold-still-blocked", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let reason = json!({
        "source":"account_scheduling_threshold",
        "platform":"openai",
        "window":"5h",
        "threshold_percent":90,
        "used_percent":95,
        "until_unix":now.timestamp(),
        "error_message":"fixture threshold reached"
    });
    sqlx::query("UPDATE accounts SET temp_unschedulable_until=$1,temp_unschedulable_reason=$2,updated_at=$3 WHERE id=$4")
        .bind(now)
        .bind(serde_json::to_string(&reason).unwrap())
        .bind(now)
        .bind(id)
        .execute(&harness.runtime.db.pool)
        .await
        .unwrap();
    let mut cached = default_usage(now - Duration::hours(2));
    cached["five_hour"]["utilization"] = json!(95);
    cached["five_hour"]["resets_at"] = json!(datetime(now + Duration::hours(5)));
    cached["seven_day"]["utilization"] = json!(30);
    cached["seven_day"]["resets_at"] = json!(datetime(now + Duration::days(7)));
    save_cached(
        &harness,
        id,
        cached_result(&row, now - Duration::hours(2), cached.clone()),
    )
    .await;
    harness.mock.set_usage(200, Some(cached));
    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_recovery_monitor_enabled"] = true.into();
            config["oauth_recovery_connection_account_ids"] = json!([id]);
            config["oauth_recovery_model_account_ids"] = json!([]);
            Ok(())
        })
        .unwrap();
    harness.runtime.monitor.startup().await.unwrap();
    harness.set_now(due);

    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("GET", "/quota", 1).await;
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let state = harness.runtime.monitor.shared_state().unwrap();
            if state["scheduler"][id.to_string()]["recovery_intent"]["status"] == "waiting_quota" {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("an unreleased scheduling threshold must enter quota wait after the active query");

    harness.set_now(due + Duration::seconds(3599));
    harness.runtime.monitor.tick().await.unwrap();
    tokio::time::sleep(StdDuration::from_millis(100)).await;
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(harness.mock.count("POST", "/test"), 0);

    harness.set_now(due + Duration::seconds(3600));
    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("GET", "/quota", 2).await;
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let state = harness.runtime.monitor.shared_state().unwrap();
            let intent = &state["scheduler"][id.to_string()]["recovery_intent"];
            if intent["status"] == "waiting_quota"
                && intent["next_retry_at"] == datetime(due + Duration::seconds(7200))
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("second threshold refresh must preserve the one-hour retry boundary");
    assert_eq!(harness.mock.count("GET", "/quota"), 2);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert_eq!(
        harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
            ["recovery_intent"]["next_retry_at"],
        datetime(due + Duration::seconds(7200))
    );
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn due_quota_still_depleted_waits_one_hour() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    let harness = Harness::new().await;
    let row = harness
        .seed_account(
            "plus",
            "fixture-monitor-due-quota-still-depleted",
            json!({}),
        )
        .await;
    let id = integer(&row["id"]).unwrap();
    prepare_expired_recovery(&harness, &row, due).await;
    sqlx::query("UPDATE accounts SET rate_limit_reset_at=$1 WHERE id=$2")
        .bind(due + Duration::minutes(4))
        .bind(id)
        .execute(&harness.runtime.db.pool)
        .await
        .expect("retain a later estimate from the old fixture rate limit");
    let mut depleted = default_usage(due);
    depleted["five_hour"]["utilization"] = json!(100);
    depleted["five_hour"]["resets_at"] = json!(datetime(due));
    harness.mock.set_usage(200, Some(depleted));
    harness.set_now(due - Duration::hours(1));
    harness.runtime.monitor.startup().await.unwrap();
    harness.set_now(due);

    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("GET", "/quota", 1).await;
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let state = harness.runtime.monitor.shared_state().unwrap();
            let intent = &state["scheduler"][id.to_string()]["recovery_intent"];
            if intent["status"] == "waiting_quota"
                && intent["next_retry_at"] == datetime(due + Duration::seconds(3600))
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("still depleted 5h quota must retry at the one-hour deadline");
    let state = harness.runtime.monitor.shared_state().unwrap();
    let query = &state["scheduler"][id.to_string()]["quota_query"];
    assert_eq!(query["failure_count"], 1);
    assert_eq!(query["retry_at"], datetime(due + Duration::hours(1)));

    harness.set_now(due + Duration::seconds(3599));
    harness.runtime.monitor.tick().await.unwrap();
    tokio::time::sleep(StdDuration::from_millis(100)).await;
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(harness.mock.count("POST", "/test"), 0);

    harness.set_now(due + Duration::seconds(3600));
    harness.runtime.monitor.tick().await.unwrap();
    harness.mock.wait_for("GET", "/quota", 2).await;
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let state = harness.runtime.monitor.shared_state().unwrap();
            let intent = &state["scheduler"][id.to_string()]["recovery_intent"];
            if intent["status"] == "waiting_quota"
                && intent["next_retry_at"] == datetime(due + Duration::seconds(7200))
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("still depleted retry must move forward by one hour without a model test");
    assert_eq!(harness.mock.count("GET", "/quota"), 2);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert_eq!(
        harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
            ["recovery_intent"]["next_retry_at"],
        datetime(due + Duration::seconds(7200))
    );
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn recovery_disabled_tick_refreshes_inventory_without_upstream_requests() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-recovery-disabled-inventory", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_recovery_monitor_enabled"] = false.into();
            config["oauth_recovery_connection_account_ids"] = json!([id]);
            config["oauth_recovery_model_account_ids"] = json!([]);
            Ok(())
        })
        .unwrap();

    let mut blocker = harness.runtime.db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE accounts IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let monitor = harness.runtime.monitor.clone();
    let tick = tokio::spawn(async move { monitor.tick().await });
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND pid<>pg_backend_pid() AND wait_event_type='Lock' AND query ILIKE '%FROM accounts%'",
            )
            .fetch_one(&harness.runtime.db.pool)
            .await
            .unwrap();
            if waiting > 0 {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("recovery-disabled tick must read the live OAuth inventory");
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    blocker.commit().await.unwrap();
    tick.await.unwrap().unwrap();
    let inventory = harness.runtime.monitor.inventory(false).await.unwrap();
    assert!(inventory
        .iter()
        .any(|account| integer(&account["id"]) == Some(id)));
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn idle_monitor_ticks_do_not_repeat_upstream_requests() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-idle-monitor-ticks", json!({}))
        .await;
    harness.runtime.monitor.startup().await.unwrap();
    harness.set_now(reference_time());
    harness.runtime.monitor.tick().await.unwrap();
    #[cfg(target_os = "linux")]
    let state_reads = state_read_watch::Watcher::new(&harness.runtime.settings.usage_path)
        .expect("watch only the synthetic OAuth state file on Linux");

    // The legacy idle-tick contract avoids a second inventory query inside the
    // 60-second cache window. Locking the real PostgreSQL table turns a hidden
    // projection reread into a bounded, observable stall.
    let mut blocker = harness.runtime.db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE accounts IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    harness.set_now(reference_time() + Duration::seconds(2));
    let monitor = harness.runtime.monitor.clone();
    let mut tick = tokio::spawn(async move { monitor.tick().await });
    let tick_before_unlock = tokio::time::timeout(StdDuration::from_millis(500), &mut tick).await;
    let completed_while_locked = tick_before_unlock.is_ok();
    blocker.commit().await.unwrap();
    match tick_before_unlock {
        Ok(result) => result.expect("idle monitor tick task must finish").unwrap(),
        Err(_) => tick
            .await
            .expect("idle monitor tick task must finish after releasing the test lock")
            .unwrap(),
    }
    assert!(
        completed_while_locked,
        "an idle tick inside the inventory cache window must not query accounts"
    );
    #[cfg(target_os = "linux")]
    state_reads
        .assert_no_access()
        .expect("an idle tick inside the state cache window must not open or read OAuth state");

    harness.set_now(reference_time() + Duration::hours(2));
    harness.runtime.monitor.tick().await.unwrap();

    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    assert!(integer(&row["id"]).unwrap() > 0);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn live_monitor_reserves_request_time_after_blocked_inventory_read() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-inventory-request-time", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_recovery_connection_account_ids"] = json!([id]);
            config["oauth_recovery_model_account_ids"] = json!([]);
            Ok(())
        })
        .unwrap();

    let mut blocker = harness.runtime.db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE accounts IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *blocker)
        .await
        .unwrap();
    let monitor = harness.runtime.monitor.clone();
    let tick = tokio::spawn(async move { monitor.tick().await });
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_stat_activity WHERE datname=current_database() AND pid<>pg_backend_pid() AND wait_event_type='Lock' AND query ILIKE '%FROM accounts%'",
            )
            .fetch_one(&harness.runtime.db.pool)
            .await
            .unwrap();
            if waiting > 0 {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("monitor must be blocked in the real PostgreSQL account inventory query");

    let requested = harness.now() + Duration::minutes(10);
    harness.set_now(requested);
    blocker.commit().await.unwrap();
    tick.await.unwrap().unwrap();
    harness.mock.wait_for("GET", "/quota", 1).await;
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            if harness.runtime.monitor.shared_state().unwrap()["oauth_results"][id.to_string()]
                ["success"]
                == true
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("the monitor's admitted request must finish against loopback");

    let state = harness.runtime.monitor.shared_state().unwrap();
    let query = &state["scheduler"][id.to_string()]["quota_query"];
    assert_eq!(query["last_query_at"], datetime(requested));
    assert_eq!(query["automatic_attempts"], json!([datetime(requested)]));
    assert_eq!(
        state["oauth_results"][id.to_string()]["queried_at"],
        datetime(requested)
    );
    assert_eq!(harness.mock.count("GET", "/quota"), 1);
    assert_eq!(harness.mock.count("POST", "/test"), 0);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn cached_inventory_rechecks_live_eligibility_before_any_scheduler_request() {
    let due = parse_datetime(&fixture()["daily"]["next_at_0500_beijing"]).unwrap();
    for change in ["unschedulable", "paused", "deleted", "apikey"] {
        let harness = Harness::new().await;
        let row = harness
            .seed_account(
                "plus",
                &format!("fixture-live-ineligible-{change}"),
                json!({}),
            )
            .await;
        let id = integer(&row["id"]).unwrap();
        prepare_expired_recovery(&harness, &row, due).await;
        harness.set_now(due - Duration::hours(1));
        harness.runtime.monitor.startup().await.unwrap();

        let updated_at = harness.now();
        let query = match change {
            "unschedulable" => "UPDATE accounts SET schedulable=false,updated_at=$1 WHERE id=$2",
            "paused" => "UPDATE accounts SET status='paused',updated_at=$1 WHERE id=$2",
            "deleted" => "UPDATE accounts SET deleted_at=$1,updated_at=$1 WHERE id=$2",
            "apikey" => "UPDATE accounts SET type='apikey',updated_at=$1 WHERE id=$2",
            _ => unreachable!(),
        };
        sqlx::query(query)
            .bind(updated_at)
            .bind(id)
            .execute(&harness.runtime.db.pool)
            .await
            .unwrap();

        harness.set_now(due);
        harness.runtime.monitor.tick().await.unwrap();
        tokio::time::sleep(StdDuration::from_millis(150)).await;
        assert_eq!(harness.mock.count("GET", "/quota"), 0, "{change}");
        assert_eq!(harness.mock.count("POST", "/test"), 0, "{change}");
        assert_eq!(harness.mock.count("POST", "/recover-state"), 0, "{change}");
        assert!(harness.mock.unexpected().is_empty(), "{change}");
        harness.close().await;
    }
}

#[tokio::test]
async fn interrupted_daily_test_with_unknown_response_is_marked_and_not_replayed_after_reopen() {
    let harness = Harness::new().await;
    let now = harness.now();
    let extra = json!({
        "codex_usage_updated_at":datetime(now - Duration::minutes(5)),
        "codex_5h_used_percent":20,
        "codex_5h_reset_at":datetime(now + Duration::hours(5)),
        "codex_7d_used_percent":30,
        "codex_7d_reset_at":datetime(now + Duration::days(7))
    });
    let row = harness
        .seed_account("plus", "fixture-daily-unknown", extra)
        .await;
    let gate = Gate::new();
    *harness.mock.test_gate.lock().unwrap() = Some(gate.clone());
    let schedule = Schedule::new(harness.runtime.monitor.store.clone());
    let due = oauth_daily::next_time(now, "05:00").unwrap();
    let config = json!({"oauth_daily_test_enabled":true,"oauth_daily_test_time":"05:00"});
    schedule.startup(&config, due - Duration::hours(1)).unwrap();
    schedule.tick(&config, due).unwrap();
    let batch = schedule
        .claim(&config, due)
        .unwrap()
        .expect("daily batch due on time");
    let monitor = harness.runtime.monitor.clone();
    let run = tokio::spawn(async move {
        monitor
            .run_daily_with_recovery(batch, std::sync::Arc::new(vec![row]), Default::default())
            .await
    });
    tokio::time::timeout(StdDuration::from_secs(8), gate.entered.notified())
        .await
        .expect("model test request must reach loopback server before interruption");
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    run.abort();
    let _ = run.await;
    gate.release.notify_one();
    *harness.mock.test_gate.lock().unwrap() = None;

    let reopened = Schedule::new(OAuthState::new(harness.runtime.settings.usage_path.clone()));
    reopened
        .startup(&config, due + Duration::seconds(2))
        .unwrap();
    let state = harness.runtime.monitor.shared_state().unwrap();
    let date = due
        .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
        .date_naive()
        .to_string();
    assert_eq!(
        state["daily_test"]["batches"][date]["status"],
        "interrupted"
    );
    reopened.tick(&config, due + Duration::seconds(3)).unwrap();
    assert!(reopened
        .claim(&config, due + Duration::seconds(3))
        .unwrap()
        .is_none());
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    assert_eq!(harness.mock.count("GET", "/quota"), 0);
    harness.close().await;
}

#[tokio::test]
async fn recovery_http_uses_exact_404_fallback_sequence_and_never_falls_back_on_500() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-recovery-http", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    *harness.mock.recovery_status.lock().unwrap() = 404;
    let result = oauth_native::recover(&harness.runtime.actions, id, ADMIN_KEY, 10).await;
    assert_eq!(result["success"], true);
    assert_eq!(result["fallback"], true);
    let calls = harness.mock.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].method, "POST");
    assert!(calls[0]
        .path
        .ends_with(&format!("/api/v1/admin/accounts/{id}/recover-state")));
    assert_eq!(calls[1].method, "POST");
    assert!(calls[1]
        .path
        .ends_with(&format!("/api/v1/admin/accounts/{id}/clear-rate-limit")));
    assert_eq!(calls[2].method, "DELETE");
    assert!(calls[2]
        .path
        .ends_with(&format!("/api/v1/admin/accounts/{id}/temp-unschedulable")));
    *harness.mock.recovery_status.lock().unwrap() = 500;
    let failed = oauth_native::recover(&harness.runtime.actions, id, ADMIN_KEY, 10).await;
    assert_eq!(failed["success"], false);
    assert_eq!(failed["error_code"], "http_500");
    assert_eq!(harness.mock.calls().len(), 4);
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn five_due_accounts_with_expired_reasons_recover_once_across_capacity_and_restart() {
    let mut harness = Harness::new().await;
    let due = harness.now() + Duration::hours(4);
    let mut ids = Vec::new();
    for index in 0..5 {
        let row = harness
            .seed_account(
                "plus",
                &format!("fixture-expired-reason-{index}"),
                json!({}),
            )
            .await;
        let id = integer(&row["id"]).unwrap();
        ids.push(id);
        prepare_expired_recovery(&harness, &row, due).await;
        if index < 4 {
            sqlx::query("UPDATE accounts SET temp_unschedulable_reason=$1,temp_unschedulable_until=$2 WHERE id=$3")
                .bind("fixture network unavailable").bind(due - Duration::hours(2)).bind(id)
                .execute(&harness.runtime.db.pool).await.unwrap();
        }
        harness
            .runtime
            .monitor
            .store
            .transaction(|state| {
                state["scheduler"][id.to_string()]["recovery_intent"] = json!({
                    "status":"recovered", "fingerprint":format!("fixture-previous-cycle-{id}"),
                    "recovered_at":datetime(due - Duration::hours(4)),
                    "verification_dispatched":true, "verification_receipt":{"result":{"success":true},"block_state":{},"credential_fingerprint":"0".repeat(64)}
                });
                Ok(())
            })
            .unwrap();
    }
    harness
        .runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_recovery_connection_account_ids"] = json!(ids);
            config["oauth_recovery_test_concurrency"] = 1.into();
            config["oauth_usage_refresh_concurrency"] = 1.into();
            Ok(())
        })
        .unwrap();
    harness.set_now(due);
    harness.mock.set_usage(200, Some(default_usage(due)));
    harness.runtime.monitor.startup().await.unwrap();
    harness.runtime.monitor.tick().await.unwrap();
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let state = harness.runtime.monitor.shared_state().unwrap();
            if ids
                .iter()
                .filter(|id| {
                    state["scheduler"][id.to_string()]["recovery_intent"]["status"] == "recovered"
                })
                .count()
                == 2
            {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("the first bounded batch should complete");
    let tested_before_restart = harness.mock.count("POST", "/test");
    assert!(
        tested_before_restart > 0 && tested_before_restart < 5,
        "capacity must leave pending accounts"
    );
    harness.restart_runtime().await;
    harness.runtime.monitor.startup().await.unwrap();
    tokio::time::timeout(StdDuration::from_secs(10), async {
        loop {
            harness.runtime.monitor.tick().await.unwrap();
            let state = harness.runtime.monitor.shared_state().unwrap();
            if ids.iter().all(|id| {
                state["scheduler"][id.to_string()]["recovery_intent"]["status"] == "recovered"
            }) {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("all five due accounts should leave the bounded queue");
    for _ in 0..3 {
        harness.runtime.monitor.tick().await.unwrap();
    }
    harness.restart_runtime().await;
    harness.runtime.monitor.startup().await.unwrap();
    harness.runtime.monitor.tick().await.unwrap();
    for id in &ids {
        assert_eq!(harness.mock.count("POST", &format!("/{id}/test")), 1);
        assert_eq!(
            harness.mock.count("POST", &format!("/{id}/recover-state")),
            1
        );
    }
    assert_eq!(harness.mock.count("GET", "/quota"), 5);
    let state = harness.runtime.monitor.shared_state().unwrap();
    let history = state["recovery_history"].as_object().unwrap();
    assert_eq!(
        history
            .values()
            .filter(|entry| entry["legacy"] == false)
            .count(),
        5
    );
    assert_eq!(
        history
            .values()
            .filter(|entry| entry["legacy"] == true)
            .count(),
        0
    );
    assert!(harness.mock.unexpected().is_empty());
    harness.close().await;
}

#[tokio::test]
async fn renewed_temporary_restriction_during_test_prevents_recovery() {
    let harness = Harness::new().await;
    let due = harness.now() + Duration::hours(4);
    let row = harness
        .seed_account("plus", "fixture-renewed-restriction", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    prepare_expired_recovery(&harness, &row, due).await;
    sqlx::query(
        "UPDATE accounts SET temp_unschedulable_reason=$1,temp_unschedulable_until=$2 WHERE id=$3",
    )
    .bind("fixture network unavailable")
    .bind(due - Duration::hours(1))
    .bind(id)
    .execute(&harness.runtime.db.pool)
    .await
    .unwrap();
    harness.set_now(due);
    harness.mock.set_usage(200, Some(default_usage(due)));
    harness.runtime.monitor.startup().await.unwrap();
    let gate = Gate::new();
    *harness.mock.test_gate.lock().unwrap() = Some(gate.clone());
    harness.runtime.monitor.tick().await.unwrap();
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET temp_unschedulable_until=$1 WHERE id=$2")
        .bind(due + Duration::hours(1))
        .bind(id)
        .execute(&harness.runtime.db.pool)
        .await
        .unwrap();
    gate.release.notify_one();
    harness.runtime.monitor.drain(8).await;
    let intent = harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
        ["recovery_intent"]
        .clone();
    assert_eq!(intent["status"], "retry");
    assert_eq!(intent["last_error_code"], "recovery_state_changed");
    assert_eq!(harness.mock.count("POST", "/test"), 1);
    assert_eq!(harness.mock.count("POST", "/recover-state"), 0);
    assert_ne!(
        harness.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
            ["recovery_intent"]["status"],
        "recovered"
    );
    harness.close().await;
}

#[tokio::test]
async fn successful_traffic_supersedes_old_rate_only_intents_including_restart() {
    for queued in [false, true] {
        let mut h = Harness::new().await;
        let due = h.now() + Duration::hours(4);
        let row = h.seed_account("plus", "fixture-serving", json!({})).await;
        let id = integer(&row["id"]).unwrap();
        prepare_expired_recovery(&h, &row, due).await;
        let usage = cached_result(&row, due - Duration::minutes(2), default_usage(due));
        save_cached(&h, id, usage).await;
        h.set_now(due);
        if queued {
            h.runtime.monitor.store.transaction(|s| {
                s["scheduler"][id.to_string()]["recovery_intent"] = json!({
                    "kind":"rate_limit_block", "status":"pending", "fingerprint":"fixture-rate-only",
                    "due_at":datetime(due - Duration::seconds(60)), "window_keys":["5h","7d"]
                });
                Ok(())
            }).unwrap();
        }
        sqlx::query("INSERT INTO usage_logs(id,account_id,created_at) VALUES($1,$1,$2)")
            .bind(id)
            .bind(due - Duration::seconds(30))
            .execute(&h.runtime.db.pool)
            .await
            .unwrap();
        assert_eq!(
            parse_datetime(&h.runtime.monitor.row(id).await.unwrap()["last_success_at"]),
            Some(due - Duration::seconds(30))
        );
        h.runtime.monitor.startup().await.unwrap();
        for _ in 0..2 {
            h.runtime.monitor.tick().await.unwrap();
        }
        h.restart_runtime().await;
        h.runtime.monitor.startup().await.unwrap();
        h.runtime.monitor.tick().await.unwrap();
        let state = h.runtime.monitor.shared_state().unwrap();
        if queued {
            assert_eq!(
                state["scheduler"][id.to_string()]["recovery_intent"]["status"],
                "cancelled"
            );
        }
        assert_eq!(h.mock.count("POST", "/test"), 0);
        assert_eq!(h.mock.count("POST", "/recover-state"), 0);
        assert!(state["recovery_history"]
            .as_object()
            .is_none_or(|s| s.is_empty()));
        assert!(state["pending_events"]
            .as_object()
            .is_none_or(|s| s.is_empty()));
        sqlx::query("DELETE FROM usage_logs WHERE account_id=$1")
            .bind(id)
            .execute(&h.runtime.db.pool)
            .await
            .unwrap();
        h.close().await;
    }
}

#[tokio::test]
async fn late_passive_quota_before_reset_sends_no_recovery_test_or_notice() {
    let h = Harness::new().await;
    let due = h.now() + Duration::hours(4);
    let row = h
        .seed_account("plus", "fixture-late-passive-quota", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    prepare_expired_recovery(&h, &row, due).await;
    h.set_now(due - Duration::minutes(30));
    h.runtime.monitor.startup().await.unwrap();
    h.runtime.monitor.tick().await.unwrap();
    let initial = h.runtime.monitor.shared_state().unwrap();
    let original = &initial["scheduler"][id.to_string()]["recovery_intent"];
    assert_eq!(original["kind"], "quota_exhausted");

    let passive = json!({
        "codex_usage_updated_at":datetime(h.now()),
        "codex_5h_used_percent":98,"codex_7d_used_percent":66,
        "codex_5h_reset_at":datetime(due - Duration::seconds(64)),
        "codex_7d_reset_at":datetime(h.now() + Duration::days(7))
    });
    sqlx::query("UPDATE accounts SET extra=extra || $1,rate_limited_at=$2 WHERE id=$3")
        .bind(SqlJson(passive))
        .bind(h.now() - Duration::minutes(1))
        .bind(id)
        .execute(&h.runtime.db.pool)
        .await
        .unwrap();
    h.runtime.monitor.inventory(true).await.unwrap();
    h.runtime.monitor.tick().await.unwrap();
    h.runtime.monitor.drain(5).await;
    h.runtime.monitor.deliver().await.unwrap();
    let state = h.runtime.monitor.shared_state().unwrap();
    let intent = &state["scheduler"][id.to_string()]["recovery_intent"];
    assert_eq!(intent["due_at"], original["due_at"]);
    assert_eq!(intent["status"], "pending");
    assert_eq!(h.mock.count("GET", "/quota"), 0);
    assert_eq!(h.mock.count("POST", "/test"), 0);
    assert_eq!(h.mock.count("POST", "/recover-state"), 0);
    assert_eq!(h.mock.count("POST", "/push"), 0);
    assert!(state["recovery_history"].as_object().unwrap().is_empty());
    assert!(state["pending_events"].as_object().unwrap().is_empty());
    h.close().await;
}

#[tokio::test]
async fn early_quota_reset_retires_old_waits_and_recovers_only_remaining_blocks() {
    for already_unblocked in [true, false] {
        let mut h = Harness::new().await;
        let due = h.now() + Duration::hours(4);
        let row = h
            .seed_account("plus", "fixture-early-reset", json!({}))
            .await;
        let id = integer(&row["id"]).unwrap();
        prepare_expired_recovery(&h, &row, due).await;
        h.set_now(due - Duration::hours(1));
        h.runtime.monitor.startup().await.unwrap();
        h.runtime.monitor.tick().await.unwrap();
        let initial = h.runtime.monitor.shared_state().unwrap();
        assert_eq!(
            initial["scheduler"][id.to_string()]["recovery_intent"]["kind"],
            "quota_exhausted"
        );
        assert!(
            parse_datetime(&initial["scheduler"][id.to_string()]["recovery_intent"]["due_at"])
                .unwrap()
                > h.now()
        );
        h.runtime
            .monitor
            .store
            .transaction(|state| {
                let intent = &mut state["scheduler"][id.to_string()]["recovery_intent"];
                intent["status"] = "waiting_quota".into();
                intent["waiting_reason"] = "wait_reset".into();
                intent["waiting_until"] = intent["due_at"].clone();
                intent["next_retry_at"] = intent["due_at"].clone();
                Ok(())
            })
            .unwrap();

        h.set_now(due - Duration::minutes(30));
        h.mock.set_usage(200, Some(default_usage(h.now())));
        if already_unblocked {
            sqlx::query(
                "UPDATE accounts SET rate_limited_at=NULL,rate_limit_reset_at=NULL WHERE id=$1",
            )
            .bind(id)
            .execute(&h.runtime.db.pool)
            .await
            .unwrap();
        } else {
            h.mock.clear_block_on_test(id);
        }
        let report = h
            .runtime
            .monitor
            .queries
            .query(id, ADMIN_KEY, query_options(Source::Manual, h.now()))
            .await;
        assert_eq!(report["success"], true);
        h.runtime.monitor.tick().await.unwrap();
        wait_recovery_status(
            &h,
            id,
            if already_unblocked {
                "cancelled"
            } else {
                "recovered"
            },
        )
        .await;
        let state = h.runtime.monitor.shared_state().unwrap();
        let intent = &state["scheduler"][id.to_string()]["recovery_intent"];
        let expected_status = if already_unblocked {
            "cancelled"
        } else {
            "recovered"
        };
        assert_eq!(intent["status"], expected_status, "{report}");
        assert_eq!(intent["waiting_until"], "");
        assert_eq!(intent["next_retry_at"], "");
        assert_eq!(h.mock.count("GET", "/quota"), 1);
        assert_eq!(
            h.mock.count("POST", "/test"),
            usize::from(!already_unblocked)
        );
        assert_eq!(h.mock.count("POST", "/recover-state"), 0);
        assert_eq!(
            h.runtime.monitor.row(id).await.unwrap()["rate_limited_at"],
            Value::Null
        );

        h.restart_runtime().await;
        h.runtime.monitor.startup().await.unwrap();
        h.runtime.monitor.tick().await.unwrap();
        let state = h.runtime.monitor.shared_state().unwrap();
        assert_eq!(
            state["scheduler"][id.to_string()]["recovery_intent"]["status"],
            expected_status
        );
        assert_eq!(
            h.mock.count("POST", "/test"),
            usize::from(!already_unblocked)
        );
        assert!(h.mock.unexpected().is_empty());
        h.close().await;
    }
}

#[tokio::test]
async fn traffic_arriving_after_enqueue_cancels_rate_probe_at_dispatch() {
    let h = Harness::new().await;
    let due = h.now() + Duration::hours(4);
    let row = h
        .seed_account("plus", "fixture-before-dispatch", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    prepare_expired_recovery(&h, &row, due).await;
    h.set_now(due);
    let usage = cached_result(&row, due - Duration::minutes(2), default_usage(due));
    save_cached(&h, id, usage.clone()).await;
    let fresh = h.runtime.monitor.row(id).await.unwrap();
    let descriptor =
        sub2ops_server::recovery_rules::rate_descriptor(&fresh, &usage["oauth_quota"], due);
    assert_eq!(descriptor["kind"], "rate_limit_block");
    let intent = sub2ops_server::recovery_events::new_intent(&descriptor, "ready", Some(due));
    h.runtime
        .monitor
        .store
        .transaction(|s| {
            s["scheduler"][id.to_string()]["recovery_intent"] = intent.clone();
            Ok(())
        })
        .unwrap();
    sqlx::query("INSERT INTO usage_logs(id,account_id,created_at) VALUES($1,$1,$2)")
        .bind(id)
        .bind(due - Duration::seconds(30))
        .execute(&h.runtime.db.pool)
        .await
        .unwrap();
    let lease = h.runtime.actions.locks.try_account(&fresh).unwrap();
    let result = h
        .runtime
        .monitor
        .verify_recovery(id, &intent, &usage, 0, 0, "connection", lease, None)
        .await
        .unwrap();
    assert_eq!(result["error_code"], "already_serving");
    assert_eq!(
        h.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]["recovery_intent"]
            ["status"],
        "cancelled"
    );
    assert_eq!(h.mock.count("POST", "/test"), 0);
    assert_eq!(h.mock.count("POST", "/recover-state"), 0);
    sqlx::query("DELETE FROM usage_logs WHERE account_id=$1")
        .bind(id)
        .execute(&h.runtime.db.pool)
        .await
        .unwrap();
    h.close().await;
}

async fn wait_connection_attempt(h: &Harness, id: i64, attempts: i64, status: &str) -> Value {
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            let intent = h.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                ["recovery_intent"]
                .clone();
            if intent["connection_attempt_count"] == attempts
                && intent["status"] == status
                && intent["verification_dispatched"] != true
            {
                return intent;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("connection recovery attempt must reach its final state")
}

#[tokio::test]
async fn recovery_connection_retry_policy_is_frozen_bounded_and_restart_safe() {
    for (retries, interval, success) in [(3, 10, false), (0, 10, false), (1, 7, true)] {
        let mut h = Harness::new().await;
        let due = h.now() + Duration::hours(1);
        let row = h
            .seed_account("plus", "fixture-connection-retry", json!({}))
            .await;
        let id = integer(&row["id"]).unwrap();
        prepare_expired_recovery(&h, &row, due).await;
        h.runtime
            .config
            .oauth
            .transaction(|config| {
                config["connection_test_retry_interval_seconds"] = interval.into();
                config["connection_test_max_retries"] = retries.into();
                Ok(())
            })
            .unwrap();
        h.runtime.monitor.startup().await.unwrap();
        h.mock.set_test_sse(
            "data: {\"type\":\"error\",\"code\":\"http_500\",\"message\":\"fixture failure\"}\n\n",
        );
        for attempt in 1..=retries + 1 {
            let at = due + Duration::seconds(interval * (attempt - 1));
            h.set_now(at);
            if success && attempt > 1 {
                h.mock
                    .set_test_sse("data: {\"type\":\"test_complete\",\"success\":true}\n\n");
            }
            h.runtime.monitor.tick().await.unwrap();
            let status = if success && attempt > 1 {
                "recovered"
            } else if attempt <= retries {
                "retry"
            } else {
                "retry_exhausted"
            };
            let intent = wait_connection_attempt(&h, id, attempt, status).await;
            if status == "retry" {
                assert_eq!(
                    intent["next_retry_at"],
                    datetime(at + Duration::seconds(interval))
                );
                h.runtime
                    .config
                    .oauth
                    .transaction(|config| {
                        config["connection_test_max_retries"] = 0.into();
                        config["connection_test_retry_interval_seconds"] = 300.into();
                        Ok(())
                    })
                    .unwrap();
                h.restart_runtime().await;
                h.runtime.monitor.startup().await.unwrap();
                h.set_now(at + Duration::seconds(interval - 1));
                h.runtime.monitor.tick().await.unwrap();
                assert_eq!(h.mock.count("POST", "/test"), attempt as usize);
                let saved = h.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                    ["recovery_intent"]
                    .clone();
                assert_eq!(saved["connection_attempt_count"], attempt);
                assert_eq!(saved["next_retry_at"], intent["next_retry_at"]);
            }
        }
        assert_eq!(h.mock.count("POST", "/test"), (retries + 1) as usize);
        assert_eq!(h.mock.count("GET", "/quota"), 1);
        h.set_now(due + Duration::minutes(5));
        h.runtime.monitor.tick().await.unwrap();
        assert_eq!(h.mock.count("POST", "/test"), (retries + 1) as usize);
        if !success {
            let intent = h.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                ["recovery_intent"]
                .clone();
            assert_eq!(intent["status"], "retry_exhausted");
            assert_eq!(intent["last_error_code"], "retry_exhausted");
            let projection =
                sub2ops_server::recovery_events::project(&json!({"recovery_intent":intent}));
            assert_eq!(projection["attempt_count"], retries + 1);
            assert!(projection["next_retry_at"].is_null());
            // Explicitly disabling/re-enabling the account starts a new round.
            for selection in [json!([]), json!([id])] {
                let config = h.runtime.config.snapshot(Some("oauth")).unwrap();
                h.runtime
                    .config
                    .save(
                        "oauth",
                        &json!({"oauth_recovery_connection_account_ids":selection}),
                        "fixture-client",
                        config["oauth"]["revision"].as_str(),
                    )
                    .await
                    .unwrap();
            }
            h.runtime.monitor.tick().await.unwrap();
            let rearmed = wait_connection_attempt(&h, id, 1, "retry_exhausted").await;
            assert_eq!(rearmed["retry_policy"]["max_retries"], 0);
            assert_eq!(h.mock.count("POST", "/test"), (retries + 2) as usize);
            // A genuinely new upstream limit also permits a fresh round.
            let limited = h.now() + Duration::seconds(1);
            sqlx::query(
                "UPDATE accounts SET rate_limited_at=$1,rate_limit_reset_at=$2 WHERE id=$3",
            )
            .bind(limited)
            .bind(limited + Duration::seconds(1))
            .bind(id)
            .execute(&h.runtime.db.pool)
            .await
            .unwrap();
            h.set_now(limited + Duration::seconds(2));
            let rows = vec![h.runtime.monitor.row(id).await.unwrap()];
            sub2ops_server::recovery_events::discover(
                &h.runtime.monitor.store,
                &rows,
                &h.runtime.config.current().unwrap(),
                h.now(),
            )
            .unwrap();
            let fresh = h.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
                ["recovery_intent"]
                .clone();
            assert_eq!(fresh["status"], "pending");
            assert!(fresh["retry_policy"].is_null());
            assert!(fresh["connection_attempt_count"].is_null());
        }
        h.close().await;
    }
}

#[tokio::test]
async fn connection_retry_config_defaults_and_bounds() {
    let h = Harness::new().await;
    let before = h.runtime.config.snapshot(Some("oauth")).unwrap();
    assert_eq!(
        before["oauth"]["connection_test_retry_interval_seconds"],
        10
    );
    assert_eq!(before["oauth"]["connection_test_max_retries"], 3);
    for changes in [
        json!({"connection_test_max_retries":-1}),
        json!({"connection_test_max_retries":11}),
        json!({"connection_test_retry_interval_seconds":0}),
        json!({"connection_test_retry_interval_seconds":3601}),
        json!({"connection_test_max_retries":1.5}),
        json!({"oauth_early_probe_batch_size":7}),
    ] {
        assert_eq!(
            h.runtime
                .config
                .save(
                    "oauth",
                    &changes,
                    "fixture-client",
                    before["oauth"]["revision"].as_str()
                )
                .await
                .unwrap_err()
                .status
                .as_u16(),
            422
        );
    }
    let saved = h
        .runtime
        .config
        .save(
            "oauth",
            &json!({"connection_test_max_retries":0,"connection_test_retry_interval_seconds":1}),
            "fixture-client",
            before["oauth"]["revision"].as_str(),
        )
        .await
        .unwrap();
    assert_eq!(saved["connection_test_max_retries"], 0);
    assert_eq!(saved["connection_test_retry_interval_seconds"], 1);
    h.close().await;
}

#[tokio::test]
async fn scheduled_bark_queue_survives_delivery_failure_restart_and_disabled_push() {
    let mut h = Harness::new().await;
    let row = h
        .seed_account("plus", "fixture-scheduled-bark", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let event = json!({"dedupe_key":"connection-test:fixture-notification","account_id":id,"account_name":"fixture-scheduled-bark","kind":"connection_test","result_status":"failed","model_id":"fixture-model","attempt_count":4,"error":"fixture failure","test_completed_at":datetime(h.now())});
    h.runtime
        .monitor
        .store
        .transaction(|state| {
            state["pending_events"]["connection-test:fixture-notification"] = event.clone();
            state["recovery_history"]["connection-test:fixture-notification"] = event.clone();
            Ok(())
        })
        .unwrap();
    let snapshot = h.runtime.config.snapshot(Some("bark")).unwrap();
    h.runtime
        .config
        .save(
            "bark",
            &json!({"enabled":true}),
            "fixture-client",
            snapshot["bark"]["revision"].as_str(),
        )
        .await
        .unwrap();
    *h.mock.push_status.lock().unwrap() = 500;
    h.runtime.monitor.deliver().await.unwrap();
    assert_eq!(h.mock.count("POST", "/push"), 1);
    assert_eq!(
        h.runtime.monitor.shared_state().unwrap()["pending_events"]
            .as_object()
            .unwrap()
            .len(),
        1
    );
    h.restart_runtime().await;
    *h.mock.push_status.lock().unwrap() = 200;
    h.runtime.monitor.deliver().await.unwrap();
    h.runtime.monitor.deliver().await.unwrap();
    assert_eq!(h.mock.count("POST", "/push"), 2);
    assert_eq!(h.mock.count("POST", "/test"), 0);
    assert!(h.runtime.monitor.shared_state().unwrap()["pending_events"]
        .as_object()
        .unwrap()
        .is_empty());
    let push = h
        .mock
        .calls()
        .into_iter()
        .rev()
        .find(|call| call.path == "/push")
        .unwrap()
        .body;
    assert_eq!(push["title"], "预约测试失败");
    for expected in [
        "fixture-scheduled-bark",
        "fixture-model",
        "4",
        "fixture failure",
    ] {
        assert!(push["body"].as_str().unwrap().contains(expected));
    }
    let snapshot = h.runtime.config.snapshot(Some("bark")).unwrap();
    h.runtime
        .config
        .save(
            "bark",
            &json!({"enabled":false}),
            "fixture-client",
            snapshot["bark"]["revision"].as_str(),
        )
        .await
        .unwrap();
    h.runtime.monitor.store.transaction(|state| {
        state["pending_events"]["connection-test:fixture-disabled"]=json!({"dedupe_key":"connection-test:fixture-disabled", "account_id":id,"kind":"connection_test","result_status":"needs_confirmation"});
        Ok(())
    }).unwrap();
    h.runtime.monitor.deliver().await.unwrap();
    assert_eq!(h.mock.count("POST", "/push"), 2);
    assert!(h.runtime.monitor.shared_state().unwrap()["pending_events"]
        .as_object()
        .unwrap()
        .is_empty());
    h.close().await;
}

#[tokio::test]
async fn recovery_failure_restart_preserves_retry_deadline_and_ignores_legacy_receipt() {
    let mut h = Harness::new().await;
    let due = h.now() + Duration::hours(1);
    let row = h
        .seed_account("plus", "fixture-receipt-restart", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    prepare_expired_recovery(&h, &row, due).await;
    h.set_now(due);
    let usage = cached_result(&row, due, default_usage(due));
    save_cached(&h, id, usage.clone()).await;
    let row = h.runtime.monitor.row(id).await.unwrap();
    let descriptor = sub2ops_server::recovery_rules::rate_descriptor(
        &row,
        &quota::summary_from_result(&row, &usage),
        due,
    );
    let mut intent = sub2ops_server::recovery_events::new_intent(&descriptor, "retry", Some(due));
    intent["attempt_count"] = 1.into();
    intent["connection_attempt_count"] = 1.into();
    intent["tested_at"] = datetime(due).into();
    intent["test_completed_at"] = datetime(due).into();
    intent["next_retry_at"] = datetime(due + Duration::seconds(10)).into();
    intent["last_error_code"] = "http_500".into();
    intent["retry_policy"] = json!({"interval_seconds":10,"max_retries":3});
    intent["verification_dispatched"] = true.into();
    intent["successful_test"] =
        json!({"result":{"success":true},"identity":"fixture-0183-proof","block":row});
    intent["waiting_reason"] = "recovery_write".into();
    intent["verification_receipt"] = json!({"result":{"success":false,"error_code":"http_500","error":"fixture failure","completed_at":datetime(due),"recovery_method":"connection","recovery_method_generation":0},"manual_generation":0,"credential_fingerprint":sub2ops_server::oauth_admission::credential_fingerprint(&row),"block_state":row});
    h.runtime
        .monitor
        .store
        .transaction(|state| {
            state["scheduler"][id.to_string()]["recovery_intent"] = intent.clone();
            Ok(())
        })
        .unwrap();
    h.set_now(due + Duration::seconds(4));
    h.restart_runtime().await;
    let lease = h.runtime.monitor.lease(&row).unwrap();
    let result = h
        .runtime
        .monitor
        .verify_recovery(id, &intent, &usage, 0, 0, "connection", lease, None)
        .await
        .unwrap();
    assert_eq!(result["deferred"], true);
    let restored = h.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
        ["recovery_intent"]
        .clone();
    assert_eq!(restored["status"], "retry");
    assert_eq!(restored["last_error_code"], "http_500");
    assert_eq!(restored["attempt_count"], 1);
    assert_eq!(
        restored["verification_receipt"],
        intent["verification_receipt"]
    );
    assert_eq!(restored["verification_dispatched"], true);
    assert_eq!(h.mock.count("POST", "/test"), 0);
    assert_eq!(
        h.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]["recovery_intent"]
            ["next_retry_at"],
        datetime(due + Duration::seconds(10))
    );
    h.set_now(due + Duration::seconds(9));
    let lease = h.runtime.monitor.lease(&row).unwrap();
    let deferred = h
        .runtime
        .monitor
        .verify_recovery(id, &intent, &usage, 0, 0, "connection", lease, None)
        .await
        .unwrap();
    assert_eq!(deferred["deferred"], true);
    assert_eq!(h.mock.count("POST", "/test"), 0);
    h.set_now(due + Duration::seconds(10));
    let lease = h.runtime.monitor.lease(&row).unwrap();
    let success = h
        .runtime
        .monitor
        .verify_recovery(id, &intent, &usage, 0, 0, "connection", lease, None)
        .await
        .unwrap();
    assert_eq!(success["recovered"], true);
    assert_eq!(success["attempt_count"], 2);
    assert_eq!(h.mock.count("POST", "/test"), 1);
    h.close().await;
}

async fn early_config(h: &Harness, seconds: i64) {
    h.runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_early_reset_enabled"] = true.into();
            config["oauth_early_reset_interval_seconds"] = seconds.into();
            // These fixtures observe up to two plans at once. A probe that is
            // refused a query slot only retries after a full interval, which
            // never elapses on the frozen fixture clock.
            config["oauth_usage_refresh_concurrency"] = 2.into();
            config["oauth_recovery_monitor_enabled"] = false.into();
            config["oauth_recovery_connection_account_ids"] = json!([]);
            config["oauth_recovery_model_account_ids"] = json!([]);
            config["connection_test_max_retries"] = 0.into();
            Ok(())
        })
        .unwrap();
}
async fn early_wait(h: &Harness, condition: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(StdDuration::from_secs(8), async {
        loop {
            h.runtime.monitor.tick().await.unwrap();
            let state = h.runtime.monitor.shared_state().unwrap();
            if condition(&state) {
                return (*state).clone();
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let state = h.runtime.monitor.shared_state().unwrap();
        let intents = state["scheduler"].as_object().into_iter().flatten().map(|(id, meta)| {
            (id.clone(), json!({"status":meta["recovery_intent"]["status"],"error_code":meta["recovery_intent"]["last_error_code"],"reason":meta["recovery_intent"]["waiting_reason"]}))
        }).collect::<BTreeMap<_, _>>();
        panic!("early reset workers did not finish: {intents:?}")
    })
}
async fn early_baseline(h: &Harness, ids: &[i64], used: i64) {
    let mut data = default_usage(h.now());
    data["five_hour"]["utilization"] = used.into();
    h.mock.set_usage(200, Some(data));
    early_wait(h, |state| {
        ids.iter().all(|id| {
            state["oauth_results"][id.to_string()]["success"] == true
                && state["oauth_results"][id.to_string()]["queried_at"] == datetime(h.now())
        })
    })
    .await;
    // Completion follows persistence; allow the existing worker to retire.
    tokio::time::sleep(StdDuration::from_millis(15)).await;
    h.runtime.monitor.tick().await.unwrap();
}
#[tokio::test]
async fn early_reset_observes_one_per_plan_and_recovers_each_account_without_query_budget() {
    let mut h = Harness::new().await;
    // Capacity waits use wall time; keep the fixture quota windows on the same clock.
    h.set_now(Utc::now());
    let a = h.seed_account("plus", "fixture-early-a", json!({})).await;
    let b = h.seed_account("plus", "fixture-early-b", json!({})).await;
    let pro = h.seed_account("pro", "fixture-early-pro", json!({})).await;
    let a = integer(&a["id"]).unwrap();
    let b = integer(&b["id"]).unwrap();
    let pro = integer(&pro["id"]).unwrap();
    h.runtime.monitor.startup().await.unwrap();
    h.runtime
        .monitor
        .store
        .transaction(|state| {
            state["scheduler"][a.to_string()]["quota_query"] = json!({
                "last_query_at":datetime(h.now()-Duration::seconds(10)),
                "automatic_attempts":vec![datetime(h.now()-Duration::minutes(1));6],
                "retry_at":datetime(h.now()+Duration::hours(1))
            });
            Ok(())
        })
        .unwrap();
    early_config(&h, 60).await;
    early_baseline(&h, &[a, pro], 80).await;
    assert_eq!(h.mock.count("GET", "/quota"), 2);
    let before = h.runtime.monitor.shared_state().unwrap();
    h.set_now(h.now() + Duration::seconds(59));
    h.runtime.monitor.tick().await.unwrap();
    assert_eq!(h.mock.count("GET", "/quota"), 2);
    h.set_now(h.now() + Duration::seconds(1));
    // Both plans recover independently with the same observed reset.
    h.mock.set_usage(200, Some(default_usage(h.now())));
    let state = early_wait(&h, |s| {
        // Advance the injected clock when concurrent verifications wait for a
        // slot; production time continues while this fixture otherwise freezes.
        if let Some(next) = [a, b, pro]
            .iter()
            .filter_map(|id| {
                let intent = &s["scheduler"][id.to_string()]["recovery_intent"];
                (intent["waiting_reason"] == "test_slots")
                    .then(|| parse_datetime(&intent["next_retry_at"]))
                    .flatten()
            })
            .filter(|next| *next > h.now())
            .min()
        {
            h.set_now(next);
        }
        [a, b, pro]
            .iter()
            .all(|id| s["scheduler"][id.to_string()]["recovery_intent"]["status"] == "recovered")
    })
    .await;
    assert_eq!(h.mock.count("GET", "/quota"), 5);
    assert_eq!(h.mock.count("POST", "/test"), 3);
    for id in [a, b, pro] {
        let mut actual = state["scheduler"][id.to_string()]["quota_query"].clone();
        actual
            .as_object_mut()
            .unwrap()
            .shift_remove("early_reset_last_query_at");
        let mut expected = before["scheduler"][id.to_string()]["quota_query"].clone();
        expected
            .as_object_mut()
            .unwrap()
            .shift_remove("early_reset_last_query_at");
        assert_eq!(actual, expected);
    }
    assert_eq!(
        h.mock.count("POST", "/recover-state"),
        0,
        "healthy accounts need no state write"
    );
    h.restart_runtime().await;
    h.runtime.monitor.startup().await.unwrap();
    h.set_now(h.now() + Duration::seconds(1));
    early_baseline(&h, &[a, pro], 15).await;
    assert_eq!(
        h.mock.count("POST", "/test"),
        3,
        "restart must not repeat verified recovery"
    );
    h.close().await;
}
#[tokio::test]
async fn early_reset_fixed_representative_reselects_after_disable_and_interval_changes() {
    let h = Harness::new().await;
    let a = h
        .seed_account("plus", "fixture-observer-a", json!({}))
        .await;
    let b = h
        .seed_account("plus", "fixture-observer-b", json!({}))
        .await;
    let b_row = b.clone();
    let a = integer(&a["id"]).unwrap();
    let b = integer(&b["id"]).unwrap();
    early_config(&h, 60).await;
    early_baseline(&h, &[a], 80).await;
    // A newly depleted peer must not replace a still-valid representative or
    // reset its baseline before the next observation.
    let mut depleted = default_usage(h.now());
    depleted["five_hour"]["utilization"] = 100.into();
    save_cached(&h, b, cached_result(&b_row, h.now(), depleted)).await;
    h.set_now(h.now() + Duration::seconds(2));
    early_config(&h, 2).await;
    h.mock.set_usage(
        200,
        Some({
            let mut v = default_usage(h.now());
            v["five_hour"]["utilization"] = 80.into();
            v
        }),
    );
    early_wait(&h, |s| {
        s["oauth_results"][a.to_string()]["queried_at"] == datetime(h.now())
    })
    .await;
    assert_eq!(h.mock.count("GET", &format!("/{b}/quota")), 0);
    sqlx::query("UPDATE accounts SET schedulable=false WHERE id=$1")
        .bind(a)
        .execute(&h.runtime.db.pool)
        .await
        .unwrap();
    h.runtime.monitor.inventory(true).await.unwrap();
    early_baseline(&h, &[b], 50).await;
    assert_eq!(
        h.mock.count("POST", "/test"),
        0,
        "new representative establishes its own baseline"
    );
    h.runtime
        .config
        .oauth
        .transaction(|c| {
            c["oauth_early_reset_enabled"] = false.into();
            Ok(())
        })
        .unwrap();
    let count = h.mock.count("GET", "/quota");
    h.set_now(h.now() + Duration::seconds(120));
    h.runtime.monitor.tick().await.unwrap();
    assert_eq!(h.mock.count("GET", "/quota"), count);
    h.close().await;
}
#[tokio::test]
async fn early_reset_keeps_manual_pause_and_failed_verification_blocked() {
    let h = Harness::new().await;
    let a = h
        .seed_account("plus", "fixture-early-block", json!({}))
        .await;
    let paused = h
        .seed_account("plus", "fixture-early-paused", json!({}))
        .await;
    let a = integer(&a["id"]).unwrap();
    let paused = integer(&paused["id"]).unwrap();
    sqlx::query("UPDATE accounts SET rate_limited_at=$1,rate_limit_reset_at=$2 WHERE id=$3")
        .bind(h.now() - Duration::seconds(1))
        .bind(h.now() + Duration::hours(4))
        .bind(a)
        .execute(&h.runtime.db.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET schedulable=false WHERE id=$1")
        .bind(paused)
        .execute(&h.runtime.db.pool)
        .await
        .unwrap();
    early_config(&h, 60).await;
    early_baseline(&h, &[a], 100).await;
    h.mock
        .set_test_sse("data: {\"type\":\"error\",\"error\":\"fixture failure\"}\n\n");
    h.set_now(h.now() + Duration::seconds(60));
    h.mock.set_usage(200, Some(default_usage(h.now())));
    early_wait(&h, |s| {
        s["scheduler"][a.to_string()]["recovery_intent"]["status"] == "retry_exhausted"
    })
    .await;
    assert_eq!(h.mock.count("POST", "/test"), 1);
    assert_eq!(h.mock.count("POST", "/recover-state"), 0);
    assert_eq!(h.mock.count("GET", &format!("/{paused}/quota")), 0);
    assert_ne!(
        h.runtime.monitor.row(a).await.unwrap()["rate_limit_reset_at"],
        Value::Null
    );
    assert_eq!(
        h.runtime.monitor.row(paused).await.unwrap()["schedulable"],
        false
    );
    h.close().await;
}
async fn enable_bark(h: &Harness) {
    let snapshot = h.runtime.config.snapshot(Some("bark")).unwrap();
    h.runtime
        .config
        .save(
            "bark",
            &json!({"enabled":true}),
            "fixture-client",
            snapshot["bark"]["revision"].as_str(),
        )
        .await
        .unwrap();
}
fn pushes(h: &Harness) -> Vec<(String, String)> {
    h.mock
        .calls()
        .into_iter()
        .filter(|call| call.path == "/push")
        .map(|call| {
            (
                call.body["title"].as_str().unwrap().to_owned(),
                call.body["body"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}
#[tokio::test]
async fn early_reset_tests_and_notifies_when_sub2api_saves_a_newer_snapshot() {
    let h = Harness::new().await;
    let row = h
        .seed_account("plus", "fixture-early-snapshot", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    enable_bark(&h).await;
    early_config(&h, 60).await;
    early_baseline(&h, &[id], 95).await;
    *h.mock.usage_writeback.lock().unwrap() = true;
    h.set_now(h.now() + Duration::seconds(60));
    h.mock.set_usage(200, Some(default_usage(h.now())));
    early_wait(&h, |s| {
        s["scheduler"][id.to_string()]["recovery_intent"]["status"] == "recovered"
    })
    .await;
    assert_eq!(h.mock.count("POST", "/test"), 1);
    h.runtime.monitor.deliver().await.unwrap();
    let sent = pushes(&h);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[0].0.contains("检测到提前重置"), "{sent:?}");
    assert!(sent[1].0.contains("测活通过"), "{sent:?}");
    h.close().await;
}

async fn early_reset_fixture(h: &Harness, token: &str) -> i64 {
    let row = h.seed_account("plus", token, json!({})).await;
    let id = integer(&row["id"]).unwrap();
    enable_bark(h).await;
    early_config(h, 60).await;
    early_baseline(h, &[id], 95).await;
    h.set_now(h.now() + Duration::seconds(60));
    h.mock.set_usage(200, Some(default_usage(h.now())));
    id
}
fn early_intent(state: &Value, id: i64) -> &Value {
    &state["scheduler"][id.to_string()]["recovery_intent"]
}

#[tokio::test]
async fn early_reset_announcement_survives_a_failed_push_and_a_restart_once() {
    let mut h = Harness::new().await;
    let id = early_reset_fixture(&h, "fixture-early-announce").await;
    // A busy account leaves nothing but the announcement to send.
    h.runtime
        .monitor
        .store
        .transaction(|state| {
            state["scheduler"][id.to_string()]["recovery_intent"] =
                json!({"status":"testing","fingerprint":"fixture-running"});
            Ok(())
        })
        .unwrap();
    *h.mock.push_status.lock().unwrap() = 500;
    early_wait(&h, |s| !s["pending_events"].as_object().unwrap().is_empty()).await;
    h.runtime.monitor.deliver().await.unwrap();
    assert_eq!(pushes(&h).len(), 1);
    *h.mock.push_status.lock().unwrap() = 200;
    h.restart_runtime().await;
    h.runtime.monitor.deliver().await.unwrap();
    h.restart_runtime().await;
    h.runtime.monitor.deliver().await.unwrap();
    let sent = pushes(&h);
    assert_eq!(sent.len(), 2, "one failure, one delivery: {sent:?}");
    assert_eq!(sent[1].0, "检测到提前重置 · Plus");
    for expected in ["5h：95% → 15%", "7d：25% → 25%", "没有需要测活的 Plus 账号"] {
        assert!(sent[1].1.contains(expected), "{expected}: {}", sent[1].1);
    }
    h.close().await;
}

#[tokio::test]
async fn early_reset_retries_queries_within_its_deadline_then_reports_and_probes_again() {
    let h = Harness::new().await;
    let id = early_reset_fixture(&h, "fixture-early-deadline").await;
    let peer = h
        .seed_account("plus", "fixture-early-deadline-peer", json!({}))
        .await;
    let peer = integer(&peer["id"]).unwrap();
    h.mock.set_account_usage(peer, 502, json!({}));
    h.runtime.monitor.inventory(true).await.unwrap();
    early_wait(&h, |s| {
        early_intent(s, id)["status"] == "recovered"
            && early_intent(s, peer)["last_error_code"] == "http_502"
    })
    .await;
    let detected = h.now();
    let first = h.mock.count("GET", &format!("/{peer}/quota"));
    h.runtime.monitor.tick().await.unwrap();
    assert_eq!(h.mock.count("GET", &format!("/{peer}/quota")), first);
    h.set_now(detected + Duration::seconds(30));
    early_wait(&h, |s| early_intent(s, peer)["wait_failures"] == 2).await;
    assert_eq!(h.mock.count("GET", &format!("/{peer}/quota")), first + 1);
    let probes = h.mock.count("GET", &format!("/{id}/quota"));
    h.set_now(detected + Duration::minutes(30));
    early_wait(&h, |s| early_intent(s, peer)["status"] == "blocked").await;
    // The plan is watched again as soon as the detection is settled.
    early_wait(&h, |_| {
        h.mock.count("GET", &format!("/{id}/quota")) == probes + 1
    })
    .await;
    h.runtime.monitor.deliver().await.unwrap();
    let sent = pushes(&h);
    assert_eq!(sent.len(), 3, "{sent:?}");
    let failed = sent.iter().find(|push| push.0.contains("未完成")).unwrap();
    assert_eq!(failed.0, "提前重置后测活未完成 · Plus");
    assert!(
        failed.1.contains("上游额度服务暂时不可用") && failed.1.contains("30 分钟内未能完成"),
        "{failed:?}"
    );
    assert_eq!(h.mock.count("POST", &format!("/{peer}/test")), 0);
    assert!(sub2ops_server::recovery_events::project(&json!({
        "recovery_intent":early_intent(&h.runtime.monitor.shared_state().unwrap(), peer)
    }))
    .is_null());
    h.close().await;
}

#[tokio::test]
async fn early_reset_asks_again_when_the_account_is_limited_after_the_query() {
    let h = Harness::new().await;
    let id = early_reset_fixture(&h, "fixture-early-relimited").await;
    let gate = Gate::new();
    *h.mock.usage_gate.lock().unwrap() = Some(gate.clone());
    // The worker of the baseline may take another tick to be collected.
    tokio::time::timeout(StdDuration::from_secs(8), async {
        while tokio::time::timeout(StdDuration::from_millis(10), gate.entered.notified())
            .await
            .is_err()
        {
            h.runtime.monitor.tick().await.unwrap();
        }
    })
    .await
    .expect("early reset probe did not start");
    let limited = h.now() + Duration::seconds(1);
    let until = h.now() + Duration::hours(5);
    sqlx::query("UPDATE accounts SET rate_limited_at=$1,rate_limit_reset_at=$2 WHERE id=$3")
        .bind(limited)
        .bind(until)
        .bind(id)
        .execute(&h.runtime.db.pool)
        .await
        .unwrap();
    let mut depleted = default_usage(h.now());
    depleted["five_hour"]["utilization"] = 100.into();
    *h.mock.usage_gate.lock().unwrap() = None;
    h.mock
        .calls
        .lock()
        .unwrap()
        .retain(|call| call.path != "/push");
    gate.release.notify_one();
    h.set_now(h.now() + Duration::seconds(2));
    early_wait(&h, |s| early_intent(s, id)["kind"] == "early_reset").await;
    h.mock.set_usage(200, Some(depleted));
    early_wait(&h, |s| early_intent(s, id)["status"] == "blocked").await;
    assert_eq!(h.mock.count("POST", "/test"), 0);
    assert_eq!(h.mock.count("POST", "/recover-state"), 0);
    assert_eq!(
        parse_datetime(&h.runtime.monitor.row(id).await.unwrap()["rate_limit_reset_at"]),
        Some(until)
    );
    h.runtime.monitor.deliver().await.unwrap();
    let sent = pushes(&h);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent.iter().any(|push| push.1.contains("额度尚未释放")));
    h.close().await;
}

#[tokio::test]
async fn early_reset_keeps_a_limit_that_appears_during_its_test() {
    let h = Harness::new().await;
    let id = early_reset_fixture(&h, "fixture-early-limited-in-test").await;
    let gate = Gate::new();
    *h.mock.test_gate.lock().unwrap() = Some(gate.clone());
    early_wait(&h, |s| early_intent(s, id)["status"] == "testing").await;
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    let until = h.now() + Duration::hours(5);
    sqlx::query("UPDATE accounts SET rate_limited_at=$1,rate_limit_reset_at=$2 WHERE id=$3")
        .bind(h.now() + Duration::seconds(1))
        .bind(until)
        .bind(id)
        .execute(&h.runtime.db.pool)
        .await
        .unwrap();
    let mut depleted = default_usage(h.now());
    depleted["five_hour"]["utilization"] = 100.into();
    h.mock.set_usage(200, Some(depleted));
    h.set_now(h.now() + Duration::seconds(2));
    *h.mock.test_gate.lock().unwrap() = None;
    gate.release.notify_one();
    let state = early_wait(&h, |s| early_intent(s, id)["status"] == "retry").await;
    assert_eq!(early_intent(&state, id)["last_error_code"], "quota_recheck");
    h.set_now(parse_datetime(&early_intent(&state, id)["next_retry_at"]).unwrap());
    early_wait(&h, |s| early_intent(s, id)["status"] == "blocked").await;
    assert_eq!(h.mock.count("POST", "/test"), 1);
    assert_eq!(h.mock.count("POST", "/recover-state"), 0);
    assert_eq!(
        parse_datetime(&h.runtime.monitor.row(id).await.unwrap()["rate_limit_reset_at"]),
        Some(until)
    );
    h.close().await;
}

#[tokio::test]
async fn early_reset_limits_the_queries_that_follow_a_model_test() {
    let h = Harness::new().await;
    let id = early_reset_fixture(&h, "fixture-early-model-wait").await;
    let now = h.now();
    h.runtime
        .monitor
        .store
        .transaction(|state| {
            state["scheduler"][id.to_string()]["recovery_intent"] = json!({
                "kind":"early_reset","status":"retry","waiting_reason":"model_verification_pending",
                "plan_type":"plus","fingerprint":"early_reset:plus:fixture","manual_generation":0,
                "window_keys":["codex_5h","codex_7d"],"attempt_count":0,"model_attempt_count":0,
                "detected_at":datetime(now),"observed_at":datetime(now),"next_retry_at":""
            });
            Ok(())
        })
        .unwrap();
    h.mock.set_account_usage(id, 502, json!({}));
    let state = early_wait(&h, |s| early_intent(s, id)["last_error_code"] == "http_502").await;
    assert_eq!(early_intent(&state, id)["waiting_reason"], "");
    h.set_now(now + Duration::minutes(30));
    early_wait(&h, |s| early_intent(s, id)["status"] == "blocked").await;
    h.close().await;
}

#[tokio::test]
async fn a_renewed_authorization_does_not_reopen_an_early_reset_that_was_reported() {
    let h = Harness::new().await;
    let id = early_reset_fixture(&h, "fixture-early-renewed").await;
    let now = h.now();
    h.runtime
        .monitor
        .store
        .transaction(|state| {
            state["scheduler"][id.to_string()]["recovery_intent"] = json!({
                "kind":"early_reset","status":"auth_failed","plan_type":"plus",
                "fingerprint":"early_reset:plus:fixture","block_signature":"fixture",
                "detected_at":datetime(now - Duration::hours(3))
            });
            Ok(())
        })
        .unwrap();
    let result = h
        .runtime
        .monitor
        .queries
        .query(id, ADMIN_KEY, query_options(Source::Manual, now))
        .await;
    assert_eq!(result["success"], true);
    let state = h.runtime.monitor.shared_state().unwrap();
    assert_eq!(early_intent(&state, id)["status"], "blocked");
    assert_eq!(early_intent(&state, id)["block_signature"], "");
    h.close().await;
}

#[tokio::test]
async fn early_reset_reports_a_test_that_passes_on_its_second_try_once() {
    let h = Harness::new().await;
    let id = early_reset_fixture(&h, "fixture-early-second-try").await;
    h.runtime
        .config
        .oauth
        .transaction(|config| {
            config["connection_test_max_retries"] = 2.into();
            Ok(())
        })
        .unwrap();
    h.mock.set_account_test(
        id,
        "data: {\"type\":\"error\",\"error\":\"fixture failure\"}\n\n",
    );
    let state = early_wait(&h, |s| {
        early_intent(s, id)["connection_attempt_count"] == 1
            && early_intent(s, id)["status"] == "retry"
    })
    .await;
    h.runtime.monitor.deliver().await.unwrap();
    assert_eq!(pushes(&h).len(), 1, "a retry is not an outcome");
    h.mock.test_by_account.lock().unwrap().clear();
    h.set_now(parse_datetime(&early_intent(&state, id)["next_retry_at"]).unwrap());
    early_wait(&h, |s| early_intent(s, id)["status"] == "recovered").await;
    h.runtime.monitor.deliver().await.unwrap();
    let sent = pushes(&h);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[1].0, "提前重置后测活通过 · Plus");
    h.close().await;
}

#[tokio::test]
async fn early_reset_gives_up_on_a_model_test_that_cannot_run_and_watches_the_plan_again() {
    let h = Harness::new().await;
    let id = early_reset_fixture(&h, "fixture-early-model").await;
    // This upstream lists no models, so the model test never starts.
    h.runtime
        .config
        .oauth
        .transaction(|config| {
            config["oauth_recovery_model_account_ids"] = json!([id]);
            Ok(())
        })
        .unwrap();
    let detected = h.now();
    early_wait(&h, |s| early_intent(s, id)["status"] == "retry").await;
    let probes = h.mock.count("GET", "/quota");
    h.set_now(detected + Duration::minutes(29));
    early_wait(&h, |s| early_intent(s, id)["attempt_count"] == 2).await;
    assert_eq!(h.mock.count("GET", "/quota"), probes);
    h.set_now(detected + Duration::minutes(30));
    early_wait(&h, |s| early_intent(s, id)["status"] == "blocked").await;
    early_wait(&h, |_| h.mock.count("GET", "/quota") == probes + 1).await;
    h.runtime.monitor.deliver().await.unwrap();
    let sent = pushes(&h);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent[1].0.contains("未完成"), "{sent:?}");
    h.close().await;
}

#[tokio::test]
async fn early_reset_stays_silent_when_someone_steps_in() {
    let h = Harness::new().await;
    let id = early_reset_fixture(&h, "fixture-early-manual").await;
    h.runtime
        .config
        .oauth
        .transaction(|config| {
            config["connection_test_max_retries"] = 2.into();
            Ok(())
        })
        .unwrap();
    h.mock.set_account_test(
        id,
        "data: {\"type\":\"error\",\"error\":\"fixture failure\"}\n\n",
    );
    let state = early_wait(&h, |s| early_intent(s, id)["status"] == "retry").await;
    let row = h.runtime.monitor.row(id).await.unwrap();
    h.runtime
        .monitor
        .store
        .manual_control(&row, false, h.now(), "manual")
        .unwrap();
    h.set_now(parse_datetime(&early_intent(&state, id)["next_retry_at"]).unwrap());
    for _ in 0..5 {
        h.runtime.monitor.tick().await.unwrap();
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
    h.runtime.monitor.deliver().await.unwrap();
    let sent = pushes(&h);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].0.contains("检测到提前重置"));
    assert_eq!(h.mock.count("POST", "/test"), 1);
    h.close().await;
}

#[tokio::test]
async fn early_reset_pauses_a_rate_limited_plan_for_five_minutes() {
    let h = Harness::new().await;
    let row = h.seed_account("plus", "fixture-early-429", json!({})).await;
    let id = integer(&row["id"]).unwrap();
    early_config(&h, 60).await;
    h.mock.set_account_usage(id, 429, json!({}));
    let start = h.now();
    early_wait(&h, |_| h.mock.count("GET", "/quota") == 1).await;
    tokio::time::sleep(StdDuration::from_millis(30)).await;
    h.set_now(start + Duration::seconds(299));
    for _ in 0..3 {
        h.runtime.monitor.tick().await.unwrap();
        tokio::time::sleep(StdDuration::from_millis(10)).await;
    }
    assert_eq!(h.mock.count("GET", "/quota"), 1);
    h.set_now(start + Duration::seconds(301));
    early_wait(&h, |_| h.mock.count("GET", "/quota") == 2).await;
    h.close().await;
}

#[tokio::test]
async fn active_quota_reads_free_windows_and_tells_the_admin_key_from_the_account() {
    let h = Harness::new().await;
    let row = h
        .seed_account("free", "fixture-free-window", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let query = |at| {
        h.runtime
            .monitor
            .queries
            .query(id, ADMIN_KEY, query_options(Source::Manual, at))
    };
    let reset = h.now() + Duration::days(20);
    h.mock.set_usage_raw(
        200,
        serde_json::to_vec(&json!({"code":0,"message":"success","data":{
            "user_id":"fixture-user","account_id":"fixture-account",
            "email":"fixture@example.invalid","plan_type":"free",
            "rate_limit":{"allowed":false,"limit_reached":true,"primary_window":{
                "used_percent":100,"limit_window_seconds":2_592_000,
                "reset_after_seconds":1_728_000,"reset_at":reset.timestamp()}},
            "credits":{"has_credits":false,"unlimited":false,"balance":null},
            "fetched_at":h.now().timestamp()
        }}))
        .unwrap(),
    );
    let result = query(h.now()).await;
    assert_eq!(result["success"], true);
    assert!(!result.to_string().contains("fixture@example.invalid"));
    assert!(!result.to_string().contains("fixture-user"));
    let windows = quota::usage_windows(&row, h.now(), &result);
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["label"], "30d");
    assert_eq!(windows[0]["used_percent"], 100.0);
    assert_eq!(parse_datetime(&windows[0]["reset_at"]), Some(reset));

    for (status, code, expected) in [
        (401, json!("INVALID_ADMIN_KEY"), "admin_unauthorized"),
        (403, json!("FORBIDDEN"), "admin_unauthorized"),
        (403, json!(403), "http_403"),
        (429, json!(429), "http_429"),
        (502, json!(502), "http_502"),
        (401, json!(401), "http_401"),
    ] {
        *h.mock.usage_error.lock().unwrap() =
            json!({"code":code,"message":"fixture-upstream-detail"});
        h.mock.set_usage(status, None);
        let failed = query(h.now()).await;
        assert_eq!(failed["error_code"], expected);
        assert!(!failed.to_string().contains("fixture-upstream-detail"));
        let paused = &h.runtime.monitor.shared_state().unwrap()["scheduler"][id.to_string()]
            ["quota_query"]["auth_fingerprint"];
        assert_eq!(paused.is_string(), expected == "http_401", "{expected}");
    }

    // A shadow account keeps the other endpoint, which answers a failed refresh
    // with its old numbers.
    let shadow = h
        .seed_account("plus", "fixture-shadow", json!({"parent_account_id":id}))
        .await;
    let shadow = integer(&shadow["id"]).unwrap();
    let mut kept = default_usage(h.now());
    h.mock.set_usage(200, Some(kept.clone()));
    let ask = || {
        h.runtime
            .monitor
            .queries
            .query(shadow, ADMIN_KEY, query_options(Source::Manual, h.now()))
    };
    assert_eq!(ask().await["success"], true);
    kept["error_code"] = "quota_refresh_failed".into();
    h.mock.set_usage(200, Some(kept));
    let failed = ask().await;
    assert_eq!(failed["success"], false);
    assert_eq!(failed["error_code"], "quota_refresh_failed");
    assert_eq!(h.mock.count("GET", &format!("/accounts/{shadow}/usage")), 2);
    assert_eq!(h.mock.count("GET", &format!("/{shadow}/quota")), 0);
    h.close().await;
}

#[tokio::test]
async fn failed_manual_query_explains_itself_and_keeps_the_last_numbers() {
    let h = Harness::new().await;
    let row = h
        .seed_account("plus", "fixture-kept-numbers", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let runtime = h.runtime.0.as_ref().unwrap().clone();
    let payload = manual_usage_payload(&runtime, id).await;
    let shown = runtime
        .usage_action(id, &payload, ADMIN_KEY, None)
        .await
        .unwrap();
    assert_eq!(
        shown["account"]["usage"]["windows"][0]["used_percent"],
        15.0
    );
    h.set_now(h.now() + Duration::minutes(5));
    h.mock.set_usage(429, None);
    let error = runtime
        .usage_action(id, &payload, ADMIN_KEY, None)
        .await
        .unwrap_err();
    assert_eq!(error.detail["code"], "http_429");
    assert_eq!(
        error.detail["message"],
        "查询过于频繁，上游已限流，请稍后重试"
    );
    let kept = h.runtime.account_usage(id, ADMIN_KEY, false).await.unwrap();
    for (index, used) in [(0, 15.0), (1, 25.0)] {
        assert_eq!(kept["windows"][index]["used_percent"], used);
        assert_eq!(kept["windows"][index]["status"], "error");
    }
    drop(runtime);
    h.close().await;
}

#[tokio::test]
async fn early_reset_config_is_independent_and_rejects_invalid_values() {
    let h = Harness::new().await;
    let before = h.runtime.config.snapshot(Some("oauth")).unwrap();
    assert_eq!(before["oauth"]["oauth_early_reset_enabled"], false);
    assert_eq!(before["oauth"]["oauth_early_reset_interval_seconds"], 60);
    for change in [
        json!({"oauth_early_reset_enabled":1}),
        json!({"oauth_early_reset_interval_seconds":1}),
        json!({"oauth_early_reset_interval_seconds":2.5}),
    ] {
        assert_eq!(
            h.runtime
                .config
                .save(
                    "oauth",
                    &change,
                    "fixture-client",
                    before["oauth"]["revision"].as_str()
                )
                .await
                .unwrap_err()
                .status
                .as_u16(),
            422
        );
    }
    let saved=h.runtime.config.save("oauth",&json!({"oauth_early_reset_enabled":true,"oauth_early_reset_interval_seconds":2,"oauth_recovery_monitor_enabled":false}),"fixture-client",before["oauth"]["revision"].as_str()).await.unwrap();
    assert_eq!(saved["oauth_early_reset_interval_seconds"], 2);
    assert_eq!(saved["oauth_recovery_monitor_enabled"], false);
    h.close().await;
}

#[tokio::test]
async fn early_reset_isolates_plans_and_confirms_quota_and_verification_per_account() {
    let h = Harness::new().await;
    // Capacity waits use wall time; keep the fixture quota windows on the same clock.
    h.set_now(Utc::now());
    let mut ids = vec![];
    for suffix in ["representative", "depleted", "failed", "intervened"] {
        let row = h
            .seed_account("plus", &format!("fixture-{suffix}"), json!({}))
            .await;
        let id = integer(&row["id"]).unwrap();
        sqlx::query("UPDATE accounts SET rate_limited_at=$1,rate_limit_reset_at=$2 WHERE id=$3")
            .bind(h.now() - Duration::seconds(1))
            .bind(h.now() + Duration::hours(4))
            .bind(id)
            .execute(&h.runtime.db.pool)
            .await
            .unwrap();
        ids.push(id);
    }
    let pro = h
        .seed_account("pro", "fixture-independent-plan", json!({}))
        .await;
    let pro = integer(&pro["id"]).unwrap();
    let unknown = h
        .seed_account("unrecognized-plan", "fixture-unknown", json!({}))
        .await;
    let unknown = integer(&unknown["id"]).unwrap();
    early_config(&h, 60).await;
    early_baseline(&h, &[ids[0], pro], 100).await;
    h.set_now(h.now() + Duration::seconds(60));
    h.mock.set_usage(200, Some(default_usage(h.now())));
    let mut unchanged = default_usage(h.now());
    unchanged["five_hour"]["utilization"] = 100.into();
    h.mock.set_account_usage(pro, 200, unchanged);
    let mut depleted = default_usage(h.now());
    depleted["seven_day"]["utilization"] = 100.into();
    h.mock.set_account_usage(ids[1], 200, depleted);
    h.mock.set_account_test(
        ids[2],
        "data: {\"type\":\"error\",\"error\":\"fixture failure\"}\n\n",
    );
    h.mock.mark_unschedulable_on_test(ids[3]);
    let state = early_wait(&h, |s| {
        // Three eligible accounts share two test slots. Advance the fixture
        // clock to a real capacity retry instead of waiting with frozen time.
        if let Some(due) = ids
            .iter()
            .filter_map(|id| {
                let intent = &s["scheduler"][id.to_string()]["recovery_intent"];
                (intent["waiting_reason"] == "test_slots")
                    .then(|| parse_datetime(&intent["next_retry_at"]))
                    .flatten()
                    .filter(|due| *due > h.now())
            })
            .min()
        {
            h.set_now(due);
        }
        s["scheduler"][ids[0].to_string()]["recovery_intent"]["status"] == "recovered"
            && s["scheduler"][ids[1].to_string()]["recovery_intent"]["status"] == "blocked"
            && s["scheduler"][ids[2].to_string()]["recovery_intent"]["status"] == "retry_exhausted"
            && s["scheduler"][ids[3].to_string()]["recovery_intent"]["status"] == "retry_exhausted"
    })
    .await;
    assert_eq!(h.mock.count("POST", "/recover-state"), 1);
    assert_eq!(h.mock.count("POST", &format!("/{}/test", ids[1])), 0);
    assert_eq!(h.mock.count("POST", &format!("/{pro}/test")), 0);
    assert_eq!(h.mock.count("GET", &format!("/{unknown}/quota")), 0);
    assert!(state["scheduler"][pro.to_string()]["recovery_intent"].is_null());
    assert!(!h.runtime.monitor.row(ids[0]).await.unwrap()["rate_limit_reset_at"].is_string());
    assert_eq!(
        h.runtime.monitor.row(ids[3]).await.unwrap()["schedulable"],
        false
    );
    assert!(h.mock.unexpected().is_empty());
    h.close().await;
}

#[tokio::test]
async fn early_reset_disable_finishes_dispatched_verification_without_starting_another_batch() {
    let h = Harness::new().await;
    let row = h
        .seed_account("plus", "fixture-disable-inflight", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    early_config(&h, 2).await;
    early_baseline(&h, &[id], 100).await;
    h.set_now(h.now() + Duration::seconds(2));
    h.mock.set_usage(200, Some(default_usage(h.now())));
    let gate = Gate::new();
    *h.mock.test_gate.lock().unwrap() = Some(gate.clone());
    early_wait(&h, |s| {
        s["scheduler"][id.to_string()]["recovery_intent"]["status"] == "testing"
    })
    .await;
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    h.set_now(h.now() + Duration::seconds(10));
    for _ in 0..5 {
        h.runtime.monitor.tick().await.unwrap();
    }
    assert_eq!(
        h.mock.count("GET", "/quota"),
        2,
        "one batch in flight per plan"
    );
    h.runtime
        .config
        .oauth
        .transaction(|c| {
            c["oauth_early_reset_enabled"] = false.into();
            Ok(())
        })
        .unwrap();
    h.runtime.monitor.tick().await.unwrap();
    *h.mock.test_gate.lock().unwrap() = None;
    gate.release.notify_one();
    early_wait(&h, |s| {
        s["scheduler"][id.to_string()]["recovery_intent"]["status"] == "recovered"
    })
    .await;
    assert_eq!(h.mock.count("GET", "/quota"), 2);
    assert_eq!(h.mock.count("POST", "/test"), 1);
    h.close().await;
}

#[tokio::test]
async fn early_reset_replaces_auth_invalid_observer_and_retries_transient_failure_at_the_interval()
{
    let h = Harness::new().await;
    let a = h
        .seed_account("plus", "fixture-auth-invalid", json!({}))
        .await;
    let b = h.seed_account("plus", "fixture-auth-next", json!({})).await;
    let a = integer(&a["id"]).unwrap();
    let b = integer(&b["id"]).unwrap();
    early_config(&h, 60).await;
    h.mock.set_account_usage(a, 500, json!({}));
    early_wait(&h, |s| {
        s["scheduler"][a.to_string()]["quota_query"]["early_reset_last_query_at"]
            == datetime(h.now())
    })
    .await;
    tokio::time::sleep(StdDuration::from_millis(25)).await;
    h.set_now(h.now() + Duration::seconds(59));
    h.runtime.monitor.tick().await.unwrap();
    assert_eq!(h.mock.count("GET", "/quota"), 1);
    h.mock.set_account_usage(a, 401, json!({}));
    h.set_now(h.now() + Duration::seconds(1));
    early_wait(&h, |s| {
        s["scheduler"][a.to_string()]["quota_query"]["auth_fingerprint"].is_string()
    })
    .await;
    early_baseline(&h, &[b], 15).await;
    assert_eq!(h.mock.count("GET", &format!("/{a}/quota")), 2);
    assert_eq!(h.mock.count("GET", &format!("/{b}/quota")), 1);
    assert_eq!(h.mock.count("POST", "/test"), 0);
    h.close().await;
}

#[tokio::test]
async fn early_reset_prefers_depleted_representative_and_defers_a_busy_account() {
    let h = Harness::new().await;
    let a = h
        .seed_account("plus", "fixture-priority-healthy", json!({}))
        .await;
    let b = h
        .seed_account("plus", "fixture-priority-depleted", json!({}))
        .await;
    let a_id = integer(&a["id"]).unwrap();
    let b_id = integer(&b["id"]).unwrap();
    let mut depleted = default_usage(h.now());
    depleted["five_hour"]["utilization"] = 100.into();
    save_cached(
        &h,
        b_id,
        cached_result(&b, h.now() - Duration::seconds(1), depleted),
    )
    .await;
    early_config(&h, 2).await;
    let lease = h.runtime.monitor.lease(&b).unwrap();
    h.runtime.monitor.tick().await.unwrap();
    tokio::time::sleep(StdDuration::from_millis(30)).await;
    assert_eq!(h.mock.count("GET", "/quota"), 0);
    drop(lease);
    h.set_now(h.now() + Duration::seconds(2));
    early_baseline(&h, &[b_id], 100).await;
    assert_eq!(h.mock.count("GET", &format!("/{a_id}/quota")), 0);
    assert_eq!(h.mock.count("GET", &format!("/{b_id}/quota")), 1);
    sqlx::query("UPDATE accounts SET credentials=jsonb_set(credentials,'{plan_type}','\"pro\"') WHERE id=$1")
        .bind(b_id).execute(&h.runtime.db.pool).await.unwrap();
    h.runtime.monitor.inventory(true).await.unwrap();
    h.set_now(h.now() + Duration::seconds(2));
    early_baseline(&h, &[a_id, b_id], 15).await;
    assert_eq!(
        h.mock.count("POST", "/test"),
        0,
        "plan change must establish new baselines"
    );
    sqlx::query("UPDATE accounts SET deleted_at=$1 WHERE id=$2")
        .bind(h.now())
        .bind(b_id)
        .execute(&h.runtime.db.pool)
        .await
        .unwrap();
    h.runtime.monitor.inventory(true).await.unwrap();
    h.set_now(h.now() + Duration::seconds(2));
    early_baseline(&h, &[a_id], 15).await;
    assert_eq!(h.mock.count("GET", &format!("/{b_id}/quota")), 2);
    h.close().await;
}

#[tokio::test]
async fn early_reset_keeps_observation_and_recovers_through_token_renewal() {
    let h = Harness::new().await;
    let row = h
        .seed_account("plus", "fixture-early-renewal", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    h.runtime.monitor.startup().await.unwrap();
    early_config(&h, 60).await;
    early_baseline(&h, &[id], 80).await;
    sqlx::query("UPDATE accounts SET credentials=jsonb_set(credentials,'{access_token}','\"fixture-renewed-before-observation\"'),updated_at=$1 WHERE id=$2")
        .bind(h.now()).bind(id).execute(&h.runtime.db.pool).await.unwrap();
    h.set_now(h.now() + Duration::seconds(60));
    h.mock.set_usage(200, Some(default_usage(h.now())));
    let gate = Gate::new();
    *h.mock.test_gate.lock().unwrap() = Some(gate.clone());
    early_wait(&h, |state| {
        state["scheduler"][id.to_string()]["recovery_intent"]["status"] == "testing"
    })
    .await;
    tokio::time::timeout(StdDuration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    sqlx::query("UPDATE accounts SET credentials=jsonb_set(credentials,'{access_token}','\"fixture-renewed-during-test\"'),updated_at=$1 WHERE id=$2")
        .bind(h.now()).bind(id).execute(&h.runtime.db.pool).await.unwrap();
    gate.release.notify_one();
    let state = early_wait(&h, |state| {
        state["scheduler"][id.to_string()]["recovery_intent"]["status"] == "recovered"
    })
    .await;
    assert_eq!(h.mock.count("POST", "/test"), 1);
    assert_eq!(state["recovery_history"].as_object().unwrap().len(), 1);
    assert!(sub2ops_server::recovery_rules::confirmed(
        &h.runtime.monitor.row(id).await.unwrap()
    ));
    h.close().await;
}

#[tokio::test]
async fn concurrency_tracks_external_replacement_and_keeps_invalid_bytes() {
    let harness = Harness::new().await;
    let config = &harness.runtime.config;
    let path = config.oauth.path();
    std::fs::write(
        path,
        br#"{"oauth_usage_refresh_concurrency":3,"oauth_recovery_test_concurrency":1}"#,
    )
    .unwrap();
    assert_eq!(config.concurrency().unwrap().usage, 3);
    let invalid = br#"{"oauth_usage_refresh_concurrency":null}"#;
    std::fs::write(path, invalid).unwrap();
    assert_eq!(config.concurrency().unwrap_err().status.as_u16(), 503);
    assert_eq!(std::fs::read(path).unwrap(), invalid);
    std::fs::write(path, br#"{"oauth_usage_refresh_concurrency":2}"#).unwrap();
    assert_eq!(config.concurrency().unwrap().usage, 2);
    harness.close().await;
}

#[tokio::test]
async fn oauth_config_save_rejects_external_write_between_revision_read_and_commit() {
    let harness = Harness::new().await;
    let row = harness
        .seed_account("plus", "fixture-config-race-account", json!({}))
        .await;
    let id = integer(&row["id"]).unwrap();
    let initial = harness.runtime.config.snapshot(Some("oauth")).unwrap();
    let stale_revision = initial["oauth"]["revision"].as_str().unwrap().to_owned();

    let mut tx = harness.runtime.db.pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE accounts IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .unwrap();
    let config = harness.runtime.config.clone();
    let save_task = tokio::spawn(async move {
        config
            .save(
                "oauth",
                &json!({"oauth_recovery_connection_account_ids": [id]}),
                "fixture-user",
                Some(&stale_revision),
            )
            .await
    });

    tokio::time::timeout(StdDuration::from_secs(5), async {
        loop {
            let waiting: i64 = sqlx::query_scalar(
                "SELECT count(*)::bigint FROM pg_locks WHERE relation = 'accounts'::regclass AND NOT granted",
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            if waiting == 1 {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("save must pause on eligibility read after checking revision");

    std::fs::write(
        harness.runtime.config.oauth.path(),
        br#"{"oauth_recovery_test_model_id":"fixture-external-model"}"#,
    )
    .unwrap();
    tx.rollback().await.unwrap();

    let err = save_task.await.unwrap().unwrap_err();
    assert_eq!(err.status.as_u16(), 409);
    assert_eq!(
        harness.runtime.config.current().unwrap()["oauth_recovery_test_model_id"],
        "fixture-external-model"
    );
    harness.close().await;
}

#[tokio::test]
async fn quota_refresh_recomputes_parent_lock_when_parent_switches_from_a_to_busy_b() {
    let harness = Harness::new().await;
    let parent_a = harness
        .seed_account("plus", "fixture-parent-a", json!({}))
        .await;
    let parent_b = harness
        .seed_account("plus", "fixture-parent-b", json!({}))
        .await;
    let child = harness
        .seed_account("plus", "fixture-child-c", json!({}))
        .await;
    let id_a = integer(&parent_a["id"]).unwrap();
    let id_b = integer(&parent_b["id"]).unwrap();
    let id_c = integer(&child["id"]).unwrap();
    sqlx::query("UPDATE accounts SET parent_account_id=$1 WHERE id=$2")
        .bind(id_a)
        .bind(id_c)
        .execute(&harness.runtime.db.pool)
        .await
        .unwrap();

    let held_a = harness.runtime.monitor.lease(&parent_a).unwrap();
    let held_b = harness.runtime.monitor.lease(&parent_b).unwrap();
    harness
        .runtime
        .config
        .save(
            "oauth",
            &json!({"oauth_usage_refresh_concurrency": 4}),
            "fixture",
            None,
        )
        .await
        .unwrap();

    let started = harness
        .runtime
        .0
        .as_ref()
        .unwrap()
        .start_quota_refresh(ADMIN_KEY)
        .await
        .unwrap();
    assert_eq!(started["total"], 3);

    tokio::time::timeout(StdDuration::from_secs(5), async {
        loop {
            let progress = harness.runtime.quota_progress();
            let all_queued = progress["items"].as_array().is_some_and(|items| {
                items.len() == 3 && items.iter().all(|item| item["status"] == "queued")
            });
            if all_queued {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("all three items must queue behind held A and B locks");

    sqlx::query("UPDATE accounts SET parent_account_id=$1 WHERE id=$2")
        .bind(id_b)
        .bind(id_c)
        .execute(&harness.runtime.db.pool)
        .await
        .unwrap();

    drop(held_a);
    tokio::time::timeout(StdDuration::from_secs(5), async {
        loop {
            let progress = harness.runtime.quota_progress();
            let items = progress["items"].as_array().unwrap();
            let a_done = items
                .iter()
                .any(|item| item["account_id"] == id_a && item["status"] == "success");
            if a_done {
                break;
            }
            tokio::time::sleep(StdDuration::from_millis(10)).await;
        }
    })
    .await
    .expect("parent A should finish once its lock is released");

    tokio::time::sleep(StdDuration::from_millis(150)).await;
    let mid_progress = harness.runtime.quota_progress();
    for item in mid_progress["items"].as_array().unwrap() {
        if item["account_id"] == id_c || item["account_id"] == id_b {
            assert_eq!(
                item["status"], "queued",
                "child C and parent B must remain queued while B is busy: {mid_progress}"
            );
        }
    }
    assert_eq!(
        harness.mock.count("GET", "/quota"),
        1,
        "child C must not query upstream while new parent B is still locked"
    );

    drop(held_b);
    let completed = wait_for_quota_batch_completion(&harness).await;
    assert_eq!(completed["completed"], 3);
    assert!(completed["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["status"] == "success"));
    assert_eq!(harness.mock.count("GET", "/quota"), 2);
    assert_eq!(
        harness
            .mock
            .count("GET", &format!("/accounts/{id_c}/usage")),
        1
    );
    harness.close().await;
}
