use crate::{
    actions::{OperationContext, OPERATION},
    compat::{integer, string, truthy},
    credit,
    error::{Error, Result},
    oauth_queries::{QueryOptions, Source},
    runtime::Runtime,
};
use serde_json::{json, Value};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

pub(crate) struct UsageResult {
    pub row: Value,
    message: &'static str,
    usage: Option<Value>,
    response: tokio::sync::OnceCell<Result<Value>>,
}
impl UsageResult {
    fn new(mut row: Value, message: &'static str, usage: Option<Value>) -> Arc<Self> {
        if let Some(fields) = row.as_object_mut() {
            fields.remove("credentials");
            fields.remove("parent_credentials");
        }
        Arc::new(Self {
            row,
            message,
            usage,
            response: tokio::sync::OnceCell::new(),
        })
    }
}
pub(crate) type UsageFlight = (
    String,
    tokio::sync::watch::Receiver<Option<Result<Arc<UsageResult>>>>,
);
fn uncertain(message: &str, code: &str) -> Error {
    Error::new(502, json!({"message":message,"code":code}))
}
/// Reading quota changes nothing, so a failure only needs its reason.
fn query_failed(result: &Value) -> Error {
    let code = string(&result["error_code"]);
    uncertain(crate::quota::query_error(code), code)
}

impl Runtime {
    async fn manual_account_write(&self, id: i64, recover: bool, key: &str) -> String {
        let path = format!(
            "accounts/{id}{}",
            if recover { "/recover-state" } else { "" }
        );
        let body = recover.then(|| json!({}));
        let response = self
            .actions
            .request(
                if recover {
                    reqwest::Method::POST
                } else {
                    reqwest::Method::DELETE
                },
                &path,
                key,
                body.as_ref(),
                Duration::from_secs(5),
                false,
            )
            .await;
        let Ok(response) = response else {
            return "result_uncertain".into();
        };
        if !response.status().is_success() {
            return format!("http_{}", response.status().as_u16());
        }
        let Ok(bytes) = crate::upstream::read_limited(response, 2_000_000).await else {
            return "result_uncertain".into();
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return "result_uncertain".into();
        };
        if value.is_object() && value["code"] == 0 {
            "ok".into()
        } else {
            "upstream_rejected".into()
        }
    }
    pub(crate) fn revoke_manual(&self, row: &Value, enabled: bool, origin: &str) -> Result<()> {
        let id = integer(&row["id"]).ok_or_else(Error::invalid)?;
        self.detection.human_control(id, true)?;
        if row["platform"] == "openai" && row["type"] == "oauth" {
            self.monitor
                .store
                .manual_control(row, enabled, self.monitor.now(), origin)?;
        }
        Ok(())
    }
    pub async fn set_schedulable(&self, id: i64, payload: &Value, key: &str) -> Result<Value> {
        self.writable()?;
        if id < 1 {
            return Err(Error::new(422, "账号编号无效"));
        }
        let _control = self.actions.locks.control(id).await;
        let row = self
            .actions
            .account_metadata(id, Some(string(&payload["expected_version"])))
            .await?;
        let enabled = crate::validation::boolean(&payload["schedulable"])?;
        self.revoke_manual(&row, enabled, "manual")?;
        let response = crate::actions::set_schedulable(&self.actions, id, enabled, key, 3).await;
        let live = self.actions.account_metadata(id, None).await;
        let verified = response["success"] == true
            && live.as_ref().is_ok_and(|v| {
                v["schedulable"] == enabled
                    && v["platform"] == row["platform"]
                    && v["type"] == row["type"]
            });
        self.invalidate_snapshot();
        self.actions.audit("desktop_schedulable",
            json!({"account_id":id,"schedulable":enabled,"verified":verified,"error_code":response["error_code"]}),
        );
        if !verified {
            return Err(Error::new(
                502,
                json!({"message":"调度写入未确认，请刷新查看实际状态","code":response["error_code"].as_str().filter(|v|!v.is_empty()).unwrap_or("readback_mismatch")}),
            ));
        }
        Ok(json!({"verified":true,"account_id":id,"schedulable":enabled}))
    }
    pub async fn delete_account(&self, id: i64, payload: &Value, key: &str) -> Result<Value> {
        self.writable()?;
        if id < 1 {
            return Err(Error::new(422, "账号编号无效"));
        }
        let row = self
            .actions
            .account_metadata(id, Some(string(&payload["expected_version"])))
            .await?;
        let _lease = self.monitor.lease(&row)?;
        let _config = self.config.lock.lock().await;
        let _control = self.actions.locks.control(id).await;
        let row = self
            .actions
            .account_metadata(id, Some(string(&payload["expected_version"])))
            .await?;
        self.revoke_manual(&row, false, "delete")?;
        let code = self.manual_account_write(id, false, key).await;
        let verified = self
            .actions
            .queries
            .account_metadata(id)
            .await
            .is_err_and(|error| error.status.as_u16() == 404);
        self.invalidate_snapshot();
        self.actions.audit(
            "desktop_delete_account",
            json!({"account_id":id,"verified":verified,"code":code}),
        );
        if !verified {
            return Err(Error::new(
                502,
                json!({"message":"删除未确认，请刷新核对实际状态","code":if code == "ok" {"readback_mismatch"} else {&code}}),
            ));
        }
        self.monitor
            .credits
            .account_deleted(id, self.monitor.now())?;
        self.key_quota.forget(id);
        if let Err(err) = self.key_quota.remove_account_settings(id) {
            tracing::warn!(account_id = id, %err, "key_quota_settings_cleanup_failed");
        }
        self.monitor.queries.forget(id);
        Ok(json!({"account_id":id,"deleted":true,"verified":true}))
    }
    pub async fn recover_account(&self, id: i64, payload: &Value, key: &str) -> Result<Value> {
        self.writable()?;
        if id < 1 {
            return Err(Error::new(422, "账号编号无效"));
        }
        let row = self
            .actions
            .account_metadata(id, Some(string(&payload["expected_version"])))
            .await?;
        let _lease = self.monitor.lease(&row)?;
        let _control = self.actions.locks.control(id).await;
        let row = self
            .actions
            .account_metadata(id, Some(string(&payload["expected_version"])))
            .await?;
        if !crate::queries::recoverable(&row, self.monitor.now()) {
            return Err(Error::new(409, "账号已无可恢复状态，请刷新"));
        }
        credit::cancel(&self.monitor.store, id, self.monitor.now())?;
        let code = self.manual_account_write(id, true, key).await;
        let live = self.actions.account_metadata(id, None).await;
        let verified = live.is_ok_and(|v| {
            v["platform"] == row["platform"]
                && v["type"] == row["type"]
                && !crate::queries::recoverable(&v, self.monitor.now())
        });
        self.invalidate_snapshot();
        self.actions.audit(
            "desktop_recover_state",
            json!({"account_id":id,"verified":verified,"code":code}),
        );
        if !verified {
            return Err(uncertain(
                "恢复状态未确认，请刷新核对实际状态",
                if code == "ok" {
                    "readback_mismatch"
                } else {
                    &code
                },
            ));
        }
        Ok(json!({"account_id":id,"verified":true,"message":"状态已恢复"}))
    }
    pub async fn set_degradation(&self, id: i64, payload: &Value) -> Result<Value> {
        self.writable()?;
        let row = self.actions.account_metadata(id, None).await?;
        if !crate::model_target::supported(&row) {
            return Err(Error::new(422, "此账号类型不支持降智标记"));
        }
        let _control = self.actions.locks.control(id).await;
        let expected = string(&payload["expected_mark_version"]);
        if self.detection.mark(id)?["version"] != expected {
            return Err(Error::new(409, "降智标记已变化，请重新读取"));
        }
        self.detection.human_control(id, false)?;
        let marked = crate::validation::boolean(&payload["marked"])?;
        let mark = self.detection.capacity.store.set_mark(
            id,
            marked,
            expected,
            self.monitor.now(),
            None,
        )?;
        self.invalidate_snapshot();
        self.actions.audit(
            "desktop_degradation_mark",
            json!({"account_id":id,"marked":marked}),
        );
        Ok(json!({"verified":true,"account_id":id,"degradation_mark":mark}))
    }

    pub async fn usage_action(
        self: &Arc<Self>,
        id: i64,
        payload: &Value,
        key: &str,
        requested: Option<Instant>,
    ) -> Result<Value> {
        let result = self
            .usage_action_result(id, payload, key, requested)
            .await?;
        result
            .response
            .get_or_init(|| async {
                let account = self
                    .account_snapshot_from_row(&result.row, result.usage.clone())
                    .await?;
                Ok(json!({"message":result.message,"account":account}))
            })
            .await
            .clone()
    }
    pub(crate) async fn usage_action_result(
        self: &Arc<Self>,
        id: i64,
        payload: &Value,
        key: &str,
        requested: Option<Instant>,
    ) -> Result<Arc<UsageResult>> {
        self.writable()?;
        if id < 1 {
            return Err(Error::new(422, "账号编号无效"));
        }
        if payload["action"] != "query_usage" {
            return self.perform_usage_action(id, payload, key, requested).await;
        }
        let mut receiver = {
            let mut pending = self.usage_flights.lock().unwrap_or_else(|e| e.into_inner());
            let version = string(&payload["expected_version"]);
            if let Some((previous, future)) = pending.get(&id) {
                if previous != version {
                    return Err(Error::new(409, "账号已变化，请刷新后再操作"));
                }
                future.clone()
            } else {
                let runtime = self.clone();
                let payload = payload.clone();
                let key = key.to_owned();
                let context = OPERATION
                    .try_with(|c| OperationContext {
                        action: c.action.clone(),
                        expected: c.expected.clone(),
                    })
                    .ok();
                let operation = async move {
                    let run = runtime.perform_usage_action(
                        id,
                        &payload,
                        &key,
                        Some(requested.unwrap_or_else(Instant::now)),
                    );
                    if let Some(context) = context {
                        OPERATION.scope(context, run).await
                    } else {
                        run.await
                    }
                };
                let (send, receive) = tokio::sync::watch::channel(None);
                pending.insert(id, (version.to_owned(), receive.clone()));
                let runtime = Arc::downgrade(self);
                if let Err(error) = self.requests.spawn(async move {
                    let _cleanup = crate::supervision::on_drop(move || {
                        if let Some(runtime) = runtime.upgrade() {
                            runtime
                                .usage_flights
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&id);
                        }
                    });
                    let result = operation.await;
                    let _ = send.send(Some(result));
                }) {
                    pending.remove(&id);
                    return Err(error);
                }
                receive
            }
        };
        loop {
            if let Some(result) = receiver.borrow().clone() {
                return result;
            }
            if receiver.changed().await.is_err() {
                return Err(uncertain("查询已中断，请刷新核对结果", "result_uncertain"));
            }
        }
    }
    async fn perform_usage_action(
        &self,
        id: i64,
        payload: &Value,
        key: &str,
        requested: Option<Instant>,
    ) -> Result<Arc<UsageResult>> {
        let expected = string(&payload["expected_version"]);
        let action = string(&payload["action"]);
        let row = if action == "query_usage" {
            self.usage_row(id, true).await?
        } else {
            self.actions.queries.private_account_metadata(id).await?
        };
        if !crate::actions::version_matches(&row, expected) {
            return Err(Error::new(409, "账号已变化，请刷新后重试"));
        }
        if action == "query_usage"
            && (row["type"] == "apikey" || !crate::account_usage::provider(&row).is_empty())
        {
            let (_control, row) = match self.actions.locks.try_control(id) {
                Ok(control) => (control, row),
                Err(_) => {
                    let control = self.actions.locks.control(id).await;
                    let row = self.usage_row(id, true).await?;
                    if !crate::actions::version_matches(&row, expected) {
                        return Err(Error::new(409, "账号已变化，请刷新后重试"));
                    }
                    (control, row)
                }
            };
            let (current, usage) = self.account_usage_from_row(row, key, true, true).await?;
            if matches!(string(&usage["status"]), "error" | "authorization_required") {
                return Err(Error::new(502, usage["message"].clone()));
            }
            return Ok(UsageResult::new(current, "用量查询完成", Some(usage)));
        }
        if action == "query_usage" && row["platform"] == "openai" && row["type"] == "oauth" {
            if let Some(at) = requested {
                if let Some(result) = self.monitor.queries.join_existing(id, at).await {
                    if result["success"] != true {
                        return Err(query_failed(&result));
                    }
                    self.invalidate_snapshot();
                    let current = self.actions.account(id, None).await?;
                    return Ok(UsageResult::new(current, "用量查询完成", None));
                }
            }
        }
        let _lease = self.monitor.lease(&row)?;
        let _budget = self
            .budget
            .clone()
            .try_acquire_owned()
            .map_err(|_| crate::account_locks::busy())?;
        let now = self.monitor.now();
        let usage = crate::usage::project(&row, now, &Value::Null);
        if !usage["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == action)
        {
            return Err(Error::new(422, "此账号不支持该用量操作"));
        }
        if matches!(action, "reset_quota" | "probe_quota") && payload["confirmed"] != true {
            return Err(Error::new(409, "请先确认重置次数消耗或模型探测请求"));
        }
        if action == "reset_quota"
            && integer(&crate::usage::reset_credits(&row["extra"], now)["available"]).unwrap_or(0)
                <= 0
        {
            return Err(Error::new(409, "没有已确认可用的重置次数，请先查询次数"));
        }
        let result = match action {
            "query_usage" if row["platform"] == "openai" => Ok(self
                .monitor
                .queries
                .query_prepared(
                    row.clone(),
                    key,
                    QueryOptions {
                        source: Source::Manual,
                        reason: "single_refresh".into(),
                        at: now,
                        requested_at: requested,
                        timeout: 30,
                        generation: None,
                    },
                )
                .await),
            "query_reset_credits" | "reset_quota" => {
                self.monitor
                    .credits
                    .manual(
                        &row,
                        if action == "reset_quota" {
                            "reset"
                        } else {
                            "query"
                        },
                        key,
                    )
                    .await
            }
            "probe_quota" => self
                .actions
                .json(
                    reqwest::Method::GET,
                    &format!("grok/accounts/{id}/quota"),
                    key,
                    None,
                    90,
                )
                .await
                .map(|data| json!({"success":true,"data":data})),
            _ => Err(Error::new(422, "此账号不支持该用量操作")),
        };
        self.invalidate();
        let result = result?;
        if result["success"] != true && action == "query_usage" {
            return Err(query_failed(&result));
        }
        if result["success"] != true {
            return Err(uncertain(
                "操作未确认，未自动重放；请先查询确认实际结果",
                result["error_code"].as_str().unwrap_or("result_uncertain"),
            ));
        }
        let data = &result["data"];
        let code = if !data.is_object() {
            "invalid_result"
        } else if action == "probe_quota"
            && (truthy(&data["probe_error"]) || integer(&data["status_code"]).unwrap_or(200) >= 400)
        {
            "probe_failed"
        } else {
            "ok"
        };
        self.actions.audit(
            "desktop_usage_action",
            json!({"account_id":id,"action":action,"code":code}),
        );
        if code != "ok" {
            return Err(uncertain(
                "操作未确认，未自动重放；请先查询确认实际结果",
                code,
            ));
        }
        let current = self.actions.account(id, None).await?;
        if current["platform"] != row["platform"] || current["type"] != row["type"] {
            return Err(Error::new(409, "操作后账号已变化，请刷新确认结果"));
        }
        let warning = action == "reset_quota"
            && (data["cache_refreshed"] == false || truthy(&data["warning_code"]));
        let message = if warning {
            "重置已执行，但快照更新未确认；请查询次数，勿重复重置"
        } else {
            match action {
                "query_usage" => "用量查询完成",
                "query_reset_credits" => "重置次数已查询",
                "reset_quota" => "重置已执行",
                _ => "探测完成",
            }
        };
        Ok(UsageResult::new(current, message, None))
    }
}
