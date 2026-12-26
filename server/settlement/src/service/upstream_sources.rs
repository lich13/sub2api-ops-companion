use super::*;
use crate::{json::dumps_typed, upstream};

impl Service {
    /// Refresh sources from the host's credential list (no-op without one).
    pub async fn upstream_discover(&self) -> Result<()> {
        self.upstream.discover_configured(&self.store).await
    }

    /// Start due background polls; each source runs and backs off on its own.
    pub async fn upstream_tick(&self) -> Result<()> {
        self.upstream.tick(&self.store).await.map(drop)
    }

    /// Copy the failed requests the host's error log gained since the last read.
    pub async fn sync_attempts(&self) -> Result<()> {
        self.upstream.sync_attempts(&self.store).await
    }

    /// Fetch upstream records and failed requests for the selected cycles before a
    /// preview or settlement. Runs outside every transaction and lock; a failed
    /// fetch surfaces through the cycle's coverage status instead of an error.
    pub(super) async fn refresh_upstream(&self, cycle_ids: &[i64], end: &str) -> Result<()> {
        if cycle_ids.is_empty() {
            return Ok(());
        }
        let mut db = self.store.read().await?;
        let accounts: Vec<i64> = sqlx::query_scalar(
            "SELECT DISTINCT account_id FROM cycles WHERE id IN (SELECT value FROM json_each(?)) \
               AND status='open' AND vendor_period_id IS NULL AND cost_source='manual' \
               AND manual_basis_id IS NULL AND upstream_basis='auto'",
        )
        .bind(dumps_typed(cycle_ids))
        .fetch_all(&mut *db)
        .await?;
        db.commit().await?;
        let _ = self.upstream.discover_new(&self.store, &accounts).await;
        let mut db = self.store.read().await?;
        let rows = store::all(
            &mut db,
            "SELECT c.account_id,s.kind,coalesce(c.end,?) AS end FROM cycles c JOIN upstream_sources s ON s.account_id=c.account_id AND s.enabled=1 \
             WHERE c.id IN (SELECT value FROM json_each(?)) AND c.status='open' AND c.vendor_period_id IS NULL \
               AND c.cost_source='manual' AND c.manual_basis_id IS NULL AND c.upstream_basis='auto'",
            &[json!(end), json!(dumps_typed(cycle_ids))],
        )
        .await?;
        db.commit().await?;
        let Some(latest) = rows.iter().map(|r| text(r, "end")).max() else {
            return Ok(());
        };
        let wait = time::parse(latest)? + time::Duration::seconds(5) - time::parse(&time::now())?;
        if wait.is_positive() {
            tokio::time::sleep(std::time::Duration::from_millis(
                wait.whole_milliseconds().clamp(0, 10_000) as u64,
            ))
            .await;
        }
        let accounts: std::collections::BTreeSet<i64> =
            rows.iter().map(|r| int(r, "account_id")).collect();
        for account_id in accounts {
            let _ = self.upstream.refresh(&self.store, account_id).await;
        }
        if rows.iter().any(|r| r["kind"] == "new_api") {
            let _ = self.sync_attempts().await;
        }
        Ok(())
    }

    /// Apply live fetch coverage to a calculation (cached or fresh).
    pub(super) async fn upstream_health(
        &self,
        db: &mut Db,
        calc: &mut Value,
        c: &Value,
        end: &str,
        grace: i64,
    ) -> Result<()> {
        if !calc.get("upstream").is_some_and(Value::is_object) {
            return Ok(());
        }
        let meta = upstream::source_state(db, int(c, "account_id")).await?;
        self.upstream_health_with(db, calc, meta.as_ref(), c, end, grace)
            .await
    }

    /// Like `upstream_health`, with the source state already loaded by the caller.
    pub(super) async fn upstream_health_with(
        &self,
        db: &mut Db,
        calc: &mut Value,
        meta: Option<&upstream::SourceState>,
        c: &Value,
        end: &str,
        grace: i64,
    ) -> Result<()> {
        let attempts = self.upstream.attempt_feed(db).await?;
        upstream::apply_health(calc, meta, &attempts, text(c, "start"), end, grace)
    }
}
