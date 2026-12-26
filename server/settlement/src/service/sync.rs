use super::*;
use crate::{
    json::{array, dumps_typed, flag},
    source::{Scope, Snapshot},
    store::{all, exec, optional},
};
use std::{collections::BTreeSet, time::Duration};
mod schedule;
use schedule::Checkpoint;
struct StageSummary {
    cleared: bool,
    scanned: i64,
    max_id: i64,
    staged: usize,
    seen_ids: Vec<i64>,
    min_created_at: Option<String>,
}

impl Service {
    pub async fn sync(&self, force: bool) -> Result<()> {
        let mut guard = self.sync_lock.lock().await;
        if !force && guard.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
            return Ok(());
        }
        self.run_sync(None, !force).await?;
        *guard = Some(Instant::now());
        Ok(())
    }
    pub async fn sync_selection(
        &self,
        ids: &[Value],
        end: &str,
        start: Option<&str>,
    ) -> Result<()> {
        let _guard = self.sync_lock.lock().await;
        self.inventory.refresh(true).await;
        let inventory = self.inventory.state.read().await.rows.clone();
        let mut db = self.store.read().await?;
        let mut scopes = Vec::new();
        for id in ids {
            let c = one(
                &mut db,
                "SELECT * FROM cycles WHERE id=?",
                std::slice::from_ref(id),
            )
            .await?;
            let root = int(&c, "account_id");
            let lower = start.unwrap_or(text(&c, "start"));
            let actual_end = c["end"].as_str().unwrap_or(end);
            let accounts = inventory
                .values()
                .filter(|a| int(a, "root_id") == root)
                .map(|a| int(a, "id"))
                .collect();
            let mut known_ids = sqlx::query_scalar::<_, i64>(
                "SELECT id FROM usage WHERE root_id=? AND created_at>=? AND created_at<?",
            )
            .bind(root)
            .bind(lower)
            .bind(actual_end)
            .fetch_all(&mut *db)
            .await?;
            known_ids.sort_unstable();
            scopes.push(Scope {
                root,
                accounts,
                start: lower.to_owned(),
                end: actual_end.to_owned(),
                known_ids,
            });
        }
        drop(db);
        self.run_sync(Some(scopes), false).await
    }
    async fn run_sync(&self, scopes: Option<Vec<Scope>>, incremental: bool) -> Result<()> {
        let started = Instant::now();
        let result = self.run_sync_inner(scopes, incremental).await;
        if result.is_err() {
            let msg = "消费记录同步失败，请稍后重试";
            self.sync_state.write().await.sync_error = Some(msg.to_owned());
            let mut db = self.store.write().await?;
            store::put(&mut db, "sync_error", &json!(msg)).await?;
            db.commit().await?;
            tracing::warn!(
                task = "usage_sync",
                elapsed_ms = started.elapsed().as_millis() as u64,
                status = "failed"
            );
        } else {
            tracing::info!(
                task = "usage_sync",
                elapsed_ms = started.elapsed().as_millis() as u64,
                status = "complete"
            );
        }
        result
    }
    async fn run_sync_inner(
        &self,
        mut scopes: Option<Vec<Scope>>,
        incremental: bool,
    ) -> Result<()> {
        let scheduled = scopes.is_none();
        let mem_inc = self.sync_state.read().await.last_incremental.clone();
        let mut checkpoint =
            Checkpoint::load(&self.store, mem_inc.as_deref(), scheduled, incremental).await?;
        let account_fetch_seq = scheduled.then(|| self.inventory.begin_fetch());
        let mut snapshot = if checkpoint.incremental() {
            self.source
                .incremental(checkpoint.watermark, &checkpoint.since()?)
                .await?
        } else {
            self.source.snapshot(scopes.clone()).await?
        };
        if let Some(seq) = account_fetch_seq
            && let Err(err) = self
                .inventory
                .apply_snapshot(seq, snapshot.header.accounts.clone())
                .await
        {
            tracing::warn!(error = %err, "failed to apply synced account snapshot to inventory");
        }
        if scopes.is_some() || checkpoint.incremental() || checkpoint.daily() {
            let mut db = self.store.conn().await?;
            let counts = store::meta(&mut db, "cleanup_counts").await?;
            let changed = snapshot.header.cleanups.iter().any(|t| {
                counts[int(t, "id").to_string()].as_i64().unwrap_or(0) != int(t, "deleted_rows")
            });
            drop(db);
            if changed {
                scopes = None;
                checkpoint.full();
                snapshot.unrestrict().await?;
            }
        }
        let current: BTreeMap<_, _> = snapshot
            .header
            .accounts
            .iter()
            .cloned()
            .map(|a| (int(&a, "id"), a))
            .collect();
        let mut db = self.store.conn().await?;
        let known: BTreeMap<_, _> = all(&mut db, "SELECT id,root_id FROM accounts", &[])
            .await?
            .iter()
            .map(|a| (int(a, "id"), int(a, "root_id")))
            .collect();
        drop(db);
        let roots = crate::inventory::roots(&current, &known)?;
        if (checkpoint.incremental() || checkpoint.daily())
            && checkpoint.roots_changed(&self.store, &roots).await?
        {
            checkpoint.full();
            snapshot.unrestrict().await?;
        }
        let mut skip_usage_stage = false;
        if checkpoint.daily() {
            checkpoint.fingerprints = Some(snapshot.fingerprints().await?);
            let changed = checkpoint
                .changed_scopes(&self.store, &roots, &known)
                .await?;
            if changed.is_empty() {
                skip_usage_stage = true;
                scopes = Some(Vec::new());
            } else {
                snapshot.restrict(changed.clone()).await?;
                scopes = Some(changed);
            }
        } else if checkpoint.incremental() {
            // An incremental cursor is not evidence that older records vanished.
            scopes = Some(vec![]);
        }
        let summary = if skip_usage_stage {
            StageSummary {
                cleared: false,
                scanned: 0,
                max_id: 0,
                staged: 0,
                seen_ids: Vec::new(),
                min_created_at: None,
            }
        } else {
            let collect_seen = scopes.is_none() || scopes.as_ref().is_some_and(|s| !s.is_empty());
            self.stage(&mut snapshot, &roots, &known, collect_seen)
                .await?
        };
        if checkpoint.reconcile() && checkpoint.fingerprints.is_none() {
            checkpoint.fingerprints = Some(snapshot.fingerprints().await?);
        }
        if checkpoint.incremental()
            && checkpoint.previous_mode == "incremental"
            && checkpoint.previous_scanned == summary.scanned
            && summary.max_id <= checkpoint.watermark
            && summary.staged == 0
            && !self.inventory.needs_persist().await
            && self
                .sync_state
                .read()
                .await
                .persisted_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1800))
            && self
                .users_and_meta_unchanged(&snapshot.header.users)
                .await?
        {
            let now = time::now();
            let mut state = self.sync_state.write().await;
            state.last_sync = Some(now.clone());
            state.last_incremental = Some(now);
            state.sync_error = None;
            return Ok(());
        }
        let mut db = self.store.write().await?;
        if !summary.cleared
            && optional(&mut db, "SELECT 1 FROM rust_sync_stage LIMIT 1", &[])
                .await?
                .is_some()
        {
            exec(&mut db, "DELETE FROM rust_sync_stage", &[]).await?;
        }
        let persisted_seq = if self.inventory.needs_persist().await {
            Some(self.inventory.persist_seq(&mut db).await?)
        } else {
            None
        };
        for chunk in snapshot.header.users.chunks(256) {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO users(id,name,role,status,deleted) ",
            );
            q.push_values(chunk, |mut b, u| {
                b.push_bind(int(u, "id"))
                    .push_bind(text(u, "name"))
                    .push_bind(text(u, "role"))
                    .push_bind(text(u, "status"))
                    .push_bind(i64::from(flag(u, "deleted")));
            });
            q.push(
                " ON CONFLICT(id) DO UPDATE SET name=excluded.name,role=excluded.role,status=excluded.status,deleted=excluded.deleted WHERE users.name IS NOT excluded.name OR users.role IS NOT excluded.role OR users.status IS NOT excluded.status OR users.deleted IS NOT excluded.deleted",
            );
            q.build().execute(&mut *db).await?;
        }
        let (old_coverage_from, old_gaps) = Self::coverage_meta(&mut db).await?;
        if old_coverage_from.is_null() {
            let first = match summary.min_created_at.as_deref() {
                Some(ts) => ts.to_owned(),
                None => time::now(),
            };
            store::put(&mut db, "coverage_from", &json!(first)).await?;
        }
        self.coverage(
            &mut db,
            &snapshot.header.cleanups,
            &roots,
            &known,
            scopes.as_deref(),
            &summary.seen_ids,
            summary.staged > 0,
        )
        .await?;
        let mut changed_windows = BTreeMap::<i64, (String, String)>::new();
        if summary.staged > 0 {
            use futures_util::TryStreamExt;
            use sqlx::Row;
            let mut stream = sqlx::query(
                "SELECT s.root_id, s.created_at, u.root_id, u.created_at FROM rust_sync_stage s LEFT JOIN usage u ON u.id=s.id LEFT JOIN usage_details d ON d.usage_id=s.id WHERE u.id IS NULL OR u.account_id!=s.account_id OR u.root_id!=s.root_id OR u.user_id!=s.user_id OR u.amount!=s.amount OR u.created_at!=s.created_at OR (s.detail IS NOT NULL AND (d.payload IS NULL OR d.payload!=s.detail))",
            )
            .fetch(&mut *db);
            let mut record_window = |root_id: i64, created_at: &str| {
                changed_windows
                    .entry(root_id)
                    .and_modify(|(min_at, max_at)| {
                        if created_at < min_at.as_str() {
                            min_at.clear();
                            min_at.push_str(created_at);
                        }
                        if created_at > max_at.as_str() {
                            max_at.clear();
                            max_at.push_str(created_at);
                        }
                    })
                    .or_insert_with(|| (created_at.to_owned(), created_at.to_owned()));
            };
            while let Some(row) = stream.try_next().await? {
                let s_root: i64 = row.try_get(0)?;
                let s_at: &str = row.try_get(1)?;
                record_window(s_root, s_at);
                if let (Some(u_root), Some(u_at)) = (
                    row.try_get::<Option<i64>, _>(2)?,
                    row.try_get::<Option<&str>, _>(3)?,
                ) {
                    record_window(u_root, u_at);
                }
            }
        }
        if !changed_windows.is_empty() {
            exec(&mut db,"INSERT INTO usage SELECT s.id,s.account_id,s.root_id,s.user_id,s.amount,s.created_at FROM rust_sync_stage s LEFT JOIN usage u ON u.id=s.id WHERE u.id IS NULL OR u.account_id!=s.account_id OR u.root_id!=s.root_id OR u.user_id!=s.user_id OR u.amount!=s.amount OR u.created_at!=s.created_at ON CONFLICT(id) DO UPDATE SET account_id=excluded.account_id,root_id=excluded.root_id,user_id=excluded.user_id,amount=excluded.amount,created_at=excluded.created_at",&[]).await?;
            exec(&mut db,"INSERT INTO usage_details SELECT s.id,s.detail FROM rust_sync_stage s LEFT JOIN usage_details d ON d.usage_id=s.id WHERE s.detail IS NOT NULL AND (d.payload IS NULL OR d.payload!=s.detail) ON CONFLICT(usage_id) DO UPDATE SET payload=excluded.payload",&[]).await?;
            let root_ids: Vec<i64> = changed_windows.keys().copied().collect();
            for chunk in root_ids.chunks(512) {
                let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "INSERT INTO rust_root_versions(root_id,version) ",
                );
                q.push_values(chunk, |mut b, id| {
                    b.push_bind(*id).push_bind(1_i64);
                });
                q.push(" ON CONFLICT(root_id) DO UPDATE SET version=version+1");
                q.build().execute(&mut *db).await?;
            }
        }
        let sync_now = time::now();
        store::put(&mut db, "last_sync", &json!(sync_now)).await?;
        store::put(&mut db, "sync_error", &Value::Null).await?;
        let (coverage_from, gaps) = Self::coverage_meta(&mut db).await?;
        let coverage_changed = coverage_from != old_coverage_from || gaps != old_gaps;
        let check_coverage =
            coverage_changed || (checkpoint.reconcile() && !array(&gaps).is_empty());
        checkpoint
            .publish(&mut db, &roots, &sync_now, summary.scanned, summary.max_id)
            .await?;
        if summary.staged > 0 {
            exec(&mut db, "DELETE FROM rust_sync_stage", &[]).await?;
        }
        if scheduled {
            exec(
                &mut db,
                "DELETE FROM sessions WHERE expires_at<=?",
                &[json!(time::epoch())],
            )
            .await?;
            let cutoff = json!(time::after(-3600));
            for table in ["previews", "bill_previews", "vendor_bill_previews"] {
                debug_assert!(matches!(
                    table,
                    "previews" | "bill_previews" | "vendor_bill_previews"
                ));
                exec(
                    &mut db,
                    &format!("DELETE FROM {table} WHERE expires_at<?"),
                    std::slice::from_ref(&cutoff),
                )
                .await?;
            }
        }
        db.commit().await?;
        if checkpoint.reconcile()
            && let Err(err) = self.store.optimize().await
        {
            tracing::warn!(error = %err, "sqlite PRAGMA optimize after reconcile failed");
        }
        {
            let mut state = self.sync_state.write().await;
            state.last_sync = Some(sync_now.clone());
            state.persisted_last_sync = Some(sync_now.clone());
            if scheduled {
                state.last_incremental = Some(sync_now);
            }
            state.sync_error = None;
            state.persisted_at = Some(Instant::now());
        }
        if let Some(seq) = persisted_seq {
            self.inventory.mark_persisted(seq).await;
        }
        if changed_windows.is_empty() && !check_coverage {
            return Ok(());
        }
        let mut db = self.store.read().await?;
        let candidates = all(
            &mut db,
            "SELECT s.id,s.digest,c.id AS cycle_id,c.account_id,c.vendor_period_id,c.start,c.end,c.cost_source FROM settlements s JOIN cycles c ON c.id=s.cycle_id WHERE s.status='active' AND s.drift=0",
            &[],
        )
        .await?;
        let mut drift = Vec::new();
        let mut member_cache = BTreeMap::<i64, Vec<Value>>::new();
        let mut vendor_cache = BTreeMap::<i64, String>::new();
        let overlaps = |aid: i64, start: &str, end: &str| -> bool {
            changed_windows
                .get(&aid)
                .is_some_and(|(min_at, max_at)| max_at.as_str() >= start && min_at.as_str() < end)
        };
        for m in candidates {
            let pid = int(&m, "vendor_period_id");
            let end = text(&m, "end");
            let affected = if pid != 0 {
                if let std::collections::btree_map::Entry::Vacant(entry) = member_cache.entry(pid) {
                    entry.insert(Self::vendor_members(&mut db, pid).await?);
                }
                member_cache[&pid].iter().any(|c| {
                    let aid = int(c, "account_id");
                    overlaps(aid, text(c, "start"), end)
                        || (check_coverage
                            && Self::coverage_error_from(&coverage_from, &gaps, c, end).is_some())
                })
            } else {
                let aid = int(&m, "account_id");
                let start = text(&m, "start");
                overlaps(aid, start, end)
                    || (check_coverage
                        && m["cost_source"] != "upstream_bill"
                        && Self::coverage_error_from(
                            &coverage_from,
                            &gaps,
                            &json!({"account_id":aid,"start":start}),
                            end,
                        )
                        .is_some())
            };
            if !affected {
                continue;
            }
            if pid != 0 {
                if let std::collections::btree_map::Entry::Vacant(entry) = vendor_cache.entry(pid) {
                    entry.insert(self.vendor_period_digest(&mut db, pid, end).await?);
                }
                if vendor_cache[&pid] != text(&m, "digest") {
                    drift.push(m["id"].clone());
                }
            } else {
                let s = one(
                    &mut db,
                    "SELECT snapshot FROM settlements WHERE id=?",
                    std::slice::from_ref(&m["id"]),
                )
                .await?;
                let snap: Value = serde_json::from_str(text(&s, "snapshot"))?;
                let snap_end = text(&snap, "end");
                let calc_digest = self.cycle_digest(&mut db, &snap["cycle"], snap_end).await?;
                if calc_digest != text(&m, "digest")
                    || (snap["cycle"]["cost_source"] != "upstream_bill"
                        && Self::coverage_error_from(
                            &coverage_from,
                            &gaps,
                            &snap["cycle"],
                            snap_end,
                        )
                        .is_some())
                {
                    drift.push(m["id"].clone());
                }
            }
        }
        drop(db);
        if !drift.is_empty() {
            let mut db = self.store.write().await?;
            for id in drift {
                exec(
                    &mut db,
                    "UPDATE settlements SET drift=1 WHERE id=? AND status='active'",
                    &[id],
                )
                .await?;
            }
            db.commit().await?;
        }
        Ok(())
    }
    async fn users_and_meta_unchanged(&self, incoming_users: &[Value]) -> Result<bool> {
        let mut db = self.store.conn().await?;
        if store::meta(&mut db, "coverage_from").await?.is_null()
            || !store::meta(&mut db, "sync_error").await?.is_null()
        {
            return Ok(false);
        }
        let rows = all(
            &mut db,
            "SELECT id,name,role,status,deleted FROM users",
            &[],
        )
        .await?;
        let existing: std::collections::HashMap<i64, Value> =
            rows.into_iter().map(|u| (int(&u, "id"), u)).collect();
        Ok(incoming_users.iter().all(|u| {
            existing.get(&int(u, "id")).is_some_and(|cur| {
                text(cur, "name") == text(u, "name")
                    && text(cur, "role") == text(u, "role")
                    && text(cur, "status") == text(u, "status")
                    && int(cur, "deleted") == i64::from(flag(u, "deleted"))
            })
        }))
    }
    async fn stage(
        &self,
        snapshot: &mut Snapshot,
        roots: &BTreeMap<i64, i64>,
        known: &BTreeMap<i64, i64>,
        collect_seen: bool,
    ) -> Result<StageSummary> {
        let mut summary = StageSummary {
            cleared: false,
            scanned: 0,
            max_id: 0,
            staged: 0,
            seen_ids: Vec::new(),
            min_created_at: None,
        };
        let has_presence = {
            let mut db = self.store.conn().await?;
            optional(&mut db, "SELECT 1 FROM rust_source_presence LIMIT 1", &[])
                .await?
                .is_some()
        };
        while let Some(batch) = snapshot.next().await? {
            summary.scanned += batch.len() as i64;
            let mut normalized = Vec::with_capacity(batch.len());
            for r in batch {
                summary.max_id = summary.max_id.max(r.id);
                if collect_seen {
                    summary.seen_ids.push(r.id);
                }
                match &mut summary.min_created_at {
                    Some(min_at) if r.created_at.as_str() < min_at.as_str() => {
                        min_at.clear();
                        min_at.push_str(&r.created_at);
                    }
                    None => summary.min_created_at = Some(r.created_at.clone()),
                    _ => {}
                }
                let root = *roots
                    .get(&r.account_id)
                    .or(known.get(&r.account_id))
                    .unwrap_or(&r.account_id);
                let detail = (!r.detail.is_empty()).then(|| dumps_typed(&r.detail));
                normalized.push((
                    r.id,
                    r.account_id,
                    root,
                    r.user_id,
                    r.amount,
                    r.created_at,
                    detail,
                ));
            }
            if has_presence && !normalized.is_empty() {
                use sqlx::Row;
                let ids_json = dumps_typed(&normalized.iter().map(|r| r.0).collect::<Vec<_>>());
                let mut db = self.store.conn().await?;
                let existing_rows = sqlx::query(
                    "SELECT u.id,u.account_id,u.root_id,u.user_id,u.amount,u.created_at,d.payload \
                     FROM usage u JOIN rust_source_presence p ON p.id=u.id \
                     LEFT JOIN usage_details d ON d.usage_id=u.id \
                     WHERE u.id IN (SELECT value FROM json_each(?))",
                )
                .bind(&ids_json)
                .fetch_all(&mut *db)
                .await?;
                type ExistingTuple = (i64, i64, i64, String, String, Option<String>);
                let mut existing = std::collections::HashMap::<i64, ExistingTuple>::with_capacity(
                    existing_rows.len(),
                );
                for row in existing_rows {
                    existing.insert(
                        row.try_get(0)?,
                        (
                            row.try_get(1)?,
                            row.try_get(2)?,
                            row.try_get(3)?,
                            row.try_get(4)?,
                            row.try_get(5)?,
                            row.try_get(6)?,
                        ),
                    );
                }
                drop(db);
                normalized.retain(|r| {
                    existing.get(&r.0).is_none_or(|cur| {
                        cur.0 != r.1
                            || cur.1 != r.2
                            || cur.2 != r.3
                            || cur.3 != r.4
                            || cur.4 != r.5
                            || r.6
                                .as_ref()
                                .is_some_and(|sd| cur.5.as_deref() != Some(sd.as_str()))
                    })
                });
            }
            if normalized.is_empty() {
                continue;
            }
            summary.staged += normalized.len();
            let mut db = self.store.write().await?;
            if !summary.cleared {
                exec(&mut db, "DELETE FROM rust_sync_stage", &[]).await?;
                summary.cleared = true;
            }
            for chunk in normalized.chunks(1024) {
                let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "INSERT INTO rust_sync_stage(id,account_id,root_id,user_id,amount,created_at,detail) ",
                );
                q.push_values(chunk, |mut b, r| {
                    b.push_bind(r.0)
                        .push_bind(r.1)
                        .push_bind(r.2)
                        .push_bind(r.3)
                        .push_bind(&r.4)
                        .push_bind(&r.5)
                        .push_bind(&r.6);
                });
                q.build().execute(&mut *db).await?;
            }
            db.commit().await?;
        }
        if collect_seen {
            summary.seen_ids.sort_unstable();
            summary.seen_ids.dedup();
        }
        Ok(summary)
    }
    #[allow(clippy::too_many_arguments)]
    async fn coverage(
        &self,
        db: &mut Db,
        cleanups: &[Value],
        roots: &BTreeMap<i64, i64>,
        known: &BTreeMap<i64, i64>,
        scopes: Option<&[Scope]>,
        seen_ids: &[i64],
        has_staged: bool,
    ) -> Result<()> {
        if optional(
            db,
            "SELECT 1 AS found FROM rust_source_presence LIMIT 1",
            &[],
        )
        .await?
        .is_none()
        {
            let previous = store::meta(db, "source_ids").await?;
            for chunk in array(&previous).chunks(1024) {
                let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "INSERT OR IGNORE INTO rust_source_presence(id) ",
                );
                q.push_values(chunk, |mut b, id| {
                    b.push_bind(id.as_i64().unwrap_or(0));
                });
                q.build().execute(&mut *db).await?;
            }
        }
        let mut pending: BTreeSet<i64> = array(&store::meta(db, "archived_deletions").await?)
            .iter()
            .filter_map(Value::as_i64)
            .collect();
        if let Some(scopes) = scopes {
            for scope in scopes {
                let missing: Vec<i64> = scope
                    .known_ids
                    .iter()
                    .copied()
                    .filter(|id| seen_ids.binary_search(id).is_err())
                    .collect();
                for chunk in missing.chunks(2048) {
                    let ids = dumps_typed(&chunk);
                    let gone = sqlx::query_scalar::<_, i64>(
                        "SELECT p.id FROM rust_source_presence p JOIN json_each(?) j ON j.value=p.id",
                    )
                    .bind(&ids)
                    .fetch_all(&mut *db)
                    .await?;
                    if !gone.is_empty() {
                        pending.extend(gone.iter().copied());
                        exec(
                            db,
                            "DELETE FROM rust_source_presence WHERE id IN (SELECT value FROM json_each(?))",
                            &[Value::String(dumps_typed(&gone))],
                        )
                        .await?;
                    }
                }
            }
        } else {
            let mut gone = Vec::new();
            {
                use futures_util::TryStreamExt;
                use sqlx::Row;
                let mut stream =
                    sqlx::query("SELECT id FROM rust_source_presence ORDER BY id").fetch(&mut *db);
                let mut idx = 0_usize;
                while let Some(row) = stream.try_next().await? {
                    let id: i64 = row.try_get(0)?;
                    while idx < seen_ids.len() && seen_ids[idx] < id {
                        idx += 1;
                    }
                    if idx < seen_ids.len() && seen_ids[idx] == id {
                        idx += 1;
                    } else {
                        gone.push(id);
                    }
                }
            }
            if !gone.is_empty() {
                pending.extend(gone.iter().copied());
                for chunk in gone.chunks(2048) {
                    exec(
                        db,
                        "DELETE FROM rust_source_presence WHERE id IN (SELECT value FROM json_each(?))",
                        &[Value::String(dumps_typed(&chunk))],
                    )
                    .await?;
                }
            }
        }
        if has_staged {
            exec(
                db,
                "INSERT OR IGNORE INTO rust_source_presence SELECT id FROM rust_sync_stage",
                &[],
            )
            .await?;
        }
        if !pending.is_empty() {
            let present = sqlx::query_scalar::<_, i64>(
                "SELECT value AS id FROM json_each(?) WHERE value IN (SELECT id FROM rust_source_presence)",
            )
            .bind(dumps_typed(&pending))
            .fetch_all(&mut *db)
            .await?;
            for id in present {
                pending.remove(&id);
            }
        }
        let mut counts = store::meta(db, "cleanup_counts").await?;
        if counts.is_null() {
            counts = json!({});
        }
        let mut gaps = array(&store::meta(db, "coverage_gaps").await?).to_vec();
        for task in cleanups {
            let key = int(task, "id").to_string();
            let count = int(task, "deleted_rows");
            let delta = count - counts[&key].as_i64().unwrap_or(0);
            if delta <= 0 {
                continue;
            }
            let f = &task["filters"];
            let interval = (|| -> Result<(String, String)> {
                let start = time::instant(text(f, "start_time"))?;
                let end = time::format(
                    time::parse(text(f, "end_time"))?
                        .checked_add(time::Duration::microseconds(1))
                        .ok_or_else(Error::unavailable)?,
                );
                if end <= start {
                    return Err(Error::invalid("时间范围无效"));
                }
                Ok((start, end))
            })();
            let valid = interval.is_ok();
            let (start, end) = match interval {
                Ok(p) => p,
                Err(_) => (
                    store::meta(db, "coverage_from")
                        .await?
                        .as_str()
                        .unwrap_or("")
                        .to_owned(),
                    if task["finished_at"].is_null() {
                        time::now()
                    } else {
                        time::instant(text(task, "finished_at"))?
                    },
                ),
            };
            let precise = valid
                && f.as_object().is_none_or(|o| {
                    !o.iter().any(|(k, v)| {
                        !v.is_null()
                            && !["start_time", "end_time", "account_id", "user_id"]
                                .contains(&k.as_str())
                    })
                });
            let matches=all(db,"SELECT u.id FROM usage u JOIN json_each(?) j ON u.id=j.value WHERE u.created_at>=? AND u.created_at<? AND (? IS NULL OR u.account_id=?) AND (? IS NULL OR u.user_id=?) ORDER BY u.id",&[json!(dumps(&json!(pending))),json!(start),json!(end),f["account_id"].clone(),f["account_id"].clone(),f["user_id"].clone(),f["user_id"].clone()]).await?;
            let take = if !precise || matches.len() < (delta as usize) {
                let aid = int(f, "account_id");
                let gap = json!({"id":task["id"],"start":start,"end":end,"root_id":if f["account_id"].is_null(){None}else{Some(*roots.get(&aid).or(known.get(&aid)).unwrap_or(&aid))}});
                if let Some(prior) = gaps.iter_mut().find(|g| g["id"] == task["id"]) {
                    *prior = gap;
                } else {
                    gaps.push(gap);
                }
                matches.len()
            } else {
                delta as usize
            };
            for m in matches.iter().take(take) {
                pending.remove(&int(m, "id"));
            }
            counts[&key] = json!(count);
        }
        store::put(db, "archived_deletions", &json!(pending)).await?;
        store::put(db, "cleanup_counts", &counts).await?;
        store::put(db, "coverage_gaps", &json!(gaps)).await?;
        Ok(())
    }
}
