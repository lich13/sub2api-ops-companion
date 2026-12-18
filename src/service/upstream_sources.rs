use super::*;
use crate::upstream::{self, Kind};

fn host(base_url: &str) -> Value {
    reqwest::Url::parse(base_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .map_or(Value::Null, Value::String)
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
            "SELECT kind,base_url,credential,enabled,version FROM upstream_sources WHERE account_id=?",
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
        let credential = match (supplied, &existing) {
            (Some(plain), _) => Some(self.upstream.seal(plain)),
            (None, Some(row)) if !kind_changed => row["credential"].as_str().map(str::to_owned),
            _ => None,
        };
        if kind == Kind::Sub2apiRate && credential.is_none() {
            return Err(Error::new(400, "需要填写 sk 密钥"));
        }
        let enabled = i64::from(data["enabled"] == true);
        let now = time::now();
        let version = if let Some(row) = &existing {
            store::exec(
                db,
                "UPDATE upstream_sources SET kind=?,base_url=?,credential=?,token_name=?,user_id=?,enabled=?,version=version+1,updated_at=?,updated_by=? WHERE account_id=?",
                &[
                    json!(kind.as_str()),
                    json!(base_url),
                    json!(credential),
                    data["token_name"].clone(),
                    data["user_id"].clone(),
                    json!(enabled),
                    json!(now),
                    actor["id"].clone(),
                    json!(account_id),
                ],
            )
            .await?;
            if kind_changed {
                // Coverage belongs to the previous feed; fetched rows are kept.
                store::exec(
                    db,
                    "UPDATE upstream_state SET kind=?,covered_from=NULL,covered_until=NULL,last_error_code=NULL,version=version+1 WHERE account_id=?",
                    &[json!(kind.as_str()), json!(account_id)],
                )
                .await?;
            }
            int(row, "version") + 1
        } else {
            store::exec(
                db,
                "INSERT INTO upstream_sources(account_id,kind,base_url,credential,token_name,user_id,enabled,version,created_at,updated_at,updated_by) VALUES(?,?,?,?,?,?,?,1,?,?,?)",
                &[
                    json!(account_id),
                    json!(kind.as_str()),
                    json!(base_url),
                    json!(credential),
                    data["token_name"].clone(),
                    data["user_id"].clone(),
                    json!(enabled),
                    json!(now),
                    json!(now),
                    actor["id"].clone(),
                ],
            )
            .await?;
            1
        };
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
            "SELECT kind,base_url,enabled,version FROM upstream_sources WHERE account_id=?",
            &[json!(account_id)],
            "上游来源不存在",
        )
        .await?;
        if row["version"] != data["version"] {
            return Err(Error::conflict("上游来源已更新，请刷新后重试"));
        }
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
            }),
        )
        .await?;
        Ok(json!({"account_id": account_id, "deleted": true}))
    }

    pub async fn upstream_tick(&self) -> Result<()> {
        self.upstream.tick(&self.store).await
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
}
