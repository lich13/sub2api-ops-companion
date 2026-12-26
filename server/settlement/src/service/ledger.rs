use super::*;
use crate::{
    json::{array, dumps_typed, flag, merge, without},
    service::cycles::start_meta,
    store::{all, exec, optional},
};
use std::collections::BTreeSet;

pub fn authorize(actor: &Value, a: i64, b: i64) -> Result<()> {
    if a >= b || a < 1 {
        return Err(Error::invalid("请选择两个不同用户，按用户编号升序提交"));
    }
    if text(actor, "role") != "admin" && int(actor, "id") != a && int(actor, "id") != b {
        return Err(Error::new(404, "对冲账目不存在"));
    }
    Ok(())
}
fn order_details(rows: &[Value]) -> Value {
    json!(
        rows.iter()
            .map(|r| {
                let mut v = json!({});
                for k in [
                    "id",
                    "settlement_id",
                    "cycle_id",
                    "expense_id",
                    "payer_id",
                    "creditor_id",
                    "payer_name",
                    "creditor_name",
                    "account_name",
                    "amount_fen",
                    "status",
                    "batch_id",
                    "version",
                    "created_at",
                ] {
                    v[k] = r[k].clone();
                }
                v
            })
            .collect::<Vec<_>>()
    )
}
impl Service {
    pub async fn pending(
        db: &mut Db,
        pair: Option<(i64, i64)>,
        uid: Option<i64>,
    ) -> Result<Vec<Value>> {
        // SQL fragments are fixed here; user IDs only enter bound parameters.
        let (extra, args) = if let Some((a, b)) = pair {
            (
                " AND ((payer_id=? AND creditor_id=?) OR (payer_id=? AND creditor_id=?))",
                vec![json!(a), json!(b), json!(b), json!(a)],
            )
        } else if let Some(uid) = uid {
            (
                " AND (payer_id=? OR creditor_id=?)",
                vec![json!(uid), json!(uid)],
            )
        } else {
            ("", vec![])
        };
        all(
            db,
            &format!("SELECT * FROM orders WHERE status='pending'{extra} ORDER BY id"),
            &args,
        )
        .await
    }
    fn balance_with_names(rows: &[Value], live_names: &BTreeMap<i64, String>) -> Result<Value> {
        let first = rows
            .first()
            .ok_or_else(|| Error::conflict("待付款账目已更新，请刷新"))?;
        let (a, b) = (
            int(first, "payer_id").min(int(first, "creditor_id")),
            int(first, "payer_id").max(int(first, "creditor_id")),
        );
        let mut ab = 0_i64;
        let mut ba = 0_i64;
        let mut names = BTreeMap::new();
        for r in rows {
            let amount = int(r, "amount_fen");
            let sum = if int(r, "payer_id") == a {
                &mut ab
            } else {
                &mut ba
            };
            *sum = sum
                .checked_add(amount)
                .ok_or_else(|| Error::invalid("账款金额超出范围"))?;
            names.insert(int(r, "payer_id"), r["payer_name"].clone());
            names.insert(int(r, "creditor_id"), r["creditor_name"].clone());
        }
        for uid in [a, b] {
            if let Some(live) = live_names.get(&uid) {
                names.insert(uid, json!(live));
            }
        }
        Ok(
            json!({"user_a":a,"user_b":b,"name_a":names[&a],"name_b":names[&b],"a_to_b_fen":ab,"b_to_a_fen":ba,"offset_fen":ab.min(ba),"amount_fen":(ab-ba).abs(),"payer_id":if ab>ba{Some(a)}else if ba>ab{Some(b)}else{None},"creditor_id":if ab>ba{Some(b)}else if ba>ab{Some(a)}else{None},"order_count":rows.len(),"digest":digest(&json!(rows))}),
        )
    }
    pub async fn balance(db: &mut Db, rows: &[Value]) -> Result<Value> {
        let first = rows
            .first()
            .ok_or_else(|| Error::conflict("待付款账目已更新，请刷新"))?;
        let (a, b) = (
            int(first, "payer_id").min(int(first, "creditor_id")),
            int(first, "payer_id").max(int(first, "creditor_id")),
        );
        let live_names = all(
            db,
            "SELECT id,name FROM users WHERE id IN (?,?)",
            &[json!(a), json!(b)],
        )
        .await?
        .into_iter()
        .map(|u| (int(&u, "id"), text(&u, "name").to_owned()))
        .collect::<BTreeMap<_, _>>();
        Self::balance_with_names(rows, &live_names)
    }
    async fn balances_inner(
        db: &mut Db,
        actor: &Value,
        scope: &str,
        live_names: Option<&BTreeMap<i64, String>>,
    ) -> Result<Vec<Value>> {
        if scope == "all" && text(actor, "role") != "admin" {
            return Err(Error::new(403, "仅管理员可查看全部对冲账目"));
        }
        let pending = Self::pending(
            db,
            None,
            if scope == "all" {
                None
            } else {
                Some(int(actor, "id"))
            },
        )
        .await?;
        if pending.is_empty() {
            return Ok(Vec::new());
        }
        match live_names {
            Some(names) => Self::group_balances(pending, actor, scope, names),
            None => {
                let names = Self::names(db).await?;
                Self::group_balances(pending, actor, scope, &names)
            }
        }
    }
    pub async fn balances(db: &mut Db, actor: &Value, scope: &str) -> Result<Vec<Value>> {
        Self::balances_inner(db, actor, scope, None).await
    }
    pub(super) async fn balances_with_names(
        db: &mut Db,
        actor: &Value,
        scope: &str,
        live_names: &BTreeMap<i64, String>,
    ) -> Result<Vec<Value>> {
        Self::balances_inner(db, actor, scope, Some(live_names)).await
    }
    fn group_balances(
        pending: Vec<Value>,
        actor: &Value,
        scope: &str,
        live_names: &BTreeMap<i64, String>,
    ) -> Result<Vec<Value>> {
        let mut pairs: BTreeMap<(i64, i64), Vec<Value>> = BTreeMap::new();
        for r in pending {
            let (a, b) = (int(&r, "payer_id"), int(&r, "creditor_id"));
            pairs.entry((a.min(b), a.max(b))).or_default().push(r);
        }
        let mut balances = Vec::with_capacity(pairs.len());
        for rows in pairs.values() {
            let b = Self::balance_with_names(rows, live_names)?;
            if scope != "receivable"
                || (b["creditor_id"] == actor["id"] && int(&b, "amount_fen") > 0)
            {
                balances.push(b);
            }
        }
        Ok(balances)
    }
    pub async fn netting_balance(&self, actor: &Value, a: i64, b: i64) -> Result<Value> {
        authorize(actor, a, b)?;
        let mut db = self.store.read().await?;
        let rows = Self::pending(&mut db, Some((a, b)), None).await?;
        Ok(merge(
            Self::balance(&mut db, &rows).await?,
            json!({"orders":order_details(&rows)}),
        ))
    }
    pub async fn pay_netting(&self, db: &mut Db, actor: &Value, data: &Value) -> Result<Value> {
        let (a, b) = (int(data, "user_a"), int(data, "user_b"));
        authorize(actor, a, b)?;
        let rows = Self::pending(db, Some((a, b)), None).await?;
        if rows.is_empty() {
            return Err(Error::conflict("待付款账目已更新，请刷新后重新确认"));
        }
        let current = Self::balance(db, &rows).await?;
        if current["digest"] != data["digest"] {
            return Err(Error::conflict(
                "待付款账目已变化，请刷新后按最新净额重新确认",
            ));
        }
        let nonzero = int(&current, "amount_fen") != 0;
        if nonzero && text(actor, "role") != "admin" && actor["id"] != current["payer_id"] {
            return Err(Error::new(403, "仅净付款人可确认转账"));
        }
        let stamp = time::now();
        let snapshot = merge(current.clone(), json!({"orders":order_details(&rows)}));
        let pid=exec(db,"INSERT INTO netting_payments(user_a,user_b,payer_id,creditor_id,amount_fen,offset_fen,a_to_b_fen,b_to_a_fen,actor_id,created_at,digest,snapshot) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",&[json!(a),json!(b),current["payer_id"].clone(),current["creditor_id"].clone(),current["amount_fen"].clone(),current["offset_fen"].clone(),current["a_to_b_fen"].clone(),current["b_to_a_fen"].clone(),actor["id"].clone(),json!(stamp),current["digest"].clone(),json!(dumps(&snapshot))]).await?.last_insert_rowid();
        if !text(data, "note").is_empty() || !text(data, "reference").is_empty() {
            exec(db,"INSERT INTO rust_payment_notes(payment_id,note,reference,created_by,created_at) VALUES(?,?,?,?,?)",&[json!(pid),json!(text(data,"note")),json!(text(data,"reference")),actor["id"].clone(),json!(stamp)]).await?;
        }
        for r in &rows {
            let submitted = if nonzero && r["payer_id"] == current["payer_id"] {
                json!(stamp)
            } else {
                r["submitted_at"].clone()
            };
            exec(db,"UPDATE orders SET status='paid',version=version+1,submitted_at=?,paid_at=?,netting_payment_id=? WHERE id=?",&[submitted,json!(stamp),json!(pid),r["id"].clone()]).await?;
        }
        for bid in rows
            .iter()
            .map(|r| int(r, "batch_id"))
            .filter(|b| *b != 0)
            .collect::<BTreeSet<_>>()
        {
            if optional(
                db,
                "SELECT 1 AS found FROM orders WHERE batch_id=? AND status!='paid'",
                &[json!(bid)],
            )
            .await?
            .is_none()
            {
                exec(
                    db,
                    "UPDATE batches SET status='paid' WHERE id=?",
                    &[json!(bid)],
                )
                .await?;
            }
        }
        let title = format!(
            "{}{}",
            if text(actor, "role") == "admin" && actor["id"] != current["payer_id"] {
                "管理员已标记"
            } else {
                ""
            },
            if nonzero {
                "转账结清"
            } else {
                "对冲结清"
            }
        );
        for uid in [a, b] {
            notify(db, uid, &title, Value::Null).await?;
        }
        audit(
            db,
            actor,
            "netting_payment",
            json!(pid),
            &merge(
                current.clone(),
                json!({"orders":rows.iter().map(|r|r["id"].clone()).collect::<Vec<_>>()}),
            ),
        )
        .await?;
        Ok(
            json!({"id":pid,"amount_fen":current["amount_fen"],"offset_fen":current["offset_fen"],"created_at":stamp}),
        )
    }
    pub async fn prepare_settlement(&self, actor: &Value, data: &Value) -> Result<Prepared> {
        admin(actor)?;
        if data.get("delete_scopes").is_some()
            && !self.inventory.refresh(true).await["error"].is_null()
        {
            return Err(Error::new(503, "无法核验删除范围，请稍后重试"));
        }
        let mut db = self.store.read().await?;
        let p = store::one(
            &mut db,
            "SELECT * FROM previews WHERE id=? AND actor_id=?",
            &[data["preview_id"].clone(), actor["id"].clone()],
            "结算预览不存在",
        )
        .await?;
        if text(&p, "expires_at") < time::now().as_str() {
            return Err(Error::conflict("预览已过期，请重新预览"));
        }
        let snaps: Value = serde_json::from_str(text(&p, "payload"))?;
        drop(db);
        let cycles: Vec<_> = array(&snaps)
            .iter()
            .filter(|s| s.get("cycle").is_some())
            .collect();
        if let Some(end) = cycles.iter().map(|s| text(s, "end")).max() {
            let ids = cycles
                .iter()
                .map(|s| s["cycle"]["id"].clone())
                .collect::<Vec<_>>();
            self.sync_selection(&ids, end, None).await?;
            let cycle_ids: Vec<i64> = ids.iter().filter_map(Value::as_i64).collect();
            self.refresh_upstream(&cycle_ids, end).await?;
        }
        let mut db = self.store.read().await?;
        let names = Self::names(&mut db).await?;
        let mut prepared = Prepared::default();
        let mut vendor_cache = BTreeMap::<i64, Value>::new();
        let cycle_rows: BTreeMap<i64, Value> = if cycles.is_empty() {
            BTreeMap::new()
        } else {
            let cids: Vec<i64> = cycles.iter().map(|s| int(&s["cycle"], "id")).collect();
            all(
                &mut db,
                "SELECT * FROM cycles WHERE id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&cids))],
            )
            .await?
            .into_iter()
            .map(|c| (int(&c, "id"), c))
            .collect()
        };
        let revisions: BTreeMap<i64, i64> = if cycle_rows.is_empty() {
            BTreeMap::new()
        } else {
            let roots: Vec<i64> = cycle_rows
                .values()
                .map(|c| int(c, "account_id"))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            all(
                &mut db,
                "SELECT root_id,version FROM rust_root_versions WHERE root_id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&roots))],
            )
            .await?
            .into_iter()
            .map(|r| (int(&r, "root_id"), int(&r, "version")))
            .collect()
        };
        for snap in cycles {
            let cid = int(&snap["cycle"], "id");
            let c = cycle_rows
                .get(&cid)
                .ok_or_else(|| Error::new(404, "记录不存在"))?;
            let revision = revisions.get(&int(c, "account_id")).copied().unwrap_or(0);
            let calc = if let Some(pid) = c["vendor_period_id"].as_i64() {
                if let std::collections::btree_map::Entry::Vacant(entry) = vendor_cache.entry(pid) {
                    entry.insert(
                        self.vendor_calculation_with_names(
                            &mut db,
                            pid,
                            text(snap, "end"),
                            true,
                            names.clone(),
                        )
                        .await?,
                    );
                }
                array(&vendor_cache[&pid]["calculations"])
                    .iter()
                    .find(|v| v["cycle"]["id"] == c["id"])
                    .cloned()
                    .ok_or_else(Error::unavailable)?
            } else {
                self.calculate_with_names(&mut db, c, text(snap, "end"), names.clone())
                    .await?
            };
            prepared.calculations.insert(cid, (calc, revision));
        }
        // Only cycles that can split by an upstream feed depend on its versions.
        let accounts: BTreeSet<i64> = cycle_rows
            .values()
            .filter(|c| crate::upstream::eligible(c))
            .map(|c| int(c, "account_id"))
            .collect();
        prepared.upstream_versions = crate::upstream::versions(&mut db, &accounts).await?;
        let expense_snaps: Vec<_> = array(&snaps)
            .iter()
            .filter(|s| s["source_type"] == "fixed_expense")
            .collect();
        if !expense_snaps.is_empty() {
            let eids: Vec<i64> = expense_snaps
                .iter()
                .map(|s| int(&s["expense"], "id"))
                .collect();
            let expense_rows: BTreeMap<i64, Value> = all(
                &mut db,
                "SELECT * FROM expenses WHERE id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&eids))],
            )
            .await?
            .into_iter()
            .map(|e| (int(&e, "id"), e))
            .collect();
            for snap in expense_snaps {
                let eid = int(&snap["expense"], "id");
                let expense = expense_rows
                    .get(&eid)
                    .ok_or_else(|| Error::new(404, "记录不存在"))?;
                prepared
                    .expenses
                    .insert(eid, Self::expense_calculation_with_names(expense, &names)?);
            }
        }
        Ok(prepared)
    }
    pub async fn settle(
        &self,
        db: &mut Db,
        actor: &Value,
        data: &Value,
        mut prepared: Prepared,
        session_id: Option<&str>,
    ) -> Result<Value> {
        admin(actor)?;
        let p = store::one(
            db,
            "SELECT * FROM previews WHERE id=? AND actor_id=?",
            &[data["preview_id"].clone(), actor["id"].clone()],
            "结算预览不存在",
        )
        .await?;
        if text(&p, "expires_at") < time::now().as_str() {
            return Err(Error::conflict("预览已过期，请重新预览"));
        }
        let snaps: Value = serde_json::from_str(text(&p, "payload"))?;
        let cycle_ids: BTreeSet<_> = array(&snaps)
            .iter()
            .filter(|s| s.get("cycle").is_some())
            .map(|s| int(&s["cycle"], "id"))
            .collect();
        if !cycle_ids.is_empty() {
            self.fresh(db).await?;
        }
        let renewals: BTreeMap<_, _> = array(&data["renewals"])
            .iter()
            .map(|r| (int(r, "cycle_id"), r))
            .collect();
        let deletes: BTreeSet<_> = array(&data["delete_cycle_ids"])
            .iter()
            .filter_map(Value::as_i64)
            .collect();
        if !deletes.is_subset(&cycle_ids) || deletes.iter().any(|id| renewals.contains_key(id)) {
            return Err(Error::invalid("删除账号必须属于本次结算，且不能同时续期"));
        }
        if renewals.keys().any(|id| !cycle_ids.contains(id)) {
            return Err(Error::invalid("续期不属于本次结算"));
        }
        Self::complete_vendor_selection(
            db,
            &cycle_ids.iter().map(|id| json!(id)).collect::<Vec<_>>(),
        )
        .await?;
        let vendor_periods = self.validate_vendor_settlement(db, &snaps, data).await?;
        let upstream_accounts: BTreeSet<i64> = prepared.upstream_versions.keys().copied().collect();
        if crate::upstream::versions(db, &upstream_accounts).await? != prepared.upstream_versions {
            return Err(Error::conflict("上游实扣记录已更新，请重新预览"));
        }
        let cycle_id_list: Vec<i64> = cycle_ids.iter().copied().collect();
        let mut delete_account_ids = BTreeSet::new();
        let mut enqueued_delete_accounts = BTreeSet::new();
        let mut results = Vec::new();
        let mut jobs = Vec::new();
        for snap in array(&snaps) {
            if snap["source_type"] == "fixed_expense" {
                let mut e = one(
                    db,
                    "SELECT * FROM expenses WHERE id=?",
                    &[snap["expense"]["id"].clone()],
                )
                .await?;
                if e["status"] != "open" || e["version"] != snap["expense"]["version"] {
                    return Err(Error::conflict("固定费用已修改或已出单，请重新预览"));
                }
                if let Some(members) = e["members"].as_str() {
                    e["members"] = serde_json::from_str(members)?;
                }
                let calc = prepared
                    .expenses
                    .remove(&int(&e, "id"))
                    .ok_or_else(Error::unavailable)?;
                if calc["digest"] != snap["digest"] || calc["digest"] != digest(&e) {
                    return Err(Error::conflict("固定费用分摊已变化，请重新预览"));
                }
                let sid=exec(db,"INSERT INTO settlements(expense_id,snapshot,digest,created_at) VALUES(?,?,?,?)",&[e["id"].clone(),json!(dumps(&calc)),calc["digest"].clone(),json!(time::now())]).await?.last_insert_rowid();
                exec(db,"UPDATE expenses SET status='settled',settlement_id=?,version=version+1 WHERE id=?",&[json!(sid),e["id"].clone()]).await?;
                Self::create_orders(db, sid, &calc["allocations"], &e, true).await?;
                audit(
                    db,
                    actor,
                    "settle_expense",
                    e["id"].clone(),
                    &json!({"settlement_id":sid,"cost_fen":e["cost_fen"]}),
                )
                .await?;
                results.push(json!({"expense_id":e["id"],"settlement_id":sid}));
                continue;
            }
            let cid = int(&snap["cycle"], "id");
            let mut c = one(db, "SELECT * FROM cycles WHERE id=?", &[json!(cid)]).await?;
            if c["status"] != "open" || c["version"] != snap["cycle"]["version"] {
                return Err(Error::conflict("成本或周期已修改，请重新预览"));
            }
            for key in [
                "start_mode",
                "start_lower",
                "start_upper",
                "start_confirmed",
            ] {
                if start_meta(&c)[key] != start_meta(&snap["cycle"])[key] {
                    return Err(Error::conflict("周期起点已修改，请重新预览"));
                }
            }
            if snap.get("can_settle").is_some_and(|v| v == false) || !flag(&c, "start_confirmed") {
                return Err(Error::conflict(
                    snap["cost_warning"]
                        .as_str()
                        .unwrap_or("请先确认周期起点并重新预览"),
                ));
            }
            let bypass_gap = c["cost_source"] == "upstream_bill"
                || c["vendor_period_id"]
                    .as_i64()
                    .and_then(|pid| vendor_periods.iter().find(|p| int(p, "id") == pid))
                    .is_some_and(|vp| {
                        !vp["bill_import_id"].is_null() && vp["manual_basis_id"].is_null()
                    });
            if !bypass_gap
                && let Some(gap) = Self::coverage_error(db, &c, text(snap, "end")).await?
            {
                return Err(Error::conflict(gap));
            }
            let (mut calc, rev) = prepared
                .calculations
                .remove(&cid)
                .ok_or_else(Error::unavailable)?;
            if !flag(&calc, "can_settle") {
                return Err(Error::conflict(
                    calc["cost_warning"].as_str().unwrap_or("请确认周期起点"),
                ));
            }
            if rev != store::revision(db, int(&c, "account_id")).await?
                || calc["cycle"]["version"] != c["version"]
                || calc["digest"] != snap["digest"]
            {
                return Err(Error::conflict("消费记录已更新，请重新预览"));
            }
            if calc["upstream"]["digest"] != snap["upstream"]["digest"]
                || calc["upstream"]["basis"] != snap["upstream"]["basis"]
            {
                return Err(Error::conflict("上游实扣记录已更新，请重新预览"));
            }
            // Freeze the current upstream name with this new settlement, without rewriting history.
            let renewal_name = c["name"].clone();
            let account = one(
                db,
                "SELECT * FROM accounts WHERE id=?",
                &[c["account_id"].clone()],
            )
            .await?;
            c["name"] = account["name"].clone();
            calc["cycle"]["name"] = c["name"].clone();
            let calc = without(calc, &["records"]);
            let settled_cost_fen = calc["cycle"]["cost_fen"]
                .as_i64()
                .unwrap_or_else(|| int(&c, "cost_fen"));
            let sid = exec(
                db,
                "INSERT INTO settlements(cycle_id,snapshot,digest,created_at) VALUES(?,?,?,?)",
                &[
                    json!(cid),
                    json!(dumps(&calc)),
                    calc["digest"].clone(),
                    json!(time::now()),
                ],
            )
            .await?
            .last_insert_rowid();
            exec(
                db,
                "INSERT INTO settlement_usage(settlement_id,usage_id,payload) \
                 SELECT ?,id,json_object('account_id',account_id,'amount',amount,'created_at',created_at,'id',id,'root_id',root_id,'user_id',user_id) \
                 FROM usage WHERE root_id=? AND created_at>=? AND created_at<? ORDER BY id",
                &[
                    json!(sid),
                    c["account_id"].clone(),
                    c["start"].clone(),
                    snap["end"].clone(),
                ],
            )
            .await?;
            exec(
                db,
                "UPDATE cycles SET name=?,cost_fen=?,status='settled',end=?,settlement_id=?,version=version+1 WHERE id=?",
                &[
                    c["name"].clone(),
                    json!(settled_cost_fen),
                    snap["end"].clone(),
                    json!(sid),
                    json!(cid),
                ],
            )
            .await?;
            Self::create_orders(db, sid, &calc["allocations"], &c, false).await?;
            audit(
                db,
                actor,
                "settle",
                json!(cid),
                &json!({"settlement_id":sid,"cost_fen":settled_cost_fen}),
            )
            .await?;
            let mut result = json!({"cycle_id":cid,"settlement_id":sid});
            if deletes.contains(&cid) {
                let aid = int(&c, "account_id");
                delete_account_ids.insert(aid);
                if optional(
                    db,
                    "SELECT 1 AS found FROM cycles WHERE account_id=? AND status='open' AND id NOT IN (SELECT value FROM json_each(?))",
                    &[json!(aid), Value::String(dumps_typed(&cycle_id_list))],
                )
                .await?
                .is_some()
                {
                    return Err(Error::conflict("该账号仍有其他开放周期，请先结清后再删除"));
                }
                if !flag(&account, "deleted") {
                    if int(&account, "root_id") != int(&account, "id") {
                        return Err(Error::conflict("账号身份已变化，请刷新账号状态"));
                    }
                    let scope = if let Some(expected) = data
                        .get("delete_scopes")
                        .and_then(|v| v.get(cid.to_string()))
                    {
                        let scope = crate::deletions::scope_from_db(db, aid).await?;
                        if scope["digest"] != *expected {
                            return Err(Error::conflict(
                                "删除范围已变化，请重新确认账号与影子账号",
                            ));
                        }
                        Some(scope)
                    } else {
                        None
                    };
                    if enqueued_delete_accounts.insert(aid) {
                        Self::assert_not_deleting(db, aid).await?;
                        let stamp = time::now();
                        let jid = exec(
                            db,
                            "INSERT INTO account_deletions(account_id,settlement_id,account_name,account_created_at,actor_id,session_id,origin,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
                            &[
                                account["id"].clone(),
                                json!(sid),
                                c["name"].clone(),
                                account["created_at"].clone(),
                                actor["id"].clone(),
                                json!(session_id),
                                json!(crate::deletions::origin(actor)),
                                json!(stamp),
                                json!(stamp),
                            ],
                        )
                        .await?
                        .last_insert_rowid();
                        if let Some(scope) = scope {
                            exec(
                                db,
                                "INSERT INTO rust_deletion_scopes(deletion_id,digest,snapshot) VALUES(?,?,?)",
                                &[json!(jid), scope["digest"].clone(), json!(dumps(&scope))],
                            )
                            .await?;
                        }
                        let saved_job = one(
                            db,
                            "SELECT * FROM account_deletions WHERE id=?",
                            &[json!(jid)],
                        )
                        .await?;
                        jobs.push(crate::deletions::public_job(saved_job));
                        audit(
                            db,
                            actor,
                            "request_account_deletion",
                            account["id"].clone(),
                            &json!({"deletion_id":jid,"settlement_id":sid}),
                        )
                        .await?;
                    }
                }
            }
            if let Some(r) = renewals.get(&cid) {
                Self::independent_cycle(&c)?;
                super::cycles::accurate_cost(r)?;
                let next=self.create_cycle(db,actor,&json!({"account_id":c["account_id"],"name":renewal_name,"creditor_id":r["creditor_id"],"cost":r["cost"],"cost_kind":"exact","start":snap["end"],"start_mode":"exact","renewed_from_cycle_id":cid})).await?;
                result["next_cycle"] = next["id"].clone();
            }
            results.push(result);
        }
        let next_vendors = self
            .finish_vendor_settlement(db, actor, &vendor_periods, data)
            .await?;
        for aid in &delete_account_ids {
            if optional(
                db,
                "SELECT 1 AS found FROM cycles WHERE account_id=? AND status='open'",
                &[json!(aid)],
            )
            .await?
            .is_some()
            {
                return Err(Error::conflict("该账号仍有其他开放周期，请先结清后再删除"));
            }
        }
        let mut result = json!({"settlements":results});
        if !next_vendors.is_empty() {
            result["vendor_renewals"] = json!(next_vendors);
        }
        if !jobs.is_empty() {
            result["deletions"] = json!(jobs);
        }
        Ok(result)
    }
    async fn create_orders(
        db: &mut Db,
        sid: i64,
        shares: &Value,
        source: &Value,
        expense: bool,
    ) -> Result<()> {
        let creditor = name(db, int(source, "creditor_id")).await?;
        for s in array(shares) {
            if flag(s, "self_covered") || int(s, "amount_fen") == 0 {
                continue;
            }
            let oid=exec(db,"INSERT INTO orders(settlement_id,cycle_id,expense_id,payer_id,creditor_id,payer_name,creditor_name,account_name,amount_fen,created_at) VALUES(?,?,?,?,?,?,?,?,?,?)",&[json!(sid),if expense{Value::Null}else{source["id"].clone()},if expense{source["id"].clone()}else{Value::Null},s["user_id"].clone(),source["creditor_id"].clone(),s["user_name"].clone(),json!(creditor),source["name"].clone(),s["amount_fen"].clone(),json!(time::now())]).await?.last_insert_rowid();
            notify(db, int(s, "user_id"), "新结算订单", json!(oid)).await?;
            notify(db, int(source, "creditor_id"), "新增应收订单", json!(oid)).await?;
        }
        Ok(())
    }
    pub async fn transition(
        &self,
        db: &mut Db,
        actor: &Value,
        oid: i64,
        requested: &str,
        version: i64,
    ) -> Result<Value> {
        if requested != "mark_paid" {
            return Err(Error::invalid("订单操作无效"));
        }
        admin(actor)?;
        let o = one(db, "SELECT * FROM orders WHERE id=?", &[json!(oid)]).await?;
        if int(&o, "version") != version {
            return Err(Error::conflict("订单已更新，请刷新"));
        }
        let rows = if o["batch_id"].is_null() {
            vec![o.clone()]
        } else {
            all(
                db,
                "SELECT * FROM orders WHERE batch_id=?",
                &[o["batch_id"].clone()],
            )
            .await?
        };
        if rows.iter().any(|r| r["status"] == "pending") {
            return Err(Error::conflict(
                "付款方式已升级，请刷新账单，按双方对冲后的净额确认",
            ));
        }
        if rows.iter().any(|r| r["status"] != "submitted") {
            return Err(Error::conflict("只能标记待付款或待处理订单"));
        }
        let stamp = time::now();
        for r in &rows {
            let submitted = r["submitted_at"].as_str().unwrap_or(&stamp);
            exec(db,"UPDATE orders SET status='paid',version=version+1,submitted_at=?,paid_at=? WHERE id=?",&[json!(submitted),json!(stamp),r["id"].clone()]).await?;
            notify(
                db,
                int(r, "payer_id"),
                "管理员已将订单标记为已结清",
                r["id"].clone(),
            )
            .await?;
        }
        if !o["batch_id"].is_null() {
            exec(
                db,
                "UPDATE batches SET status='paid' WHERE id=?",
                &[o["batch_id"].clone()],
            )
            .await?;
        }
        audit(db,actor,"mark_paid",json!(oid),&json!({"orders":rows.iter().map(|r|r["id"].clone()).collect::<Vec<_>>(),"batch_id":o["batch_id"],"requested_action":requested})).await?;
        Ok(json!({"ok":true}))
    }
    pub async fn void(&self, db: &mut Db, actor: &Value, sid: i64) -> Result<Value> {
        if optional(db,"SELECT c.id FROM cycles c JOIN settlements s ON s.cycle_id=c.id WHERE s.id=? AND c.vendor_period_id IS NOT NULL",&[json!(sid)]).await?.is_some(){return Err(Error::conflict("账号组结算必须整组作废"));}
        self.void_one(db, actor, sid).await
    }
    pub(super) async fn void_one(&self, db: &mut Db, actor: &Value, sid: i64) -> Result<Value> {
        admin(actor)?;
        let s = one(db, "SELECT * FROM settlements WHERE id=?", &[json!(sid)]).await?;
        if s["status"] != "active" {
            return Err(Error::conflict("结算已作废"));
        }
        let rows = all(
            db,
            "SELECT * FROM orders WHERE settlement_id=?",
            &[json!(sid)],
        )
        .await?;
        if rows.iter().any(|o| o["status"] != "pending") {
            return Err(Error::conflict("已有报已付或结清订单，不能作废"));
        }
        if optional(
            db,
            "SELECT 1 AS found FROM account_deletions WHERE settlement_id=? AND status IN ('running','verify')",
            &[json!(sid)],
        )
        .await?
        .is_some()
        {
            return Err(Error::new(
                503,
                "账号删除结果暂不可核验，请待源库恢复后重试",
            ));
        }
        if let Some(job) = optional(
            db,
            "SELECT * FROM account_deletions WHERE settlement_id=? AND status IN ('queued','failed')",
            &[json!(sid)],
        )
        .await?
        {
            exec(
                db,
                "UPDATE account_deletions SET status='cancelled',actor_id=?,session_id=NULL,error=NULL,version=version+1,updated_at=? WHERE id=?",
                &[actor["id"].clone(), json!(time::now()), job["id"].clone()],
            )
            .await?;
            audit(
                db,
                actor,
                "cancel_account_deletion",
                job["account_id"].clone(),
                &json!({"deletion_id":job["id"],"reason":"settlement_voided"}),
            )
            .await?;
        }
        for bid in rows
            .iter()
            .map(|r| int(r, "batch_id"))
            .filter(|b| *b != 0)
            .collect::<BTreeSet<_>>()
        {
            exec(
                db,
                "UPDATE batches SET status='split' WHERE id=?",
                &[json!(bid)],
            )
            .await?;
            exec(
                db,
                "UPDATE orders SET batch_id=NULL,version=version+1 WHERE batch_id=?",
                &[json!(bid)],
            )
            .await?;
        }
        exec(
            db,
            "UPDATE orders SET status='void',version=version+1 WHERE settlement_id=?",
            &[json!(sid)],
        )
        .await?;
        exec(
            db,
            "UPDATE settlements SET status='void' WHERE id=?",
            &[json!(sid)],
        )
        .await?;
        let (table, id, action) = if s["expense_id"].is_null() {
            ("cycles", s["cycle_id"].clone(), "void")
        } else {
            ("expenses", s["expense_id"].clone(), "void_expense")
        };
        exec(
            db,
            &format!(
                "UPDATE {table} SET status='open',settlement_id=NULL,version=version+1 WHERE id=?"
            ),
            std::slice::from_ref(&id),
        )
        .await?;
        for o in rows {
            notify(db, int(&o, "payer_id"), "结算订单已作废", o["id"].clone()).await?;
        }
        audit(db, actor, action, id, &json!({"settlement_id":sid})).await?;
        Ok(json!({"ok":true}))
    }
}
