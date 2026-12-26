use super::*;
use crate::source::Fingerprint;

pub(super) struct Checkpoint {
    enabled: bool,
    mode: &'static str,
    pub previous_mode: String,
    pub previous_scanned: i64,
    pub watermark: i64,
    last_incremental: String,
    last_reconciled: String,
    pub fingerprints: Option<Vec<Fingerprint>>,
}

impl Checkpoint {
    pub async fn load(
        store: &Store,
        mem_incremental: Option<&str>,
        enabled: bool,
        incremental: bool,
    ) -> Result<Self> {
        let mut db = store.conn().await?;
        let previous = optional(&mut db, "SELECT * FROM rust_sync_state WHERE id=1", &[])
            .await?
            .unwrap_or(Value::Null);
        let last = text(&previous, "last_reconciled");
        let due = time::parse(last)
            .map(|at| {
                time::parse(&time::now()).is_ok_and(|now| (now - at).whole_seconds() >= 86400)
            })
            .unwrap_or(true);
        let db_inc = text(&previous, "last_incremental");
        let effective_inc = match mem_incremental {
            Some(m) if m > db_inc => m.to_owned(),
            _ => db_inc.to_owned(),
        };
        Ok(Self {
            enabled,
            mode: if !enabled {
                "selected"
            } else if !incremental || previous.is_null() {
                "full"
            } else if due {
                "daily"
            } else {
                "incremental"
            },
            previous_mode: text(&previous, "mode").to_owned(),
            previous_scanned: int(&previous, "scanned_rows"),
            watermark: int(&previous, "watermark"),
            last_incremental: effective_inc,
            last_reconciled: last.to_owned(),
            fingerprints: None,
        })
    }
    pub fn incremental(&self) -> bool {
        self.mode == "incremental"
    }
    pub fn daily(&self) -> bool {
        self.mode == "daily"
    }
    pub fn reconcile(&self) -> bool {
        self.enabled && !self.incremental()
    }
    pub fn full(&mut self) {
        if self.enabled {
            self.mode = "full";
        }
    }
    pub fn since(&self) -> Result<String> {
        Ok(time::format(
            time::parse(&self.last_incremental)? - time::Duration::minutes(10),
        ))
    }
    pub async fn roots_changed(&self, store: &Store, roots: &BTreeMap<i64, i64>) -> Result<bool> {
        let mut db = store.conn().await?;
        let rows = all(
            &mut db,
            "SELECT account_id,root_id FROM rust_sync_roots",
            &[],
        )
        .await?;
        Ok(rows.iter().any(|row| {
            roots
                .get(&int(row, "account_id"))
                .is_some_and(|root| *root != int(row, "root_id"))
        }))
    }
    pub async fn changed_scopes(
        &self,
        store: &Store,
        roots: &BTreeMap<i64, i64>,
        known: &BTreeMap<i64, i64>,
    ) -> Result<Vec<Scope>> {
        let mut db = store.read().await?;
        let previous = all(&mut db, "SELECT * FROM rust_usage_fingerprints", &[]).await?;
        let old: BTreeMap<_, _> = previous
            .into_iter()
            .map(|r| ((int(&r, "account_id"), text(&r, "day").to_owned()), r))
            .collect();
        let current: BTreeMap<_, _> = self
            .fingerprints
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|f| ((f.account_id, f.day.clone()), f))
            .collect();
        let keys: BTreeSet<_> = old.keys().chain(current.keys()).cloned().collect();
        let mut pending_scopes = Vec::new();
        for (account, day) in keys {
            let key = (account, day.clone());
            if let (Some(old), Some(new)) = (old.get(&key), current.get(&key))
                && int(old, "record_count") == new.count
                && text(old, "amount") == new.amount
                && text(old, "digest") == new.digest
                && roots.get(&account) == known.get(&account)
            {
                continue;
            }
            let start = time::instant(&format!("{day}T00:00:00Z"))?;
            let end = time::format(time::parse(&start)? + time::Duration::days(1));
            pending_scopes.push((account, start, end));
        }
        if pending_scopes.is_empty() {
            return Ok(Vec::new());
        }
        let mut known_by_idx: Vec<Vec<i64>> = vec![Vec::new(); pending_scopes.len()];
        {
            use sqlx::Row;
            for (chunk_idx, chunk) in pending_scopes.chunks(200).enumerate() {
                let base = chunk_idx * 200;
                let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "WITH ranges(idx, account_id, start_at, end_at) AS (",
                );
                q.push_values(chunk.iter().enumerate(), |mut b, (offset, (acc, s, e))| {
                    b.push_bind((base + offset) as i64)
                        .push_bind(*acc)
                        .push_bind(s)
                        .push_bind(e);
                });
                q.push(
                    ") SELECT r.idx, u.id FROM ranges r JOIN usage u \
                     ON u.account_id=r.account_id AND u.created_at>=r.start_at AND u.created_at<r.end_at \
                     ORDER BY r.idx, u.id",
                );
                let rows = q.build().fetch_all(&mut *db).await?;
                for row in rows {
                    let idx = row.try_get::<i64, _>(0)? as usize;
                    let id: i64 = row.try_get(1)?;
                    known_by_idx[idx].push(id);
                }
            }
        }
        let scopes = pending_scopes
            .into_iter()
            .zip(known_by_idx)
            .map(|((account, start, end), known_ids)| Scope {
                root: *roots
                    .get(&account)
                    .or(known.get(&account))
                    .unwrap_or(&account),
                accounts: vec![account],
                start,
                end,
                known_ids,
            })
            .collect();
        Ok(scopes)
    }
    pub async fn publish(
        &self,
        db: &mut Db,
        roots: &BTreeMap<i64, i64>,
        now: &str,
        scanned_rows: i64,
        max_id: i64,
    ) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }
        exec(
            db,
            "INSERT INTO rust_sync_state(id,watermark,last_incremental,last_reconciled,scanned_rows,mode) \
             VALUES(1,?,?,?,?,?) \
             ON CONFLICT(id) DO UPDATE SET \
                watermark=excluded.watermark, \
                last_incremental=excluded.last_incremental, \
                last_reconciled=excluded.last_reconciled, \
                scanned_rows=excluded.scanned_rows, \
                mode=excluded.mode",
            &[
                json!(self.watermark.max(max_id)),
                json!(now),
                json!(if self.reconcile() {
                    now
                } else {
                    &self.last_reconciled
                }),
                json!(scanned_rows),
                json!(self.mode),
            ],
        )
        .await?;
        if let Some(fingerprints) = &self.fingerprints {
            let current_keys: BTreeSet<(i64, &str)> = fingerprints
                .iter()
                .map(|f| (f.account_id, f.day.as_str()))
                .collect();
            let existing = all(
                db,
                "SELECT account_id,day FROM rust_usage_fingerprints",
                &[],
            )
            .await?;
            let stale: Vec<(i64, String)> = existing
                .into_iter()
                .filter_map(|row| {
                    let aid = int(&row, "account_id");
                    let day = text(&row, "day");
                    (!current_keys.contains(&(aid, day))).then(|| (aid, day.to_owned()))
                })
                .collect();
            for chunk in stale.chunks(256) {
                let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "DELETE FROM rust_usage_fingerprints WHERE (account_id, day) IN (",
                );
                q.push_values(chunk, |mut b, (aid, day)| {
                    b.push_bind(*aid).push_bind(day);
                });
                q.push(")");
                q.build().execute(&mut *db).await?;
            }
            for chunk in fingerprints.chunks(256) {
                let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                    "INSERT INTO rust_usage_fingerprints(account_id,day,record_count,amount,digest) ",
                );
                q.push_values(chunk, |mut row, f| {
                    row.push_bind(f.account_id)
                        .push_bind(&f.day)
                        .push_bind(f.count)
                        .push_bind(&f.amount)
                        .push_bind(&f.digest);
                });
                q.push(
                    " ON CONFLICT(account_id,day) DO UPDATE SET \
                        record_count=excluded.record_count, \
                        amount=excluded.amount, \
                        digest=excluded.digest \
                      WHERE rust_usage_fingerprints.record_count IS NOT excluded.record_count \
                         OR rust_usage_fingerprints.amount IS NOT excluded.amount \
                         OR rust_usage_fingerprints.digest IS NOT excluded.digest",
                );
                q.build().execute(&mut *db).await?;
            }
        }
        for chunk in roots.iter().collect::<Vec<_>>().chunks(256) {
            let mut q = sqlx::QueryBuilder::<sqlx::Sqlite>::new(
                "INSERT INTO rust_sync_roots(account_id,root_id) ",
            );
            q.push_values(chunk, |mut row, (account, root)| {
                row.push_bind(**account).push_bind(**root);
            });
            q.push(
                " ON CONFLICT(account_id) DO UPDATE SET root_id=excluded.root_id WHERE rust_sync_roots.root_id IS NOT excluded.root_id",
            );
            q.build().execute(&mut *db).await?;
        }
        Ok(())
    }
}
