use crate::{
    compat::{
        account_version, datetime, float, future, integer, operation_versions, parse_datetime,
        pick, string, truthy,
    },
    db::{Database, Param},
    error::{Error, Result},
    oauth_state::OAuthState,
    security::{clean, safe_error, safe_error_body_limited},
    sql,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub fn settings_capabilities(row: &Value) -> Value {
    let extra = &row["extra"];
    let inherited = truthy(&row["parent_account_id"]) || truthy(&extra["parent_account_id"]);
    let passthrough = row["platform"] == "openai"
        && ["openai_passthrough", "openai_oauth_passthrough"]
            .into_iter()
            .any(|k| extra[k] == true || extra[k] == "true")
        && !(extra["openai_passthrough_model_filter"] == true
            || extra["openai_passthrough_model_filter"] == "true");
    let reason = if inherited {
        "继承母账号凭据，不能独立修改模型配置"
    } else if passthrough {
        "透传模式会绕过模型配置"
    } else {
        ""
    };
    let mut sync = matches!(
        string(&row["platform"]),
        "openai"
            | "grok"
            | "anthropic"
            | "gemini"
            | "antigravity"
            | "kimi"
            | "zhipu"
            | "deepseek"
            | "opencode"
            | "opencode_go"
    );
    if row["platform"] != "antigravity" && !matches!(string(&row["type"]), "oauth" | "apikey")
        || row["platform"] == "gemini"
            && row["type"] == "oauth"
            && truthy(&row["model_sync_project"])
    {
        sync = false;
    }
    json!({"priority":{"editable":true,"reason":""},"concurrency":{"editable":true,"reason":""},"load_factor":{"editable":true,"reason":""},
        "model_config":{"editable":reason.is_empty(),"reason":reason},"proxy":{"editable":!inherited,"reason":if inherited {"代理继承母账号，不能独立修改"} else {""}},
        "sync_models":{"editable":sync && !inherited,"reason":if inherited {"请在母账号同步模型"} else if sync {""} else {"该账号不支持上游模型同步"}}})
}
pub fn recoverable(row: &Value, at: DateTime<Utc>) -> bool {
    row["status"] == "error"
        || [
            "rate_limit_reset_at",
            "overload_until",
            "temp_unschedulable_until",
        ]
        .into_iter()
        .any(|k| future(&row[k], at))
        || row["extra"]["model_rate_limits"]
            .as_object()
            .is_some_and(|v| {
                v.values()
                    .any(|v| v.is_object() && future(&v["rate_limit_reset_at"], at))
            })
}

pub(crate) fn account_dto_with_versions(
    row: &Value,
    at: DateTime<Utc>,
    precomputed_versions: Option<(String, Value)>,
) -> Value {
    let mut value = pick(
        row,
        &[
            "id",
            "name",
            "platform",
            "type",
            "status",
            "schedulable",
            "updated_at",
            "group_ids",
            "priority",
            "concurrency",
            "load_factor",
            "last_success_at",
            "last_called_at",
            "last_error_at",
            "last_error_id",
            "last_error_code",
            "last_error_status",
        ],
    );
    if row["type"] == "apikey" {
        if let Some(parent) = integer(&row["parent_account_id"])
            .or_else(|| integer(&row["extra"]["parent_account_id"]))
            .filter(|id| *id > 0)
        {
            value["parent_account_id"] = parent.into();
        }
    }
    value["name"] = clean(&row["name"], 160).into();
    value["priority"] = integer(&value["priority"]).unwrap_or(0).into();
    if value["load_factor"].is_string() {
        value["load_factor"] = json!(float(&value["load_factor"]));
    }
    for key in [
        "updated_at",
        "last_success_at",
        "last_called_at",
        "last_error_at",
    ] {
        if let Some(time) = parse_datetime(&value[key]) {
            value[key] = datetime(time).into();
        }
    }
    value["settings_capabilities"] = settings_capabilities(row);
    value["group_ids"] = row["group_ids"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into();
    value["usage_windows"] = Value::Null;
    value["recovery_selectable"] = json!(
        row["platform"] == "openai"
            && row["type"] == "oauth"
            && !truthy(&row["parent_account_id"])
            && !truthy(&row["extra"]["parent_account_id"])
    );
    value["recoverable"] = recoverable(row, at).into();
    value["error_message"] = safe_error(
        if truthy(&row["last_error_message"]) {
            &row["last_error_message"]
        } else {
            &row["error_message"]
        },
        600,
    )
    .into();
    let mut reasons = vec![];
    if row["status"] != "active" {
        reasons.push(json!({"code":"status","label":if row["status"] == "error" {"认证异常"} else {"账号非 active"}}));
    }
    if row["schedulable"] != true {
        reasons.push(json!({"code":"disabled","label":"调度已关闭"}));
    }
    for (key, label) in [
        ("temp_unschedulable_until", "冷却中"),
        ("rate_limit_reset_at", "限流中"),
        ("overload_until", "过载保护"),
    ] {
        if future(&row[key], at) {
            reasons.push(
                json!({"code":key,"label":label,"until":parse_datetime(&row[key]).map(datetime)}),
            );
        }
    }
    if truthy(&row["expires_at"])
        && truthy(&row["auto_pause_on_expired"])
        && !future(&row["expires_at"], at)
    {
        reasons.push(json!({"code":"expired","label":"到期暂停"}));
    }
    if truthy(&row["needs_reauth"]) {
        reasons.push(json!({"code":"reauth","label":"需要重新认证"}));
    }
    value["available"] = reasons.is_empty().into();
    value["blockers"] = reasons.into();
    value["success_after_error"] = parse_datetime(&row["last_success_at"])
        .zip(parse_datetime(&row["last_error_at"]))
        .is_some_and(|(s, e)| s > e)
        .into();
    let (ver, op_ver) = match precomputed_versions {
        Some(pair) => pair,
        None => (account_version(row), operation_versions(row)),
    };
    value["version"] = ver.into();
    value["operation_versions"] = op_ver;
    value
}

pub fn account_dto_without_windows(row: &Value, at: DateTime<Utc>) -> Value {
    account_dto_with_versions(row, at, None)
}

pub fn group_dtos(rows: &[Value], memberships: &BTreeMap<i64, BTreeSet<i64>>) -> Vec<Value> {
    let fields = [
        "log_id",
        "account_id",
        "account_name",
        "model",
        "upstream_model",
        "called_at",
    ];
    let mut groups: Vec<Value> = vec![];
    let mut positions = BTreeMap::new();
    for row in rows {
        let id = integer(&row["id"]).unwrap_or(0);
        let position = *positions.entry(id).or_insert_with(|| {
            let position = groups.len();
            let mut group = pick(row, &["id", "name", "platform", "sort_order"]);
            group["name"] = clean(&group["name"], 160).into();
            for field in fields {
                group[field] = Value::Null;
            }
            group["recent_accounts"] = json!([]);
            groups.push(group);
            position
        });
        if integer(&row["account_id"])
            .is_some_and(|aid| memberships.get(&aid).is_some_and(|v| v.contains(&id)))
        {
            groups[position]["recent_accounts"]
                .as_array_mut()
                .unwrap()
                .push(pick(row, &fields));
        }
    }
    for group in &mut groups {
        let rows = group["recent_accounts"].as_array_mut().unwrap();
        rows.sort_by_key(|v| {
            std::cmp::Reverse((
                parse_datetime(&v["called_at"]),
                integer(&v["log_id"]).unwrap_or(0),
            ))
        });
        let mut seen = BTreeSet::new();
        rows.retain(|v| seen.insert(integer(&v["account_id"])));
        rows.truncate(3);
        for call in rows.iter_mut() {
            for field in ["account_name", "model", "upstream_model"] {
                call[field] = clean(&call[field], 160).into();
            }
            if let Some(time) = parse_datetime(&call["called_at"]) {
                call["called_at"] = datetime(time).into();
            }
        }
        if let Some(first) = rows.first().cloned() {
            group
                .as_object_mut()
                .unwrap()
                .extend(first.as_object().unwrap().clone());
        } else {
            for field in ["account_name", "model", "upstream_model"] {
                group[field] = String::new().into();
            }
        }
        group["upstream_response_model"] = clean(&group["upstream_response_model"], 160).into();
    }
    groups
}
pub fn error_dto(row: &Value, detail: bool) -> Value {
    let mut value = pick(
        row,
        &[
            "id",
            "account_id",
            "group_id",
            "created_at",
            "platform",
            "model",
            "requested_model",
            "upstream_model",
            "status_code",
            "upstream_status_code",
            "provider_error_code",
            "error_type",
            "request_id",
            "resolved",
            "account_name",
            "group_name",
            "error_owner",
            "error_phase",
            "error_source",
        ],
    );
    for (key, item) in value.as_object_mut().unwrap() {
        if key == "created_at" {
            if let Some(time) = parse_datetime(item) {
                *item = datetime(time).into();
            }
        } else if item.is_string() {
            *item = clean(item, 300).into();
        }
    }
    value["message"] = safe_error(
        if truthy(&row["upstream_error_message"]) {
            &row["upstream_error_message"]
        } else {
            &row["error_message"]
        },
        600,
    )
    .into();
    if detail {
        let (content, limited) =
            safe_error_body_limited(if truthy(&row["upstream_error_detail"]) {
                &row["upstream_error_detail"]
            } else {
                &row["error_body"]
            });
        value["content_limited"] = limited.into();
        value["content"] = content.into();
    }
    value
}
pub fn latest_completed_result(result: &Value, meta: &Value) -> Value {
    let error = string(&meta["last_error_code"]).trim();
    let error_at = parse_datetime(&meta["last_error_at"]);
    let success = parse_datetime(&meta["last_success_at"])
        .into_iter()
        .chain(parse_datetime(&result["queried_at"]))
        .max();
    if !error.is_empty() && error_at.is_some_and(|e| success.is_none_or(|s| e > s)) {
        json!({"success":false,"queried_at":error_at.map(datetime),"error_code":error})
    } else if result.is_object() {
        result.clone()
    } else {
        Value::Null
    }
}

#[derive(Clone)]
pub struct Queries {
    pub db: Database,
    pub oauth: OAuthState,
}
impl Queries {
    pub async fn accounts(&self) -> Result<Vec<Value>> {
        self.db
            .all_with_columns(sql::desktop_accounts_sql, &[])
            .await
    }
    pub(crate) async fn accounts_metadata(&self) -> Result<Vec<Value>> {
        self.db
            .all_with_columns(sql::desktop_accounts_metadata_sql, &[])
            .await
    }
    pub async fn account(&self, id: i64) -> Result<Value> {
        self.db
            .one_with_columns(
                |cols| sql::build_account_sql(cols, "", false, "AND a.id=$1"),
                &[id.into()],
            )
            .await?
            .ok_or_else(|| Error::new(404, "账号不存在"))
    }
    pub(crate) async fn account_metadata(&self, id: i64) -> Result<Value> {
        self.db
            .one_with_columns(
                |cols| sql::build_account_metadata_sql(cols, "", "AND a.id=$1"),
                &[id.into()],
            )
            .await?
            .ok_or_else(|| Error::new(404, "账号不存在"))
    }
    pub(crate) async fn private_account_metadata(&self, id: i64) -> Result<Value> {
        self.db
            .one_with_columns(
                |cols| sql::build_account_metadata_sql(cols, "a.credentials, ", "AND a.id=$1"),
                &[id.into()],
            )
            .await?
            .ok_or_else(|| Error::new(404, "账号不存在"))
    }
    pub(crate) async fn group_rows_fast(
        &self,
        accounts: &[Value],
        now: DateTime<Utc>,
    ) -> Result<Vec<Value>> {
        let mut member_counts: BTreeMap<i64, usize> = BTreeMap::new();
        for account in accounts {
            for gid in account["group_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(integer)
            {
                *member_counts.entry(gid).or_insert(0) += 1;
            }
        }
        let cutoff = now - chrono::Duration::days(30);
        let recent_rows = self
            .db
            .all(sql::DESKTOP_GROUP_RECENT_SQL, &[Param::Time(Some(cutoff))])
            .await?;
        let mut found: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
        let mut group_order: Vec<i64> = Vec::new();
        for row in &recent_rows {
            if let Some(gid) = integer(&row["id"]) {
                let entry = found.entry(gid).or_insert_with(|| {
                    group_order.push(gid);
                    BTreeSet::new()
                });
                if let Some(aid) = integer(&row["account_id"]) {
                    entry.insert(aid);
                }
            }
        }
        let sparse: Vec<i64> = group_order
            .into_iter()
            .filter(|gid| {
                let target = member_counts.get(gid).copied().unwrap_or(0).min(3);
                found.get(gid).map_or(0, BTreeSet::len) < target
            })
            .collect();
        if sparse.is_empty() {
            return Ok(recent_rows);
        }
        let fallback_rows = self
            .db
            .all(sql::DESKTOP_GROUP_FALLBACK_SQL, &[Param::Ints(sparse)])
            .await?;
        let mut fallback_by_group: BTreeMap<i64, Vec<Value>> = BTreeMap::new();
        for row in fallback_rows {
            if let Some(gid) = integer(&row["id"]) {
                fallback_by_group.entry(gid).or_default().push(row);
            }
        }
        let mut merged = Vec::with_capacity(recent_rows.len());
        let mut emitted_fallback = BTreeSet::new();
        for row in recent_rows {
            if let Some(gid) = integer(&row["id"]) {
                if let Some(replacement) = fallback_by_group.get(&gid) {
                    if emitted_fallback.insert(gid) {
                        merged.extend(replacement.iter().cloned());
                    }
                    continue;
                }
            }
            merged.push(row);
        }
        Ok(merged)
    }
    pub(crate) fn groups_from_rows(rows: &[Value], accounts: &[Value]) -> Vec<Value> {
        let memberships = accounts
            .iter()
            .filter_map(|a| {
                integer(&a["id"]).map(|id| {
                    (
                        id,
                        a["group_ids"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(integer)
                            .collect(),
                    )
                })
            })
            .collect();
        group_dtos(rows, &memberships)
    }
    pub async fn groups(&self, accounts: &[Value]) -> Result<Vec<Value>> {
        let rows = self.group_rows_fast(accounts, Utc::now()).await?;
        Ok(Self::groups_from_rows(&rows, accounts))
    }
    fn validate_error_category(category: Option<&str>) -> Result<()> {
        match category {
            None | Some("degradation") | Some("other") => Ok(()),
            _ => Err(Error::new(422, "未知错误分类")),
        }
    }
    pub async fn errors(
        &self,
        account: Option<i64>,
        before: Option<i64>,
        limit: usize,
        category: Option<&str>,
    ) -> Result<Value> {
        Self::validate_error_category(category)?;
        let mut params: Vec<Param> = Vec::with_capacity(3);
        if let Some(aid) = account {
            params.push(aid.into());
        }
        if let Some(cursor) = before {
            params.push(cursor.into());
        }
        params.push(((limit + 1) as i64).into());
        let has_account = account.is_some();
        let has_before = before.is_some();
        let rows = self
            .db
            .all_with_columns(
                |cols| {
                    sql::errors_list_sql(cols, category, has_account, has_before)
                        .expect("validated error category")
                },
                &params,
            )
            .await?;
        Ok(
            json!({"items":rows.iter().take(limit).map(|v|error_dto(v,false)).collect::<Vec<_>>(),"next_cursor":if rows.len() > limit {rows[limit-1]["id"].clone()} else {Value::Null}}),
        )
    }
    pub async fn error_detail(&self, id: i64, category: Option<&str>) -> Result<Value> {
        Self::validate_error_category(category)?;
        let row = self
            .db
            .one_with_columns(
                |cols| {
                    let filter = sql::category_error_where(category, cols)
                        .expect("validated error category");
                    let body = if cols.error_body {
                        "e.error_body"
                    } else {
                        "NULL::text AS error_body"
                    };
                    let detail = if cols.error_upstream_detail {
                        "e.upstream_error_detail"
                    } else {
                        "NULL::text AS upstream_error_detail"
                    };
                    std::borrow::Cow::Owned(format!(
                        "SELECT {},{body},{detail} FROM ops_error_logs e LEFT JOIN accounts a ON a.id=e.account_id LEFT JOIN groups g ON g.id=e.group_id WHERE {filter} AND e.id=$1",
                        sql::desktop_error_fields(cols)
                    ))
                },
                &[id.into()],
            )
            .await?
            .ok_or_else(|| Error::new(404, "错误记录不存在或已过保留期"))?;
        Ok(error_dto(&row, true))
    }
    pub async fn recoveries(&self, before: Option<i64>, limit: usize) -> Result<Value> {
        let state = self.oauth.shared_snapshot()?;
        let has_rows = state["recovery_history"]
            .as_object()
            .into_iter()
            .flat_map(|v| v.values())
            .any(|v| before.is_none_or(|b| integer(&v["id"]).unwrap_or(0) < b));
        let names: BTreeMap<i64, Value> = if !has_rows {
            BTreeMap::new()
        } else {
            self.db
                .all("SELECT id,name FROM accounts WHERE deleted_at IS NULL", &[])
                .await?
                .into_iter()
                .filter_map(|v| integer(&v["id"]).map(|id| (id, v["name"].clone())))
                .collect()
        };
        Self::project_recoveries(&state, before, limit, &names)
    }

    pub fn recoveries_with_names(
        &self,
        before: Option<i64>,
        limit: usize,
        names: &BTreeMap<i64, Value>,
    ) -> Result<Value> {
        let state = self.oauth.shared_snapshot()?;
        Self::project_recoveries(&state, before, limit, names)
    }

    fn project_recoveries(
        state: &Value,
        before: Option<i64>,
        limit: usize,
        names: &BTreeMap<i64, Value>,
    ) -> Result<Value> {
        // Keep the newest page plus its lookahead while scanning the saved history.
        let mut rows = Vec::with_capacity(limit + 1);
        for row in state["recovery_history"]
            .as_object()
            .into_iter()
            .flat_map(|v| v.values())
        {
            let id = integer(&row["id"]).unwrap_or(0);
            if before.is_some_and(|cursor| id >= cursor)
                || !integer(&row["account_id"]).is_some_and(|aid| names.contains_key(&aid))
            {
                continue;
            }
            let index = rows.partition_point(|(existing, _)| *existing >= id);
            if index <= limit {
                rows.insert(index, (id, row));
                rows.truncate(limit + 1);
            }
        }
        let items: Vec<_> = rows
            .iter()
            .take(limit)
            .map(|(_, row)| {
                let mut value = pick(
                    row,
                    &[
                        "id",
                        "account_id",
                        "test_completed_at",
                        "recovered_at",
                        "legacy",
                    ],
                );
                value["account_name"] = clean(
                    if truthy(&row["account_name"]) {
                        &row["account_name"]
                    } else {
                        names
                            .get(&integer(&row["account_id"]).unwrap_or(0))
                            .unwrap_or(&Value::Null)
                    },
                    160,
                )
                .into();
                value["model_id"] = clean(&row["model_id"], 160).into();
                if let Some(attempts) = row["attempt_count"].as_u64() {
                    value["attempt_count"] = attempts.into();
                }
                if row["kind"] == "quota_recovery" {
                    value["kind"] = "quota_recovery".into();
                }
                if row["kind"] == "connection_test" {
                    value["kind"] = "connection_test".into();
                    value["result_status"] = clean(&row["result_status"], 64).into();
                }
                let receipt = &row["reset_credit"];
                if row["kind"] == "reset_credit"
                    && row["legacy"] == false
                    && receipt.is_object()
                    && receipt["consumed"] == true
                    && matches!(
                        string(&receipt["verification_method"]),
                        "connection" | "model"
                    )
                    && [
                        &receipt["completed_at"],
                        &row["test_completed_at"],
                        &row["recovered_at"],
                    ]
                    .into_iter()
                    .all(|v| parse_datetime(v).is_some())
                {
                    value["kind"] = "reset_credit".into();
                    value["reset_credit"] = pick(
                        receipt,
                        &["consumed", "completed_at", "verification_method"],
                    );
                }
                value
            })
            .collect();
        Ok(
            json!({"next_cursor":if rows.len() > limit {items.last().map(|v|v["id"].clone()).unwrap_or(Value::Null)} else {Value::Null},"items":items}),
        )
    }
}
