use crate::{
    compat::{datetime, integer, parse_datetime, string, truthy},
    error::{Error, Result},
    oauth_queries::{QueryOptions, Source},
    runtime::Runtime,
};
use chrono::Timelike;
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};
use std::{
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

/// Tells new numbers from kept ones and from none at all. `asked` is when the
/// refresh began, in Unix seconds.
fn outcome(usage: &Value, native: bool, asked: i64) -> (&'static str, Value) {
    let quota = &usage["key_quota"];
    let failed = matches!(
        string(&usage["status"]),
        "error" | "authorization_required" | "unavailable"
    );
    if native && failed {
        return ("partial", usage["message"].clone());
    }
    match string(&quota["state"]) {
        "error" if native => ("partial", quota["error"].clone()),
        "error" if quota["stale"] == true => (
            "partial",
            format!("{}，仍显示上次的数字", string(&quota["error"])).into(),
        ),
        "error" => ("failed", quota["error"].clone()),
        "unsupported" if !native => ("unsupported", quota["error"].clone()),
        "ok" if truthy(&quota["error"]) => ("partial", quota["error"].clone()),
        // The site had no request left for this key.
        "ok" if integer(&quota["key_success_at"])
            .or_else(|| integer(&quota["success_at"]))
            .is_some_and(|read| read < asked) =>
        {
            (
                "partial",
                "该站点的查询次数暂已用完，仍显示上次的 Key 额度".into(),
            )
        }
        _ => ("success", Value::Null),
    }
}

impl Runtime {
    pub fn quota_progress(&self) -> Value {
        self.quota_batch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub async fn start_quota_refresh(self: &Arc<Self>, key: &str) -> Result<Value> {
        self.writable()?;
        // Serialize acceptance without holding a synchronous mutex over SQL.
        let _start = self.operations.submit_lock.lock().await;
        if self
            .quota_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|task| !task.is_finished())
        {
            return Ok(self.quota_progress());
        }
        let limit = self.config.concurrency()?.usage;
        let rows = self
            .db
            .all_with_columns(
                |cols| {
                    let parent_col = if cols.account_parent_id {
                        "nullif(parent_account_id::text,'')::bigint"
                    } else {
                        "NULL::bigint"
                    };
                    std::borrow::Cow::Owned(format!(
                        "SELECT id,name,platform,type,extra,{parent_col} AS parent_account_id FROM accounts WHERE deleted_at IS NULL AND type IN ('oauth','setup-token','apikey') ORDER BY id"
                    ))
                },
                &[],
            )
            .await?
            .into_iter()
            .filter(|row| {
                row["type"] == "apikey"
                    || row["type"] == "oauth"
                        && matches!(string(&row["platform"]), "openai" | "grok")
                    || !crate::account_usage::provider(row).is_empty()
            })
            .collect::<Vec<_>>();
        let batch = json!({"id":uuid::Uuid::new_v4().simple().to_string(),"status":"running","started_at":datetime(self.monitor.now()),"completed_at":null,
            "total":rows.len(),"completed":0,"items":rows.iter().map(|row|json!({"account_id":row["id"],"account_name":row["name"],"platform":row["platform"],"status":"pending"})).collect::<Vec<_>>()});
        *self.quota_batch.lock().unwrap_or_else(|e| e.into_inner()) = batch.clone();
        let runtime = self.clone();
        let key = key.to_owned();
        let requested = Instant::now();
        let asked = chrono::Utc::now().timestamp();
        let handle = self.actions.supervisor.spawn("quota_refresh", async move {
            let openai = Arc::new(tokio::sync::Semaphore::new(limit));
            let grok = Arc::new(tokio::sync::Semaphore::new(limit));
            let last_invalidated = Arc::new(std::sync::Mutex::new(None::<Instant>));
            stream::iter(rows.into_iter().enumerate().map(|(index, row)| {
                let runtime = runtime.clone();
                let key = key.clone();
                let last_invalidated = last_invalidated.clone();
                let capacity = if row["platform"] == "openai" {
                    openai.clone()
                } else {
                    grok.clone()
                };
                async move {
                    let _platform = capacity.acquire_owned().await;
                    let result = runtime
                        .refresh_quota_item(index, &row, &key, requested, asked)
                        .await;
                    runtime.quota_item(
                        index,
                        match result {
                            Ok(result) => result,
                            Err(error) => json!({
                                "status": "failed",
                                "error": crate::security::safe_error(&error.detail, 200),
                                "error_code": "quota_query_failed"
                            }),
                        },
                        true,
                    );
                    let should_invalidate = {
                        let mut last = last_invalidated.lock().unwrap_or_else(|e| e.into_inner());
                        match *last {
                            Some(at) if at.elapsed() < Duration::from_secs(1) => false,
                            _ => {
                                *last = Some(Instant::now());
                                true
                            }
                        }
                    };
                    if should_invalidate {
                        runtime.invalidate_snapshot();
                    }
                }
            }))
            .buffer_unordered(limit * 2)
            .collect::<Vec<_>>()
            .await;
            {
                let mut batch = runtime
                    .quota_batch
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                batch["status"] = "completed".into();
                batch["completed"] = batch["total"].clone();
                batch["completed_at"] = datetime(runtime.monitor.now()).into();
            }
            runtime.invalidate_snapshot();
        });
        *self.quota_task.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        Ok(batch)
    }
    fn quota_item(&self, index: usize, changes: Value, completed: bool) {
        let mut batch = self.quota_batch.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(item) = batch["items"].get_mut(index).and_then(Value::as_object_mut) {
            item.extend(changes.as_object().unwrap().clone());
        }
        if completed {
            batch["completed"] = (integer(&batch["completed"]).unwrap_or(0) + 1).into();
        }
    }
    async fn refresh_quota_item(
        &self,
        index: usize,
        original: &Value,
        key: &str,
        requested: Instant,
        asked: i64,
    ) -> Result<Value> {
        let id = integer(&original["id"]).ok_or_else(Error::invalid)?;
        if original["type"] != "oauth" || !crate::account_usage::provider(original).is_empty() {
            let _control = self.actions.locks.control(id).await;
            let live = self.usage_row(id, false).await?;
            if live["platform"] != original["platform"] || live["type"] != original["type"] {
                return Err(Error::new(409, "账号类型已变化"));
            }
            self.quota_item(index, json!({"status":"running"}), false);
            let native = !crate::account_usage::provider(&live).is_empty();
            let (_, usage) = self
                .account_usage_from_row_opts(live, key, true, false, false)
                .await?;
            let (status, error) = outcome(&usage, native, asked);
            return Ok(
                json!({"status":status,"queried_at":datetime(self.monitor.now()),"error":error,"usage":usage}),
            );
        }
        let mut lock_set = crate::account_locks::lock_ids(original);
        let (row, _lease, _budget) = loop {
            if self.closing.load(Ordering::Acquire) || self.actions.supervisor.is_stopping() {
                return Err(Error::new(503, "服务正在停止"));
            }
            let budget = self
                .budget
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| Error::internal())?;
            let notified = self.actions.locks.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let lease = match self.actions.locks.try_ids(lock_set.iter().copied()) {
                Ok(lease) => lease,
                Err(error) if error.status.as_u16() == 409 => {
                    drop(budget);
                    self.quota_item(index, json!({"status":"queued"}), false);
                    let _ = tokio::time::timeout(Duration::from_secs(2), notified).await;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let row = self.monitor.row(id).await?;
            if row["platform"] != original["platform"] || row["type"] != "oauth" {
                return Err(Error::new(409, "账号类型已变化"));
            }
            let latest_locks = crate::account_locks::lock_ids(&row);
            if latest_locks != lock_set {
                drop(budget);
                drop(lease);
                lock_set = latest_locks;
                continue;
            }
            break (row, lease, budget);
        };
        self.quota_item(index, json!({"status":"running"}), false);
        let at = self.monitor.now();
        let data = if row["platform"] == "openai" {
            let result = self
                .monitor
                .queries
                .query_prepared(
                    row.clone(),
                    key,
                    QueryOptions {
                        source: Source::Manual,
                        reason: "batch_refresh".into(),
                        at,
                        requested_at: Some(requested),
                        timeout: 30,
                        generation: None,
                    },
                )
                .await;
            if result["success"] != true {
                return Err(Error::new(
                    502,
                    result
                        .get("error")
                        .cloned()
                        .unwrap_or(json!("额度查询失败")),
                ));
            }
            result["data"].clone()
        } else {
            self.actions
                .json(
                    reqwest::Method::GET,
                    &format!("accounts/{id}/usage?source=active&force=true"),
                    key,
                    None,
                    30,
                )
                .await?
        };
        if !data.is_object() {
            return Err(Error::new(502, "额度响应格式无效"));
        }
        let billing = &data["grok_billing"];
        let partial = row["platform"] == "grok"
            && (!billing.is_object()
                || truthy(&billing["partial"])
                || truthy(&billing["failed_windows"])
                || parse_datetime(&billing["fetched_at"])
                    .is_none_or(|fetched| fetched < at.with_nanosecond(0).unwrap()));
        let mut result =
            json!({"status":if partial {"partial"}else {"success"},"queried_at":datetime(at)});
        if partial {
            result["error"] = "没有完整的新鲜账单窗口".into();
            result["error_code"] = "partial_billing".into();
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batch_items_tell_new_numbers_from_kept_ones_and_from_none() {
        for (usage, native, status, error) in [
            (
                json!({"key_quota":{"state":"ok"}}),
                false,
                "success",
                json!(null),
            ),
            (
                json!({"key_quota":{"state":"ok","error":"余额已更新，单位查询失败"}}),
                false,
                "partial",
                json!("余额已更新，单位查询失败"),
            ),
            (
                json!({"key_quota":{"state":"error","stale":true,"error":"请求超时"}}),
                false,
                "partial",
                json!("请求超时，仍显示上次的数字"),
            ),
            (
                json!({"key_quota":{"state":"error","stale":false,"error":"请求超时"}}),
                false,
                "failed",
                json!("请求超时"),
            ),
            (
                json!({"key_quota":{"state":"unsupported","error":"不可查询"}}),
                false,
                "unsupported",
                json!("不可查询"),
            ),
            (
                json!({"key_quota":{"state":"ok","success_at":100,"key_success_at":100}}),
                false,
                "success",
                json!(null),
            ),
            // The balance is new, the quota of the key is not.
            (
                json!({"key_quota":{"state":"ok","success_at":100,"key_success_at":99}}),
                false,
                "partial",
                json!("该站点的查询次数暂已用完，仍显示上次的 Key 额度"),
            ),
            // The site's own usage answer is enough where one exists.
            (
                json!({"status":"ok","key_quota":{"state":"unsupported","error":"不可查询"}}),
                true,
                "success",
                json!(null),
            ),
            (
                json!({"status":"authorization_required","message":"请更新授权"}),
                true,
                "partial",
                json!("请更新授权"),
            ),
        ] {
            assert_eq!(outcome(&usage, native, 100), (status, error), "{usage}");
        }
    }
}
