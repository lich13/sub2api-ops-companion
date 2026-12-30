use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
#[cfg(mobile)]
use tauri::{Emitter, WindowEvent};
use tauri::{Manager, State};
#[cfg(desktop)]
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_opener::OpenerExt;
use tokio::sync::{oneshot, watch, Mutex, MutexGuard, Notify};

mod api_http;
mod credentials;
#[cfg(test)]
mod fixture;
#[cfg(any(mobile, test))]
mod updater;
use api_http::{
    http_detailed, http_detailed_raw, http_snapshot, HttpFailure, ReadLimits, RequestSpec,
    SnapshotFetch, SnapshotLimits,
};

pub(crate) const RELEASES: &str = "https://github.com/lich13/sub2api-ops-companion/releases";

#[cfg(target_os = "macos")]
mod macos_bridge;
#[cfg(target_os = "macos")]
mod record_activity;

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
struct SavedConnection {
    name: String,
    base_url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    base_url: String,
    connections: Vec<SavedConnection>,
    launch_at_login: bool,
    pinned: bool,
    record_columns: Option<Vec<String>>,
    model_test_concurrency: Option<u8>,
    model_test_preferences: std::collections::BTreeMap<String, ModelTestPreference>,
}

/// The one detection engine there is.
const DETECTION_ENGINE: &str = "lm_detector";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ModelTestPreference {
    /// Written for the sake of earlier builds, always as `DETECTION_ENGINE`:
    /// they cannot parse a preference file without it, and lose the saved
    /// connections along with it.
    #[serde(default)]
    engine: String,
    sample_count: u8,
}

/// A selection saved by an earlier build may still name the engine since
/// removed, and one from the interface names none.
fn normalize_model_test_preferences(
    selections: &mut std::collections::BTreeMap<String, ModelTestPreference>,
) {
    for selection in selections.values_mut() {
        selection.engine = DETECTION_ENGINE.into();
    }
}

fn normalize_record_columns(columns: Vec<String>) -> Vec<String> {
    sub2ops_protocol::dto::RECORD_COLUMNS
        .iter()
        .filter(|c| columns.iter().any(|v| v == **c))
        .map(|c| c.to_string())
        .collect()
}

#[derive(Clone, Serialize, Default)]
struct ViewState {
    platform: &'static str,
    foreground: bool,
    initializing: bool,
    connection_revision: u64,
    snapshot_revision: u64,
    connected: bool,
    online: bool,
    key_quota_fast_read: bool,
    operation_long_poll: bool,
    settlement: bool,
    error: String,
    upstream_connection: Option<Value>,
    snapshot: Option<Arc<Box<serde_json::value::RawValue>>>,
    #[serde(skip)]
    pending_observed_at: Option<String>,
    #[serde(skip)]
    snapshot_observed_at: Option<String>,
    #[serde(skip)]
    capabilities_loaded: bool,
    /// Snapshot reads that failed since the last one that did not.
    #[serde(skip)]
    failures: u32,
    preferences: Preferences,
}

impl ViewState {
    /// Forgets everything read from the previous instance.
    fn switch(&mut self, connection_revision: u64, connected: bool) {
        *self = Self {
            platform: self.platform,
            foreground: self.foreground,
            initializing: self.initializing,
            preferences: std::mem::take(&mut self.preferences),
            connection_revision,
            connected,
            ..Default::default()
        };
    }

    /// The server answered. It may have been replaced while it did not, so its
    /// capabilities are read again after any failure.
    fn reached(&mut self) {
        if self.failures > 0 {
            self.failures = 0;
            self.capabilities_loaded = false;
        }
        self.online = true;
        self.error.clear();
        self.upstream_connection = None;
    }

    pub(crate) fn flush_observed_at(&mut self) {
        let Some(obs) = self.pending_observed_at.take() else {
            return;
        };
        self.snapshot_observed_at = Some(obs.clone());
        if let Some(existing) = self.snapshot.as_deref() {
            if let Some(updated) = update_raw_observed_at(existing, &obs) {
                self.snapshot = Some(updated);
            }
        }
    }

    #[cfg(any(target_os = "macos", mobile, test))]
    pub(crate) fn current_observed_at(&self) -> Option<String> {
        self.pending_observed_at
            .clone()
            .or_else(|| self.snapshot_observed_at.clone())
            .or_else(|| {
                self.snapshot
                    .as_deref()
                    .and_then(|raw| extract_raw_observed_at(raw))
            })
    }
}

/// The connection attempt in flight, if any. Only the newest ticket may write.
#[derive(Default)]
struct Attempt {
    ticket: u64,
    base_url: Option<String>,
}

struct Runtime {
    /// Numbered, so that a failure can name the one it happened on.
    client: std::sync::Mutex<(u64, reqwest::Client)>,
    new_client: fn() -> reqwest::Result<reqwest::Client>,
    snapshot_limits: SnapshotLimits,
    read_limits: ReadLimits,
    view: Mutex<ViewState>,
    key: Mutex<Option<String>>,
    snapshot_etag: Mutex<Option<String>>,
    attempt: std::sync::Mutex<Attempt>,
    /// Held while the address, key and generation are read or changed together,
    /// never across a request. Taken before `saving`, which comes before `view`.
    network: Mutex<()>,
    /// Held from reading the preferences until the changed ones are shown.
    saving: Mutex<()>,
    generation: AtomicU64,
    wake: Notify,
    /// Everyone who waits for the result of a refresh. The polling answers them,
    /// or whoever ends the connection.
    waiting: std::sync::Mutex<Vec<oneshot::Sender<Result<(), HttpFailure>>>>,
    /// Somebody joined `waiting`.
    asked: Notify,
    path: PathBuf,
    foreground: AtomicBool,
    read_epoch: watch::Sender<u64>,
    #[cfg(target_os = "macos")]
    record_activity: record_activity::RecordActivity,
}

impl Runtime {
    fn client(&self) -> (u64, reqwest::Client) {
        self.client
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Replaces the client that a request broke off on, unless another failure
    /// already has. Requests in flight stay on the client they started with.
    fn renew_client(&self, used: u64) {
        let mut client = self.client.lock().unwrap_or_else(|e| e.into_inner());
        if client.0 == used {
            if let Ok(next) = (self.new_client)() {
                *client = (used + 1, next);
            }
        }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, Vec<oneshot::Sender<Result<(), HttpFailure>>>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn awaited(&self) -> bool {
        self.waiting().iter().any(|waiting| !waiting.is_closed())
    }

    fn answer(&self, result: &Result<(), HttpFailure>) {
        for waiting in std::mem::take(&mut *self.waiting()) {
            let _ = waiting.send(result.clone());
        }
    }

    /// Needs `network`.
    fn next_connection(&self, view: &mut ViewState, connected: bool) {
        view.switch(
            self.generation.fetch_add(1, Ordering::SeqCst) + 1,
            connected,
        );
        self.answer(&Err(HttpFailure::new(
            "connection_changed",
            "连接已切换，旧操作结果已忽略",
        )));
    }

    fn attempt(&self) -> std::sync::MutexGuard<'_, Attempt> {
        self.attempt.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes over from any attempt in flight; `None` only ends it.
    fn next_attempt(&self, base_url: Option<String>) -> u64 {
        let mut attempt = self.attempt();
        attempt.ticket += 1;
        attempt.base_url = base_url;
        attempt.ticket
    }
}

fn normalize_base(raw: &str) -> Result<String, String> {
    let mut url = url::Url::parse(raw.trim()).map_err(|_| "请输入完整的服务地址")?;
    let local = url.host_str().is_some_and(|h| {
        h == "localhost"
            || h == "[::1]"
            || h.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if (url.scheme() != "https" && !(url.scheme() == "http" && local))
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("服务必须使用 HTTPS；HTTP 仅允许本机。地址不能包含凭据或查询参数。".into());
    }
    let path = url.path().trim_end_matches('/').to_string();
    url.set_path(&path);
    Ok(url.as_str().trim_end_matches('/').to_string())
}

fn default_connection_name(base_url: &str) -> String {
    url::Url::parse(base_url)
        .ok()
        .and_then(|u| match (u.host_str(), u.port()) {
            (Some(host), Some(port)) => Some(format!("{host}:{port}")),
            (Some(host), None) => Some(host.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| base_url.to_string())
}

fn normalize_connection_name(name: Option<&str>, base_url: &str) -> String {
    let trimmed = name
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(64)
        .collect::<String>();
    if trimmed.is_empty() {
        default_connection_name(base_url)
    } else {
        trimmed
    }
}

fn upsert_connection(prefs: &mut Preferences, base_url: &str, name: Option<&str>) {
    if let Some(existing) = prefs
        .connections
        .iter_mut()
        .find(|c| c.base_url == base_url)
    {
        if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
            existing.name = normalize_connection_name(Some(n), base_url);
        } else if existing.name.trim().is_empty() {
            existing.name = default_connection_name(base_url);
        }
        return;
    }
    if prefs.connections.len() >= 50 {
        return;
    }
    prefs.connections.push(SavedConnection {
        name: normalize_connection_name(name, base_url),
        base_url: base_url.to_string(),
    });
}

fn normalize_preferences(mut prefs: Preferences) -> Preferences {
    let mut deduped: Vec<SavedConnection> = Vec::new();
    for item in prefs.connections.drain(..) {
        if let Ok(normalized) = normalize_base(&item.base_url) {
            if let Some(existing) = deduped.iter_mut().find(|c| c.base_url == normalized) {
                if !item.name.trim().is_empty() {
                    existing.name = normalize_connection_name(Some(&item.name), &normalized);
                }
            } else if deduped.len() < 50 {
                deduped.push(SavedConnection {
                    name: normalize_connection_name(Some(&item.name), &normalized),
                    base_url: normalized,
                });
            }
        }
    }
    prefs.connections = deduped;
    normalize_model_test_preferences(&mut prefs.model_test_preferences);
    if !prefs.base_url.trim().is_empty() {
        if let Ok(normalized) = normalize_base(&prefs.base_url) {
            prefs.base_url = normalized.clone();
            upsert_connection(&mut prefs, &normalized, None);
        }
    }
    prefs
}

#[derive(Debug)]
pub(crate) enum AtomicWriteError {
    BeforeRename(#[allow(dead_code)] std::io::Error),
    AfterRename(#[allow(dead_code)] std::io::Error),
}

pub(crate) fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), AtomicWriteError> {
    use std::io::Write;
    let parent = path.parent().ok_or_else(|| {
        AtomicWriteError::BeforeRename(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid parent",
        ))
    })?;
    std::fs::create_dir_all(parent).map_err(AtomicWriteError::BeforeRename)?;
    static NEXT_TMP: AtomicU64 = AtomicU64::new(1);
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("sub2ops");
    let pid = std::process::id();
    let (temp, mut file) = loop {
        let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{stem}.tmp-{pid}-{seq}"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(file) => break (candidate, file),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(AtomicWriteError::BeforeRename(err)),
        }
    };
    let pre_rename = (|| -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)?;
        Ok(())
    })();
    if let Err(err) = pre_rename {
        let _ = std::fs::remove_file(&temp);
        return Err(AtomicWriteError::BeforeRename(err));
    }
    std::fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(AtomicWriteError::AfterRename)
}

fn save_preferences(path: &Path, value: &Preferences) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|_| "设置格式无效".to_string())?;
    write_private_atomic(path, &bytes).map_err(|_| "无法保存设置".to_string())
}

/// The only way to change the preferences: the latest ones are changed and saved
/// before anybody sees them, and nobody else changes them meanwhile. The view
/// comes back locked, for whatever else has to appear together with them.
async fn update_preferences<'a>(
    state: &'a Runtime,
    change: impl FnOnce(&mut Preferences) -> Result<(), HttpFailure>,
) -> Result<MutexGuard<'a, ViewState>, HttpFailure> {
    let _saving = state.saving.lock().await;
    let mut prefs = state.view.lock().await.preferences.clone();
    change(&mut prefs)?;
    let (path, saved) = (state.path.clone(), prefs.clone());
    tauri::async_runtime::spawn_blocking(move || save_preferences(&path, &saved))
        .await
        .map_err(|_| "无法保存设置")??;
    let mut view = state.view.lock().await;
    view.preferences = prefs;
    Ok(view)
}

/// The saved preferences, and what to tell the user when they were unreadable.
/// The next save would replace such a file, so it is moved aside first.
fn load_preferences(path: &Path) -> (Preferences, String) {
    let parsed = match std::fs::read(path) {
        Ok(data) => serde_json::from_slice(&data).ok(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Preferences::default()),
        Err(_) => None,
    };
    if let Some(prefs) = parsed {
        return (normalize_preferences(prefs), String::new());
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let kept = format!("preferences.damaged-{stamp}.json");
    let error = match std::fs::rename(path, path.with_file_name(&kept)) {
        Ok(()) => format!("设置文件无法读取，已恢复默认设置；原文件保留为 {kept}"),
        Err(_) => "设置文件无法读取，已恢复默认设置；原文件未能另存".into(),
    };
    (Preferences::default(), error)
}

/// Names the content of a snapshot; 0 means there is none. Kept within 53 bits,
/// which JavaScript can represent. A server without ETags gets a new one each time.
fn next_snapshot_revision(etag: Option<&str>, previous: u64) -> u64 {
    match etag {
        Some(tag) => {
            let mut hasher = DefaultHasher::new();
            tag.hash(&mut hasher);
            (hasher.finish() >> 11).max(1)
        }
        None => previous + 1,
    }
}

/// `observed_at` goes first, where `update_raw_observed_at` replaces it.
fn encode_snapshot(
    mut data: Value,
) -> Option<(Option<String>, Arc<Box<serde_json::value::RawValue>>)> {
    #[derive(Serialize)]
    struct Observed<'a> {
        #[serde(skip_serializing_if = "Option::is_none")]
        observed_at: Option<&'a str>,
        #[serde(flatten)]
        content: &'a Value,
    }
    let observed_at = match data.as_object_mut()?.remove("observed_at") {
        Some(Value::String(stamp)) => Some(stamp),
        _ => None,
    };
    let text = serde_json::to_string(&Observed {
        observed_at: observed_at.as_deref(),
        content: &data,
    })
    .ok()?;
    // `to_raw_value` would parse the whole text again.
    // SAFETY: The serializer wrote one JSON value without surrounding whitespace.
    let raw = unsafe { serde_json::value::RawValue::from_string_unchecked(text) };
    Some((observed_at, Arc::new(raw)))
}

#[cfg(any(target_os = "macos", mobile, test))]
fn extract_raw_observed_at(raw: &serde_json::value::RawValue) -> Option<String> {
    let rest = raw.get().strip_prefix("{\"observed_at\":")?;
    let mut de = serde_json::Deserializer::from_str(rest);
    String::deserialize(&mut de).ok()
}

fn update_raw_observed_at(
    raw: &serde_json::value::RawValue,
    next_obs: &str,
) -> Option<Arc<Box<serde_json::value::RawValue>>> {
    let text = raw.get();
    let rest = text.strip_prefix("{\"observed_at\":\"")?;
    let mut escaped = false;
    let mut end_quote = None;
    for (idx, b) in rest.bytes().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        if b == b'\\' {
            escaped = true;
        } else if b == b'"' {
            end_quote = Some(idx);
            break;
        }
    }
    let suffix = &rest[end_quote? + 1..];
    let updated = format!(
        "{{\"observed_at\":{}{}",
        serde_json::to_string(next_obs).ok()?,
        suffix
    );
    serde_json::value::RawValue::from_string(updated)
        .ok()
        .map(Arc::new)
}

#[cfg(any(mobile, test))]
#[derive(Clone, Debug, PartialEq)]
struct BroadcastStamp {
    foreground: bool,
    initializing: bool,
    connection_revision: u64,
    snapshot_revision: u64,
    connected: bool,
    online: bool,
    key_quota_fast_read: bool,
    operation_long_poll: bool,
    settlement: bool,
    error: String,
    upstream_connection: Option<Value>,
    preferences: Preferences,
}

#[cfg(any(mobile, test))]
impl BroadcastStamp {
    fn from_view(view: &ViewState) -> Self {
        Self {
            foreground: view.foreground,
            initializing: view.initializing,
            connection_revision: view.connection_revision,
            snapshot_revision: view.snapshot_revision,
            connected: view.connected,
            online: view.online,
            key_quota_fast_read: view.key_quota_fast_read,
            operation_long_poll: view.operation_long_poll,
            settlement: view.settlement,
            error: view.error.clone(),
            upstream_connection: view.upstream_connection.clone(),
            preferences: view.preferences.clone(),
        }
    }
}

#[cfg(any(mobile, test))]
fn should_emit_webview_state(last: &mut Option<BroadcastStamp>, view: &ViewState) -> bool {
    let next = BroadcastStamp::from_view(view);
    if last.as_ref() == Some(&next) {
        return false;
    }
    *last = Some(next);
    true
}

#[cfg(mobile)]
static LAST_WEBVIEW_STAMP: std::sync::Mutex<Option<BroadcastStamp>> = std::sync::Mutex::new(None);

fn publish(_app: &tauri::AppHandle, value: &mut ViewState) {
    // Android's window visibility getter always returns false. Its suspended /
    // resumed events already control polling and carry foreground in ViewState.
    #[cfg(mobile)]
    {
        let emit_full = {
            let mut last = LAST_WEBVIEW_STAMP.lock().unwrap_or_else(|e| e.into_inner());
            should_emit_webview_state(&mut last, value)
        };
        if emit_full {
            value.flush_observed_at();
            let _ = _app.emit("ops-state", &*value);
        } else if let Some(obs) = value.current_observed_at() {
            let _ = _app.emit("ops-observed", obs);
        }
    }
    #[cfg(target_os = "macos")]
    macos_bridge::publish_state(value);
}

fn publish_observed(_app: &tauri::AppHandle, _observed_at: &str) {
    #[cfg(mobile)]
    let _ = _app.emit("ops-observed", _observed_at);
    #[cfg(target_os = "macos")]
    macos_bridge::publish_observed_at(_observed_at);
}

fn apply_snapshot(view: &mut ViewState, data: Value, etag: Option<&str>) {
    let Some((observed_at, raw)) = encode_snapshot(data) else {
        apply_failure(view, HttpFailure::new("json", "快照序列化失败"));
        return;
    };
    view.snapshot_revision = next_snapshot_revision(etag, view.snapshot_revision);
    view.snapshot = Some(raw);
    view.pending_observed_at = None;
    view.snapshot_observed_at = observed_at;
    view.reached();
}

/// One interrupted read is only counted: everything stays as it was until the
/// next one fails too. Anything the server did answer shows at once.
fn apply_failure(view: &mut ViewState, error: HttpFailure) {
    view.failures = view.failures.saturating_add(1);
    if view.online && view.failures == 1 && error.interrupted() {
        return;
    }
    view.online = false;
    view.error = error.failure.message;
    view.upstream_connection = error.connection;
}

/// Backs off while reads keep failing. Hidden, the app polls slowly anyway.
fn poll_interval(visible: bool, failures: u32) -> Duration {
    Duration::from_secs(match (visible, failures) {
        (false, _) => 15,
        (true, 0 | 1) => 2,
        (true, 2) => 4,
        (true, 3) => 8,
        (true, _) => 15,
    })
}

fn apply_capabilities(view: &mut ViewState, data: &Value) {
    view.key_quota_fast_read = data
        .get("key_quota_fast_read")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    view.operation_long_poll = data
        .get("operation_long_poll")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    view.settlement = data
        .get("settlement")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    view.capabilities_loaded = true;
}

/// The only reader of snapshots once connected. In the background it rests.
async fn poll_with(
    state: &Runtime,
    visible: impl Fn() -> bool,
    publish: impl Fn(&mut ViewState, Option<&str>),
) {
    loop {
        let foreground = state.foreground.load(Ordering::SeqCst);
        refresh_with(state, &publish).await;
        if state.awaited() {
            continue;
        }
        let interval = poll_interval(visible(), state.view.lock().await.failures);
        tokio::select! {
            _ = tokio::time::sleep(interval), if foreground => {}
            _ = state.wake.notified() => {}
            _ = state.asked.notified() => {}
        }
    }
}

/// `publish` also gets the new time when nothing else has changed. Leaves those
/// waiting to the next read if this one says nothing about their connection.
async fn refresh_with(state: &Runtime, publish: impl FnOnce(&mut ViewState, Option<&str>)) {
    if !state.foreground.load(Ordering::SeqCst) {
        state.answer(&Err(HttpFailure::background()));
        return;
    }
    let (base, key, generation, etag, need_capabilities, awaited) = {
        let _connection = state.network.lock().await;
        let view = state.view.lock().await;
        let cached_etag = if view.snapshot.is_some() {
            state.snapshot_etag.lock().await.clone()
        } else {
            None
        };
        (
            view.preferences.base_url.clone(),
            state.key.lock().await.clone(),
            state.generation.load(Ordering::SeqCst),
            cached_etag,
            !view.capabilities_loaded && view.failures == 0,
            state.awaited(),
        )
    };
    let Some(key) = key.filter(|_| !base.is_empty()) else {
        state.answer(&Err(HttpFailure::new("missing_credentials", "尚未连接")));
        return;
    };
    let (used, client) = state.client();
    let log_path = state.path.with_file_name("network-diagnostics.log");
    let snapshot = active_read(
        state,
        http_snapshot(
            &client,
            &base,
            &key,
            etag.as_deref(),
            state.snapshot_limits,
            &log_path,
        ),
    );
    let read = async {
        if need_capabilities {
            let (result, capabilities) = tokio::join!(
                snapshot,
                active_read(
                    state,
                    http_detailed(
                        &client,
                        &base,
                        &key,
                        "GET",
                        "/capabilities",
                        None,
                        &log_path
                    ),
                ),
            );
            (result, capabilities.ok())
        } else {
            (snapshot.await, None)
        }
    };
    // Someone who asks for a refresh does not have to sit out a read that is stuck
    // or for a connection that has ended. One that others wait for already is new
    // enough to be shared.
    let overtaken = async {
        let started = std::time::Instant::now();
        loop {
            state.asked.notified().await;
            if generation != state.generation.load(Ordering::SeqCst)
                || !awaited && started.elapsed() >= state.read_limits.stale
            {
                break;
            }
        }
    };
    let (result, capabilities) = tokio::select! {
        biased;
        read = read => read,
        () = overtaken => {
            if generation == state.generation.load(Ordering::SeqCst) {
                state.renew_client(used);
            }
            return;
        }
    };
    let _connection = state.network.lock().await;
    if generation != state.generation.load(Ordering::SeqCst) {
        return;
    }
    if !state.foreground.load(Ordering::SeqCst)
        || matches!(&result, Err(error) if error.code == "background")
    {
        state.answer(&Err(HttpFailure::background()));
        return;
    }
    let mut view = state.view.lock().await;
    let flags = |view: &ViewState| {
        (
            view.key_quota_fast_read,
            view.operation_long_poll,
            view.settlement,
        )
    };
    let previous_flags = flags(&view);
    if let Some(data) = capabilities {
        apply_capabilities(&mut view, &data);
    }
    let capabilities_changed = previous_flags != flags(&view);
    let outcome = match result {
        Ok(SnapshotFetch::NotModified {
            etag: next_etag,
            observed_at,
        }) => {
            if let Some(tag) = next_etag {
                *state.snapshot_etag.lock().await = Some(tag);
            }
            let was_healthy =
                view.online && view.error.is_empty() && view.upstream_connection.is_none();
            view.reached();
            if view.snapshot.is_some() && observed_at.is_some() {
                view.pending_observed_at.clone_from(&observed_at);
                view.snapshot_observed_at.clone_from(&observed_at);
            }
            if !was_healthy || capabilities_changed {
                publish(&mut view, None);
            } else if observed_at.is_some() {
                publish(&mut view, observed_at.as_deref());
            }
            Ok(())
        }
        Ok(SnapshotFetch::Full {
            data,
            etag: next_etag,
        }) => {
            apply_snapshot(&mut view, data, next_etag.as_deref());
            *state.snapshot_etag.lock().await = next_etag;
            publish(&mut view, None);
            Ok(())
        }
        Err(error) => {
            if error.interrupted() {
                // PING takes longer to give up a dead HTTP/2 connection than the
                // next read is away, and that read must not end up on it again.
                state.renew_client(used);
            }
            apply_failure(&mut view, error.clone());
            if !view.online || capabilities_changed {
                publish(&mut view, None);
            }
            Err(error)
        }
    };
    // Those who came while a read was breaking off get one on a new connection.
    if awaited || !matches!(&outcome, Err(error) if error.interrupted()) {
        state.answer(&outcome);
    }
}

async fn active_read<T>(
    state: &Runtime,
    request: impl std::future::Future<Output = Result<T, HttpFailure>>,
) -> Result<T, HttpFailure> {
    let mut changed = state.read_epoch.subscribe();
    if !state.foreground.load(Ordering::SeqCst) {
        return Err(HttpFailure::background());
    }
    tokio::select! {
        biased;
        _ = changed.changed() => Err(HttpFailure::background()),
        result = request => result,
    }
}

#[cfg(target_os = "macos")]
fn sync_record_activity_with(app: &tauri::AppHandle, state: &Arc<Runtime>) -> bool {
    // A key window can outlive application activation on macOS. Use AppKit's
    // application state, while preserving background snapshots for the tray.
    let active = record_activity::application_active();
    if state.record_activity.set_active(active) {
        if active {
            state.wake.notify_one();
        }
        let state = state.clone();
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let mut view = state.view.lock().await;
            view.foreground = state.record_activity.active();
            publish(&app, &mut view);
        });
    }
    active
}

#[cfg_attr(mobile, tauri::command)]
async fn get_state(state: State<'_, Arc<Runtime>>) -> Result<ViewState, HttpFailure> {
    let mut view = state.view.lock().await;
    view.flush_observed_at();
    Ok(view.clone())
}

#[cfg_attr(mobile, tauri::command)]
async fn connect(
    app: tauri::AppHandle,
    state: State<'_, Arc<Runtime>>,
    base_url: String,
    api_key: String,
    name: Option<String>,
) -> Result<(), HttpFailure> {
    let base = normalize_base(&base_url)?;
    let trimmed = api_key.trim();
    if trimmed.len() > 4096 {
        return Err(HttpFailure::new(
            "missing_credentials",
            "请输入已有的管理员 API Key",
        ));
    }
    let ticket = {
        let _connection = state.network.lock().await;
        state.next_attempt(Some(base.clone()))
    };
    let result = async {
        let (key, store) = if trimmed.is_empty() {
            let saved = credentials::read(app.clone(), base.clone())
                .await?
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    HttpFailure::new(
                        "missing_credentials",
                        "未找到已保存的管理员 API Key，请重新输入",
                    )
                })?;
            (saved, None)
        } else {
            let store = credentials::write(app.clone(), base.clone(), trimmed.to_owned());
            (trimmed.to_owned(), Some(store))
        };
        connect_with(&state, ticket, &base, key, name.as_deref(), store, |view| {
            #[cfg(target_os = "macos")]
            macos_bridge::publish_tooltip(view);
            publish(&app, view);
        })
        .await
    }
    .await;
    let mut attempt = state.attempt();
    if attempt.ticket == ticket {
        attempt.base_url = None;
    }
    result
}

/// Reads the new instance before anything changes, so that until then, and if it
/// fails, the old one keeps working. `store` saves a newly entered key.
async fn connect_with(
    state: &Runtime,
    ticket: u64,
    base: &str,
    key: String,
    name: Option<&str>,
    store: Option<impl std::future::Future<Output = Result<(), String>>>,
    publish: impl FnOnce(&mut ViewState),
) -> Result<(), HttpFailure> {
    let (_, client) = state.client();
    let log_path = state.path.with_file_name("network-diagnostics.log");
    let spec = RequestSpec {
        method: "GET",
        path: "/capabilities",
        ..Default::default()
    };
    let generation = state.generation.load(Ordering::SeqCst);
    let (capabilities, snapshot) = tokio::join!(
        active_read(
            state,
            send_request(state, generation, base, &key, spec, &log_path),
        ),
        active_read(
            state,
            http_snapshot(&client, base, &key, None, state.snapshot_limits, &log_path),
        ),
    );
    let capabilities: Value = serde_json::from_str(&capabilities?)
        .map_err(|_| HttpFailure::new("json", "响应 JSON 无效"))?;
    // Whatever ends an attempt needs this lock too: a ticket that is current here
    // stays so until the new instance is in place.
    let _connection = state.network.lock().await;
    if state.attempt().ticket != ticket {
        return Err(HttpFailure::new("connection_changed", "本次连接已取消"));
    }
    if let Some(store) = store {
        store.await?;
    }
    let mut view = update_preferences(state, |prefs| {
        prefs.base_url = base.to_owned();
        upsert_connection(prefs, base, name);
        Ok(())
    })
    .await?;
    state.next_connection(&mut view, true);
    apply_capabilities(&mut view, &capabilities);
    let mut etag = None;
    match snapshot {
        Ok(SnapshotFetch::Full { data, etag: next }) => {
            apply_snapshot(&mut view, data, next.as_deref());
            etag = next;
        }
        Ok(SnapshotFetch::NotModified { .. }) => {
            apply_failure(&mut view, HttpFailure::new("http", "快照响应异常"));
        }
        // The first poll in the foreground reads it.
        Err(error) if error.code == "background" => {}
        Err(error) => apply_failure(&mut view, error),
    }
    if !view.online && view.upstream_connection.is_none() {
        view.upstream_connection = capabilities.get("upstream_connection").cloned();
    }
    *state.snapshot_etag.lock().await = etag;
    *state.key.lock().await = Some(key);
    publish(&mut view);
    Ok(())
}

#[cfg_attr(mobile, tauri::command)]
async fn save_connection_profile(
    app: tauri::AppHandle,
    state: State<'_, Arc<Runtime>>,
    base_url: String,
    name: String,
) -> Result<(), HttpFailure> {
    let target = normalize_base(&base_url)?;
    let mut view = update_preferences(&state, |prefs| {
        if !prefs.connections.iter().any(|item| item.base_url == target) && prefs.base_url != target
        {
            return Err("未找到要更新的实例配置".into());
        }
        upsert_connection(prefs, &target, Some(&name));
        Ok(())
    })
    .await?;
    publish(&app, &mut view);
    Ok(())
}

async fn remove_connection_with<F, Fut>(
    state: &Runtime,
    base_url: &str,
    delete_credential: F,
) -> Result<Preferences, HttpFailure>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let target = normalize_base(base_url)?;
    // Neither the connection nor the attempt in flight changes under this lock.
    let _connection = state.network.lock().await;
    {
        let view = state.view.lock().await;
        if !view
            .preferences
            .connections
            .iter()
            .any(|item| item.base_url == target)
        {
            return Err("未找到要删除的实例配置".into());
        }
        if (view.connected && view.preferences.base_url == target)
            || state.attempt().base_url.as_deref() == Some(target.as_str())
        {
            return Err("当前实例正在连接或使用中，请先切换到其他实例或断开连接后再删除".into());
        }
    }
    delete_credential(target.clone()).await?;
    let view = update_preferences(state, |prefs| {
        prefs.connections.retain(|item| item.base_url != target);
        if prefs.base_url == target {
            prefs.base_url.clear();
        }
        Ok(())
    })
    .await?;
    Ok(view.preferences.clone())
}

#[cfg_attr(mobile, tauri::command)]
async fn remove_connection(
    app: tauri::AppHandle,
    state: State<'_, Arc<Runtime>>,
    base_url: String,
) -> Result<(), HttpFailure> {
    remove_connection_with(&state, &base_url, |target| {
        credentials::delete(app.clone(), target)
    })
    .await?;
    let mut view = state.view.lock().await;
    publish(&app, &mut view);
    Ok(())
}

#[cfg_attr(mobile, tauri::command)]
async fn disconnect(
    app: tauri::AppHandle,
    state: State<'_, Arc<Runtime>>,
) -> Result<(), HttpFailure> {
    disconnect_with(
        &state,
        |target| credentials::delete(app.clone(), target),
        |view| {
            #[cfg(target_os = "macos")]
            macos_bridge::publish_tooltip(view);
            publish(&app, view);
        },
    )
    .await
}

async fn disconnect_with<F, Fut>(
    state: &Runtime,
    delete_credential: F,
    publish: impl FnOnce(&mut ViewState),
) -> Result<(), HttpFailure>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let _connection = state.network.lock().await;
    state.next_attempt(None);
    let base = state.view.lock().await.preferences.base_url.clone();
    if !base.is_empty() {
        delete_credential(base).await?;
    }
    let saved = update_preferences(state, |prefs| {
        prefs.base_url.clear();
        Ok(())
    })
    .await;
    // The key is gone, so this is disconnected even if the address stays saved.
    let (mut view, result) = match saved {
        Ok(view) => (view, Ok(())),
        Err(error) => (state.view.lock().await, Err(error)),
    };
    *state.key.lock().await = None;
    *state.snapshot_etag.lock().await = None;
    state.next_connection(&mut view, false);
    publish(&mut view);
    result
}

#[cfg_attr(mobile, tauri::command)]
async fn refresh(state: State<'_, Arc<Runtime>>) -> Result<(), HttpFailure> {
    state.wake.notify_one();
    Ok(())
}

/// Returns once a read that ended after this call has been shown, with its
/// failure if it had one.
#[cfg(any(target_os = "macos", test))]
async fn refresh_and_wait(state: &Runtime) -> Result<(), HttpFailure> {
    let refreshed = async {
        let (answer, answered) = oneshot::channel();
        {
            let _connection = state.network.lock().await;
            // The polling may still be busy with the connection that was ended.
            if state.key.lock().await.is_none() {
                return Err(HttpFailure::new("missing_credentials", "尚未连接"));
            }
            state.waiting().push(answer);
        }
        state.asked.notify_one();
        answered
            .await
            .unwrap_or_else(|_| Err(HttpFailure::background()))
    };
    tokio::time::timeout(state.read_limits.total, refreshed)
        .await
        .unwrap_or_else(|_| Err(HttpFailure::new("network_timeout", "连接超时")))
}

#[cfg(mobile)]
#[tauri::command]
async fn api_request(
    state: State<'_, Arc<Runtime>>,
    method: String,
    path: String,
    body: Option<Value>,
    idempotency_key: Option<String>,
    connection_revision: Option<u64>,
) -> Result<tauri::ipc::Response, HttpFailure> {
    api_request_with(
        &state,
        method,
        path,
        body,
        idempotency_key,
        connection_revision,
    )
    .await
    .map(tauri::ipc::Response::new)
}

/// The reply as JSON text. A plain read that breaks off before the server gave a
/// status is sent once more, on a new connection, and both tries share one
/// budget. A write never is. Whatever cancels this ends both tries.
async fn send_request(
    state: &Runtime,
    generation: u64,
    base: &str,
    key: &str,
    mut spec: RequestSpec<'_>,
    log: &Path,
) -> Result<String, HttpFailure> {
    let started = std::time::Instant::now();
    let mut repeatable = api_http::repeatable(spec.method, spec.path);
    if repeatable {
        spec.headers = Some(state.read_limits.first);
        spec.total = Some(state.read_limits.total);
    }
    loop {
        let (used, client) = state.client();
        let result = http_detailed_raw(&client, base, key, spec, log).await;
        let Err(error) = &result else {
            return result;
        };
        // The next connection does not lose its client over a request of this one.
        if generation != state.generation.load(Ordering::SeqCst) {
            return result;
        }
        if error.interrupted() {
            state.renew_client(used);
        }
        if !repeatable || !error.unanswered() || !state.foreground.load(Ordering::SeqCst) {
            return result;
        }
        repeatable = false;
        spec.headers = None;
        spec.total = Some(state.read_limits.total.saturating_sub(started.elapsed()));
    }
}

/// `connection_revision` names the connection on the screen the request comes
/// from. The reply is JSON text.
async fn api_request_with(
    state: &Runtime,
    method: String,
    path: String,
    body: Option<Value>,
    idempotency_key: Option<String>,
    connection_revision: Option<u64>,
) -> Result<String, HttpFailure> {
    let entered = state.generation.load(Ordering::SeqCst);
    if sub2ops_protocol::routes::client_endpoint(&method, &path).is_none() {
        return Err("客户端不允许此操作".into());
    }
    // Sent as the `Idempotency-Key` header; settlement accepts up to 128 characters.
    if idempotency_key.as_deref().is_some_and(|key| {
        key.is_empty() || key.len() > 128 || !key.bytes().all(|b| b.is_ascii_graphic())
    }) {
        return Err("操作编号无效".into());
    }
    #[cfg(target_os = "macos")]
    let record_read = method == "GET" && record_activity::record_path(&path);
    let (base, key, generation) = {
        let _connection = state.network.lock().await;
        let generation = state.generation.load(Ordering::SeqCst);
        // Neither instance gets a request that was meant for the previous one.
        if connection_revision.unwrap_or(entered) != generation {
            return Err(HttpFailure::new(
                "connection_changed",
                "连接已切换，操作未发送",
            ));
        }
        let view = state.view.lock().await;
        let diagnostic = method == "GET"
            && matches!(
                path.as_str(),
                "/connection-status" | "/sub2api-config/operation" | "/sub2api-system/version"
            );
        if (!view.online && !diagnostic) || !state.foreground.load(Ordering::SeqCst) {
            return Err(HttpFailure::new("offline", "当前离线，请恢复连接后操作"));
        }
        let key = state
            .key
            .lock()
            .await
            .clone()
            .ok_or_else(|| HttpFailure::new("missing_credentials", "尚未连接"))?;
        (view.preferences.base_url.clone(), key, generation)
    };
    let log = state.path.with_file_name("network-diagnostics.log");
    let spec = RequestSpec {
        method: &method,
        path: &path,
        body: body.as_ref(),
        idempotency_key: idempotency_key.as_deref(),
        ..Default::default()
    };
    let request = send_request(state, generation, &base, &key, spec, &log);
    #[cfg(target_os = "macos")]
    let result = if record_read {
        state.record_activity.read(request).await
    } else {
        request.await
    };
    #[cfg(not(target_os = "macos"))]
    let result = if method == "GET" {
        active_read(state, request).await
    } else {
        request.await
    };
    if generation != state.generation.load(Ordering::SeqCst) {
        return Err(HttpFailure::new(
            "connection_changed",
            "连接已切换，旧操作结果已忽略",
        ));
    }
    if method != "GET" {
        state.wake.notify_one();
    }
    result
}

#[cfg_attr(mobile, tauri::command)]
async fn preferences(
    app: tauri::AppHandle,
    state: State<'_, Arc<Runtime>>,
    pinned: Option<bool>,
    launch_at_login: Option<bool>,
    record_columns: Option<Vec<String>>,
    model_test_concurrency: Option<u8>,
    model_test_preferences: Option<std::collections::BTreeMap<String, ModelTestPreference>>,
) -> Result<(), HttpFailure> {
    let mut view = update_preferences(&state, |prefs| {
        #[cfg(desktop)]
        if let Some(next_launch) = launch_at_login {
            if next_launch != prefs.launch_at_login {
                let launch = app.autolaunch();
                if next_launch {
                    launch.enable()
                } else {
                    launch.disable()
                }
                .map_err(|_| "无法更改开机启动")?;
            }
        }
        if let Some(concurrency) = model_test_concurrency {
            if !(1..=3).contains(&concurrency) {
                return Err("测试并发必须为 1、2 或 3".into());
            }
            prefs.model_test_concurrency = Some(concurrency);
        }
        if let Some(mut selections) = model_test_preferences {
            if selections
                .values()
                .any(|v| !matches!(v.sample_count, 1 | 3))
            {
                return Err("采样组数无效".into());
            }
            normalize_model_test_preferences(&mut selections);
            prefs.model_test_preferences = selections;
        }
        #[cfg(desktop)]
        {
            if let Some(next_pinned) = pinned {
                prefs.pinned = next_pinned;
            }
            if let Some(next_launch) = launch_at_login {
                prefs.launch_at_login = next_launch;
            }
        }
        #[cfg(not(desktop))]
        {
            let _ = (pinned, launch_at_login);
            prefs.pinned = false;
            prefs.launch_at_login = false;
        }
        if let Some(columns) = record_columns {
            prefs.record_columns = Some(normalize_record_columns(columns));
        }
        Ok(())
    })
    .await?;
    publish(&app, &mut view);
    Ok(())
}

#[cfg_attr(mobile, tauri::command)]
async fn open_authorization_url(app: tauri::AppHandle, url: String) -> Result<(), HttpFailure> {
    if !sub2ops_protocol::creation::authorization_url(&url) {
        return Err("授权链接必须是 HTTPS 地址".into());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|_| "无法打开系统浏览器".into())
}

fn allowed_sub2api_github_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("github.com")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.query().is_some()
        || parsed.path().split('/').any(|seg| seg == "..")
    {
        return false;
    }
    let path = parsed.path();
    path == "/Wei-Shaw/sub2api/releases"
        || path.starts_with("/Wei-Shaw/sub2api/releases/")
        || path.starts_with("/Wei-Shaw/sub2api/blob/")
}

#[cfg_attr(mobile, tauri::command)]
async fn open_sub2api_release(app: tauri::AppHandle, url: String) -> Result<(), HttpFailure> {
    if !allowed_sub2api_github_url(&url) {
        return Err("发布链接无效".into());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|_| "无法打开系统浏览器".into())
}

#[cfg(desktop)]
async fn check_updates(
    app: tauri::AppHandle,
    state: State<'_, Arc<Runtime>>,
) -> Result<String, HttpFailure> {
    let releases = active_read(&state, async {
        let response = state
            .client()
            .1
            .get("https://api.github.com/repos/lich13/sub2api-ops-companion/releases?per_page=20")
            .header("User-Agent", "Sub2Ops")
            .send()
            .await
            .map_err(|_| "无法检查版本")?;
        if !response.status().is_success() {
            return Err("版本服务暂不可用".into());
        }
        response
            .json::<Value>()
            .await
            .map_err(|_| HttpFailure::new("invalid_response", "版本信息无效"))
    })
    .await?;
    if let Some((tag, url)) = release_update(&releases, env!("CARGO_PKG_VERSION")) {
        app.opener()
            .open_url(&url, None::<&str>)
            .map_err(|_| "无法打开发布页")?;
        return Ok(format!("发现 {tag}，已打开安装包"));
    }
    Ok(format!("当前版本 {}，已是最新", env!("CARGO_PKG_VERSION")))
}

#[cfg(mobile)]
#[tauri::command]
async fn get_app_update_state(
    updater: State<'_, Arc<updater::UpdaterState>>,
) -> Result<updater::AppUpdateSnapshot, HttpFailure> {
    Ok(updater.get_snapshot().await)
}

#[cfg(mobile)]
#[tauri::command]
async fn start_app_update(
    app: tauri::AppHandle,
    updater: State<'_, Arc<updater::UpdaterState>>,
) -> Result<updater::AppUpdateSnapshot, HttpFailure> {
    Ok(updater.start(app).await)
}

#[cfg(mobile)]
#[tauri::command]
async fn cancel_app_update(
    app: tauri::AppHandle,
    updater: State<'_, Arc<updater::UpdaterState>>,
) -> Result<updater::AppUpdateSnapshot, HttpFailure> {
    Ok(updater.cancel(Some(&app)).await)
}

#[cfg(mobile)]
#[tauri::command]
async fn install_app_update(
    app: tauri::AppHandle,
    updater: State<'_, Arc<updater::UpdaterState>>,
) -> Result<updater::AppUpdateSnapshot, HttpFailure> {
    updater.install_verified(&app).await
}

pub(crate) fn parsed_release_version(tag: &str) -> Option<(u64, u64, u64)> {
    let raw = tag.strip_prefix("desktop-v")?;
    if !raw.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
        return None;
    }
    let parts = raw
        .split('.')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if parts.len() != 3 {
        return None;
    }
    Some((parts[0], parts[1], parts[2]))
}

#[cfg(any(desktop, test))]
fn release_update(releases: &Value, current: &str) -> Option<(String, String)> {
    let version = |value: &str| -> Option<(u64, u64, u64)> {
        let parts = value
            .split('.')
            .map(str::parse::<u64>)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        if parts.len() != 3 {
            return None;
        }
        Some((parts[0], parts[1], parts[2]))
    };
    let current = version(current)?;
    releases
        .as_array()?
        .iter()
        .filter_map(|release| {
            if release["draft"].as_bool().unwrap_or(false)
                || release["prerelease"].as_bool().unwrap_or(false)
            {
                return None;
            }
            let tag = release["tag_name"].as_str()?;
            let newer = parsed_release_version(tag)?;
            if newer <= current {
                return None;
            }
            let asset = release["assets"].as_array()?.iter().find(|asset| {
                asset["name"]
                    .as_str()
                    .is_some_and(|name| name.ends_with("_aarch64.dmg"))
            })?;
            let url = asset["browser_download_url"].as_str()?;
            if !url.starts_with(&format!("{RELEASES}/download/{tag}/")) {
                return None;
            }
            Some((newer, tag.to_string(), url.to_string()))
        })
        .max_by_key(|r| r.0)
        .map(|(_, tag, url)| (tag, url))
}

#[cfg(desktop)]
pub(crate) fn panel_trace(app: &tauri::AppHandle, stage: &str, detail: &str) {
    if let Ok(dir) = app.path().app_config_dir() {
        // Window lifecycle only: no server address, account data or credentials.
        api_http::append_log(
            &dir.join("panel-diagnostics.log"),
            &format!("{stage} {detail}"),
        );
    }
}

#[cfg(desktop)]
fn silent_launch(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--autostart")
}

#[cfg(mobile)]
#[tauri::command]
async fn background(app: tauri::AppHandle) -> Result<(), HttpFailure> {
    let result = tauri::async_runtime::spawn_blocking(move || {
        app.state::<credentials::SecureStore>()
            .0
            .run_mobile_plugin::<Value>("background", serde_json::json!({}))
    })
    .await;
    match result {
        Ok(Ok(_)) => Ok(()),
        _ => Err("无法返回后台".into()),
    }
}

#[cfg(any(desktop, test))]
fn should_poll_fast(
    main_visible: bool,
    main_minimized: bool,
    app_active: bool,
    quick_visible: bool,
) -> bool {
    (main_visible && !main_minimized && app_active) || quick_visible
}

#[cfg(desktop)]
fn active_polling_visible(state: &Runtime) -> bool {
    #[cfg(target_os = "macos")]
    let (main_visible, main_minimized, quick_visible) = macos_bridge::window_visibility();
    #[cfg(not(target_os = "macos"))]
    let (main_visible, main_minimized, quick_visible) = (true, false, false);
    #[cfg(target_os = "macos")]
    let app_active = state.record_activity.active();
    #[cfg(not(target_os = "macos"))]
    let app_active = true;
    should_poll_fast(main_visible, main_minimized, app_active, quick_visible)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().plugin(tauri_plugin_opener::init());
    #[cfg(desktop)]
    let builder = builder
        .plugin(tauri_plugin_single_instance::init(|_app, args, _| {
            if !silent_launch(&args) {
                #[cfg(target_os = "macos")]
                macos_bridge::emit_reopen();
            }
        }))
        .plugin(
            tauri_plugin_autostart::Builder::new()
                .macos_launcher(tauri_plugin_autostart::MacosLauncher::LaunchAgent)
                .args(["--autostart"])
                .build(),
        );
    #[cfg(mobile)]
    let builder = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(credentials::plugin());
    #[cfg(target_os = "android")]
    let builder = builder.plugin(updater::plugin());
    let builder = builder.setup(|app| {
        let path = app.path().app_config_dir()?.join("preferences.json");
        #[cfg(not(target_os = "android"))]
        app.manage(Arc::new(credentials::CredentialStore::new(
            path.with_file_name("credentials.json"),
        )));
        #[cfg(mobile)]
        {
            let cache_dir = app.path().app_cache_dir()?;
            app.manage(updater::UpdaterState::new(
                cache_dir,
                env!("CARGO_PKG_VERSION").to_string(),
            )?);
        }
        let (prefs, error) = load_preferences(&path);
        #[cfg(target_os = "macos")]
        let initial_active = record_activity::application_active();
        #[cfg(not(target_os = "macos"))]
        let initial_active = true;
        let state = Arc::new(Runtime {
            client: std::sync::Mutex::new((0, api_http::build_client()?)),
            new_client: api_http::build_client,
            snapshot_limits: api_http::SNAPSHOT_LIMITS,
            read_limits: api_http::READ_LIMITS,
            foreground: AtomicBool::new(true),
            read_epoch: watch::channel(0).0,
            #[cfg(target_os = "macos")]
            record_activity: record_activity::RecordActivity::new(initial_active),
            view: Mutex::new(ViewState {
                platform: if cfg!(mobile) { "android" } else { "macos" },
                foreground: initial_active,
                initializing: true,
                error,
                preferences: prefs,
                ..Default::default()
            }),
            key: Mutex::new(None),
            snapshot_etag: Mutex::new(None),
            attempt: Default::default(),
            network: Mutex::new(()),
            saving: Mutex::new(()),
            generation: AtomicU64::new(0),
            wake: Notify::new(),
            waiting: Default::default(),
            asked: Notify::new(),
            path,
        });
        app.manage(state.clone());
        #[cfg(target_os = "macos")]
        macos_bridge::init(app.handle().clone());
        let handle = app.handle().clone();
        tauri::async_runtime::spawn(async move {
            let base = state.view.lock().await.preferences.base_url.clone();
            let stored = credentials::read(handle.clone(), base).await;
            {
                let _gate = state.network.lock().await;
                let mut view = state.view.lock().await;
                if state.generation.load(Ordering::SeqCst) == 0 {
                    match stored {
                        Ok(key) => {
                            view.connected = key.is_some();
                            *state.key.lock().await = key;
                        }
                        Err(error) => view.error = error,
                    }
                }
                view.initializing = false;
                #[cfg(target_os = "macos")]
                macos_bridge::publish_tooltip(&view);
                publish(&handle, &mut view);
            }
            #[cfg(desktop)]
            let visible = || active_polling_visible(&state);
            #[cfg(mobile)]
            let visible = || true;
            poll_with(&state, visible, |view, observed_at| {
                #[cfg(target_os = "macos")]
                macos_bridge::publish_tooltip(view);
                match observed_at {
                    Some(stamp) => publish_observed(&handle, stamp),
                    None => publish(&handle, view),
                }
            })
            .await;
        });
        Ok(())
    });
    #[cfg(mobile)]
    let builder = builder.on_window_event(|window, event| {
        let state = window.state::<Arc<Runtime>>();
        if let WindowEvent::Suspended | WindowEvent::Resumed = event {
            let active = matches!(event, WindowEvent::Resumed);
            state.foreground.store(active, Ordering::SeqCst);
            if !active {
                state.read_epoch.send_modify(|epoch| *epoch += 1);
            } else {
                updater::on_resumed(window.app_handle().clone());
            }
            let handle = window.app_handle().clone();
            let state = state.inner().clone();
            tauri::async_runtime::spawn(async move {
                let mut view = state.view.lock().await;
                let current_active = state.foreground.load(Ordering::SeqCst);
                view.foreground = current_active;
                publish(&handle, &mut view);
                if current_active {
                    state.wake.notify_one();
                }
            });
        }
    });
    #[cfg(mobile)]
    let builder = builder.invoke_handler(tauri::generate_handler![
        get_state,
        connect,
        save_connection_profile,
        remove_connection,
        disconnect,
        refresh,
        api_request,
        preferences,
        background,
        get_app_update_state,
        start_app_update,
        cancel_app_update,
        install_app_update,
        open_authorization_url,
        open_sub2api_release
    ]);
    #[cfg(target_os = "macos")]
    let mut cached_state: Option<Arc<Runtime>> = None;
    builder
        .build(tauri::generate_context!())
        .expect("Sub2Ops failed to start")
        .run(move |_app, _event| {
            #[cfg(target_os = "macos")]
            {
                let state = cached_state
                    .get_or_insert_with(|| _app.state::<Arc<Runtime>>().inner().clone());
                if matches!(
                    &_event,
                    tauri::RunEvent::Ready
                        | tauri::RunEvent::Resumed
                        | tauri::RunEvent::Reopen { .. }
                ) {
                    sync_record_activity_with(_app, state);
                }
                if let tauri::RunEvent::Reopen { .. } = _event {
                    macos_bridge::emit_reopen();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn runtime() -> Runtime {
        Runtime {
            client: (0, reqwest::Client::new()).into(),
            new_client: || reqwest::Client::builder().no_proxy().build(),
            snapshot_limits: api_http::SNAPSHOT_LIMITS,
            read_limits: api_http::READ_LIMITS,
            view: Mutex::new(ViewState::default()),
            key: Mutex::new(None),
            snapshot_etag: Mutex::new(None),
            attempt: Default::default(),
            network: Mutex::new(()),
            saving: Mutex::new(()),
            generation: AtomicU64::new(0),
            wake: Notify::new(),
            waiting: Default::default(),
            asked: Notify::new(),
            path: PathBuf::new(),
            foreground: AtomicBool::new(true),
            read_epoch: watch::channel(0).0,
            #[cfg(target_os = "macos")]
            record_activity: record_activity::RecordActivity::default(),
        }
    }
    #[tokio::test]
    async fn background_cancels_inflight_reads_and_does_not_start_new_reads() {
        let state = runtime();
        let started = AtomicBool::new(false);
        let request = async {
            started.store(true, Ordering::SeqCst);
            std::future::pending::<Result<(), HttpFailure>>().await
        };
        let (result, ()) = tokio::join!(active_read(&state, request), async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            state.foreground.store(false, Ordering::SeqCst);
            state.read_epoch.send_modify(|n| *n += 1);
        });
        assert!(started.load(Ordering::SeqCst));
        assert!(result.unwrap_err().code == "background");
        assert!(active_read(&state, async {
            panic!("background request must not be polled");
            #[allow(unreachable_code)]
            Ok::<(), HttpFailure>(())
        })
        .await
        .is_err());
        state.foreground.store(true, Ordering::SeqCst);
        assert_eq!(
            active_read(&state, async { Ok::<i32, HttpFailure>(7) })
                .await
                .unwrap(),
            7
        );
    }

    #[test]
    fn updates_select_newer_signed_platform_package_only() {
        let digest = format!("sha256:{}", "c".repeat(64));
        let data = serde_json::json!([
            {"tag_name":"desktop-v0.1.10","assets":[
                {"name":"Sub2Ops_0.1.10_aarch64.dmg","browser_download_url":format!("{RELEASES}/download/desktop-v0.1.10/Sub2Ops_0.1.10_aarch64.dmg")},
                {"name":"Sub2Ops_0.1.10_arm64-v8a.apk","size":2048,"digest":digest,"browser_download_url":format!("{RELEASES}/download/desktop-v0.1.10/Sub2Ops_0.1.10_arm64-v8a.apk")}]},
            {"tag_name":"desktop-v0.2.0","draft":true,"assets":[]},
            {"tag_name":"desktop-v9.0.0","assets":[{"name":"unsafe_arm64-v8a.apk","size":2048,"digest":digest,"browser_download_url":"https://other.example/file.apk"}]}
        ]);
        assert!(release_update(&data, "0.1.9")
            .unwrap()
            .1
            .ends_with("_aarch64.dmg"));
        assert!(release_update(&data, "0.1.10").is_none());
        assert!(updater::select_android_release(&data, "0.1.9", RELEASES).is_err());
        let valid_android = serde_json::json!([data[0].clone()]);
        let selected = updater::select_android_release(&valid_android, "0.1.9", RELEASES)
            .unwrap()
            .unwrap();
        assert_eq!(selected.apk_name, "Sub2Ops_0.1.10_arm64-v8a.apk");
        assert!(
            updater::select_android_release(&valid_android, "0.1.10", RELEASES)
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn release_pages_reject_untrusted_tags_and_nonstable_releases() {
        let digest = format!("sha256:{}", "d".repeat(64));
        let data = serde_json::json!([
            {"tag_name":"desktop-v9.9.9/../../other","assets":[]},
            {"tag_name":"desktop-v9.9.9?redirect=bad","assets":[]},
            {"tag_name":"desktop-v99.1.1","prerelease":true,"assets":[]},
            {"tag_name":"desktop-v99.1.2","draft":true,"assets":[]},
            {"tag_name":"desktop-v1.2.3","html_url":"https://other.invalid","assets":[
                {"name":"Sub2Ops_1.2.3_aarch64.dmg","browser_download_url":format!("{RELEASES}/download/desktop-v1.2.3/Sub2Ops_1.2.3_aarch64.dmg")},
                {"name":"Sub2Ops_1.2.3_arm64-v8a.apk","size":1024,"digest":digest,"browser_download_url":format!("{RELEASES}/download/desktop-v1.2.3/Sub2Ops_1.2.3_arm64-v8a.apk")}
            ]}
        ]);
        assert_eq!(release_update(&data, "1.2.2").unwrap().0, "desktop-v1.2.3");
        assert_eq!(
            updater::select_android_release(&data, "1.2.2", RELEASES)
                .unwrap()
                .unwrap()
                .tag,
            "desktop-v1.2.3"
        );
        assert!(
            updater::select_android_release(&serde_json::json!([]), "1.2.2", RELEASES)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn raw_observed_at_splice_preserves_payload_and_revision() {
        let orig = serde_json::json!({"observed_at":"2026-09-25T10:00:00Z","accounts":[{"id":1,"name":"A\"B"}]});
        let (observed_at, raw) = encode_snapshot(orig).unwrap();
        assert_eq!(observed_at.as_deref(), Some("2026-09-25T10:00:00Z"));
        let updated = update_raw_observed_at(&raw, "2026-09-25T10:00:08Z").unwrap();
        let parsed: Value = serde_json::from_str(updated.get()).unwrap();
        assert_eq!(parsed["observed_at"], "2026-09-25T10:00:08Z");
        assert_eq!(parsed["accounts"][0]["name"], "A\"B");
        // Without a time, and without anything else, the text stays valid JSON.
        for data in [
            serde_json::json!({"accounts":[]}),
            serde_json::json!({}),
            serde_json::json!({"observed_at":"x"}),
        ] {
            let (_, raw) = encode_snapshot(data.clone()).unwrap();
            assert_eq!(serde_json::from_str::<Value>(raw.get()).unwrap(), data);
        }

        // Deferred 304 observed_at stays zero-copy until flushed for full export.
        let mut view = ViewState::default();
        apply_snapshot(
            &mut view,
            serde_json::json!({"observed_at":"2026-09-25T10:00:00Z","accounts":[{"id":1}]}),
            None,
        );
        let initial_ptr = view.snapshot.clone().unwrap();
        view.pending_observed_at = Some("2026-09-25T10:00:04Z".into());
        assert!(Arc::ptr_eq(&initial_ptr, view.snapshot.as_ref().unwrap()));
        view.flush_observed_at();
        assert!(view.pending_observed_at.is_none());
        let flushed_ptr = view.snapshot.clone().unwrap();
        assert!(!Arc::ptr_eq(&initial_ptr, &flushed_ptr));
        let exported: Value = serde_json::from_str(flushed_ptr.get()).unwrap();
        assert_eq!(exported["observed_at"], "2026-09-25T10:00:04Z");
        view.flush_observed_at();
        assert!(Arc::ptr_eq(&flushed_ptr, view.snapshot.as_ref().unwrap()));
    }

    #[test]
    fn snapshot_revisions_follow_the_etag_and_never_repeat_without_one() {
        let tagged = next_snapshot_revision(Some("W/\"a\""), 7);
        assert_eq!(tagged, next_snapshot_revision(Some("W/\"a\""), 9));
        assert_ne!(tagged, next_snapshot_revision(Some("W/\"b\""), 7));
        // JavaScript reads it exactly, and still tells the next one apart.
        assert!((1..1 << 53).contains(&tagged));
        assert_eq!(next_snapshot_revision(None, tagged), tagged + 1);
        assert_eq!(next_snapshot_revision(None, 0), 1);
    }

    fn interruption() -> HttpFailure {
        HttpFailure::new("body_timeout", "响应读取超时")
    }

    #[test]
    fn transient_failure_keeps_last_data_and_recovers() {
        let mut view = ViewState::default();
        let first = serde_json::json!({"observed_at":"2026-09-25T10:00:00Z","accounts":[{"id":1}]});
        apply_snapshot(&mut view, first.clone(), Some("W/\"a\""));
        apply_capabilities(&mut view, &serde_json::json!({"settlement": true}));
        let first_rev = view.snapshot_revision;
        assert_ne!(first_rev, 0);

        // One interruption is not worth mentioning.
        apply_failure(&mut view, interruption());
        assert!(view.online && view.error.is_empty() && view.capabilities_loaded);
        view.reached();
        assert_eq!(view.failures, 0);
        // The server may have been replaced in between.
        assert!(view.settlement && !view.capabilities_loaded);

        // Two in a row are, and what was read before stays.
        apply_failure(&mut view, interruption());
        apply_failure(&mut view, interruption());
        assert!(!view.online);
        assert_eq!(view.error, "响应读取超时");
        assert_eq!(
            serde_json::from_str::<Value>(view.snapshot.as_ref().unwrap().get()).unwrap(),
            first
        );
        let cloned = view.clone();
        assert!(Arc::ptr_eq(
            view.snapshot.as_ref().unwrap(),
            cloned.snapshot.as_ref().unwrap()
        ));
        assert_eq!(serde_json::to_value(&cloned).unwrap()["snapshot"], first);

        // Changing only observed_at keeps the ETag and so the snapshot_revision.
        let same_payload =
            serde_json::json!({"observed_at":"2026-09-25T10:00:02Z","accounts":[{"id":1}]});
        apply_snapshot(&mut view, same_payload, Some("W/\"a\""));
        assert!(view.online && view.error.is_empty());
        assert_eq!((view.snapshot_revision, view.failures), (first_rev, 0));

        // An answer that refuses the key, or comes from the gateway, counts at once.
        for (code, message) in [
            ("auth_rejected", "管理员 Key 被拒绝"),
            ("http_error", "网关暂不可用 [502]"),
        ] {
            let connection = serde_json::json!({"state": code});
            let mut refused = HttpFailure::new(code, message);
            refused.connection = Some(connection.clone());
            apply_failure(&mut view, refused);
            assert!(!view.online);
            assert_eq!(view.error, message);
            assert_eq!(view.upstream_connection, Some(connection));
            view.reached();
        }

        let next = serde_json::json!({"observed_at":"2026-09-25T10:00:04Z","accounts":[{"id":2}]});
        apply_snapshot(&mut view, next.clone(), Some("W/\"b\""));
        assert!(view.online && view.error.is_empty() && view.upstream_connection.is_none());
        assert_ne!(view.snapshot_revision, first_rev);
        assert_eq!(
            serde_json::from_str::<Value>(view.snapshot.as_ref().unwrap().get()).unwrap(),
            next
        );

        // An instance that never answered has nothing to keep up.
        view.switch(2, true);
        apply_failure(&mut view, interruption());
        assert!(!view.online && !view.error.is_empty());
    }

    #[test]
    fn polling_backs_off_after_repeated_failures_and_stays_slow_when_hidden() {
        let visible: Vec<_> = (0..6).map(|n| poll_interval(true, n).as_secs()).collect();
        assert_eq!(visible, [2, 2, 4, 8, 15, 15]);
        assert!((0..6).all(|n| poll_interval(false, n).as_secs() == 15));
    }

    #[test]
    fn fast_polling_requires_active_unminimized_main_or_visible_quick_panel() {
        assert!(should_poll_fast(true, false, true, false));
        assert!(!should_poll_fast(true, true, true, false));
        assert!(!should_poll_fast(true, false, false, false));
        assert!(!should_poll_fast(false, false, true, false));
        assert!(should_poll_fast(false, false, false, true));
        assert!(should_poll_fast(true, true, false, true));
    }

    #[test]
    fn url_policy() {
        assert_eq!(
            normalize_base("https://example.com/sub2ops/").unwrap(),
            "https://example.com/sub2ops"
        );
        for url in [
            "http://example.com",
            "https://a:b@example.com",
            "https://example.com/?key=x",
            "file:///tmp",
        ] {
            assert!(normalize_base(url).is_err());
        }
        assert!(normalize_base("http://127.0.0.1:18081").is_ok());
    }

    #[cfg(desktop)]
    #[test]
    fn login_launch_is_silent_but_manual_and_second_instances_open() {
        assert!(silent_launch(&["sub2ops".into(), "--autostart".into()]));
        assert!(!silent_launch(&["sub2ops".into()]));
        assert!(!silent_launch(&[
            "sub2ops".into(),
            "--autostart=false".into()
        ]));
    }
    #[test]
    fn preferences_have_no_credentials() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("prefs.json");
        save_preferences(
            &p,
            &Preferences {
                base_url: "https://example.com".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("api_key"));
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn model_test_preferences_persist_and_default_cleanly() {
        let old: Preferences = serde_json::from_str("{}").unwrap();
        assert!(old.model_test_concurrency.is_none());
        assert!(old.model_test_preferences.is_empty());
        let changed = Preferences {
            model_test_concurrency: Some(3),
            model_test_preferences: std::collections::BTreeMap::from([(
                "https://example.invalid:7".into(),
                ModelTestPreference {
                    engine: "lm_detector".into(),
                    sample_count: 3,
                },
            )]),
            ..old
        };
        let restored: Preferences =
            serde_json::from_str(&serde_json::to_string(&changed).unwrap()).unwrap();
        assert_eq!(restored.model_test_concurrency, Some(3));
        assert_eq!(
            restored.model_test_preferences["https://example.invalid:7"].engine,
            "lm_detector"
        );
        assert_eq!(
            restored.model_test_preferences["https://example.invalid:7"].sample_count,
            3
        );
    }

    #[test]
    fn preferences_naming_the_removed_engine_keep_their_choices_and_connections() {
        let old: Preferences = serde_json::from_str(r#"{"base_url":"https://example.invalid","model_test_preferences":{"https://example.invalid:7":{"engine":"modeltrace","sample_count":3},"https://example.invalid:8":{"sample_count":1}}}"#).unwrap();
        let saved = serde_json::to_value(normalize_preferences(old)).unwrap();
        assert_eq!(
            saved["model_test_preferences"],
            serde_json::json!({
                "https://example.invalid:7": {"engine": "lm_detector", "sample_count": 3},
                "https://example.invalid:8": {"engine": "lm_detector", "sample_count": 1},
            })
        );
        assert_eq!(
            saved["connections"][0]["base_url"],
            "https://example.invalid"
        );
    }

    #[test]
    fn old_preferences_migrate_without_losing_existing_choices() {
        let old: Preferences = serde_json::from_str(r#"{"base_url":"https://example.com","favorites":[7],"pinned":true,"launch_at_login":true}"#).unwrap();
        assert!(old.record_columns.is_none());
        assert!(old.pinned && old.launch_at_login);
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("prefs.json");
        let changed = Preferences {
            record_columns: Some(normalize_record_columns(vec![
                "model".into(),
                "type".into(),
                "cost".into(),
                "invalid".into(),
            ])),
            ..old
        };
        save_preferences(&p, &changed).unwrap();
        let restored: Preferences = serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap();
        assert_eq!(restored.record_columns, changed.record_columns);
        assert_eq!(
            restored.record_columns,
            Some(vec!["model".into(), "type".into(), "cost".into()])
        );
        assert_eq!(restored.base_url, "https://example.com");
        assert!(restored.pinned && restored.launch_at_login);
    }

    #[test]
    fn type_column_and_empty_choices_survive_preference_reload() {
        let prefs: Preferences = serde_json::from_str(r#"{"base_url":"https://example.com","favorites":[7],"pinned":true,"launch_at_login":true,"record_columns":["ip","type","model"]}"#).unwrap();
        assert_eq!(
            prefs.record_columns,
            Some(vec!["ip".into(), "type".into(), "model".into()])
        );
        assert!(prefs.pinned && prefs.launch_at_login);
        for columns in [vec!["type".into()], vec![]] {
            let changed = Preferences {
                record_columns: Some(normalize_record_columns(columns.clone())),
                ..Preferences::default()
            };
            let restored: Preferences =
                serde_json::from_str(&serde_json::to_string(&changed).unwrap()).unwrap();
            assert_eq!(restored.record_columns, Some(columns));
        }
        assert!(normalize_record_columns(vec!["invalid".into()]).is_empty());
    }

    #[test]
    fn connection_profiles_migrate_legacy_base_url_and_deduplicate_without_credentials() {
        let legacy: Preferences =
            serde_json::from_str(r#"{"base_url":"https://alpha.example.invalid/sub2ops/"}"#)
                .unwrap();
        let migrated = normalize_preferences(legacy);
        assert_eq!(migrated.base_url, "https://alpha.example.invalid/sub2ops");
        assert_eq!(
            migrated.connections,
            vec![SavedConnection {
                name: "alpha.example.invalid".into(),
                base_url: "https://alpha.example.invalid/sub2ops".into(),
            }]
        );

        let mut prefs = migrated;
        upsert_connection(
            &mut prefs,
            "https://alpha.example.invalid/sub2ops",
            Some("主力节点"),
        );
        upsert_connection(
            &mut prefs,
            "https://beta.example.invalid",
            Some("  备用节点  "),
        );
        assert_eq!(
            prefs.connections,
            vec![
                SavedConnection {
                    name: "主力节点".into(),
                    base_url: "https://alpha.example.invalid/sub2ops".into(),
                },
                SavedConnection {
                    name: "备用节点".into(),
                    base_url: "https://beta.example.invalid".into(),
                },
            ]
        );
    }

    #[tokio::test]
    async fn remove_connection_validates_target_rejects_active_or_connecting_and_stops_on_credential_error(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut state = runtime();
        state.path = dir.path().join("preferences.json");
        let initial_prefs = Preferences {
            base_url: "https://alpha.example.invalid".into(),
            connections: vec![
                SavedConnection {
                    name: "Alpha".into(),
                    base_url: "https://alpha.example.invalid".into(),
                },
                SavedConnection {
                    name: "Beta".into(),
                    base_url: "https://beta.example.invalid".into(),
                },
            ],
            ..Default::default()
        };
        save_preferences(&state.path, &initial_prefs).unwrap();
        {
            let mut view = state.view.lock().await;
            view.connected = true;
            view.preferences = initial_prefs.clone();
        }

        // 1. Out-of-bounds / unknown target is rejected before credential deletion.
        let unknown =
            remove_connection_with(&state, "https://unknown.example.invalid", |_| async {
                panic!("credential deletion must not run for unknown target")
            })
            .await;
        assert!(unknown.unwrap_err().message.contains("未找到"));

        // 2. Active connected target is rejected.
        let active = remove_connection_with(&state, "https://alpha.example.invalid/", |_| async {
            panic!("credential deletion must not run for active target")
        })
        .await;
        assert!(active.unwrap_err().message.contains("正在连接或使用中"));

        // 3. In-flight connecting target is rejected.
        state.next_attempt(Some("https://beta.example.invalid".into()));
        let connecting =
            remove_connection_with(&state, "https://beta.example.invalid", |_| async {
                panic!("credential deletion must not run for connecting target")
            })
            .await;
        assert!(connecting.unwrap_err().message.contains("正在连接或使用中"));
        state.next_attempt(None);

        // 4. Partial failure (credential deletion fails) stops and leaves preferences intact.
        let partial = remove_connection_with(&state, "https://beta.example.invalid", |_| async {
            Err("无法删除本地凭据中的 Key".into())
        })
        .await;
        assert_eq!(partial.unwrap_err().message, "无法删除本地凭据中的 Key");
        assert_eq!(state.view.lock().await.preferences.connections.len(), 2);
        let on_disk: Preferences =
            serde_json::from_slice(&std::fs::read(&state.path).unwrap()).unwrap();
        assert_eq!(on_disk.connections.len(), 2);

        // 5. Inactive target succeeds after credential deletion and persists remaining connections.
        let deleted = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let deleted_clone = deleted.clone();
        let remaining =
            remove_connection_with(&state, "https://beta.example.invalid/", move |target| {
                deleted_clone.lock().unwrap().push(target);
                async { Ok(()) }
            })
            .await
            .unwrap();
        assert_eq!(
            *deleted.lock().unwrap(),
            vec!["https://beta.example.invalid"]
        );
        assert_eq!(
            remaining.connections,
            vec![SavedConnection {
                name: "Alpha".into(),
                base_url: "https://alpha.example.invalid".into(),
            }]
        );
        let on_disk: Preferences =
            serde_json::from_slice(&std::fs::read(&state.path).unwrap()).unwrap();
        assert_eq!(on_disk.connections, remaining.connections);
    }

    #[test]
    fn webview_broadcast_skips_identical_state_and_emits_on_meaningful_change() {
        let mut last = None;
        let mut view = ViewState {
            platform: "android",
            foreground: true,
            connected: true,
            online: true,
            ..Default::default()
        };
        for (stamp, id, tag) in [
            ("2026-09-25T10:00:00Z", 1, "W/\"a\""),
            ("2026-09-25T10:00:02Z", 1, "W/\"a\""),
            ("2026-09-25T10:00:04Z", 2, "W/\"b\""),
        ] {
            let known = view.snapshot_revision;
            apply_snapshot(
                &mut view,
                serde_json::json!({"observed_at":stamp,"accounts":[{"id":id}]}),
                Some(tag),
            );
            // Updating only observed_at keeps snapshot_revision & status identical -> skipped!
            assert_eq!(
                should_emit_webview_state(&mut last, &view),
                view.snapshot_revision != known
            );
            assert_eq!(view.current_observed_at().as_deref(), Some(stamp));
        }
        // Changing foreground triggers broadcast.
        view.foreground = false;
        assert!(should_emit_webview_state(&mut last, &view));
        assert!(!should_emit_webview_state(&mut last, &view));
    }

    /// Answers one connection per canned reply and returns the raw requests.
    fn serve(
        replies: Vec<(&'static str, String)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, reply) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 8192];
                loop {
                    let read = stream.read(&mut buffer).unwrap();
                    request.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&request);
                    let complete = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                        let length = head
                            .lines()
                            .filter_map(|line| line.split_once(':'))
                            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                            .map_or(0, |(_, value)| value.trim().parse::<usize>().unwrap());
                        body.len() >= length
                    });
                    if complete || read == 0 {
                        break;
                    }
                }
                requests.push(String::from_utf8(request).unwrap());
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.len()
                );
                // The client stops reading a reply that exceeds its limit.
                let _ = stream
                    .write_all(head.as_bytes())
                    .and_then(|()| stream.write_all(reply.as_bytes()));
            }
            requests
        });
        (base, server)
    }

    #[tokio::test]
    async fn settlement_requests_cross_the_bridge_with_their_key_files_and_large_replies() {
        // One MiB above the ordinary 8 MiB reply limit.
        let rows = "x".repeat(9 * 1024 * 1024);
        let preview = serde_json::json!({"id":"0123456789abcdef0123456789abcdef","rows":rows});
        let csv = "\u{feff}记录编号,时间（UTC）\r\n1,2026-01-01T00:00:00Z\r\n";
        let (base, server) = serve(vec![
            ("200 OK", preview.to_string()),
            (
                "200 OK",
                serde_json::json!({"file_name":"settlement-audit.csv","content":csv,"debug_field":"hidden"})
                    .to_string(),
            ),
            ("200 OK", preview.to_string()),
            (
                "409 Conflict",
                serde_json::json!({"detail":"周期已修改或已出单，请重新匹配"}).to_string(),
            ),
            (
                "503 Service Unavailable",
                serde_json::json!({"detail":{"code":"settlement_disabled","message":"结算中心未启用"}})
                    .to_string(),
            ),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let mut state = runtime();
        state.renew_client(0);
        state.path = dir.path().join("preferences.json");
        *state.key.lock().await = Some("fixture-admin-key".into());
        {
            let mut view = state.view.lock().await;
            view.online = true;
            view.preferences.base_url = base;
        }
        let call = |method: &str, path: &str, body: Option<Value>, key: Option<&str>| {
            api_request_with(
                &state,
                method.to_owned(),
                path.to_owned(),
                body,
                key.map(str::to_owned),
                None,
            )
        };
        let key = "0f0e0d0c-fixture-key";
        let bill = serde_json::json!({"version":3,"file_name":"bill.csv","csv":"a,b\r\n1,2\r\n"});

        // A bill preview above the ordinary reply limit arrives whole.
        let imported = call(
            "POST",
            "/settlement/cycles/12/bill-previews",
            Some(bill.clone()),
            Some(key),
        )
        .await
        .unwrap();
        let imported: Value = serde_json::from_str(&imported).unwrap();
        assert_eq!(imported, preview);

        // A CSV export arrives as a named text file without unknown fields.
        let exported = call(
            "GET",
            "/settlement/audit-export?from=2026-01-01",
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&exported).unwrap(),
            serde_json::json!({"file_name":"settlement-audit.csv","content":csv})
        );

        // Other settlement replies keep the ordinary limit.
        let oversized = call("GET", "/settlement/overview", None, None)
            .await
            .unwrap_err();
        assert_eq!(oversized.code, "size");

        // Settlement errors use the existing failure shape.
        let conflict = call(
            "POST",
            "/settlement/settlements",
            Some(bill.clone()),
            Some(key),
        )
        .await
        .unwrap_err();
        assert_eq!(conflict.code, "conflict");
        assert_eq!(conflict.status, Some(409));
        assert_eq!(conflict.message, "周期已修改或已出单，请重新匹配 [409]");
        let disabled = call("GET", "/settlement/overview", None, None)
            .await
            .unwrap_err();
        assert_eq!(disabled.code, "settlement_disabled");
        assert_eq!(disabled.status, Some(503));
        assert_eq!(disabled.message, "结算中心未启用 [503]");

        // Rejected before any request: the server has no reply left to give.
        let long = "k".repeat(129);
        for invalid in ["", "two words", "line\nbreak", "键", long.as_str()] {
            let refused = call("POST", "/settlement/settlements", None, Some(invalid))
                .await
                .unwrap_err();
            assert_eq!(refused.message, "操作编号无效", "{invalid:?}");
        }
        for path in ["/settlement/audit.csv", "/settlement/inbox"] {
            let refused = call("GET", path, None, None).await.unwrap_err();
            assert_eq!(refused.message, "客户端不允许此操作", "{path}");
        }

        let requests = server.join().unwrap();
        let (head, body) = requests[0].split_once("\r\n\r\n").unwrap();
        let head = head.to_ascii_lowercase();
        assert!(head
            .starts_with("post /api/desktop/v1/settlement/cycles/12/bill-previews http/1.1\r\n"));
        assert!(head.contains(&format!("\r\nidempotency-key: {key}\r\n")));
        assert!(head.contains("\r\nx-api-key: fixture-admin-key\r\n"));
        assert_eq!(serde_json::from_str::<Value>(body).unwrap(), bill);
        assert!(requests[1].starts_with(
            "GET /api/desktop/v1/settlement/audit-export?from=2026-01-01 HTTP/1.1\r\n"
        ));
        for read in [&requests[1], &requests[2], &requests[4]] {
            assert!(!read.to_ascii_lowercase().contains("idempotency-key"));
        }
        assert!(requests[3]
            .to_ascii_lowercase()
            .contains(&format!("\r\nidempotency-key: {key}\r\n")));
    }

    async fn saved_runtime(dir: &tempfile::TempDir, preferences: Preferences) -> Runtime {
        let mut state = runtime();
        state.path = dir.path().join("preferences.json");
        save_preferences(&state.path, &preferences).unwrap();
        state.view.lock().await.preferences = preferences;
        state
    }

    fn saved_preferences(state: &Runtime) -> Preferences {
        serde_json::from_slice(&std::fs::read(&state.path).unwrap()).unwrap()
    }

    fn saved_connection(base_url: &str) -> SavedConnection {
        SavedConnection {
            name: base_url.into(),
            base_url: base_url.into(),
        }
    }

    /// Connected to `base`, as at the start of the program.
    async fn connected_runtime(dir: &tempfile::TempDir, base: &str) -> Runtime {
        let state = saved_runtime(
            dir,
            Preferences {
                base_url: base.into(),
                connections: vec![saved_connection(base)],
                ..Default::default()
            },
        )
        .await;
        *state.key.lock().await = Some("fixture-old-key".into());
        {
            let mut view = state.view.lock().await;
            view.connected = true;
            view.online = true;
            view.capabilities_loaded = true;
        }
        state
    }

    async fn connect_to(
        state: &Runtime,
        base: &str,
        store: Option<impl std::future::Future<Output = Result<(), String>>>,
    ) -> Result<(), HttpFailure> {
        let ticket = state.next_attempt(Some(base.into()));
        connect_with(
            state,
            ticket,
            base,
            "fixture-new-key".into(),
            None,
            store,
            |_| {},
        )
        .await
    }

    async fn stored() -> Result<(), String> {
        Ok(())
    }

    fn http2_client(ping_timeout: Duration) -> reqwest::Result<reqwest::Client> {
        api_http::client_builder(Duration::from_millis(50), ping_timeout)
            .no_proxy()
            .http2_prior_knowledge()
            .build()
    }

    /// PING gives a dead connection up well after the next read, as in real life.
    fn patient_client() -> reqwest::Result<reqwest::Client> {
        http2_client(Duration::from_secs(20))
    }

    /// PING ends what waits on a dead connection long before its own timeout.
    fn eager_client() -> reqwest::Result<reqwest::Client> {
        http2_client(Duration::from_millis(100))
    }

    /// Connected to an instance that treats requests as scripted. Its client is
    /// number 1, and a read without a status is given up after 200 ms.
    async fn scripted_runtime(
        dir: &tempfile::TempDir,
        script: &'static [&'static [fixture::Reply]],
        new_client: fn() -> reqwest::Result<reqwest::Client>,
    ) -> (Runtime, fixture::Requests) {
        let (base, requests) = fixture::http2(script).await;
        let mut state = connected_runtime(dir, &base).await;
        state.new_client = new_client;
        state.renew_client(0);
        state.snapshot_limits.headers = Duration::from_millis(500);
        state.read_limits.first = Duration::from_millis(200);
        (state, requests)
    }

    async fn sent(requests: &fixture::Requests, count: usize) {
        while requests.lock().unwrap().len() < count {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    async fn call(state: &Runtime, method: &str, path: &str) -> Result<String, HttpFailure> {
        api_request_with(state, method.into(), path.into(), None, None, None).await
    }

    fn logged_failures(state: &Runtime) -> usize {
        std::fs::read_to_string(state.path.with_file_name("network-diagnostics.log"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    #[tokio::test]
    async fn a_read_without_a_status_is_sent_once_more_on_a_new_connection() {
        use fixture::Reply::{Dead, Full};
        let dir = tempfile::tempdir().unwrap();
        let (state, requests) = scripted_runtime(&dir, &[&[Dead], &[Full]], patient_client).await;
        call(&state, "GET", "/settlement/overview").await.unwrap();
        assert_eq!(
            *requests.lock().unwrap(),
            ["0 /settlement/overview", "1 /settlement/overview"]
        );
        assert_eq!(logged_failures(&state), 1);

        let dir = tempfile::tempdir().unwrap();
        let script: &[&[_]] = &[&[Dead], &[Dead], &[Full]];
        let (mut state, requests) = scripted_runtime(&dir, script, patient_client).await;
        state.read_limits.total = Duration::from_millis(400);
        let started = std::time::Instant::now();
        let error = call(&state, "GET", "/config").await.unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(error.code, "network_timeout");
        assert_eq!(*requests.lock().unwrap(), ["0 /config", "1 /config"]);
        assert_eq!(logged_failures(&state), 2);
        // The second failure has made way for the next read as well.
        state.read_limits = api_http::READ_LIMITS;
        call(&state, "GET", "/settlement/overview").await.unwrap();
        assert_eq!(state.client().0, 3);
    }

    #[tokio::test]
    async fn other_requests_that_break_off_are_not_sent_again_but_free_the_next_from_the_connection(
    ) {
        use fixture::Reply::{Dead, Full, Stall};
        let first = |script, method, path, code| async move {
            let dir = tempfile::tempdir().unwrap();
            let (mut state, requests) = scripted_runtime(&dir, script, eager_client).await;
            state.read_limits.total = Duration::from_millis(400);
            assert_eq!(call(&state, method, path).await.unwrap_err().code, code);
            assert_eq!(*requests.lock().unwrap(), [format!("0 {path}")]);
            assert_eq!(state.client().0, 2);
            state.read_limits = api_http::READ_LIMITS;
            call(&state, "GET", "/settlement/overview").await.unwrap();
            assert_eq!(
                requests.lock().unwrap().last().unwrap(),
                "1 /settlement/overview"
            );
        };
        const DEAD: &[&[fixture::Reply]] = &[&[Dead], &[Full]];
        // A write, reads with a timeout of their own, and one after the status.
        first(DEAD, "POST", "/actions/bark-test", "network_timeout").await;
        first(DEAD, "GET", "/accounts/7/usage", "network_timeout").await;
        first(DEAD, "GET", "/sub2api-config", "network_timeout").await;
        const STALL: &[&[fixture::Reply]] = &[&[Stall], &[Full]];
        first(STALL, "GET", "/settlement/history", "body_timeout").await;
    }

    #[tokio::test]
    async fn a_read_is_not_sent_again_once_its_connection_or_the_foreground_is_gone() {
        use fixture::Reply::{Dead, Full};
        const SCRIPT: &[&[fixture::Reply]] = &[&[Dead], &[Full]];
        // Long enough for a second try to show.
        let second = Duration::from_millis(300);

        let dir = tempfile::tempdir().unwrap();
        let (state, requests) = scripted_runtime(&dir, SCRIPT, patient_client).await;
        let (result, ()) = tokio::join!(call(&state, "GET", "/settlement/overview"), async {
            sent(&requests, 1).await;
            disconnect_with(&state, |_| stored(), |_| {}).await.unwrap();
        });
        assert_eq!(result.unwrap_err().code, "connection_changed");
        assert_eq!(requests.lock().unwrap().len(), 1);
        // The next connection keeps the client it may have connected with already.
        assert_eq!(state.client().0, 1);

        // Android cancels every read, macOS those of the records.
        let dir = tempfile::tempdir().unwrap();
        let (state, requests) = scripted_runtime(&dir, SCRIPT, patient_client).await;
        let base = state.view.lock().await.preferences.base_url.clone();
        let spec = RequestSpec {
            method: "GET",
            path: "/settlement/overview",
            ..Default::default()
        };
        let log = dir.path().join("network.log");
        let request = send_request(&state, 0, &base, "fixture-old-key", spec, &log);
        let (result, ()) = tokio::join!(active_read(&state, request), async {
            sent(&requests, 1).await;
            state.foreground.store(false, Ordering::SeqCst);
            state.read_epoch.send_modify(|epoch| *epoch += 1);
        });
        assert_eq!(result.unwrap_err().code, "background");
        tokio::time::sleep(second).await;
        assert_eq!(requests.lock().unwrap().len(), 1);

        #[cfg(target_os = "macos")]
        {
            let dir = tempfile::tempdir().unwrap();
            let (state, requests) = scripted_runtime(&dir, SCRIPT, patient_client).await;
            state.record_activity.set_active(true);
            let (result, ()) = tokio::join!(call(&state, "GET", "/usage-records"), async {
                sent(&requests, 1).await;
                state.record_activity.set_active(false);
            });
            assert_eq!(result.unwrap_err().code, "background");
            tokio::time::sleep(second).await;
            assert_eq!(requests.lock().unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn an_attempt_to_connect_survives_one_request_without_an_answer() {
        let instance = fixture::Instance::new(false).await;
        let dir = tempfile::tempdir().unwrap();
        let mut state = saved_runtime(&dir, Preferences::default()).await;
        state.read_limits.first = Duration::from_millis(100);
        let (connected, ()) =
            tokio::join!(connect_to(&state, &instance.base, Some(stored())), async {
                // The capabilities twice, the snapshot once.
                instance.reached(3).await;
                instance.open.send(true).unwrap();
            });
        connected.unwrap();
        let mut requests = instance.requests();
        requests.sort();
        assert_eq!(requests, ["/capabilities", "/capabilities", "/snapshot"]);
        assert!(state.view.lock().await.capabilities_loaded);
        assert_eq!(state.key.lock().await.as_deref(), Some("fixture-new-key"));
    }

    #[tokio::test]
    async fn requests_that_fail_together_replace_the_client_once() {
        use fixture::Reply::{Dead, Full};
        let dir = tempfile::tempdir().unwrap();
        let script: &[&[_]] = &[&[Dead], &[Full, Full, Full]];
        let (state, requests) = scripted_runtime(&dir, script, patient_client).await;
        let read = || call(&state, "GET", "/settlement/overview");
        let (a, b, c, ()) = tokio::join!(read(), read(), read(), refresh_with(&state, |_, _| {}));
        for result in [a, b, c] {
            result.unwrap();
        }
        assert_eq!(state.view.lock().await.failures, 1);
        assert_eq!(state.client().0, 2);
        assert_eq!(requests.lock().unwrap()[1..], ["1 /settlement/overview"; 3]);
    }

    async fn while_polling<T>(state: &Runtime, test: impl std::future::Future<Output = T>) -> T {
        tokio::select! {
            biased;
            result = test => result,
            () = poll_with(state, || true, |_, _| {}) => unreachable!(),
        }
    }

    #[tokio::test]
    async fn a_refresh_that_is_waited_for_returns_what_the_next_read_brought() {
        use fixture::Reply::{Dead, Full, NotModified, Unavailable};
        let dir = tempfile::tempdir().unwrap();
        let script: &[&[_]] = &[&[Full, NotModified, Unavailable, Dead], &[Full]];
        let (state, requests) = scripted_runtime(&dir, script, patient_client).await;
        while_polling(&state, async {
            // Two at once share a read.
            let (a, b) = tokio::join!(refresh_and_wait(&state), refresh_and_wait(&state));
            a.and(b).unwrap();
            assert!(state.view.lock().await.snapshot.is_some());
            refresh_and_wait(&state).await.unwrap();
            assert_eq!(requests.lock().unwrap().len(), 2);
            let refused = refresh_and_wait(&state).await.unwrap_err();
            assert_eq!(refused.message, "网关暂不可用 [503]");
            assert!(!state.view.lock().await.online);
            let broken = refresh_and_wait(&state).await.unwrap_err();
            assert_eq!(broken.code, "network_timeout");
            refresh_and_wait(&state).await.unwrap();
        })
        .await;
        assert!(state.view.lock().await.online);
        assert_eq!(requests.lock().unwrap().len(), 5);
    }

    #[tokio::test]
    async fn a_refresh_does_not_end_with_a_read_that_was_breaking_off_before() {
        use fixture::Reply::{Dead, Full};
        let dir = tempfile::tempdir().unwrap();
        let (state, requests) = scripted_runtime(&dir, &[&[Dead], &[Full]], patient_client).await;
        while_polling(&state, async {
            sent(&requests, 1).await;
            refresh_and_wait(&state).await.unwrap();
        })
        .await;
        assert_eq!(*requests.lock().unwrap(), ["0 /snapshot", "1 /snapshot"]);
    }

    #[tokio::test]
    async fn a_refresh_replaces_a_stuck_read_that_then_leaves_no_trace() {
        use fixture::Reply::{Dead, Full, Stall};
        const DEAD: &[&[fixture::Reply]] = &[&[Dead], &[Full]];
        const STALL: &[&[fixture::Reply]] = &[&[Stall], &[Full]];
        for script in [DEAD, STALL] {
            let dir = tempfile::tempdir().unwrap();
            let (mut state, requests) = scripted_runtime(&dir, script, patient_client).await;
            state.snapshot_limits.stall = Duration::from_millis(500);
            state.read_limits.stale = Duration::from_millis(50);
            while_polling(&state, async {
                sent(&requests, 1).await;
                tokio::time::sleep(state.read_limits.stale).await;
                refresh_and_wait(&state).await.unwrap();
                // By now the first read would have failed.
                tokio::time::sleep(Duration::from_millis(600)).await;
            })
            .await;
            assert_eq!(*requests.lock().unwrap(), ["0 /snapshot", "1 /snapshot"]);
            let view = state.view.lock().await;
            assert!(view.online && view.snapshot.is_some() && view.capabilities_loaded);
            assert_eq!(view.failures, 0);
            assert_eq!(state.client().0, 2);
            assert_eq!(logged_failures(&state), 0);
        }
    }

    #[tokio::test]
    async fn a_refresh_does_not_wait_for_a_read_of_the_connection_before() {
        use fixture::Reply::{Dead, Full};
        let dir = tempfile::tempdir().unwrap();
        let (mut state, requests) = scripted_runtime(&dir, &[&[Dead]], patient_client).await;
        state.snapshot_limits.headers = Duration::from_secs(60);
        let (next, _) = fixture::http2(&[&[Full, Full]]).await;
        while_polling(&state, async {
            let (before, ()) = tokio::join!(refresh_and_wait(&state), async {
                sent(&requests, 1).await;
                connect_to(&state, &next, Some(stored())).await.unwrap();
            });
            assert_eq!(before.unwrap_err().code, "connection_changed");
            tokio::time::timeout(Duration::from_secs(1), refresh_and_wait(&state))
                .await
                .expect("the read of the connection before is still in the way")
                .unwrap();
        })
        .await;
        assert_eq!(state.client().0, 1);
    }

    #[tokio::test]
    async fn a_refresh_is_answered_when_nothing_can_be_read() {
        use fixture::Reply::Dead;
        let refresh =
            async |state: &Runtime| refresh_and_wait(state).await.unwrap_err().code.clone();
        let dir = tempfile::tempdir().unwrap();
        let (mut state, requests) = scripted_runtime(&dir, &[&[Dead]], patient_client).await;
        // Nothing but what ends the wait below may end it.
        state.snapshot_limits.headers = Duration::from_secs(60);
        while_polling(&state, async {
            let (code, ()) = tokio::join!(refresh(&state), async {
                sent(&requests, 1).await;
                disconnect_with(&state, |_| stored(), |_| {}).await.unwrap();
            });
            assert_eq!(code, "connection_changed");
            // The polling is still busy with the previous connection.
            assert_eq!(refresh(&state).await, "missing_credentials");
        })
        .await;

        let (mut state, requests) = scripted_runtime(&dir, &[&[Dead]], patient_client).await;
        state.snapshot_limits.headers = Duration::from_secs(60);
        while_polling(&state, async {
            let (code, ()) = tokio::join!(refresh(&state), async {
                sent(&requests, 1).await;
                state.foreground.store(false, Ordering::SeqCst);
                state.read_epoch.send_modify(|epoch| *epoch += 1);
            });
            assert_eq!(code, "background");
            assert_eq!(refresh(&state).await, "background");
        })
        .await;
        assert_eq!(requests.lock().unwrap().len(), 1);

        let (mut state, _) = scripted_runtime(&dir, &[&[Dead]], patient_client).await;
        state.snapshot_limits.headers = Duration::from_secs(60);
        state.read_limits.total = Duration::from_millis(100);
        let code = while_polling(&state, refresh(&state)).await;
        assert_eq!(code, "network_timeout");
    }

    #[tokio::test]
    async fn one_dead_connection_does_not_take_the_app_offline() {
        use fixture::Reply::{Dead, Full};
        let (base, requests) = fixture::http2(&[&[Full, Dead], &[Full, Full]]).await;
        let dir = tempfile::tempdir().unwrap();
        let mut state = connected_runtime(&dir, &base).await;
        state.new_client = patient_client;
        state.renew_client(0);
        state.snapshot_limits.headers = Duration::from_millis(500);
        let published = AtomicU64::new(0);
        let refresh = || {
            refresh_with(&state, |view, _| {
                assert!(view.online);
                published.fetch_add(1, Ordering::SeqCst);
            })
        };
        refresh().await;
        assert_eq!(published.load(Ordering::SeqCst), 1);
        refresh().await;
        assert_eq!(state.view.lock().await.failures, 1);
        assert_eq!(published.load(Ordering::SeqCst), 1);
        refresh().await;
        refresh().await;
        let view = state.view.lock().await;
        assert!(view.online && view.capabilities_loaded && view.settlement);
        assert_eq!(view.failures, 0);
        // The capabilities are read again, but only once the snapshot came through.
        let mut requests = requests.lock().unwrap().clone();
        requests[3..].sort();
        assert_eq!(
            requests,
            [
                "0 /snapshot",
                "0 /snapshot",
                "1 /snapshot",
                "1 /capabilities",
                "1 /snapshot"
            ]
        );
    }

    #[tokio::test]
    async fn repeated_interruptions_go_offline_and_ask_for_nothing_but_the_snapshot() {
        let instance = fixture::Instance::new(false).await;
        let dir = tempfile::tempdir().unwrap();
        let mut state = connected_runtime(&dir, &instance.base).await;
        state.view.lock().await.capabilities_loaded = false;
        state.snapshot_limits.headers = Duration::from_millis(100);
        // The first read asks for both, like the first one after the start.
        state.new_client = || {
            reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_millis(100))
                .build()
        };
        state.renew_client(0);
        for (online, published) in [(true, 0), (false, 1), (false, 1)] {
            let count = AtomicU64::new(0);
            refresh_with(&state, |view, _| {
                assert_eq!(view.error, "连接超时");
                count.fetch_add(1, Ordering::SeqCst);
            })
            .await;
            assert_eq!(state.view.lock().await.online, online);
            assert_eq!(count.load(Ordering::SeqCst), published);
        }
        let mut requests = instance.requests();
        requests.sort();
        assert_eq!(
            requests,
            ["/capabilities", "/snapshot", "/snapshot", "/snapshot"]
        );
    }

    #[tokio::test]
    async fn a_read_cancelled_by_the_background_is_no_failure() {
        let instance = fixture::Instance::new(false).await;
        let dir = tempfile::tempdir().unwrap();
        let state = connected_runtime(&dir, &instance.base).await;
        state.view.lock().await.failures = 1;
        tokio::join!(
            refresh_with(&state, |_, _| panic!("nothing has changed")),
            async {
                instance.reached(1).await;
                // Back in the foreground before the read has noticed.
                state.read_epoch.send_modify(|epoch| *epoch += 1);
            }
        );
        let view = state.view.lock().await;
        assert!(view.online);
        assert_eq!(view.failures, 1);
    }

    #[tokio::test]
    async fn a_disconnect_during_an_attempt_leaves_nothing_of_it_behind() {
        let old = fixture::Instance::new(true).await;
        let new = fixture::Instance::new(false).await;
        let dir = tempfile::tempdir().unwrap();
        let state = connected_runtime(&dir, &old.base).await;
        let store = async { panic!("the key must not be saved") };
        let (connected, ()) = tokio::join!(connect_to(&state, &new.base, Some(store)), async {
            new.reached(2).await;
            // Until then the old instance answers as usual.
            let write = api_request_with(
                &state,
                "POST".into(),
                "/actions/bark-test".into(),
                None,
                None,
                Some(0),
            );
            assert_eq!(write.await.unwrap(), r#"{"message":"ok"}"#);
            disconnect_with(&state, |_| stored(), |view| assert!(!view.connected))
                .await
                .unwrap();
            new.open.send(true).unwrap();
        });
        assert_eq!(connected.unwrap_err().code, "connection_changed");
        assert_eq!(old.requests(), ["/actions/bark-test"]);
        let view = state.view.lock().await;
        assert!(!view.connected && view.snapshot.is_none());
        assert_eq!(view.connection_revision, 1);
        assert!(state.key.lock().await.is_none());
        let saved = saved_preferences(&state);
        assert_eq!(saved, view.preferences);
        assert_eq!(saved.connections, [saved_connection(&old.base)]);
        assert!(saved.base_url.is_empty());
    }

    #[tokio::test]
    async fn a_newer_attempt_wins_over_a_slower_older_one() {
        let slow = fixture::Instance::new(false).await;
        let quick = fixture::Instance::new(true).await;
        let dir = tempfile::tempdir().unwrap();
        let state = connected_runtime(&dir, "http://127.0.0.1:9").await;
        let store = async { panic!("the key must not be saved") };
        let (connected, ()) = tokio::join!(connect_to(&state, &slow.base, Some(store)), async {
            slow.reached(2).await;
            connect_to(&state, &quick.base, Some(stored()))
                .await
                .unwrap();
            slow.open.send(true).unwrap();
        });
        assert_eq!(connected.unwrap_err().code, "connection_changed");
        let view = state.view.lock().await;
        assert!(view.connected && view.online && view.settlement);
        assert_eq!(view.connection_revision, 1);
        assert_eq!(view.preferences.base_url, quick.base);
        assert_eq!(saved_preferences(&state), view.preferences);
        assert!(!view
            .preferences
            .connections
            .iter()
            .any(|item| item.base_url == slow.base));
    }

    #[tokio::test]
    async fn a_failed_attempt_leaves_the_old_instance_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let old = fixture::Instance::new(true).await;
        let state = connected_runtime(&dir, &old.base).await;
        // Nothing listens there.
        let failed = connect_to(&state, "http://127.0.0.1:9", Some(stored())).await;
        assert_eq!(failed.unwrap_err().code, "network_unavailable");
        refresh_with(&state, |view, _| {
            assert!(view.online);
            assert_eq!(view.connection_revision, 0);
        })
        .await;
        assert_eq!(old.requests(), ["/snapshot"]);
        assert_eq!(saved_preferences(&state).base_url, old.base);
    }

    #[tokio::test]
    async fn removing_another_instance_during_an_attempt_keeps_both_changes() {
        let new = fixture::Instance::new(false).await;
        let unused = "https://unused.example.invalid";
        let dir = tempfile::tempdir().unwrap();
        let state = saved_runtime(
            &dir,
            Preferences {
                connections: vec![saved_connection(unused)],
                ..Default::default()
            },
        )
        .await;
        let keys = std::sync::Mutex::new(std::collections::BTreeMap::from([(
            unused.to_owned(),
            "fixture-unused-key",
        )]));
        let store = async {
            keys.lock()
                .unwrap()
                .insert(new.base.clone(), "fixture-new-key");
            Ok(())
        };
        let (connected, ()) = tokio::join!(connect_to(&state, &new.base, Some(store)), async {
            new.reached(2).await;
            let refused = remove_connection_with(&state, &new.base, |_| stored()).await;
            assert!(refused.is_err());
            remove_connection_with(&state, unused, |target| {
                keys.lock().unwrap().remove(&target);
                stored()
            })
            .await
            .unwrap();
            new.open.send(true).unwrap();
        });
        connected.unwrap();
        let view = state.view.lock().await;
        assert!(view.connected && view.online);
        let bases: Vec<_> = view
            .preferences
            .connections
            .iter()
            .map(|item| item.base_url.as_str())
            .collect();
        assert_eq!(bases, [new.base.as_str()]);
        assert_eq!(saved_preferences(&state), view.preferences);
        let keys = keys.into_inner().unwrap();
        assert_eq!(keys.keys().collect::<Vec<_>>(), [&new.base]);
    }

    #[tokio::test]
    async fn a_write_from_the_previous_screen_reaches_neither_instance() {
        let old = fixture::Instance::new(true).await;
        let new = fixture::Instance::new(true).await;
        let dir = tempfile::tempdir().unwrap();
        let state = connected_runtime(&dir, &old.base).await;
        let write = |revision| {
            api_request_with(
                &state,
                "POST".into(),
                "/actions/bark-test".into(),
                None,
                None,
                revision,
            )
        };
        // While the new instance is being put in place, writes wait. This one does
        // not say which screen it comes from, so the time it came in decides.
        let placing = Notify::new();
        let store = async {
            placing.notify_one();
            tokio::time::sleep(Duration::from_millis(20)).await;
            Ok(())
        };
        let (connected, waiting) =
            tokio::join!(connect_to(&state, &new.base, Some(store)), async {
                placing.notified().await;
                tokio::join!(write(None), write(Some(0)))
            });
        connected.unwrap();
        // This one is sent afterwards, before the screen has caught up.
        for refused in [waiting.0, waiting.1, write(Some(0)).await] {
            assert_eq!(refused.unwrap_err().code, "connection_changed");
        }
        assert!(old.requests().is_empty());
        assert_eq!(new.requests().len(), 2);
        write(Some(1)).await.unwrap();
        assert_eq!(new.requests().last().unwrap(), "/actions/bark-test");
    }

    #[tokio::test]
    async fn concurrent_preference_changes_are_all_kept() {
        let unused = "https://unused.example.invalid";
        const KEPT: &str = "https://kept.example.invalid";
        let dir = tempfile::tempdir().unwrap();
        let state = saved_runtime(
            &dir,
            Preferences {
                connections: vec![saved_connection(unused), saved_connection(KEPT)],
                ..Default::default()
            },
        )
        .await;
        let change = async |change: fn(&mut Preferences)| {
            let changed = update_preferences(&state, |prefs| {
                change(prefs);
                Ok(())
            });
            drop(changed.await.unwrap());
        };
        let (removed, ..) = tokio::join!(
            remove_connection_with(&state, unused, |_| stored()),
            change(|prefs| prefs.pinned = true),
            change(|prefs| prefs.record_columns = Some(vec!["model".into()])),
            change(|prefs| prefs.model_test_concurrency = Some(3)),
            change(|prefs| upsert_connection(prefs, KEPT, Some("主力"))),
        );
        removed.unwrap();
        let prefs = saved_preferences(&state);
        assert_eq!(prefs, state.view.lock().await.preferences);
        assert!(prefs.pinned);
        assert_eq!(prefs.record_columns, Some(vec!["model".into()]));
        assert_eq!(prefs.model_test_concurrency, Some(3));
        assert_eq!(
            prefs.connections,
            [SavedConnection {
                name: "主力".into(),
                base_url: KEPT.into()
            }]
        );
    }

    #[tokio::test]
    async fn a_disconnect_that_cannot_be_saved_still_shows_as_one() {
        let dir = tempfile::tempdir().unwrap();
        let base = "https://alpha.example.invalid";
        let mut state = connected_runtime(&dir, base).await;
        // A file where the directory should be.
        state.path = state.path.join("preferences.json");
        let published = AtomicBool::new(false);
        let result = disconnect_with(
            &state,
            |_| stored(),
            |view| {
                assert!(!view.connected && !view.online && view.snapshot.is_none());
                assert_eq!(view.connection_revision, 1);
                // As it is on disk.
                assert_eq!(view.preferences.base_url, base);
                published.store(true, Ordering::SeqCst);
            },
        )
        .await;
        assert_eq!(result.unwrap_err().message, "无法保存设置");
        assert!(published.load(Ordering::SeqCst));
        assert!(state.key.lock().await.is_none());
    }

    #[test]
    fn damaged_preferences_are_kept_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        assert_eq!(
            load_preferences(&path),
            (Preferences::default(), String::new())
        );

        let older = r#"{"base_url":"https://example.invalid","model_test_preferences":{"https://example.invalid:7":{"engine":"modeltrace","sample_count":3}}}"#;
        std::fs::write(&path, older).unwrap();
        let (prefs, error) = load_preferences(&path);
        assert!(error.is_empty());
        assert_eq!(prefs.base_url, "https://example.invalid");
        assert_eq!(
            prefs.model_test_preferences["https://example.invalid:7"].sample_count,
            3
        );

        let damaged = &older[..older.len() / 2];
        std::fs::write(&path, damaged).unwrap();
        let (prefs, error) = load_preferences(&path);
        assert_eq!(prefs, Preferences::default());
        assert!(!path.exists());
        let kept = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap())
            .collect::<Vec<_>>();
        assert_eq!(kept.len(), 1);
        assert_eq!(std::fs::read_to_string(kept[0].path()).unwrap(), damaged);
        assert!(error.contains(kept[0].file_name().to_str().unwrap()));
    }

    #[test]
    fn settlement_capability_reaches_the_view_state_and_its_broadcast() {
        let mut view = ViewState::default();
        let mut last = None;
        assert!(should_emit_webview_state(&mut last, &view));
        apply_capabilities(&mut view, &serde_json::json!({"settlement": true}));
        assert!(view.settlement);
        assert_eq!(serde_json::to_value(&view).unwrap()["settlement"], true);
        assert!(should_emit_webview_state(&mut last, &view));
        // A server without the flag, or one with settlement disabled, reports false.
        for capabilities in [
            serde_json::json!({"key_quota_fast_read": true}),
            serde_json::json!({"settlement": false}),
        ] {
            view.settlement = true;
            apply_capabilities(&mut view, &capabilities);
            assert!(!view.settlement);
        }
        assert!(should_emit_webview_state(&mut last, &view));
    }

    #[test]
    fn sub2api_github_url_allowlist_accepts_releases_and_source_blobs_only() {
        assert!(allowed_sub2api_github_url(
            "https://github.com/Wei-Shaw/sub2api/releases"
        ));
        assert!(allowed_sub2api_github_url(
            "https://github.com/Wei-Shaw/sub2api/releases/tag/v1.0.0"
        ));
        assert!(allowed_sub2api_github_url(
            "https://github.com/Wei-Shaw/sub2api/blob/34899726/backend/internal/config/config.go#L759"
        ));
        for rejected in [
            "http://github.com/Wei-Shaw/sub2api/releases",
            "https://evil.example/Wei-Shaw/sub2api/releases",
            "https://github.com/other/repo/blob/main/config.go",
            "https://github.com/Wei-Shaw/sub2api/releases?redirect=evil",
            "https://user@github.com/Wei-Shaw/sub2api/releases",
        ] {
            assert!(
                !allowed_sub2api_github_url(rejected),
                "must reject {rejected}"
            );
        }
    }
}
