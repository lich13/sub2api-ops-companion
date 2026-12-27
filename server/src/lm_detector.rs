//! Paired, immutable LM Detector resources. SDK networking is deliberately unused.
use crate::{
    compat::{sha256, string},
    error::{Error, Result},
    settings::Settings,
    store::{valid_object, Store},
    tokenizer,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, Weak},
    time::{Duration, Instant},
};

pub const ENGINE: &str = "lm_detector";
/// The pins of earlier builds. The current one, `REVISION`, is the bundled
/// manifest's, which the build writes out beside the bundled data's dates.
const PREVIOUS_BUNDLED_REVISIONS: &[&str] = &[
    "fd9b4caf6feafbec64d45a1552432515bf4efa39",
    "7663b6580cb6c9123da72e9218e700537544f1db",
    "f920cfe2ff0bab94989ce01ac061e21425b6e321",
    "33fb43f26670be0ed7817ab13e5c4c4731ccb76a",
    "6060f691bd8190b71dbf5300bb80d6233fa82fca",
    "c111a9137e411293d4e1e34f75f2a73fb5c61896",
];
/// How long the active bank stays loaded with nothing using it.
pub const IDLE_TTL: Duration = Duration::from_secs(15 * 60);
const COMPACT_BANK_FILE: &str = "unified_bank.compact.json";
const FILES: [(&str, &[u8], usize); 3] = [
    (
        "unified_bank.json",
        include_bytes!(concat!(env!("OUT_DIR"), "/unified_bank.compact.json.gz")),
        64 * 1024 * 1024,
    ),
    (
        "shared_detector.bin",
        include_bytes!(concat!(env!("OUT_DIR"), "/shared_detector.bin.gz")),
        32 * 1024 * 1024,
    ),
    (
        "tokenizer_bank.json",
        include_bytes!(concat!(env!("OUT_DIR"), "/tokenizer_bank.json.gz")),
        2 * 1024 * 1024,
    ),
];
include!(concat!(env!("OUT_DIR"), "/lm-detector-meta.rs"));

pub fn manifest() -> Value {
    serde_json::from_str(include_str!("../resources/lm-detector/manifest.json"))
        .expect("bundled manifest")
}
fn gunzip_bytes(compressed: &[u8]) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(compressed)
        .read_to_end(&mut out)
        .map_err(|_| unavailable())?;
    Ok(out)
}
/// The id git gives a file of these bytes, which is how upstream's tree names it.
pub fn git_blob_digest(raw: &[u8]) -> String {
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", raw.len()));
    hash.update(raw);
    format!("{:x}", hash.finalize())
}
fn github_client() -> &'static reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .pool_idle_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(2)
            .user_agent(concat!("Sub2Ops/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("github sync HTTP client")
    });
    &CLIENT
}
fn valid_revision(v: &str) -> bool {
    v.len() == 40
        && v.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn unavailable() -> Error {
    Error::new(503, "LM Detector 指纹库无效或不兼容，请更新指纹库或服务端")
}
fn unreadable() -> Error {
    Error::new(409, "上游指纹库格式已变化，请升级服务端；当前指纹库已保留")
}
/// Whether a file of upstream's decides how a reply is scored. Of its SDK,
/// the entry point, loader and error type are this build's own or unread by
/// the scoring, and the transport is left out; of the shared sources, the
/// tokenizer's are the ones ported here.
fn scored(path: &str) -> bool {
    match path.strip_prefix("sdk/rust/src/") {
        Some(file) => !["data.rs", "error.rs", "lib.rs", "request.rs", "sample.rs"].contains(&file),
        None => path.starts_with("shared/tokenizer-") && path.ends_with(".ts"),
    }
}
/// How this build's scoring stands to upstream's at a revision. The two
/// agree with the very files upstream scored the data with, in the SDK
/// version this build pins: the version stands for the SDK's files no id is
/// pinned of, its entry point and loader, which this build has its own of.
/// With other files, another version, or none recorded (a revision an
/// earlier build downloaded, or a package that writes no version out) the
/// data still loads and is scored, by the SDK this build pins, and what a
/// report then says is no ground for automatic disposition.
fn compat(algorithm: &Value, sdk: &Value) -> Value {
    let pinned = manifest();
    let upstream: serde_json::Map<_, _> = algorithm
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(path, _)| scored(path))
        .map(|(path, blob)| (path.clone(), blob.clone()))
        .collect();
    let exact = pinned["algorithm"].as_object() == Some(&upstream)
        && sdk.is_string()
        && pinned["sdk"] == *sdk;
    json!({"exact": exact, "sdk": pinned["sdk"], "upstream_sdk": sdk.as_str()})
}
/// Whether the bundled data was built after data built at `built_at`.
fn superseded(built_at: &Value) -> bool {
    crate::compat::parse_datetime_text(BUNDLED_LM_BUILT_AT)
        .zip(crate::compat::parse_datetime(built_at))
        .is_some_and(|(bundled, cached)| bundled > cached)
}

/// The fields of upstream's bank that the SDK reads, which is all that is
/// kept of it: as built in, where `scripts/sync_fingerprints.py` writes the
/// same bytes, and of a download.
#[derive(serde::Deserialize, serde::Serialize)]
struct CompactBank {
    built_at: Value,
    models: Vec<CompactModel>,
}
#[derive(serde::Deserialize, serde::Serialize)]
struct CompactModel {
    id: Value,
    display_name: Value,
    family: Value,
    family_name: Value,
    response_count: Value,
}
fn compact_unified_bank(raw: &[u8]) -> Result<Vec<u8>> {
    let bank: CompactBank = serde_json::from_slice(raw).map_err(|_| unavailable())?;
    serde_json::to_vec(&bank).map_err(|_| unavailable())
}

fn public_files_metadata(files: &Value) -> Value {
    let Some(map) = files.as_object() else {
        return files.clone();
    };
    let mut cleaned = map.clone();
    for entry in cleaned.values_mut() {
        if let Some(obj) = entry.as_object_mut() {
            obj.shift_remove("compact_sha256");
        }
    }
    Value::Object(cleaned)
}

fn disk_file_name(name: &'static str, meta: &Value) -> &'static str {
    if name == "unified_bank.json"
        && meta["files"]["unified_bank.json"]
            .get("compact_sha256")
            .is_some()
    {
        COMPACT_BANK_FILE
    } else {
        name
    }
}

pub struct Snapshot {
    pub detector: lmfpd::Detector,
    pub tokenizer: tokenizer::Bank,
    merged_models: BTreeSet<String>,
    pub version: Value,
}
impl Snapshot {
    /// The bundled data as a downloaded revision's manifest would name it:
    /// upstream's files, and the scoring files and SDK version this build pins.
    fn bundled_meta() -> Value {
        let bundled = manifest();
        let files: serde_json::Map<String, Value> = FILES
            .iter()
            .map(|(name, _, _)| {
                (
                    (*name).into(),
                    bundled["files"][format!("data/{name}")].clone(),
                )
            })
            .collect();
        json!({"revision":REVISION,"files":files,"algorithm":bundled["algorithm"],"sdk":bundled["sdk"]})
    }
    /// What a job records of the bank it runs on: the data, the analyzer of
    /// this build, and how that stands to the files upstream scored it with.
    fn version(meta: &Value, built_at: &str, tokenizer_built_at: &str) -> Value {
        json!({
            "revision": meta["revision"],
            "sha256": meta["files"]["shared_detector.bin"]["sha256"],
            "files": public_files_metadata(&meta["files"]),
            "built_at": built_at,
            "tokenizer_built_at": tokenizer_built_at,
            "analyzer_version": manifest()["analyzer_version"],
            "compat": compat(&meta["algorithm"], &meta["sdk"]),
        })
    }
    fn bundled_version() -> Value {
        Self::version(
            &Self::bundled_meta(),
            BUNDLED_LM_BUILT_AT,
            BUNDLED_LM_TOKENIZER_BUILT_AT,
        )
    }
    /// The models the bank tells apart, by upstream's id and name.
    pub(crate) fn models(&self) -> Value {
        self.detector
            .models()
            .iter()
            .map(|model| json!({"id":model.id,"name":model.display_name}))
            .collect()
    }
    /// The version and models of a downloaded revision, read without
    /// building its detector.
    fn verify_and_read_metadata(path: &Path, meta: &Value) -> Result<(Value, Value)> {
        #[derive(serde::Deserialize)]
        struct Model {
            id: String,
            display_name: String,
        }
        #[derive(serde::Deserialize)]
        struct BankHeader {
            built_at: String,
            models: Vec<Model>,
        }
        #[derive(serde::Deserialize)]
        struct GeneratedAtHeader {
            generated_at: String,
        }
        let bank_bytes = std::fs::read(path.join(disk_file_name("unified_bank.json", meta)))
            .map_err(|_| unavailable())?;
        let detector_bytes =
            std::fs::read(path.join("shared_detector.bin")).map_err(|_| unavailable())?;
        let tokenizer_bytes =
            std::fs::read(path.join("tokenizer_bank.json")).map_err(|_| unavailable())?;
        for ((name, _, limit), bytes) in
            FILES
                .into_iter()
                .zip([&bank_bytes[..], &detector_bytes[..], &tokenizer_bytes[..]])
        {
            let expected = meta["files"][name]
                .get("compact_sha256")
                .unwrap_or(&meta["files"][name]["sha256"]);
            if bytes.len() > limit || expected.as_str() != Some(sha256(bytes).as_str()) {
                return Err(unavailable());
            }
        }
        let bank_hdr: BankHeader =
            serde_json::from_slice(&bank_bytes).map_err(|_| unavailable())?;
        let tok_hdr: GeneratedAtHeader =
            serde_json::from_slice(&tokenizer_bytes).map_err(|_| unavailable())?;
        Ok((
            Self::version(meta, &bank_hdr.built_at, &tok_hdr.generated_at),
            bank_hdr
                .models
                .into_iter()
                .map(|model| json!({"id":model.id,"name":model.display_name}))
                .collect(),
        ))
    }
    fn bundled() -> Result<Self> {
        let bank_bytes = gunzip_bytes(FILES[0].1)?;
        let detector_bytes = gunzip_bytes(FILES[1].1)?;
        let tokenizer_bytes = gunzip_bytes(FILES[2].1)?;
        Self::load_bytes(
            &bank_bytes,
            &detector_bytes,
            &tokenizer_bytes,
            &Self::bundled_meta(),
        )
    }
    fn load_bytes(
        bank_bytes: &[u8],
        detector_bytes: &[u8],
        tokenizer_bytes: &[u8],
        meta: &Value,
    ) -> Result<Self> {
        for ((name, _, limit), bytes) in
            FILES
                .into_iter()
                .zip([bank_bytes, detector_bytes, tokenizer_bytes])
        {
            let expected = meta["files"][name]
                .get("compact_sha256")
                .unwrap_or(&meta["files"][name]["sha256"]);
            if bytes.len() > limit || expected.as_str() != Some(sha256(bytes).as_str()) {
                return Err(unavailable());
            }
        }
        let detector =
            lmfpd::Detector::load_bytes(bank_bytes, detector_bytes).map_err(|_| unavailable())?;
        let models = detector.models();
        if models.is_empty() || models.len() > 256 {
            return Err(unavailable());
        }
        let merged_models = models
            .iter()
            .filter(|m| m.display_name.contains('/'))
            .map(|m| m.id.clone())
            .collect();
        let tokenizer = tokenizer::Bank::parse(tokenizer_bytes)?;
        let version = Self::version(meta, detector.built_at(), tokenizer.built_at());
        Ok(Self {
            detector,
            tokenizer,
            merged_models,
            version,
        })
    }
    fn load(path: &Path, meta: &Value) -> Result<Self> {
        let bank_bytes = std::fs::read(path.join(disk_file_name("unified_bank.json", meta)))
            .map_err(|_| unavailable())?;
        let detector_bytes =
            std::fs::read(path.join("shared_detector.bin")).map_err(|_| unavailable())?;
        let tokenizer_bytes =
            std::fs::read(path.join("tokenizer_bank.json")).map_err(|_| unavailable())?;
        Self::load_bytes(&bank_bytes, &detector_bytes, &tokenizer_bytes, meta)
    }
    pub fn analyze(
        &self,
        samples: &BTreeMap<usize, String>,
        challenges: &[(usize, String)],
    ) -> Result<Value> {
        let outputs = samples
            .iter()
            .map(|(i, text)| lmfpd::Output {
                text: text.clone(),
                expected_count: challenges[*i].0 as u64,
            })
            .collect::<Vec<_>>();
        let mut report = serde_json::to_value(
            self.detector
                .analyze(&outputs, false)
                .map_err(|_| unavailable())?,
        )?;
        report["merged_class"] = json!(self.merged(string(&report["prediction"])));
        Ok(report)
    }
    fn merged(&self, id: &str) -> bool {
        self.merged_models.contains(id)
    }
}
/// The state of a bank with nothing downloaded: the bundled revision, and
/// nothing to say of an update.
fn bundled_state() -> Value {
    json!({"revision":REVISION,"checked_at":null,"synced_at":null,"error":""})
}
#[derive(Default)]
struct Snapshots {
    active: Option<Arc<Snapshot>>,
    last_used: Option<Instant>,
    history: BTreeMap<String, Weak<Snapshot>>,
}
#[derive(Clone)]
pub struct Bank {
    pub(crate) clock: crate::compat::WallClock,
    state: Store,
    jobs: Store,
    root: PathBuf,
    snapshots: Arc<Mutex<Snapshots>>,
    /// Held to load a revision or to change the files of one. What only looks
    /// at `snapshots` does not wait for that.
    loading: Arc<Mutex<()>>,
    sync_lock: Arc<tokio::sync::Mutex<()>>,
    sync_error: Arc<Mutex<Option<String>>>,
    tasks: crate::tasks::Tasks,
}
impl Bank {
    pub fn new(
        settings: Arc<Settings>,
        supervisor: crate::supervision::Supervisor,
        jobs: Store,
    ) -> Self {
        let root = settings.data_dir().join("lm-detector");
        Self {
            clock: Arc::new(chrono::Utc::now),
            state: Store::new(root.join("state.json"), bundled_state(), valid_object),
            root,
            jobs,
            snapshots: Arc::new(Mutex::new(Snapshots::default())),
            loading: Arc::new(Mutex::new(())),
            sync_lock: Arc::new(tokio::sync::Mutex::new(())),
            sync_error: Arc::new(Mutex::new(None)),
            tasks: crate::tasks::Tasks::supervised(supervisor),
        }
    }
    pub fn revision(&self) -> Result<String> {
        let state = self.state.read_shared()?;
        let revision = string(&state["revision"]);
        if !valid_revision(revision) {
            return Err(unavailable());
        }
        Ok(revision.into())
    }
    pub fn evict_idle(&self, max_age: Duration) {
        let mut cache = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
        if cache.active.is_some() && cache.last_used.is_none_or(|used| used.elapsed() >= max_age) {
            cache.active = None;
            cache.last_used = None;
        }
        cache
            .history
            .retain(|_, snapshot| snapshot.strong_count() > 0);
    }
    pub fn snapshot(&self, revision: &str) -> Result<Arc<Snapshot>> {
        if !valid_revision(revision) {
            return Err(unavailable());
        }
        if let Some(snapshot) = self.loaded(revision)? {
            return Ok(snapshot);
        }
        let _loading = self.loading.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(snapshot) = self.loaded(revision)? {
            return Ok(snapshot);
        }
        let path = self.root.join(revision);
        let loaded = if revision == REVISION {
            Arc::new(Snapshot::bundled()?)
        } else {
            Arc::new(Snapshot::load(&path, &cached_meta(&path, revision)?)?)
        };
        let mut cache = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
        cache
            .history
            .insert(revision.into(), Arc::downgrade(&loaded));
        if self.revision().is_ok_and(|active| active == revision) {
            cache.active = Some(loaded.clone());
            cache.last_used = Some(Instant::now());
        }
        Ok(loaded)
    }
    /// A revision that is loaded already, which counts as a use of it.
    fn loaded(&self, revision: &str) -> Result<Option<Arc<Snapshot>>> {
        let mut cache = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
        let active = self.revision()?;
        cache.active = cache.history.get(&active).and_then(Weak::upgrade);
        cache
            .history
            .retain(|_, snapshot| snapshot.strong_count() > 0);
        let snapshot = cache.history.get(revision).and_then(Weak::upgrade);
        if snapshot.is_some() && revision == active {
            cache.last_used = Some(Instant::now());
        }
        Ok(snapshot)
    }
    /// The version and models of a revision, without loading it.
    async fn metadata(&self, revision: String) -> Result<(Value, Value)> {
        if !valid_revision(&revision) {
            return Err(unavailable());
        }
        {
            let cache = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(snapshot) = cache.history.get(&revision).and_then(Weak::upgrade) {
                return Ok((snapshot.version.clone(), snapshot.models()));
            }
        }
        let path = self.root.join(&revision);
        if revision == REVISION {
            return Ok((Snapshot::bundled_version(), manifest()["models"].take()));
        }
        crate::supervision::join(tokio::task::spawn_blocking(move || {
            Snapshot::verify_and_read_metadata(&path, &cached_meta(&path, &revision)?)
        }))
        .await
        .map_err(|_| unavailable())?
    }
    /// The version and models of the bank a new job would run on, without
    /// loading it or counting as a use. A download that no longer reads is
    /// given up here as well: see `active`.
    async fn active_metadata(&self) -> Result<(Value, Value)> {
        let revision = self.revision()?;
        match self.metadata(revision.clone()).await {
            Err(_) if revision != REVISION => {
                self.adopt_bundled(&revision)?;
                self.metadata(self.revision()?).await
            }
            read => read,
        }
    }
    /// The models a new job could tell apart, by upstream's id and name.
    pub(crate) async fn models(&self) -> Result<Value> {
        Ok(self.active_metadata().await?.1)
    }
    pub async fn load(&self, revision: String) -> Result<Arc<Snapshot>> {
        let this = self.clone();
        crate::supervision::join(tokio::task::spawn_blocking(move || {
            this.snapshot(&revision)
        }))
        .await
        .map_err(|_| unavailable())?
    }
    /// The bank a new job runs on. A download that can no longer be read is
    /// given up for the bundled data, as at startup, rather than failing
    /// every job until someone updates.
    pub async fn active(&self) -> Result<Arc<Snapshot>> {
        let this = self.clone();
        crate::supervision::join(tokio::task::spawn_blocking(move || {
            let revision = this.revision()?;
            match this.snapshot(&revision) {
                Err(_) if revision != REVISION => {
                    this.adopt_bundled(&revision)?;
                    this.snapshot(REVISION)
                }
                loaded => loaded,
            }
        }))
        .await
        .map_err(|_| unavailable())?
    }
    /// Goes back to the bundled data: the download is given up, and with it
    /// what the last update left to show. Jobs under way, and those that can
    /// be retried, keep the revision they began with.
    pub async fn restore(&self) -> Result<Value> {
        {
            let _lock = self
                .sync_lock
                .try_lock()
                .map_err(|_| Error::new(409, "指纹库正在更新"))?;
            let this = self.clone();
            crate::supervision::join(tokio::task::spawn_blocking(move || {
                let revision = this.revision()?;
                this.adopt_bundled(&revision)?;
                *this.sync_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
                Ok::<_, Error>(())
            }))
            .await
            .map_err(|_| unavailable())??;
        }
        self.public().await
    }
    /// Saved state moves to the bundled revision at startup when it names a pin
    /// of an earlier build, or a downloaded revision that this build cannot read
    /// or whose data was built before the bundled data: kept, such a cache would
    /// be refused, or hide the newer bundled models, at every use. One that reads
    /// and is no older stays in use, marked by how the scoring files upstream had
    /// at it stand to the pinned ones. A move drops what the last check said of
    /// the revision left behind and reclaims cached directories that no job pins.
    pub fn migrate_bundled(&self) -> Result<()> {
        let Ok(revision) = self.revision() else {
            return Ok(());
        };
        if revision == REVISION
            || !PREVIOUS_BUNDLED_REVISIONS.contains(&revision.as_str())
                && self.cache_stays(&revision)
        {
            return Ok(());
        }
        self.adopt_bundled(&revision)
    }
    /// Moves the state from a revision to the bundled one, unless an update
    /// has moved it since, and reclaims the downloads nothing refers to.
    fn adopt_bundled(&self, from: &str) -> Result<()> {
        let moved = self.state.transaction(|state| {
            if state["revision"] != from {
                return Ok(false);
            }
            *state = bundled_state();
            Ok(true)
        })?;
        if moved {
            let keep = {
                // What is being loaded is kept as well.
                let _loading = self.loading.lock().unwrap_or_else(|e| e.into_inner());
                let mut cache = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
                cache.active = None;
                cache.last_used = None;
                cache
                    .history
                    .retain(|_, snapshot| snapshot.strong_count() > 0);
                cache.history.keys().cloned().collect()
            };
            if self.prune_revisions(keep).is_err() {
                eprintln!("LM Detector 旧库清理失败");
            }
        }
        Ok(())
    }
    /// Whether this build's SDK reads a downloaded revision and its data was
    /// not built before the bundled data.
    fn cache_stays(&self, revision: &str) -> bool {
        let path = self.root.join(revision);
        cached_meta(&path, revision)
            .and_then(|meta| Snapshot::load(&path, &meta))
            .is_ok_and(|snapshot| !superseded(&snapshot.version["built_at"]))
    }
    pub async fn public(&self) -> Result<Value> {
        let (version, models) = self.active_metadata().await?;
        let state = self.state.read_shared()?;
        let syncing = self.sync_lock.try_lock().is_err();
        let sync_error = self
            .sync_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (error, result) = match sync_error {
            // What the last update came to says nothing of the one under way.
            _ if syncing => (json!(""), Value::Null),
            Some(err) => (Value::String(err), Value::String("failed".into())),
            None => (state["error"].clone(), state["result"].clone()),
        };
        Ok(json!({
            "source": if version["revision"] == REVISION { "bundled" } else { "remote" },
            "version": version,
            "models": models,
            "checked_at": state["checked_at"],
            "synced_at": state["synced_at"],
            "error": error,
            "result": result,
            "status": if syncing { "syncing" } else { "idle" },
        }))
    }
    /// Starts an update to upstream's latest commit. The bank is updated
    /// when asked and at no other time.
    pub async fn request_sync(&self) -> Result<Value> {
        self.start_sync()?;
        self.public().await
    }
    fn start_sync(&self) -> Result<()> {
        let lock = self
            .sync_lock
            .clone()
            .try_lock_owned()
            .map_err(|_| Error::new(409, "指纹库正在更新"))?;
        let this = self.clone();
        *self.sync_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.tasks.spawn(async move {
            let result = tokio::time::timeout(Duration::from_secs(180), this.download())
                .await
                .unwrap_or_else(|_| Err(Error::new(504, "指纹库更新超时，当前版本已保留")));
            let recorded = this.state.transaction(|state| {
                state["checked_at"] = crate::compat::datetime((this.clock)()).into();
                state["error"] = result
                    .as_ref()
                    .err()
                    .map(|e| crate::security::safe_error(&e.detail, 200))
                    .unwrap_or_default()
                    .into();
                state["result"] = match result {
                    Err(_) => "failed",
                    Ok(true) => "updated",
                    Ok(false) => "up-to-date",
                }
                .into();
                Ok(())
            });
            if recorded.is_err() {
                *this.sync_error.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some("指纹库更新状态无法保存，请检查服务端存储后重试".into());
            }
            drop(lock);
        })
    }
    pub async fn close(&self, seconds: u64) {
        self.tasks.close(seconds).await;
    }
    /// Whether upstream's latest commit was installed: it is not where it is
    /// the one in use, or its data was built before the bundled data.
    async fn download(&self) -> Result<bool> {
        // The API is addressed by repository id, which outlives upstream renames
        // (Ikaleio/dubias, formerly Ikaleio/lm-detector); raw files have no such form.
        self.download_from(
            github_client(),
            "https://api.github.com/repositories/1368475153",
            "https://raw.githubusercontent.com/Ikaleio/dubias",
        )
        .await
    }
    async fn download_from(&self, client: &reqwest::Client, api: &str, raw: &str) -> Result<bool> {
        // A download that no longer reads is given up first, so that it is
        // fetched again rather than taken for the latest.
        let active = self.active().await?;
        let head: Value = serde_json::from_slice(
            &fetch(client, &format!("{api}/commits/main"), 2 * 1024 * 1024).await?,
        )
        .map_err(|_| unavailable())?;
        let revision = string(&head["sha"]);
        if !valid_revision(revision) {
            return Err(unavailable());
        }
        if active.version["revision"] == revision {
            return Ok(false);
        }
        // Resolve only the data and algorithm directories: the full repository tree can be much larger than the data itself.
        let root = tree(client, api, revision).await?;
        let data = tree(client, api, &tree_entry(&root, "data", "tree")?).await?;
        let shared = tree(client, api, &tree_entry(&root, "shared", "tree")?).await?;
        let sdk = tree(client, api, &tree_entry(&root, "sdk", "tree")?).await?;
        let rust = tree(client, api, &tree_entry(&sdk, "rust", "tree")?).await?;
        // The files upstream scores this data with are recorded as they are,
        // whether or not they are the ones this build pins: what differs is
        // shown as such, and only data that cannot be read is refused.
        let algorithm: serde_json::Map<String, Value> =
            files(client, api, &tree_entry(&rust, "src", "tree")?)
                .await?
                .into_iter()
                .map(|(path, blob)| (format!("sdk/rust/src/{path}"), blob))
                .chain(
                    shared["tree"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|entry| entry["type"] == "blob")
                        .filter_map(|entry| {
                            Some((
                                format!("shared/{}", entry["path"].as_str()?),
                                entry["sha"].as_str()?.to_owned(),
                            ))
                        }),
                )
                .filter(|(path, _)| scored(path))
                .map(|(path, blob)| (path, json!(blob)))
                .collect();
        let algorithm = Value::Object(algorithm);
        // Which SDK upstream's is its package says. Where that cannot be told
        // the data is none the worse: no version is recorded, and the revision
        // is marked as scored by an SDK that is not known to be this build's.
        let package = fetch(
            client,
            &format!("{raw}/{revision}/sdk/rust/Cargo.toml"),
            64 * 1024,
        )
        .await?;
        if git_blob_digest(&package) != tree_entry(&rust, "Cargo.toml", "blob")? {
            return Err(unavailable());
        }
        let sdk = json!(std::str::from_utf8(&package).ok().and_then(package_version));
        let blobs = FILES
            .iter()
            .map(|(name, _, _)| tree_entry(&data, name, "blob"))
            .collect::<Result<Vec<_>>>()?;
        std::fs::create_dir_all(&self.root)?;
        let stage = tempfile::tempdir_in(&self.root)?;
        let mut files = json!({});
        for ((name, _, limit), blob) in FILES.into_iter().zip(blobs) {
            let bytes = fetch(client, &format!("{raw}/{revision}/data/{name}"), limit).await?;
            if git_blob_digest(&bytes) != blob {
                return Err(unavailable());
            }
            let mut entry = json!({"sha256":sha256(&bytes),"git_blob":blob,"bytes":bytes.len()});
            let (disk_name, disk_bytes) = if name == "unified_bank.json" {
                let compact = compact_unified_bank(&bytes)?;
                entry["compact_sha256"] = sha256(&compact).into();
                (COMPACT_BANK_FILE, compact)
            } else {
                (name, bytes)
            };
            files[name] = entry;
            std::fs::write(stage.path().join(disk_name), disk_bytes)?;
        }
        let meta = json!({"revision":revision,"files":files,"algorithm":algorithm,"sdk":sdk});
        self.activate(stage, meta).await
    }
    async fn activate(&self, stage: tempfile::TempDir, meta: Value) -> Result<bool> {
        let revision = string(&meta["revision"]);
        if !valid_revision(revision) {
            return Err(unavailable());
        }
        std::fs::write(
            stage.path().join("manifest.json"),
            serde_json::to_vec(&meta)?,
        )?;
        // What was staged is upstream's own files, each checked against its
        // tree: data this build's SDK cannot read is in a layout it does not
        // know, and the data in use stays.
        let path = stage.path().to_path_buf();
        let check = meta.clone();
        let snapshot = crate::supervision::join(tokio::task::spawn_blocking(move || {
            Snapshot::load(&path, &check)
        }))
        .await
        .map_err(|_| unavailable())?
        .map_err(|_| unreadable())?;
        // Data built before the bundled data is not put in its place.
        if superseded(&snapshot.version["built_at"]) {
            return Ok(false);
        }
        std::fs::create_dir_all(&self.root)?;
        // A copy of the revision left here, damaged or written by an earlier
        // build, gives way to the one just read and goes with this directory.
        let replaced = tempfile::tempdir_in(&self.root)?;
        {
            let _loading = self.loading.lock().unwrap_or_else(|e| e.into_inner());
            let dest = self.root.join(revision);
            if dest.exists() {
                std::fs::rename(&dest, replaced.path().join(revision))?;
            }
            std::fs::rename(stage.path(), &dest)?;
        }
        let previous = self.state.transaction(|state| {
            let previous = string(&state["revision"]).to_owned();
            state["revision"] = revision.into();
            state["synced_at"] = crate::compat::datetime((self.clock)()).into();
            Ok(previous)
        })?;
        let mut keep: BTreeSet<String> = {
            let mut cache = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
            let snapshot = Arc::new(snapshot);
            cache
                .history
                .insert(revision.into(), Arc::downgrade(&snapshot));
            cache.active = Some(snapshot);
            cache.last_used = Some(Instant::now());
            cache
                .history
                .retain(|_, snapshot| snapshot.strong_count() > 0);
            cache.history.keys().cloned().collect()
        };
        keep.insert(previous);
        keep.insert(revision.into());
        let bank = self.clone();
        let cleanup = tokio::task::spawn_blocking(move || bank.prune_revisions(keep));
        if !matches!(crate::supervision::join(cleanup).await, Ok(Ok(()))) {
            eprintln!("LM Detector 旧库清理失败");
        }
        Ok(true)
    }

    fn prune_revisions(&self, mut keep: BTreeSet<String>) -> Result<()> {
        let jobs = self.jobs.read_shared()?;
        for source in ["jobs", "accounts"] {
            for job in jobs[source]
                .as_object()
                .into_iter()
                .flat_map(|map| map.values())
            {
                if crate::model_tests::ACTIVE.contains(&string(&job["status"]))
                    || job["status"] == "needs_confirmation"
                    || job["can_retry"] == true
                {
                    keep.insert(string(&job["resource_revision"]).to_owned());
                }
            }
        }
        for entry in std::fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(rev) = name.to_str() else { continue };
            if !entry.file_type()?.is_dir() || !valid_revision(rev) || keep.contains(rev) {
                continue;
            }
            let path = entry.path();
            let manifest = path.join("manifest.json");
            if !manifest.is_file() {
                continue;
            }
            let meta: Value = serde_json::from_slice(&std::fs::read(&manifest)?)?;
            if meta["revision"] != rev {
                continue;
            }
            let mut files = Vec::new();
            for file in std::fs::read_dir(&path)? {
                let file = file?;
                let name = file.file_name();
                if !file.file_type()?.is_file()
                    || !(name == "manifest.json"
                        || FILES
                            .iter()
                            .any(|(known, _, _)| name == disk_file_name(known, &meta)))
                {
                    files.clear();
                    break;
                }
                files.push(file.path());
            }
            if files.len() == FILES.len() + 1 {
                for file in files {
                    std::fs::remove_file(file)?;
                }
                std::fs::remove_dir(path)?;
            }
        }
        Ok(())
    }
}
/// The manifest a downloaded revision was stored with.
fn cached_meta(path: &Path, revision: &str) -> Result<Value> {
    let meta: Value = serde_json::from_slice(
        &std::fs::read(path.join("manifest.json")).map_err(|_| unavailable())?,
    )
    .map_err(|_| unavailable())?;
    if meta["revision"] != revision {
        return Err(unavailable());
    }
    Ok(meta)
}
async fn tree(client: &reqwest::Client, api: &str, id: &str) -> Result<Value> {
    let tree: Value = serde_json::from_slice(
        &fetch(client, &format!("{api}/git/trees/{id}"), 2 * 1024 * 1024).await?,
    )
    .map_err(|_| unavailable())?;
    if tree["truncated"] == true || !tree["tree"].is_array() {
        return Err(unavailable());
    }
    Ok(tree)
}
/// Every file under a directory of upstream's, by its path from there and
/// its git blob id. A directory within it is one more request.
async fn files(client: &reqwest::Client, api: &str, root: &str) -> Result<Vec<(String, String)>> {
    let mut found = Vec::new();
    let mut pending = vec![(String::new(), root.to_owned())];
    while let Some((prefix, id)) = pending.pop() {
        let tree = tree(client, api, &id).await?;
        for entry in tree["tree"].as_array().into_iter().flatten() {
            let (Some(name), Some(id)) = (entry["path"].as_str(), entry["sha"].as_str()) else {
                continue;
            };
            match entry["type"].as_str() {
                Some("blob") => found.push((format!("{prefix}{name}"), id.to_owned())),
                Some("tree") if valid_revision(id) => {
                    pending.push((format!("{prefix}{name}/"), id.to_owned()))
                }
                _ => {}
            }
        }
    }
    Ok(found)
}
/// The version a `Cargo.toml` gives its package, where it writes one out:
/// a package may as well take its workspace's.
fn package_version(manifest: &str) -> Option<String> {
    let mut package = false;
    for line in manifest.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            package = line == "[package]";
        } else if let Some(("version", value)) = line
            .split_once('=')
            .filter(|_| package)
            .map(|(key, value)| (key.trim(), value.trim()))
        {
            let version = ['"', '\'']
                .into_iter()
                .find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote))?;
            return ((1..=32).contains(&version.len())
                && version
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b)))
            .then(|| version.to_owned());
        }
    }
    None
}
fn tree_entry(tree: &Value, path: &str, kind: &str) -> Result<String> {
    tree["tree"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|v| v["path"] == path && v["type"] == kind)
        .and_then(|v| v["sha"].as_str())
        .filter(|s| valid_revision(s))
        .map(str::to_owned)
        .ok_or_else(unavailable)
}
async fn fetch(client: &reqwest::Client, url: &str, limit: usize) -> Result<Vec<u8>> {
    let response = client
        .get(url)
        .timeout(Duration::from_secs(90))
        .send()
        .await
        .map_err(|e| {
            Error::new(
                502,
                if e.is_timeout() {
                    "指纹库下载超时，当前版本已保留"
                } else {
                    "指纹库连接失败，当前版本已保留"
                },
            )
        })?;
    let status = response.status();
    if status.is_redirection() {
        // Redirects are never followed: a moved upstream needs a release that knows its new address.
        return Err(Error::new(
            502,
            "指纹库上游地址已迁移，请升级服务端；当前版本已保留",
        ));
    }
    if !status.is_success() {
        return Err(Error::new(
            502,
            format!("指纹库下载失败（HTTP {}），当前版本已保留", status.as_u16()),
        ));
    }
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(Error::new(502, "指纹库文件超过大小限制，当前版本已保留"));
    }
    let mut stream = response.bytes_stream();
    let mut bytes = vec![];
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| Error::new(502, "指纹库下载中断，当前版本已保留"))?;
        if bytes.len() + chunk.len() > limit {
            return Err(Error::new(502, "指纹库文件超过大小限制，当前版本已保留"));
        }
        bytes.extend(chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundled_bank() -> &'static [u8] {
        include_bytes!("../resources/lm-detector/unified_bank.compact.json")
    }
    /// The bundled bank as upstream publishes it, with fields that the SDK
    /// does not read.
    fn upstream_bank() -> Vec<u8> {
        let mut bank: Value = serde_json::from_slice(bundled_bank()).unwrap();
        bank["schema"] = "unified-bank".into();
        for model in bank["models"].as_array_mut().unwrap() {
            model["counts"] = json!([1, 2, 3]);
        }
        serde_json::to_vec_pretty(&bank).unwrap()
    }

    fn bundled_files() -> [(&'static str, &'static [u8]); 3] {
        [
            (COMPACT_BANK_FILE, bundled_bank()),
            (
                "shared_detector.bin",
                include_bytes!("../resources/lm-detector/shared_detector.bin"),
            ),
            (
                "tokenizer_bank.json",
                include_bytes!("../resources/lm-detector/tokenizer_bank.json"),
            ),
        ]
    }

    struct MockUpstream {
        base: String,
        requests: Arc<Mutex<Vec<String>>>,
        task: tokio::task::JoinHandle<()>,
    }
    impl Drop for MockUpstream {
        fn drop(&mut self) {
            self.task.abort();
        }
    }
    impl MockUpstream {
        async fn serve(responses: BTreeMap<String, (u16, Vec<u8>)>) -> Self {
            use axum::{body::Body, extract::Request, response::Response, routing::get, Router};
            let requests = Arc::new(Mutex::new(Vec::new()));
            let seen = requests.clone();
            let responses = Arc::new(responses);
            let router = Router::new().route(
                "/{*path}",
                get(move |request: Request| {
                    let seen = seen.clone();
                    let responses = responses.clone();
                    async move {
                        let path = request.uri().path();
                        seen.lock().unwrap().push(path.into());
                        let (status, bytes) = responses.get(path).cloned().unwrap_or((404, vec![]));
                        let mut response = Response::builder().status(status);
                        if (300..400).contains(&status) {
                            response = response.header("location", format!("/moved{path}"));
                        }
                        response.body(Body::from(bytes)).unwrap()
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
            Self {
                base,
                requests,
                task,
            }
        }
        async fn update(&self, bank: &Bank) -> Result<bool> {
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            bank.download_from(&client, &self.base, &self.base).await
        }
        fn data_requests(&self) -> usize {
            let requests = self.requests.lock().unwrap();
            requests.iter().filter(|p| p.contains("/data/")).count()
        }
    }
    /// An SDK version of upstream's other than the one this build pins.
    const UPSTREAM_SDK: &str = "9.8.7";
    /// The SDK's package manifest as upstream would write it: of a version,
    /// or taking its workspace's, which the package alone does not tell.
    fn package(version: Option<&str>) -> String {
        let version = match version {
            Some(version) => format!("version = \"{version}\" # as released"),
            None => "version.workspace = true".to_owned(),
        };
        format!("[package]\nname = \"lmfpd\"\n{version}\n\n[dependencies]\nversion = \"0\"\n")
    }
    fn pinned_sdk() -> Value {
        manifest()["sdk"].clone()
    }
    /// What upstream has at a revision, as the update asks for it: the files
    /// under `sdk/rust/src/` and `shared/` by git blob id, the SDK's package
    /// manifest and the three data files.
    struct Upstream {
        listing: Value,
        package: String,
        data: [Vec<u8>; 3],
    }
    impl Upstream {
        /// The scoring files and SDK version this build pins, beside files of
        /// the SDK and the shared sources that score nothing, and the bundled data.
        fn pinned() -> Self {
            let mut listing = manifest()["algorithm"].clone();
            for path in [
                "sdk/rust/src/data.rs",
                "sdk/rust/src/error.rs",
                "sdk/rust/src/lib.rs",
                "sdk/rust/src/request.rs",
                "sdk/rust/src/sample.rs",
                "shared/unrelated.ts",
            ] {
                listing[path] = "0".repeat(40).into();
            }
            Self {
                listing,
                package: package(pinned_sdk().as_str()),
                data: [
                    upstream_bank(),
                    bundled_files()[1].1.to_vec(),
                    bundled_files()[2].1.to_vec(),
                ],
            }
        }
        /// Upstream's trees, a directory a request, and its raw files.
        fn responses(&self, revision: &str) -> BTreeMap<String, (u16, Vec<u8>)> {
            let blob = |path: &str, id: &Value| json!({"path":path,"type":"blob","sha":id});
            let branch = |path: &str, id: char| json!({"path":path,"type":"tree","sha":id.to_string().repeat(40)});
            let (mut src, mut shared) = (Vec::new(), Vec::new());
            let mut directories: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
            for (path, id) in self.listing.as_object().unwrap() {
                if let Some(name) = path.strip_prefix("shared/") {
                    shared.push(blob(name, id));
                } else if let Some(file) = path.strip_prefix("sdk/rust/src/") {
                    match file.split_once('/') {
                        Some((directory, name)) => directories
                            .entry(directory)
                            .or_default()
                            .push(blob(name, id)),
                        None => src.push(blob(file, id)),
                    }
                }
            }
            let mut trees = BTreeMap::new();
            for (directory, entries) in directories {
                let id = git_blob_digest(directory.as_bytes());
                src.push(json!({"path":directory,"type":"tree","sha":id}));
                trees.insert(id, entries);
            }
            let data = FILES
                .iter()
                .zip(&self.data)
                .map(|((name, _, _), bytes)| blob(name, &json!(git_blob_digest(bytes))))
                .collect();
            let package = json!(git_blob_digest(self.package.as_bytes()));
            trees.extend([
                (
                    revision.to_owned(),
                    vec![
                        branch("data", 'd'),
                        branch("sdk", 'e'),
                        branch("shared", 'c'),
                    ],
                ),
                ("d".repeat(40), data),
                ("e".repeat(40), vec![branch("rust", 'f')]),
                (
                    "f".repeat(40),
                    vec![branch("src", 'a'), blob("Cargo.toml", &package)],
                ),
                ("a".repeat(40), src),
                ("c".repeat(40), shared),
            ]);
            let mut responses: BTreeMap<String, (u16, Vec<u8>)> = trees
                .into_iter()
                .map(|(id, entries)| {
                    (
                        format!("/git/trees/{id}"),
                        (200, serde_json::to_vec(&json!({"tree":entries})).unwrap()),
                    )
                })
                .collect();
            responses.insert(
                "/commits/main".into(),
                (200, serde_json::to_vec(&json!({"sha":revision})).unwrap()),
            );
            responses.insert(
                format!("/{revision}/sdk/rust/Cargo.toml"),
                (200, self.package.clone().into_bytes()),
            );
            for ((name, _, _), bytes) in FILES.iter().zip(&self.data) {
                responses.insert(format!("/{revision}/data/{name}"), (200, bytes.clone()));
            }
            responses
        }
        async fn serve(&self, revision: &str) -> MockUpstream {
            MockUpstream::serve(self.responses(revision)).await
        }
    }
    /// The pinned scoring files with a bank of other bytes than the bundled.
    fn update_responses(revision: &str) -> BTreeMap<String, (u16, Vec<u8>)> {
        let mut upstream = Upstream::pinned();
        upstream.data[0].push(b'\n');
        upstream.responses(revision)
    }
    fn test_bank(root: &Path) -> Bank {
        let env = BTreeMap::from([
            (
                "DATABASE_URL".into(),
                "postgres://example.invalid/sub2ops".into(),
            ),
            (
                "USAGE_QUERY_STATE_PATH".into(),
                root.join("usage.json").to_string_lossy().into_owned(),
            ),
            (
                "OAUTH_CONFIG_PATH".into(),
                root.join("oauth.json").to_string_lossy().into_owned(),
            ),
            (
                "BARK_CONFIG_PATH".into(),
                root.join("bark.json").to_string_lossy().into_owned(),
            ),
        ]);
        Bank::new(
            Arc::new(Settings::from_env(&env).unwrap()),
            crate::supervision::Supervisor::default(),
            Store::new(
                root.join("jobs.json"),
                json!({"jobs": {},"accounts": {}}),
                valid_object,
            ),
        )
    }
    #[tokio::test]
    async fn an_update_under_way_is_the_only_one_and_shows_nothing_of_the_last() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        bank.state
            .transaction(|state| {
                state["error"] = "指纹库连接失败，当前版本已保留".into();
                state["result"] = "failed".into();
                Ok(())
            })
            .unwrap();
        let status = bank.public().await.unwrap();
        assert_eq!(
            [&status["status"], &status["result"], &status["error"]],
            ["idle", "failed", "指纹库连接失败，当前版本已保留"]
        );
        let under_way = bank.sync_lock.clone().lock_owned().await;
        let status = bank.public().await.unwrap();
        assert_eq!(status["status"], "syncing");
        assert_eq!(status["result"], Value::Null);
        assert_eq!(status["error"], "");
        for refused in [bank.request_sync().await, bank.restore().await] {
            let error = refused.unwrap_err();
            assert_eq!(error.status.as_u16(), 409);
            assert_eq!(error.detail, "指纹库正在更新");
        }
        drop(under_way);
        assert_eq!(bank.public().await.unwrap()["result"], "failed");
    }

    #[tokio::test]
    async fn activation_reclaims_only_unreferenced_versions_and_keeps_job_results() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let install = |n: char| {
            let bank = &bank;
            async move {
                let (stage, mut meta) = fixture();
                meta["revision"] = n.to_string().repeat(40).into();
                bank.activate(stage, meta).await.unwrap();
            }
        };
        let path = |n: char| bank.root.join(n.to_string().repeat(40));
        let mut jobs = json!({});
        for (id, status, retry) in [
            ('1', "queued", false),
            ('2', "running", false),
            ('3', "needs_confirmation", false),
            ('4', "failed", true),
            ('5', "completed", false),
        ] {
            jobs[id.to_string()] = json!({"engine":ENGINE,"status":status,"can_retry":retry,
                "resource_revision":id.to_string().repeat(40),"report":{"result":"saved"}});
        }
        bank.jobs
            .transaction(|state| {
                state["jobs"] = jobs;
                Ok(())
            })
            .unwrap();
        for n in ['1', '2', '3', '4', '5', '6'] {
            install(n).await;
        }
        let pinned = bank.load("6".repeat(40)).await.unwrap();
        let (unknown, meta) = fixture();
        let mut meta = meta;
        meta["revision"] = "a".repeat(40).into();
        std::fs::write(
            unknown.path().join("manifest.json"),
            serde_json::to_vec(&meta).unwrap(),
        )
        .unwrap();
        std::fs::write(unknown.path().join("operator-note"), b"retain").unwrap();
        std::fs::rename(unknown.path(), path('a')).unwrap();
        install('7').await;
        assert!(!path('5').exists());
        install('8').await;
        for n in ['1', '2', '3', '4', '6', '7', '8', 'a'] {
            assert!(path(n).is_dir(), "{n}");
        }
        assert_eq!(
            bank.jobs.read_shared().unwrap()["jobs"]["5"]["report"]["result"],
            "saved"
        );
        assert_eq!(pinned.version["revision"], "6".repeat(40));
        drop(pinned);
        install('9').await;
        assert!(!path('6').exists());
        assert!(!path('7').exists());
        assert!(path('8').is_dir());
        assert!(path('9').is_dir());
    }

    #[tokio::test]
    async fn previous_bundled_pointer_migrates_and_other_revisions_are_left_alone() {
        assert!(PREVIOUS_BUNDLED_REVISIONS.contains(&"c111a9137e411293d4e1e34f75f2a73fb5c61896"));
        assert!(!PREVIOUS_BUNDLED_REVISIONS.contains(&REVISION));
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        bank.migrate_bundled().unwrap();
        assert!(!bank.root.exists(), "a fresh install writes no state");
        for previous in PREVIOUS_BUNDLED_REVISIONS {
            let (stage, mut meta) = fixture();
            meta["revision"] = (*previous).into();
            if *previous == "7663b6580cb6c9123da72e9218e700537544f1db" {
                bank.activate(stage, meta).await.unwrap();
            } else {
                drop((stage, meta));
                bank.state
                    .transaction(|state| {
                        state["revision"] = (*previous).into();
                        state["error"] = "上游 SDK 已变化，请升级服务端；当前指纹库已保留".into();
                        state["result"] = "failed".into();
                        Ok(())
                    })
                    .unwrap();
            }
            bank.migrate_bundled().unwrap();
            let status = bank.public().await.unwrap();
            assert_eq!(status["version"]["revision"], REVISION);
            assert_eq!(status["source"], "bundled");
            assert_eq!(status["error"], "");
            assert_eq!(status["result"], Value::Null);
        }
        assert!(
            !bank
                .root
                .join("7663b6580cb6c9123da72e9218e700537544f1db")
                .exists(),
            "the superseded cached directory is reclaimed once no job pins it"
        );
        let (stage, mut meta) = fixture();
        meta["revision"] = "3".repeat(40).into();
        bank.activate(stage, meta).await.unwrap();
        let saved = std::fs::read(bank.state.path()).unwrap();
        bank.migrate_bundled().unwrap();
        assert_eq!(std::fs::read(bank.state.path()).unwrap(), saved);
        assert_eq!(bank.revision().unwrap(), "3".repeat(40));
    }
    #[tokio::test]
    async fn a_cache_built_before_the_bundled_data_moves_to_bundled_and_keeps_pinned_revisions() {
        // As 0.1.x left its last download: a manifest that names that build's
        // analyzer and no scoring files, and checks that have failed since on
        // upstream's SDK having changed.
        const LAST_DOWNLOAD: &str = "63661b98e1581599a4b3483aa328bba97e4483e9";
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        bank.jobs
            .transaction(|state| {
                state["jobs"]["retryable"] = json!({"engine":ENGINE,"status":"failed",
                    "can_retry":true,"resource_revision":"1".repeat(40)});
                Ok(())
            })
            .unwrap();
        let older = data_built_at(OLDER);
        for revision in ["1".repeat(40), LAST_DOWNLOAD.into()] {
            let (stage, meta) = staged(&older);
            let meta = json!({"revision":revision,"files":meta["files"],
                "analyzer_version":"lmfpd-0.2.2"});
            install_cache(&bank, stage, &meta);
        }
        bank.state
            .transaction(|state| {
                state["checked_at"] = crate::compat::datetime((bank.clock)()).into();
                state["error"] = "上游 SDK 已变化，请升级服务端；当前指纹库已保留".into();
                state["result"] = "failed".into();
                Ok(())
            })
            .unwrap();
        let status = bank.public().await.unwrap();
        assert_eq!(status["version"]["revision"], LAST_DOWNLOAD);
        assert_eq!(status["version"]["built_at"], OLDER);
        assert_eq!(status["result"], "failed");
        drop(bank);

        let upgraded = test_bank(root.path());
        upgraded.migrate_bundled().unwrap();
        let status = upgraded.public().await.unwrap();
        assert_eq!(status["version"]["revision"], REVISION);
        assert_eq!(status["version"]["compat"]["exact"], true);
        assert_eq!(status["source"], "bundled");
        assert_eq!(status["error"], "");
        assert_eq!(status["result"], Value::Null);
        assert!(
            !upgraded.root.join(LAST_DOWNLOAD).exists(),
            "the cache built before the bundled data is reclaimed"
        );
        // The retryable job still runs on the revision it was created on,
        // which is read and not taken for upstream's scoring.
        let pinned = upgraded.load("1".repeat(40)).await.unwrap();
        assert_eq!(
            pinned.version["compat"],
            json!({"exact":false,"sdk":pinned_sdk(),"upstream_sdk":null})
        );
    }
    #[tokio::test]
    async fn a_cache_this_build_reads_that_is_no_older_stays_as_it_is_marked() {
        let mut other = manifest()["algorithm"].clone();
        other["sdk/rust/src/analysis.rs"] = "1".repeat(40).into();
        for (algorithm, sdk, compat) in [
            // One an earlier build downloaded names neither scoring files nor an SDK.
            (
                Value::Null,
                Value::Null,
                json!({"exact":false,"sdk":pinned_sdk(),"upstream_sdk":null}),
            ),
            (
                other,
                json!(UPSTREAM_SDK),
                json!({"exact":false,"sdk":pinned_sdk(),"upstream_sdk":UPSTREAM_SDK}),
            ),
            (
                manifest()["algorithm"].clone(),
                pinned_sdk(),
                json!({"exact":true,"sdk":pinned_sdk(),"upstream_sdk":pinned_sdk()}),
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let bank = test_bank(root.path());
            let (stage, meta) = fixture();
            let mut meta = json!({"revision":"3".repeat(40),"files":meta["files"]});
            if !algorithm.is_null() {
                meta["algorithm"] = algorithm;
                meta["sdk"] = sdk;
            }
            bank.activate(stage, meta).await.unwrap();
            let saved = std::fs::read(bank.state.path()).unwrap();
            drop(bank);

            let restarted = test_bank(root.path());
            restarted.migrate_bundled().unwrap();
            assert_eq!(std::fs::read(restarted.state.path()).unwrap(), saved);
            let status = restarted.public().await.unwrap();
            assert_eq!(status["version"]["revision"], "3".repeat(40));
            assert_eq!(status["version"]["compat"], compat);
            assert_eq!(status["source"], "remote");
            assert_eq!(
                restarted.load("3".repeat(40)).await.unwrap().version["compat"],
                compat
            );
        }
    }
    #[tokio::test]
    async fn a_cache_this_build_cannot_read_moves_to_bundled() {
        for case in ["manifest", "directory", "detector", "layout"] {
            let root = tempfile::tempdir().unwrap();
            let bank = test_bank(root.path());
            let revision = "3".repeat(40);
            match case {
                "directory" => {}
                "layout" => {
                    let mut data = bundled_files().map(|(_, bytes)| bytes.to_vec());
                    data[1] =
                        detector_with(|header| header["schema"] = "shared-detector-v9".into());
                    let (stage, mut meta) = staged(&data);
                    meta["revision"] = revision.clone().into();
                    install_cache(&bank, stage, &meta);
                }
                _ => {
                    let (stage, mut meta) = fixture();
                    meta["revision"] = revision.clone().into();
                    bank.activate(stage, meta).await.unwrap();
                    let file = if case == "manifest" {
                        "manifest.json"
                    } else {
                        "shared_detector.bin"
                    };
                    std::fs::write(bank.root.join(&revision).join(file), b"damaged fixture")
                        .unwrap();
                }
            }
            bank.state
                .transaction(|state| {
                    state["revision"] = revision.clone().into();
                    state["error"] = "指纹库连接失败，当前版本已保留".into();
                    state["result"] = "failed".into();
                    Ok(())
                })
                .unwrap();
            drop(bank);

            let restarted = test_bank(root.path());
            assert!(restarted.load(revision.clone()).await.is_err(), "{case}");
            restarted.migrate_bundled().unwrap();
            let status = restarted.public().await.unwrap();
            assert_eq!(status["version"]["revision"], REVISION, "{case}");
            assert_eq!(status["source"], "bundled", "{case}");
            assert_eq!(status["error"], "", "{case}");
            assert_eq!(status["result"], Value::Null, "{case}");
            assert!(restarted.load(REVISION.into()).await.is_ok(), "{case}");
        }
    }
    #[tokio::test]
    async fn a_cache_damaged_while_in_use_gives_way_to_bundled_and_is_fetched_again() {
        for read in ["status", "ready", "job", "update"] {
            let root = tempfile::tempdir().unwrap();
            let bank = test_bank(root.path());
            let revision = "1".repeat(40);
            let upstream = Upstream::pinned().serve(&revision).await;
            assert!(upstream.update(&bank).await.unwrap(), "{read}");
            drop(bank);
            let bank = test_bank(root.path());
            let detector = bank.root.join(&revision).join("shared_detector.bin");
            std::fs::write(&detector, b"damaged fixture cache").unwrap();
            match read {
                "status" => {
                    let status = bank.public().await.unwrap();
                    assert_eq!(status["version"]["revision"], REVISION);
                    assert_eq!(status["source"], "bundled");
                    assert_eq!(status["synced_at"], Value::Null);
                }
                "ready" => {
                    assert_eq!(bank.models().await.unwrap(), manifest()["models"]);
                    assert_eq!(bank.revision().unwrap(), REVISION);
                }
                "job" => assert_eq!(bank.active().await.unwrap().version["revision"], REVISION),
                _ => {}
            }
            // Upstream still at that commit: it is not taken for the one in use.
            assert!(upstream.update(&bank).await.unwrap(), "{read}");
            assert_eq!(upstream.data_requests(), 6, "{read}");
            assert_eq!(
                std::fs::read(&detector).unwrap(),
                bundled_files()[1].1,
                "{read}"
            );
            assert_eq!(bank.active().await.unwrap().version["revision"], revision);
            assert!(!upstream.update(&bank).await.unwrap(), "{read}");
        }
    }
    #[tokio::test]
    async fn the_models_are_read_without_loading_the_bank_or_keeping_it_warm() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let upstream = Upstream::pinned().serve(&"1".repeat(40)).await;
        for downloaded in [false, true] {
            if downloaded {
                assert!(upstream.update(&bank).await.unwrap());
            }
            let bank = test_bank(root.path());
            assert_eq!(bank.models().await.unwrap(), manifest()["models"]);
            let used = || bank.snapshots.lock().unwrap().last_used;
            assert!(bank.snapshots.lock().unwrap().history.is_empty());
            assert!(used().is_none());

            bank.active().await.unwrap();
            let loaded = used();
            assert!(loaded.is_some());
            assert_eq!(bank.models().await.unwrap(), manifest()["models"]);
            assert_eq!(used(), loaded);
            bank.evict_idle(Duration::ZERO);
            assert!(bank.snapshots.lock().unwrap().active.is_none());
        }
    }
    #[test]
    fn a_revision_is_loaded_once_while_its_status_stays_readable() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let loading = bank.loading.lock().unwrap();
        let snapshots = std::thread::scope(|scope| {
            let loads = [(); 3].map(|()| scope.spawn(|| bank.snapshot(REVISION).unwrap()));
            // Neither waits for the loads, which wait here.
            bank.evict_idle(IDLE_TTL);
            let models = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(bank.models());
            assert_eq!(models.unwrap(), manifest()["models"]);
            drop(loading);
            loads.map(|load| load.join().unwrap())
        });
        assert!(snapshots
            .iter()
            .all(|snapshot| Arc::ptr_eq(snapshot, &snapshots[0])));
    }
    #[tokio::test]
    async fn the_bundled_revision_is_read_from_this_build_whatever_an_earlier_one_left() {
        // Downloaded by a build that did not have it yet, and damaged since.
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let (stage, meta) = fixture();
        std::fs::write(stage.path().join("shared_detector.bin"), b"damaged fixture").unwrap();
        install_cache(&bank, stage, &meta);
        bank.migrate_bundled().unwrap();
        let status = bank.public().await.unwrap();
        assert_eq!(status["version"], Snapshot::bundled_version());
        assert_eq!(status["source"], "bundled");
        assert_eq!(bank.active().await.unwrap().version, status["version"]);
        bank.restore().await.unwrap();
        assert!(!bank.root.join(REVISION).exists());
    }
    #[tokio::test]
    async fn restoring_drops_the_download_and_what_the_last_update_left_to_show() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let bundled = bank.public().await.unwrap();
        for (n, pinned) in [('1', true), ('2', false)] {
            let revision = n.to_string().repeat(40);
            let upstream = Upstream::pinned().serve(&revision).await;
            assert!(upstream.update(&bank).await.unwrap());
            bank.state
                .transaction(|state| {
                    state["checked_at"] = crate::compat::datetime((bank.clock)()).into();
                    state["result"] = "updated".into();
                    Ok(())
                })
                .unwrap();
            assert_eq!(bank.public().await.unwrap()["source"], "remote");
            // A job under way keeps the bank it began with.
            let job = match pinned {
                true => Some(bank.active().await.unwrap()),
                false => None,
            };
            assert_eq!(bank.restore().await.unwrap(), bundled);
            assert_eq!(bank.root.join(&revision).exists(), pinned);
            assert_eq!(bank.active().await.unwrap().version["revision"], REVISION);
            if let Some(job) = job {
                assert_eq!(job.version["revision"], revision);
            }
        }
        // With nothing downloaded there is nothing to drop.
        assert_eq!(bank.restore().await.unwrap(), bundled);
    }
    #[tokio::test]
    async fn the_status_lists_the_models_of_the_bank_in_use() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let models = manifest()["models"].clone();
        assert_eq!(bank.public().await.unwrap()["models"], models);
        let mut upstream = Upstream::pinned();
        let mut data: Value = serde_json::from_slice(&upstream.data[0]).unwrap();
        data["models"][0]["display_name"] = "Renamed upstream".into();
        upstream.data[0] = serde_json::to_vec(&data).unwrap();
        upstream
            .serve(&"1".repeat(40))
            .await
            .update(&bank)
            .await
            .unwrap();
        let mut renamed = models;
        renamed[0]["name"] = "Renamed upstream".into();
        // Of the loaded detector, and read from the files after a restart.
        for bank in [bank, test_bank(root.path())] {
            let status = bank.public().await.unwrap();
            assert_eq!(status["models"], renamed);
            assert!(status["version"].get("models").is_none());
        }
    }
    #[tokio::test]
    async fn a_later_commit_with_the_same_data_and_scoring_files_is_installed() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let revision = "1".repeat(40);
        // Upstream's entry point, loader, error type and transport are other
        // files than at the pin, which is nothing to the scoring.
        let upstream = Upstream::pinned().serve(&revision).await;
        assert!(upstream.update(&bank).await.unwrap());
        let status = bank.public().await.unwrap();
        assert_eq!(status["version"]["revision"], revision);
        assert_eq!(status["version"]["compat"]["exact"], true);
        assert_eq!(status["source"], "remote");
        assert_eq!(upstream.data_requests(), 3);
        // The scoring files are told by the ids upstream's trees give them: none is downloaded.
        assert!(!upstream
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.ends_with(".rs") || p.ends_with(".ts")));
        // The commit in use is only asked for.
        assert!(!upstream.update(&bank).await.unwrap());
        assert_eq!(upstream.data_requests(), 3);
    }
    #[tokio::test]
    async fn the_same_data_scored_by_other_files_is_installed_marked_compatible_and_stays_so() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        // A job created on the bundled bank keeps it.
        let job = bank.load(REVISION.into()).await.unwrap();
        let mut upstream = Upstream::pinned();
        upstream.listing["sdk/rust/src/analysis.rs"] = "1".repeat(40).into();
        upstream.listing["sdk/rust/src/rerank/window.rs"] = "2".repeat(40).into();
        let revision = "1".repeat(40);
        let served = upstream.serve(&revision).await;
        served.update(&bank).await.unwrap();
        assert_eq!(bank.revision().unwrap(), revision);
        assert_eq!(served.data_requests(), 3);
        let compatible = json!({"exact":false,"sdk":pinned_sdk(),"upstream_sdk":pinned_sdk()});
        let status = bank.public().await.unwrap();
        assert_eq!(status["version"]["compat"], compatible);
        assert_eq!(status["source"], "remote");
        assert_eq!(
            bank.load(revision.clone()).await.unwrap().version["compat"],
            compatible
        );
        assert_eq!(job.version["compat"]["exact"], true);
        drop((job, bank));

        // After a restart the revision stays, marked as it was, and a job
        // created on the bundled bank is retried on it as upstream scored it.
        let restarted = test_bank(root.path());
        restarted.migrate_bundled().unwrap();
        assert_eq!(restarted.revision().unwrap(), revision);
        assert_eq!(
            restarted.public().await.unwrap()["version"]["compat"],
            compatible
        );
        let retried = restarted.load(REVISION.into()).await.unwrap();
        assert_eq!(retried.version["revision"], REVISION);
        assert_eq!(retried.version["compat"]["exact"], true);

        // Upstream back at the pinned files: the data is installed as upstream scores it.
        let exact = Upstream::pinned().serve(&"3".repeat(40)).await;
        exact.update(&restarted).await.unwrap();
        assert_eq!(restarted.revision().unwrap(), "3".repeat(40));
        assert_eq!(
            restarted.public().await.unwrap()["version"]["compat"]["exact"],
            true
        );
    }
    #[tokio::test]
    async fn data_of_another_sdk_version_or_an_untold_one_is_marked_compatible() {
        for (version, upstream_sdk) in [
            (Some(UPSTREAM_SDK), json!(UPSTREAM_SDK)),
            (None, Value::Null),
        ] {
            let root = tempfile::tempdir().unwrap();
            let bank = test_bank(root.path());
            let mut upstream = Upstream::pinned();
            upstream.package = package(version);
            let revision = "1".repeat(40);
            upstream.serve(&revision).await.update(&bank).await.unwrap();
            assert_eq!(bank.revision().unwrap(), revision);
            assert_eq!(
                bank.public().await.unwrap()["version"]["compat"],
                json!({"exact":false,"sdk":pinned_sdk(),"upstream_sdk":upstream_sdk})
            );
        }
    }
    #[tokio::test]
    async fn data_built_before_the_bundled_data_is_not_installed() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let mut upstream = Upstream::pinned();
        upstream.data = data_built_at(OLDER);
        let revision = "1".repeat(40);
        let served = upstream.serve(&revision).await;
        assert!(!served.update(&bank).await.unwrap());
        assert_eq!(served.data_requests(), 3);
        assert_eq!(bank.revision().unwrap(), REVISION);
        assert!(!bank.root.join(&revision).exists());
        let status = bank.public().await.unwrap();
        assert_eq!(status["version"]["revision"], REVISION);
        assert_eq!(status["source"], "bundled");

        // Data built after it is.
        upstream.data = data_built_at("2099-01-01T00:00:00.000Z");
        upstream.serve(&revision).await.update(&bank).await.unwrap();
        assert_eq!(bank.revision().unwrap(), revision);
        let status = bank.public().await.unwrap();
        assert_eq!(status["version"]["built_at"], "2099-01-01T00:00:00.000Z");
        assert_eq!(status["version"]["compat"]["exact"], true);
    }
    #[tokio::test]
    async fn a_download_is_compacted_on_disk_reused_after_restart_and_reclaimed() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let pinned = bank.load(REVISION.into()).await.unwrap();
        let revision = "1".repeat(40);
        let upstream = MockUpstream::serve(update_responses(&revision)).await;
        upstream.update(&bank).await.unwrap();
        assert_eq!(bank.revision().unwrap(), revision);
        assert!(!bank.root.join(&revision).join("unified_bank.json").exists());
        assert_eq!(
            std::fs::read(bank.root.join(&revision).join(COMPACT_BANK_FILE)).unwrap(),
            bundled_bank()
        );
        let pub_status = bank.public().await.unwrap();
        assert_eq!(
            pub_status["version"]["compat"],
            json!({"exact":true,"sdk":pinned_sdk(),"upstream_sdk":pinned_sdk()})
        );
        assert!(pub_status["version"]["files"]["unified_bank.json"]
            .get("compact_sha256")
            .is_none());
        assert_eq!(
            pub_status["version"]["files"]["unified_bank.json"]["bytes"],
            upstream_bank().len() + 1
        );
        assert_eq!(pinned.version["revision"], REVISION);
        assert_eq!(
            upstream
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|p| p.contains("/data/"))
                .count(),
            3
        );
        let restarted = test_bank(root.path());
        // A revision this build reads, with data no older than the bundled, survives startup.
        restarted.migrate_bundled().unwrap();
        assert_eq!(restarted.revision().unwrap(), revision);

        // Verify unreferenced compacted remote directories are reclaimed cleanly on later updates.
        for (rev, extra) in [("3".repeat(40), b"  " as &[u8]), ("4".repeat(40), b"   ")] {
            let mut upstream = Upstream::pinned();
            upstream.data[0].extend_from_slice(extra);
            upstream.serve(&rev).await.update(&restarted).await.unwrap();
        }
        assert!(
            !restarted.root.join(&revision).exists(),
            "superseded compacted remote revision directory should be pruned"
        );
        assert!(restarted.root.join("3".repeat(40)).is_dir());
        assert!(restarted.root.join("4".repeat(40)).is_dir());
    }
    #[tokio::test]
    async fn network_failure_and_invalid_or_unreadable_downloads_keep_the_active_bank() {
        let revision = "1".repeat(40);
        let detector = format!("/{revision}/data/shared_detector.bin");
        // Upstream's own data, in a layout this build's SDK does not know.
        let mut unknown_layout = Upstream::pinned();
        unknown_layout.data[1] =
            detector_with(|header| header["schema"] = "shared-detector-v9".into());
        for (mut responses, replaced, detail) in [
            (
                update_responses(&revision),
                Some((detector.clone(), 503, vec![])),
                json!("指纹库下载失败（HTTP 503），当前版本已保留"),
            ),
            (
                update_responses(&revision),
                Some((detector.clone(), 200, b"invalid blob".to_vec())),
                unavailable().detail,
            ),
            (
                // Not the package manifest upstream's tree names.
                update_responses(&revision),
                Some((
                    format!("/{revision}/sdk/rust/Cargo.toml"),
                    200,
                    package(Some(UPSTREAM_SDK)).into_bytes(),
                )),
                unavailable().detail,
            ),
            (
                unknown_layout.responses(&revision),
                None,
                json!("上游指纹库格式已变化，请升级服务端；当前指纹库已保留"),
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let bank = test_bank(root.path());
            if let Some((path, status, bytes)) = replaced {
                responses.insert(path, (status, bytes));
            }
            let upstream = MockUpstream::serve(responses).await;
            let error = upstream.update(&bank).await.unwrap_err();
            assert_eq!(error.detail, detail);
            assert_eq!(bank.revision().unwrap(), REVISION);
            assert!(!bank.root.join(&revision).exists());
            assert_eq!(
                bank.public().await.unwrap()["version"]["revision"],
                REVISION
            );
        }
    }
    #[tokio::test]
    async fn moved_upstream_is_reported_apart_from_other_failures_and_never_followed() {
        const MOVED: &str = "指纹库上游地址已迁移，请升级服务端；当前版本已保留";
        for (code, message) in [
            (301, MOVED),
            (302, MOVED),
            (403, "指纹库下载失败（HTTP 403），当前版本已保留"),
            (503, "指纹库下载失败（HTTP 503），当前版本已保留"),
        ] {
            let root = tempfile::tempdir().unwrap();
            let bank = test_bank(root.path());
            // Following the redirect would reach a valid, already current revision.
            let upstream = MockUpstream::serve(BTreeMap::from([
                ("/commits/main".into(), (code, vec![])),
                (
                    "/moved/commits/main".into(),
                    (200, serde_json::to_vec(&json!({"sha":REVISION})).unwrap()),
                ),
            ]))
            .await;
            let error = bank
                .download_from(github_client(), &upstream.base, &upstream.base)
                .await
                .unwrap_err();
            assert_eq!(error.status.as_u16(), 502, "{code}");
            assert_eq!(error.detail, message, "{code}");
            assert_eq!(
                *upstream.requests.lock().unwrap(),
                ["/commits/main"],
                "{code}"
            );
            assert_eq!(bank.revision().unwrap(), REVISION, "{code}");
        }
    }
    #[tokio::test]
    async fn updates_validate_all_files_and_keep_pinned_snapshots_across_restart() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let pinned = bank.load(REVISION.into()).await.unwrap();
        let (stage, mut meta) = fixture();
        meta["revision"] = "1".repeat(40).into();
        meta["files"]["tokenizer_bank.json"]["sha256"] = "0".repeat(64).into();
        assert!(bank.activate(stage, meta).await.is_err());
        assert_eq!(bank.revision().unwrap(), REVISION);
        let (stage, mut meta) = fixture();
        meta["revision"] = "2".repeat(40).into();
        bank.activate(stage, meta).await.unwrap();
        assert_eq!(bank.revision().unwrap(), "2".repeat(40));
        assert_eq!(pinned.version["revision"], REVISION);
        assert!(Arc::ptr_eq(
            &pinned,
            &bank.load(REVISION.into()).await.unwrap()
        ));
        let old = Arc::downgrade(&pinned);
        let restarted = test_bank(root.path());
        assert_eq!(
            restarted.public().await.unwrap()["version"]["revision"],
            "2".repeat(40)
        );
        assert_eq!(
            restarted.load(REVISION.into()).await.unwrap().version,
            pinned.version
        );
        drop(pinned);
        assert!(
            old.upgrade().is_none(),
            "an unused historical detector is released immediately"
        );
        let active = bank.load("2".repeat(40)).await.unwrap();
        let active_weak = Arc::downgrade(&active);
        drop(active);
        assert!(
            active_weak.upgrade().is_some(),
            "the active detector stays warm"
        );
        assert_eq!(
            bank.load(REVISION.into()).await.unwrap().version["revision"],
            REVISION
        );
        let (stage, mut meta) = fixture();
        meta["revision"] = "3".repeat(40).into();
        let failing = Bank {
            // The parent of this path is the state file, so the write fails.
            state: Store::new(bank.state.path().join("blocked"), json!({}), valid_object),
            ..bank.clone()
        };
        assert!(failing.activate(stage, meta).await.is_err());
        assert_eq!(bank.revision().unwrap(), "2".repeat(40));
    }
    fn fixture() -> (tempfile::TempDir, Value) {
        let root = tempfile::tempdir().unwrap();
        let mut files = json!({});
        for ((name, _, _), (disk_name, bytes)) in FILES.iter().zip(bundled_files()) {
            std::fs::write(root.path().join(disk_name), bytes).unwrap();
            files[*name] = manifest()["files"][format!("data/{name}")].clone();
        }
        (
            root,
            json!({"revision":REVISION,"files":files,"algorithm":manifest()["algorithm"],"sdk":manifest()["sdk"]}),
        )
    }
    /// A build of upstream's data from before the bundled one.
    const OLDER: &str = "2026-12-14T11:57:33.071Z";
    /// The bundled detector with its header changed: the header's length,
    /// the header, padding to four bytes, then the planes as they are.
    fn detector_with(change: impl FnOnce(&mut Value)) -> Vec<u8> {
        let bytes = bundled_files()[1].1;
        let n = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let mut header: Value = serde_json::from_slice(&bytes[4..4 + n]).unwrap();
        change(&mut header);
        let header = serde_json::to_vec(&header).unwrap();
        let mut changed = (header.len() as u32).to_le_bytes().to_vec();
        changed.extend(header);
        changed.resize(changed.len().div_ceil(4) * 4, 0);
        changed.extend_from_slice(&bytes[(4 + n).div_ceil(4) * 4..]);
        changed
    }
    /// The bundled data as another build of it: a bank, of what the scorer
    /// reads, and a detector that name each other at `built_at`.
    fn data_built_at(built_at: &str) -> [Vec<u8>; 3] {
        let mut bank: Value = serde_json::from_slice(bundled_bank()).unwrap();
        bank["built_at"] = built_at.into();
        [
            serde_json::to_vec(&bank).unwrap(),
            detector_with(|header| header["bank_built_at"] = built_at.into()),
            bundled_files()[2].1.to_vec(),
        ]
    }
    /// Data as an update stages it, under the manifest of a download at the
    /// pinned scoring files.
    fn staged(data: &[Vec<u8>; 3]) -> (tempfile::TempDir, Value) {
        let root = tempfile::tempdir().unwrap();
        let mut files = json!({});
        for ((name, _, _), bytes) in FILES.iter().zip(data) {
            std::fs::write(root.path().join(name), bytes).unwrap();
            files[*name] = json!({"sha256":sha256(bytes),"git_blob":git_blob_digest(bytes),"bytes":bytes.len()});
        }
        (
            root,
            json!({"revision":REVISION,"files":files,"algorithm":manifest()["algorithm"],"sdk":manifest()["sdk"]}),
        )
    }
    /// A revision in the data directory as a download left it, and the state
    /// that names it, without the checks an update makes before installing one.
    fn install_cache(bank: &Bank, stage: tempfile::TempDir, meta: &Value) {
        let revision = string(&meta["revision"]);
        std::fs::write(
            stage.path().join("manifest.json"),
            serde_json::to_vec(meta).unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(&bank.root).unwrap();
        std::fs::rename(stage.path(), bank.root.join(revision)).unwrap();
        bank.state
            .transaction(|state| {
                state["revision"] = revision.into();
                Ok(())
            })
            .unwrap();
    }
    #[test]
    fn pinned_sdk_conformance_covers_single_three_and_invalid_samples() {
        let snapshot = Snapshot::bundled().unwrap();
        assert_eq!(manifest()["revision"], REVISION);
        assert_eq!(Snapshot::bundled_version(), snapshot.version);
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/contracts/lm-detector/analyze.json"
        ))
        .unwrap();
        // Upstream's expectations are of this very build of its data.
        assert_eq!(fixture["data"]["built_at"], BUNDLED_LM_BUILT_AT);
        for case in fixture["cases"].as_array().unwrap() {
            let outputs: Vec<lmfpd::Output> =
                serde_json::from_value(case["outputs"].clone()).unwrap();
            let actual = serde_json::to_value(
                snapshot
                    .detector
                    .analyze(&outputs, case["strict"] == true)
                    .unwrap(),
            )
            .unwrap();
            assert_analysis(&actual, &case["expected"], string(&case["name"]));
        }
        for count in [1, 3] {
            let c = lmfpd::generate_challenges(count).unwrap();
            assert_eq!(c.len(), count);
            assert!(c
                .iter()
                .all(|c| (292..=332).contains(&c.expected_count) && !c.prompt.is_empty()));
        }
        assert!(snapshot.merged("gpt-6-astra"));
    }
    fn assert_analysis(actual: &Value, expected: &Value, path: &str) {
        match (actual, expected) {
            (Value::Number(a), Value::Number(b)) => {
                let (a, b) = (a.as_f64().unwrap(), b.as_f64().unwrap());
                assert!(
                    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0),
                    "{path}: {a} != {b}"
                );
            }
            (Value::Array(a), Value::Array(b)) => {
                assert_eq!(a.len(), b.len(), "{path}");
                for (i, (a, b)) in a.iter().zip(b).enumerate() {
                    assert_analysis(a, b, &format!("{path}[{i}]"));
                }
            }
            (Value::Object(a), Value::Object(b)) => {
                assert_eq!(a.len(), b.len(), "{path}");
                for (key, value) in b {
                    assert_analysis(a.get(key).unwrap(), value, &format!("{path}.{key}"));
                }
            }
            _ => assert_eq!(actual, expected, "{path}"),
        }
    }
    #[test]
    fn no_calibration_keeps_ranking_and_null_confidence() {
        let (root, mut meta) = fixture();
        let changed = detector_with(|header| {
            header.as_object_mut().unwrap().remove("calibration");
        });
        std::fs::write(root.path().join("shared_detector.bin"), &changed).unwrap();
        meta["files"]["shared_detector.bin"]["sha256"] = sha256(changed).into();
        let snapshot = Snapshot::load(root.path(), &meta).unwrap();
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/contracts/lm-detector/analyze.json"
        ))
        .unwrap();
        let outputs =
            serde_json::from_value::<Vec<lmfpd::Output>>(fixture["cases"][0]["outputs"].clone())
                .unwrap();
        let report =
            serde_json::to_value(snapshot.detector.analyze(&outputs, false).unwrap()).unwrap();
        assert_eq!(report["decision"], "scored");
        assert!(report["probability"].is_null());
        assert!(!report["results"].as_array().unwrap().is_empty());
    }
    #[test]
    fn integrity_and_paired_model_order_are_required() {
        let (root, mut meta) = fixture();
        meta["files"]["shared_detector.bin"]["sha256"] = "0".repeat(64).into();
        assert!(Snapshot::load(root.path(), &meta).is_err());
        meta["files"]["shared_detector.bin"]["sha256"] = sha256(bundled_files()[1].1).into();
        let mut bank: Value = serde_json::from_slice(bundled_bank()).unwrap();
        bank["models"].as_array_mut().unwrap().swap(0, 1);
        let bytes = serde_json::to_vec(&bank).unwrap();
        std::fs::write(root.path().join(COMPACT_BANK_FILE), &bytes).unwrap();
        meta["files"]["unified_bank.json"]["compact_sha256"] = sha256(bytes).into();
        assert!(Snapshot::load(root.path(), &meta).is_err());
    }

    #[test]
    fn vendored_sdk_and_bundled_data_are_the_manifests_byte_for_byte() {
        let manifest = manifest();
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let read = |path: &str| std::fs::read(root.join(path)).unwrap();
        // Every scoring file of the SDK is upstream's as its tree names it,
        // and none that the manifest pins is missing here.
        let source = root.join("vendor/lmfpd/src");
        let mut pending = vec![source.clone()];
        let mut vendored = BTreeSet::new();
        while let Some(directory) = pending.pop() {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                    continue;
                }
                let file = path.strip_prefix(&source).unwrap().to_str().unwrap();
                let name = format!("sdk/rust/src/{}", file.replace('\\', "/"));
                if scored(&name) {
                    assert_eq!(
                        manifest["algorithm"][&name],
                        git_blob_digest(&std::fs::read(&path).unwrap()),
                        "{name}"
                    );
                    vendored.insert(name);
                }
            }
        }
        let algorithm = manifest["algorithm"].as_object().unwrap();
        assert!(algorithm.keys().all(|path| scored(path)));
        assert_eq!(
            vendored,
            algorithm
                .keys()
                .filter(|path| path.starts_with("sdk/"))
                .cloned()
                .collect()
        );
        // The data and the license are upstream's files, and the manifest
        // says of them what they are.
        for (path, file) in [
            ("LICENSE", "resources/lm-detector/LICENSE.txt"),
            ("LICENSE", "vendor/lmfpd/LICENSE"),
            (
                "data/shared_detector.bin",
                "resources/lm-detector/shared_detector.bin",
            ),
            (
                "data/tokenizer_bank.json",
                "resources/lm-detector/tokenizer_bank.json",
            ),
        ] {
            let bytes = read(file);
            assert_eq!(
                manifest["files"][path],
                json!({"sha256":sha256(&bytes),"git_blob":git_blob_digest(&bytes),"bytes":bytes.len()}),
                "{file}"
            );
        }
        assert_eq!(manifest["files"].as_object().unwrap().len(), 4);
        // The bank is kept as a download's is, byte for byte, beside what
        // upstream's own file was.
        assert_eq!(
            compact_unified_bank(bundled_bank()).unwrap(),
            bundled_bank()
        );
        let bank = &manifest["files"]["data/unified_bank.json"];
        assert_eq!(bank["compact_sha256"], sha256(bundled_bank()));
        assert!(bank["bytes"].as_u64().unwrap() > bundled_bank().len() as u64);
        // What names the pin agrees with it.
        assert_eq!(manifest["revision"], REVISION);
        assert_eq!(manifest["built_at"], BUNDLED_LM_BUILT_AT);
        let sdk = string(&manifest["sdk"]);
        assert_eq!(manifest["analyzer_version"], format!("lmfpd-{sdk}"));
        let package = String::from_utf8(read("vendor/lmfpd/Cargo.toml")).unwrap();
        assert_eq!(package_version(&package).as_deref(), Some(sdk));
        let upstream = String::from_utf8(read("vendor/lmfpd/UPSTREAM")).unwrap();
        assert_eq!(
            upstream.lines().take(2).collect::<Vec<_>>(),
            [string(&manifest["repository"]), REVISION]
        );
        let bundled = Snapshot::bundled().unwrap();
        assert_eq!(manifest["models"], bundled.models());
        assert_eq!(
            bundled.version["compat"],
            json!({"exact":true,"sdk":sdk,"upstream_sdk":sdk})
        );
    }
    #[test]
    fn package_version_reads_the_package_table_alone() {
        for written in [
            "[package]\nname = \"lmfpd\"\nversion = \"0.4.0\"\n[dependencies]\nversion = \"1\"\n",
            // As TOML may write it: a comment after it, other quotes, other spacing.
            "[package]\nversion = \"0.4.0\" # the SDK's\n",
            "[package] # the SDK\nversion='0.4.0'\n",
        ] {
            assert_eq!(
                package_version(written).as_deref(),
                Some("0.4.0"),
                "{written}"
            );
        }
        for untold in [
            "[dependencies]\nversion = \"1\"\n",
            "[package]\nname = \"lmfpd\"\n[dependencies]\nversion = \"1\"\n",
            "[package]\nversion = \"<script>\"\n",
            "[package]\nversion = \"\"\n",
            "[package]\nversion.workspace = true\n",
            "[package]\nversion = 4\n",
            "[package\nversion = \"0.4.0\"\n",
            // Written another way than a line of the package's table: not read, and so not known.
            "package = { name = \"lmfpd\", version = \"0.4.0\" }\n",
        ] {
            assert!(package_version(untold).is_none(), "{untold}");
        }
    }

    #[tokio::test]
    async fn background_sync_failure_records_idle_failed_and_concurrent_sync_returns_409() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let held = bank.sync_lock.clone().lock_owned().await;
        assert_eq!(bank.request_sync().await.unwrap_err().status.as_u16(), 409);
        drop(held);

        let err = unreadable();
        bank.state
            .transaction(|state| {
                state["checked_at"] = crate::compat::datetime((bank.clock)()).into();
                state["error"] = crate::security::safe_error(&err.detail, 200).into();
                state["result"] = json!("failed");
                Ok(())
            })
            .unwrap();
        let status = bank.public().await.unwrap();
        assert_eq!(status["status"], "idle");
        assert_eq!(status["result"], "failed");
        assert_eq!(
            status["error"],
            "上游指纹库格式已变化，请升级服务端；当前指纹库已保留"
        );
    }
}
