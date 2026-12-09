//! Paired, immutable LM Detector resources. SDK networking is deliberately unused.
use crate::{
    compat::{sha256, string},
    error::{Error, Result},
    fingerprint_bank::git_blob_digest,
    settings::Settings,
    store::{valid_object, Store},
    tokenizer,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, Instant},
};

pub const ENGINE: &str = "lm_detector";
const REVISION: &str = "c111a9137e411293d4e1e34f75f2a73fb5c61896";
const PREVIOUS_BUNDLED_REVISIONS: &[&str] = &[
    "fd9b4caf6feafbec64d45a1552432515bf4efa39",
    "7663b6580cb6c9123da72e9218e700537544f1db",
    "f920cfe2ff0bab94989ce01ac061e21425b6e321",
    "33fb43f26670be0ed7817ab13e5c4c4731ccb76a",
    "6060f691bd8190b71dbf5300bb80d6233fa82fca",
];
const COMPACT_BANK_FILE: &str = "unified_bank.compact.json";
const FILES: [(&str, &[u8], usize); 3] = [
    (
        "unified_bank.json",
        include_bytes!(concat!(env!("OUT_DIR"), "/lm-detector-bank.json.gz")),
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
include!("lm_compact_bank.rs");

pub fn manifest() -> Value {
    serde_json::from_str(include_str!("../resources/lm-detector/manifest.json"))
        .expect("bundled manifest")
}
fn valid_revision(v: &str) -> bool {
    v.len() == 40
        && v.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn unavailable() -> Error {
    Error::new(503, "LM Detector 检测库无效或不兼容，请更新检测库或服务端")
}

fn compact_unified_bank(raw: &[u8]) -> Result<Vec<u8>> {
    compact_unified_bank_bytes(raw).map_err(|_| unavailable())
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
    fn bundled_version() -> Value {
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
        let sha = files["shared_detector.bin"]["sha256"].clone();
        json!({
            "revision": REVISION,
            "sha256": sha,
            "files": Value::Object(files),
            "built_at": BUNDLED_LM_BUILT_AT,
            "tokenizer_built_at": BUNDLED_LM_TOKENIZER_BUILT_AT,
            "analyzer_version": bundled["analyzer_version"],
        })
    }
    fn verify_and_read_version(path: &Path, meta: &Value) -> Result<Value> {
        #[derive(serde::Deserialize)]
        struct BuiltAtHeader {
            built_at: String,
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
        let bank_hdr: BuiltAtHeader =
            serde_json::from_slice(&bank_bytes).map_err(|_| unavailable())?;
        let tok_hdr: GeneratedAtHeader =
            serde_json::from_slice(&tokenizer_bytes).map_err(|_| unavailable())?;
        let public_files = public_files_metadata(&meta["files"]);
        Ok(json!({
            "revision": meta["revision"],
            "sha256": meta["files"]["shared_detector.bin"]["sha256"],
            "files": public_files,
            "built_at": bank_hdr.built_at,
            "tokenizer_built_at": tok_hdr.generated_at,
            "analyzer_version": manifest()["analyzer_version"],
        }))
    }
    fn bundled() -> Result<Self> {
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
        let mut meta = json!({"revision":REVISION,"files":files});
        // The build verifies the full source bank; runtime verifies its compact
        // projection. Reports still identify the unchanged upstream source files.
        meta["files"]["unified_bank.json"]["sha256"] =
            include_str!(concat!(env!("OUT_DIR"), "/lm-detector-bank.sha256")).into();
        let bank_bytes = crate::modeltrace::gunzip_bytes(FILES[0].1).map_err(|_| unavailable())?;
        let detector_bytes =
            crate::modeltrace::gunzip_bytes(FILES[1].1).map_err(|_| unavailable())?;
        let tokenizer_bytes =
            crate::modeltrace::gunzip_bytes(FILES[2].1).map_err(|_| unavailable())?;
        let mut snapshot = Self::load_bytes(&bank_bytes, &detector_bytes, &tokenizer_bytes, &meta)?;
        snapshot.version["files"] = Value::Object(files);
        Ok(snapshot)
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
        let public_files = public_files_metadata(&meta["files"]);
        let version = json!({"revision":meta["revision"],"sha256":meta["files"]["shared_detector.bin"]["sha256"],"files":public_files,"built_at":detector.built_at(),"tokenizer_built_at":tokenizer.built_at(),"analyzer_version":manifest()["analyzer_version"]});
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
            state: Store::new(
                root.join("state.json"),
                json!({"revision":REVISION,"checked_at":null,"synced_at":null,"error":""}),
                valid_object,
            ),
            root,
            jobs,
            snapshots: Arc::new(Mutex::new(Snapshots::default())),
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
        let mut cache = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
        let active = self.revision()?;
        cache.active = cache.history.get(&active).and_then(Weak::upgrade);
        cache
            .history
            .retain(|_, snapshot| snapshot.strong_count() > 0);
        if let Some(snapshot) = cache.history.get(revision).and_then(Weak::upgrade) {
            if revision == active {
                cache.last_used = Some(Instant::now());
            }
            return Ok(snapshot);
        }
        let path = self.root.join(revision);
        let loaded = if revision == REVISION && !path.exists() {
            Arc::new(Snapshot::bundled()?)
        } else {
            let meta: Value = serde_json::from_slice(
                &std::fs::read(path.join("manifest.json")).map_err(|_| unavailable())?,
            )
            .map_err(|_| unavailable())?;
            if meta["revision"] != revision {
                return Err(unavailable());
            }
            Arc::new(Snapshot::load(&path, &meta)?)
        };
        cache
            .history
            .insert(revision.into(), Arc::downgrade(&loaded));
        if revision == active {
            cache.active = Some(loaded.clone());
            cache.last_used = Some(Instant::now());
        }
        Ok(loaded)
    }
    pub async fn version_metadata(&self, revision: String) -> Result<Value> {
        if !valid_revision(&revision) {
            return Err(unavailable());
        }
        {
            let cache = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(snapshot) = cache.history.get(&revision).and_then(Weak::upgrade) {
                return Ok(snapshot.version.clone());
            }
        }
        let path = self.root.join(&revision);
        if revision == REVISION && !path.exists() {
            return Ok(Snapshot::bundled_version());
        }
        crate::supervision::join(tokio::task::spawn_blocking(move || {
            let meta: Value = serde_json::from_slice(
                &std::fs::read(path.join("manifest.json")).map_err(|_| unavailable())?,
            )
            .map_err(|_| unavailable())?;
            if meta["revision"] != revision {
                return Err(unavailable());
            }
            Snapshot::verify_and_read_version(&path, &meta)
        }))
        .await
        .map_err(|_| unavailable())?
    }
    pub async fn load(&self, revision: String) -> Result<Arc<Snapshot>> {
        let this = self.clone();
        crate::supervision::join(tokio::task::spawn_blocking(move || {
            this.snapshot(&revision)
        }))
        .await
        .map_err(|_| unavailable())?
    }
    /// Saved state moves to the current bundled revision when it names one of the
    /// listed superseded revisions, or a downloaded revision whose manifest lacks or
    /// disagrees with the bundled `analyzer_version` (it was verified against another
    /// SDK). A revision without a readable manifest is left alone. After a move,
    /// cached directories that no job pins are reclaimed.
    pub fn migrate_bundled(&self) -> Result<()> {
        let Ok(revision) = self.revision() else {
            return Ok(());
        };
        if !PREVIOUS_BUNDLED_REVISIONS.contains(&revision.as_str())
            && !self.cached_for_another_analyzer(&revision)
        {
            return Ok(());
        }
        let moved = self.state.transaction(|state| {
            if state["revision"] != revision.as_str() {
                return Ok(false);
            }
            state["revision"] = REVISION.into();
            state["synced_at"] = crate::compat::datetime((self.clock)()).into();
            state["error"] = "".into();
            state["result"] = "updated".into();
            Ok(true)
        })?;
        if moved
            && self
                .prune_revisions(BTreeSet::from([REVISION.into()]))
                .is_err()
        {
            eprintln!("LM Detector 旧库清理失败");
        }
        Ok(())
    }
    fn cached_for_another_analyzer(&self, revision: &str) -> bool {
        if revision == REVISION {
            return false;
        }
        std::fs::read(self.root.join(revision).join("manifest.json"))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
            .is_some_and(|meta| meta["analyzer_version"] != manifest()["analyzer_version"])
    }
    pub async fn public(&self) -> Result<Value> {
        let state = self.state.read_shared()?;
        let sync_error = self
            .sync_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let version = self
            .version_metadata(string(&state["revision"]).into())
            .await?;
        let (error, result) = match sync_error {
            Some(err) => (Value::String(err), Value::String("failed".into())),
            None => (state["error"].clone(), state["result"].clone()),
        };
        Ok(
            json!({"version":version,"source":if state["revision"]==REVISION{"bundled"}else{"remote"},"checked_at":state["checked_at"],"synced_at":state["synced_at"],"error":error,"result":result,"status":if self.sync_lock.try_lock().is_err(){"syncing"}else{"idle"}}),
        )
    }
    pub async fn request_sync(&self) -> Result<Value> {
        self.start_sync(true)?;
        self.public().await
    }

    pub fn sync_if_due(&self) -> Result<()> {
        self.evict_idle(crate::fingerprint_bank::IDLE_MATRIX_TTL);
        self.start_sync(false)
    }

    fn start_sync(&self, manual: bool) -> Result<()> {
        let lock = match self.sync_lock.clone().try_lock_owned() {
            Ok(lock) => lock,
            Err(_) if !manual => return Ok(()),
            Err(_) => return Err(Error::new(409, "检测库正在更新")),
        };
        if !manual {
            let state = self.state.read_shared()?;
            if !check_due(&state["checked_at"], (self.clock)()) {
                return Ok(());
            }
        }
        let this = self.clone();
        *self.sync_error.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.tasks.spawn(async move {
            let before = this.revision().ok();
            let result = tokio::time::timeout(Duration::from_secs(180), this.download())
                .await
                .unwrap_or_else(|_| Err(Error::new(504, "检测库更新超时，当前版本已保留")));
            let recorded = this.state.transaction(|state| {
                state["checked_at"] = crate::compat::datetime((this.clock)()).into();
                state["error"] = result
                    .as_ref()
                    .err()
                    .map(|e| crate::security::safe_error(&e.detail, 200))
                    .unwrap_or_default()
                    .into();
                state["result"] = if result.is_err() {
                    json!("failed")
                } else if Some(string(&state["revision"])) == before.as_deref() {
                    json!("up-to-date")
                } else {
                    json!("updated")
                };
                Ok(())
            });
            if recorded.is_err() {
                *this.sync_error.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some("检测库更新状态无法保存，请检查服务端存储后重试".into());
            }
            drop(lock);
        })
    }
    pub async fn close(&self, seconds: u64) {
        self.tasks.close(seconds).await;
    }
    async fn download(&self) -> Result<()> {
        // The API is addressed by repository id, which outlives upstream renames
        // (Ikaleio/dubias, formerly Ikaleio/lm-detector); raw files have no such form.
        self.download_from(
            crate::fingerprint_bank::github_sync_client(),
            "https://api.github.com/repositories/1368475153",
            "https://raw.githubusercontent.com/Ikaleio/dubias",
            &manifest(),
        )
        .await
    }
    async fn download_from(
        &self,
        client: &reqwest::Client,
        api: &str,
        raw: &str,
        fixed: &Value,
    ) -> Result<()> {
        let head: Value = serde_json::from_slice(
            &fetch(client, &format!("{api}/commits/main"), 2 * 1024 * 1024).await?,
        )
        .map_err(|_| unavailable())?;
        let revision = string(&head["sha"]);
        if !valid_revision(revision) {
            return Err(unavailable());
        }
        if revision == self.revision()? {
            return Ok(());
        }
        // Resolve directories separately: the full repository tree can be much larger than the data itself.
        let root: Value = serde_json::from_slice(
            &fetch(
                client,
                &format!("{api}/git/trees/{revision}"),
                2 * 1024 * 1024,
            )
            .await?,
        )
        .map_err(|_| unavailable())?;
        let data_sha = tree_entry(&root, "data", "tree")?;
        let data: Value = serde_json::from_slice(
            &fetch(
                client,
                &format!("{api}/git/trees/{data_sha}"),
                2 * 1024 * 1024,
            )
            .await?,
        )
        .map_err(|_| unavailable())?;
        // Changes to the scoring/challenge/tokenizer algorithms require a service release.
        for (path, expected) in fixed["files"]
            .as_object()
            .ok_or_else(unavailable)?
            .iter()
            .filter(|(p, _)| {
                p.starts_with("shared/")
                    || p.starts_with("sdk/rust/src/")
                        && !p.ends_with("request.rs")
                        && !p.ends_with("sample.rs")
            })
        {
            let bytes = fetch(client, &format!("{raw}/{revision}/{path}"), 256 * 1024).await?;
            if sha256(bytes) != expected["sha256"] {
                return Err(Error::new(
                    409,
                    "上游 SDK 已变化，请升级服务端；当前检测库已保留",
                ));
            }
        }
        let blobs = FILES
            .iter()
            .map(|(name, _, _)| tree_entry(&data, name, "blob"))
            .collect::<Result<Vec<_>>>()?;
        if self
            .version_metadata(self.revision()?)
            .await
            .is_ok_and(|active_version| {
                FILES.iter().zip(&blobs).all(|((name, _, _), blob)| {
                    active_version["files"][*name]["git_blob"].as_str() == Some(blob.as_str())
                })
            })
        {
            return Ok(());
        }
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
        // Records the SDK these files were verified against; see `migrate_bundled`.
        let meta =
            json!({"revision":revision,"files":files,"analyzer_version":fixed["analyzer_version"]});
        self.activate(stage, meta).await
    }
    async fn activate(&self, stage: tempfile::TempDir, meta: Value) -> Result<()> {
        let revision = string(&meta["revision"]);
        if !valid_revision(revision) {
            return Err(unavailable());
        }
        std::fs::write(
            stage.path().join("manifest.json"),
            serde_json::to_vec(&meta)?,
        )?;
        let dest = self.root.join(revision);
        let snapshot = if dest.exists() {
            let stage_path = stage.path().to_path_buf();
            let dest_path = dest.clone();
            let check = meta.clone();
            crate::supervision::join(tokio::task::spawn_blocking(move || -> Result<Snapshot> {
                for (name, _, limit) in FILES {
                    let disk_name = disk_file_name(name, &check);
                    let bytes =
                        std::fs::read(stage_path.join(disk_name)).map_err(|_| unavailable())?;
                    let expected = check["files"][name]
                        .get("compact_sha256")
                        .unwrap_or(&check["files"][name]["sha256"]);
                    if bytes.len() > limit || expected.as_str() != Some(sha256(&bytes).as_str()) {
                        return Err(unavailable());
                    }
                }
                let existing_meta: Value = serde_json::from_slice(
                    &std::fs::read(dest_path.join("manifest.json")).map_err(|_| unavailable())?,
                )
                .map_err(|_| unavailable())?;
                if public_files_metadata(&existing_meta["files"])
                    != public_files_metadata(&check["files"])
                {
                    return Err(unavailable());
                }
                Snapshot::load(&dest_path, &existing_meta)
            }))
            .await
            .map_err(|_| unavailable())??
        } else {
            let path = stage.path().to_path_buf();
            let check = meta.clone();
            let loaded = crate::supervision::join(tokio::task::spawn_blocking(move || {
                Snapshot::load(&path, &check)
            }))
            .await
            .map_err(|_| unavailable())??;
            std::fs::create_dir_all(&self.root)?;
            std::fs::rename(stage.path(), &dest)?;
            loaded
        };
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
        Ok(())
    }

    fn prune_revisions(&self, mut keep: BTreeSet<String>) -> Result<()> {
        let jobs = self.jobs.read_shared()?;
        for source in ["jobs", "accounts"] {
            for job in jobs[source]
                .as_object()
                .into_iter()
                .flat_map(|map| map.values())
            {
                if job["engine"] == ENGINE
                    && (crate::model_tests::ACTIVE.contains(&string(&job["status"]))
                        || job["status"] == "needs_confirmation"
                        || job["can_retry"] == true)
                {
                    let rev = string(&job["resource_revision"]);
                    if !valid_revision(rev) {
                        return Err(unavailable());
                    }
                    keep.insert(rev.to_owned());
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
fn check_due(checked_at: &Value, now: chrono::DateTime<chrono::Utc>) -> bool {
    crate::compat::parse_datetime(checked_at)
        .and_then(|last| (now - last).to_std().ok())
        .is_none_or(|age| age >= crate::fingerprint_bank::CHECK_INTERVAL)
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
                    "检测库下载超时，当前版本已保留"
                } else {
                    "检测库连接失败，当前版本已保留"
                },
            )
        })?;
    let status = response.status();
    if status.is_redirection() {
        // Redirects are never followed: a moved upstream needs a release that knows its new address.
        return Err(Error::new(
            502,
            "检测库上游地址已迁移，请升级服务端；当前版本已保留",
        ));
    }
    if !status.is_success() {
        return Err(Error::new(
            502,
            format!("检测库下载失败（HTTP {}），当前版本已保留", status.as_u16()),
        ));
    }
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(Error::new(502, "检测库文件超过大小限制，当前版本已保留"));
    }
    let mut stream = response.bytes_stream();
    let mut bytes = vec![];
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| Error::new(502, "检测库下载中断，当前版本已保留"))?;
        if bytes.len() + chunk.len() > limit {
            return Err(Error::new(502, "检测库文件超过大小限制，当前版本已保留"));
        }
        bytes.extend(chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full_bank() -> &'static [u8] {
        static FULL_BANK: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        FULL_BANK
            .get_or_init(|| {
                std::fs::read(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/resources/lm-detector/unified_bank.json"
                ))
                .expect("read lm-detector unified_bank.json")
            })
            .as_slice()
    }

    fn full_files() -> [(&'static str, &'static [u8], usize); 3] {
        static FULL_DETECTOR: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        static FULL_TOKENIZER: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
        let det = FULL_DETECTOR
            .get_or_init(|| {
                std::fs::read(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/resources/lm-detector/shared_detector.bin"
                ))
                .expect("read lm-detector shared_detector.bin")
            })
            .as_slice();
        let tok = FULL_TOKENIZER
            .get_or_init(|| {
                std::fs::read(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/resources/lm-detector/tokenizer_bank.json"
                ))
                .expect("read lm-detector tokenizer_bank.json")
            })
            .as_slice();
        [
            ("unified_bank.json", full_bank(), FILES[0].2),
            ("shared_detector.bin", det, FILES[1].2),
            ("tokenizer_bank.json", tok, FILES[2].2),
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
        async fn update(&self, bank: &Bank) -> Result<()> {
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            bank.download_from(
                &client,
                &self.base,
                &self.base,
                &json!({"analyzer_version":manifest()["analyzer_version"],"files":{
                    "sdk/rust/src/analysis.rs":{"sha256":sha256(b"fixture algorithm")}
                }}),
            )
            .await
        }
    }
    fn update_responses(revision: &str, changed: bool) -> BTreeMap<String, (u16, Vec<u8>)> {
        let tree = "d".repeat(40);
        let mut responses = BTreeMap::from([
            (
                "/commits/main".into(),
                (200, serde_json::to_vec(&json!({"sha":revision})).unwrap()),
            ),
            (
                format!("/git/trees/{revision}"),
                (
                    200,
                    serde_json::to_vec(&json!({"tree":[{"path":"data","type":"tree","sha":tree}]}))
                        .unwrap(),
                ),
            ),
            (
                format!("/{revision}/sdk/rust/src/analysis.rs"),
                (200, b"fixture algorithm".to_vec()),
            ),
        ]);
        let entries = full_files()
            .into_iter()
            .map(|(name, bytes, _)| {
                let mut bytes = bytes.to_vec();
                if changed && name == "unified_bank.json" {
                    bytes.push(b'\n');
                }
                let blob = git_blob_digest(&bytes);
                responses.insert(format!("/{revision}/data/{name}"), (200, bytes));
                json!({"path":name,"type":"blob","sha":blob})
            })
            .collect::<Vec<_>>();
        responses.insert(
            format!("/git/trees/{tree}"),
            (200, serde_json::to_vec(&json!({"tree":entries})).unwrap()),
        );
        responses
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
    #[test]
    fn daily_deadline_includes_a_missed_or_first_run() {
        let checked = json!("2026-11-19T10:00:00Z");
        let start = crate::compat::parse_datetime(&checked).unwrap();
        assert!(check_due(&Value::Null, start));
        assert!(!check_due(
            &checked,
            start + chrono::Duration::seconds(86_399)
        ));
        assert!(check_due(&checked, start + chrono::Duration::days(1)));
        assert!(check_due(&checked, start + chrono::Duration::days(3)));
    }

    #[tokio::test]
    async fn automatic_checks_share_the_manual_update_and_skip_a_recent_check() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        bank.sync_if_due().unwrap();
        assert!(bank.sync_lock.try_lock().is_err());
        bank.sync_if_due().unwrap();
        assert_eq!(bank.start_sync(true).unwrap_err().status.as_u16(), 409);

        let other_root = tempfile::tempdir().unwrap();
        let recent = test_bank(other_root.path());
        recent
            .state
            .transaction(|state| {
                state["checked_at"] = crate::compat::now().into();
                Ok(())
            })
            .unwrap();
        recent.sync_if_due().unwrap();
        assert!(recent.sync_lock.try_lock().is_ok());
        recent.start_sync(true).unwrap();
        assert!(recent.sync_lock.try_lock().is_err());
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
                        state["error"] = "上游 SDK 已变化，请升级服务端；当前检测库已保留".into();
                        state["result"] = "failed".into();
                        Ok(())
                    })
                    .unwrap();
                assert!(bank.public().await.is_err());
            }
            bank.migrate_bundled().unwrap();
            let status = bank.public().await.unwrap();
            assert_eq!(status["version"]["revision"], REVISION);
            assert_eq!(status["source"], "bundled");
            assert_eq!(status["error"], "");
            assert_eq!(status["result"], "updated");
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
    async fn cache_verified_by_another_analyzer_moves_to_bundled_and_keeps_pinned_revisions() {
        for analyzer in [None, Some("lmfpd-0.2.1")] {
            let root = tempfile::tempdir().unwrap();
            let bank = test_bank(root.path());
            bank.jobs
                .transaction(|state| {
                    state["jobs"]["retryable"] = json!({"engine":ENGINE,"status":"failed",
                        "can_retry":true,"resource_revision":"1".repeat(40)});
                    Ok(())
                })
                .unwrap();
            for n in ['1', '2'] {
                let (stage, mut meta) = fixture();
                meta["revision"] = n.to_string().repeat(40).into();
                match analyzer {
                    Some(other) => meta["analyzer_version"] = other.into(),
                    None => {
                        meta.as_object_mut().unwrap().remove("analyzer_version");
                    }
                }
                bank.activate(stage, meta).await.unwrap();
            }
            assert_eq!(bank.revision().unwrap(), "2".repeat(40));
            bank.migrate_bundled().unwrap();
            let status = bank.public().await.unwrap();
            assert_eq!(status["version"]["revision"], REVISION, "{analyzer:?}");
            assert_eq!(status["source"], "bundled");
            assert_eq!(status["error"], "");
            assert_eq!(status["result"], "updated");
            assert!(
                bank.root.join("1".repeat(40)).is_dir(),
                "a revision pinned by a retryable job is kept"
            );
            assert!(
                !bank.root.join("2".repeat(40)).exists(),
                "the cache verified by another analyzer is reclaimed"
            );
        }
    }
    #[tokio::test]
    async fn revision_without_a_readable_manifest_is_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let (stage, mut meta) = fixture();
        let damaged = "3".repeat(40);
        meta["revision"] = damaged.clone().into();
        bank.activate(stage, meta).await.unwrap();
        std::fs::write(
            bank.root.join(&damaged).join("manifest.json"),
            b"damaged fixture manifest",
        )
        .unwrap();
        // The second revision has no directory at all.
        for revision in [damaged, "4".repeat(40)] {
            bank.state
                .transaction(|state| {
                    state["revision"] = revision.clone().into();
                    Ok(())
                })
                .unwrap();
            let saved = std::fs::read(bank.state.path()).unwrap();
            bank.migrate_bundled().unwrap();
            assert_eq!(std::fs::read(bank.state.path()).unwrap(), saved);
            assert_eq!(bank.revision().unwrap(), revision);
        }
        assert!(bank.root.join("3".repeat(40)).is_dir());
    }
    #[tokio::test]
    async fn compatible_unchanged_data_skips_downloads_and_preserves_the_revision() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let revision = "1".repeat(40);
        let upstream = MockUpstream::serve(update_responses(&revision, false)).await;
        upstream.update(&bank).await.unwrap();
        assert_eq!(bank.revision().unwrap(), REVISION);
        assert!(!bank.root.exists());
        let requests = upstream.requests.lock().unwrap();
        assert!(requests.iter().any(|p| p.ends_with("analysis.rs")));
        assert!(!requests.iter().any(|p| p.contains("/data/")));
    }
    #[tokio::test]
    async fn changed_data_is_downloaded_once_and_reused_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let pinned = bank.load(REVISION.into()).await.unwrap();
        let revision = "1".repeat(40);
        let upstream = MockUpstream::serve(update_responses(&revision, true)).await;
        upstream.update(&bank).await.unwrap();
        assert_eq!(bank.revision().unwrap(), revision);
        assert!(!bank.root.join(&revision).join("unified_bank.json").exists());
        let synced_bank_len = std::fs::metadata(bank.root.join(&revision).join(COMPACT_BANK_FILE))
            .unwrap()
            .len();
        assert!(
            synced_bank_len < 65_536,
            "synced {COMPACT_BANK_FILE} must be compacted on disk, got {synced_bank_len} bytes"
        );
        let pub_status = bank.public().await.unwrap();
        assert!(pub_status["version"]["files"]["unified_bank.json"]
            .get("compact_sha256")
            .is_none());
        assert_eq!(
            pub_status["version"]["files"]["unified_bank.json"]["bytes"],
            full_bank().len() + 1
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
        let next_revision = "2".repeat(40);
        let next = MockUpstream::serve(update_responses(&next_revision, true)).await;
        let restarted = test_bank(root.path());
        // A revision this build downloaded is stamped with its SDK and survives startup.
        restarted.migrate_bundled().unwrap();
        assert_eq!(restarted.revision().unwrap(), revision);
        next.update(&restarted).await.unwrap();
        assert_eq!(restarted.revision().unwrap(), revision);
        assert!(!restarted.root.join(&next_revision).exists());
        assert!(!next
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains("/data/")));

        // Verify unreferenced compacted remote directories are reclaimed cleanly on later updates.
        let mut responses_r3 = update_responses(&"3".repeat(40), true);
        let mut responses_r4 = update_responses(&"4".repeat(40), true);
        for (rev, map, extra) in [
            ("3".repeat(40), &mut responses_r3, b"  " as &[u8]),
            ("4".repeat(40), &mut responses_r4, b"   " as &[u8]),
        ] {
            let mut changed_bank = full_bank().to_vec();
            changed_bank.extend_from_slice(extra);
            let blob = git_blob_digest(&changed_bank);
            map.insert(
                format!("/{rev}/data/unified_bank.json"),
                (200, changed_bank),
            );
            let tree = "d".repeat(40);
            let mut tree_val: Value =
                serde_json::from_slice(&map[&format!("/git/trees/{tree}")].1).unwrap();
            for entry in tree_val["tree"].as_array_mut().unwrap() {
                if entry["path"] == "unified_bank.json" {
                    entry["sha"] = blob.clone().into();
                }
            }
            map.insert(
                format!("/git/trees/{tree}"),
                (200, serde_json::to_vec(&tree_val).unwrap()),
            );
        }
        MockUpstream::serve(responses_r3)
            .await
            .update(&restarted)
            .await
            .unwrap();
        MockUpstream::serve(responses_r4)
            .await
            .update(&restarted)
            .await
            .unwrap();
        assert!(
            !restarted.root.join(&revision).exists(),
            "superseded compacted remote revision directory should be pruned"
        );
        assert!(restarted.root.join("3".repeat(40)).is_dir());
        assert!(restarted.root.join("4".repeat(40)).is_dir());
    }
    #[tokio::test]
    async fn unreadable_active_cache_does_not_prevent_a_verified_new_revision() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let (stage, mut meta) = fixture();
        let old_revision = "1".repeat(40);
        meta["revision"] = old_revision.clone().into();
        bank.activate(stage, meta).await.unwrap();
        let old_detector = bank.root.join(&old_revision).join("shared_detector.bin");
        std::fs::write(&old_detector, b"damaged fixture cache").unwrap();
        drop(bank);

        let restarted = test_bank(root.path());
        assert!(restarted.public().await.is_err());
        let revision = "2".repeat(40);
        let upstream = MockUpstream::serve(update_responses(&revision, false)).await;
        upstream.update(&restarted).await.unwrap();
        assert_eq!(
            restarted.public().await.unwrap()["version"]["revision"],
            revision
        );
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
        assert_eq!(
            std::fs::read(old_detector).unwrap(),
            b"damaged fixture cache"
        );
    }
    #[tokio::test]
    async fn incompatible_sdk_network_failure_and_invalid_downloads_keep_the_active_bank() {
        let revision = "1".repeat(40);
        for (path, status, bytes) in [
            (
                format!("/{revision}/sdk/rust/src/analysis.rs"),
                200,
                b"changed algorithm".to_vec(),
            ),
            (format!("/{revision}/data/shared_detector.bin"), 503, vec![]),
            (
                format!("/{revision}/data/shared_detector.bin"),
                200,
                b"invalid blob".to_vec(),
            ),
        ] {
            let root = tempfile::tempdir().unwrap();
            let bank = test_bank(root.path());
            let mut responses = update_responses(&revision, true);
            responses.insert(path.clone(), (status, bytes));
            let upstream = MockUpstream::serve(responses).await;
            let error = upstream.update(&bank).await.unwrap_err();
            if path.ends_with("analysis.rs") {
                assert_eq!(
                    error.detail,
                    "上游 SDK 已变化，请升级服务端；当前检测库已保留"
                );
                assert!(!upstream
                    .requests
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|p| p.contains("/data/")));
            }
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
        const MOVED: &str = "检测库上游地址已迁移，请升级服务端；当前版本已保留";
        for (code, message) in [
            (301, MOVED),
            (302, MOVED),
            (403, "检测库下载失败（HTTP 403），当前版本已保留"),
            (503, "检测库下载失败（HTTP 503），当前版本已保留"),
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
                .download_from(
                    crate::fingerprint_bank::github_sync_client(),
                    &upstream.base,
                    &upstream.base,
                    &manifest(),
                )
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
        for (name, bytes, _) in full_files() {
            std::fs::write(root.path().join(name), bytes).unwrap();
            files[name] = manifest()["files"][format!("data/{name}")].clone();
        }
        (
            root,
            json!({"revision":REVISION,"files":files,"analyzer_version":manifest()["analyzer_version"]}),
        )
    }
    #[test]
    fn pinned_sdk_conformance_covers_single_three_and_invalid_samples() {
        let (root, meta) = fixture();
        let snapshot = Snapshot::load(root.path(), &meta).unwrap();
        let compact = Snapshot::bundled().unwrap();
        assert_eq!(manifest()["revision"], REVISION);
        assert_eq!(compact.version, snapshot.version);
        assert_eq!(Snapshot::bundled_version(), compact.version);
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/contracts/lm-detector/analyze.json"
        ))
        .unwrap();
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
            assert_eq!(
                actual,
                serde_json::to_value(
                    compact
                        .detector
                        .analyze(&outputs, case["strict"] == true)
                        .unwrap()
                )
                .unwrap()
            );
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
        let bytes = full_files()[1].1;
        let n = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let mut header: Value = serde_json::from_slice(&bytes[4..4 + n]).unwrap();
        header.as_object_mut().unwrap().remove("calibration");
        let header = serde_json::to_vec(&header).unwrap();
        let mut changed = (header.len() as u32).to_le_bytes().to_vec();
        changed.extend(header);
        changed.resize(changed.len().div_ceil(4) * 4, 0);
        changed.extend_from_slice(&bytes[(4 + n).div_ceil(4) * 4..]);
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
        meta["files"]["shared_detector.bin"]["sha256"] = sha256(full_files()[1].1).into();
        let mut bank: Value = serde_json::from_slice(full_bank()).unwrap();
        bank["models"].as_array_mut().unwrap().swap(0, 1);
        let bytes = serde_json::to_vec(&bank).unwrap();
        std::fs::write(root.path().join("unified_bank.json"), &bytes).unwrap();
        meta["files"]["unified_bank.json"]["sha256"] = sha256(bytes).into();
        assert!(Snapshot::load(root.path(), &meta).is_err());
    }

    #[test]
    fn packed_f32_references_match_inline_f64_across_83_model_bank() {
        let bundled = Snapshot::bundled().unwrap();
        assert_eq!(bundled.detector.models().len(), 83);
        let bytes = full_files()[1].1;
        let header_len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let mut header: Value = serde_json::from_slice(&bytes[4..4 + header_len]).unwrap();
        let start = (4 + header_len).div_ceil(4) * 4;
        let planes = &bytes[start..];
        let count = planes.len() / 4;
        let (b0, rest) = planes.split_at(count);
        let (b1, rest) = rest.split_at(count);
        let (b2, b3) = rest.split_at(count);
        let floats: Vec<f32> = (0..count)
            .map(|i| f32::from_le_bytes([b0[i], b1[i], b2[i], b3[i]]))
            .collect();
        // Expand every reference row to an inline f64 JSON array so codec takes the InlineF64 path.
        for model_refs in header["ranker"]["references"].as_array_mut().unwrap() {
            for row in model_refs.as_array_mut().unwrap() {
                let offset = row["$f32"].as_u64().unwrap() as usize;
                let n = row["n"].as_u64().unwrap() as usize;
                let inline: Vec<Value> = floats[offset..offset + n]
                    .iter()
                    .map(|&v| json!(f64::from(v)))
                    .collect();
                *row = Value::Array(inline);
            }
        }
        let inline_header = serde_json::to_vec(&header).unwrap();
        let mut inline_bin = (inline_header.len() as u32).to_le_bytes().to_vec();
        inline_bin.extend_from_slice(&inline_header);
        inline_bin.resize(inline_bin.len().div_ceil(4) * 4, 0);
        inline_bin.extend_from_slice(planes);
        let compact_bank = crate::modeltrace::gunzip_bytes(FILES[0].1).unwrap();
        let inline_detector = lmfpd::Detector::load_bytes(&compact_bank, &inline_bin).unwrap();

        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/contracts/lm-detector/analyze.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 14);
        assert!(cases.iter().any(|c| c["name"] == "strict-overlong"));
        for case in cases {
            let outputs: Vec<lmfpd::Output> =
                serde_json::from_value(case["outputs"].clone()).unwrap();
            let strict = case["strict"] == true;
            let a = bundled.detector.analyze(&outputs, strict).unwrap();
            let b = inline_detector.analyze(&outputs, strict).unwrap();
            assert_eq!(a.results.len(), b.results.len(), "{}", case["name"]);
            for (ra, rb) in a.results.iter().zip(&b.results) {
                assert_eq!(ra.model, rb.model);
                assert_eq!(ra.score.to_bits(), rb.score.to_bits(), "{}", case["name"]);
                assert_eq!(
                    ra.probability.map(f64::to_bits),
                    rb.probability.map(f64::to_bits),
                    "{}",
                    case["name"]
                );
            }
        }
    }

    #[tokio::test]
    async fn background_sync_failure_records_idle_failed_and_concurrent_sync_returns_409() {
        let root = tempfile::tempdir().unwrap();
        let bank = test_bank(root.path());
        let held = bank.sync_lock.clone().lock_owned().await;
        assert_eq!(bank.request_sync().await.unwrap_err().status.as_u16(), 409);
        drop(held);

        let err = Error::new(409, "上游 SDK 已变化，请升级服务端；当前检测库已保留");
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
            "上游 SDK 已变化，请升级服务端；当前检测库已保留"
        );
    }
}
