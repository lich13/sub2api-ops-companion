use super::*;
use crate::upstream::{self, Kind};

fn host(base_url: &str) -> Value {
    reqwest::Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .map_or(Value::Null, Value::String)
}

/// Next value of the ledger-wide sequence: versions and generations are never reused,
/// so requests or fetches aimed at a deleted or re-pointed source cannot match a new one.
async fn next_sequence(db: &mut Db) -> Result<i64> {
    Ok(sqlx::query_scalar::<_, i64>(
        "UPDATE upstream_sequence SET value=value+1 WHERE id=1 RETURNING value",
    )
    .fetch_one(&mut *db)
    .await?)
}

impl Service {
    pub(super) async fn save_upstream_source(
        &self,
        db: &mut Db,
        actor: &Value,
        account_id: i64,
        data: &Value,
    ) -> Result<Value> {
        admin(actor)?;
        store::optional(
            db,
            "SELECT id FROM accounts WHERE id=? AND root_id=id AND deleted=0",
            &[json!(account_id)],
        )
        .await?
        .ok_or_else(|| Error::new(400, "请选择主站存在且未删除的母账号"))?;
        let kind = Kind::parse(text(data, "kind")).ok_or_else(|| Error::invalid("来源类型无效"))?;
        let base_url =
            upstream::normalize_base_url(text(data, "base_url"), self.upstream.allow_loopback())?;
        let existing = store::optional(
            db,
            "SELECT kind,base_url,credential,token_name,user_id,enabled,version,generation FROM upstream_sources WHERE account_id=?",
            &[json!(account_id)],
        )
        .await?;
        match (&existing, data["version"].as_i64()) {
            (None, None) => {}
            (Some(row), Some(version)) if int(row, "version") == version => {}
            _ => return Err(Error::conflict("上游来源已更新，请刷新后重试")),
        }
        let supplied = data["credential"].as_str().filter(|c| !c.is_empty());
        let kind_changed = existing
            .as_ref()
            .is_some_and(|row| row["kind"] != kind.as_str());
        let site_changed = existing
            .as_ref()
            .is_some_and(|row| upstream::site(text(row, "base_url")) != upstream::site(&base_url));
        let kept = existing
            .as_ref()
            .filter(|_| !kind_changed)
            .and_then(|row| row["credential"].as_str());
        if supplied.is_none() && kept.is_some() && site_changed {
            // A stored credential is only ever sent to the site it was entered for.
            return Err(Error::new(400, "更换上游地址需要重新填写令牌"));
        }
        let credential = match supplied {
            Some(plain) => Some(self.upstream.seal(plain)),
            None => kept.map(str::to_owned),
        };
        if kind == Kind::Sub2apiRate && credential.is_none() {
            return Err(Error::new(400, "需要填写 sk 密钥"));
        }
        let enabled = i64::from(data["enabled"] == true);
        let now = time::now();
        let version = next_sequence(db).await?;
        // A different kind, address, user or token is a different feed: start a new
        // generation so its coverage is rebuilt and earlier rows stay for tracing only.
        let generation = match &existing {
            Some(row)
                if !kind_changed
                    && row["base_url"] == base_url
                    && row["token_name"] == data["token_name"]
                    && row["user_id"] == data["user_id"] =>
            {
                int(row, "generation")
            }
            _ => {
                store::exec(
                    db,
                    "INSERT INTO upstream_generations(generation,account_id,kind,base_url,token_name,user_id,created_at) VALUES(?,?,?,?,?,?,?)",
                    &[
                        json!(version),
                        json!(account_id),
                        json!(kind.as_str()),
                        json!(base_url),
                        data["token_name"].clone(),
                        data["user_id"].clone(),
                        json!(now),
                    ],
                )
                .await?;
                version
            }
        };
        store::exec(
            db,
            "INSERT INTO upstream_sources(account_id,kind,base_url,credential,token_name,user_id,enabled,version,generation,created_at,updated_at,updated_by) VALUES(?,?,?,?,?,?,?,?,?,?,?,?) \
             ON CONFLICT(account_id) DO UPDATE SET kind=excluded.kind,base_url=excluded.base_url,credential=excluded.credential,token_name=excluded.token_name,user_id=excluded.user_id,enabled=excluded.enabled,version=excluded.version,generation=excluded.generation,updated_at=excluded.updated_at,updated_by=excluded.updated_by",
            &[
                json!(account_id),
                json!(kind.as_str()),
                json!(base_url),
                json!(credential),
                data["token_name"].clone(),
                data["user_id"].clone(),
                json!(enabled),
                json!(version),
                json!(generation),
                json!(now),
                json!(now),
                actor["id"].clone(),
            ],
        )
        .await?;
        audit(
            db,
            actor,
            "upstream_source_saved",
            json!(account_id),
            &json!({
                "account_id": account_id,
                "kind": kind.as_str(),
                "base_url_host": host(&base_url),
                "enabled": enabled == 1,
                "credential_updated": supplied.is_some(),
                "version": version,
                "generation": generation,
            }),
        )
        .await?;
        upstream::list(db, Some(account_id))
            .await?
            .into_iter()
            .next()
            .ok_or_else(Error::unavailable)
    }

    pub(super) async fn delete_upstream_source(
        &self,
        db: &mut Db,
        actor: &Value,
        account_id: i64,
        data: &Value,
    ) -> Result<Value> {
        admin(actor)?;
        let row = store::one(
            db,
            "SELECT kind,base_url,enabled,version,generation FROM upstream_sources WHERE account_id=?",
            &[json!(account_id)],
            "上游来源不存在",
        )
        .await?;
        if row["version"] != data["version"] {
            return Err(Error::conflict("上游来源已更新，请刷新后重试"));
        }
        next_sequence(db).await?;
        store::exec(
            db,
            "DELETE FROM upstream_sources WHERE account_id=?",
            &[json!(account_id)],
        )
        .await?;
        audit(
            db,
            actor,
            "upstream_source_deleted",
            json!(account_id),
            &json!({
                "account_id": account_id,
                "kind": row["kind"],
                "base_url_host": host(text(&row, "base_url")),
                "enabled": int(&row, "enabled") == 1,
                "generation": row["generation"],
            }),
        )
        .await?;
        Ok(json!({"account_id": account_id, "deleted": true}))
    }

    /// Start due background polls; each source runs and backs off on its own.
    pub async fn upstream_tick(&self) -> Result<()> {
        self.upstream.tick(&self.store).await.map(drop)
    }

    /// Fetch upstream records for the selected cycles before a preview or settlement.
    /// Runs outside every transaction and lock; a failed fetch is recorded on the
    /// source and surfaces through the cycle's coverage status instead of an error.
    pub(super) async fn refresh_upstream(&self, cycle_ids: &[i64], end: &str) -> Result<()> {
        if cycle_ids.is_empty() {
            return Ok(());
        }
        let mut db = self.store.read().await?;
        let rows = store::all(
            &mut db,
            "SELECT c.account_id,coalesce(c.end,?) AS end FROM cycles c JOIN upstream_sources s ON s.account_id=c.account_id AND s.enabled=1 \
             WHERE c.id IN (SELECT value FROM json_each(?)) AND c.status='open' AND c.vendor_period_id IS NULL \
               AND c.cost_source='manual' AND c.manual_basis_id IS NULL AND c.upstream_basis='auto'",
            &[json!(end), json!(dumps(cycle_ids))],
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
        Ok(())
    }

    /// Apply live fetch coverage to a calculation (cached or fresh).
    pub(super) async fn upstream_health(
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
        upstream::apply_health(calc, meta.as_ref(), text(c, "start"), end, grace)
    }

    /// Like `upstream_health`, with the source state already loaded by the caller.
    pub(super) fn upstream_health_with(
        calc: &mut Value,
        meta: Option<&upstream::SourceState>,
        c: &Value,
        end: &str,
        grace: i64,
    ) -> Result<()> {
        upstream::apply_health(calc, meta, text(c, "start"), end, grace)
    }
}
