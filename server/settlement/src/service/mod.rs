mod calculation;
mod cycles;
#[cfg(test)]
mod digest_vectors;
mod ledger;
pub mod operations;
mod reads;
mod sync;
mod upstream_sources;
pub mod vendor_billing;
mod vendor_groups;
mod vendors;
pub mod verify;
use crate::{
    error::{Error, Result},
    inventory::Inventory,
    json::{digest, dumps, int, merge, text, without},
    source::Source,
    store::{self, Store},
    time,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
    time::Instant,
};
use tokio::sync::{Mutex, RwLock, Semaphore, watch};

pub type Db = sqlx::SqliteConnection;

const MAX_OVERVIEW_CYCLE_CACHE: usize = 256;
const MAX_OVERVIEW_VENDOR_CACHE: usize = 128;

#[derive(Default)]
pub(super) struct SyncHealthState {
    pub last_sync: Option<String>,
    pub last_incremental: Option<String>,
    pub persisted_last_sync: Option<String>,
    pub sync_error: Option<String>,
    pub persisted_at: Option<Instant>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct CycleCacheKey {
    pub cycle_version: i64,
    pub root_version: i64,
    pub cost_fen: i64,
    pub creditor_id: i64,
    pub start: String,
    pub cost_source: String,
    pub cost_kind: String,
    pub start_confirmed: bool,
    pub bill_import_id: i64,
    pub manual_basis_id: i64,
    pub bill_end: Option<String>,
    pub bill_digest: Option<String>,
    pub bill_allocation_mode: String,
    pub bill_difference_confirmed: bool,
    pub has_gap: bool,
    pub upstream_basis: String,
    /// Enabled source kind with source and fetch versions.
    pub upstream: Option<(&'static str, i64, i64)>,
}

impl CycleCacheKey {
    fn is_strictly_older_than(&self, other: &Self) -> bool {
        other.cycle_version >= self.cycle_version
            && other.root_version >= self.root_version
            && (other.cycle_version > self.cycle_version || other.root_version > self.root_version)
    }
}

#[derive(Clone)]
pub(super) struct CachedCycleCalc {
    pub key: CycleCacheKey,
    pub fixed_end: bool,
    pub computed_end: String,
    pub prev_usage_at: Option<String>,
    pub next_usage_at: Option<String>,
    pub result: Value,
    pub seq: u64,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct VendorCacheKey {
    pub period_version: i64,
    pub cost_fen: i64,
    pub creditor_id: i64,
    pub start: String,
    pub start_confirmed: bool,
    pub bill_import_id: i64,
    pub manual_basis_id: i64,
    pub bill_end: Option<String>,
    pub bill_digest: Option<String>,
    pub bill_difference_confirmed: bool,
    pub members: Vec<(i64, i64, i64)>,
    pub gaps: Vec<(i64, String)>,
}

impl VendorCacheKey {
    fn is_strictly_older_than(&self, other: &Self) -> bool {
        if other.period_version > self.period_version {
            return true;
        }
        other.period_version == self.period_version
            && other.members.len() == self.members.len()
            && other
                .members
                .iter()
                .zip(&self.members)
                .all(|((oa, ocv, orv), (sa, scv, srv))| oa == sa && ocv >= scv && orv >= srv)
            && other
                .members
                .iter()
                .zip(&self.members)
                .any(|((_, ocv, orv), (_, scv, srv))| ocv > scv || orv > srv)
    }
}

#[derive(Clone)]
pub(super) struct CachedVendorCalc {
    pub key: VendorCacheKey,
    pub fixed_end: bool,
    pub computed_end: String,
    pub prev_usage_at: Option<String>,
    pub next_usage_at: Option<String>,
    pub result: Value,
    pub seq: u64,
}

#[derive(Clone)]
pub(super) struct CachedEndResult {
    pub computed_end: String,
    pub prev_usage_at: Option<String>,
    pub next_usage_at: Option<String>,
    pub result: Value,
}

#[derive(Clone)]
pub(super) enum InflightOutcome {
    Pending,
    Completed(Arc<CachedEndResult>),
    Failed(u16, String),
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum OverviewInflightKey {
    Cycle {
        cid: i64,
        key: CycleCacheKey,
        fixed_end: bool,
        fixed_end_value: Option<String>,
    },
    Vendor {
        pid: i64,
        key: VendorCacheKey,
        fixed_end: bool,
        fixed_end_value: Option<String>,
    },
}

pub(super) enum OverviewCacheLookup {
    Hit(Value),
    Wait(watch::Receiver<InflightOutcome>),
    Compute(OverviewInflightGuard),
}

pub(super) struct OverviewInflightGuard {
    cache: Arc<std::sync::Mutex<OverviewCalcCache>>,
    key: Box<OverviewInflightKey>,
    tx: Option<watch::Sender<InflightOutcome>>,
}

impl OverviewInflightGuard {
    #[allow(clippy::too_many_arguments)]
    pub fn complete_cycle(
        mut self,
        cid: i64,
        key: CycleCacheKey,
        fixed_end: bool,
        computed_end: String,
        prev_usage_at: Option<String>,
        next_usage_at: Option<String>,
        result: Value,
    ) {
        let shared = Arc::new(CachedEndResult {
            computed_end: computed_end.clone(),
            prev_usage_at: prev_usage_at.clone(),
            next_usage_at: next_usage_at.clone(),
            result: result.clone(),
        });
        {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.put_cycle(
                cid,
                key,
                fixed_end,
                computed_end,
                prev_usage_at,
                next_usage_at,
                result,
            );
            cache.inflight.remove(self.key.as_ref());
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(InflightOutcome::Completed(shared));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn complete_vendor(
        mut self,
        pid: i64,
        key: VendorCacheKey,
        fixed_end: bool,
        computed_end: String,
        prev_usage_at: Option<String>,
        next_usage_at: Option<String>,
        result: Value,
    ) {
        let shared = Arc::new(CachedEndResult {
            computed_end: computed_end.clone(),
            prev_usage_at: prev_usage_at.clone(),
            next_usage_at: next_usage_at.clone(),
            result: result.clone(),
        });
        {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.put_vendor(
                pid,
                key,
                fixed_end,
                computed_end,
                prev_usage_at,
                next_usage_at,
                result,
            );
            cache.inflight.remove(self.key.as_ref());
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(InflightOutcome::Completed(shared));
        }
    }

    pub fn fail(mut self, err: &Error) {
        {
            self.cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .inflight
                .remove(self.key.as_ref());
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(InflightOutcome::Failed(err.status, err.message.clone()));
        }
    }
}

impl Drop for OverviewInflightGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            self.cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .inflight
                .remove(self.key.as_ref());
            drop(tx);
        }
    }
}

pub(super) async fn wait_inflight(
    mut rx: watch::Receiver<InflightOutcome>,
    fixed_end: bool,
    end: &str,
) -> Result<Option<Value>> {
    let current = rx.borrow().clone();
    let outcome = match current {
        InflightOutcome::Pending => {
            let _ = rx.changed().await;
            rx.borrow().clone()
        }
        done => done,
    };
    match outcome {
        InflightOutcome::Completed(entry) => Ok(cache_end_ok(
            fixed_end,
            &entry.computed_end,
            entry.prev_usage_at.as_deref(),
            entry.next_usage_at.as_deref(),
            end,
        )
        .then(|| entry.result.clone())),
        InflightOutcome::Failed(status, message) => Err(Error::new(status, message)),
        InflightOutcome::Pending => Ok(None),
    }
}

fn cache_end_ok(
    fixed_end: bool,
    computed_end: &str,
    prev_usage_at: Option<&str>,
    next_usage_at: Option<&str>,
    end: &str,
) -> bool {
    if fixed_end {
        computed_end == end
    } else if end >= computed_end {
        next_usage_at.is_none_or(|next| end <= next)
    } else {
        prev_usage_at.is_none_or(|prev| end > prev)
    }
}

#[derive(Default)]
pub(super) struct OverviewCalcCache {
    seq: u64,
    cycles: HashMap<i64, CachedCycleCalc>,
    vendors: HashMap<i64, CachedVendorCalc>,
    inflight: HashMap<OverviewInflightKey, watch::Receiver<InflightOutcome>>,
}

impl OverviewCalcCache {
    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }

    pub fn begin_cycle(
        shared: &Arc<std::sync::Mutex<Self>>,
        cid: i64,
        key: &CycleCacheKey,
        end: &str,
        fixed_end: bool,
    ) -> OverviewCacheLookup {
        let mut cache = shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.get_cycle(cid, key, end, fixed_end) {
            return OverviewCacheLookup::Hit(hit);
        }
        let inflight_key = OverviewInflightKey::Cycle {
            cid,
            key: key.clone(),
            fixed_end,
            fixed_end_value: fixed_end.then(|| end.to_owned()),
        };
        if let Some(rx) = cache.inflight.get(&inflight_key) {
            return OverviewCacheLookup::Wait(rx.clone());
        }
        let (tx, rx) = watch::channel(InflightOutcome::Pending);
        cache.inflight.insert(inflight_key.clone(), rx);
        OverviewCacheLookup::Compute(OverviewInflightGuard {
            cache: shared.clone(),
            key: Box::new(inflight_key),
            tx: Some(tx),
        })
    }

    pub fn begin_vendor(
        shared: &Arc<std::sync::Mutex<Self>>,
        pid: i64,
        key: &VendorCacheKey,
        end: &str,
        fixed_end: bool,
    ) -> OverviewCacheLookup {
        let mut cache = shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.get_vendor(pid, key, end, fixed_end) {
            return OverviewCacheLookup::Hit(hit);
        }
        let inflight_key = OverviewInflightKey::Vendor {
            pid,
            key: key.clone(),
            fixed_end,
            fixed_end_value: fixed_end.then(|| end.to_owned()),
        };
        if let Some(rx) = cache.inflight.get(&inflight_key) {
            return OverviewCacheLookup::Wait(rx.clone());
        }
        let (tx, rx) = watch::channel(InflightOutcome::Pending);
        cache.inflight.insert(inflight_key.clone(), rx);
        OverviewCacheLookup::Compute(OverviewInflightGuard {
            cache: shared.clone(),
            key: Box::new(inflight_key),
            tx: Some(tx),
        })
    }

    pub fn get_cycle(
        &self,
        cid: i64,
        key: &CycleCacheKey,
        end: &str,
        fixed_end: bool,
    ) -> Option<Value> {
        let entry = self.cycles.get(&cid)?;
        if entry.key != *key || entry.fixed_end != fixed_end {
            return None;
        }
        cache_end_ok(
            fixed_end,
            &entry.computed_end,
            entry.prev_usage_at.as_deref(),
            entry.next_usage_at.as_deref(),
            end,
        )
        .then(|| entry.result.clone())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put_cycle(
        &mut self,
        cid: i64,
        key: CycleCacheKey,
        fixed_end: bool,
        computed_end: String,
        prev_usage_at: Option<String>,
        next_usage_at: Option<String>,
        result: Value,
    ) {
        if let Some(existing) = self.cycles.get(&cid)
            && key.is_strictly_older_than(&existing.key)
        {
            return;
        }
        if self.cycles.len() >= MAX_OVERVIEW_CYCLE_CACHE
            && !self.cycles.contains_key(&cid)
            && let Some((&oldest_id, _)) = self.cycles.iter().min_by_key(|(_, v)| v.seq)
        {
            self.cycles.remove(&oldest_id);
        }
        let seq = self.next_seq();
        self.cycles.insert(
            cid,
            CachedCycleCalc {
                key,
                fixed_end,
                computed_end,
                prev_usage_at,
                next_usage_at,
                result,
                seq,
            },
        );
    }

    pub fn get_vendor(
        &self,
        pid: i64,
        key: &VendorCacheKey,
        end: &str,
        fixed_end: bool,
    ) -> Option<Value> {
        let entry = self.vendors.get(&pid)?;
        if entry.key != *key || entry.fixed_end != fixed_end {
            return None;
        }
        cache_end_ok(
            fixed_end,
            &entry.computed_end,
            entry.prev_usage_at.as_deref(),
            entry.next_usage_at.as_deref(),
            end,
        )
        .then(|| entry.result.clone())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn put_vendor(
        &mut self,
        pid: i64,
        key: VendorCacheKey,
        fixed_end: bool,
        computed_end: String,
        prev_usage_at: Option<String>,
        next_usage_at: Option<String>,
        result: Value,
    ) {
        if let Some(existing) = self.vendors.get(&pid)
            && key.is_strictly_older_than(&existing.key)
        {
            return;
        }
        if self.vendors.len() >= MAX_OVERVIEW_VENDOR_CACHE
            && !self.vendors.contains_key(&pid)
            && let Some((&oldest_id, _)) = self.vendors.iter().min_by_key(|(_, v)| v.seq)
        {
            self.vendors.remove(&oldest_id);
        }
        let seq = self.next_seq();
        self.vendors.insert(
            pid,
            CachedVendorCalc {
                key,
                fixed_end,
                computed_end,
                prev_usage_at,
                next_usage_at,
                result,
                seq,
            },
        );
    }
}

#[derive(Clone)]
pub struct Service {
    pub store: Store,
    pub source: Source,
    pub inventory: Inventory,
    pub sync_lock: Arc<Mutex<Option<Instant>>>,
    pub(super) sync_state: Arc<RwLock<SyncHealthState>>,
    pub(super) overview_cache: Arc<std::sync::Mutex<OverviewCalcCache>>,
    pub cpu: Arc<Semaphore>,
    pub upstream: Arc<crate::upstream::Upstream>,
}

#[derive(Default)]
pub struct Prepared {
    pub calculations: BTreeMap<i64, (Value, i64)>,
    /// Upstream source and fetch versions read with `calculations`.
    pub upstream_versions: BTreeMap<i64, Option<(i64, i64)>>,
    pub expenses: BTreeMap<i64, Value>,
    pub bill: Option<(Value, i64)>,
    pub vendor_bill: Option<Value>,
}

impl Service {
    pub async fn new(
        store: Store,
        source: Source,
        upstream: Arc<crate::upstream::Upstream>,
    ) -> Result<Self> {
        let inventory = Inventory::new(store.clone(), source.clone()).await?;
        Ok(Self {
            upstream,
            store,
            source,
            inventory,
            sync_lock: Arc::new(Mutex::new(None)),
            sync_state: Arc::new(RwLock::new(SyncHealthState::default())),
            overview_cache: Arc::new(std::sync::Mutex::new(OverviewCalcCache::default())),
            cpu: Arc::new(Semaphore::new(
                std::thread::available_parallelism()
                    .map(usize::from)
                    .unwrap_or(2)
                    .clamp(1, 4),
            )),
        })
    }

    pub async fn sync_health(&self, db: &mut Db) -> Result<(Value, Value)> {
        let rows = store::all(
            db,
            "SELECT key,value FROM meta WHERE key IN ('last_sync','sync_error')",
            &[],
        )
        .await?;
        let mut db_last = Value::Null;
        let mut db_err = Value::Null;
        for row in rows {
            let val: Value = serde_json::from_str(row["value"].as_str().unwrap_or("null"))?;
            match text(&row, "key") {
                "last_sync" => db_last = val,
                "sync_error" => db_err = val,
                _ => {}
            }
        }
        let state = self.sync_state.read().await;
        if let Some(mem_last) = &state.last_sync
            && db_last.as_str() == state.persisted_last_sync.as_deref()
            && db_err.is_null() == state.sync_error.is_none()
        {
            let err = state.sync_error.as_ref().map_or(Value::Null, |e| json!(e));
            return Ok((json!(mem_last), err));
        }
        Ok((db_last, db_err))
    }

    pub async fn flush_sync_state(&self) -> Result<()> {
        let (last_sync, last_inc, sync_err, needs_flush) = {
            let state = self.sync_state.read().await;
            (
                state.last_sync.clone(),
                state.last_incremental.clone(),
                state.sync_error.clone(),
                state.last_sync.is_some() && state.last_sync != state.persisted_last_sync,
            )
        };
        if !needs_flush {
            return Ok(());
        }
        let mut db = self.store.write().await?;
        if let Some(last) = &last_sync {
            store::put(&mut db, "last_sync", &json!(last)).await?;
        }
        store::put(
            &mut db,
            "sync_error",
            &sync_err.as_ref().map_or(Value::Null, |e| json!(e)),
        )
        .await?;
        if let Some(inc) = &last_inc {
            store::exec(
                &mut db,
                "UPDATE rust_sync_state SET last_incremental=? WHERE id=1",
                &[json!(inc)],
            )
            .await?;
        }
        db.commit().await?;
        let mut state = self.sync_state.write().await;
        if state.last_sync == last_sync {
            state.persisted_last_sync = last_sync;
            state.persisted_at = Some(Instant::now());
        }
        Ok(())
    }

    async fn check_idempotency(
        db: &mut Db,
        actor: &Value,
        key: &str,
        action: &str,
        payload: &Value,
        raw: Option<&Value>,
        signature: &str,
    ) -> Result<Option<Value>> {
        if let Some(p) = store::optional(
            db,
            "SELECT signature,response FROM requests WHERE actor_id=? AND key=?",
            &[actor["id"].clone(), json!(key)],
        )
        .await?
        {
            if p["signature"] != signature
                && !crate::input::legacy_signature_matches(
                    text(&p, "signature"),
                    action,
                    payload,
                    raw,
                )
            {
                return Err(Error::conflict("操作编号已用于其他请求"));
            }
            return Ok(Some(serde_json::from_str(text(&p, "response"))?));
        }
        Ok(None)
    }

    pub(crate) async fn replay_with_raw(
        &self,
        actor: &Value,
        key: &str,
        action: &str,
        payload: &Value,
        raw: Option<&Value>,
    ) -> Result<Option<Value>> {
        valid_key(key)?;
        let signature = digest(&json!([action, payload]));
        let mut db = self.store.conn().await?;
        Self::check_idempotency(&mut db, actor, key, action, payload, raw, &signature).await
    }

    pub async fn mutate(
        &self,
        actor: &Value,
        key: &str,
        action: &str,
        payload: &Value,
        prepared: Prepared,
        session_id: Option<&str>,
    ) -> Result<Value> {
        self.mutate_with_raw(actor, key, action, payload, None, prepared, session_id)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn mutate_with_raw(
        &self,
        actor: &Value,
        key: &str,
        action: &str,
        payload: &Value,
        raw: Option<&Value>,
        prepared: Prepared,
        session_id: Option<&str>,
    ) -> Result<Value> {
        valid_key(key)?;
        let signature = digest(&json!([action, payload]));
        let mut db = self.store.write().await?;
        if let Some(replayed) =
            Self::check_idempotency(&mut db, actor, key, action, payload, raw, &signature).await?
        {
            return Ok(replayed);
        }
        let (kind, id) = action
            .split_once(':')
            .map(|(a, b)| (a, b.parse::<i64>().unwrap_or(0)))
            .unwrap_or((action, 0));
        let persisted_seq = if self.inventory.needs_persist().await {
            Some(self.inventory.persist_seq(&mut db).await?)
        } else {
            None
        };
        let result = match kind {
            "add-vendor-members" => self.add_vendor_members(&mut db, actor, id, payload).await?,
            "renew-vendor" => self.renew_vendor(&mut db, actor, id, payload).await?,
            "create-vendor" => self.save_vendor(&mut db, actor, payload).await?,
            "void-vendor" => self.void_vendor(&mut db, actor, id, payload).await?,
            "archive-vendor" => self.archive_vendor(&mut db, actor, id, payload).await?,
            "edit-vendor-period" => self.save_vendor_period(&mut db, actor, id, payload).await?,
            "vendor-start-confirm" => {
                self.confirm_vendor_start(&mut db, actor, id, payload)
                    .await?
            }
            "vendor-bill-confirm" => {
                self.confirm_vendor_bill(&mut db, actor, id, payload, prepared.vendor_bill)
                    .await?
            }
            "create" => self.create_cycle(&mut db, actor, payload).await?,
            "edit" => self.edit_cycle(&mut db, actor, id, payload).await?,
            "start-confirm" => self.confirm_start(&mut db, actor, id, payload).await?,
            "free" => self.free(&mut db, actor, id, payload).await?,
            "upgrade-paid" => self.upgrade_paid(&mut db, actor, id, payload).await?,
            "create-expense" => self.save_expense(&mut db, actor, payload, None).await?,
            "edit-expense" => self.save_expense(&mut db, actor, payload, Some(id)).await?,
            "bill-confirm" => {
                self.confirm_bill(&mut db, actor, id, payload, prepared.bill)
                    .await?
            }
            "settle" => {
                self.settle(&mut db, actor, payload, prepared, session_id)
                    .await?
            }
            "void" => self.void(&mut db, actor, id).await?,
            "netting-payment" => self.pay_netting(&mut db, actor, payload).await?,
            "transition" => {
                self.transition(
                    &mut db,
                    actor,
                    id,
                    text(payload, "action"),
                    int(payload, "version"),
                )
                .await?
            }
            "delete-retry" | "delete-cancel" => {
                crate::deletions::change(
                    &mut db,
                    actor,
                    id,
                    int(payload, "version"),
                    if kind == "delete-retry" {
                        "retry"
                    } else {
                        "cancel"
                    },
                    session_id,
                    payload.get("scope_digest").and_then(Value::as_str),
                )
                .await?
            }
            "inbox_read" => {
                store::exec(
                    &mut db,
                    "UPDATE notifications SET read=1 WHERE user_id=?",
                    &[actor["id"].clone()],
                )
                .await?;
                json!({"ok":true})
            }
            _ => return Err(Error::new(404, "记录不存在")),
        };
        store::exec(
            &mut db,
            "INSERT INTO requests VALUES(?,?,?,?)",
            &[
                actor["id"].clone(),
                json!(key),
                json!(signature),
                json!(dumps(&result)),
            ],
        )
        .await?;
        db.commit().await?;
        if let Some(seq) = persisted_seq {
            self.inventory.mark_persisted(seq).await;
        }
        Ok(result)
    }

    pub async fn fresh(&self, db: &mut Db) -> Result<()> {
        let (last, error) = self.sync_health(db).await?;
        if !error.is_null()
            || last.is_null()
            || time::parse(&time::now())? - time::parse(last.as_str().unwrap_or(""))?
                > time::Duration::minutes(3)
        {
            return Err(Error::new(503, "消费记录尚未同步，暂不能结算"));
        }
        Ok(())
    }

    pub async fn assert_not_deleting(db: &mut Db, account: i64) -> Result<()> {
        if store::optional(
            db,
            "SELECT 1 AS found FROM account_deletions WHERE account_id=? AND status IN ('queued','running','verify')",
            &[json!(account)],
        )
        .await?
        .is_some()
        {
            return Err(Error::conflict("账号删除处理中，请等待核验完成"));
        }
        Ok(())
    }
}

pub fn admin(actor: &Value) -> Result<()> {
    if text(actor, "role") != "admin" {
        return Err(Error::new(403, "仅管理员可执行此操作"));
    }
    Ok(())
}
/// Made by the App rather than a web session.
pub(crate) fn via_app(actor: &Value) -> bool {
    actor["via"] == "app"
}
/// The signed-in user as clients see it.
pub(crate) fn me(actor: &Value) -> Value {
    without(
        merge(actor.clone(), json!({"version": crate::VERSION})),
        &["via"],
    )
}
fn valid_key(key: &str) -> Result<()> {
    if key.is_empty() || key.chars().count() > 128 {
        return Err(Error::new(400, "请求缺少有效的操作编号"));
    }
    Ok(())
}
pub async fn audit(
    db: &mut Db,
    actor: &Value,
    action: &str,
    entity: Value,
    payload: &Value,
) -> Result<()> {
    // Web and App share their administrators; `via` tells the App's entries apart.
    let marked = via_app(actor).then(|| merge(payload.clone(), json!({"via":"app"})));
    let payload = marked.as_ref().unwrap_or(payload);
    store::exec(
        db,
        "INSERT INTO audit(actor_id,action,entity_id,payload,created_at) VALUES(?,?,?,?,?)",
        &[
            actor["id"].clone(),
            json!(action),
            entity,
            json!(dumps(payload)),
            json!(time::now()),
        ],
    )
    .await?;
    Ok(())
}
pub async fn notify(db: &mut Db, uid: i64, title: &str, order: Value) -> Result<()> {
    store::exec(
        db,
        "INSERT INTO notifications(user_id,title,order_id,created_at) VALUES(?,?,?,?)",
        &[json!(uid), json!(title), order, json!(time::now())],
    )
    .await?;
    Ok(())
}
pub async fn name(db: &mut Db, uid: i64) -> Result<String> {
    Ok(
        store::optional(db, "SELECT name FROM users WHERE id=?", &[json!(uid)])
            .await?
            .map(|v| text(&v, "name").to_owned())
            .unwrap_or_else(|| format!("用户 #{uid}")),
    )
}
pub async fn require_active_user(db: &mut Db, uid: Value, missing: &str) -> Result<()> {
    store::one(
        db,
        "SELECT id FROM users WHERE id=? AND deleted=0 AND status='active'",
        &[uid],
        missing,
    )
    .await?;
    Ok(())
}
pub async fn one(db: &mut Db, sql: &str, args: &[Value]) -> Result<Value> {
    store::one(db, sql, args, "记录不存在").await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cycle_key() -> CycleCacheKey {
        CycleCacheKey {
            cycle_version: 1,
            root_version: 2,
            cost_fen: 1000,
            creditor_id: 1,
            start: "2025-01-01T00:00:00.000000+00:00".into(),
            cost_source: "manual".into(),
            cost_kind: "exact".into(),
            start_confirmed: true,
            bill_import_id: 0,
            manual_basis_id: 0,
            bill_end: None,
            bill_digest: None,
            bill_allocation_mode: "proportional".into(),
            bill_difference_confirmed: false,
            has_gap: false,
            upstream_basis: "auto".into(),
            upstream: None,
        }
    }

    #[test]
    fn cache_end_window_enforces_exact_half_open_boundaries() {
        let computed = "2025-01-10T00:00:00.000000+00:00";
        let prev = Some("2025-01-09T23:59:59.000000+00:00");
        let next = Some("2025-01-10T00:00:01.000000+00:00");

        // Fixed end requires exact match.
        assert!(cache_end_ok(true, computed, prev, next, computed));
        assert!(!cache_end_ok(
            true,
            computed,
            prev,
            next,
            "2025-01-10T00:00:00.500000+00:00"
        ));

        // Open end >= computed_end hits up to and including next_usage_at (exclusive upper bound).
        assert!(cache_end_ok(false, computed, prev, next, computed));
        assert!(cache_end_ok(
            false,
            computed,
            prev,
            next,
            "2025-01-10T00:00:01.000000+00:00"
        ));
        assert!(!cache_end_ok(
            false,
            computed,
            prev,
            next,
            "2025-01-10T00:00:01.000001+00:00"
        ));

        // Open end < computed_end hits only strictly after prev_usage_at (must still include prev).
        assert!(cache_end_ok(
            false,
            computed,
            prev,
            next,
            "2025-01-09T23:59:59.000001+00:00"
        ));
        assert!(!cache_end_ok(
            false,
            computed,
            prev,
            next,
            "2025-01-09T23:59:59.000000+00:00"
        ));
        assert!(!cache_end_ok(
            false,
            computed,
            prev,
            next,
            "2025-01-09T00:00:00.000000+00:00"
        ));

        // None bounds mean no usage exists on that side.
        assert!(cache_end_ok(
            false,
            computed,
            None,
            None,
            "2024-01-01T00:00:00.000000+00:00"
        ));
        assert!(cache_end_ok(
            false,
            computed,
            None,
            None,
            "2030-01-01T00:00:00.000000+00:00"
        ));
    }

    #[tokio::test]
    async fn overview_cache_single_flight_reelects_one_leader_on_cancel_and_propagates_errors() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let shared = Arc::new(std::sync::Mutex::new(OverviewCalcCache::default()));
        let key = sample_cycle_key();
        let end_leader = "2025-01-10T00:00:00.200000+00:00";
        let end_earlier_follower = "2025-01-10T00:00:00.100000+00:00";

        // 1. Leader acquires Compute; 5 concurrent followers wait; leader is cancelled (dropped).
        //    Re-election loop must elect EXACTLY ONE new leader (zero stampede).
        let guard = match OverviewCalcCache::begin_cycle(&shared, 42, &key, end_leader, false) {
            OverviewCacheLookup::Compute(g) => g,
            _ => panic!("expected Compute for first caller"),
        };
        let compute_count = Arc::new(AtomicUsize::new(0));
        let mut followers = tokio::task::JoinSet::new();
        for _ in 0..5 {
            let shared = shared.clone();
            let key = key.clone();
            let compute_count = compute_count.clone();
            followers.spawn(async move {
                let guard = loop {
                    match OverviewCalcCache::begin_cycle(
                        &shared,
                        42,
                        &key,
                        end_earlier_follower,
                        false,
                    ) {
                        OverviewCacheLookup::Hit(v) => return Ok::<Value, Error>(v),
                        OverviewCacheLookup::Wait(rx) => {
                            if let Some(v) = wait_inflight(rx, false, end_earlier_follower).await? {
                                return Ok(v);
                            }
                        }
                        OverviewCacheLookup::Compute(g) => break g,
                    }
                };
                compute_count.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
                let value =
                    json!({"total_consumption": "12.34", "allocations": [], "record_count": 3});
                guard.complete_cycle(
                    42,
                    key,
                    false,
                    end_earlier_follower.into(),
                    Some("2025-01-09T00:00:00.000000+00:00".into()),
                    None,
                    value.clone(),
                );
                Ok(value)
            });
        }
        // Let all 5 followers register Wait before cancelling the leader.
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        drop(guard);
        while let Some(res) = followers.join_next().await {
            let v = res.unwrap().unwrap();
            assert_eq!(v["total_consumption"], "12.34");
        }
        assert_eq!(
            compute_count.load(Ordering::SeqCst),
            1,
            "leader cancellation must re-elect exactly one follower without stampeding"
        );
        assert!(shared.lock().unwrap().inflight.is_empty());

        // 2. Leader failure propagates to in-flight waiters without caching the error.
        let mut key_err = sample_cycle_key();
        key_err.root_version = 3;
        let err_guard =
            match OverviewCalcCache::begin_cycle(&shared, 42, &key_err, end_leader, false) {
                OverviewCacheLookup::Compute(g) => g,
                _ => panic!("expected Compute for new root_version"),
            };
        let rx_err = match OverviewCalcCache::begin_cycle(
            &shared,
            42,
            &key_err,
            end_earlier_follower,
            false,
        ) {
            OverviewCacheLookup::Wait(rx) => rx,
            _ => panic!("expected Wait for follower"),
        };
        err_guard.fail(&Error::unavailable());
        let follower_err = wait_inflight(rx_err, false, end_earlier_follower)
            .await
            .expect_err("follower must receive leader error");
        assert_eq!(follower_err.status, 503);
        assert!(shared.lock().unwrap().inflight.is_empty());
        assert!(
            shared
                .lock()
                .unwrap()
                .get_cycle(42, &key_err, end_leader, false)
                .is_none(),
            "failed leader must not pollute cache"
        );

        // 3. Out-of-order completion: slow rev=4 must not overwrite newer rev=5 in cache,
        //    yet rev=4 waiters still receive their exact rev=4 result directly from wait_inflight.
        let mut key_old = sample_cycle_key();
        key_old.root_version = 4;
        let mut key_new = sample_cycle_key();
        key_new.root_version = 5;
        let guard_old =
            match OverviewCalcCache::begin_cycle(&shared, 42, &key_old, end_leader, false) {
                OverviewCacheLookup::Compute(g) => g,
                _ => panic!("expected Compute for rev 4"),
            };
        let rx_old = match OverviewCalcCache::begin_cycle(
            &shared,
            42,
            &key_old,
            end_earlier_follower,
            false,
        ) {
            OverviewCacheLookup::Wait(rx) => rx,
            _ => panic!("expected Wait for rev 4 follower"),
        };
        let guard_new =
            match OverviewCalcCache::begin_cycle(&shared, 42, &key_new, end_leader, false) {
                OverviewCacheLookup::Compute(g) => g,
                _ => panic!("expected Compute for rev 5"),
            };
        guard_new.complete_cycle(
            42,
            key_new.clone(),
            false,
            end_leader.into(),
            None,
            None,
            json!({"total_consumption": "99.00"}),
        );
        guard_old.complete_cycle(
            42,
            key_old.clone(),
            false,
            end_leader.into(),
            None,
            None,
            json!({"total_consumption": "44.00"}),
        );
        let old_val = wait_inflight(rx_old, false, end_earlier_follower)
            .await
            .unwrap()
            .expect("rev 4 follower must still receive rev 4 result");
        assert_eq!(old_val["total_consumption"], "44.00");
        let cached_new = shared
            .lock()
            .unwrap()
            .get_cycle(42, &key_new, end_leader, false)
            .expect("cache must retain newer rev 5");
        assert_eq!(cached_new["total_consumption"], "99.00");

        // 4. Follower whose end crosses next_usage_at misses wait_inflight and re-elects cleanly.
        let mut key_bound = sample_cycle_key();
        key_bound.root_version = 6;
        let guard_b = match OverviewCalcCache::begin_cycle(
            &shared,
            42,
            &key_bound,
            "2025-01-10T00:00:00.000000+00:00",
            false,
        ) {
            OverviewCacheLookup::Compute(g) => g,
            _ => panic!("expected Compute"),
        };
        let rx_b = match OverviewCalcCache::begin_cycle(
            &shared,
            42,
            &key_bound,
            "2025-01-10T00:00:02.000000+00:00",
            false,
        ) {
            OverviewCacheLookup::Wait(rx) => rx,
            _ => panic!("expected Wait"),
        };
        guard_b.complete_cycle(
            42,
            key_bound.clone(),
            false,
            "2025-01-10T00:00:00.000000+00:00".into(),
            None,
            Some("2025-01-10T00:00:01.000000+00:00".into()),
            json!({"record_count": 1}),
        );
        assert!(
            wait_inflight(rx_b, false, "2025-01-10T00:00:02.000000+00:00")
                .await
                .unwrap()
                .is_none(),
            "follower past next_usage_at must miss and recompute"
        );
        assert!(shared.lock().unwrap().inflight.is_empty());
    }
}
