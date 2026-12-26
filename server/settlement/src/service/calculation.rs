use super::*;
use crate::{
    billing::{self, BillRow, RequestDetail, UsageRow, bill_allocations},
    json::{BILL_DETAIL_KEYS, Sorted, array, digest_typed, dumps_typed, flag, merge, without},
    money::{Decimal, allocate},
    service::cycles::{estimate, start_meta},
    store::{all, exec},
    upstream::{self, Evaluation, Kind, VIEW_GRACE},
};
use num_bigint::BigInt;

fn shift_seconds(at: &str, seconds: i64) -> Result<String> {
    Ok(crate::time::format(
        crate::time::parse(at)? + crate::time::Duration::seconds(seconds),
    ))
}
fn multiplier(cost_fen: i64, consumption: Option<&str>) -> Option<String> {
    let total = Decimal::parse(consumption?).ok()?;
    if cost_fen < 0 || !total.positive() {
        return None;
    }
    if cost_fen == 0 {
        return Some("0.0000".into());
    }
    let scale = total.scale();
    let coeff = total.coeff_bigint();
    let (num, den) = if scale >= 0 {
        (
            BigInt::from(cost_fen) * 100u8 * BigInt::from(10u8).pow(scale as u32),
            coeff,
        )
    } else {
        (
            BigInt::from(cost_fen) * 100u8,
            coeff * BigInt::from(10u8).pow((-scale) as u32),
        )
    };
    if num < den {
        return Some("<0.0001".into());
    }
    let rounded = (&num * 2u8 + &den) / (&den * 2u8);
    let digits = rounded.to_string();
    let digits = format!("{digits:0>5}");
    let split = digits.len() - 4;
    Some(format!("{}.{}", &digits[..split], &digits[split..]))
}

#[derive(serde::Deserialize)]
struct BillPreviewPrepared {
    result: Value,
    rows: Vec<BillRow>,
}

#[derive(serde::Deserialize)]
struct BillPreviewConfirm {
    result: Value,
    rows: Box<serde_json::value::RawValue>,
}

/// Tool-call fees and the number of requests that carried them, by user.
type ToolSplit<'a> = (&'a BTreeMap<i64, Decimal>, &'a BTreeMap<i64, u64>);

impl Service {
    pub(super) fn display_meta(value: &Value, settled: bool) -> Value {
        let cost = value["bill"]["billable_cost_fen"]
            .as_i64()
            .unwrap_or_else(|| int(&value["cycle"], "cost_fen"));
        json!({
            "cost_multiplier": if flag(value, "allocation_pending") {
                None
            } else {
                multiplier(cost, value["total_consumption"].as_str())
            },
            "settled": settled,
        })
    }

    /// Decorate response copies only: display metadata never enters the ledger or its digests.
    pub(super) async fn present_calculation(&self, mut value: Value, settled: bool) -> Value {
        if value.get("cycle").is_none() {
            return value;
        }
        if !settled {
            self.present_cycle(&mut value["cycle"]).await;
        }
        value["display"] = Self::display_meta(&value, settled);
        value
    }

    pub(super) async fn present_cycle(&self, cycle: &mut Value) {
        if cycle["status"] == "open"
            && let Some(account) = self
                .inventory
                .state
                .read()
                .await
                .rows
                .get(&int(cycle, "account_id"))
        {
            cycle["name"] = account["name"].clone();
            if cycle.get("account_deleted").is_some() || flag(account, "deleted") {
                cycle["account_deleted"] = json!(i64::from(flag(account, "deleted")));
            }
        }
    }

    pub(super) async fn names(db: &mut Db) -> Result<Arc<BTreeMap<i64, String>>> {
        Ok(Arc::new(
            all(db, "SELECT id,name FROM users", &[])
                .await?
                .into_iter()
                .map(|u| (int(&u, "id"), text(&u, "name").to_owned()))
                .collect(),
        ))
    }
    pub(super) fn name_from(names: &BTreeMap<i64, String>, uid: i64) -> String {
        names
            .get(&uid)
            .cloned()
            .unwrap_or_else(|| format!("用户 #{uid}"))
    }
    pub(super) fn apply_names(shares: &mut Value, names: &BTreeMap<i64, String>) {
        if let Some(a) = shares.as_array_mut() {
            for s in a {
                let uid = int(s, "user_id");
                s["user_name"] = json!(Self::name_from(names, uid));
            }
        }
    }
    fn finish_consumption_allocations(
        weights: &BTreeMap<i64, Decimal>,
        c: &Value,
        names: &BTreeMap<i64, String>,
    ) -> Result<(Decimal, Value)> {
        let mut total = Decimal::zero();
        for weight in weights.values() {
            total.add(weight);
            total.round_in_place(60);
        }
        let mut shares = allocate(int(c, "cost_fen"), weights, int(c, "creditor_id"), 60)?;
        Self::apply_names(&mut shares, names);
        Ok((total, shares))
    }
    fn total_consumption_only<'a>(rows: impl Iterator<Item = (i64, &'a str)>) -> Result<Decimal> {
        let mut weights: BTreeMap<i64, Decimal> = BTreeMap::new();
        for (user_id, amount) in rows {
            let weight = weights.entry(user_id).or_insert_with(Decimal::zero);
            weight.add_str(amount)?;
            weight.round_in_place(60);
        }
        let mut total = Decimal::zero();
        for weight in weights.values() {
            total.add(weight);
            total.round_in_place(60);
        }
        Ok(total)
    }
    fn consumption_allocations<'a>(
        rows: impl Iterator<Item = (i64, &'a str)>,
        c: &Value,
        names: &BTreeMap<i64, String>,
    ) -> Result<(Decimal, Value)> {
        let mut weights: BTreeMap<i64, Decimal> = BTreeMap::new();
        for (user_id, amount) in rows {
            let weight = weights.entry(user_id).or_insert_with(Decimal::zero);
            weight.add_str(amount)?;
            weight.round_in_place(60);
        }
        Self::finish_consumption_allocations(&weights, c, names)
    }
    fn decorate_upstream(
        shares: &mut Value,
        matched: Option<&BTreeMap<i64, Decimal>>,
        estimated: Option<&BTreeMap<i64, Decimal>>,
        tools: Option<ToolSplit<'_>>,
        attributed: Option<&BTreeMap<i64, Decimal>>,
    ) {
        let amount = |map: Option<&BTreeMap<i64, Decimal>>, uid: i64| {
            map.map_or(Value::Null, |m| {
                json!(m.get(&uid).map_or_else(|| "0".to_owned(), upstream::plain))
            })
        };
        if let Some(items) = shares.as_array_mut() {
            for item in items {
                let uid = int(item, "user_id");
                item["upstream_amount"] = amount(matched, uid);
                item["estimated_amount"] = amount(estimated, uid);
                item["tool_amount"] = amount(tools.map(|t| t.0), uid);
                item["tool_count"] =
                    tools.map_or(Value::Null, |t| json!(t.1.get(&uid).copied().unwrap_or(0)));
                if attributed.is_some() {
                    item["attributed_amount"] = amount(attributed, uid);
                }
            }
        }
    }
    /// Add the users who owe nothing although they consumed locally or have an
    /// attributed deduction.
    fn list_remaining(shares: &mut Value, evaluation: &Evaluation, creditor: i64) -> Result<()> {
        let items = shares.as_array_mut().ok_or_else(Error::unavailable)?;
        let present: std::collections::BTreeSet<i64> =
            items.iter().map(|s| int(s, "user_id")).collect();
        for uid in Self::involved(evaluation, &evaluation.local) {
            if !present.contains(&uid) {
                items.push(json!({"user_id":uid,"consumption":Self::consumed(evaluation, uid),"amount_fen":0,"share":"0","self_covered":uid==creditor}));
            }
        }
        items.sort_by_key(|s| int(s, "user_id"));
        Ok(())
    }
    /// Users with a positive amount here or an attributed deduction.
    fn involved(
        evaluation: &Evaluation,
        amounts: &BTreeMap<i64, Decimal>,
    ) -> std::collections::BTreeSet<i64> {
        amounts
            .iter()
            .chain(evaluation.attributed.iter().flatten())
            .filter(|(_, v)| v.positive())
            .map(|(uid, _)| *uid)
            .collect()
    }
    fn consumed(evaluation: &Evaluation, uid: i64) -> String {
        evaluation
            .local
            .get(&uid)
            .map_or_else(|| "0".to_owned(), Decimal::to_string)
    }
    /// Split the cost by upstream-weighted consumption while reporting local consumption.
    fn upstream_allocations(
        c: &Value,
        evaluation: &Evaluation,
        weights: &BTreeMap<i64, Decimal>,
        names: &BTreeMap<i64, String>,
    ) -> Result<Value> {
        let creditor = int(c, "creditor_id");
        let mut shares = allocate(int(c, "cost_fen"), weights, creditor, 60)?;
        for item in shares.as_array_mut().ok_or_else(Error::unavailable)? {
            let uid = int(item, "user_id");
            item["consumption"] = json!(Self::consumed(evaluation, uid));
        }
        Self::list_remaining(&mut shares, evaluation, creditor)?;
        Self::decorate_upstream(
            &mut shares,
            Some(&evaluation.matched),
            Some(&evaluation.estimated),
            Some((&evaluation.tools, &evaluation.tool_counts)),
            evaluation.attributed.as_ref(),
        );
        Self::apply_names(&mut shares, names);
        Ok(shares)
    }
    /// Rows for a split that cannot be computed yet: everyone with local consumption
    /// or upstream deductions is listed, with the share left pending.
    fn pending_allocations(
        c: &Value,
        evaluation: &Evaluation,
        names: &BTreeMap<i64, String>,
    ) -> Value {
        let creditor = int(c, "creditor_id");
        let mut users = Self::involved(evaluation, &evaluation.local);
        users.extend(Self::involved(evaluation, &evaluation.matched));
        let mut shares = Value::Array(
            users
                .into_iter()
                .map(|uid| {
                    let mut share = json!({
                        "user_id": uid,
                        "consumption": Self::consumed(evaluation, uid),
                        "amount_fen": null,
                        "share": null,
                        "pending": true,
                        "self_covered": uid == creditor,
                        "upstream_amount": evaluation.matched.get(&uid).map_or_else(|| "0".to_owned(), upstream::plain),
                        "estimated_amount": null,
                        "tool_amount": evaluation.tools.get(&uid).map_or_else(|| "0".to_owned(), upstream::plain),
                        "tool_count": evaluation.tool_counts.get(&uid).copied().unwrap_or(0),
                    });
                    if let Some(attributed) = &evaluation.attributed {
                        share["attributed_amount"] =
                            json!(attributed.get(&uid).map_or_else(|| "0".to_owned(), upstream::plain));
                    }
                    share
                })
                .collect(),
        );
        Self::apply_names(&mut shares, names);
        shares
    }
    pub(super) fn check_coverage_gap(c: &Value, gap: Option<&str>) -> Result<()> {
        if let Some(gap) = gap
            && !estimate(text(c, "start_mode"))
            && c["cost_source"] != "upstream_bill"
            && c["cost_kind"] != "estimated"
            && c["vendor_period_id"].is_null()
        {
            return Err(Error::conflict(gap));
        }
        Ok(())
    }
    pub(super) fn apply_coverage_gap(
        c: &Value,
        calc: &mut Value,
        gap: Option<String>,
        check_unconfirmed: bool,
    ) {
        if let Some(gap) = gap {
            if c["cost_source"] != "upstream_bill" && c["vendor_period_id"].is_null() {
                calc["data_quality"] = json!("incomplete");
                calc["can_settle"] = json!(false);
                calc["start_warning"] = json!(gap);
            }
        } else if check_unconfirmed && !flag(calc, "start_confirmed") {
            calc["data_quality"] = json!("estimated");
            calc["can_settle"] = json!(false);
            calc["start_warning"] = json!("周期起点未确认");
        }
    }
    fn hydrate_cached_cycle(mut cached: Value, end: &str, names: &BTreeMap<i64, String>) -> Value {
        if cached.get("end").is_some() {
            cached["end"] = json!(end);
        }
        Self::apply_names(&mut cached["allocations"], names);
        cached
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn overview_calculation_with_names(
        &self,
        db: &mut Db,
        c: &Value,
        end: &str,
        fixed_end: bool,
        root_version: i64,
        has_gap: bool,
        names: &Arc<BTreeMap<i64, String>>,
        source: Option<&upstream::SourceState>,
    ) -> Result<Value> {
        let upstream_meta = if c["manual_basis_id"].is_null()
            && c["vendor_period_id"].is_null()
            && c["cost_source"] == "manual"
        {
            source.cloned()
        } else {
            None
        };
        let mut result = self
            .overview_calculation_cached(
                db,
                c,
                end,
                fixed_end,
                root_version,
                has_gap,
                names,
                upstream_meta.as_ref(),
            )
            .await?;
        if upstream_meta.is_some() {
            self.upstream_health_with(db, &mut result, upstream_meta.as_ref(), c, end, VIEW_GRACE)
                .await?;
        }
        Ok(result)
    }
    #[allow(clippy::too_many_arguments)]
    async fn overview_calculation_cached(
        &self,
        db: &mut Db,
        c: &Value,
        end: &str,
        fixed_end: bool,
        root_version: i64,
        has_gap: bool,
        names: &Arc<BTreeMap<i64, String>>,
        upstream_meta: Option<&upstream::SourceState>,
    ) -> Result<Value> {
        let cid = int(c, "id");
        let cache_key = CycleCacheKey {
            cycle_version: int(c, "version"),
            root_version,
            cost_fen: int(c, "cost_fen"),
            creditor_id: int(c, "creditor_id"),
            start: text(c, "start").to_owned(),
            cost_source: text(c, "cost_source").to_owned(),
            cost_kind: text(c, "cost_kind").to_owned(),
            start_confirmed: c
                .get("start_confirmed")
                .map(|_| flag(c, "start_confirmed"))
                .unwrap_or(true),
            bill_import_id: int(c, "bill_import_id"),
            manual_basis_id: int(c, "manual_basis_id"),
            bill_end: c["bill_end"].as_str().map(str::to_owned),
            bill_digest: c["bill_digest"].as_str().map(str::to_owned),
            bill_allocation_mode: c["bill_allocation_mode"]
                .as_str()
                .unwrap_or("proportional")
                .to_owned(),
            bill_difference_confirmed: flag(c, "bill_difference_confirmed"),
            has_gap,
            upstream_basis: text(c, "upstream_basis").to_owned(),
            upstream: upstream_meta.map(|m| {
                (
                    m.kind.as_str(),
                    m.source_version,
                    m.state.as_ref().map_or(-1, |s| s.version),
                )
            }),
        };
        let guard = loop {
            match OverviewCalcCache::begin_cycle(
                &self.overview_cache,
                cid,
                &cache_key,
                end,
                fixed_end,
            ) {
                OverviewCacheLookup::Hit(cached) => {
                    return Ok(Self::hydrate_cached_cycle(cached, end, names));
                }
                OverviewCacheLookup::Wait(rx) => {
                    if let Some(cached) = wait_inflight(rx, fixed_end, end).await? {
                        return Ok(Self::hydrate_cached_cycle(cached, end, names));
                    }
                }
                OverviewCacheLookup::Compute(guard) => break guard,
            }
        };
        let computed: Result<(Option<String>, Option<String>, Value)> = async {
            let (prev_usage_at, next_usage_at) = if fixed_end {
                (None, None)
            } else {
                sqlx::query_as::<_, (Option<String>, Option<String>)>(
                    "SELECT (SELECT created_at FROM usage WHERE root_id=? AND created_at<? ORDER BY created_at DESC LIMIT 1), \
                            (SELECT created_at FROM usage WHERE root_id=? AND created_at>=? ORDER BY created_at LIMIT 1)",
                )
                .bind(int(c, "account_id"))
                .bind(end)
                .bind(int(c, "account_id"))
                .bind(end)
                .fetch_one(&mut *db)
                .await?
            };
            let result = if !c["manual_basis_id"].is_null()
                || !c["vendor_period_id"].is_null()
                || (c["cost_source"] == "upstream_bill" && int(c, "bill_import_id") != 0)
            {
                self.calculate_with_names(db, c, end, names.clone()).await?
            } else if upstream_meta.is_some() {
                self.calculate_inner(db, c, end, names.clone()).await?
            } else {
                let permit = self
                    .cpu
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| Error::unavailable())?;
                // Stream (user_id, amount) directly into per-user Decimal weights without
                // materializing a multi-megabyte Vec<(i64, String)> per open cycle.
                use futures_util::TryStreamExt;
                use sqlx::Row;
                let mut weights: BTreeMap<i64, Decimal> = BTreeMap::new();
                let mut record_count = 0_usize;
                let mut high_precision = false;
                {
                    let mut stream = sqlx::query(
                        "SELECT user_id,amount FROM usage WHERE root_id=? AND created_at>=? AND created_at<?",
                    )
                    .bind(int(c, "account_id"))
                    .bind(text(c, "start"))
                    .bind(end)
                    .fetch(&mut *db);
                    while let Some(row) = stream.try_next().await? {
                        let user_id: i64 = row.try_get(0)?;
                        let amount: &str = row.try_get(1)?;
                        let weight = weights.entry(user_id).or_insert_with(Decimal::zero);
                        weight.add_str(amount)?;
                        if weight.bit_len() > 180 {
                            high_precision = true;
                        }
                        weight.round_in_place(60);
                        record_count += 1;
                    }
                }
                if high_precision {
                    weights.clear();
                    record_count = 0;
                    let mut stream = sqlx::query(
                        "SELECT user_id,amount FROM usage WHERE root_id=? AND created_at>=? AND created_at<? ORDER BY id",
                    )
                    .bind(int(c, "account_id"))
                    .bind(text(c, "start"))
                    .bind(end)
                    .fetch(&mut *db);
                    while let Some(row) = stream.try_next().await? {
                        let user_id: i64 = row.try_get(0)?;
                        let amount: &str = row.try_get(1)?;
                        let weight = weights.entry(user_id).or_insert_with(Decimal::zero);
                        weight.add_str(amount)?;
                        weight.round_in_place(60);
                        record_count += 1;
                    }
                }
                let c = c.clone();
                let names = names.clone();
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    let (total, shares) = Self::finish_consumption_allocations(&weights, &c, &names)?;
                    let confirmed = c
                        .get("start_confirmed")
                        .map(|_| flag(&c, "start_confirmed"))
                        .unwrap_or(true);
                    let mut result = json!({"total_consumption":total.to_string(),"allocations":shares,"record_count":record_count,"can_settle":confirmed});
                    if c.get("cost_kind").is_some_and(|kind| kind != "exact") {
                        result["can_settle"] = json!(false);
                        result["cost_warning"] = json!("请先确认准确成本或导入上游账单");
                    }
                    Ok::<_, Error>(result)
                })
                .await
                .map_err(|_| Error::unavailable())??
            };
            Ok((prev_usage_at, next_usage_at, result))
        }
        .await;
        match computed {
            Ok((prev_usage_at, next_usage_at, result)) => {
                guard.complete_cycle(
                    cid,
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
    pub(super) async fn usage(db: &mut Db, c: &Value, end: &str) -> Result<Vec<UsageRow>> {
        Self::usage_between(db, int(c, "account_id"), text(c, "start"), end).await
    }
    async fn usage_between(db: &mut Db, root: i64, from: &str, to: &str) -> Result<Vec<UsageRow>> {
        use futures_util::TryStreamExt;
        use sqlx::Row;
        let mut stream = sqlx::query("SELECT account_id,amount,created_at,id,root_id,user_id FROM usage WHERE root_id=? AND created_at>=? AND created_at<? ORDER BY id")
            .bind(root).bind(from).bind(to).fetch(db);
        let mut rows = Vec::new();
        while let Some(r) = stream.try_next().await? {
            rows.push(UsageRow {
                account_id: r.try_get(0)?,
                amount: r.try_get(1)?,
                created_at: r.try_get(2)?,
                id: r.try_get(3)?,
                root_id: r.try_get(4)?,
                user_id: r.try_get(5)?,
            });
        }
        Ok(rows)
    }
    pub(super) async fn details(
        db: &mut Db,
        c: &Value,
        end: &str,
    ) -> Result<BTreeMap<i64, RequestDetail>> {
        let mut details = BTreeMap::new();
        Self::details_between(
            db,
            int(c, "account_id"),
            text(c, "start"),
            end,
            &mut details,
        )
        .await?;
        Ok(details)
    }
    async fn details_between(
        db: &mut Db,
        root: i64,
        from: &str,
        to: &str,
        details: &mut BTreeMap<i64, RequestDetail>,
    ) -> Result<()> {
        use futures_util::TryStreamExt;
        use sqlx::Row;
        let mut stream = sqlx::query("SELECT d.usage_id,d.payload FROM usage_details d JOIN usage u ON u.id=d.usage_id WHERE u.root_id=? AND u.created_at>=? AND u.created_at<?")
            .bind(root).bind(from).bind(to).fetch(db);
        while let Some(r) = stream.try_next().await? {
            details.insert(
                r.try_get(0)?,
                serde_json::from_str(r.try_get::<&str, _>(1)?)?,
            );
        }
        Ok(())
    }
    pub(super) async fn cycle_digest(&self, db: &mut Db, c: &Value, end: &str) -> Result<String> {
        let permit = self
            .cpu
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::unavailable())?;
        let rows = Self::usage(db, c, end).await?;
        let bill = if c["cost_source"] == "upstream_bill" && int(c, "bill_import_id") != 0 {
            Some(
                one(
                    db,
                    "SELECT rows,file_hash FROM bill_imports WHERE id=? AND cycle_id=?",
                    &[c["bill_import_id"].clone(), c["id"].clone()],
                )
                .await?,
            )
        } else {
            None
        };
        let manual = Self::manual_config(db, c).await?;
        let details = if bill.is_some() || manual.is_some() {
            Self::details(db, c, end).await?
        } else {
            BTreeMap::new()
        };
        let c = c.clone();
        let end = end.to_owned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let row_digest = digest_typed(&rows);
            if bill.is_some() || manual.is_some() {
                let mut bill = bill.unwrap_or(json!({"rows":"[]"}));
                let raw_rows = bill
                    .as_object_mut()
                    .and_then(|o| o.remove("rows"))
                    .and_then(|v| match v {
                        Value::String(s) => Some(s),
                        _ => None,
                    })
                    .unwrap_or_else(|| "[]".to_owned());
                let bill_rows: Vec<BillRow> = serde_json::from_str(&raw_rows)?;
                drop(raw_rows);
                let mode = c["bill_allocation_mode"].as_str().unwrap_or("proportional");
                let resolved = if let Some(config) = &manual {
                    crate::manual_billing::reconcile_compact(
                        &bill_rows,
                        &rows,
                        &details,
                        text(&c, "start"),
                        &end,
                        mode,
                        config,
                        &[int(&c, "account_id")],
                        false,
                    )?
                    .0
                } else {
                    billing::reconcile_summary(
                        &bill_rows,
                        &rows,
                        &details,
                        text(&c, "start"),
                        &end,
                        mode,
                        false,
                    )?
                };
                drop(details);
                drop(bill_rows);
                drop(rows);
                Ok(digest(&json!([
                    row_digest,
                    resolved["digest"],
                    bill["file_hash"]
                ])))
            } else {
                Ok(row_digest)
            }
        })
        .await
        .map_err(|_| Error::unavailable())?
    }
    /// Read-only views: tolerate a short fetch lag before calling the feed stale.
    pub async fn preview_calculation(&self, db: &mut Db, c: &Value, end: &str) -> Result<Value> {
        let names = Self::names(db).await?;
        let mut result = self.calculate_inner(db, c, end, names).await?;
        self.upstream_health(db, &mut result, c, end, VIEW_GRACE)
            .await?;
        Ok(result)
    }
    pub(super) async fn calculate_with_names(
        &self,
        db: &mut Db,
        c: &Value,
        end: &str,
        names: Arc<BTreeMap<i64, String>>,
    ) -> Result<Value> {
        let mut result = self.calculate_inner(db, c, end, names).await?;
        self.upstream_health(db, &mut result, c, end, 0).await?;
        Ok(result)
    }
    async fn calculate_inner(
        &self,
        db: &mut Db,
        c: &Value,
        end: &str,
        names: Arc<BTreeMap<i64, String>>,
    ) -> Result<Value> {
        if let Some(pid) = c["vendor_period_id"].as_i64() {
            let group = self
                .vendor_calculation_with_names(db, pid, end, false, names)
                .await?;
            return array(&group["calculations"])
                .iter()
                .find(|v| v["cycle"]["id"] == c["id"])
                .cloned()
                .ok_or_else(Error::unavailable);
        }
        let permit = self
            .cpu
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::unavailable())?;
        let rows = Self::usage(db, c, end).await?;
        let gap = Self::coverage_error(db, c, end).await?;
        let bill = if c["cost_source"] == "upstream_bill" && int(c, "bill_import_id") != 0 {
            Some(
                one(
                    db,
                    "SELECT id,file_name,file_hash,rows FROM bill_imports WHERE id=? AND cycle_id=?",
                    &[c["bill_import_id"].clone(), c["id"].clone()],
                )
                .await?,
            )
        } else {
            None
        };
        let manual = Self::manual_config(db, c).await?;
        let upstream_meta = if bill.is_none() && manual.is_none() && c["cost_source"] == "manual" {
            upstream::source_state(db, int(c, "account_id")).await?
        } else {
            None
        };
        let upstream_context = match &upstream_meta {
            Some(meta) if c["upstream_basis"] != "local" => Some(
                upstream::load_context(
                    db,
                    int(c, "account_id"),
                    meta.clone(),
                    text(c, "start"),
                    end,
                )
                .await?,
            ),
            _ => None,
        };
        let new_api = upstream_context
            .as_ref()
            .is_some_and(|u| u.meta.kind == Kind::NewApi);
        let mut details = if bill.is_some() || manual.is_some() || new_api {
            Self::details(db, c, end).await?
        } else {
            BTreeMap::new()
        };
        // Local records just outside the cycle compete for the widened upstream
        // window, and those before it tell whose conversations continue.
        let mut boundary = Vec::new();
        if new_api {
            let root = int(c, "account_id");
            for (from, to) in [
                (
                    shift_seconds(text(c, "start"), -upstream::CLUE_SPAN)?,
                    text(c, "start").to_owned(),
                ),
                (end.to_owned(), shift_seconds(end, upstream::PAIR_SLACK)?),
            ] {
                boundary.extend(Self::usage_between(db, root, &from, &to).await?);
                Self::details_between(db, root, &from, &to, &mut details).await?;
            }
        }
        let c = c.clone();
        let end = end.to_owned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let has_override = bill.is_some() || manual.is_some();
            let (total, shares) = if has_override {
                (
                    Self::total_consumption_only(
                        rows.iter().map(|r| (r.user_id, r.amount.as_str())),
                    )?,
                    Value::Array(Vec::new()),
                )
            } else {
                Self::consumption_allocations(
                    rows.iter().map(|r| (r.user_id, r.amount.as_str())),
                    &c,
                    &names,
                )?
            };
            let row_digest = digest_typed(&rows);
            let confirmed = c
                .get("start_confirmed")
                .map(|_| flag(&c, "start_confirmed"))
                .unwrap_or(true);
            let mut result = merge(
                json!({
                    "cycle": c,
                    "end": end,
                    "total_consumption": total.to_string(),
                    "allocations": shares,
                    "digest": row_digest,
                    "record_count": rows.len(),
                    "data_quality": if confirmed { "complete" } else { "estimated" },
                    "can_settle": confirmed,
                }),
                start_meta(&c),
            );
            if c.get("cost_kind").is_some_and(|k| k != "exact") {
                result["can_settle"] = json!(false);
                result["cost_warning"] = json!("请先确认准确成本或导入上游账单");
            }
            if let Some(context) = &upstream_context {
                let evaluation = upstream::evaluate(
                    context,
                    &rows,
                    &boundary,
                    &details,
                    text(&c, "start"),
                    &end,
                )?;
                if let Some(weights) = &evaluation.weights {
                    result["allocations"] =
                        Self::upstream_allocations(&c, &evaluation, weights, &names)?;
                } else if evaluation.blocked {
                    result["allocations"] = Self::pending_allocations(&c, &evaluation, &names);
                } else {
                    if evaluation.attributed.is_some() {
                        Self::list_remaining(
                            &mut result["allocations"],
                            &evaluation,
                            int(&c, "creditor_id"),
                        )?;
                        Self::apply_names(&mut result["allocations"], &names);
                    }
                    Self::decorate_upstream(
                        &mut result["allocations"],
                        Some(&evaluation.matched),
                        Some(&BTreeMap::new()),
                        Some((&evaluation.tools, &evaluation.tool_counts)),
                        evaluation.attributed.as_ref(),
                    );
                }
                if evaluation.blocked {
                    result["can_settle"] = json!(false);
                    if result["cost_warning"].is_null() {
                        result["cost_warning"] = json!(
                            "已匹配的本地消费为 0，无法按上游实扣估算未匹配记录，请改按本地消费比例分摊"
                        );
                    }
                }
                result["upstream"] = evaluation.upstream;
            } else if let Some(meta) = &upstream_meta {
                Self::decorate_upstream(&mut result["allocations"], None, None, None, None);
                result["upstream"] = upstream::local_basis(meta);
            }
            if has_override {
                let mut bill = bill.unwrap_or(json!({"rows":"[]"}));
                let raw_rows = bill
                    .as_object_mut()
                    .and_then(|o| o.remove("rows"))
                    .and_then(|v| match v {
                        Value::String(s) => Some(s),
                        _ => None,
                    })
                    .unwrap_or_else(|| "[]".to_owned());
                let bill_rows: Vec<BillRow> = serde_json::from_str(&raw_rows)?;
                drop(raw_rows);
                let mode = c["bill_allocation_mode"].as_str().unwrap_or("proportional");
                let resolved = if let Some(config) = &manual {
                    crate::manual_billing::reconcile_compact(
                        &bill_rows,
                        &rows,
                        &details,
                        text(&c, "start"),
                        &end,
                        mode,
                        config,
                        &[int(&c, "account_id")],
                        false,
                    )?
                    .0
                } else {
                    billing::reconcile_summary(
                        &bill_rows,
                        &rows,
                        &details,
                        text(&c, "start"),
                        &end,
                        mode,
                        false,
                    )?
                };
                drop(details);
                drop(bill_rows);
                drop(rows);
                let mut allocations = bill_allocations(&resolved, int(&c, "creditor_id"))?;
                Self::apply_names(&mut allocations, &names);
                result["allocations"] = allocations;
                result["digest"] = json!(digest(&json!([
                    row_digest,
                    resolved["digest"],
                    bill["file_hash"]
                ])));
                let valid = c["bill_end"] == end
                    && c["bill_digest"] == resolved["digest"]
                    && c["cost_fen"] == resolved["cost_fen"];
                if !valid {
                    result["can_settle"] = json!(false);
                    result["cost_warning"] = json!("账单范围或匹配结果已变化，请重新确认账单");
                }
                if if manual.is_some() {
                    !flag(&resolved, "can_confirm")
                } else {
                    !Decimal::parse(text(&resolved, "matched_amount"))?.positive()
                } {
                    result["can_settle"] = json!(false);
                    result["cost_warning"] = json!("没有正金额匹配依据，无法分摊");
                }
                if mode == "proportional"
                    && (int(&resolved, "unmatched_count") != 0 || gap.is_some())
                    && !flag(&c, "bill_difference_confirmed")
                {
                    result["can_settle"] = json!(false);
                    result["cost_warning"] = json!("请确认上游账单与本地记录的差异");
                }
                if gap.is_some() || int(&resolved, "unmatched_count") != 0 {
                    result["data_quality"] = json!("upstream_difference");
                }
                if manual.is_some() && gap.is_some() {
                    result["can_settle"] = json!(false);
                    result["cost_warning"] = json!("补计不能绕过本地消费覆盖缺口");
                }
                result["bill"] = merge(
                    without(resolved, BILL_DETAIL_KEYS),
                    json!({
                        "file_name": bill["file_name"],
                        "file_hash": bill["file_hash"],
                        "import_id": bill["id"],
                    }),
                );
            }
            Ok(result)
        })
        .await
        .map_err(|_| Error::unavailable())?
    }
    pub(super) fn expense_calculation_with_names(
        e: &Value,
        names: &BTreeMap<i64, String>,
    ) -> Result<Value> {
        let mut e = e.clone();
        if let Some(s) = e["members"].as_str() {
            e["members"] = serde_json::from_str(s)?;
        }
        let creditor_name = Self::name_from(names, int(&e, "creditor_id"));
        let weights = array(&e["members"])
            .iter()
            .map(|m| {
                Ok((
                    int(m, "user_id"),
                    Decimal::parse(&int(m, "weight").to_string())?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let mut shares = allocate(int(&e, "cost_fen"), &weights, int(&e, "creditor_id"), 28)?;
        let items = shares.as_array_mut().ok_or_else(Error::unavailable)?;
        for member in array(&e["members"]) {
            if int(member, "weight") == 0 {
                items.push(json!({"user_id":member["user_id"],"consumption":"0","amount_fen":0,"share":"0","self_covered":member["user_id"]==e["creditor_id"]}));
            }
        }
        items.sort_by_key(|a| int(a, "user_id"));
        Self::apply_names(&mut shares, names);
        Ok(
            json!({"source_type":"fixed_expense","expense":e,"allocations":shares,"can_settle":true,"creditor_name":creditor_name,"digest":digest(&e)}),
        )
    }
    pub fn redact(mut result: Value, actor: &Value) -> Value {
        result = without(result, &["records"]);
        if text(actor, "role") != "admin" {
            result = without(result, &["vendor_basis"]);
            if result.get("upstream").is_some_and(Value::is_object) {
                result["upstream"] = upstream::public(&result["upstream"]);
            }
            result["allocations"] = json!(
                array(&result["allocations"])
                    .iter()
                    .filter(|a| a["user_id"] == actor["id"])
                    .cloned()
                    .collect::<Vec<_>>()
            );
            if result.get("expense").is_some() {
                result["expense"] = without(result["expense"].clone(), &["members"]);
            }
            if result.get("bill").is_some_and(|b| !b.is_null()) {
                result["bill"] = without(
                    result["bill"].clone(),
                    &[
                        "weights",
                        "matched",
                        "unmatched",
                        "outside",
                        "file_name",
                        "file_hash",
                        "import_id",
                        "manual_weights",
                        "local_unmatched",
                        "manual_basis",
                    ],
                );
                if let Some(summary) = result["bill"]["manual_summary"].as_object_mut() {
                    summary.remove("accounts");
                }
            }
        }
        result
    }
    pub async fn preview(&self, actor: &Value, data: &Value) -> Result<Value> {
        admin(actor)?;
        let ids = array(&data["ids"]);
        let end = time::instant(text(data, "end"))?;
        if end > time::now() {
            return Err(Error::invalid("结束时间不能晚于现在"));
        }
        if !ids.is_empty() {
            self.sync_selection(ids, &end, None).await?;
            let cycle_ids: Vec<i64> = ids.iter().filter_map(Value::as_i64).collect();
            self.refresh_upstream(&cycle_ids, &end).await?;
        }
        let mut db = self.store.read().await?;
        if !ids.is_empty() {
            self.fresh(&mut db).await?;
        }
        Self::complete_vendor_selection(&mut db, ids).await?;
        let expense_ids = array(&data["expense_ids"]);
        let names = if !ids.is_empty() || !expense_ids.is_empty() {
            Self::names(&mut db).await?
        } else {
            Arc::new(BTreeMap::new())
        };
        let (coverage_from, coverage_gaps) = if !ids.is_empty() {
            Self::coverage_meta(&mut db).await?
        } else {
            (Value::Null, Value::Null)
        };
        let cycle_rows = if ids.is_empty() {
            BTreeMap::new()
        } else {
            all(
                &mut db,
                "SELECT c.*,a.deleted AS account_deleted FROM cycles c JOIN accounts a ON a.id=c.account_id WHERE c.id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps(&data["ids"]))],
            )
            .await?
            .into_iter()
            .map(|c| (int(&c, "id"), c))
            .collect::<BTreeMap<_, _>>()
        };
        let root_ids: Vec<i64> = cycle_rows.values().map(|c| int(c, "account_id")).collect();
        let root_revisions = if root_ids.is_empty() {
            BTreeMap::new()
        } else {
            all(
                &mut db,
                "SELECT root_id,version FROM rust_root_versions WHERE root_id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&root_ids))],
            )
            .await?
            .into_iter()
            .map(|r| (int(&r, "root_id"), int(&r, "version")))
            .collect::<BTreeMap<_, _>>()
        };
        let mut vendor_cache = BTreeMap::<i64, Value>::new();
        let mut cycles = Vec::with_capacity(ids.len());
        let mut versions = Vec::with_capacity(ids.len());
        let mut expenses = Vec::with_capacity(expense_ids.len());
        for cid in ids {
            let c = cid
                .as_i64()
                .and_then(|id| cycle_rows.get(&id))
                .ok_or_else(|| Error::new(404, "记录不存在"))?;
            if c["status"] != "open" {
                return Err(Error::conflict("所选周期已结算，请刷新"));
            }
            let actual_end = c["end"].as_str().unwrap_or(&end);
            if actual_end <= text(c, "start") {
                return Err(Error::invalid("结束时间必须晚于开始时间"));
            }
            let gap = Self::coverage_error_from(&coverage_from, &coverage_gaps, c, actual_end);
            Self::check_coverage_gap(c, gap.as_deref())?;
            let mut calc = if let Some(pid) = c["vendor_period_id"].as_i64() {
                if let std::collections::btree_map::Entry::Vacant(entry) = vendor_cache.entry(pid) {
                    entry.insert(
                        self.vendor_calculation_with_names(
                            &mut db,
                            pid,
                            actual_end,
                            false,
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
                self.calculate_with_names(&mut db, c, actual_end, names.clone())
                    .await?
            };
            Self::apply_coverage_gap(c, &mut calc, gap, true);
            calc = without(calc, &["records"]);
            if let Some(pid) = c["vendor_period_id"].as_i64() {
                let period = &vendor_cache[&pid]["period"];
                if !period["manual_basis_id"].is_null() {
                    calc["vendor_period"]["manual_basis"] =
                        json!(Self::manual_config(&mut db, period).await?);
                }
            }
            calc["creditor_name"] = json!(Self::name_from(&names, int(c, "creditor_id")));
            let root = int(c, "account_id");
            versions.push((
                int(c, "id"),
                int(c, "version"),
                root,
                root_revisions.get(&root).copied().unwrap_or(0),
            ));
            cycles.push(calc);
        }
        if !expense_ids.is_empty() {
            let expense_rows: BTreeMap<i64, Value> = all(
                &mut db,
                "SELECT * FROM expenses WHERE id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps(&data["expense_ids"]))],
            )
            .await?
            .into_iter()
            .map(|e| (int(&e, "id"), e))
            .collect();
            for eid in expense_ids {
                let e = eid
                    .as_i64()
                    .and_then(|id| expense_rows.get(&id))
                    .ok_or_else(|| Error::new(404, "记录不存在"))?;
                if e["status"] != "open" {
                    return Err(Error::conflict("固定费用已出单，请刷新"));
                }
                expenses.push(Self::expense_calculation_with_names(e, &names)?);
            }
        }
        // Only cycles that can split by an upstream feed depend on its versions.
        let upstream_accounts: std::collections::BTreeSet<i64> = cycle_rows
            .values()
            .filter(|c| upstream::eligible(c))
            .map(|c| int(c, "account_id"))
            .collect();
        let upstream_versions = upstream::versions(&mut db, &upstream_accounts).await?;
        db.commit().await?;
        let payload = dumps_typed(
            &cycles
                .iter()
                .chain(expenses.iter())
                .map(Sorted)
                .collect::<Vec<_>>(),
        );
        let mut write = self.store.write().await?;
        if upstream::versions(&mut write, &upstream_accounts).await? != upstream_versions {
            return Err(Error::conflict("上游实扣记录已更新，请重新预览"));
        }
        if !versions.is_empty() {
            let check_cids: Vec<i64> = versions.iter().map(|(cid, _, _, _)| *cid).collect();
            let check_roots: Vec<i64> = versions.iter().map(|(_, _, root, _)| *root).collect();
            let current_cycles: BTreeMap<i64, i64> = all(
                &mut write,
                "SELECT id,version FROM cycles WHERE id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&check_cids))],
            )
            .await?
            .into_iter()
            .map(|r| (int(&r, "id"), int(&r, "version")))
            .collect();
            let current_revs: BTreeMap<i64, i64> = all(
                &mut write,
                "SELECT root_id,version FROM rust_root_versions WHERE root_id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&check_roots))],
            )
            .await?
            .into_iter()
            .map(|r| (int(&r, "root_id"), int(&r, "version")))
            .collect();
            for (cid, v, root, rev) in versions {
                let Some(&cur_v) = current_cycles.get(&cid) else {
                    return Err(Error::new(404, "记录不存在"));
                };
                if cur_v != v || current_revs.get(&root).copied().unwrap_or(0) != rev {
                    return Err(Error::conflict("消费或周期已更新，请重新预览"));
                }
            }
        }
        if !expenses.is_empty() {
            let check_eids: Vec<i64> = expenses.iter().map(|c| int(&c["expense"], "id")).collect();
            let current_expenses: BTreeMap<i64, i64> = all(
                &mut write,
                "SELECT id,version FROM expenses WHERE id IN (SELECT value FROM json_each(?))",
                &[Value::String(dumps_typed(&check_eids))],
            )
            .await?
            .into_iter()
            .map(|r| (int(&r, "id"), int(&r, "version")))
            .collect();
            for calc in &expenses {
                let eid = int(&calc["expense"], "id");
                let Some(&cur_v) = current_expenses.get(&eid) else {
                    return Err(Error::new(404, "记录不存在"));
                };
                if cur_v != int(&calc["expense"], "version") {
                    return Err(Error::conflict("固定费用已修改，请重新预览"));
                }
            }
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let expiry = time::after(600);
        exec(
            &mut write,
            "DELETE FROM previews WHERE expires_at<?",
            &[json!(time::now())],
        )
        .await?;
        exec(
            &mut write,
            "INSERT INTO previews VALUES(?,?,?,?)",
            &[
                json!(id),
                actor["id"].clone(),
                Value::String(payload),
                json!(expiry),
            ],
        )
        .await?;
        write.commit().await?;
        for calculation in &mut cycles {
            *calculation = self.present_calculation(calculation.take(), false).await;
        }
        Ok(json!({"id":id,"cycles":cycles,"expenses":expenses,"expires_at":expiry}))
    }
    pub async fn bill_preview(&self, actor: &Value, cid: i64, data: &Value) -> Result<Value> {
        admin(actor)?;
        let end = time::instant(text(data, "end"))?;
        self.sync_selection(&[json!(cid)], &end, None).await?;
        let mut db = self.store.read().await?;
        self.fresh(&mut db).await?;
        let c = one(&mut db, "SELECT * FROM cycles WHERE id=?", &[json!(cid)]).await?;
        Self::independent_cycle(&c)?;
        if c["status"] != "open" || c["version"] != data["version"] {
            return Err(Error::conflict("周期已修改或已出单，请重新预览"));
        }
        if end > time::now()
            || end.as_str() <= text(&c, "start")
            || c["end"].as_str().is_some_and(|v| v != end)
        {
            return Err(Error::invalid("账单截止时间无效"));
        }
        let (rows, file_name, file_hash) = if int(data, "import_id") != 0 {
            let b = one(
                &mut db,
                "SELECT * FROM bill_imports WHERE id=? AND cycle_id=?",
                &[data["import_id"].clone(), json!(cid)],
            )
            .await?;
            (
                serde_json::from_str(text(&b, "rows"))?,
                text(&b, "file_name").to_owned(),
                text(&b, "file_hash").to_owned(),
            )
        } else {
            let csv = text(data, "csv").to_owned();
            let hash = crate::json::hash(csv.as_bytes());
            let file_name = billing::sanitize_file_name(text(data, "file_name"));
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
            (rows, file_name, hash)
        };
        let rows = Arc::new(rows);
        let revision = store::revision(&mut db, int(&c, "account_id")).await?;
        let gap = Self::coverage_error(&mut db, &c, &end).await?;
        let mode = data["allocation_mode"]
            .as_str()
            .unwrap_or(c["bill_allocation_mode"].as_str().unwrap_or("proportional"))
            .to_owned();
        let permit = self
            .cpu
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::unavailable())?;
        let usage = Self::usage(&mut db, &c, &end).await?;
        let details = Self::details(&mut db, &c, &end).await?;
        let names = Self::names(&mut db).await?;
        db.commit().await?;
        let mut result = Self::run_reconcile_cpu(
            permit,
            &c,
            &end,
            rows.clone(),
            usage,
            details,
            names,
            mode,
            true,
        )
        .await?;
        let metadata = json!({"file_name":file_name,"file_hash":file_hash,"end":end,"version":c["version"],"difference_required":result["allocation_mode"]=="proportional"&&(int(&result,"unmatched_count")!=0||gap.is_some()),"coverage_warning":gap,"can_confirm":Decimal::parse(text(&result,"matched_amount"))?.positive()});
        result = merge(result, metadata);
        #[derive(serde::Serialize)]
        struct Payload<'a> {
            result: Sorted<'a>,
            rows: &'a [BillRow],
        }
        let payload = dumps_typed(&Payload {
            result: Sorted(&result),
            rows: &rows,
        });
        drop(rows);
        let id = uuid::Uuid::new_v4().simple().to_string();
        let mut db = self.store.write().await?;
        let current = one(
            &mut db,
            "SELECT version FROM cycles WHERE id=?",
            &[json!(cid)],
        )
        .await?;
        if current["version"] != c["version"]
            || store::revision(&mut db, int(&c, "account_id")).await? != revision
        {
            return Err(Error::conflict("请求或周期已更新，请重新预览"));
        }
        exec(
            &mut db,
            "DELETE FROM bill_previews WHERE expires_at<?",
            &[json!(time::now())],
        )
        .await?;
        if !c["manual_basis_id"].is_null() {
            exec(
                &mut db,
                "DELETE FROM bill_previews WHERE cycle_id=? AND actor_id=?",
                &[json!(cid), actor["id"].clone()],
            )
            .await?;
        } else {
            exec(
                &mut db,
                "DELETE FROM bill_previews WHERE cycle_id=? AND actor_id=? AND rowid NOT IN (SELECT rowid FROM bill_previews WHERE cycle_id=? AND actor_id=? ORDER BY expires_at DESC, rowid DESC LIMIT 3)",
                &[
                    json!(cid),
                    actor["id"].clone(),
                    json!(cid),
                    actor["id"].clone(),
                ],
            )
            .await?;
        }
        exec(
            &mut db,
            "INSERT INTO bill_previews VALUES(?,?,?,?,?)",
            &[
                json!(id),
                actor["id"].clone(),
                json!(cid),
                Value::String(payload),
                json!(time::after(600)),
            ],
        )
        .await?;
        db.commit().await?;
        Ok(merge(json!({"id":id}), result))
    }
    #[allow(clippy::too_many_arguments)]
    async fn run_reconcile_cpu(
        permit: tokio::sync::OwnedSemaphorePermit,
        c: &Value,
        end: &str,
        rows: Arc<Vec<BillRow>>,
        usage: Vec<UsageRow>,
        details: BTreeMap<i64, RequestDetail>,
        names: Arc<BTreeMap<i64, String>>,
        mode: String,
        include_detail_rows: bool,
    ) -> Result<Value> {
        let start = text(c, "start").to_owned();
        let end = end.to_owned();
        let creditor = int(c, "creditor_id");
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut result = billing::reconcile_summary(
                &rows,
                &usage,
                &details,
                &start,
                &end,
                &mode,
                include_detail_rows,
            )?;
            let mut shares = bill_allocations(&result, creditor)?;
            Self::apply_names(&mut shares, &names);
            result["allocations"] = shares;
            Ok(result)
        })
        .await
        .map_err(|_| Error::unavailable())?
    }
    pub async fn prepare_bill(
        &self,
        actor: &Value,
        cid: i64,
        data: &Value,
    ) -> Result<(Value, i64)> {
        let mut db = self.store.read().await?;
        let p = store::one(
            &mut db,
            "SELECT payload,expires_at FROM bill_previews WHERE id=? AND actor_id=? AND cycle_id=?",
            &[data["preview_id"].clone(), actor["id"].clone(), json!(cid)],
            "账单预览不存在",
        )
        .await?;
        if text(&p, "expires_at") < time::now().as_str() {
            return Err(Error::conflict("账单预览已过期"));
        }
        let prepared_payload: BillPreviewPrepared = serde_json::from_str(text(&p, "payload"))?;
        drop(p);
        let end = text(&prepared_payload.result, "end").to_owned();
        let mode = prepared_payload.result["allocation_mode"]
            .as_str()
            .unwrap_or("proportional")
            .to_owned();
        drop(db);
        self.sync_selection(&[json!(cid)], &end, None).await?;
        // Acquire store.read() before self.cpu (matching all other calculation paths)
        // so read-pool permits and CPU permits cannot AB-BA deadlock, then release db
        // before spawning the blocking reconciliation task.
        let mut db = self.store.read().await?;
        let c = one(&mut db, "SELECT * FROM cycles WHERE id=?", &[json!(cid)]).await?;
        let revision = store::revision(&mut db, int(&c, "account_id")).await?;
        let permit = self
            .cpu
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::unavailable())?;
        let usage = Self::usage(&mut db, &c, &end).await?;
        let details = Self::details(&mut db, &c, &end).await?;
        let names = Self::names(&mut db).await?;
        drop(db);
        let fresh = Self::run_reconcile_cpu(
            permit,
            &c,
            &end,
            Arc::new(prepared_payload.rows),
            usage,
            details,
            names,
            mode,
            false,
        )
        .await?;
        Ok((fresh, revision))
    }
    pub async fn confirm_bill(
        &self,
        db: &mut Db,
        actor: &Value,
        cid: i64,
        data: &Value,
        prepared: Option<(Value, i64)>,
    ) -> Result<Value> {
        admin(actor)?;
        self.fresh(db).await?;
        let p = store::one(
            db,
            "SELECT * FROM bill_previews WHERE id=? AND actor_id=? AND cycle_id=?",
            &[data["preview_id"].clone(), actor["id"].clone(), json!(cid)],
            "账单预览不存在",
        )
        .await?;
        if text(&p, "expires_at") < time::now().as_str() {
            return Err(Error::conflict("账单预览已过期"));
        }
        let payload: BillPreviewConfirm = serde_json::from_str(text(&p, "payload"))?;
        let result = &payload.result;
        let c = one(db, "SELECT * FROM cycles WHERE id=?", &[json!(cid)]).await?;
        Self::independent_cycle(&c)?;
        if c["status"] != "open"
            || c["version"] != data["version"]
            || c["version"] != result["version"]
        {
            return Err(Error::conflict("成本或周期已修改，请重新预览"));
        }
        let (fresh, rev) = prepared.ok_or_else(Error::unavailable)?;
        if rev != store::revision(db, int(&c, "account_id")).await?
            || fresh["digest"] != result["digest"]
        {
            return Err(Error::conflict("请求匹配已更新，请重新预览"));
        }
        if !Decimal::parse(text(&fresh, "matched_amount"))?.positive() {
            return Err(Error::invalid("没有正金额匹配依据，无法分摊"));
        }
        let mode = result["allocation_mode"].as_str().unwrap_or("proportional");
        let gap = Self::coverage_error(db, &c, text(result, "end")).await?;
        let difference_confirmed =
            mode == "proportional" && (int(&fresh, "unmatched_count") != 0 || gap.is_some());
        let outside_confirmed = int(&fresh, "outside_count") != 0;
        exec(db,"INSERT INTO bill_imports(cycle_id,file_name,file_hash,rows,created_by,created_at) VALUES(?,?,?,?,?,?) ON CONFLICT(cycle_id,file_hash) DO NOTHING",&[json!(cid),result["file_name"].clone(),result["file_hash"].clone(),Value::String(payload.rows.get().to_owned()),actor["id"].clone(),json!(time::now())]).await?;
        let bill = one(
            db,
            "SELECT id FROM bill_imports WHERE cycle_id=? AND file_hash=?",
            &[json!(cid), result["file_hash"].clone()],
        )
        .await?;
        exec(db,"UPDATE cycles SET cost_fen=?,cost_kind='exact',cost_source='upstream_bill',manual_basis_id=NULL,bill_import_id=?,bill_end=?,bill_digest=?,bill_difference_confirmed=?,bill_allocation_mode=?,billable_cost_fen=?,version=version+1 WHERE id=? AND version=?",&[result["cost_fen"].clone(),bill["id"].clone(),result["end"].clone(),result["digest"].clone(),json!(i64::from(difference_confirmed)),json!(mode),fresh["billable_cost_fen"].clone(),json!(cid),c["version"].clone()]).await?;
        audit(db,actor,"bill_allocation",json!(cid),&json!({"allocation_mode":mode,"billable_cost_fen":fresh["billable_cost_fen"],"excluded_amount":fresh["excluded_amount"],"rules_version":fresh["rules_version"]})).await?;
        audit(db,actor,"import_bill",json!(cid),&json!({"before_cost_fen":c["cost_fen"],"cost_fen":result["cost_fen"],"bill_import_id":bill["id"],"file_hash":result["file_hash"],"end":result["end"],"unmatched_amount":result["unmatched_amount"],"accept_difference":difference_confirmed,"accept_outside":outside_confirmed})).await?;
        Ok(json!({"id":cid,"version":int(&c,"version")+1,"bill_import_id":bill["id"]}))
    }
}
