use super::*;
use crate::{
    billing::{self, BillRow, MatchedUsage, RequestDetail, UsageRow},
    json::{BILL_DETAIL_KEYS, Sorted, array, digest_typed, dumps_typed, flag, merge, without},
    manual_billing::ManualIncluded,
    money::{Decimal, allocate},
    store::exec,
};

const MEMBER_BILL_STRIP_KEYS: &[&str] = &[
    "matched",
    "unmatched",
    "outside",
    "weights",
    "local_unmatched",
    "manual_weights",
    "manual_basis",
];

#[derive(serde::Deserialize)]
struct VendorPreviewPrepared {
    period: Value,
    result: Value,
    rows: Vec<BillRow>,
    versions: Value,
}

#[derive(serde::Deserialize)]
struct VendorPreviewConfirm {
    period: Value,
    result: Value,
    rows: Box<serde_json::value::RawValue>,
}

fn sum_weights(weights: &BTreeMap<i64, Decimal>) -> Decimal {
    let mut n = Decimal::zero();
    for v in weights.values() {
        n.add(v);
    }
    n
}

/// R5 has two independent largest-remainder boundaries: account ID, then user ID.
/// With M>0, M_a + U*M_a/M has exactly the same ratios as M_a. Keeping M_a
/// avoids rounding the rational intermediate weights or changing independent bills.
fn vendor_allocations_from_maps(
    cost: i64,
    creditor: i64,
    members: &[Value],
    local: &BTreeMap<i64, BTreeMap<i64, Decimal>>,
    upstream: &BTreeMap<i64, BTreeMap<i64, Decimal>>,
    has_manual: bool,
) -> Result<Value> {
    let mut upstream_total = Decimal::zero();
    for w in upstream.values() {
        upstream_total.add(&sum_weights(w));
    }
    let from_local = !has_manual && !upstream_total.positive();
    let source = if from_local { local } else { upstream };
    let weights = members
        .iter()
        .map(|c| {
            let id = int(c, "account_id");
            (id, source.get(&id).map_or_else(Decimal::zero, sum_weights))
        })
        .collect::<BTreeMap<_, _>>();
    let positive = weights.values().any(Decimal::positive);
    let account_shares = if positive {
        allocate(cost, &weights, -1, 60)?
    } else {
        json!([])
    };
    let share_by_account: BTreeMap<i64, i64> = array(&account_shares)
        .iter()
        .map(|a| (int(a, "user_id"), int(a, "amount_fen")))
        .collect();
    let mut accounts = Vec::with_capacity(members.len());
    for c in members {
        let aid = int(c, "account_id");
        let amount = share_by_account.get(&aid).copied().unwrap_or(0);
        let own = if has_manual {
            source.get(&aid)
        } else {
            source.get(&aid).or_else(|| local.get(&aid))
        };
        let has_own = own.is_some_and(|w| w.values().any(Decimal::positive));
        let allocations = if positive && has_own {
            allocate(amount, own.unwrap(), creditor, 60)?
        } else {
            json!([])
        };
        accounts.push(json!({
            "account_id": aid,
            "cycle_id": c["id"],
            "name": c["current_name"].as_str().unwrap_or(text(c, "name")),
            "amount_fen": if positive { json!(amount) } else { Value::Null },
            "weight": weights[&aid].to_string(),
            "total_consumption": local.get(&aid).map_or_else(Decimal::zero, sum_weights).to_string(),
            "allocations": allocations,
        }));
    }
    Ok(
        json!({"accounts":accounts,"basis":if has_manual{"manual_supplement"}else if from_local{"local_consumption"}else{"matched_upstream"},"can_confirm":positive}),
    )
}

fn vendor_allocations_compact(
    cost: i64,
    creditor: i64,
    members: &[Value],
    usage: &[UsageRow],
    matched: &[MatchedUsage],
    manual_included: Option<&[ManualIncluded]>,
) -> Result<Value> {
    let mut local = BTreeMap::<i64, BTreeMap<i64, Decimal>>::new();
    for u in usage {
        local
            .entry(u.root_id)
            .or_default()
            .entry(u.user_id)
            .or_insert_with(Decimal::zero)
            .add_str(&u.amount)?;
    }
    let mut upstream = BTreeMap::<i64, BTreeMap<i64, Decimal>>::new();
    for r in matched {
        upstream
            .entry(r.root_id)
            .or_default()
            .entry(r.user_id)
            .or_insert_with(Decimal::zero)
            .add(&r.amount);
    }
    if let Some(manual_rows) = manual_included {
        for (root_id, user_id, amount) in manual_rows {
            upstream
                .entry(*root_id)
                .or_default()
                .entry(*user_id)
                .or_insert_with(Decimal::zero)
                .add(amount);
        }
    }
    vendor_allocations_from_maps(
        cost,
        creditor,
        members,
        &local,
        &upstream,
        manual_included.is_some(),
    )
}

impl Service {
    pub(super) async fn manual_config(db: &mut Db, entity: &Value) -> Result<Option<Value>> {
        if entity["manual_basis_id"].is_null() {
            return Ok(None);
        }
        let row = one(
            db,
            "SELECT config FROM manual_bill_bases WHERE id=?",
            &[entity["manual_basis_id"].clone()],
        )
        .await?;
        Ok(Some(serde_json::from_str(text(&row, "config"))?))
    }

    pub(super) async fn save_manual_basis(
        db: &mut Db,
        actor: &Value,
        period: i64,
        result: &Value,
    ) -> Result<Value> {
        if result["manual_basis"].is_null() {
            return Ok(Value::Null);
        }
        let compact = without(result.clone(), BILL_DETAIL_KEYS);
        let id = store::exec(
            db,
            "INSERT INTO manual_bill_bases(cycle_id,vendor_period_id,config,result,created_by,created_at) VALUES(NULL,?,?,?,?,?)",
            &[
                json!(period),
                json!(dumps(&result["manual_basis"])),
                json!(dumps(&compact)),
                actor["id"].clone(),
                json!(time::now()),
            ],
        )
        .await?
        .last_insert_rowid();
        audit(
            db,
            actor,
            "confirm_manual_basis",
            json!(id),
            &json!({
                "cycle_id": null,
                "vendor_period_id": period,
                "basis": result["manual_basis"],
                "amount": result["manual_summary"]["amount"],
                "digest": result["digest"],
            }),
        )
        .await?;
        Ok(json!(id))
    }

    pub(super) async fn vendor_calculation_with_names(
        &self,
        db: &mut Db,
        pid: i64,
        end: &str,
        for_settlement: bool,
        names: Arc<BTreeMap<i64, String>>,
    ) -> Result<Value> {
        self.vendor_calculation_basis(db, pid, end, None, for_settlement, None, names, false)
            .await
    }

    /// Lightweight digest-only recalculation for sync drift checks (no names, no allocations).
    pub(super) async fn vendor_period_digest(
        &self,
        db: &mut Db,
        pid: i64,
        end: &str,
    ) -> Result<String> {
        let period = one(db, "SELECT * FROM vendor_periods WHERE id=?", &[json!(pid)]).await?;
        let manual = Self::manual_config(db, &period).await?;
        let members = Self::vendor_members(db, pid).await?;
        let (coverage_from, coverage_gaps) = Self::coverage_meta(db).await?;
        let permit = self
            .cpu
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::unavailable())?;
        let stored_rows_json = if !period["bill_import_id"].is_null() {
            Some(
                sqlx::query_scalar::<_, String>(
                    "SELECT rows FROM vendor_bill_imports WHERE id=? AND vendor_period_id=?",
                )
                .bind(int(&period, "bill_import_id"))
                .bind(pid)
                .fetch_optional(&mut *db)
                .await?
                .ok_or_else(|| Error::new(404, "记录不存在"))?,
            )
        } else {
            None
        };
        let need_details = stored_rows_json.is_some() || manual.is_some();
        let (usage, details, gaps) = Self::load_vendor_usage(
            db,
            &members,
            end,
            need_details,
            &coverage_from,
            &coverage_gaps,
        )
        .await?;
        let end = end.to_owned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let rows = stored_rows_json
                .as_deref()
                .map(serde_json::from_str::<Vec<BillRow>>)
                .transpose()?;
            drop(stored_rows_json);
            let resolved_digest = if let Some(config) = &manual {
                let (r, _, _) = crate::manual_billing::reconcile_compact(
                    rows.as_deref().unwrap_or(&[]),
                    &usage,
                    &details,
                    text(&period, "start"),
                    &end,
                    "proportional",
                    config,
                    &members.iter().map(|c| int(c, "account_id")).collect::<Vec<_>>(),
                    false,
                )?;
                Some(r["digest"].clone())
            } else if let Some(r) = rows.as_ref() {
                let (r, _) = billing::reconcile_compact(
                    r,
                    &usage,
                    &details,
                    text(&period, "start"),
                    &end,
                    "proportional",
                    false,
                )?;
                Some(r["digest"].clone())
            } else {
                None
            };
            drop(details);
            drop(rows);
            let rules = if manual.is_some() {
                "vendor-r5-manual-v1"
            } else {
                "vendor-r5-v1"
            };
            let usage_version = digest_typed(&usage);
            drop(usage);
            Ok(digest(&json!({
                "rules_version": rules,
                "period_id": pid,
                "members": members.iter().map(|c| json!([c["id"], c["account_id"]])).collect::<Vec<_>>(),
                "cost_fen": period["cost_fen"],
                "creditor_id": period["creditor_id"],
                "start": period["start"],
                "end": end,
                "usage_version": usage_version,
                "coverage": gaps,
                "bill": resolved_digest,
            })))
        })
        .await
        .map_err(|_| Error::unavailable())?
    }

    fn hydrate_cached_vendor(
        mut cached: Value,
        period: &Value,
        members: &[Value],
        end: &str,
        names: &BTreeMap<i64, String>,
    ) -> Value {
        if let Some(calcs) = cached["calculations"].as_array_mut() {
            for (calc, member) in calcs.iter_mut().zip(members.iter()) {
                calc["end"] = json!(end);
                if let Some(vp) = calc.get_mut("vendor_period").and_then(Value::as_object_mut) {
                    vp.insert("end".to_owned(), json!(end));
                }
                if let Some(cycle) = calc.get_mut("cycle").and_then(Value::as_object_mut) {
                    cycle.insert("bill_end".to_owned(), period["bill_end"].clone());
                    cycle.insert("current_name".to_owned(), member["current_name"].clone());
                    cycle.insert(
                        "account_deleted".to_owned(),
                        member["account_deleted"].clone(),
                    );
                }
                Self::apply_names(&mut calc["allocations"], names);
            }
        }
        cached
    }

    /// Streaming + cached calculation for `/overview`, `/bootstrap`, and `/history`.
    /// Preserves exact per-record accumulation (no 60-digit intermediate rounding)
    /// and two-level (account -> user) largest-remainder allocation.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn overview_vendor_calculation(
        &self,
        db: &mut Db,
        pid: i64,
        end: &str,
        fixed_end: bool,
        coverage_from: &Value,
        coverage_gaps: &Value,
        names: Arc<BTreeMap<i64, String>>,
    ) -> Result<Value> {
        let period = one(db, "SELECT * FROM vendor_periods WHERE id=?", &[json!(pid)]).await?;
        let members = Self::vendor_members(db, pid).await?;
        let root_ids: Vec<i64> = members.iter().map(|c| int(c, "account_id")).collect();
        let root_revisions = if root_ids.is_empty() {
            BTreeMap::new()
        } else {
            store::all(
                db,
                "SELECT root_id,version FROM rust_root_versions WHERE root_id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&root_ids))],
            )
            .await?
            .into_iter()
            .map(|r| (int(&r, "root_id"), int(&r, "version")))
            .collect::<BTreeMap<_, _>>()
        };
        let mut gaps_key = Vec::new();
        let mut gaps = Vec::new();
        let mut member_key = Vec::with_capacity(members.len());
        for c in &members {
            let aid = int(c, "account_id");
            member_key.push((
                int(c, "id"),
                int(c, "version"),
                root_revisions.get(&aid).copied().unwrap_or(0),
            ));
            if let Some(gap) = Self::coverage_error_from(coverage_from, coverage_gaps, c, end) {
                gaps_key.push((aid, gap.clone()));
                gaps.push(json!({"account_id": c["account_id"], "warning": gap}));
            }
        }
        let cache_key = VendorCacheKey {
            period_version: int(&period, "version"),
            cost_fen: int(&period, "cost_fen"),
            creditor_id: int(&period, "creditor_id"),
            start: text(&period, "start").to_owned(),
            start_confirmed: flag(&period, "start_confirmed"),
            bill_import_id: int(&period, "bill_import_id"),
            manual_basis_id: int(&period, "manual_basis_id"),
            bill_end: period["bill_end"].as_str().map(str::to_owned),
            bill_digest: period["bill_digest"].as_str().map(str::to_owned),
            bill_difference_confirmed: flag(&period, "bill_difference_confirmed"),
            members: member_key,
            gaps: gaps_key,
        };
        let guard = loop {
            match OverviewCalcCache::begin_vendor(
                &self.overview_cache,
                pid,
                &cache_key,
                end,
                fixed_end,
            ) {
                OverviewCacheLookup::Hit(cached) => {
                    return Ok(Self::hydrate_cached_vendor(
                        cached, &period, &members, end, &names,
                    ));
                }
                OverviewCacheLookup::Wait(rx) => {
                    if let Some(cached) = wait_inflight(rx, fixed_end, end).await? {
                        return Ok(Self::hydrate_cached_vendor(
                            cached, &period, &members, end, &names,
                        ));
                    }
                }
                OverviewCacheLookup::Compute(guard) => break guard,
            }
        };
        let computed: Result<(Option<String>, Option<String>, Value)> = async {
            let (prev_usage_at, next_usage_at) = if fixed_end || root_ids.is_empty() {
                (None, None)
            } else {
                sqlx::query_as::<_, (Option<String>, Option<String>)>(
                    "SELECT max(prev_at), min(next_at) FROM (\
                        SELECT (SELECT created_at FROM usage WHERE root_id=j.value AND created_at<? ORDER BY created_at DESC LIMIT 1) AS prev_at, \
                               (SELECT created_at FROM usage WHERE root_id=j.value AND created_at>=? ORDER BY created_at LIMIT 1) AS next_at \
                        FROM json_each(?) j\
                     )",
                )
                .bind(end)
                .bind(end)
                .bind(dumps_typed(&root_ids))
                .fetch_one(&mut *db)
                .await?
            };
            let result = if !period["bill_import_id"].is_null()
                || !period["manual_basis_id"].is_null()
            {
                let mut full = self
                    .vendor_calculation_basis(db, pid, end, None, false, None, names, false)
                    .await?;
                json!({
                    "period": full["period"].take(),
                    "calculations": full["calculations"].take(),
                })
            } else {
                let permit = self
                    .cpu
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| Error::unavailable())?;
                let (local, own_counts) =
                    Self::stream_vendor_local_weights(db, &members, &root_ids, end).await?;
                let end_owned = end.to_owned();
                let names_clone = names.clone();
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    Self::finish_unbilled_vendor_overview(
                        pid,
                        period,
                        members,
                        local,
                        own_counts,
                        gaps,
                        end_owned,
                        &names_clone,
                    )
                })
                .await
                .map_err(|_| Error::unavailable())??
            };
            Ok((prev_usage_at, next_usage_at, result))
        }
        .await;
        match computed {
            Ok((prev_usage_at, next_usage_at, result)) => {
                guard.complete_vendor(
                    pid,
                    cache_key,
                    fixed_end,
                    end.to_owned(),
                    prev_usage_at,
                    next_usage_at,
                    result.clone(),
                );
                Ok(result)
            }
            Err(err) => {
                guard.fail(&err);
                Err(err)
            }
        }
    }

    async fn stream_vendor_local_weights(
        db: &mut Db,
        members: &[Value],
        root_ids: &[i64],
        end: &str,
    ) -> Result<(BTreeMap<i64, BTreeMap<i64, Decimal>>, BTreeMap<i64, usize>)> {
        use futures_util::TryStreamExt;
        use sqlx::Row;
        let mut local = BTreeMap::<i64, BTreeMap<i64, Decimal>>::new();
        let mut own_counts = BTreeMap::<i64, usize>::new();
        let uniform_start = members.first().and_then(|first| {
            let s = text(first, "start");
            (members.len() > 1 && members.iter().all(|c| text(c, "start") == s)).then_some(s)
        });
        if let Some(shared_start) = uniform_start {
            let roots_json = dumps_typed(root_ids);
            let mut stream = sqlx::query(
                "SELECT root_id,user_id,amount FROM usage WHERE root_id IN (SELECT value FROM json_each(?)) AND created_at>=? AND created_at<?",
            )
            .bind(&roots_json)
            .bind(shared_start)
            .bind(end)
            .fetch(&mut *db);
            while let Some(r) = stream.try_next().await? {
                let root_id: i64 = r.try_get(0)?;
                let user_id: i64 = r.try_get(1)?;
                let amount: &str = r.try_get(2)?;
                local
                    .entry(root_id)
                    .or_default()
                    .entry(user_id)
                    .or_insert_with(Decimal::zero)
                    .add_str(amount)?;
                *own_counts.entry(root_id).or_default() += 1;
            }
        } else {
            for c in members {
                let aid = int(c, "account_id");
                let mut stream = sqlx::query(
                    "SELECT user_id,amount FROM usage WHERE root_id=? AND created_at>=? AND created_at<?",
                )
                .bind(aid)
                .bind(text(c, "start"))
                .bind(end)
                .fetch(&mut *db);
                while let Some(r) = stream.try_next().await? {
                    let user_id: i64 = r.try_get(0)?;
                    let amount: &str = r.try_get(1)?;
                    local
                        .entry(aid)
                        .or_default()
                        .entry(user_id)
                        .or_insert_with(Decimal::zero)
                        .add_str(amount)?;
                    *own_counts.entry(aid).or_default() += 1;
                }
            }
        }
        Ok((local, own_counts))
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_unbilled_vendor_overview(
        pid: i64,
        period: Value,
        members: Vec<Value>,
        local: BTreeMap<i64, BTreeMap<i64, Decimal>>,
        own_counts: BTreeMap<i64, usize>,
        gaps: Vec<Value>,
        end: String,
        names: &BTreeMap<i64, String>,
    ) -> Result<Value> {
        let empty_upstream = BTreeMap::new();
        let split = vendor_allocations_from_maps(
            int(&period, "cost_fen"),
            int(&period, "creditor_id"),
            &members,
            &local,
            &empty_upstream,
            false,
        )?;
        let start_ok = flag(&period, "start_confirmed");
        let valid = start_ok && gaps.is_empty() && flag(&split, "can_confirm");
        let group = json!({
            "id": pid,
            "vendor_id": period["vendor_id"],
            "name": period["name"],
            "version": period["version"],
            "cost_fen": period["cost_fen"],
            "creditor_id": period["creditor_id"],
            "start": period["start"],
            "end": end,
            "bill_end": period["bill_end"],
            "start_confirmed": start_ok,
            "member_ids": members.iter().map(|c| c["id"].clone()).collect::<Vec<_>>(),
            "basis": split["basis"],
            "bill_import_id": period["bill_import_id"],
            "pending_bill": !valid,
            "manual_basis_id": period["manual_basis_id"],
        });
        let split_accounts = array(&split["accounts"]);
        let mut calculations = Vec::with_capacity(members.len());
        for (c, a) in members.iter().zip(split_accounts.iter()) {
            let aid = int(c, "account_id");
            let record_count = own_counts.get(&aid).copied().unwrap_or(0);
            let mut cycle = c.clone();
            cycle["bill_end"] = period["bill_end"].clone();
            cycle["cost_fen"] = if valid {
                a["amount_fen"].clone()
            } else {
                Value::Null
            };
            let mut allocations = if valid {
                a["allocations"].clone()
            } else {
                json!([])
            };
            Self::apply_names(&mut allocations, names);
            let mut calc = merge(
                json!({
                    "cycle": cycle,
                    "end": end,
                    "vendor_period": group,
                    "total_consumption": a["total_consumption"],
                    "allocations": allocations,
                    "record_count": record_count,
                    "can_settle": valid && start_ok,
                    "allocation_pending": !valid,
                    "data_quality": if gaps.is_empty() { "complete" } else { "incomplete" },
                    "coverage_warnings": gaps,
                }),
                super::cycles::start_meta(c),
            );
            if !valid {
                calc["cost_warning"] = if !start_ok {
                    json!("请先确认账号组起点")
                } else if !gaps.is_empty() {
                    gaps[0]["warning"].clone()
                } else {
                    json!("当前窗口暂无正金额本地消费，请先产生消费或导入账单")
                };
            }
            calculations.push(calc);
        }
        Ok(json!({
            "period": period,
            "calculations": calculations,
        }))
    }

    async fn load_vendor_usage(
        db: &mut Db,
        members: &[Value],
        end: &str,
        need_details: bool,
        coverage_from: &Value,
        coverage_gaps: &Value,
    ) -> Result<(Vec<UsageRow>, BTreeMap<i64, RequestDetail>, Vec<Value>)> {
        let root_ids: Vec<i64> = members.iter().map(|c| int(c, "account_id")).collect();
        let mut usage = Vec::new();
        let mut details = BTreeMap::<i64, RequestDetail>::new();
        let mut gaps = Vec::new();
        let uniform_start = members.first().and_then(|first| {
            let s = text(first, "start");
            (members.len() > 1 && members.iter().all(|c| text(c, "start") == s)).then_some(s)
        });
        if let Some(shared_start) = uniform_start {
            use futures_util::TryStreamExt;
            use sqlx::Row;
            let roots_json = dumps_typed(&root_ids);
            {
                let mut stream = sqlx::query(
                    "SELECT account_id,amount,created_at,id,root_id,user_id FROM usage WHERE root_id IN (SELECT value FROM json_each(?)) AND created_at>=? AND created_at<?",
                )
                .bind(&roots_json)
                .bind(shared_start)
                .bind(end)
                .fetch(&mut *db);
                while let Some(r) = stream.try_next().await? {
                    usage.push(UsageRow {
                        account_id: r.try_get(0)?,
                        amount: r.try_get(1)?,
                        created_at: r.try_get(2)?,
                        id: r.try_get(3)?,
                        root_id: r.try_get(4)?,
                        user_id: r.try_get(5)?,
                    });
                }
            }
            if need_details {
                let mut stream = sqlx::query(
                    "SELECT d.usage_id,d.payload FROM usage_details d JOIN usage u ON u.id=d.usage_id WHERE u.root_id IN (SELECT value FROM json_each(?)) AND u.created_at>=? AND u.created_at<?",
                )
                .bind(&roots_json)
                .bind(shared_start)
                .bind(end)
                .fetch(&mut *db);
                while let Some(r) = stream.try_next().await? {
                    details.insert(
                        r.try_get(0)?,
                        serde_json::from_str(r.try_get::<&str, _>(1)?)?,
                    );
                }
            }
            for c in members {
                if let Some(gap) = Self::coverage_error_from(coverage_from, coverage_gaps, c, end) {
                    gaps.push(json!({"account_id": c["account_id"], "warning": gap}));
                }
            }
        } else {
            for c in members {
                usage.extend(Self::usage(db, c, end).await?);
                if need_details {
                    details.extend(Self::details(db, c, end).await?);
                }
                if let Some(gap) = Self::coverage_error_from(coverage_from, coverage_gaps, c, end) {
                    gaps.push(json!({"account_id": c["account_id"], "warning": gap}));
                }
            }
        }
        usage.sort_unstable_by_key(|u| u.id);
        Ok((usage, details, gaps))
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    async fn load_vendor_basis_inputs(
        &self,
        db: &mut Db,
        pid: i64,
        end: &str,
        rows: Option<Arc<Vec<BillRow>>>,
        manual_override: Option<Value>,
    ) -> Result<(
        tokio::sync::OwnedSemaphorePermit,
        Value,
        Option<Value>,
        Option<Value>,
        Option<Arc<Vec<BillRow>>>,
        Option<String>,
        Vec<Value>,
        Vec<UsageRow>,
        BTreeMap<i64, RequestDetail>,
        Vec<Value>,
        Vec<Value>,
    )> {
        let period = one(db, "SELECT * FROM vendor_periods WHERE id=?", &[json!(pid)]).await?;
        let manual = if rows.is_none() {
            Self::manual_config(db, &period).await?
        } else {
            manual_override
        };
        let members = Self::vendor_members(db, pid).await?;
        let (coverage_from, coverage_gaps) = Self::coverage_meta(db).await?;
        let root_ids = members
            .iter()
            .map(|c| int(c, "account_id"))
            .collect::<Vec<_>>();
        let root_revisions = if root_ids.is_empty() {
            BTreeMap::new()
        } else {
            store::all(
                db,
                "SELECT root_id,version FROM rust_root_versions WHERE root_id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&root_ids))],
            )
            .await?
            .into_iter()
            .map(|r| (int(&r, "root_id"), int(&r, "version")))
            .collect::<BTreeMap<_, _>>()
        };
        let versions = members
            .iter()
            .map(|c| {
                let aid = int(c, "account_id");
                json!({
                    "cycle_id": c["id"],
                    "version": c["version"],
                    "account_id": c["account_id"],
                    "usage_version": root_revisions.get(&aid).copied().unwrap_or(0),
                })
            })
            .collect::<Vec<_>>();
        let permit = self
            .cpu
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::unavailable())?;
        let (file_hash, stored_rows_json) = if rows.is_none() && !period["bill_import_id"].is_null()
        {
            let (hash, raw_rows) = sqlx::query_as::<_, (String, String)>(
                "SELECT file_hash,rows FROM vendor_bill_imports WHERE id=? AND vendor_period_id=?",
            )
            .bind(int(&period, "bill_import_id"))
            .bind(pid)
            .fetch_optional(&mut *db)
            .await?
            .ok_or_else(|| Error::new(404, "记录不存在"))?;
            (Some(Value::String(hash)), Some(raw_rows))
        } else {
            (None, None)
        };
        let need_details = rows.is_some() || stored_rows_json.is_some() || manual.is_some();
        let (usage, details, gaps) = Self::load_vendor_usage(
            db,
            &members,
            end,
            need_details,
            &coverage_from,
            &coverage_gaps,
        )
        .await?;
        Ok((
            permit,
            period,
            manual,
            file_hash,
            rows,
            stored_rows_json,
            members,
            usage,
            details,
            versions,
            gaps,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn vendor_calculation_basis(
        &self,
        db: &mut Db,
        pid: i64,
        end: &str,
        rows: Option<Arc<Vec<BillRow>>>,
        for_settlement: bool,
        manual_override: Option<Value>,
        names: Arc<BTreeMap<i64, String>>,
        include_detail_rows: bool,
    ) -> Result<Value> {
        let (
            permit,
            period,
            manual,
            file_hash,
            rows,
            stored_rows_json,
            members,
            usage,
            details,
            versions,
            gaps,
        ) = self
            .load_vendor_basis_inputs(db, pid, end, rows, manual_override)
            .await?;
        Self::run_vendor_calculation_cpu(
            permit,
            pid,
            period,
            manual,
            file_hash,
            rows,
            stored_rows_json,
            members,
            usage,
            details,
            versions,
            gaps,
            end.to_owned(),
            for_settlement,
            names,
            include_detail_rows,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_vendor_calculation_cpu(
        permit: tokio::sync::OwnedSemaphorePermit,
        pid: i64,
        period: Value,
        manual: Option<Value>,
        file_hash: Option<Value>,
        rows: Option<Arc<Vec<BillRow>>>,
        stored_rows_json: Option<String>,
        members: Vec<Value>,
        usage: Vec<UsageRow>,
        details: BTreeMap<i64, RequestDetail>,
        versions: Vec<Value>,
        gaps: Vec<Value>,
        end: String,
        for_settlement: bool,
        names: Arc<BTreeMap<i64, String>>,
        include_detail_rows: bool,
    ) -> Result<Value> {
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let parsed_rows = stored_rows_json
                .as_deref()
                .map(serde_json::from_str::<Vec<BillRow>>)
                .transpose()?;
            drop(stored_rows_json);
            let effective_rows = rows.as_deref().or(parsed_rows.as_ref());
            let (resolved, matched_usages, manual_included) = if let Some(config) = &manual {
                let (r, m, inc) = crate::manual_billing::reconcile_compact(
                    effective_rows.map_or(&[][..], Vec::as_slice),
                    &usage,
                    &details,
                    text(&period, "start"),
                    &end,
                    "proportional",
                    config,
                    &members.iter().map(|c| int(c, "account_id")).collect::<Vec<_>>(),
                    include_detail_rows,
                )?;
                (Some(r), m, Some(inc))
            } else if let Some(r) = effective_rows {
                let (r, m) = billing::reconcile_compact(
                    r,
                    &usage,
                    &details,
                    text(&period, "start"),
                    &end,
                    "proportional",
                    include_detail_rows,
                )?;
                (Some(r), m, None)
            } else {
                (None, Vec::new(), None)
            };
            drop(details);
            drop(rows);
            drop(parsed_rows);
            let mut split = vendor_allocations_compact(
                int(&period, "cost_fen"),
                int(&period, "creditor_id"),
                &members,
                &usage,
                &matched_usages,
                manual_included.as_deref(),
            )?;
            let mut own_counts = BTreeMap::<i64, usize>::new();
            for u in &usage {
                *own_counts.entry(u.root_id).or_default() += 1;
            }
            let usage_version = digest_typed(&usage);
            drop(usage);
            drop(matched_usages);
            drop(manual_included);
            if let Some(r) = &resolved {
                let manual_by_account: BTreeMap<i64, Value> =
                    array(&r["manual_summary"]["accounts"])
                        .iter()
                        .map(|s| (int(s, "account_id"), s["amount"].clone()))
                        .collect();
                for account in split["accounts"]
                    .as_array_mut()
                    .ok_or_else(Error::unavailable)?
                {
                    if let Some(amt) = manual_by_account.get(&int(account, "account_id")) {
                        account["manual_amount"] = amt.clone();
                    }
                }
            }
            let has_bill = resolved.is_some();
            let eligible =
                has_bill && flag(&split, "can_confirm") && (manual.is_none() || gaps.is_empty());
            let rules = if manual.is_some() {
                "vendor-r5-manual-v1"
            } else {
                "vendor-r5-v1"
            };
            let rules_digest = digest(&json!({
                "rules_version": rules,
                "period_id": pid,
                "members": members.iter().map(|c| json!([c["id"], c["account_id"]])).collect::<Vec<_>>(),
                "cost_fen": period["cost_fen"],
                "creditor_id": period["creditor_id"],
                "start": period["start"],
                "end": end,
                "usage_version": usage_version,
                "coverage": gaps,
                "bill": resolved.as_ref().map(|r| &r["digest"]),
            }));
            let cost_fen = int(&period, "cost_fen");
            let exact_cost = Decimal::parse(&format!("{}.{:02}", cost_fen / 100, cost_fen % 100))?;
            let bill_difference = resolved
                .as_ref()
                .filter(|r| !r["total"].is_null())
                .map(|r| Decimal::parse(text(r, "total")).map(|t| exact_cost.subtract(&t)))
                .transpose()?;
            let difference = bill_difference.as_ref().is_some_and(|d| !d.is_zero())
                || resolved
                    .as_ref()
                    .is_some_and(|r| int(r, "unmatched_count") > 0)
                || !gaps.is_empty();
            let start_ok = flag(&period, "start_confirmed");
            let valid = if has_bill
                || !period["bill_import_id"].is_null()
                || !period["manual_basis_id"].is_null()
            {
                eligible
                    && period["bill_end"] == end
                    && period["bill_digest"] == rules_digest
                    && (!difference || flag(&period, "bill_difference_confirmed"))
            } else {
                start_ok && gaps.is_empty() && flag(&split, "can_confirm")
            };
            let group = json!({
                "id": pid,
                "vendor_id": period["vendor_id"],
                "name": period["name"],
                "version": period["version"],
                "cost_fen": period["cost_fen"],
                "creditor_id": period["creditor_id"],
                "start": period["start"],
                "end": end,
                "bill_end": period["bill_end"],
                "start_confirmed": start_ok,
                "member_ids": members.iter().map(|c| c["id"].clone()).collect::<Vec<_>>(),
                "basis": split["basis"],
                "bill_import_id": period["bill_import_id"],
                "pending_bill": !valid,
                "manual_basis_id": period["manual_basis_id"],
            });
            // Strip large detail arrays ONCE before the member loop (avoids O(M*N) clones).
            let member_bill_base = resolved.as_ref().map(|r| {
                let mut stripped = serde_json::Map::new();
                if let Some(obj) = r.as_object() {
                    for (k, v) in obj {
                        if !MEMBER_BILL_STRIP_KEYS.contains(&k.as_str()) {
                            stripped.insert(k.clone(), v.clone());
                        }
                    }
                }
                Value::Object(stripped)
            });
            let settlement_bill_base = if for_settlement {
                resolved.as_ref().map(|r| {
                    let mut stripped = serde_json::Map::new();
                    if let Some(obj) = r.as_object() {
                        for (k, v) in obj {
                            if !BILL_DETAIL_KEYS.contains(&k.as_str()) {
                                stripped.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    Value::Object(stripped)
                })
            } else {
                None
            };
            let split_accounts = array(&split["accounts"]);
            let mut calculations = Vec::with_capacity(members.len());
            for (idx, (c, a)) in members.iter().zip(split_accounts.iter()).enumerate() {
                let aid = int(c, "account_id");
                let record_count = own_counts.get(&aid).copied().unwrap_or(0);
                let mut cycle = c.clone();
                cycle["bill_end"] = period["bill_end"].clone();
                cycle["cost_fen"] = if valid {
                    a["amount_fen"].clone()
                } else {
                    Value::Null
                };
                let mut allocations = if valid {
                    a["allocations"].clone()
                } else {
                    json!([])
                };
                Self::apply_names(&mut allocations, &names);
                let mut calc = merge(
                    json!({
                        "cycle": cycle,
                        "end": end,
                        "vendor_period": group,
                        "total_consumption": a["total_consumption"],
                        "allocations": allocations,
                        "record_count": record_count,
                        "digest": rules_digest,
                        "can_settle": valid && start_ok,
                        "allocation_pending": !valid,
                        "data_quality": if gaps.is_empty() {
                            "complete"
                        } else if has_bill {
                            "upstream_difference"
                        } else {
                            "incomplete"
                        },
                        "coverage_warnings": gaps,
                    }),
                    super::cycles::start_meta(c),
                );
                if !valid {
                    calc["cost_warning"] = if has_bill
                        || !period["bill_import_id"].is_null()
                        || !period["manual_basis_id"].is_null()
                    {
                        json!("请导入或重新确认本窗口的账号组账单")
                    } else if !start_ok {
                        json!("请先确认账号组起点")
                    } else if !gaps.is_empty() {
                        gaps[0]["warning"].clone()
                    } else {
                        json!("当前窗口暂无正金额本地消费，请先产生消费或导入账单")
                    };
                }
                if let Some(base) = &member_bill_base {
                    // Members share one import; snapshots retain its identity and the member split.
                    calc["bill"] = merge(
                        base.clone(),
                        json!({
                            "rules_version": rules,
                            "billable_cost_fen": if valid { a["amount_fen"].clone() } else { Value::Null },
                            "import_id": period["bill_import_id"],
                            "file_hash": file_hash.as_ref(),
                            "basis": split["basis"],
                            "group_cost_fen": period["cost_fen"],
                        }),
                    );
                }
                if for_settlement && idx == 0 {
                    calc["vendor_basis"] = json!({
                        "bill": settlement_bill_base,
                        "split": split,
                        "versions": versions,
                    });
                }
                calculations.push(calc);
            }
            for a in split["accounts"]
                .as_array_mut()
                .ok_or_else(Error::unavailable)?
            {
                Self::apply_names(&mut a["allocations"], &names);
            }
            let bill_total_fen = resolved.as_ref().map(|r| {
                if manual.is_some() {
                    r["upstream_total_fen"].clone()
                } else {
                    r["cost_fen"].clone()
                }
            });
            let result = merge(
                resolved.unwrap_or(json!({})),
                json!({
                    "vendor_period": group,
                    "version": period["version"],
                    "digest": rules_digest,
                    "rules_version": rules,
                    "cost_fen": period["cost_fen"],
                    "bill_total_fen": bill_total_fen,
                    "billable_cost_fen": period["cost_fen"],
                    "accounts": split["accounts"],
                    "basis": split["basis"],
                    "can_confirm": eligible,
                    "difference_required": difference,
                    "difference_amount": bill_difference.map(|d| d.to_string()),
                    "coverage_warnings": gaps,
                    "end": end,
                }),
            );
            Ok(json!({
                "result": result,
                "versions": versions,
                "period": period,
                "calculations": calculations,
            }))
        })
        .await
        .map_err(|_| Error::unavailable())?
    }
    async fn verify_vendor_prepared(db: &mut Db, p: &Value) -> Result<()> {
        let current = one(
            db,
            "SELECT * FROM vendor_periods WHERE id=?",
            &[p["period"]["id"].clone()],
        )
        .await?;
        if current["status"] != "open" || current["version"] != p["period"]["version"] {
            return Err(Error::conflict("账号组周期已变化，请重新预览"));
        }
        let members = Self::vendor_members(db, int(&current, "id")).await?;
        let versions = array(&p["versions"]);
        if members.len() != versions.len() {
            return Err(Error::conflict("成员已变化，请重新预览"));
        }
        let root_ids: Vec<i64> = versions.iter().map(|v| int(v, "account_id")).collect();
        let current_revs: BTreeMap<i64, i64> = if root_ids.is_empty() {
            BTreeMap::new()
        } else {
            store::all(
                db,
                "SELECT root_id,version FROM rust_root_versions WHERE root_id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&root_ids))],
            )
            .await?
            .into_iter()
            .map(|r| (int(&r, "root_id"), int(&r, "version")))
            .collect()
        };
        for v in versions {
            let aid = int(v, "account_id");
            if !members
                .iter()
                .any(|c| c["id"] == v["cycle_id"] && c["version"] == v["version"])
                || current_revs.get(&aid).copied().unwrap_or(0) != int(v, "usage_version")
            {
                return Err(Error::conflict("成员或消费记录已变化，请重新预览"));
            }
        }
        Ok(())
    }
    pub async fn vendor_bill_preview(
        &self,
        actor: &Value,
        pid: i64,
        data: &Value,
    ) -> Result<Value> {
        admin(actor)?;
        if data["allocation_mode"]
            .as_str()
            .is_some_and(|m| m != "proportional")
        {
            return Err(Error::invalid("账号组账单只支持比例分摊"));
        }
        let end = time::instant(text(data, "end"))?;
        let mut db = self.store.read().await?;
        let ids = Self::vendor_members(&mut db, pid)
            .await?
            .iter()
            .map(|c| c["id"].clone())
            .collect::<Vec<_>>();
        drop(db);
        self.sync_selection(&ids, &end, None).await?;
        let mut db = self.store.read().await?;
        self.fresh(&mut db).await?;
        let period = one(
            &mut db,
            "SELECT * FROM vendor_periods WHERE id=?",
            &[json!(pid)],
        )
        .await?;
        if period["version"] != data["version"] || period["status"] != "open" {
            return Err(Error::conflict("账号组周期已变化，请刷新"));
        }
        if end > time::now()
            || end.as_str() <= text(&period, "start")
            || period["end"].as_str().is_some_and(|e| e != end)
        {
            return Err(Error::invalid("账单截止时间无效"));
        }
        let manual = data
            .get("manual_basis")
            .map(crate::manual_billing::normalize)
            .transpose()?;
        let local_only = manual.as_ref().is_some_and(|m| m["source"] == "local_only");
        if local_only && (!text(data, "csv").is_empty() || !data["import_id"].is_null()) {
            return Err(Error::invalid("仅用本地记录时不能同时上传或沿用账单"));
        }
        let (rows, file_name, file_hash) = if local_only {
            (Vec::new(), Value::Null, Value::Null)
        } else if !data["import_id"].is_null() {
            let b = one(
                &mut db,
                "SELECT * FROM vendor_bill_imports WHERE id=? AND vendor_period_id=?",
                &[data["import_id"].clone(), json!(pid)],
            )
            .await?;
            (
                serde_json::from_str::<Vec<BillRow>>(text(&b, "rows"))?,
                b["file_name"].clone(),
                b["file_hash"].clone(),
            )
        } else {
            let csv = text(data, "csv").to_owned();
            let hash = json!(crate::json::hash(csv.as_bytes()));
            let filename = json!(billing::sanitize_file_name(text(data, "file_name")));
            let permit = self
                .cpu
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| Error::unavailable())?;
            let rows = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                billing::parse_csv_rows(&csv)
            })
            .await
            .map_err(|_| Error::unavailable())??;
            (rows, filename, hash)
        };
        let rows = Arc::new(rows);
        let names = Self::names(&mut db).await?;
        let (
            permit,
            period,
            manual,
            stored_file_hash,
            loaded_rows,
            stored_rows_json,
            members,
            usage,
            details,
            versions,
            gaps,
        ) = self
            .load_vendor_basis_inputs(&mut db, pid, &end, Some(rows.clone()), manual)
            .await?;
        db.commit().await?;
        let mut prepared = Self::run_vendor_calculation_cpu(
            permit,
            pid,
            period,
            manual,
            stored_file_hash,
            loaded_rows,
            stored_rows_json,
            members,
            usage,
            details,
            versions,
            gaps,
            end.clone(),
            false,
            names,
            true,
        )
        .await?;
        prepared["result"]["file_name"] = file_name;
        prepared["result"]["file_hash"] = file_hash;
        #[derive(serde::Serialize)]
        struct VendorPreviewPayload<'a> {
            period: Sorted<'a>,
            result: Sorted<'a>,
            rows: &'a [BillRow],
            versions: Sorted<'a>,
        }
        let payload = dumps_typed(&VendorPreviewPayload {
            period: Sorted(&prepared["period"]),
            result: Sorted(&prepared["result"]),
            rows: &rows,
            versions: Sorted(&prepared["versions"]),
        });
        drop(rows);
        let id = uuid::Uuid::new_v4().simple().to_string();
        let expires = time::after(600);
        let mut write = self.store.write().await?;
        Self::verify_vendor_prepared(&mut write, &prepared).await?;
        exec(
            &mut write,
            "DELETE FROM vendor_bill_previews WHERE expires_at<?",
            &[json!(time::now())],
        )
        .await?;
        exec(
            &mut write,
            "DELETE FROM vendor_bill_previews WHERE vendor_period_id=? AND actor_id=?",
            &[json!(pid), actor["id"].clone()],
        )
        .await?;
        exec(
            &mut write,
            "INSERT INTO vendor_bill_previews VALUES(?,?,?,?,?)",
            &[
                json!(id),
                actor["id"].clone(),
                json!(pid),
                Value::String(payload),
                json!(expires),
            ],
        )
        .await?;
        write.commit().await?;
        Ok(merge(
            prepared["result"].take(),
            json!({"id":id,"expires_at":expires}),
        ))
    }
    pub async fn prepare_vendor_bill(
        &self,
        actor: &Value,
        pid: i64,
        data: &Value,
    ) -> Result<Value> {
        admin(actor)?;
        let mut db = self.store.read().await?;
        let p = one(
            &mut db,
            "SELECT * FROM vendor_bill_previews WHERE id=? AND actor_id=? AND vendor_period_id=?",
            &[data["preview_id"].clone(), actor["id"].clone(), json!(pid)],
        )
        .await?;
        if text(&p, "expires_at") <= time::now().as_str() {
            return Err(Error::conflict("账单预览已过期"));
        }
        let parsed: VendorPreviewPrepared = serde_json::from_str(text(&p, "payload"))?;
        drop(p);
        let ids = array(&parsed.versions)
            .iter()
            .map(|v| v["cycle_id"].clone())
            .collect::<Vec<_>>();
        let end = text(&parsed.result, "end").to_owned();
        let manual_override = parsed.result.get("manual_basis").cloned();
        let check_meta = json!({"period": parsed.period, "versions": parsed.versions});
        drop(db);
        self.sync_selection(&ids, &end, None).await?;
        let mut db = self.store.read().await?;
        self.fresh(&mut db).await?;
        Self::verify_vendor_prepared(&mut db, &check_meta).await?;
        let names = Self::names(&mut db).await?;
        let (
            permit,
            period,
            manual,
            stored_file_hash,
            loaded_rows,
            stored_rows_json,
            members,
            usage,
            details,
            versions,
            gaps,
        ) = self
            .load_vendor_basis_inputs(
                &mut db,
                pid,
                &end,
                Some(Arc::new(parsed.rows)),
                manual_override,
            )
            .await?;
        drop(db);
        Self::run_vendor_calculation_cpu(
            permit,
            pid,
            period,
            manual,
            stored_file_hash,
            loaded_rows,
            stored_rows_json,
            members,
            usage,
            details,
            versions,
            gaps,
            end,
            false,
            names,
            false,
        )
        .await
    }
    pub async fn confirm_vendor_bill(
        &self,
        db: &mut Db,
        actor: &Value,
        pid: i64,
        data: &Value,
        prepared: Option<Value>,
    ) -> Result<Value> {
        admin(actor)?;
        self.fresh(db).await?;
        let saved = one(
            db,
            "SELECT * FROM vendor_bill_previews WHERE id=? AND actor_id=? AND vendor_period_id=?",
            &[data["preview_id"].clone(), actor["id"].clone(), json!(pid)],
        )
        .await?;
        if text(&saved, "expires_at") <= time::now().as_str() {
            return Err(Error::conflict("账单预览已过期"));
        }
        let p: VendorPreviewConfirm = serde_json::from_str(text(&saved, "payload"))?;
        let fresh = prepared.ok_or_else(Error::unavailable)?;
        Self::verify_vendor_prepared(db, &fresh).await?;
        if p.period["version"] != data["version"]
            || p.result["digest"] != fresh["result"]["digest"]
            || p.period["version"] != fresh["period"]["version"]
        {
            return Err(Error::conflict("账单依据已变化，请重新预览"));
        }
        let r = &fresh["result"];
        if !flag(r, "can_confirm") {
            return Err(Error::invalid("没有正金额匹配或本地消费依据，无法分摊"));
        }
        if !flag(&fresh["period"], "start_confirmed") {
            return Err(Error::conflict("请先确认账号组起点"));
        }
        let difference_confirmed = flag(r, "difference_required");
        let outside_confirmed = int(r, "outside_count") > 0;
        let local_only = r["manual_basis"]["source"] == "local_only";
        let b = if local_only {
            json!({"id":null})
        } else {
            exec(db,"INSERT INTO vendor_bill_imports(vendor_period_id,file_name,file_hash,rows,created_by,created_at) VALUES(?,?,?,?,?,?) ON CONFLICT(vendor_period_id,file_hash) DO NOTHING",&[json!(pid),p.result["file_name"].clone(),p.result["file_hash"].clone(),Value::String(p.rows.get().to_owned()),actor["id"].clone(),json!(time::now())]).await?;
            one(
                db,
                "SELECT id FROM vendor_bill_imports WHERE vendor_period_id=? AND file_hash=?",
                &[json!(pid), p.result["file_hash"].clone()],
            )
            .await?
        };
        let basis_id = Self::save_manual_basis(db, actor, pid, r).await?;
        exec(
            db,
            "UPDATE vendor_periods SET manual_basis_id=? WHERE id=?",
            &[basis_id, json!(pid)],
        )
        .await?;
        exec(db,"UPDATE vendor_periods SET bill_import_id=?,bill_end=?,bill_digest=?,bill_difference_confirmed=?,version=version+1 WHERE id=?",&[b["id"].clone(),r["end"].clone(),r["digest"].clone(),json!(i64::from(difference_confirmed)),json!(pid)]).await?;
        for a in array(&r["accounts"]) {
            exec(db,"UPDATE cycles SET cost_fen=?,bill_end=?,cost_source='vendor_bill',version=version+1 WHERE id=? AND vendor_period_id=?",&[a["amount_fen"].clone(),r["end"].clone(),a["cycle_id"].clone(),json!(pid)]).await?;
        }
        exec(
            db,
            "DELETE FROM vendor_bill_previews WHERE vendor_period_id=?",
            &[json!(pid)],
        )
        .await?;
        audit(db,actor,"confirm_vendor_bill",json!(pid),&json!({"import_id":b["id"],"file_hash":p.result["file_hash"],"digest":r["digest"],"cost_fen":r["cost_fen"],"bill_total_fen":r["bill_total_fen"],"basis":r["basis"],"accept_difference":difference_confirmed,"accept_outside":outside_confirmed})).await?;
        Ok(json!({"id":pid,"version":int(&fresh["period"],"version")+1,"import_id":b["id"]}))
    }
    pub async fn vendor_unmatched_csv(
        &self,
        actor: &Value,
        pid: i64,
        preview: &str,
    ) -> Result<Vec<u8>> {
        admin(actor)?;
        let mut db = self.store.read().await?;
        let p = one(
            &mut db,
            "SELECT * FROM vendor_bill_previews WHERE id=? AND actor_id=? AND vendor_period_id=?",
            &[json!(preview), actor["id"].clone(), json!(pid)],
        )
        .await?;
        if text(&p, "expires_at") <= time::now().as_str() {
            return Err(Error::conflict("账单预览已过期，请重新匹配"));
        }
        let p: Value = serde_json::from_str(text(&p, "payload"))?;
        Self::verify_vendor_prepared(&mut db, &p).await?;
        if !p["result"]["manual_basis"].is_null() {
            return super::operations::manual_basis_csv(&p["result"]);
        }
        super::operations::csv_bytes(
            &[
                "CSV 行号",
                "请求时间（UTC）",
                "模型",
                "请求标识",
                "上游扣费（元，原始精度）",
                "未匹配原因",
            ],
            super::operations::unmatched_and_outside(&p["result"]).map(|(r, outside)| {
                vec![
                    int(r, "row").to_string(),
                    text(r, "created_at").to_owned(),
                    text(r, "model").to_owned(),
                    text(r, "request_id").to_owned(),
                    text(r, "amount").to_owned(),
                    super::operations::unmatched_csv_reason(r, outside).to_owned(),
                ]
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(id: i64, root_id: i64, user_id: i64, amount: &str) -> UsageRow {
        UsageRow {
            account_id: root_id,
            amount: amount.to_owned(),
            created_at: format!("2025-01-{:02}T00:00:00.000000+00:00", id),
            id,
            root_id,
            user_id,
        }
    }

    fn member(id: i64, account_id: i64, name: &str) -> Value {
        json!({"id": id, "account_id": account_id, "current_name": name, "name": name})
    }

    fn amount(accounts: &Value, account_id: i64) -> i64 {
        accounts
            .as_array()
            .unwrap()
            .iter()
            .find(|account| account["account_id"] == account_id)
            .and_then(|account| account["amount_fen"].as_i64())
            .unwrap_or_else(|| panic!("account {account_id} has no allocated amount"))
    }

    fn allocation(accounts: &Value, account_id: i64, user_id: i64) -> i64 {
        accounts
            .as_array()
            .unwrap()
            .iter()
            .find(|account| account["account_id"] == account_id)
            .unwrap()["allocations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|share| share["user_id"] == user_id)
            .and_then(|share| share["amount_fen"].as_i64())
            .unwrap_or_else(|| panic!("account {account_id} has no user {user_id} allocation"))
    }

    #[test]
    fn vendor_allocations_use_account_then_user_largest_remainder() {
        let members = vec![member(20, 200, "B"), member(10, 100, "A")];
        let records = vec![
            usage(1, 100, 2, "1"),
            usage(2, 100, 3, "2"),
            usage(3, 200, 4, "1"),
            usage(4, 200, 5, "1"),
        ];
        let split = vendor_allocations_compact(101, 9, &members, &records, &[], None).unwrap();
        assert_eq!(split["basis"], "local_consumption");
        assert_eq!(amount(&split["accounts"], 100), 61);
        assert_eq!(amount(&split["accounts"], 200), 40);
        assert_eq!(allocation(&split["accounts"], 100, 2), 20);
        assert_eq!(allocation(&split["accounts"], 100, 3), 41);
        assert_eq!(allocation(&split["accounts"], 200, 4), 20);
        assert_eq!(allocation(&split["accounts"], 200, 5), 20);

        let reversed = vendor_allocations_compact(
            101,
            9,
            &[members[1].clone(), members[0].clone()],
            &[
                usage(4, 200, 5, "1"),
                usage(2, 100, 3, "2"),
                usage(3, 200, 4, "1"),
                usage(1, 100, 2, "1"),
            ],
            &[],
            None,
        )
        .unwrap();
        assert_eq!(reversed["basis"], "local_consumption");
        assert_eq!(amount(&reversed["accounts"], 100), 61);
        assert_eq!(amount(&reversed["accounts"], 200), 40);
        assert_eq!(allocation(&reversed["accounts"], 100, 2), 20);
        assert_eq!(allocation(&reversed["accounts"], 100, 3), 41);
    }

    #[test]
    fn vendor_allocations_use_matched_upstream_and_reject_zero_basis() {
        let members = vec![member(10, 100, "A"), member(20, 200, "B")];
        let records = vec![usage(1, 100, 3, "100"), usage(2, 200, 4, "100")];
        let matched = vec![
            MatchedUsage {
                usage_id: 1,
                root_id: 100,
                user_id: 3,
                amount: Decimal::parse("7").unwrap(),
            },
            MatchedUsage {
                usage_id: 2,
                root_id: 200,
                user_id: 4,
                amount: Decimal::parse("3").unwrap(),
            },
        ];
        let split = vendor_allocations_compact(100, 2, &members, &records, &matched, None).unwrap();
        assert_eq!(split["basis"], "matched_upstream");
        assert_eq!(amount(&split["accounts"], 100), 70);
        assert_eq!(amount(&split["accounts"], 200), 30);

        let zero = vendor_allocations_compact(
            100,
            2,
            &members,
            &[usage(1, 100, 3, "0"), usage(2, 200, 4, "0")],
            &[],
            None,
        )
        .unwrap();
        assert_eq!(zero["basis"], "local_consumption");
        assert_eq!(zero["can_confirm"], false);
        assert!(zero["accounts"].as_array().unwrap().iter().all(|a| {
            a["amount_fen"].is_null() && a["allocations"].as_array().unwrap().is_empty()
        }));
    }

    #[test]
    fn vendor_allocations_preserve_exact_accumulation_beyond_60_digits() {
        // Account 200 has 1e60 + 0.4 (62 significant digits), strictly greater than Account 100's 1e60.
        // Intermediate 60-digit rounding would round 1e60 + 0.4 back to 1e60, causing a tie that breaks
        // to lower account_id 100 (51/50) instead of giving the extra fen to account 200 (50/51).
        let huge = format!("1{}", "0".repeat(60));
        let extra = "0.4";
        let members = vec![member(10, 100, "A"), member(20, 200, "B")];
        let records = vec![
            usage(1, 100, 2, &huge),
            usage(2, 200, 3, &huge),
            usage(3, 200, 3, extra),
        ];
        let full = vendor_allocations_compact(101, 9, &members, &records, &[], None).unwrap();
        let mut local = BTreeMap::<i64, BTreeMap<i64, Decimal>>::new();
        for r in &records {
            local
                .entry(r.root_id)
                .or_default()
                .entry(r.user_id)
                .or_insert_with(Decimal::zero)
                .add_str(&r.amount)
                .unwrap();
        }
        let streaming =
            vendor_allocations_from_maps(101, 9, &members, &local, &BTreeMap::new(), false)
                .unwrap();
        assert_eq!(full, streaming);
        assert_eq!(amount(&streaming["accounts"], 100), 50);
        assert_eq!(amount(&streaming["accounts"], 200), 51);
        assert_eq!(streaming["accounts"][0]["total_consumption"], huge);
        assert_eq!(
            streaming["accounts"][1]["total_consumption"],
            format!("{huge}.4")
        );
    }
}
