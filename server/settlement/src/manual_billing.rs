//! Opt-in supplemental basis. Legacy billing never enters this rule version.
use crate::{
    billing::{self, BillRow, MatchedUsage, RequestDetail, UsageRow},
    error::{Error, Result},
    json::{Sorted, array, digest_typed, int, text},
    money::{
        Decimal, from_ratio_ints, integer_largest_remainder, round_cents_ratio, valid_decimal_ascii,
    },
};
use num_bigint::BigInt;
use num_traits::{One, Zero};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub(crate) type ManualIncluded = (i64, i64, Decimal);

#[derive(serde::Serialize)]
struct LocalUnmatchedRef<'a> {
    account_id: i64,
    amount: String,
    created_at: &'a str,
    included: bool,
    local_amount: &'a str,
    model: &'a str,
    rate: Option<&'a str>,
    reason: &'static str,
    source_account_id: i64,
    usage_id: i64,
    user_id: i64,
}

// Field order matches the canonical alphabetical key order.
#[derive(serde::Serialize)]
struct ManualDigestRef<'a> {
    basis: Sorted<'a>,
    end: &'a str,
    local: &'a [LocalUnmatchedRef<'a>],
    matching: &'a str,
    mode: &'a str,
    rules: &'static str,
    start: &'a str,
    usage: &'a [UsageRow],
}

pub fn normalize(v: &Value) -> Result<Value> {
    let object = v
        .as_object()
        .ok_or_else(|| Error::invalid("补计依据无效"))?;
    if object
        .keys()
        .any(|k| !["source", "rates", "ambiguous_usage_ids"].contains(&k.as_str()))
        || !["upstream", "local_only"].contains(&text(v, "source"))
    {
        return Err(Error::invalid("补计来源无效"));
    }
    let rates = v["rates"]
        .as_array()
        .filter(|a| a.len() <= 100)
        .ok_or_else(|| Error::invalid("账号倍率无效"))?;
    let mut normalized = BTreeMap::new();
    for r in rates {
        let id = r["account_id"]
            .as_i64()
            .filter(|id| *id > 0)
            .ok_or_else(|| Error::invalid("补计账号无效"))?;
        let rate = r["rate"]
            .as_str()
            .ok_or_else(|| Error::invalid("倍率须为十进制字符串"))?
            .trim();
        if !rate.is_empty() && (rate.len() > 10000 || !valid_decimal_ascii(rate, 10000, 6, false)) {
            return Err(Error::invalid("倍率须为非负数，最多六位小数"));
        }
        if r.as_object().is_none_or(|o| o.len() != 2)
            || normalized.insert(id, rate.to_owned()).is_some()
        {
            return Err(Error::invalid("补计账号重复或字段无效"));
        }
    }
    let ids = v["ambiguous_usage_ids"]
        .as_array()
        .filter(|a| a.len() <= 50000)
        .ok_or_else(|| Error::invalid("歧义请求选择无效"))?;
    let mut selected = BTreeSet::new();
    for id in ids {
        let id = id
            .as_i64()
            .filter(|id| *id > 0)
            .ok_or_else(|| Error::invalid("歧义请求无效"))?;
        if !selected.insert(id) {
            return Err(Error::invalid("歧义请求重复"));
        }
    }
    Ok(
        json!({"source":v["source"],"rates":normalized.into_iter().filter(|(_,rate)| !rate.is_empty()).map(|(id,rate)|json!({"account_id":id,"rate":rate})).collect::<Vec<_>>(),"ambiguous_usage_ids":selected}),
    )
}

/// Matching remains identical; diagnostics only classify unmatched local candidates.
#[allow(clippy::too_many_arguments)]
pub fn reconcile(
    rows: &[BillRow],
    usage: &[UsageRow],
    details: &BTreeMap<i64, RequestDetail>,
    start: &str,
    end: &str,
    mode: &str,
    config: &Value,
    roots: &[i64],
) -> Result<Value> {
    Ok(reconcile_core(
        rows, usage, details, start, end, mode, config, roots, true, true,
    )?
    .0)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_compact(
    rows: &[BillRow],
    usage: &[UsageRow],
    details: &BTreeMap<i64, RequestDetail>,
    start: &str,
    end: &str,
    mode: &str,
    config: &Value,
    roots: &[i64],
    include_detail_rows: bool,
) -> Result<(Value, Vec<MatchedUsage>, Vec<ManualIncluded>)> {
    reconcile_core(
        rows,
        usage,
        details,
        start,
        end,
        mode,
        config,
        roots,
        false,
        include_detail_rows,
    )
}

#[allow(clippy::too_many_arguments)]
fn reconcile_core(
    rows: &[BillRow],
    usage: &[UsageRow],
    details: &BTreeMap<i64, RequestDetail>,
    start: &str,
    end: &str,
    mode: &str,
    config: &Value,
    roots: &[i64],
    include_matched_json: bool,
    include_detail_rows: bool,
) -> Result<(Value, Vec<MatchedUsage>, Vec<ManualIncluded>)> {
    let config = normalize(config)?;
    let local_only = config["source"] == "local_only";
    let (mut result, matched_usages) = billing::reconcile_core(
        if local_only { &[] } else { rows },
        usage,
        details,
        start,
        end,
        mode,
        true,
        include_matched_json,
        include_detail_rows,
        true,
    )?;
    let matched: HashSet<i64> = matched_usages.iter().map(|r| r.usage_id).collect();
    let ambiguous: HashSet<i64> = array(&result["ambiguous_usage_ids"])
        .iter()
        .filter_map(Value::as_i64)
        .collect();
    let selected: HashSet<i64> = array(&config["ambiguous_usage_ids"])
        .iter()
        .filter_map(Value::as_i64)
        .collect();
    // Both `ambiguous` and `matched` are subsets of `usage` IDs, so membership in
    // their union already enforces that every selected ID belongs to this window.
    if selected
        .iter()
        .any(|id| !ambiguous.contains(id) && !matched.contains(id))
    {
        return Err(Error::invalid(
            "所选请求不属于本窗口的歧义或已匹配记录，请重新预览",
        ));
    }
    let mut rates = BTreeMap::new();
    let mut rate_strings = BTreeMap::new();
    for r in array(&config["rates"]) {
        let root = int(r, "account_id");
        if !roots.contains(&root) {
            return Err(Error::invalid("补计账号不属于本周期"));
        }
        let parsed = Decimal::parse(text(r, "rate"))?;
        rate_strings.insert(root, parsed.to_string());
        rates.insert(root, parsed);
    }
    let mut local_rows = Vec::with_capacity(usage.len().saturating_sub(matched.len()));
    let mut included_items = Vec::new();
    let mut weights = BTreeMap::<i64, Decimal>::new();
    let mut total = Decimal::zero();
    let mut summaries = BTreeMap::<i64, (usize, usize, Decimal, Decimal)>::new();
    for root in roots {
        summaries.insert(*root, (0, 0, Decimal::zero(), Decimal::zero()));
    }
    for u in usage.iter().filter(|u| !matched.contains(&u.id)) {
        let is_ambiguous = ambiguous.contains(&u.id);
        let has_rate = rates.contains_key(&u.root_id);
        let is_selected = selected.contains(&u.id);
        if is_selected && !has_rate {
            return Err(Error::invalid("请先填写所选歧义请求所属账号的倍率"));
        }
        let enabled = has_rate && (!is_ambiguous || is_selected);
        let raw = Decimal::parse(&u.amount)?;
        let amount = if enabled {
            raw.multiply(&rates[&u.root_id])
        } else {
            Decimal::zero()
        };
        let amount_str = amount.to_string();
        if enabled {
            weights
                .entry(u.user_id)
                .or_insert_with(Decimal::zero)
                .add(&amount);
            total.add(&amount);
        }
        let summary = summaries
            .get_mut(&u.root_id)
            .ok_or_else(Error::unavailable)?;
        summary.0 += 1;
        summary.1 += usize::from(!enabled);
        summary.2.add(&raw);
        summary.3.add(&amount);
        if enabled {
            included_items.push((u.root_id, u.user_id, amount));
        }
        local_rows.push(LocalUnmatchedRef {
            account_id: u.root_id,
            amount: amount_str,
            created_at: &u.created_at,
            included: enabled,
            local_amount: &u.amount,
            model: details
                .get(&u.id)
                .and_then(|d| d.model.as_deref())
                .unwrap_or(""),
            rate: rate_strings.get(&u.root_id).map(String::as_str),
            reason: if is_ambiguous { "ambiguous" } else { "missing" },
            source_account_id: u.account_id,
            usage_id: u.id,
            user_id: u.user_id,
        });
    }
    local_rows.sort_by_key(|r| r.usage_id);
    let can_confirm = if local_only {
        total.positive()
    } else {
        let matched_amt = Decimal::parse(text(&result, "matched_amount"))?;
        let upstream_total = Decimal::parse(text(&result, "total"))?;
        let has_manual = total.positive();
        let valid_upstream_basis =
            mode != "proportional" || !upstream_total.positive() || matched_amt.positive();
        valid_upstream_basis && (matched_amt.positive() || has_manual)
    };
    let matching_digest = text(&result, "digest").to_owned();
    let manual_digest = digest_typed(&ManualDigestRef {
        basis: Sorted(&config),
        end,
        local: &local_rows,
        matching: &matching_digest,
        mode,
        rules: "manual-billing-v1",
        start,
        usage,
    });
    result["manual_basis"] = config;
    result["manual_weights"] = json!(
        weights
            .into_iter()
            .map(|(id, v)| (id.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>()
    );
    result["manual_summary"] = json!({"source":if local_only{"local_only"}else{"upstream"},"amount":total.to_string(),"accounts":summaries.into_iter().map(|(id,(count,excluded,raw,amount))|json!({"account_id":id,"rate":rate_strings.get(&id),"request_count":count,"excluded_count":excluded,"local_amount":raw.to_string(),"amount":amount.to_string()})).collect::<Vec<_>>()});
    if include_detail_rows {
        result["local_unmatched"] = serde_json::to_value(&local_rows)?;
    }
    result["can_confirm"] = json!(can_confirm);
    result["rules_version"] = json!("manual-billing-v1");
    let base = if local_only {
        Decimal::zero()
    } else if mode == "matched_only" {
        Decimal::parse(text(&result, "matched_amount"))?
    } else {
        Decimal::parse(text(&result, "total"))?
    };
    let mut charge = base;
    charge.add(&total);
    let fen = charge.fen_half_up()?;
    if fen > 999_999_999_999 {
        return Err(Error::invalid("补计后金额超出上限"));
    }
    result["upstream_total_fen"] = if local_only {
        Value::Null
    } else {
        result["cost_fen"].clone()
    };
    result["cost_fen"] = json!(fen);
    result["billable_cost_fen"] = json!(fen);
    result
        .as_object_mut()
        .ok_or_else(Error::unavailable)?
        .remove("ambiguous_usage_ids");
    result["digest"] = json!(manual_digest);
    if local_only {
        result["total"] = Value::Null;
    }
    Ok((result, matched_usages, included_items))
}

pub fn allocations(result: &Value, creditor: i64) -> Result<Value> {
    if result["can_confirm"] != true {
        return Ok(json!([]));
    }
    let local_only = result["manual_basis"]["source"] == "local_only";
    let matched_dec = if local_only {
        Decimal::zero()
    } else {
        Decimal::parse(text(result, "matched_amount"))?
    };
    let use_factor =
        !local_only && result["allocation_mode"] == "proportional" && matched_dec.positive();
    let total_dec = if use_factor {
        Decimal::parse(text(result, "total"))?
    } else {
        Decimal::zero()
    };

    let mut numer_dec = BTreeMap::<i64, Decimal>::new();
    if !local_only && let Some(weights) = result["weights"].as_object() {
        for (id, v) in weights {
            let uid = id.parse::<i64>().map_err(|_| Error::invalid("用户无效"))?;
            let w = Decimal::parse(v.as_str().unwrap_or(""))?;
            let term = if use_factor {
                w.multiply(&total_dec)
            } else {
                w
            };
            numer_dec.insert(uid, term);
        }
    }
    if let Some(weights) = result["manual_weights"].as_object() {
        for (id, v) in weights {
            let uid = id.parse::<i64>().map_err(|_| Error::invalid("用户无效"))?;
            let m = Decimal::parse(v.as_str().unwrap_or(""))?;
            let term = if use_factor {
                m.multiply(&matched_dec)
            } else {
                m
            };
            numer_dec
                .entry(uid)
                .or_insert_with(Decimal::zero)
                .add(&term);
        }
    }
    numer_dec.retain(|_, v| v.positive());
    if numer_dec.is_empty() {
        return Ok(json!([]));
    }
    let max_scale = numer_dec.values().map(Decimal::scale).max().unwrap_or(0);
    let (portions, denom): (Vec<(i64, BigInt)>, BigInt) = if use_factor {
        let s_m = matched_dec.scale();
        let m_coeff = matched_dec.coeff_bigint();
        if s_m >= max_scale {
            let factor = BigInt::from(10u8).pow((s_m - max_scale) as u32);
            (
                numer_dec
                    .iter()
                    .map(|(uid, d)| (*uid, d.scaled_bigint(max_scale) * &factor))
                    .collect(),
                m_coeff,
            )
        } else {
            let denom = m_coeff * BigInt::from(10u8).pow((max_scale - s_m) as u32);
            (
                numer_dec
                    .iter()
                    .map(|(uid, d)| (*uid, d.scaled_bigint(max_scale)))
                    .collect(),
                denom,
            )
        }
    } else if max_scale >= 0 {
        (
            numer_dec
                .iter()
                .map(|(uid, d)| (*uid, d.scaled_bigint(max_scale)))
                .collect(),
            BigInt::from(10u8).pow(max_scale as u32),
        )
    } else {
        let factor = BigInt::from(10u8).pow((-max_scale) as u32);
        (
            numer_dec
                .iter()
                .map(|(uid, d)| (*uid, d.scaled_bigint(max_scale) * &factor))
                .collect(),
            BigInt::one(),
        )
    };
    let mut total_numer = BigInt::zero();
    for (_, n) in &portions {
        total_numer += n;
    }
    if total_numer.is_zero() {
        return Ok(json!([]));
    }
    let target = round_cents_ratio(&total_numer, &denom)?;
    let scaled: Vec<(i64, BigInt)> = portions.iter().map(|(id, n)| (*id, n * 100u8)).collect();
    let amounts = integer_largest_remainder(&scaled, &denom, target)?;
    Ok(Value::Array(
        portions
            .iter()
            .map(|(id, n)| {
                json!({
                    "user_id": id,
                    "amount_fen": amounts[id],
                    "consumption": from_ratio_ints(n, &denom, 60).to_string(),
                    "share": from_ratio_ints(n, &total_numer, 28).to_string(),
                    "self_covered": *id == creditor,
                })
            })
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_manual_digest_and_integer_allocations_match_full_reconcile() {
        let start = "2026-01-01T00:00:00.000000+00:00";
        let end = "2026-01-02T00:00:00.000000+00:00";
        let ts = "2026-01-01T12:00:00.000000+00:00";
        let usage = vec![
            UsageRow {
                id: 1,
                account_id: 100,
                root_id: 100,
                user_id: 10,
                amount: "2.00".into(),
                created_at: ts.into(),
            },
            UsageRow {
                id: 2,
                account_id: 100,
                root_id: 100,
                user_id: 20,
                amount: "3.00".into(),
                created_at: ts.into(),
            },
        ];
        let details = BTreeMap::from([(
            1,
            RequestDetail {
                request_id: Some("r1".into()),
                model: Some("gpt-4o".into()),
                ..Default::default()
            },
        )]);
        let rows = vec![
            BillRow {
                row: 2,
                request_id: "r1".into(),
                model: "gpt-4o".into(),
                input_tokens: 10,
                output_tokens: 5,
                cache_read_tokens: 0,
                cache_creation_tokens: 0,
                amount: "3.00".into(),
                created_at: ts.into(),
            },
            BillRow {
                row: 3,
                request_id: "missing".into(),
                model: "gpt-4o".into(),
                input_tokens: 10,
                output_tokens: 5,
                cache_read_tokens: 0,
                cache_creation_tokens: 0,
                amount: "1.00".into(),
                created_at: ts.into(),
            },
        ];
        let cfg = json!({
            "source": "upstream",
            "rates": [{"account_id": 100, "rate": "0.5"}],
            "ambiguous_usage_ids": []
        });
        let full = reconcile(
            &rows,
            &usage,
            &details,
            start,
            end,
            "proportional",
            &cfg,
            &[100],
        )
        .unwrap();
        let (lean, matched, included) = reconcile_compact(
            &rows,
            &usage,
            &details,
            start,
            end,
            "proportional",
            &cfg,
            &[100],
            false,
        )
        .unwrap();
        assert_eq!(lean["digest"], full["digest"]);
        assert!(lean.get("local_unmatched").is_none());
        assert!(lean.get("unmatched").is_none());
        assert_eq!(matched.len(), 1);
        assert_eq!(included.len(), 1);
        assert_eq!(included[0].0, 100);
        assert_eq!(included[0].1, 20);
        assert_eq!(included[0].2.to_string(), "1.500");

        let shares = allocations(&full, 10).unwrap();
        let arr = shares.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        // user 10: 3.00 * (4.00 / 3.00) = 4.00 -> 400 fen
        // user 20: 1.50 -> 150 fen
        assert_eq!(arr[0]["user_id"], 10);
        assert_eq!(arr[0]["amount_fen"], 400);
        assert_eq!(arr[0]["consumption"], "4");
        assert_eq!(arr[1]["user_id"], 20);
        assert_eq!(arr[1]["amount_fen"], 150);
        assert_eq!(arr[1]["consumption"], "1.5");
    }
}
