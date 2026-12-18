use crate::{
    error::{Error, Result},
    json::{array, int, is_sha256_hex, text},
    money::{valid_amount, valid_decimal_ascii},
    time,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn required(v: &Value, k: &str) -> Result<()> {
    if v.get(k).is_none() {
        return Err(Error::invalid(format!("缺少必填字段：{k}")));
    }
    Ok(())
}
fn string(v: &Value, k: &str, min: usize, max: usize) -> Result<()> {
    required(v, k)?;
    let Some(s) = v[k].as_str() else {
        return Err(Error::invalid(format!("字段 {k} 必须是文本")));
    };
    let count = s.chars().count();
    if count < min {
        return Err(Error::invalid(format!(
            "字段 {k} 长度不能少于 {min} 个字符"
        )));
    }
    if count > max {
        return Err(Error::invalid(format!(
            "字段 {k} 长度不能超过 {max} 个字符"
        )));
    }
    Ok(())
}
fn positive(v: &mut Value, k: &str) -> Result<()> {
    required(v, k)?;
    if let Some(s) = v[k].as_str()
        && let Ok(i) = s.parse::<i64>()
    {
        v[k] = json!(i);
    }
    if v[k].as_i64().is_none_or(|i| i < 1) {
        return Err(Error::invalid(format!("字段 {k} 必须是正整数")));
    }
    Ok(())
}
fn choice(v: &Value, k: &str, values: &[&str], nullable: bool) -> Result<()> {
    if nullable && v[k].is_null() {
        return Ok(());
    }
    if values.contains(&text(v, k)) {
        return Ok(());
    }
    Err(Error::invalid(format!("字段 {k} 取值无效")))
}
fn amount(v: &Value, k: &str) -> Result<()> {
    string(v, k, 0, usize::MAX)?;
    if !valid_amount(text(v, k)) {
        return Err(Error::invalid("金额须为非负数，最多两位小数"));
    }
    Ok(())
}
fn percent(v: &Value, k: &str) -> Result<()> {
    string(v, k, 0, usize::MAX)?;
    if !valid_decimal_ascii(text(v, k), 3, 2, false) {
        return Err(Error::invalid("比例须为非负数，最多两位小数"));
    }
    Ok(())
}
fn sha256(v: &Value, k: &str) -> Result<()> {
    string(v, k, 0, usize::MAX)?;
    if !is_sha256_hex(text(v, k)) {
        return Err(Error::invalid("摘要格式无效"));
    }
    Ok(())
}
fn date_time(s: &str) -> Result<String> {
    time::instant(s)
}
fn ids(v: &Value, k: &str, min: usize) -> Result<()> {
    let Some(values) = v[k].as_array() else {
        return Err(Error::invalid("请选择不同的有效记录"));
    };
    if values.len() < min || values.len() > 100 {
        return Err(Error::invalid("记录数量无效"));
    }
    let unique = values
        .iter()
        .filter_map(Value::as_i64)
        .collect::<BTreeSet<_>>();
    if unique.len() != values.len() || unique.iter().any(|i| *i < 1) {
        return Err(Error::invalid("请选择不同的有效记录"));
    }
    Ok(())
}
fn normalize_vendor(kind: &str, mut v: Value) -> Result<Value> {
    let fields: &[&str] = match kind {
        "create-vendor" => &[
            "name",
            "cost",
            "creditor_id",
            "account_ids",
            "start",
            "start_mode",
        ],
        "add-vendor-members" => &["version", "period_version", "account_ids"],
        "renew-vendor" => &["version", "period_version", "cost", "creditor_id"],
        "archive-vendor" | "void-vendor" => &["version"],
        "edit-vendor-period" => &[
            "version",
            "cost",
            "creditor_id",
            "start",
            "start_mode",
            "cost_source",
            "members",
        ],
        "vendor-start-confirm" => &["version", "start", "members"],
        "vendor-member" => &["cycle_id", "version"],
        "vendor-renewal" => &["period_id", "version", "cost", "creditor_id"],
        _ => return Err(Error::invalid("账号组操作无效")),
    };
    let obj = v
        .as_object()
        .ok_or_else(|| Error::invalid("请求必须是对象"))?;
    for key in obj.keys() {
        if !fields.contains(&key.as_str()) {
            return Err(Error::invalid(format!("不支持的字段：{key}")));
        }
    }
    if fields.contains(&"start_mode") && v.get("start_mode").is_none() {
        v["start_mode"] = json!("exact");
    }
    for k in fields {
        let optional = matches!(
            (kind, *k),
            ("add-vendor-members", "period_version") | ("edit-vendor-period", "cost_source")
        );
        if !optional {
            required(&v, k)?;
        }
    }
    if fields.contains(&"cost_source") && v.get("cost_source").is_some() {
        choice(&v, "cost_source", &["manual"], true)?;
    }
    if kind == "add-vendor-members" && v.get("period_version").is_none() {
        v["period_version"] = Value::Null;
    }
    if fields.contains(&"period_version") && !v["period_version"].is_null() {
        positive(&mut v, "period_version")?;
    }
    for k in ["version", "creditor_id", "cycle_id", "period_id"] {
        if fields.contains(&k) {
            positive(&mut v, k)?;
        }
    }
    if fields.contains(&"name") {
        string(&v, "name", 1, 120)?;
    }
    if fields.contains(&"cost") {
        amount(&v, "cost")?;
    }
    if fields.contains(&"start") {
        string(&v, "start", 1, 100)?;
        v["start"] = json!(date_time(text(&v, "start"))?);
    }
    if fields.contains(&"start_mode") {
        choice(
            &v,
            "start_mode",
            &["exact", "minute_estimate", "date_estimate"],
            false,
        )?;
    }
    if fields.contains(&"members") && v.get("members").is_some() {
        let rows = v["members"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 100)
            .ok_or_else(|| Error::invalid("成员数量无效"))?;
        let rows = rows
            .iter()
            .cloned()
            .map(|r| normalize_vendor("vendor-member", r))
            .collect::<Result<Vec<_>>>()?;
        if rows
            .iter()
            .map(|r| int(r, "cycle_id"))
            .collect::<BTreeSet<_>>()
            .len()
            != rows.len()
        {
            return Err(Error::invalid("成员重复"));
        }
        v["members"] = json!(rows);
    }
    if v.get("account_ids").is_some() {
        ids(&v, "account_ids", 1)?;
    }
    Ok(v)
}
fn optional_text(v: &mut Value, k: &str, max: usize, valid: fn(char) -> bool) -> Result<()> {
    match v.get(k) {
        None | Some(Value::Null) => v[k] = Value::Null,
        Some(Value::String(raw)) => {
            let trimmed = raw.trim().to_owned();
            if trimmed.chars().count() > max || !trimmed.chars().all(valid) {
                return Err(Error::invalid(format!("字段 {k} 格式无效")));
            }
            v[k] = if trimmed.is_empty() {
                Value::Null
            } else {
                json!(trimmed)
            };
        }
        Some(_) => return Err(Error::invalid(format!("字段 {k} 必须是文本"))),
    }
    Ok(())
}
fn normalize_upstream_source(kind: &str, mut v: Value) -> Result<Value> {
    let fields: &[&str] = if kind == "upstream-source-delete" {
        &["version"]
    } else {
        &[
            "version",
            "kind",
            "base_url",
            "credential",
            "token_name",
            "user_id",
            "enabled",
        ]
    };
    let object = v
        .as_object()
        .ok_or_else(|| Error::invalid("请求必须是对象"))?;
    for key in object.keys() {
        if !fields.contains(&key.as_str()) {
            return Err(Error::invalid(format!("不支持的字段：{key}")));
        }
    }
    required(&v, "version")?;
    if kind == "upstream-source-delete" || !v["version"].is_null() {
        positive(&mut v, "version")?;
    }
    if kind == "upstream-source-delete" {
        return Ok(v);
    }
    required(&v, "kind")?;
    choice(&v, "kind", &["new_api", "sub2api_rate"], false)?;
    string(&v, "base_url", 1, 512)?;
    v["base_url"] = json!(text(&v, "base_url").trim());
    if !v.get("enabled").is_some_and(Value::is_boolean) {
        return Err(Error::invalid("字段 enabled 必须是布尔值"));
    }
    // The credential is never echoed: errors name the field only.
    optional_text(&mut v, "credential", 512, |c| c.is_ascii_graphic())?;
    if v["credential"].is_null()
        && let Some(object) = v.as_object_mut()
    {
        object.remove("credential");
    }
    optional_text(&mut v, "token_name", 128, |c| !c.is_control())?;
    optional_text(&mut v, "user_id", 64, |c| {
        c.is_ascii_alphanumeric() || c == '-' || c == '_'
    })?;
    Ok(v)
}
pub fn normalize(kind: &str, mut v: Value) -> Result<Value> {
    if kind == "vendor-bill-confirm" {
        return normalize("bill-confirm", v);
    }
    if matches!(kind, "upstream-source-save" | "upstream-source-delete") {
        return normalize_upstream_source(kind, v);
    }
    if matches!(
        kind,
        "create-vendor"
            | "add-vendor-members"
            | "renew-vendor"
            | "archive-vendor"
            | "void-vendor"
            | "edit-vendor-period"
            | "vendor-start-confirm"
            | "vendor-member"
            | "vendor-renewal"
    ) {
        return normalize_vendor(kind, v);
    }
    if !v.is_object() {
        return Err(Error::invalid("请求必须是对象"));
    }
    let (fields, defaults): (&[&str], Value) = match kind {
        "create" => (
            &[
                "account_id",
                "name",
                "cost",
                "creditor_id",
                "start",
                "start_mode",
                "cost_kind",
            ],
            json!({"start":null,"start_mode":"exact","cost_kind":"exact"}),
        ),
        "edit" => (
            &[
                "account_id",
                "name",
                "cost",
                "creditor_id",
                "start",
                "start_mode",
                "cost_kind",
                "cost_source",
                "version",
            ],
            json!({"start":null,"start_mode":"exact","cost_kind":null}),
        ),
        "start-confirm" => (
            &["version", "start", "method", "source_usage_id"],
            json!({"source_usage_id":null}),
        ),
        "free" => (&["name", "version"], json!({"version":null})),
        "upgrade-paid" => (
            &["name", "cost", "creditor_id", "cost_kind", "version"],
            json!({"cost_kind":"exact"}),
        ),
        "preview" => (
            &["ids", "expense_ids", "end"],
            json!({"ids":[],"expense_ids":[]}),
        ),
        "create-expense" => (
            &[
                "name",
                "cost",
                "incurred_on",
                "creditor_id",
                "allocation_mode",
                "members",
            ],
            json!({"allocation_mode":"equal"}),
        ),
        "edit-expense" => (
            &[
                "name",
                "cost",
                "incurred_on",
                "creditor_id",
                "allocation_mode",
                "members",
                "version",
            ],
            json!({"allocation_mode":"equal"}),
        ),
        "bill-preview" => (
            &[
                "version",
                "end",
                "csv",
                "file_name",
                "import_id",
                "allocation_mode",
            ],
            json!({"csv":null,"file_name":"usage.csv","import_id":null,"allocation_mode":null}),
        ),
        "vendor-bill-preview" => (
            &[
                "version",
                "end",
                "csv",
                "file_name",
                "import_id",
                "allocation_mode",
                "manual_basis",
            ],
            json!({"csv":null,"file_name":"usage.csv","import_id":null,"allocation_mode":null}),
        ),
        "bill-confirm" => (&["version", "preview_id"], json!({})),
        "settle" => (
            &[
                "preview_id",
                "renewals",
                "delete_cycle_ids",
                "delete_scopes",
                "vendor_renewals",
            ],
            json!({"renewals":[],"delete_cycle_ids":[]}),
        ),
        "transition" => (&["action", "version"], json!({})),
        "netting-payment" => (
            &["user_a", "user_b", "digest", "note", "reference"],
            json!({}),
        ),
        "delete-retry" => (&["version", "scope_digest"], json!({})),
        "delete-cancel" => (&["version"], json!({})),
        "renewal" => (
            &["cycle_id", "cost", "creditor_id", "cost_kind"],
            json!({"cost_kind":null}),
        ),
        "member" => (&["user_id", "percent"], json!({"percent":null})),
        _ => return Ok(json!({})),
    };
    let Some(object) = v.as_object() else {
        return Err(Error::invalid("请求必须是对象"));
    };
    for k in object.keys() {
        if !fields.contains(&k.as_str()) {
            return Err(Error::invalid(format!("不支持的字段：{k}")));
        }
    }
    let Some(defaults) = defaults.as_object() else {
        return Err(Error::unavailable());
    };
    for (k, val) in defaults {
        if v.get(k).is_none() {
            v[k] = val.clone();
        }
    }
    for k in fields {
        if !matches!(
            (kind, *k),
            ("netting-payment", "note" | "reference")
                | ("settle", "delete_scopes" | "vendor_renewals")
                | ("delete-retry", "scope_digest")
                | ("vendor-bill-preview", "manual_basis")
                | ("edit", "cost_source")
        ) {
            required(&v, k)?;
        }
    }
    for k in [
        "account_id",
        "creditor_id",
        "cycle_id",
        "user_id",
        "user_a",
        "user_b",
        "version",
        "source_usage_id",
        "import_id",
    ] {
        if fields.contains(&k)
            && !(v[k].is_null()
                && (["source_usage_id", "import_id"].contains(&k) || kind == "free"))
        {
            positive(&mut v, k)?;
        }
    }
    if fields.contains(&"name") {
        string(&v, "name", 1, 120)?;
    }
    if fields.contains(&"cost") {
        amount(&v, "cost")?;
    }
    if fields.contains(&"cost_kind") {
        choice(
            &v,
            "cost_kind",
            &["exact"],
            matches!(kind, "edit" | "renewal"),
        )?;
    }
    if fields.contains(&"cost_source") {
        choice(&v, "cost_source", &["manual", "upstream_feed"], true)?;
    }
    if fields.contains(&"start_mode") {
        choice(
            &v,
            "start_mode",
            &[
                "exact",
                "date_estimate",
                "minute_estimate",
                "earliest_usage",
            ],
            false,
        )?;
    }
    if fields.contains(&"method") {
        choice(&v, "method", &["provided_time", "first_usage_after"], false)?;
    }
    for k in ["start", "end"] {
        if fields.contains(&k) && !v[k].is_null() {
            string(&v, k, 1, 100)?;
            v[k] = json!(date_time(text(&v, k))?);
        }
    }
    if fields.contains(&"preview_id") {
        string(&v, "preview_id", 1, 64)?;
    }
    match kind {
        "preview" => {
            ids(&v, "ids", 0)?;
            ids(&v, "expense_ids", 0)?;
            if array(&v["ids"]).is_empty() && array(&v["expense_ids"]).is_empty() {
                return Err(Error::invalid("请选择周期或固定费用"));
            }
        }
        "create-expense" | "edit-expense" => {
            choice(&v, "allocation_mode", &["equal", "custom"], false)?;
            let date = time::parse_date(text(&v, "incurred_on"))
                .ok_or_else(|| Error::invalid("费用日期无效"))?;
            v["incurred_on"] = json!(time::format_date(date));
            let members = v["members"]
                .as_array()
                .ok_or_else(|| Error::invalid("参与用户无效"))?;
            if members.is_empty() || members.len() > 500 {
                return Err(Error::invalid("参与用户数量无效"));
            }
            v["members"] = json!(
                members
                    .iter()
                    .cloned()
                    .map(|m| normalize("member", m))
                    .collect::<Result<Vec<_>>>()?
            );
        }
        "member" => {
            if !v["percent"].is_null() {
                percent(&v, "percent")?;
            }
        }
        "bill-preview" | "vendor-bill-preview" => {
            choice(
                &v,
                "allocation_mode",
                &["proportional", "matched_only"],
                true,
            )?;
            string(&v, "file_name", 0, 200)?;
            if !v["csv"].is_null() {
                let Some(s) = v["csv"].as_str() else {
                    return Err(Error::invalid("字段 csv 必须是文本"));
                };
                if s.len() > 10 * 1024 * 1024 {
                    return Err(Error::invalid("CSV 内容不能超过 10 MiB"));
                }
            }
        }
        "settle" => {
            if let Some(rows) = v.get("vendor_renewals") {
                let rows = rows
                    .as_array()
                    .filter(|r| r.len() <= 100)
                    .ok_or_else(|| Error::invalid("账号组续费数据无效"))?;
                let rows = rows
                    .iter()
                    .cloned()
                    .map(|r| normalize_vendor("vendor-renewal", r))
                    .collect::<Result<Vec<_>>>()?;
                if rows
                    .iter()
                    .map(|r| int(r, "period_id"))
                    .collect::<BTreeSet<_>>()
                    .len()
                    != rows.len()
                {
                    return Err(Error::invalid("账号组续费重复"));
                }
                v["vendor_renewals"] = json!(rows);
            }
            ids(&v, "delete_cycle_ids", 0)?;
            if let Some(scopes) = v.get("delete_scopes") {
                let scopes = scopes
                    .as_object()
                    .filter(|m| m.len() <= 100)
                    .ok_or_else(|| Error::invalid("删除范围无效"))?;
                let delete_ids = array(&v["delete_cycle_ids"]);
                if scopes.len() != delete_ids.len() {
                    return Err(Error::invalid("请确认每个账号的删除范围"));
                }
                for (key, value) in scopes {
                    if key
                        .parse::<i64>()
                        .ok()
                        .is_none_or(|id| key != &id.to_string() || !delete_ids.contains(&json!(id)))
                        || !value.as_str().is_some_and(is_sha256_hex)
                    {
                        return Err(Error::invalid("删除范围无效"));
                    }
                }
            }
            let r = v["renewals"]
                .as_array()
                .ok_or_else(|| Error::invalid("续期数据无效"))?;
            if r.len() > 100 {
                return Err(Error::invalid("续期数量无效"));
            }
            let r = r
                .iter()
                .cloned()
                .map(|r| normalize("renewal", r))
                .collect::<Result<Vec<_>>>()?;
            if r.iter()
                .map(|r| int(r, "cycle_id"))
                .collect::<BTreeSet<_>>()
                .len()
                != r.len()
            {
                return Err(Error::invalid("续期重复"));
            }
            v["renewals"] = json!(r);
            if array(&v["delete_cycle_ids"]).is_empty() {
                v.as_object_mut()
                    .ok_or_else(|| Error::invalid("请求必须是对象"))?
                    .remove("delete_cycle_ids");
            }
        }
        "transition" => choice(&v, "action", &["mark_paid"], false)?,
        "netting-payment" => {
            sha256(&v, "digest")?;
            for (key, max) in [("note", 500), ("reference", 128)] {
                if v.get(key).is_some() {
                    string(&v, key, 0, max)?;
                    if text(&v, key).chars().any(|c| {
                        c.is_control() && !(key == "note" && ['\n', '\r', '\t'].contains(&c))
                    }) {
                        return Err(Error::invalid("付款备注或凭证编号包含无效字符"));
                    }
                }
            }
        }
        "delete-retry" if v.get("scope_digest").is_some() => {
            sha256(&v, "scope_digest")?;
        }
        _ => {}
    }
    Ok(v)
}

pub fn legacy_signature_matches(
    stored: &str,
    action: &str,
    payload: &Value,
    raw: Option<&Value>,
) -> bool {
    let Some(obj) = payload.as_object() else {
        return false;
    };
    if !obj.contains_key("start") && !obj.contains_key("end") {
        return false;
    }
    if let Some(raw_obj) = raw.and_then(Value::as_object) {
        let mut candidate = payload.clone();
        let mut ok = true;
        for key in ["start", "end"] {
            if candidate.get(key).is_some_and(Value::is_string) {
                let source = raw_obj
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| text(&candidate, key));
                if let Some(legacy) = time::legacy_datetime(source) {
                    candidate[key] = json!(legacy);
                } else {
                    ok = false;
                }
            }
        }
        if ok && crate::json::digest(&json!([action, candidate])) == stored {
            return true;
        }
    }
    for use_local_offset in [false, true] {
        let mut candidate = payload.clone();
        let mut changed = false;
        for key in ["start", "end"] {
            if candidate.get(key).is_some_and(Value::is_string) {
                let current = text(&candidate, key);
                let legacy = if use_local_offset {
                    time::parse(current)
                        .ok()
                        .map(|d| time::format_legacy_offset(d.to_offset(time::LOCAL_OFFSET)))
                } else {
                    time::legacy_datetime(current)
                };
                if let Some(legacy) = legacy {
                    candidate[key] = json!(legacy);
                    changed = true;
                }
            }
        }
        if changed && crate::json::digest(&json!([action, candidate])) == stored {
            return true;
        }
    }
    false
}

pub fn query_choices(
    query: &std::collections::BTreeMap<String, String>,
    fields: &[(&str, &[&str])],
) -> Result<()> {
    for (name, values) in fields {
        if let Some(value) = query.get(*name)
            && !values.contains(&value.as_str())
        {
            return Err(Error::invalid(format!("查询参数 {name} 取值无效")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_cost_source_is_optional_and_preserves_existing_edit_payloads() {
        let payload = json!({
            "account_id": 100, "name": "Fixture cycle", "cost": "10.00",
            "creditor_id": 2, "version": 1,
        });
        let normalized = normalize("edit", payload.clone()).unwrap();
        assert_eq!(
            normalized,
            json!({
                "account_id": 100, "name": "Fixture cycle", "cost": "10.00",
                "creditor_id": 2, "version": 1,
                "start": null, "start_mode": "exact", "cost_kind": null,
            })
        );
        let mut local = payload;
        local["cost_source"] = json!("manual");
        assert_eq!(
            normalize("edit", local.clone()).unwrap()["cost_source"],
            "manual"
        );
        for invalid in [json!("upstream_bill"), json!("manual_bill"), json!(true)] {
            local["cost_source"] = invalid;
            let error = normalize("edit", local.clone()).unwrap_err();
            assert_eq!(error.status, 422);
            assert!(error.message.contains("cost_source"));
        }
    }

    #[test]
    fn malformed_objects_return_errors() {
        for value in [Value::Null, json!([]), json!(42), json!("object")] {
            let error = normalize("create", value).unwrap_err();
            assert_eq!(error.status, 422);
            assert_eq!(error.message, "请求必须是对象");
        }
        let error = normalize(
            "create-expense",
            json!({
                "name": "Fixture", "cost": "1.00", "incurred_on": "2026-01-01",
                "creditor_id": 1, "members": [null]
            }),
        )
        .unwrap_err();
        assert_eq!(error.status, 422);
        assert_eq!(error.message, "请求必须是对象");
    }

    #[test]
    fn cached_patterns_preserve_validation_boundaries_and_chinese_messages() {
        for value in ["0", "100", "9999999999.99", "0.01"] {
            amount(&json!({"cost": value}), "cost").unwrap();
        }
        for value in ["01", "-1", "1.001", "10000000000", "1\n"] {
            let error = amount(&json!({"cost": value}), "cost").unwrap_err();
            assert_eq!(error.status, 422);
            assert_eq!(error.message, "金额须为非负数，最多两位小数");
        }
        for value in ["0", "33.33", "100.00", "999.99"] {
            normalize("member", json!({"user_id": 1, "percent": value})).unwrap();
        }
        for value in ["0.001", "1000", "01"] {
            assert!(normalize("member", json!({"user_id": 1, "percent": value})).is_err());
        }
        for kind in ["netting-payment", "delete-retry"] {
            let key = if kind == "netting-payment" {
                "digest"
            } else {
                "scope_digest"
            };
            let payload = if kind == "netting-payment" {
                json!({"user_a": 1, "user_b": 2, key: "a".repeat(64)})
            } else {
                json!({"version": 1, key: "a".repeat(64)})
            };
            normalize(kind, payload.clone()).unwrap();
            for invalid in ["a".repeat(63), "a".repeat(65), "A".repeat(64)] {
                let mut invalid_payload = payload.clone();
                invalid_payload[key] = json!(invalid);
                let error = normalize(kind, invalid_payload).unwrap_err();
                assert_eq!(error.status, 422);
                assert!(
                    error.message.contains("摘要") || error.message.contains("长度"),
                    "unexpected message: {}",
                    error.message
                );
            }
        }
    }

    #[test]
    fn legacy_signature_matches_pre_upgrade_datetime_formats_and_rejects_mismatches() {
        let raw = json!({
            "account_id": 100,
            "name": "Cross-upgrade cycle",
            "cost": "10.00",
            "creditor_id": 2,
            "start": "2026-01-01T08:00:00+08:00",
            "start_mode": "exact",
        });
        let legacy_payload = json!({
            "account_id": 100,
            "name": "Cross-upgrade cycle",
            "cost": "10.00",
            "creditor_id": 2,
            "start": "2026-01-01T08:00:00+08:00",
            "start_mode": "exact",
            "cost_kind": "exact",
        });
        let stored_sig = crate::json::digest(&json!(["create", legacy_payload]));
        let normalized = normalize("create", raw.clone()).unwrap();
        assert_eq!(normalized["start"], "2026-01-01T00:00:00.000000+00:00");
        assert!(legacy_signature_matches(
            &stored_sig,
            "create",
            &normalized,
            Some(&raw)
        ));
        assert!(legacy_signature_matches(
            &stored_sig,
            "create",
            &normalized,
            None
        ));

        // Arbitrary non-+08:00 offset preserved via raw HTTP body
        let raw_ny = json!({
            "version": 1,
            "start": "2025-12-31T19:00:00.125-05:00",
            "method": "provided_time",
        });
        let legacy_ny = json!({
            "version": 1,
            "start": "2025-12-31T19:00:00.125000-05:00",
            "method": "provided_time",
            "source_usage_id": null,
        });
        let sig_ny = crate::json::digest(&json!(["start-confirm:7", legacy_ny]));
        let norm_ny = normalize("start-confirm", raw_ny.clone()).unwrap();
        assert!(legacy_signature_matches(
            &sig_ny,
            "start-confirm:7",
            &norm_ny,
            Some(&raw_ny)
        ));

        // Different instant or different amount must never match
        let raw_shifted = json!({
            "account_id": 100,
            "name": "Cross-upgrade cycle",
            "cost": "10.00",
            "creditor_id": 2,
            "start": "2026-01-01T08:00:01+08:00",
            "start_mode": "exact",
        });
        let norm_shifted = normalize("create", raw_shifted.clone()).unwrap();
        assert!(!legacy_signature_matches(
            &stored_sig,
            "create",
            &norm_shifted,
            Some(&raw_shifted)
        ));
    }
}
