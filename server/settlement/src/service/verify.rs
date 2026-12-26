//! Offline digest verification over a ledger file opened read-only.
//!
//! Every stored digest that ledger data alone can reproduce is recomputed and
//! printed as one tab-separated line: kind, key, stored, recomputed, result,
//! note. Open cycles, periods, expenses and pending balances follow as `state`
//! lines. The output has no timestamps of its own and is identical across runs
//! of the same ledger file, so two builds can be compared with `diff`.
use super::*;
use crate::{
    billing::UsageRow,
    json::{array, digest_typed, flag},
    keys::Keyring,
    store::all,
    upstream::Upstream,
};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::path::Path;

/// A recomputed digest, or the reason it could not be computed.
type Computed = std::result::Result<String, String>;

fn shown(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) if s.is_empty() => "-".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[derive(Default)]
struct Report {
    counts: BTreeMap<&'static str, BTreeMap<&'static str, u64>>,
}
impl Report {
    fn line(
        &mut self,
        kind: &'static str,
        key: &str,
        stored: &str,
        computed: &str,
        result: &'static str,
        note: &str,
    ) {
        let dash = |s: &'_ str| {
            if s.is_empty() {
                "-".to_owned()
            } else {
                s.to_owned()
            }
        };
        println!(
            "{kind}\t{key}\t{}\t{}\t{result}\t{}",
            dash(stored),
            dash(computed),
            dash(note)
        );
        *self
            .counts
            .entry(kind)
            .or_default()
            .entry(result)
            .or_default() += 1;
    }
    /// A digest whose inputs are still in the ledger: it must reproduce.
    fn check(
        &mut self,
        kind: &'static str,
        key: &str,
        stored: &str,
        computed: Computed,
        note: &str,
    ) {
        match computed {
            Ok(value) => {
                let result = if value == stored { "ok" } else { "mismatch" };
                self.line(kind, key, stored, &value, result, note);
            }
            Err(reason) => self.line(
                kind,
                key,
                stored,
                "",
                "error",
                &format!("{note} error={reason}"),
            ),
        }
    }
    /// A digest of rows that may have changed since: equality proves it, a
    /// difference cannot disprove it.
    fn probe(
        &mut self,
        kind: &'static str,
        key: &str,
        stored: &str,
        computed: Computed,
        note: &str,
        reason: &str,
    ) {
        match computed {
            Ok(value) if value == stored => self.line(kind, key, stored, &value, "ok", note),
            Ok(value) => self.line(
                kind,
                key,
                stored,
                &value,
                "unverifiable",
                &format!("{note} {reason}"),
            ),
            Err(error) => self.line(
                kind,
                key,
                stored,
                "",
                "unverifiable",
                &format!("{note} error={error}"),
            ),
        }
    }
    fn allocations(&mut self, owner: &str, calc: &Value) {
        for a in array(&calc["allocations"]) {
            self.line(
                "allocation",
                &format!("{owner}/user={}", a["user_id"]),
                "",
                "",
                "state",
                &format!(
                    "amount_fen={} consumption={} share={} self_covered={}",
                    shown(&a["amount_fen"]),
                    shown(&a["consumption"]),
                    shown(&a["share"]),
                    flag(a, "self_covered")
                ),
            );
        }
    }
    fn cycle_state(&mut self, calc: &Value, end: &str, prefix: &str) {
        let key = format!("cycle={}", calc["cycle"]["id"]);
        let warning = if calc["cost_warning"].is_null() {
            &calc["start_warning"]
        } else {
            &calc["cost_warning"]
        };
        self.line(
            "open-cycle",
            &key,
            "",
            text(calc, "digest"),
            "state",
            &format!(
                "{prefix}end={end} can_settle={} cost_fen={} data_quality={} upstream={} upstream_status={} warning={}",
                flag(calc, "can_settle"),
                shown(&calc["cycle"]["cost_fen"]),
                shown(&calc["data_quality"]),
                shown(&calc["upstream"]["digest"]),
                shown(&calc["upstream"]["status"]),
                shown(warning)
            ),
        );
        self.allocations(&key, calc);
    }
    fn finish(&self) -> bool {
        let mut failed = 0;
        for (kind, results) in &self.counts {
            let count = |name: &str| results.get(name).copied().unwrap_or(0);
            println!(
                "summary\t{kind}\ttotal={}\tok={}\tmismatch={}\terror={}\tunverifiable={}\tstate={}",
                results.values().sum::<u64>(),
                count("ok"),
                count("mismatch"),
                count("error"),
                count("unverifiable"),
                count("state")
            );
            failed += count("mismatch") + count("error");
        }
        println!("summary\tall\tfailed={failed}");
        failed == 0
    }
}

/// Usage rows frozen with a settlement, in the order the digest was taken.
fn frozen_usage(payloads: Vec<Value>) -> Result<Vec<UsageRow>> {
    payloads
        .iter()
        .map(|row| Ok(serde_json::from_str(text(row, "payload"))?))
        .collect()
}

async fn frozen_cycle(db: &mut Db, sid: i64, snap: &Value) -> Result<String> {
    let rows = frozen_usage(
        all(
            db,
            "SELECT payload FROM settlement_usage WHERE settlement_id=? ORDER BY usage_id",
            &[json!(sid)],
        )
        .await?,
    )?;
    let row_digest = digest_typed(&rows);
    Ok(if snap["bill"].is_object() {
        digest(&json!([
            row_digest,
            snap["bill"]["digest"],
            snap["bill"]["file_hash"]
        ]))
    } else {
        row_digest
    })
}

/// The rules digest of a settled vendor period, rebuilt from one member
/// snapshot and the usage rows frozen with the whole batch. Members settle
/// together and share the digest, which is what identifies the batch here; a
/// period settled again on unchanged data repeats the same rows.
async fn frozen_vendor(db: &mut Db, pid: i64, stored: &str, snap: &Value) -> Result<String> {
    let batch = [json!(pid), json!(stored)];
    let members = all(
        db,
        "SELECT DISTINCT c.id,c.account_id FROM settlements s JOIN cycles c ON c.id=s.cycle_id \
         WHERE c.vendor_period_id=? AND s.digest=? ORDER BY c.account_id",
        &batch,
    )
    .await?;
    let usage = frozen_usage(
        all(
            db,
            "SELECT DISTINCT u.usage_id,u.payload FROM settlement_usage u JOIN settlements s ON s.id=u.settlement_id JOIN cycles c ON c.id=s.cycle_id \
             WHERE c.vendor_period_id=? AND s.digest=? ORDER BY u.usage_id",
            &batch,
        )
        .await?,
    )?;
    let period = &snap["vendor_period"];
    Ok(digest(&json!({
        "rules_version": snap["bill"]["rules_version"].as_str().unwrap_or("vendor-r5-v1"),
        "period_id": pid,
        "members": members.iter().map(|c| json!([c["id"], c["account_id"]])).collect::<Vec<_>>(),
        "cost_fen": period["cost_fen"],
        "creditor_id": period["creditor_id"],
        "start": period["start"],
        "end": snap["end"],
        "usage_version": digest_typed(&usage),
        "coverage": snap["coverage_warnings"],
        "bill": snap["bill"]["digest"],
    })))
}

/// The pending rows a netting payment was confirmed against, as far as the
/// paid orders and the payment snapshot still tell.
async fn netting_rows(db: &mut Db, payment: &Value, snap: &Value) -> Result<Vec<Value>> {
    let mut rows = Vec::new();
    for order in array(&snap["orders"]) {
        let mut row = one(
            db,
            "SELECT * FROM orders WHERE id=?",
            std::slice::from_ref(&order["id"]),
        )
        .await?;
        for (key, value) in order.as_object().into_iter().flatten() {
            row[key.as_str()] = value.clone();
        }
        row["paid_at"] = Value::Null;
        row["netting_payment_id"] = Value::Null;
        if int(payment, "amount_fen") != 0 && row["payer_id"] == payment["payer_id"] {
            row["submitted_at"] = Value::Null;
        }
        rows.push(row);
    }
    Ok(rows)
}

/// Recompute the digests of the ledger at `ledger`; `Ok(false)` when any
/// stored digest failed to reproduce.
pub async fn run(ledger: &Path) -> Result<bool> {
    if !ledger.is_file() {
        return Err(Error::invalid("账本文件不存在"));
    }
    let mut wal = ledger.as_os_str().to_owned();
    wal.push("-wal");
    if std::fs::metadata(&wal).is_ok_and(|m| m.len() > 0) {
        return Err(Error::conflict(
            "账本仍有未合并的 WAL，请对 settlement backup 生成的备份文件运行",
        ));
    }
    // Immutable: no lock, no journal and no sidecar file is created or changed.
    let pool = SqlitePoolOptions::new()
        .max_connections(2)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(ledger)
                .read_only(true)
                .immutable(true)
                .create_if_missing(false),
        )
        .await?;
    let result = verify(Store {
        reads: pool.clone(),
        writes: pool.clone(),
        path: ledger.to_owned(),
    })
    .await;
    pool.close().await;
    result
}

async fn verify(store: Store) -> Result<bool> {
    let mut conn = store.conn().await?;
    let db: &mut Db = &mut conn;
    store::migrations::require_latest(db).await?;
    let service = Service::new(
        store.clone(),
        Source::offline(),
        Arc::new(Upstream::new(Arc::new(Keyring::offline()), false, None)?),
    )
    .await?;
    let names = Service::names(db).await?;
    let mut report = Report::default();
    let mut vendor_cache = BTreeMap::<(i64, String), Computed>::new();
    let mut frozen_cache = BTreeMap::<(i64, String), Computed>::new();
    let mut cycle_bills = BTreeMap::<i64, Computed>::new();

    for sid in sqlx::query_scalar::<_, i64>("SELECT id FROM settlements ORDER BY id")
        .fetch_all(&mut *db)
        .await?
    {
        let s = one(
            db,
            "SELECT s.*,c.vendor_period_id,c.end AS cycle_end FROM settlements s LEFT JOIN cycles c ON c.id=s.cycle_id WHERE s.id=?",
            &[json!(sid)],
        )
        .await?;
        let snap: Value = serde_json::from_str(text(&s, "snapshot"))?;
        let stored = text(&s, "digest");
        let key = format!("settlement={sid}");
        if !s["expense_id"].is_null() {
            report.check(
                "settlement",
                &key,
                stored,
                Ok(digest(&snap["expense"])),
                &format!("expense={} status={}", s["expense_id"], text(&s, "status")),
            );
            continue;
        }
        let note = format!(
            "cycle={} status={} drift={}",
            s["cycle_id"],
            text(&s, "status"),
            s["drift"]
        );
        let active = s["status"] == "active";
        let pid = int(&s, "vendor_period_id");
        let end = text(&snap, "end");
        // The same recalculation the sync drift check runs, without its window filter.
        if !active {
            report.line(
                "settlement",
                &key,
                stored,
                "",
                "unverifiable",
                &format!("{note} 结算已作废，周期已重开"),
            );
        } else if pid != 0 {
            let cache_key = (pid, text(&s, "cycle_end").to_owned());
            if !vendor_cache.contains_key(&cache_key) {
                let computed = service
                    .vendor_period_digest(db, pid, &cache_key.1)
                    .await
                    .map_err(|e| e.message);
                vendor_cache.insert(cache_key.clone(), computed);
            }
            report.check(
                "settlement",
                &key,
                stored,
                vendor_cache[&cache_key].clone(),
                &note,
            );
        } else {
            let computed = service
                .cycle_digest(db, &snap["cycle"], end)
                .await
                .map_err(|e| e.message);
            report.check("settlement", &key, stored, computed, &note);
        }
        // The snapshot and the usage rows frozen with it: independent of later
        // drift, and still there after a void.
        let frozen = match snap["vendor_period"]["id"].as_i64() {
            None => frozen_cycle(db, sid, &snap).await.map_err(|e| e.message),
            Some(group) => {
                let cache_key = (group, stored.to_owned());
                if !frozen_cache.contains_key(&cache_key) {
                    let computed = frozen_vendor(db, group, stored, &snap)
                        .await
                        .map_err(|e| e.message);
                    frozen_cache.insert(cache_key.clone(), computed);
                }
                frozen_cache[&cache_key].clone()
            }
        };
        report.check("settlement-frozen", &key, stored, frozen, &note);
        if active
            && pid == 0
            && let Some(upstream) = snap["upstream"]["digest"].as_str()
        {
            let computed = service
                .calculate_with_names(db, &snap["cycle"], end, names.clone())
                .await
                .map(|calc| text(&calc["upstream"], "digest").to_owned())
                .map_err(|e| e.message);
            report.probe(
                "settlement-upstream",
                &key,
                upstream,
                computed,
                &note,
                "上游实扣记录在结算后可能已变化",
            );
        }
    }

    for p in all(
        db,
        "SELECT id,status,bill_end,bill_digest FROM vendor_periods WHERE bill_digest IS NOT NULL ORDER BY id",
        &[],
    )
    .await?
    {
        let pid = int(&p, "id");
        let cache_key = (pid, text(&p, "bill_end").to_owned());
        if !vendor_cache.contains_key(&cache_key) {
            let computed = service
                .vendor_period_digest(db, pid, &cache_key.1)
                .await
                .map_err(|e| e.message);
            vendor_cache.insert(cache_key.clone(), computed);
        }
        report.check(
            "vendor-period-bill",
            &format!("vendor_period={pid}"),
            text(&p, "bill_digest"),
            vendor_cache[&cache_key].clone(),
            &format!("status={}", text(&p, "status")),
        );
    }

    for c in all(
        db,
        "SELECT * FROM cycles WHERE bill_digest IS NOT NULL ORDER BY id",
        &[],
    )
    .await?
    {
        let computed = service
            .calculate_with_names(db, &c, text(&c, "bill_end"), names.clone())
            .await
            .map(|calc| text(&calc["bill"], "digest").to_owned())
            .map_err(|e| e.message);
        cycle_bills.insert(int(&c, "id"), computed.clone());
        report.check(
            "cycle-bill",
            &format!("cycle={}", c["id"]),
            text(&c, "bill_digest"),
            computed,
            &format!("status={}", text(&c, "status")),
        );
    }

    // A basis must reproduce while the period, or the cycle from before bases
    // became group-only, still carries the bill it produced. An edit or a void
    // clears that bill and may change the cost and start it was based on.
    for b in all(
        db,
        "SELECT b.id,b.result,p.id AS period_id,c.id AS cycle_id,coalesce(p.bill_digest,c.bill_digest) AS bill_digest FROM manual_bill_bases b \
         LEFT JOIN vendor_periods p ON p.id=(SELECT min(id) FROM vendor_periods WHERE manual_basis_id=b.id) \
         LEFT JOIN cycles c ON c.id=(SELECT min(id) FROM cycles WHERE manual_basis_id=b.id AND vendor_period_id IS NULL) \
         ORDER BY b.id",
        &[],
    )
    .await?
    {
        let result: Value = serde_json::from_str(text(&b, "result"))?;
        let key = format!("manual_basis={}", b["id"]);
        let stored = text(&result, "digest");
        let (computed, note) = if let Some(pid) = b["period_id"].as_i64() {
            let cache_key = (pid, text(&result, "end").to_owned());
            if !vendor_cache.contains_key(&cache_key) {
                let computed = service
                    .vendor_period_digest(db, pid, &cache_key.1)
                    .await
                    .map_err(|e| e.message);
                vendor_cache.insert(cache_key.clone(), computed);
            }
            (
                vendor_cache[&cache_key].clone(),
                format!("vendor_period={pid}"),
            )
        } else if let Some(computed) = cycle_bills.get(&int(&b, "cycle_id")) {
            (computed.clone(), format!("cycle={}", b["cycle_id"]))
        } else {
            report.line(
                "manual-basis",
                &key,
                stored,
                "",
                "unverifiable",
                "没有周期或账号组仍以它出账",
            );
            continue;
        };
        if text(&b, "bill_digest") == stored {
            report.check("manual-basis", &key, stored, computed, &note);
        } else {
            report.probe(
                "manual-basis",
                &key,
                stored,
                computed,
                &note,
                "账单已清除或更换，依据的成本与起点可能已变化",
            );
        }
    }

    for d in all(
        db,
        "SELECT deletion_id,digest,snapshot FROM rust_deletion_scopes ORDER BY deletion_id",
        &[],
    )
    .await?
    {
        let snap: Value = serde_json::from_str(text(&d, "snapshot"))?;
        let key = format!("deletion={}", d["deletion_id"]);
        let computed = digest(&json!([snap["account_id"], snap["targets"]]));
        report.check(
            "deletion-scope",
            &key,
            text(&snap, "digest"),
            Ok(computed.clone()),
            "snapshot",
        );
        // The column stays empty when the scope was taken at execution time
        // instead of being confirmed by the administrator.
        if !text(&d, "digest").is_empty() {
            report.check(
                "deletion-scope",
                &key,
                text(&d, "digest"),
                Ok(computed),
                "column",
            );
        }
    }

    for p in all(
        db,
        "SELECT id,payer_id,amount_fen,digest,snapshot FROM netting_payments ORDER BY id",
        &[],
    )
    .await?
    {
        let snap: Value = serde_json::from_str(text(&p, "snapshot"))?;
        let computed = netting_rows(db, &p, &snap)
            .await
            .map(|rows| digest(&json!(rows)))
            .map_err(|e| e.message);
        report.probe(
            "netting-payment",
            &format!("netting_payment={}", p["id"]),
            text(&p, "digest"),
            computed,
            &format!("orders={}", array(&snap["orders"]).len()),
            "无法还原付款前的订单行",
        );
    }

    for r in all(
        db,
        "SELECT id,user_a,user_b,digest,status FROM rust_reminders ORDER BY id",
        &[],
    )
    .await?
    {
        let rows = Service::pending(db, Some((int(&r, "user_a"), int(&r, "user_b"))), None).await?;
        let computed = Service::balance(db, &rows)
            .await
            .map(|balance| text(&balance, "digest").to_owned())
            .map_err(|e| e.message);
        report.probe(
            "reminder",
            &format!("reminder={}", text(&r, "id")),
            text(&r, "digest"),
            computed,
            &format!("status={}", text(&r, "status")),
            "待付款账目在提醒生成后已变化",
        );
    }

    for (kind, sql, reason) in [
        (
            "idempotency-signature",
            "SELECT count(*) AS n FROM requests",
            "原始请求内容未入库",
        ),
        (
            "usage-fingerprint",
            "SELECT count(*) AS n FROM rust_usage_fingerprints",
            "由源库查询生成，仅用于重扫提示",
        ),
    ] {
        let rows = one(db, sql, &[]).await?;
        report.line(
            kind,
            &format!("rows={}", rows["n"]),
            "",
            "",
            "unverifiable",
            reason,
        );
    }

    for e in all(
        db,
        "SELECT * FROM expenses WHERE status='open' ORDER BY id",
        &[],
    )
    .await?
    {
        let key = format!("expense={}", e["id"]);
        match Service::expense_calculation_with_names(&e, &names) {
            Ok(calc) => {
                report.line(
                    "open-expense",
                    &key,
                    "",
                    text(&calc, "digest"),
                    "state",
                    &format!("can_settle=true cost_fen={}", e["cost_fen"]),
                );
                report.allocations(&key, &calc);
            }
            Err(error) => report.line(
                "open-expense",
                &key,
                "",
                "",
                "unverifiable",
                &format!("error={}", error.message),
            ),
        }
    }

    // An open window without a confirmed end is read up to the last sync, the
    // latest instant the ledger has data for.
    let last_sync = store::meta(db, "last_sync").await?;
    let (coverage_from, coverage_gaps) = Service::coverage_meta(db).await?;
    for c in all(
        db,
        "SELECT * FROM cycles WHERE status='open' AND vendor_period_id IS NULL ORDER BY id",
        &[],
    )
    .await?
    {
        let key = format!("cycle={}", c["id"]);
        let Some(end) = c["bill_end"]
            .as_str()
            .or(c["end"].as_str())
            .or(last_sync.as_str())
            .filter(|end| *end > text(&c, "start"))
        else {
            report.line(
                "open-cycle",
                &key,
                "",
                "",
                "unverifiable",
                "error=没有晚于周期起点的结束时间或同步时间",
            );
            continue;
        };
        let gap = Service::coverage_error_from(&coverage_from, &coverage_gaps, &c, end);
        let calc = match Service::check_coverage_gap(&c, gap.as_deref()) {
            Ok(()) => {
                service
                    .calculate_with_names(db, &c, end, names.clone())
                    .await
            }
            Err(error) => Err(error),
        };
        match calc {
            Ok(mut calc) => {
                Service::apply_coverage_gap(&c, &mut calc, gap, true);
                report.cycle_state(&calc, end, "");
            }
            Err(error) => report.line(
                "open-cycle",
                &key,
                "",
                "",
                "unverifiable",
                &format!("end={end} can_settle=false error={}", error.message),
            ),
        }
    }

    for p in all(
        db,
        "SELECT id,start,end,bill_end FROM vendor_periods WHERE status='open' ORDER BY id",
        &[],
    )
    .await?
    {
        let pid = int(&p, "id");
        let key = format!("vendor_period={pid}");
        let Some(end) = p["bill_end"]
            .as_str()
            .or(p["end"].as_str())
            .or(last_sync.as_str())
            .filter(|end| *end > text(&p, "start"))
        else {
            report.line(
                "open-vendor-period",
                &key,
                "",
                "",
                "unverifiable",
                "error=没有晚于周期起点的结束时间或同步时间",
            );
            continue;
        };
        match service
            .vendor_calculation_with_names(db, pid, end, false, names.clone())
            .await
        {
            Ok(group) => {
                let result = &group["result"];
                report.line(
                    "open-vendor-period",
                    &key,
                    "",
                    text(result, "digest"),
                    "state",
                    &format!(
                        "end={end} can_confirm={} cost_fen={} difference_required={} pending_bill={}",
                        flag(result, "can_confirm"),
                        shown(&result["cost_fen"]),
                        flag(result, "difference_required"),
                        flag(&result["vendor_period"], "pending_bill")
                    ),
                );
                for calc in array(&group["calculations"]) {
                    let mut calc = calc.clone();
                    let cycle = calc["cycle"].clone();
                    let gap =
                        Service::coverage_error_from(&coverage_from, &coverage_gaps, &cycle, end);
                    Service::apply_coverage_gap(&cycle, &mut calc, gap, true);
                    report.cycle_state(&calc, end, &format!("{key} "));
                }
            }
            Err(error) => report.line(
                "open-vendor-period",
                &key,
                "",
                "",
                "unverifiable",
                &format!("end={end} error={}", error.message),
            ),
        }
    }

    let mut pairs = BTreeMap::<(i64, i64), Vec<Value>>::new();
    for order in Service::pending(db, None, None).await? {
        let (a, b) = (int(&order, "payer_id"), int(&order, "creditor_id"));
        pairs.entry((a.min(b), a.max(b))).or_default().push(order);
    }
    for ((a, b), rows) in pairs {
        let balance = Service::balance(db, &rows).await?;
        report.line(
            "pending-balance",
            &format!("pair={a}-{b}"),
            "",
            text(&balance, "digest"),
            "state",
            &format!(
                "amount_fen={} offset_fen={} payer={} creditor={} orders={}",
                balance["amount_fen"],
                balance["offset_fen"],
                shown(&balance["payer_id"]),
                shown(&balance["creditor_id"]),
                balance["order_count"]
            ),
        );
    }
    Ok(report.finish())
}
