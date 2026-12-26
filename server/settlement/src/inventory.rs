use crate::{
    error::{Error, Result},
    json::{flag, int, text},
    source::Source,
    store::{self, Store},
    time,
};
use serde_json::{Value, json};
use sqlx::Connection;
use std::{
    collections::{BTreeMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, RwLock};

#[derive(Clone)]
pub struct AccountSnapshot {
    pub rows: BTreeMap<i64, Value>,
    pub revision: String,
    pub checked_at: Value,
    pub error: Value,
    pub last_attempt: Option<Instant>,
    pub dirty: bool,
}

impl AccountSnapshot {
    pub fn active(&self) -> Vec<Value> {
        self.rows
            .values()
            .rev()
            .filter(|a| !flag(a, "deleted") && a["id"] == a["root_id"])
            .cloned()
            .collect()
    }
    pub fn state(&self) -> Value {
        let mut active_ids = Vec::new();
        let mut accounts = Vec::new();
        for v in self
            .rows
            .values()
            .rev()
            .filter(|a| !flag(a, "deleted") && a["id"] == a["root_id"])
        {
            active_ids.push(int(v, "id"));
            accounts.push(json!({"id": v["id"], "name": v["name"]}));
        }
        json!({
            "revision": self.revision,
            "checked_at": self.checked_at,
            "error": self.error,
            "active_ids": active_ids,
            "accounts": accounts,
        })
    }
    pub fn state_from_active(&self, active: &[Value]) -> Value {
        json!({
            "revision": self.revision,
            "checked_at": self.checked_at,
            "error": self.error,
            "active_ids": active.iter().map(|v| int(v, "id")).collect::<Vec<_>>(),
            "accounts": active.iter().map(|v| json!({"id": v["id"], "name": v["name"]})).collect::<Vec<_>>(),
        })
    }
}

#[derive(Clone)]
pub struct Inventory {
    pub state: Arc<RwLock<AccountSnapshot>>,
    fetch_seq: Arc<AtomicU64>,
    applied_fetch_seq: Arc<AtomicU64>,
    write_seq: Arc<AtomicU64>,
    persisted_seq: Arc<AtomicU64>,
    background_running: Arc<AtomicBool>,
    refresh_lock: Arc<Mutex<()>>,
    store: Store,
    source: Source,
}

impl Inventory {
    pub async fn new(store: Store, source: Source) -> Result<Self> {
        let mut db = store.read().await?;
        let rows = store::all(&mut db, "SELECT * FROM accounts", &[])
            .await?
            .into_iter()
            .map(|r| (int(&r, "id"), r))
            .collect();
        Ok(Self {
            store,
            source,
            fetch_seq: Arc::new(AtomicU64::new(0)),
            applied_fetch_seq: Arc::new(AtomicU64::new(0)),
            write_seq: Arc::new(AtomicU64::new(0)),
            persisted_seq: Arc::new(AtomicU64::new(0)),
            background_running: Arc::new(AtomicBool::new(false)),
            refresh_lock: Arc::new(Mutex::new(())),
            state: Arc::new(RwLock::new(AccountSnapshot {
                rows,
                revision: String::new(),
                checked_at: Value::Null,
                error: json!("账号状态尚未同步"),
                last_attempt: None,
                dirty: false,
            })),
        })
    }

    pub fn begin_fetch(&self) -> u64 {
        self.fetch_seq.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn set_background_running(&self, running: bool) {
        self.background_running.store(running, Ordering::Release);
    }

    fn read_ttl(&self) -> Duration {
        if self.background_running.load(Ordering::Acquire) {
            Duration::from_secs(15)
        } else {
            Duration::from_secs(4)
        }
    }

    pub async fn snapshot_for_read(&self) -> (Value, bool) {
        let ttl = self.read_ttl();
        {
            let snapshot = self.state.read().await;
            if snapshot.last_attempt.is_some_and(|t| t.elapsed() < ttl) {
                return (snapshot.state(), false);
            }
        }
        let state = self.refresh_with_ttl(false, ttl).await;
        (state, true)
    }

    pub async fn active_snapshot(&self) -> (Value, Vec<Value>) {
        let ttl = self.read_ttl();
        {
            let snapshot = self.state.read().await;
            if snapshot.last_attempt.is_some_and(|t| t.elapsed() < ttl) {
                let active = snapshot.active();
                return (snapshot.state_from_active(&active), active);
            }
        }
        let _ = self.refresh_with_ttl(false, ttl).await;
        let snapshot = self.state.read().await;
        let active = snapshot.active();
        (snapshot.state_from_active(&active), active)
    }

    pub(crate) async fn needs_persist(&self) -> bool {
        self.persisted_seq.load(Ordering::Acquire) < self.write_seq.load(Ordering::Acquire)
            || self.state.read().await.dirty
    }

    pub(crate) async fn mark_persisted(&self, seq: u64) {
        let mut state = self.state.write().await;
        let prev = self.persisted_seq.fetch_max(seq, Ordering::AcqRel);
        if prev.max(seq) >= self.write_seq.load(Ordering::Acquire) {
            state.dirty = false;
        }
    }

    pub async fn apply_snapshot(&self, seq: u64, raw: Vec<Value>) -> Result<bool> {
        let raw_len = raw.len();
        let current: BTreeMap<_, _> = raw.into_iter().map(|a| (int(&a, "id"), a)).collect();
        if current.len() != raw_len || current.keys().any(|id| *id <= 0) {
            tracing::warn!("upstream account snapshot contained invalid or duplicate account ids");
            return Err(Error::unavailable());
        }
        let mut state = self.state.write().await;
        if seq <= self.applied_fetch_seq.load(Ordering::Acquire) {
            return Ok(false);
        }
        state.last_attempt = Some(Instant::now());
        let known: BTreeMap<i64, i64> = state
            .rows
            .iter()
            .map(|(id, a)| (*id, int(a, "root_id")))
            .collect();
        let roots = roots(&current, &known)?;
        let mut rows: BTreeMap<i64, Value> = state
            .rows
            .iter()
            .filter(|(id, _)| !current.contains_key(id))
            .map(|(id, a)| {
                let mut a = a.clone();
                a["deleted"] = json!(1);
                (*id, a)
            })
            .collect();
        for (id, a) in current {
            rows.insert(
                id,
                json!({
                    "id": id,
                    "name": a["name"],
                    "platform": a["platform"],
                    "status": a["status"],
                    "deleted": i64::from(flag(&a, "deleted")),
                    "root_id": roots[&id],
                    "created_at": time::instant(text(&a, "created_at"))?,
                }),
            );
        }
        self.applied_fetch_seq.store(seq, Ordering::Release);
        let stamp = time::now();
        let changed = rows != state.rows;
        if changed {
            self.write_seq.fetch_add(1, Ordering::AcqRel);
        }
        state.dirty |= changed;
        if changed || state.revision.is_empty() {
            state.revision = stamp.clone();
        }
        state.rows = rows;
        state.checked_at = json!(stamp);
        state.error = Value::Null;
        Ok(true)
    }

    pub async fn refresh(&self, force: bool) -> Value {
        self.refresh_with_ttl(force, Duration::from_secs(4)).await
    }

    pub async fn refresh_background(&self) -> Value {
        self.refresh_with_ttl(false, Duration::ZERO).await
    }

    async fn refresh_with_ttl(&self, force: bool, ttl: Duration) -> Value {
        if !force && !ttl.is_zero() {
            let snapshot = self.state.read().await;
            if snapshot.last_attempt.is_some_and(|t| t.elapsed() < ttl) {
                return snapshot.state();
            }
        }
        let guard = if force {
            Some(self.refresh_lock.lock().await)
        } else {
            self.refresh_lock.try_lock().ok()
        };
        let Some(_guard) = guard else {
            return self.state.read().await.state();
        };
        if !force && !ttl.is_zero() {
            let snapshot = self.state.read().await;
            if snapshot.last_attempt.is_some_and(|t| t.elapsed() < ttl) {
                return snapshot.state();
            }
        }
        self.state.write().await.last_attempt = Some(Instant::now());
        let seq = self.begin_fetch();
        let fetch_result: Result<bool> = async {
            let raw = self.source.accounts().await?;
            self.apply_snapshot(seq, raw).await
        }
        .await;
        if let Err(err) = fetch_result {
            tracing::warn!(error = %err, "account inventory refresh failed");
            let mut state = self.state.write().await;
            if seq >= self.applied_fetch_seq.load(Ordering::Acquire) {
                state.error = json!("账号状态核对失败，暂保留最近列表");
            }
        } else if self.needs_persist().await
            && let Some(mut conn) = self.store.writes.try_acquire()
        {
            // Keep local persistence failures separate from upstream refresh health:
            // the in-memory snapshot stays valid and remains marked dirty for retry.
            let persist_result: Result<u64> = async {
                let mut tx = conn.begin_with("BEGIN IMMEDIATE").await?;
                let seq = self.persist_seq(&mut tx).await?;
                tx.commit().await?;
                Ok(seq)
            }
            .await;
            match persist_result {
                Ok(seq) => self.mark_persisted(seq).await,
                Err(err) => {
                    tracing::warn!(error = %err, "account inventory local persistence deferred");
                }
            }
        }
        self.state.read().await.state()
    }

    pub(crate) async fn persist_seq(&self, db: &mut sqlx::SqliteConnection) -> Result<u64> {
        let (rows, seq) = {
            let state = self.state.read().await;
            (
                state.rows.values().cloned().collect::<Vec<_>>(),
                self.write_seq.load(Ordering::Acquire),
            )
        };
        for chunk in rows.chunks(256) {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO accounts(id,name,root_id,platform,status,deleted,created_at) ",
            );
            q.push_values(chunk, |mut b, row| {
                b.push_bind(int(row, "id"))
                    .push_bind(text(row, "name"))
                    .push_bind(int(row, "root_id"))
                    .push_bind(text(row, "platform"))
                    .push_bind(text(row, "status"))
                    .push_bind(int(row, "deleted"))
                    .push_bind(text(row, "created_at"));
            });
            q.push(
                " ON CONFLICT(id) DO UPDATE SET name=excluded.name,root_id=excluded.root_id,platform=excluded.platform,status=excluded.status,deleted=excluded.deleted,created_at=excluded.created_at WHERE accounts.name IS NOT excluded.name OR accounts.root_id IS NOT excluded.root_id OR accounts.platform IS NOT excluded.platform OR accounts.status IS NOT excluded.status OR accounts.deleted IS NOT excluded.deleted OR accounts.created_at IS NOT excluded.created_at",
            );
            q.build().execute(&mut *db).await?;
        }
        Ok(seq)
    }
}

pub fn roots(
    current: &BTreeMap<i64, Value>,
    known: &BTreeMap<i64, i64>,
) -> Result<BTreeMap<i64, i64>> {
    let mut roots = BTreeMap::new();
    for id in current.keys() {
        let mut aid = *id;
        let mut seen = HashSet::new();
        while let Some(a) = current.get(&aid) {
            let p = int(a, "parent_account_id");
            if p == 0 {
                break;
            }
            if !seen.insert(aid) {
                return Err(Error::invalid("账号归属循环"));
            }
            aid = p;
        }
        roots.insert(
            *id,
            if current.contains_key(&aid) {
                aid
            } else {
                *known.get(&aid).unwrap_or(&aid)
            },
        );
    }
    Ok(roots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    fn account(id: i64, name: &str, deleted: bool) -> Value {
        json!({
            "id": id,
            "name": name,
            "platform": "claude",
            "status": "active",
            "deleted": deleted,
            "parent_account_id": 0,
            "created_at": "2025-01-01T00:00:00Z",
        })
    }

    #[tokio::test]
    async fn older_fetch_seq_snapshot_cannot_overwrite_newer_snapshot_in_memory_or_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let fixture = dir.path().join("fixture.json");
        std::fs::write(&fixture, r#"{"accounts":[],"users":[],"usage":[]}"#).unwrap();
        let store = Store::open(&dir.path().join("settlement.db"))
            .await
            .unwrap();
        let config = Config {
            data_dir: dir.path().to_path_buf(),
            source_url: String::new(),
            fixture: Some(fixture),
            origin: "https://example.invalid".to_owned(),
            verify_url: "http://127.0.0.1:1".to_owned(),
            bind: "127.0.0.1:0".parse().unwrap(),
            background: false,
            read_only: false,
            external_writes: false,
            test: true,
            revision: "test".to_owned(),
            assets: dir.path().to_path_buf(),
        };
        let source = Source::new(&config).await.unwrap();
        let inventory = Inventory::new(store.clone(), source).await.unwrap();

        // Seed initial state (seq 1) with two live accounts.
        let seed_seq = inventory.begin_fetch();
        assert!(
            inventory
                .apply_snapshot(
                    seed_seq,
                    vec![account(100, "Alpha v1", false), account(200, "Beta", false)],
                )
                .await
                .unwrap()
        );
        {
            let mut db = store.write().await.unwrap();
            let pseq = inventory.persist_seq(&mut db).await.unwrap();
            db.commit().await.unwrap();
            inventory.mark_persisted(pseq).await;
        }
        assert!(!inventory.needs_persist().await);

        // Simulate scheduled sync beginning a fetch BEFORE Inventory::refresh,
        // while Inventory::refresh starts after it and applies a newer snapshot first.
        let sync_seq = inventory.begin_fetch();
        let refresh_seq = inventory.begin_fetch();
        assert!(sync_seq < refresh_seq);

        // Newer refresh renames 100 and omits 200 (deleted), without persisting yet.
        assert!(
            inventory
                .apply_snapshot(refresh_seq, vec![account(100, "Alpha v2", false)])
                .await
                .unwrap()
        );
        assert!(inventory.needs_persist().await);

        // Older scheduled sync finishes later with stale pre-rename, pre-delete snapshot:
        // must be ignored in memory AND must not corrupt subsequent SQLite persistence.
        assert!(
            !inventory
                .apply_snapshot(
                    sync_seq,
                    vec![
                        account(100, "Alpha stale", false),
                        account(200, "Beta", false),
                    ],
                )
                .await
                .unwrap()
        );
        {
            let state = inventory.state.read().await;
            assert_eq!(text(&state.rows[&100], "name"), "Alpha v2");
            assert_eq!(int(&state.rows[&200], "deleted"), 1);
        }

        // Persist (as sync.rs does) and verify SQLite receives the newer snapshot, not the stale one.
        {
            let mut db = store.write().await.unwrap();
            let pseq = inventory.persist_seq(&mut db).await.unwrap();
            db.commit().await.unwrap();
            inventory.mark_persisted(pseq).await;
        }
        assert!(!inventory.needs_persist().await);
        {
            let mut db = store.read().await.unwrap();
            let rows: BTreeMap<i64, Value> = store::all(&mut db, "SELECT * FROM accounts", &[])
                .await
                .unwrap()
                .into_iter()
                .map(|r| (int(&r, "id"), r))
                .collect();
            assert_eq!(text(&rows[&100], "name"), "Alpha v2");
            assert_eq!(int(&rows[&200], "deleted"), 1);
        }

        // A stale or duplicate-seq snapshot arriving after persistence must not mark inventory dirty again.
        for stale_seq in [0, sync_seq, refresh_seq] {
            assert!(
                !inventory
                    .apply_snapshot(
                        stale_seq,
                        vec![
                            account(100, "Alpha stale", false),
                            account(200, "Beta", false),
                        ],
                    )
                    .await
                    .unwrap()
            );
        }
        assert!(!inventory.needs_persist().await);

        // A strictly newer sequence applies normally and marks inventory dirty for persistence.
        let newer_seq = inventory.begin_fetch();
        assert!(
            inventory
                .apply_snapshot(newer_seq, vec![account(100, "Alpha v3", false)])
                .await
                .unwrap()
        );
        assert!(inventory.needs_persist().await);
        assert_eq!(
            text(&inventory.state.read().await.rows[&100], "name"),
            "Alpha v3"
        );
    }
}
