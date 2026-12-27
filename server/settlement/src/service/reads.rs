use super::*;
use crate::{
    json::{array, dumps_typed, flag, merge, without},
    service::{cycles::start_meta, ledger::authorize},
    store::{self, all},
    upstream,
};
use std::collections::HashSet;
impl Service {
    async fn filter_account_state(db: &mut Db, actor: &Value, state: &mut Value) -> Result<()> {
        if text(actor, "role") != "admin" {
            let configured = all(db, "SELECT account_id FROM profiles WHERE kind='paid'", &[])
                .await?
                .iter()
                .map(|r| int(r, "account_id"))
                .collect::<std::collections::BTreeSet<_>>();
            state["active_ids"] = json!(
                array(&state["active_ids"])
                    .iter()
                    .filter(|id| id.as_i64().is_some_and(|id| configured.contains(&id)))
                    .cloned()
                    .collect::<Vec<_>>()
            );
            state["accounts"] = json!(
                array(&state["accounts"])
                    .iter()
                    .filter(|a| configured.contains(&int(a, "id")))
                    .cloned()
                    .collect::<Vec<_>>()
            );
        }
        Ok(())
    }
    pub async fn account_state(&self, actor: &Value) -> Result<Value> {
        let (mut state, _) = self.inventory.snapshot_for_read().await;
        if text(actor, "role") != "admin" {
            let mut db = self.store.read().await?;
            Self::filter_account_state(&mut db, actor, &mut state).await?;
        }
        Ok(state)
    }
    pub async fn bootstrap(&self, actor: &Value) -> Result<Value> {
        let (state, accounts) = self.inventory.active_snapshot().await;
        let mut db = self.store.read().await?;
        let overview = self
            .overview_with_db(&mut db, actor, &state, accounts)
            .await?;
        let vendors = Self::vendors_for_bootstrap(&mut db, actor, &state).await?;
        let mut account_state = state;
        Self::filter_account_state(&mut db, actor, &mut account_state).await?;
        Ok(json!({
            "me": me(actor),
            "overview": overview,
            "vendors": vendors,
            "account_state": account_state,
        }))
    }
    pub async fn catalog(&self, actor: &Value) -> Result<Value> {
        admin(actor)?;
        let (state, mut accounts) = self.inventory.active_snapshot().await;
        let mut db = self.store.read().await?;
        let active_ids: Vec<i64> = accounts.iter().map(|a| int(a, "id")).collect();
        let earliest = if active_ids.is_empty() {
            BTreeMap::new()
        } else {
            all(
                &mut db,
                "SELECT value AS root_id, (SELECT created_at FROM usage WHERE root_id=j.value ORDER BY created_at LIMIT 1) AS created_at FROM json_each(?) j",
                &[Value::String(dumps_typed(&active_ids))],
            )
            .await?
            .into_iter()
            .map(|r| (int(&r, "root_id"), r["created_at"].clone()))
            .collect::<BTreeMap<_, _>>()
        };
        for a in &mut accounts {
            a["earliest_usage_at"] = earliest.get(&int(a, "id")).cloned().unwrap_or(Value::Null);
        }
        Ok(
            json!({"accounts":accounts,"account_revision":state["revision"],"account_sync_error":state["error"],"users":all(&mut db,"SELECT id,name FROM users WHERE deleted=0 AND status='active' ORDER BY id",&[]).await?,"coverage_from":store::meta(&mut db,"coverage_from").await?}),
        )
    }
    pub async fn overview(&self, actor: &Value) -> Result<Value> {
        let (state, accounts) = self.inventory.active_snapshot().await;
        let mut db = self.store.read().await?;
        self.overview_with_db(&mut db, actor, &state, accounts)
            .await
    }
    async fn overview_with_db(
        &self,
        db: &mut Db,
        actor: &Value,
        state: &Value,
        mut accounts: Vec<Value>,
    ) -> Result<Value> {
        let mut vendor_cache = BTreeMap::<i64, Value>::new();
        let (last, mut sync_error) = self.sync_health(db).await?;
        if (last.is_null()
            || time::parse(&time::now())? - time::parse(last.as_str().unwrap_or(""))?
                > time::Duration::minutes(3))
            && sync_error.is_null()
        {
            sync_error = json!("消费记录同步已中断，请稍后重试");
        }
        let names = Self::names(db).await?;
        let (coverage_from, coverage_gaps) = Self::coverage_meta(db).await?;
        let profiles = all(
            db,
            "SELECT account_id,kind,vendor_id,version AS profile_version FROM profiles",
            &[],
        )
        .await?
        .into_iter()
        .map(|p| (int(&p, "account_id"), p))
        .collect::<BTreeMap<_, _>>();
        let is_admin = text(actor, "role") == "admin";
        let mut latest_cycles = BTreeMap::<i64, Value>::new();
        for c in all(
            db,
            "SELECT * FROM cycles WHERE status='open' ORDER BY start DESC,id DESC",
            &[],
        )
        .await?
        {
            latest_cycles.entry(int(&c, "account_id")).or_insert(c);
        }
        let open_vendor_periods = all(
            db,
            "SELECT * FROM vendor_periods WHERE status='open' ORDER BY id",
            &[],
        )
        .await?;
        let open_vp_map: BTreeMap<i64, &Value> = open_vendor_periods
            .iter()
            .map(|p| (int(p, "id"), p))
            .collect();
        let active_set: std::collections::BTreeSet<i64> =
            accounts.iter().map(|a| int(a, "id")).collect();
        let deleted_open_ids: Vec<i64> = latest_cycles
            .keys()
            .copied()
            .filter(|aid| !active_set.contains(aid))
            .collect();
        if !deleted_open_ids.is_empty() {
            let snapshot_hits: BTreeMap<i64, Value> = {
                let guard = self.inventory.state.read().await;
                deleted_open_ids
                    .iter()
                    .filter_map(|aid| guard.rows.get(aid).map(|a| (*aid, a.clone())))
                    .collect()
            };
            let db_missing: Vec<i64> = deleted_open_ids
                .iter()
                .copied()
                .filter(|aid| !snapshot_hits.contains_key(aid))
                .collect();
            let db_deleted = if db_missing.is_empty() {
                BTreeMap::new()
            } else {
                all(
                    db,
                    "SELECT * FROM accounts WHERE id IN (SELECT value FROM json_each(?)) AND root_id=id ORDER BY id",
                    &[Value::String(dumps_typed(&db_missing))],
                )
                .await?
                .into_iter()
                .map(|a| (int(&a, "id"), a))
                .collect::<BTreeMap<_, _>>()
            };
            for aid in deleted_open_ids {
                if let Some(a) = snapshot_hits.get(&aid).or_else(|| db_deleted.get(&aid)) {
                    let mut row = a.clone();
                    row["deleted"] = json!(true);
                    accounts.push(row);
                }
            }
            accounts.sort_by_key(|a| int(a, "id"));
        }
        let mut rows = Vec::with_capacity(accounts.len());
        let mut row_cycle_ids = HashSet::with_capacity(accounts.len());
        let missing_ids: Vec<i64> = accounts
            .iter()
            .map(|a| int(a, "id"))
            .filter(|aid| {
                !latest_cycles.contains_key(aid)
                    && (is_admin || profiles.get(aid).is_some_and(|p| p["kind"] == "paid"))
            })
            .collect();
        if !missing_ids.is_empty() {
            for c in all(
                db,
                "SELECT c.* FROM json_each(?) j JOIN cycles c ON c.id=(SELECT id FROM cycles WHERE account_id=j.value AND status!='cancelled' ORDER BY start DESC,id DESC LIMIT 1)",
                &[Value::String(dumps_typed(&missing_ids))],
            )
            .await?
            {
                latest_cycles.entry(int(&c, "account_id")).or_insert(c);
            }
        }
        let open_independent_roots: Vec<i64> = latest_cycles
            .values()
            .filter(|c| c["status"] == "open" && c["vendor_period_id"].is_null())
            .map(|c| int(c, "account_id"))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect();
        let root_versions: BTreeMap<i64, i64> = if open_independent_roots.is_empty() {
            BTreeMap::new()
        } else {
            all(
                db,
                "SELECT root_id,version FROM rust_root_versions WHERE root_id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&open_independent_roots))],
            )
            .await?
            .into_iter()
            .map(|r| (int(&r, "root_id"), int(&r, "version")))
            .collect()
        };
        let upstream_sources = crate::upstream::source_states(db, &open_independent_roots).await?;
        let settled_ids: Vec<i64> = latest_cycles
            .values()
            .filter(|c| c["status"] == "settled" && !c["settlement_id"].is_null())
            .map(|c| int(c, "settlement_id"))
            .collect();
        let settlements = if settled_ids.is_empty() {
            BTreeMap::new()
        } else {
            all(
                db,
                "SELECT id,drift,snapshot FROM settlements WHERE id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&settled_ids))],
            )
            .await?
            .into_iter()
            .map(|s| (int(&s, "id"), s))
            .collect::<BTreeMap<_, _>>()
        };
        let default_profile = json!({"kind":null,"profile_version":null});
        let now = time::now();
        for a in accounts {
            let aid = int(&a, "id");
            let p = profiles.get(&aid).unwrap_or(&default_profile);
            if p["kind"] != "paid" && !is_admin {
                continue;
            }
            let c = latest_cycles.remove(&aid);
            if let Some(cycle) = &c {
                row_cycle_ids.insert(int(cycle, "id"));
            }
            let mut row = json!({"id":a["id"],"name":a["name"],"platform":a["platform"],"kind":p["kind"].as_str().unwrap_or("unconfigured"),"deleted":flag(&a,"deleted"),"profile_version":p["profile_version"],"cycle":c});
            if !p["vendor_id"].is_null() {
                row["vendor_id"] = p["vendor_id"].clone();
            }
            if row["cycle"]["status"] == "open" {
                row["cycle"]["name"] = a["name"].clone();
            }
            if let Some(c) = c {
                let calc = if c["status"] == "settled" {
                    let s = settlements
                        .get(&int(&c, "settlement_id"))
                        .ok_or_else(|| Error::new(404, "记录不存在"))?;
                    row["drift"] = json!(flag(s, "drift"));
                    serde_json::from_str(text(s, "snapshot"))?
                } else if let Some(pid) = c["vendor_period_id"].as_i64() {
                    let vp_end = open_vp_map
                        .get(&pid)
                        .and_then(|vp| vp["bill_end"].as_str().or(vp["end"].as_str()));
                    let fixed_end = vp_end.is_some();
                    let end = vp_end.unwrap_or(&now);
                    row["data_error"] = if !sync_error.is_null() {
                        sync_error.clone()
                    } else {
                        Value::Null
                    };
                    if let Some(vp) = open_vp_map.get(&pid) {
                        row["cycle"]["bill_end"] = vp["bill_end"].clone();
                    }
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        vendor_cache.entry(pid)
                    {
                        entry.insert(
                            self.overview_vendor_calculation(
                                db,
                                pid,
                                end,
                                fixed_end,
                                &coverage_from,
                                &coverage_gaps,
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
                    let explicit_end = c["bill_end"].as_str().or(c["end"].as_str());
                    let fixed_end = explicit_end.is_some();
                    let end = explicit_end.unwrap_or(&now);
                    let actual_gap =
                        Self::coverage_error_from(&coverage_from, &coverage_gaps, &c, end);
                    let has_gap = actual_gap.is_some();
                    let row_gap = if c["cost_source"] != "upstream_bill" {
                        actual_gap
                    } else {
                        None
                    };
                    row["data_error"] = if !sync_error.is_null() {
                        sync_error.clone()
                    } else {
                        json!(row_gap)
                    };
                    let root_ver = root_versions.get(&aid).copied().unwrap_or(0);
                    self.overview_calculation_with_names(
                        db,
                        &c,
                        end,
                        fixed_end,
                        root_ver,
                        has_gap,
                        &names,
                        upstream_sources.get(&aid),
                    )
                    .await?
                };
                row = merge(row, start_meta(&c));
                if !calc["vendor_period"].is_null() {
                    row["vendor_period"] = calc["vendor_period"].clone();
                    row["allocation_pending"] = calc["allocation_pending"].clone();
                    row["cycle"]["cost_fen"] = calc["cycle"]["cost_fen"].clone();
                }
                row["can_settle"] = calc.get("can_settle").cloned().unwrap_or(json!(true));
                row["cost_warning"] = calc["cost_warning"].clone();
                if calc.get("upstream").is_some_and(Value::is_object) {
                    row["upstream"] = if text(actor, "role") == "admin" {
                        crate::json::without(calc["upstream"].clone(), &["digest"])
                    } else {
                        crate::upstream::public(&calc["upstream"])
                    };
                }
                row["mine"] = array(&calc["allocations"])
                    .iter()
                    .find(|s| s["user_id"] == actor["id"])
                    .cloned()
                    .unwrap_or(Value::Null);
                if !c["vendor_period_id"].is_null() {
                    row["display"] = Self::display_meta(&calc, c["status"] == "settled");
                }
                row["total_consumption"] = calc["total_consumption"].clone();
                row["creditor_name"] = json!(Self::name_from(&names, int(&c, "creditor_id")));
                row["record_count"] = calc["record_count"].clone();
                if row.get("data_error").is_some_and(|e| !e.is_null()) {
                    if row.get("display").is_some() {
                        row["display"]["cost_multiplier"] = Value::Null;
                    }
                    for key in ["total_consumption", "mine", "record_count"] {
                        row[key] = Value::Null;
                    }
                }
            }
            rows.push(row);
        }
        let balances = Self::balances_with_names(db, actor, "mine", &names).await?;
        let mut estimated: i64 = rows
            .iter()
            .filter(|r| {
                !r["mine"].is_null()
                    && r["cycle"]["status"] == "open"
                    && r["cycle"]["creditor_id"] != actor["id"]
            })
            .map(|r| int(&r["mine"], "amount_fen"))
            .sum();
        let mut vendor_totals = Vec::new();
        let mut vendor_pending = false;
        for p in &open_vendor_periods {
            let pid = int(p, "id");
            if let std::collections::btree_map::Entry::Vacant(entry) = vendor_cache.entry(pid) {
                let vp_end = p["bill_end"].as_str().or(p["end"].as_str());
                let fixed_end = vp_end.is_some();
                let end = vp_end.unwrap_or(&now);
                entry.insert(
                    self.overview_vendor_calculation(
                        db,
                        pid,
                        end,
                        fixed_end,
                        &coverage_from,
                        &coverage_gaps,
                        names.clone(),
                    )
                    .await?,
                );
            }
            let mut members = Vec::new();
            for calc in array(&vendor_cache[&pid]["calculations"]) {
                let pending = flag(calc, "allocation_pending") || !sync_error.is_null();
                vendor_pending |= pending;
                let own = array(&calc["allocations"])
                    .iter()
                    .find(|a| a["user_id"] == actor["id"]);
                let amount = own.map_or(0, |a| int(a, "amount_fen"));
                if !row_cycle_ids.contains(&int(&calc["cycle"], "id"))
                    && own.is_some_and(|a| !flag(a, "self_covered"))
                {
                    estimated += amount;
                }
                members.push(json!({"cycle_id":calc["cycle"]["id"],"amount_fen":if pending{Value::Null}else{json!(amount)},"allocation_pending":pending}));
            }
            vendor_totals.push(json!({"id":pid,"members":members}));
        }
        for expense in all(db, "SELECT * FROM expenses WHERE status='open'", &[]).await? {
            let calc = Self::expense_calculation_with_names(&expense, &names)?;
            estimated += array(&calc["allocations"])
                .iter()
                .filter(|s| s["user_id"] == actor["id"] && !flag(s, "self_covered"))
                .map(|s| int(s, "amount_fen"))
                .sum::<i64>();
        }
        let unread_count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM notifications WHERE user_id=? AND read=0")
                .bind(int(actor, "id"))
                .fetch_one(&mut *db)
                .await?;
        let row_error = rows
            .iter()
            .find_map(|r| r.get("data_error").filter(|v| !v.is_null()))
            .cloned();
        let mut response = json!({
            "accounts": rows,
            "account_revision": state["revision"],
            "account_sync_error": state["error"],
            "estimated_fen": if !sync_error.is_null()
                || row_error.is_some()
                || vendor_pending
                || rows.iter().any(|r| flag(r, "allocation_pending"))
            {
                None
            } else {
                Some(estimated)
            },
            "pending_fen": balances.iter().filter(|b| b["payer_id"] == actor["id"]).map(|b| int(b, "amount_fen")).sum::<i64>(),
            "receivable_fen": balances.iter().filter(|b| b["creditor_id"] == actor["id"]).map(|b| int(b, "amount_fen")).sum::<i64>(),
            "unread_count": unread_count,
            "last_sync": last,
            "sync_error": if sync_error.is_null() { row_error.unwrap_or(Value::Null) } else { sync_error },
            "coverage_from": coverage_from,
        });
        if !vendor_totals.is_empty() {
            response["vendor_totals"] = json!(vendor_totals);
        }
        Ok(response)
    }
    pub async fn expenses(&self, actor: &Value, eid: Option<i64>) -> Result<Value> {
        let mut db = self.store.read().await?;
        let rows = if let Some(id) = eid {
            vec![
                one(
                    &mut db,
                    "SELECT e.*,s.snapshot AS settlement_snapshot FROM expenses e LEFT JOIN settlements s ON s.id=e.settlement_id WHERE e.id=?",
                    &[json!(id)],
                )
                .await?,
            ]
        } else {
            all(
                &mut db,
                "SELECT e.*,s.snapshot AS settlement_snapshot FROM expenses e LEFT JOIN settlements s ON s.id=e.settlement_id ORDER BY e.id DESC",
                &[],
            )
            .await?
        };
        let mut names: Option<Arc<BTreeMap<i64, String>>> = None;
        let mut items = Vec::new();
        for mut e in rows {
            let snap = e
                .as_object_mut()
                .and_then(|o| o.remove("settlement_snapshot"))
                .unwrap_or(Value::Null);
            let members: Value = serde_json::from_str(text(&e, "members"))?;
            if text(actor, "role") != "admin"
                && !array(&members).iter().any(|m| m["user_id"] == actor["id"])
            {
                continue;
            }
            let result = if e["settlement_id"].is_null() {
                if names.is_none() {
                    names = Some(Self::names(&mut db).await?);
                }
                Self::expense_calculation_with_names(&e, names.as_ref().unwrap())?
            } else {
                let s = snap.as_str().ok_or_else(|| Error::new(404, "记录不存在"))?;
                let mut result: Value = serde_json::from_str(s)?;
                for key in ["status", "settlement_id", "version"] {
                    result["expense"][key] = e[key].clone();
                }
                result
            };
            items.push(Self::redact(result, actor));
        }
        if eid.is_some() {
            items
                .into_iter()
                .next()
                .ok_or_else(|| Error::new(404, "费用不存在"))
        } else {
            Ok(json!({"expenses":items}))
        }
    }
    pub async fn orders(&self, actor: &Value, scope: &str) -> Result<Value> {
        let (where_, args) = match scope {
            "all" => {
                admin(actor)?;
                ("1=1", vec![])
            }
            "receivable" => ("o.creditor_id=?", vec![actor["id"].clone()]),
            _ => ("o.payer_id=?", vec![actor["id"].clone()]),
        };
        let mut db = self.store.conn().await?;
        let sql = format!(
            "SELECT o.*,c.start,c.end,e.incurred_on,s.drift,CASE WHEN o.expense_id IS NULL THEN 'account_cycle' ELSE 'fixed_expense' END AS source_type FROM orders o LEFT JOIN cycles c ON c.id=o.cycle_id LEFT JOIN expenses e ON e.id=o.expense_id JOIN settlements s ON s.id=o.settlement_id WHERE {where_} ORDER BY o.id DESC"
        );
        Ok(json!({"orders":all(&mut db,&sql,&args).await?}))
    }
    pub async fn detail(&self, actor: &Value, oid: i64) -> Result<Value> {
        let mut db = self.store.read().await?;
        let o = one(&mut db, "SELECT * FROM orders WHERE id=?", &[json!(oid)]).await?;
        if text(actor, "role") != "admin"
            && actor["id"] != o["payer_id"]
            && actor["id"] != o["creditor_id"]
        {
            return Err(Error::new(404, "订单不存在"));
        }
        let s = one(
            &mut db,
            "SELECT * FROM settlements WHERE id=?",
            &[o["settlement_id"].clone()],
        )
        .await?;
        let snapshot = self
            .present_calculation(
                Self::redact(serde_json::from_str(text(&s, "snapshot"))?, actor),
                true,
            )
            .await;
        Ok(json!({"order":o,"snapshot":snapshot,"drift":flag(&s,"drift")}))
    }
    pub async fn netting_payments(
        &self,
        actor: &Value,
        scope: &str,
        pid: Option<i64>,
    ) -> Result<Value> {
        if scope == "all" {
            admin(actor)?;
        }
        let mut db = self.store.read().await?;
        let rows = if let Some(pid) = pid {
            let p = one(
                &mut db,
                "SELECT p.*,n.payment_id AS has_note,n.note,n.reference FROM netting_payments p LEFT JOIN rust_payment_notes n ON n.payment_id=p.id WHERE p.id=?",
                &[json!(pid)],
            )
            .await?;
            authorize(actor, int(&p, "user_a"), int(&p, "user_b"))?;
            vec![p]
        } else if scope == "all" {
            all(
                &mut db,
                "SELECT p.*,n.payment_id AS has_note,n.note,n.reference FROM netting_payments p LEFT JOIN rust_payment_notes n ON n.payment_id=p.id ORDER BY p.id DESC",
                &[],
            )
            .await?
        } else {
            all(
                &mut db,
                "SELECT p.*,n.payment_id AS has_note,n.note,n.reference FROM netting_payments p LEFT JOIN rust_payment_notes n ON n.payment_id=p.id WHERE p.user_a=? OR p.user_b=? ORDER BY p.id DESC",
                &[actor["id"].clone(), actor["id"].clone()],
            )
            .await?
        };
        let mut items = Vec::with_capacity(rows.len());
        for p in rows {
            let mut s: Value = serde_json::from_str(text(&p, "snapshot"))?;
            if !p["has_note"].is_null() {
                s = merge(s, json!({"note":p["note"],"reference":p["reference"]}));
            }
            if pid.is_none() {
                s = without(s, &["orders"]);
            }
            items.push(merge(
                s,
                json!({"id":p["id"],"actor_id":p["actor_id"],"created_at":p["created_at"]}),
            ));
        }
        Ok(if pid.is_some() {
            items.remove(0)
        } else {
            json!({"payments":items})
        })
    }
    pub async fn history(&self, actor: &Value) -> Result<Value> {
        admin(actor)?;
        let (state, _) = self.inventory.snapshot_for_read().await;
        let mut db = self.store.read().await?;
        let names = Self::names(&mut db).await?;
        let (coverage_from, coverage_gaps) = Self::coverage_meta(&mut db).await?;
        let mut cycles = Vec::new();
        let mut vendor_cache = BTreeMap::new();
        let now = time::now();
        for mut c in all(
            &mut db,
            "SELECT c.*,a.deleted AS account_deleted,s.drift,vp.version AS vendor_period_version,vp.name AS vendor_period_name,vp.bill_end AS vendor_period_bill_end,vp.end AS vendor_period_end \
             FROM cycles c \
             JOIN accounts a ON a.id=c.account_id \
             LEFT JOIN settlements s ON s.id=c.settlement_id \
             LEFT JOIN vendor_periods vp ON vp.id=c.vendor_period_id \
             WHERE c.status!='cancelled' ORDER BY c.id DESC",
            &[],
        )
        .await?
        {
            let vp_bill_end = c
                .as_object_mut()
                .and_then(|o| o.remove("vendor_period_bill_end"))
                .unwrap_or(Value::Null);
            let vp_end_val = c
                .as_object_mut()
                .and_then(|o| o.remove("vendor_period_end"))
                .unwrap_or(Value::Null);
            if c["status"] == "open"
                && let Some(pid) = c["vendor_period_id"].as_i64()
            {
                c["bill_end"] = vp_bill_end.clone();
                let vp_end = vp_bill_end.as_str().or(vp_end_val.as_str());
                let fixed_end = vp_end.is_some();
                let end = vp_end.unwrap_or(&now);
                if let std::collections::btree_map::Entry::Vacant(entry) = vendor_cache.entry(pid) {
                    entry.insert(
                        self.overview_vendor_calculation(
                            &mut db,
                            pid,
                            end,
                            fixed_end,
                            &coverage_from,
                            &coverage_gaps,
                            names.clone(),
                        )
                        .await?,
                    );
                }
                let calc = array(&vendor_cache[&pid]["calculations"])
                    .iter()
                    .find(|r| r["cycle"]["id"] == c["id"])
                    .ok_or_else(Error::unavailable)?;
                c["cost_fen"] = calc["cycle"]["cost_fen"].clone();
                c["allocation_pending"] = calc["allocation_pending"].clone();
            }
            c["creditor_name"] = json!(Self::name_from(&names, int(&c, "creditor_id")));
            cycles.push(c);
        }
        drop(db);
        {
            let inv = self.inventory.state.read().await;
            for c in &mut cycles {
                if c["status"] == "open"
                    && let Some(account) = inv.rows.get(&int(c, "account_id"))
                {
                    c["name"] = account["name"].clone();
                    if c.get("account_deleted").is_some() || flag(account, "deleted") {
                        c["account_deleted"] = json!(i64::from(flag(account, "deleted")));
                    }
                }
            }
        }
        Ok(json!({"cycles":cycles,"account_revision":state["revision"]}))
    }
    pub async fn cycle_detail(&self, actor: &Value, cid: i64) -> Result<Value> {
        let mut db = self.store.read().await?;
        let c = one(&mut db, "SELECT * FROM cycles WHERE id=?", &[json!(cid)]).await?;
        let result = if !c["settlement_id"].is_null() {
            let s = one(
                &mut db,
                "SELECT * FROM settlements WHERE id=?",
                &[c["settlement_id"].clone()],
            )
            .await?;
            let mut r: Value = serde_json::from_str(text(&s, "snapshot"))?;
            r["drift"] = json!(flag(&s, "drift"));
            r
        } else {
            self.fresh(&mut db).await?;
            let now = time::now();
            let authoritative_end = if let Some(pid) = c["vendor_period_id"].as_i64() {
                let vp = one(
                    &mut db,
                    "SELECT bill_end,end FROM vendor_periods WHERE id=?",
                    &[json!(pid)],
                )
                .await?;
                vp["bill_end"]
                    .as_str()
                    .or(vp["end"].as_str())
                    .map(str::to_owned)
            } else {
                c["bill_end"]
                    .as_str()
                    .or(c["end"].as_str())
                    .map(str::to_owned)
            };
            let end = authoritative_end.as_deref().unwrap_or(&now);
            let gap = Self::coverage_error(&mut db, &c, end).await?;
            Self::check_coverage_gap(&c, gap.as_deref())?;
            let source = upstream::source_state(&mut db, int(&c, "account_id")).await?;
            let mut r = if source.is_some()
                && c["cost_source"] == "manual"
                && c["manual_basis_id"].is_null()
                && c["vendor_period_id"].is_null()
            {
                // The overview keeps these in full, with the same grace.
                let names = Self::names(&mut db).await?;
                let root_version = store::revision(&mut db, int(&c, "account_id")).await?;
                self.overview_calculation_with_names(
                    &mut db,
                    &c,
                    end,
                    authoritative_end.is_some(),
                    root_version,
                    gap.is_some(),
                    &names,
                    source.as_ref(),
                )
                .await?
            } else {
                self.preview_calculation(&mut db, &c, end).await?
            };
            Self::apply_coverage_gap(&c, &mut r, gap, false);
            r
        };
        Ok(self
            .present_calculation(Self::redact(result, actor), !c["settlement_id"].is_null())
            .await)
    }
    pub async fn inbox(&self, actor: &Value) -> Result<Value> {
        let mut db = self.store.conn().await?;
        let items = all(
            &mut db,
            "SELECT * FROM notifications WHERE user_id=? ORDER BY id DESC LIMIT 100",
            &[actor["id"].clone()],
        )
        .await?;
        let unread = if items.len() < 100 {
            json!(items.iter().filter(|n| int(n, "read") == 0).count() as i64)
        } else {
            one(
                &mut db,
                "SELECT count(*) AS count FROM notifications WHERE user_id=? AND read=0",
                &[actor["id"].clone()],
            )
            .await?["count"]
                .clone()
        };
        Ok(json!({"items":items,"unread":unread}))
    }
}
