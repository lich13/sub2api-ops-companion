use super::*;
use crate::{
    json::{array, dumps_typed, flag},
    money::cents,
    store::{all, exec, optional},
};
use std::collections::BTreeSet;

impl Service {
    pub async fn validate_vendor_settlement(
        &self,
        db: &mut Db,
        snaps: &Value,
        data: &Value,
    ) -> Result<Vec<Value>> {
        let pids: Vec<i64> = array(snaps)
            .iter()
            .filter_map(|s| s["cycle"]["vendor_period_id"].as_i64())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let period_rows: BTreeMap<i64, Value> = if pids.is_empty() {
            BTreeMap::new()
        } else {
            all(
                db,
                "SELECT * FROM vendor_periods WHERE id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&pids))],
            )
            .await?
            .into_iter()
            .map(|p| (int(&p, "id"), p))
            .collect()
        };
        let mut periods = BTreeMap::new();
        for snap in array(snaps) {
            let Some(pid) = snap["cycle"]["vendor_period_id"].as_i64() else {
                continue;
            };
            let mut p = period_rows
                .get(&pid)
                .cloned()
                .ok_or_else(|| Error::new(404, "记录不存在"))?;
            let has_bill = !p["bill_import_id"].is_null() || !p["manual_basis_id"].is_null();
            if p["status"] != "open"
                || p["version"] != snap["vendor_period"]["version"]
                || (has_bill
                    && (p["bill_digest"] != snap["digest"] || p["bill_end"] != snap["end"]))
            {
                return Err(Error::conflict("账号组结算依据已变化，请重新预览"));
            }
            p["settlement_end"] = snap["end"].clone();
            periods.insert(pid, p);
        }
        for r in array(&data["vendor_renewals"]) {
            let p = periods
                .get(&int(r, "period_id"))
                .ok_or_else(|| Error::invalid("续费账号组不在本次结算中"))?;
            if p["version"] != r["version"] {
                return Err(Error::conflict("账号组续费设置已变化"));
            }
            if optional(db,"SELECT id FROM vendor_periods WHERE vendor_id=? AND status='open' AND end IS NULL AND id!=?",&[p["vendor_id"].clone(),p["id"].clone()]).await?.is_some(){return Err(Error::conflict("该账号组已有续费周期，不能重复续费"));}
            Self::renewable_vendor_members(db, p, &data["delete_cycle_ids"]).await?;
        }
        Ok(periods.into_values().collect())
    }
    pub async fn finish_vendor_settlement(
        &self,
        db: &mut Db,
        actor: &Value,
        periods: &[Value],
        data: &Value,
    ) -> Result<Vec<Value>> {
        let delete_ids: BTreeSet<i64> = array(&data["delete_cycle_ids"])
            .iter()
            .filter_map(Value::as_i64)
            .collect();
        let mut next = Vec::new();
        for p in periods {
            let pid = int(p, "id");
            let vid = int(p, "vendor_id");
            exec(
                db,
                "UPDATE vendor_periods SET status='settled',end=?,version=version+1 WHERE id=?",
                &[p["settlement_end"].clone(), json!(pid)],
            )
            .await?;
            let members = Self::vendor_members(db, pid).await?;
            for m in &members {
                if delete_ids.contains(&int(m, "id")) || flag(m, "account_deleted") {
                    exec(
                        db,
                        "DELETE FROM profiles WHERE vendor_id=? AND account_id=?",
                        &[json!(vid), m["account_id"].clone()],
                    )
                    .await?;
                }
            }
            exec(
                db,
                "DELETE FROM profiles WHERE vendor_id=? AND account_id IN (SELECT id FROM accounts WHERE deleted=1)",
                &[json!(vid)],
            )
            .await?;
            if let Some(r) = array(&data["vendor_renewals"])
                .iter()
                .find(|r| r["period_id"] == p["id"])
            {
                exec(
                    db,
                    "UPDATE vendors SET version=version+1 WHERE id=?",
                    &[json!(vid)],
                )
                .await?;
                let mut closed = p.clone();
                closed["end"] = p["settlement_end"].clone();
                let renewed = self
                    .renew_vendor_period(db, actor, &closed, r, &data["delete_cycle_ids"])
                    .await?;
                next.push(json!({"previous_period_id":pid,"id":renewed["id"]}));
            } else {
                let surviving = optional(
                    db,
                    "SELECT 1 FROM profiles p JOIN accounts a ON a.id=p.account_id WHERE p.vendor_id=? AND a.deleted=0 LIMIT 1",
                    &[json!(vid)],
                )
                .await?
                .is_some();
                let other_open = optional(
                    db,
                    "SELECT 1 FROM vendor_periods WHERE vendor_id=? AND status='open' LIMIT 1",
                    &[json!(vid)],
                )
                .await?
                .is_some();
                if !surviving && !other_open {
                    let released = Self::current_vendor_members(db, vid).await?;
                    exec(
                        db,
                        "UPDATE vendors SET archived_at=COALESCE(archived_at,?),version=version+1 WHERE id=?",
                        &[json!(time::now()), json!(vid)],
                    )
                    .await?;
                    exec(db, "DELETE FROM profiles WHERE vendor_id=?", &[json!(vid)]).await?;
                    audit(
                        db,
                        actor,
                        "archive_vendor",
                        json!(vid),
                        &json!({"auto":true,"period_id":pid,"released_members":released}),
                    )
                    .await?;
                } else {
                    exec(
                        db,
                        "UPDATE vendors SET version=version+1 WHERE id=?",
                        &[json!(vid)],
                    )
                    .await?;
                }
            }
            audit(
                db,
                actor,
                "settle_vendor",
                json!(pid),
                &json!({
                    "cost_fen": p["cost_fen"],
                    "end": p["settlement_end"],
                    "members": members.iter().map(|c| c["id"].clone()).collect::<Vec<_>>(),
                }),
            )
            .await?;
        }
        Ok(next)
    }
    pub async fn void_vendor(
        &self,
        db: &mut Db,
        actor: &Value,
        pid: i64,
        data: &Value,
    ) -> Result<Value> {
        admin(actor)?;
        let p = one(db, "SELECT * FROM vendor_periods WHERE id=?", &[json!(pid)]).await?;
        if p["status"] != "settled" || p["version"] != data["version"] {
            return Err(Error::conflict("账号组结算已变化，请刷新"));
        }
        let vid = int(&p, "vendor_id");
        let has_other_open = optional(
            db,
            "SELECT 1 FROM vendor_periods WHERE vendor_id=? AND status='open' AND id!=? LIMIT 1",
            &[json!(vid), json!(pid)],
        )
        .await?
        .is_some();
        let has_newer = optional(
            db,
            "SELECT 1 FROM vendor_periods WHERE vendor_id=? AND id>? LIMIT 1",
            &[json!(vid), json!(pid)],
        )
        .await?
        .is_some();
        let members = Self::vendor_members(db, pid).await?;
        for c in &members {
            self.void_one(db, actor, int(c, "settlement_id")).await?;
        }
        exec(
            db,
            "UPDATE vendor_periods SET status='open',version=version+1,bill_digest=NULL,bill_difference_confirmed=0 WHERE id=?",
            &[json!(pid)],
        )
        .await?;
        if p["bill_import_id"].is_null() && p["manual_basis_id"].is_null() {
            exec(
                db,
                "UPDATE cycles SET cost_fen=0,bill_end=NULL WHERE vendor_period_id=?",
                &[json!(pid)],
            )
            .await?;
        }
        if !has_other_open && !has_newer {
            exec(
                db,
                "UPDATE vendors SET archived_at=NULL,version=version+1 WHERE id=?",
                &[json!(vid)],
            )
            .await?;
            let member_aids: Vec<i64> = members
                .iter()
                .map(|c| int(c, "account_id"))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let aids_json = dumps_typed(&member_aids);
            let accounts_map: BTreeMap<i64, Value> = if member_aids.is_empty() {
                BTreeMap::new()
            } else {
                all(
                    db,
                    "SELECT id,name,deleted,root_id,created_at FROM accounts WHERE id IN (SELECT value FROM json_each(?))",
                    &[Value::String(aids_json.clone())],
                )
                .await?
                .into_iter()
                .map(|a| (int(&a, "id"), a))
                .collect()
            };
            let existing_profiles: BTreeSet<i64> = if member_aids.is_empty() {
                BTreeSet::new()
            } else {
                sqlx::query_scalar::<_, i64>(
                    "SELECT account_id FROM profiles WHERE account_id IN (SELECT value FROM json_each(?))",
                )
                .bind(&aids_json)
                .fetch_all(&mut *db)
                .await?
                .into_iter()
                .collect()
            };
            let deleting_accounts: BTreeSet<i64> = if member_aids.is_empty() {
                BTreeSet::new()
            } else {
                sqlx::query_scalar::<_, i64>(
                    "SELECT account_id FROM account_deletions WHERE account_id IN (SELECT value FROM json_each(?)) AND status IN ('queued','running','verify')",
                )
                .bind(&aids_json)
                .fetch_all(&mut *db)
                .await?
                .into_iter()
                .collect()
            };
            let open_cycles: Vec<(i64, i64)> = if member_aids.is_empty() {
                Vec::new()
            } else {
                sqlx::query_as::<_, (i64, i64)>(
                    "SELECT account_id,id FROM cycles WHERE account_id IN (SELECT value FROM json_each(?)) AND status='open'",
                )
                .bind(&aids_json)
                .fetch_all(&mut *db)
                .await?
            };
            let member_cids: Vec<i64> = members.iter().map(|c| int(c, "id")).collect();
            let cycle_deletions: Vec<(i64, String, Option<String>)> = if member_cids.is_empty() {
                Vec::new()
            } else {
                sqlx::query_as::<_, (i64, String, Option<String>)>(
                    "SELECT s.cycle_id,d.status,d.account_created_at FROM settlements s JOIN account_deletions d ON d.settlement_id=s.id WHERE s.cycle_id IN (SELECT value FROM json_each(?))",
                )
                .bind(dumps_typed(&member_cids))
                .fetch_all(&mut *db)
                .await?
            };
            let mut inserted_profiles = BTreeSet::new();
            for c in &members {
                let cid = int(c, "id");
                let aid = int(c, "account_id");
                let account = accounts_map
                    .get(&aid)
                    .ok_or_else(|| Error::new(404, "记录不存在"))?;
                if flag(account, "deleted") || int(account, "root_id") != aid {
                    continue;
                }
                let created_at = text(account, "created_at");
                let replaced_or_deleted = cycle_deletions.iter().any(|(dcid, st, d_created)| {
                    *dcid == cid
                        && (st == "done" || d_created.as_deref().is_some_and(|dc| dc != created_at))
                });
                if replaced_or_deleted {
                    continue;
                }
                let has_profile =
                    existing_profiles.contains(&aid) || inserted_profiles.contains(&aid);
                let has_other_cycle = open_cycles
                    .iter()
                    .any(|(oaid, ocid)| *oaid == aid && *ocid != cid);
                let deleting = deleting_accounts.contains(&aid);
                if !has_profile && !has_other_cycle && !deleting {
                    exec(
                        db,
                        "INSERT INTO profiles(account_id,name,kind,vendor_id) VALUES(?,?,'paid',?)",
                        &[json!(aid), account["name"].clone(), json!(vid)],
                    )
                    .await?;
                    inserted_profiles.insert(aid);
                }
            }
        }
        audit(
            db,
            actor,
            "void_vendor",
            json!(pid),
            &json!({
                "end": p["end"],
                "members": members.iter().map(|c| c["id"].clone()).collect::<Vec<_>>(),
            }),
        )
        .await?;
        Ok(json!({"ok":true}))
    }
    pub async fn vendor_members(db: &mut Db, period: i64) -> Result<Vec<Value>> {
        all(db,"SELECT c.*,a.name AS current_name,a.deleted AS account_deleted FROM cycles c JOIN accounts a ON a.id=c.account_id WHERE c.vendor_period_id=? ORDER BY c.account_id", &[json!(period)]).await
    }
    pub fn independent_cycle(c: &Value) -> Result<()> {
        if !c["vendor_period_id"].is_null() {
            return Err(Error::conflict("该账号属于账号组周期，请整组操作"));
        }
        Ok(())
    }
    pub async fn vendors(&self, actor: &Value) -> Result<Value> {
        self.vendors_view(actor, false).await
    }
    pub async fn vendors_summary(&self, actor: &Value) -> Result<Value> {
        self.vendors_view(actor, true).await
    }
    async fn vendors_view(&self, actor: &Value, slim: bool) -> Result<Value> {
        let (state, _) = self.inventory.snapshot_for_read().await;
        let mut db = self.store.read().await?;
        Self::load_vendors(&mut db, actor, &state, slim).await
    }
    pub(super) async fn vendors_for_bootstrap(
        db: &mut Db,
        actor: &Value,
        state: &Value,
    ) -> Result<Value> {
        Self::load_vendors(db, actor, state, true).await
    }
    async fn load_vendors(db: &mut Db, actor: &Value, state: &Value, slim: bool) -> Result<Value> {
        let mut vendors = all(
            db,
            "SELECT v.*,u.name AS creditor_name FROM vendors v LEFT JOIN users u ON u.id=v.creditor_id ORDER BY v.id",
            &[],
        )
        .await?;
        if !vendors.is_empty() {
            let is_admin = text(actor, "role") == "admin";
            let all_periods = if slim {
                all(
                    db,
                    "SELECT p.*,u.name AS creditor_name FROM vendor_periods p LEFT JOIN users u ON u.id=p.creditor_id WHERE p.status='open' OR p.id IN (SELECT MAX(id) FROM vendor_periods GROUP BY vendor_id) ORDER BY p.id DESC",
                    &[],
                )
                .await?
            } else {
                all(
                    db,
                    "SELECT p.*,u.name AS creditor_name FROM vendor_periods p LEFT JOIN users u ON u.id=p.creditor_id ORDER BY p.id DESC",
                    &[],
                )
                .await?
            };
            let mut period_members = BTreeMap::<i64, Vec<Value>>::new();
            let member_rows = if slim {
                let pids: Vec<i64> = all_periods.iter().map(|p| int(p, "id")).collect();
                if pids.is_empty() {
                    Vec::new()
                } else {
                    all(
                        db,
                        "SELECT c.*,a.name AS current_name,a.deleted AS account_deleted FROM cycles c JOIN accounts a ON a.id=c.account_id WHERE c.vendor_period_id IN (SELECT value FROM json_each(?)) ORDER BY c.account_id",
                        &[Value::String(dumps_typed(&pids))],
                    )
                    .await?
                }
            } else {
                all(
                    db,
                    "SELECT c.*,a.name AS current_name,a.deleted AS account_deleted FROM cycles c JOIN accounts a ON a.id=c.account_id WHERE c.vendor_period_id IS NOT NULL ORDER BY c.account_id",
                    &[],
                )
                .await?
            };
            for m in member_rows {
                period_members
                    .entry(int(&m, "vendor_period_id"))
                    .or_default()
                    .push(m);
            }
            let manual_ids: Vec<i64> = if is_admin {
                all_periods
                    .iter()
                    .filter_map(|p| p["manual_basis_id"].as_i64())
                    .collect()
            } else {
                Vec::new()
            };
            let manual_configs = if !manual_ids.is_empty() {
                all(
                    db,
                    "SELECT id,config FROM manual_bill_bases WHERE id IN (SELECT value FROM json_each(?))",
                    &[Value::String(dumps_typed(&manual_ids))],
                )
                .await?
                .into_iter()
                .map(|r| {
                    Ok((
                        int(&r, "id"),
                        serde_json::from_str::<Value>(text(&r, "config"))?,
                    ))
                })
                .collect::<Result<BTreeMap<_, _>>>()?
            } else {
                BTreeMap::new()
            };
            let mut periods_by_vendor = BTreeMap::<i64, Vec<Value>>::new();
            for mut p in all_periods {
                let pid = int(&p, "id");
                // Only public cycle metadata is returned here; raw bill rows stay in admin-only endpoints.
                let mut members = period_members.remove(&pid).unwrap_or_default();
                if p["status"] == "open" {
                    let authoritative_bill_end = p["bill_end"].clone();
                    for m in &mut members {
                        m["bill_end"] = authoritative_bill_end.clone();
                    }
                }
                p["members"] = json!(members);
                if is_admin && let Some(mid) = p["manual_basis_id"].as_i64() {
                    p["manual_basis"] = manual_configs.get(&mid).cloned().unwrap_or(Value::Null);
                }
                if !is_admin && let Some(o) = p.as_object_mut() {
                    o.remove("bill_digest");
                }
                periods_by_vendor
                    .entry(int(&p, "vendor_id"))
                    .or_default()
                    .push(p);
            }
            let mut current_by_vendor = BTreeMap::<i64, Vec<Value>>::new();
            for mut m in all(
                db,
                "SELECT p.vendor_id,a.id AS account_id,a.name,a.deleted AS account_deleted,p.version AS profile_version, EXISTS(SELECT 1 FROM account_deletions d JOIN cycles c ON c.settlement_id=d.settlement_id WHERE d.account_id=p.account_id AND d.status!='cancelled' AND c.vendor_id=p.vendor_id) AS renewal_excluded FROM profiles p JOIN accounts a ON a.id=p.account_id WHERE p.vendor_id IS NOT NULL ORDER BY a.id",
                &[],
            )
            .await?
            {
                let vid = int(&m, "vendor_id");
                if let Some(o) = m.as_object_mut() {
                    o.remove("vendor_id");
                }
                current_by_vendor.entry(vid).or_default().push(m);
            }
            for v in &mut vendors {
                let vid = int(v, "id");
                v["current_members"] = json!(current_by_vendor.remove(&vid).unwrap_or_default());
                v["periods"] = json!(periods_by_vendor.remove(&vid).unwrap_or_default());
            }
        }
        Ok(json!({"vendors":vendors,"account_revision":state["revision"]}))
    }
    pub async fn save_vendor(&self, db: &mut Db, actor: &Value, data: &Value) -> Result<Value> {
        admin(actor)?;
        require_active_user(db, data["creditor_id"].clone(), "记录不存在").await?;
        let cost = cents(text(data, "cost"))?;
        let title = text(data, "name").trim();
        if title.is_empty() {
            return Err(Error::invalid("请填写账号组名称"));
        }
        let id = exec(
            db,
            "INSERT INTO vendors(name,cost_fen,creditor_id,created_at) VALUES(?,?,?,?)",
            &[
                json!(title),
                json!(cost),
                data["creditor_id"].clone(),
                json!(time::now()),
            ],
        )
        .await?
        .last_insert_rowid();
        audit(db, actor, "save_vendor", json!(id), data).await?;
        let mut v = one(db, "SELECT * FROM vendors WHERE id=?", &[json!(id)]).await?;
        v["period"] = self.create_vendor_group_period(db, &v, data).await?;
        Ok(v)
    }
    pub async fn archive_vendor(
        &self,
        db: &mut Db,
        actor: &Value,
        id: i64,
        data: &Value,
    ) -> Result<Value> {
        admin(actor)?;
        let v = one(db, "SELECT * FROM vendors WHERE id=?", &[json!(id)]).await?;
        if v["version"] != data["version"] {
            return Err(Error::conflict("账号组设置已变化，请刷新"));
        }
        if optional(
            db,
            "SELECT id FROM vendor_periods WHERE vendor_id=? AND status='open'",
            &[json!(id)],
        )
        .await?
        .is_some()
        {
            return Err(Error::conflict("请先结束账号组的开放周期"));
        }
        exec(
            db,
            "UPDATE vendors SET archived_at=?,version=version+1 WHERE id=?",
            &[json!(time::now()), json!(id)],
        )
        .await?;
        let released = Self::current_vendor_members(db, id).await?;
        exec(db, "DELETE FROM profiles WHERE vendor_id=?", &[json!(id)]).await?;
        audit(
            db,
            actor,
            "archive_vendor",
            json!(id),
            &json!({"released_members":released}),
        )
        .await?;
        Ok(json!({"ok":true}))
    }
    pub async fn invalidate_vendor(db: &mut Db, period: i64) -> Result<()> {
        exec(db,"UPDATE vendor_periods SET bill_digest=NULL,bill_end=NULL,bill_difference_confirmed=0,version=version+1 WHERE id=?",&[json!(period)]).await?;
        exec(
            db,
            "UPDATE cycles SET cost_fen=0,bill_end=NULL WHERE vendor_period_id=?",
            &[json!(period)],
        )
        .await?;
        exec(
            db,
            "DELETE FROM vendor_bill_previews WHERE vendor_period_id=?",
            &[json!(period)],
        )
        .await?;
        exec(db,"DELETE FROM previews WHERE EXISTS(SELECT 1 FROM json_each(previews.payload) j JOIN cycles c ON c.id=json_extract(j.value,'$.cycle.id') WHERE c.vendor_period_id=?)",&[json!(period)]).await?;
        Ok(())
    }
    pub async fn save_vendor_period(
        &self,
        db: &mut Db,
        actor: &Value,
        id: i64,
        data: &Value,
    ) -> Result<Value> {
        admin(actor)?;
        let old = one(db, "SELECT * FROM vendor_periods WHERE id=?", &[json!(id)]).await?;
        let vid = int(&old, "vendor_id");
        let vendor = one(db, "SELECT * FROM vendors WHERE id=?", &[json!(vid)]).await?;
        if !vendor["archived_at"].is_null() {
            return Err(Error::conflict("账号组已归档"));
        }
        if old["status"] != "open" || old["version"] != data["version"] {
            return Err(Error::conflict("账号组周期已变化，请刷新"));
        }
        require_active_user(db, data["creditor_id"].clone(), "记录不存在").await?;
        let cost = cents(text(data, "cost"))?;
        let start = self.resolve_start(db, data).await?;
        let members = Self::vendor_members(db, id).await?;
        let requested = array(&data["members"]);
        let ids = requested
            .iter()
            .map(|m| int(m, "cycle_id"))
            .collect::<BTreeSet<_>>();
        let previous_ids = members
            .iter()
            .map(|c| int(c, "id"))
            .collect::<BTreeSet<_>>();
        if ids.is_empty() || ids.len() != requested.len() || ids != previous_ids {
            return Err(Error::conflict(
                "当前账期不能移出或替换成员；请使用添加账号入口追加待配置账号",
            ));
        }
        for c in &members {
            if c["status"] != "open"
                || !requested
                    .iter()
                    .any(|m| m["cycle_id"] == c["id"] && m["version"] == c["version"])
            {
                return Err(Error::conflict("成员已变化，请刷新"));
            }
            if flag(c, "start_locked")
                && (c["start"] != start["start"] || c["start_mode"] != start["start_mode"])
            {
                return Err(Error::conflict("升级付费起点已锁定，不能修改"));
            }
            self.validate_cycle(
                db,
                int(c, "account_id"),
                text(&start, "start"),
                old["end"].as_str(),
                Some(int(c, "id")),
                true,
            )
            .await?;
        }
        let same = old["start"] == start["start"] && old["start_mode"] == start["start_mode"];
        let confirmed = if same {
            int(&old, "start_confirmed")
        } else {
            int(&start, "start_confirmed")
        };
        exec(db,"UPDATE vendor_periods SET cost_fen=?,creditor_id=?,start=?,start_mode=?,start_upper=?,start_confirmed=? WHERE id=?",&[json!(cost),data["creditor_id"].clone(),start["start"].clone(),start["start_mode"].clone(),start["start_upper"].clone(),json!(confirmed),json!(id)]).await?;
        if data.get("cost_source").is_some_and(|v| v == "manual") {
            exec(
                db,
                "UPDATE vendor_periods SET bill_import_id=NULL,manual_basis_id=NULL WHERE id=?",
                &[json!(id)],
            )
            .await?;
        }
        Self::invalidate_vendor(db, id).await?;
        for c in &members {
            // The group bill determines each member's amount; no independent cost is retained.
            exec(db,"UPDATE cycles SET cost_fen=0,creditor_id=?,start=?,start_lower=?,start_mode=?,start_upper=?,start_confirmed=?,cost_source='vendor_bill',bill_import_id=NULL,bill_end=NULL,bill_digest=NULL,bill_difference_confirmed=0,version=version+1 WHERE id=?",&[data["creditor_id"].clone(),start["start"].clone(),start["start"].clone(),start["start_mode"].clone(),start["start_upper"].clone(),json!(confirmed),c["id"].clone()]).await?;
            // Editing an old voided period must not reclaim a member released or configured elsewhere.
            exec(
                db,
                "UPDATE profiles SET version=version+1 WHERE vendor_id=? AND account_id=?",
                &[json!(vid), c["account_id"].clone()],
            )
            .await?;
            exec(
                db,
                "DELETE FROM bill_previews WHERE cycle_id=?",
                &[c["id"].clone()],
            )
            .await?;
        }
        exec(
            db,
            "UPDATE vendors SET cost_fen=?,creditor_id=?,version=version+1 WHERE id=?",
            &[json!(cost), data["creditor_id"].clone(), json!(vid)],
        )
        .await?;
        audit(
            db,
            actor,
            "save_vendor_period",
            json!(id),
            &json!({"before":old,"configuration":data}),
        )
        .await?;
        one(db, "SELECT * FROM vendor_periods WHERE id=?", &[json!(id)]).await
    }
    pub async fn confirm_vendor_start(
        &self,
        db: &mut Db,
        actor: &Value,
        id: i64,
        data: &Value,
    ) -> Result<Value> {
        admin(actor)?;
        let p = one(db, "SELECT * FROM vendor_periods WHERE id=?", &[json!(id)]).await?;
        if p["status"] != "open" || p["version"] != data["version"] {
            return Err(Error::conflict("账号组周期已变化，请刷新"));
        }
        let start = time::instant(text(data, "start"))?;
        let members = Self::vendor_members(db, id).await?;
        if members.len() != array(&data["members"]).len() {
            return Err(Error::conflict("请核对完整成员集合"));
        }
        for c in &members {
            if !array(&data["members"])
                .iter()
                .any(|m| m["cycle_id"] == c["id"] && m["version"] == c["version"])
            {
                return Err(Error::conflict("成员已变化，请刷新"));
            }
            if flag(c, "start_locked") && c["start"] != start {
                return Err(Error::conflict("升级付费起点已锁定"));
            }
            self.validate_cycle(
                db,
                int(c, "account_id"),
                &start,
                p["end"].as_str(),
                Some(int(c, "id")),
                true,
            )
            .await?;
        }
        exec(db,"UPDATE vendor_periods SET start=?,start_mode='exact',start_upper=NULL,start_confirmed=1 WHERE id=?",&[json!(start),json!(id)]).await?;
        exec(db,"UPDATE cycles SET start=?,start_lower=?,start_mode='exact',start_upper=NULL,start_confirmed=1,start_confirmed_by=?,start_confirmed_at=?,version=version+1 WHERE vendor_period_id=?",&[json!(start),json!(start),actor["id"].clone(),json!(time::now()),json!(id)]).await?;
        Self::invalidate_vendor(db, id).await?;
        audit(
            db,
            actor,
            "confirm_vendor_start",
            json!(id),
            &json!({"before":p["start"],"after":start}),
        )
        .await?;
        Ok(json!({"id":id,"version":int(&p,"version")+1}))
    }
    pub async fn complete_vendor_selection(db: &mut Db, ids: &[Value]) -> Result<()> {
        let selected = ids
            .iter()
            .filter_map(Value::as_i64)
            .collect::<BTreeSet<_>>();
        if selected.is_empty() {
            return Ok(());
        }
        let id_vec: Vec<i64> = selected.iter().copied().collect();
        let cycles = all(
            db,
            "SELECT id,vendor_period_id FROM cycles WHERE id IN (SELECT value FROM json_each(?))",
            &[Value::String(dumps_typed(&id_vec))],
        )
        .await?;
        if cycles.len() != selected.len() {
            return Err(Error::new(404, "记录不存在"));
        }
        let pids: Vec<i64> = cycles
            .iter()
            .filter_map(|c| c["vendor_period_id"].as_i64().filter(|p| *p != 0))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if pids.is_empty() {
            return Ok(());
        }
        let member_ids = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM cycles WHERE vendor_period_id IN (SELECT value FROM json_each(?))",
        )
        .bind(dumps_typed(&pids))
        .fetch_all(&mut *db)
        .await?;
        if member_ids.iter().any(|mid| !selected.contains(mid)) {
            return Err(Error::conflict(
                "账号组周期必须包含全部成员，请刷新并整组结算",
            ));
        }
        Ok(())
    }
}
