//! State file paths may be shared by independently configured instance leases.
//! The advisory lock also records prior writes, so a missing file fails closed after restart.
use crate::error::{Error, Result};
use fs2::FileExt;
use serde_json::{json, Value};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

fn lock_indicates_persisted(lock_path: &Path) -> bool {
    let Ok(mut file) = File::open(lock_path) else {
        return false;
    };
    let _ = file.lock_shared();
    let mut buf = [0u8; 2];
    !matches!(file.read(&mut buf), Ok(1) if buf[0] == b'N')
}

fn read_lock_bytes(file: &mut File) -> std::io::Result<(usize, [u8; 2])> {
    let mut buf = [0u8; 2];
    file.seek(SeekFrom::Start(0))?;
    let read = file.read(&mut buf)?;
    Ok((read, buf))
}

fn write_lock_marker(file: &mut File, marker: u8) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&[marker])?;
    file.set_len(1)?;
    file.sync_data()
}

type Validator = fn(&Value) -> Result<()>;
type Loader = fn(&mut Value) -> Result<bool>;
type CachedSnapshot = Option<(FileStamp, u64, Arc<Value>, bool)>;

static NEXT_CACHE_REVISION: AtomicU64 = AtomicU64::new(1);

fn next_cache_revision() -> u64 {
    NEXT_CACHE_REVISION.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FileStamp {
    length: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl From<&fs::Metadata> for FileStamp {
    fn from(metadata: &fs::Metadata) -> Self {
        Self {
            length: metadata.len(),
            modified: metadata.modified().ok(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        }
    }
}

enum Defaults {
    Eager(Arc<Value>),
    Lazy(fn() -> Value),
}

struct Inner {
    path: PathBuf,
    lock_path: PathBuf,
    defaults: Defaults,
    default_revision: u64,
    existed: AtomicBool,
    lock_persisted: AtomicBool,
    mutex: Mutex<()>,
    validate: Validator,
    load: Loader,
    cache: Mutex<CachedSnapshot>,
    wake: tokio::sync::Notify,
}

#[derive(Clone)]
pub struct Store(Arc<Inner>);

pub fn valid_object(value: &Value) -> Result<()> {
    if value.is_object() {
        Ok(())
    } else {
        Err(Error::new(503, "控制状态文件无效"))
    }
}

pub fn valid_policy(value: &Value) -> Result<()> {
    valid_object(value)?;
    if value["version"] == 1 {
        Ok(())
    } else {
        Err(Error::new(503, "控制状态文件版本无效"))
    }
}

impl Store {
    pub fn new(path: impl Into<PathBuf>, defaults: Value, validate: Validator) -> Self {
        let path = path.into();
        let lock_path = path.with_extension("lock");
        Self::with_lock(path, lock_path, defaults, validate)
    }

    pub(crate) fn new_lazy(
        path: impl Into<PathBuf>,
        defaults: fn() -> Value,
        validate: Validator,
    ) -> Self {
        let path = path.into();
        let lock_path = path.with_extension("lock");
        let existed = path.exists() || lock_indicates_persisted(&lock_path);
        Self(Arc::new(Inner {
            path,
            lock_path,
            defaults: Defaults::Lazy(defaults),
            default_revision: next_cache_revision(),
            existed: AtomicBool::new(existed),
            lock_persisted: AtomicBool::new(false),
            mutex: Mutex::new(()),
            validate,
            load: |_| Ok(false),
            cache: Mutex::new(None),
            wake: tokio::sync::Notify::new(),
        }))
    }

    pub fn with_lock(
        path: PathBuf,
        lock_path: PathBuf,
        defaults: Value,
        validate: Validator,
    ) -> Self {
        Self::with_load(path, lock_path, defaults, validate, |_| Ok(false))
    }

    pub(crate) fn with_load(
        path: PathBuf,
        lock_path: PathBuf,
        defaults: Value,
        validate: Validator,
        load: Loader,
    ) -> Self {
        let existed = path.exists() || lock_indicates_persisted(&lock_path);
        Self(Arc::new(Inner {
            path,
            lock_path,
            defaults: Defaults::Eager(Arc::new(defaults)),
            default_revision: next_cache_revision(),
            existed: AtomicBool::new(existed),
            lock_persisted: AtomicBool::new(false),
            mutex: Mutex::new(()),
            validate,
            load,
            cache: Mutex::new(None),
            wake: tokio::sync::Notify::new(),
        }))
    }

    pub fn policy(path: impl Into<PathBuf>, mut defaults: Value) -> Self {
        defaults["version"] = json!(1);
        Self::new(path, defaults, valid_policy)
    }

    fn default_value(&self) -> Arc<Value> {
        match &self.0.defaults {
            Defaults::Eager(doc) => doc.clone(),
            Defaults::Lazy(build) => Arc::new(build()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.0.path
    }

    pub(crate) fn notified(&self) -> tokio::sync::futures::Notified<'_> {
        self.0.wake.notified()
    }
    pub(crate) fn evict_cache(&self) {
        if let Ok(mut cache) = self.0.cache.lock() {
            *cache = None;
        }
    }

    /// Immutable snapshots outlive the cache lock and remain stable after a write.
    /// Callers can project a record without copying unrelated history.
    pub fn read_shared(&self) -> Result<Arc<Value>> {
        Ok(self.read_shared_versioned()?.1)
    }

    pub(crate) fn cache_revision(&self) -> Result<u64> {
        Ok(self.read_shared_versioned()?.0)
    }

    pub(crate) fn read_shared_versioned(&self) -> Result<(u64, Arc<Value>)> {
        let (revision, value, _) = self.read_snapshot()?;
        Ok((revision, value))
    }

    fn read_snapshot(&self) -> Result<(u64, Arc<Value>, bool)> {
        self.read_snapshot_inner(false)
    }

    fn read_snapshot_inner(&self, under_lock: bool) -> Result<(u64, Arc<Value>, bool)> {
        match fs::metadata(&self.0.path) {
            Ok(metadata) => {
                let stamp = FileStamp::from(&metadata);
                let cache = self.0.cache.lock().map_err(|_| Error::internal())?;
                if let Some((cached_stamp, rev, value, migrated)) = cache.as_ref() {
                    if *cached_stamp == stamp {
                        return Ok((*rev, value.clone(), *migrated));
                    }
                }
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && !self.0.existed.load(Ordering::Acquire)
                    && (under_lock || !self.0.lock_path.exists()) =>
            {
                return Ok((self.0.default_revision, self.default_value(), false));
            }
            Err(_) => {
                *self.0.cache.lock().map_err(|_| Error::internal())? = None;
            }
        }
        if under_lock {
            self.read_disk(true)
        } else {
            blocking_file_io(|| self.read_disk(false))
        }
    }

    fn read_disk(&self, under_lock: bool) -> Result<(u64, Arc<Value>, bool)> {
        match File::open(&self.0.path) {
            Ok(mut file) => self.decode_open_file(&mut file),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if self.0.existed.load(Ordering::Acquire) {
                    return Err(Error::new(503, "控制状态文件丢失"));
                }
                if !under_lock {
                    if let Ok(mut lock_file) = File::open(&self.0.lock_path) {
                        let _ = lock_file.lock_shared();
                        // Re-check JSON under the shared lock in case a concurrent
                        // Store just finished persisting it alongside marker `P`.
                        if let Ok(mut file) = File::open(&self.0.path) {
                            return self.decode_open_file(&mut file);
                        }
                        if !matches!(read_lock_bytes(&mut lock_file), Ok((1, buf)) if buf[0] == b'N')
                        {
                            self.0.existed.store(true, Ordering::Release);
                            return Err(Error::new(503, "控制状态文件丢失"));
                        }
                    }
                }
                Ok((self.0.default_revision, self.default_value(), false))
            }
            Err(_) => Err(Error::new(503, "无法读取控制状态文件")),
        }
    }

    fn decode_open_file(&self, file: &mut File) -> Result<(u64, Arc<Value>, bool)> {
        let before = FileStamp::from(&file.metadata()?);
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let mut value: Value =
            serde_json::from_slice(&bytes).map_err(|_| Error::new(503, "控制状态文件无效"))?;
        (self.0.validate)(&value)?;
        let migrated = (self.0.load)(&mut value)?;
        let value = Arc::new(value);
        self.0.existed.store(true, Ordering::Release);
        // Never label bytes with metadata from a replacement file.
        // Transactions always read under the file lock; read snapshots
        // may observe either side of a concurrent atomic replacement.
        let stable = FileStamp::from(&file.metadata()?) == before
            && fs::metadata(&self.0.path)
                .is_ok_and(|metadata| FileStamp::from(&metadata) == before);
        let mut cache = self.0.cache.lock().map_err(|_| Error::internal())?;
        if stable {
            if let Some((cached_stamp, cached_rev, cached_val, cached_migrated)) = cache.as_ref() {
                if *cached_stamp == before && *cached_val == value {
                    return Ok((*cached_rev, cached_val.clone(), *cached_migrated));
                }
            }
            let rev = next_cache_revision();
            *cache = Some((before, rev, value.clone(), migrated));
            Ok((rev, value, migrated))
        } else {
            *cache = None;
            Ok((next_cache_revision(), value, migrated))
        }
    }

    pub fn transaction<T>(&self, action: impl FnOnce(&mut Value) -> Result<T>) -> Result<T> {
        self.transaction_validated(action, self.0.validate)
    }

    pub(crate) fn transaction_checked<T>(
        &self,
        action: impl FnOnce(&mut Value, &mut bool) -> Result<T>,
    ) -> Result<T> {
        blocking_file_io(|| {
            self.transaction_blocking_inner(action, |_, after| (self.0.validate)(after))
                .map(|(_, result)| result)
        })
    }

    pub(crate) fn transaction_versioned<T>(
        &self,
        action: impl FnOnce(&mut Value) -> Result<T>,
    ) -> Result<(Option<u64>, T)> {
        blocking_file_io(|| self.transaction_blocking(action, |_, after| (self.0.validate)(after)))
    }

    pub(crate) fn transaction_validated<T>(
        &self,
        action: impl FnOnce(&mut Value) -> Result<T>,
        validate: impl FnOnce(&Value) -> Result<()>,
    ) -> Result<T> {
        self.transaction_diff_validated(action, |_, after| validate(after))
    }

    pub(crate) fn transaction_diff_validated<T>(
        &self,
        action: impl FnOnce(&mut Value) -> Result<T>,
        validate: impl FnOnce(&Value, &Value) -> Result<()>,
    ) -> Result<T> {
        blocking_file_io(|| {
            self.transaction_blocking(action, validate)
                .map(|(_, result)| result)
        })
    }

    fn transaction_blocking<T>(
        &self,
        action: impl FnOnce(&mut Value) -> Result<T>,
        validate: impl FnOnce(&Value, &Value) -> Result<()>,
    ) -> Result<(Option<u64>, T)> {
        self.transaction_blocking_inner(
            |value, mutated| {
                *mutated = true;
                action(value)
            },
            validate,
        )
    }

    fn transaction_blocking_inner<T>(
        &self,
        action: impl FnOnce(&mut Value, &mut bool) -> Result<T>,
        validate: impl FnOnce(&Value, &Value) -> Result<()>,
    ) -> Result<(Option<u64>, T)> {
        let _mutex = self.0.mutex.lock().map_err(|_| Error::internal())?;
        let parent = self.0.path.parent().ok_or_else(Error::internal)?;
        fs::create_dir_all(parent)?;
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut lock = options.open(&self.0.lock_path)?;
        lock.lock_exclusive()?;
        private_permissions(&lock)?;
        let file_exists = self.0.path.exists();
        if !self.0.lock_persisted.load(Ordering::Acquire) || !file_exists {
            let (read, buf) = read_lock_bytes(&mut lock)?;
            if file_exists {
                if read != 1 || buf[0] != b'P' {
                    write_lock_marker(&mut lock, b'P')?;
                }
                self.0.lock_persisted.store(true, Ordering::Release);
            } else if read == 0 && !self.0.existed.load(Ordering::Acquire) {
                // Mark a newly created lock as unpersisted before running the closure so a
                // failed first transaction never causes a permanent 503 lockout on restart.
                write_lock_marker(&mut lock, b'N')?;
            } else if !(read == 1 && buf[0] == b'N') {
                // Another Store persisted state (marker `P`) or a legacy 0-byte lock was
                // present while `existed` was true; fail closed instead of recreating defaults.
                self.0.existed.store(true, Ordering::Release);
            }
        }
        // Recheck the current file stamp under the cross-process lock. Reuse
        // validated bytes only while that identity is unchanged.
        let (prev_rev, previous, migrated) = self.read_snapshot_inner(true)?;
        let mut value = (*previous).clone();
        let mut mutated = false;
        let result = action(&mut value, &mut mutated)?;
        let first_write = !self.0.existed.load(Ordering::Acquire);
        let changed = mutated && value != *previous;
        let should_persist = migrated || (first_write && mutated) || changed;
        let committed_rev = if should_persist {
            if migrated || first_write {
                (self.0.validate)(&value)?;
            }
            if changed {
                validate(&previous, &value)?;
            }
            write_json(&self.0.path, &value)?;
            if !self.0.lock_persisted.load(Ordering::Acquire) {
                write_lock_marker(&mut lock, b'P')?;
                self.0.lock_persisted.store(true, Ordering::Release);
            }
            let mut next_rev = None;
            let cached = fs::metadata(&self.0.path).ok().map(|metadata| {
                let rev = next_cache_revision();
                next_rev = Some(rev);
                (FileStamp::from(&metadata), rev, Arc::new(value), false)
            });
            *self.0.cache.lock().map_err(|_| Error::internal())? = cached;
            self.0.wake.notify_waiters();
            next_rev
        } else {
            Some(prev_rev)
        };
        if should_persist || file_exists {
            self.0.existed.store(true, Ordering::Release);
        }
        // File drop releases the OS lock on every error path too.
        Ok((committed_rev, result))
    }
}

pub fn write_json(path: &Path, value: &Value) -> Result<()> {
    let parent = path.parent().ok_or_else(Error::internal)?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".sub2ops-state-")
        .tempfile_in(parent)?;
    private_permissions(temporary.as_file())?;
    {
        let mut writer = BufWriter::new(temporary.as_file_mut());
        serde_json::to_writer(&mut writer, value)?;
        writer.write_all(b"\n")?;
        writer.flush()?;
    }
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|_| Error::internal())?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

/// Tighten the opened file, without following a path that could be replaced.
/// Callers of persistent lock files must hold the lock before changing its mode.
pub(crate) fn private_permissions(file: &File) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        if file.metadata()?.permissions().mode() & 0o777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(not(unix))]
    let _ = file;
    Ok(())
}

pub fn read_config(path: &Path) -> Result<Value> {
    match fs::read(path) {
        Ok(bytes) => {
            let value =
                serde_json::from_slice(&bytes).map_err(|_| Error::new(503, "配置文件无效"))?;
            valid_object(&value)?;
            Ok(value)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(_) => Err(Error::new(503, "无法读取配置文件")),
    }
}

/// Compatibility diagnostic only: never change modes or reject old files.
pub(crate) fn diagnose_permissions(path: &Path, resource: &'static str) {
    match fs::metadata(path) {
        #[cfg(unix)]
        Ok(metadata) if metadata.permissions().mode() & 0o777 != 0o600 => {
            eprintln!("startup_diagnostic resource={resource} error_code=existing_permissions");
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            eprintln!("startup_diagnostic resource={resource} error_code=metadata_unavailable");
        }
        _ => {}
    }
}

pub(crate) fn blocking_file_io<T>(action: impl FnOnce() -> T) -> T {
    if tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread)
    {
        tokio::task::block_in_place(action)
    } else {
        action()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cached_reads_observe_atomic_and_in_place_changes_without_hiding_damage() {
        use std::sync::atomic::AtomicUsize;
        static VALIDATIONS: AtomicUsize = AtomicUsize::new(0);
        fn validate(value: &Value) -> Result<()> {
            VALIDATIONS.fetch_add(1, Ordering::SeqCst);
            valid_policy(value)
        }
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("state.json");
        let store = Store::new(&path, json!({"version":1,"value":1}), validate);
        store.transaction(|_| Ok(())).unwrap();
        let first = store.read_shared().unwrap();
        assert_eq!(first["value"], 1);
        let validations = VALIDATIONS.load(Ordering::SeqCst);
        let bytes = fs::read(&path).unwrap();
        store.transaction(|_| Ok(())).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert!(Arc::ptr_eq(&first, &store.read_shared().unwrap()));
        assert_eq!(store.read_shared().unwrap()["value"], 1);
        assert_eq!(VALIDATIONS.load(Ordering::SeqCst), validations);
        fs::write(
            &path,
            serde_json::to_vec_pretty(&json!({"version":1,"value":2})).unwrap(),
        )
        .unwrap();
        assert_eq!(store.read_shared().unwrap()["value"], 2);
        assert_eq!(
            first["value"], 1,
            "external replacement cannot mutate retained snapshots"
        );
        assert_eq!(VALIDATIONS.load(Ordering::SeqCst), validations + 1);
        fs::write(&path, b"{\"version\":1,\"value\":3}").unwrap();
        assert_eq!(store.read_shared().unwrap()["value"], 3);
        fs::write(&path, b"{fixture-corrupt-state}").unwrap();
        assert!(store.read_shared().is_err());
        assert!(store
            .transaction(|value| {
                value["value"] = 4.into();
                Ok(())
            })
            .is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{fixture-corrupt-state}");
        fs::remove_file(&path).unwrap();
        assert!(store.read_shared().is_err());
        assert!(store.0.cache.lock().unwrap().is_none());
    }
    #[test]
    fn shared_snapshots_remain_stable_across_concurrent_and_rejected_writes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::policy(dir.path().join("state.json"), json!({"value":1}));
        store.transaction(|_| Ok(())).unwrap();
        let retained = store.read_shared().unwrap();
        let writer = store.clone();
        std::thread::spawn(move || {
            writer.transaction(|data| {
                data["value"] = json!(2);
                Ok(())
            })
        })
        .join()
        .unwrap()
        .unwrap();
        let current = store.read_shared().unwrap();
        assert_eq!(retained["value"], 1);
        assert_eq!(current["value"], 2);
        let mut owned = (*store.read_shared().unwrap()).clone();
        owned["value"] = json!(3);
        assert_eq!(store.read_shared().unwrap()["value"], 2);
        let rejected: Result<()> = store.transaction(|data| {
            data["value"] = json!(4);
            Err(Error::invalid())
        });
        assert!(rejected.is_err());
        assert_eq!(retained["value"], 1);
        assert_eq!(current["value"], 2);
        assert_eq!(store.read_shared().unwrap()["value"], 2);
    }
    #[test]
    fn selected_validation_preserves_snapshots_and_atomic_file_format() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let store = Store::policy(&path, json!({"value":1}));
        store.transaction(|_| Ok(())).unwrap();
        let before = store.read_shared().unwrap();
        let change = |data: &mut Value| {
            data["value"] = json!(2);
            Ok(())
        };
        assert!(store
            .transaction_validated(change, |_| Err(Error::invalid()))
            .is_err());
        assert!(Arc::ptr_eq(&before, &store.read_shared().unwrap()));
        store
            .transaction_validated(change, |data| {
                assert_eq!(data["value"], 2);
                Ok(())
            })
            .unwrap();
        assert_eq!(before["value"], 1);
        let after = store.read_shared().unwrap();
        let mut expected = serde_json::to_vec(&*after).unwrap();
        expected.push(b'\n');
        assert_eq!(fs::read(&path).unwrap(), expected);
        assert_eq!(
            *Store::policy(&path, json!({})).read_shared().unwrap(),
            *after
        );
    }
    #[test]
    fn unchanged_admin_token_does_not_enter_a_transaction() {
        let dir = tempfile::tempdir().unwrap();
        let state = crate::oauth_state::OAuthState::new(dir.path().join("state.json"));
        state.save_admin_token("fixture-admin").unwrap();
        let before = state.0.read_shared().unwrap();
        state.save_admin_token("  fixture-admin  ").unwrap();
        assert!(Arc::ptr_eq(&before, &state.0.read_shared().unwrap()));
        state.save_admin_token("fixture-replacement").unwrap();
        assert_eq!(state.admin_token().unwrap(), "fixture-replacement");
        assert_eq!(before["settings"]["sub2api_admin_token"], "fixture-admin");
        fs::write(state.0.path(), b"{broken").unwrap();
        assert!(state.save_admin_token("fixture-replacement").is_err());
        assert_eq!(fs::read(state.0.path()).unwrap(), b"{broken");
    }
    #[test]
    fn transactions_merge_disk_changes_and_reject_lost_or_corrupt_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let a = Store::policy(&path, json!({"jobs":{}}));
        a.transaction(|value| {
            value["jobs"]["one"] = json!(1);
            Ok(())
        })
        .unwrap();
        let b = Store::policy(&path, json!({"jobs":{}}));
        b.transaction(|value| {
            value["jobs"]["two"] = json!(2);
            Ok(())
        })
        .unwrap();
        a.transaction(|value| {
            value["jobs"]["three"] = json!(3);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            a.read_shared().unwrap()["jobs"].as_object().unwrap().len(),
            3
        );
        fs::write(&path, b"{broken").unwrap();
        assert!(a.transaction(|_| Ok(())).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{broken");
        fs::remove_file(&path).unwrap();
        assert!(a.read_shared().is_err());
        assert!(Store::policy(&path, json!({})).read_shared().is_err());
    }
    #[test]
    fn rejected_transaction_keeps_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let store = Store::policy(&path, json!({}));
        store.transaction(|_| Ok(())).unwrap();
        let before = fs::read(&path).unwrap();
        let result: Result<()> = store.transaction(|value| {
            value["version"] = json!(2);
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(before, fs::read(&path).unwrap());
    }

    #[test]
    fn failed_first_transaction_does_not_lock_out_restart_while_legacy_empty_lock_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let fresh_path = dir.path().join("fresh.json");
        let fresh = Store::policy(&fresh_path, json!({"items":{}}));
        let failed: Result<()> = fresh.transaction(|_| Err(Error::new(409, "conflict")));
        assert_eq!(failed.unwrap_err().status.as_u16(), 409);
        assert!(!fresh_path.exists());
        assert_eq!(fs::read(fresh_path.with_extension("lock")).unwrap(), b"N");

        let restarted = Store::policy(&fresh_path, json!({"items":{}}));
        assert_eq!(restarted.read_shared().unwrap()["items"], json!({}));
        restarted
            .transaction(|v| {
                v["items"]["a"] = json!(1);
                Ok(())
            })
            .unwrap();
        assert_eq!(fs::read(fresh_path.with_extension("lock")).unwrap(), b"P");
        fs::remove_file(&fresh_path).unwrap();
        let missing_after_persist = Store::policy(&fresh_path, json!({"items":{}}));
        assert_eq!(
            missing_after_persist
                .read_shared()
                .unwrap_err()
                .status
                .as_u16(),
            503
        );

        // Legacy 0-byte empty lock with missing JSON must remain fail-closed 503.
        let legacy_path = dir.path().join("legacy.json");
        fs::write(legacy_path.with_extension("lock"), b"").unwrap();
        let legacy = Store::policy(&legacy_path, json!({"items":{}}));
        assert_eq!(legacy.read_shared().unwrap_err().status.as_u16(), 503);
        assert_eq!(
            legacy.transaction(|_| Ok(())).unwrap_err().status.as_u16(),
            503
        );
        assert_eq!(fs::read(legacy_path.with_extension("lock")).unwrap(), b"");

        // Crash between write_json and write_lock_marker(b'P'): existing JSON with b'N' lock
        // must be repaired to b'P' on the next transaction so later file loss still returns 503.
        let crash_path = dir.path().join("crash.json");
        fs::write(&crash_path, b"{\"version\":1,\"items\":{\"x\":1}}\n").unwrap();
        fs::write(crash_path.with_extension("lock"), b"N").unwrap();
        let recovered = Store::policy(&crash_path, json!({"items":{}}));
        recovered
            .transaction_checked(|_, mutated| {
                *mutated = false;
                Ok(())
            })
            .unwrap();
        assert_eq!(fs::read(crash_path.with_extension("lock")).unwrap(), b"P");
        fs::remove_file(&crash_path).unwrap();
        assert_eq!(
            Store::policy(&crash_path, json!({"items":{}}))
                .read_shared()
                .unwrap_err()
                .status
                .as_u16(),
            503
        );

        // Unchanged transaction_checked on a brand-new store must not persist or lock out restart.
        let noop_path = dir.path().join("noop.json");
        let noop = Store::policy(&noop_path, json!({"items":{}}));
        noop.transaction_checked(|_, mutated| {
            *mutated = false;
            Ok(())
        })
        .unwrap();
        assert!(!noop_path.exists());
        assert_eq!(fs::read(noop_path.with_extension("lock")).unwrap(), b"N");
        assert_eq!(
            Store::policy(&noop_path, json!({"items":{}}))
                .read_shared()
                .unwrap()["items"],
            json!({})
        );

        // Dual Store sharing a state file: B starts while lock is `N`, A later persists `P`,
        // then the JSON file is lost — B must observe `P` and fail closed (503) on both
        // read_shared and transaction rather than recreating defaults.
        let shared_path = dir.path().join("shared.json");
        let store_a = Store::policy(&shared_path, json!({"items":{}}));
        let fail_a: Result<()> = store_a.transaction(|_| Err(Error::new(409, "conflict")));
        assert_eq!(fail_a.unwrap_err().status.as_u16(), 409);
        assert_eq!(fs::read(shared_path.with_extension("lock")).unwrap(), b"N");
        let store_b = Store::policy(&shared_path, json!({"items":{}}));
        store_a
            .transaction(|v| {
                v["items"]["persisted"] = json!(true);
                Ok(())
            })
            .unwrap();
        assert_eq!(fs::read(shared_path.with_extension("lock")).unwrap(), b"P");
        fs::remove_file(&shared_path).unwrap();
        assert_eq!(store_b.read_shared().unwrap_err().status.as_u16(), 503);
        let write_b: Result<()> = store_b.transaction(|v| {
            v["items"]["clobbered"] = json!(true);
            Ok(())
        });
        assert_eq!(write_b.unwrap_err().status.as_u16(), 503);
        assert!(
            !shared_path.exists(),
            "Store B must not recreate JSON from defaults after Store A persisted and file disappeared"
        );
    }
}
