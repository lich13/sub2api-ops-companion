use super::*;
use futures_util::future::BoxFuture;

pub(super) struct Call<'a> {
    pub runtime: &'a Arc<Runtime>,
    pub key: &'a str,
    pub path: &'a [&'a str],
    pub query: &'a QueryParams,
    pub raw_query: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub method: &'a Method,
    pub payload: &'a Value,
    pub accepts_gzip: bool,
    pub if_none_match: Option<&'a str>,
    pub verified_auth: &'a std::sync::Mutex<Option<crate::upstream::VerifiedAuth>>,
}

pub(super) enum DispatchReply {
    Raw(Response),
    Json(StatusCode, Vec<u8>),
}

type Action<'a> = BoxFuture<'a, Result<DispatchReply>>;

// Construct the future now. Domain reads and mutations run only after authentication.
macro_rules! reply {
    ($value:expr) => {
        reply!(StatusCode::OK, $value)
    };
    ($status:expr, $value:expr) => {
        Box::pin(async move {
            let data = $value;
            let raw = serde_json::to_vec(&data).map_err(|_| Error::internal())?;
            Ok(DispatchReply::Json($status, raw))
        })
    };
}

impl<'a> Call<'a> {
    pub fn prepare(&self, route: Route<&'a str, i64>) -> Result<Action<'a>> {
        use Route::*;
        let Self {
            runtime: r,
            key,
            query: q,
            raw_query,
            idempotency_key,
            path,
            method,
            payload: p,
            accepts_gzip,
            if_none_match,
            verified_auth,
        } = *self;
        let accepted = StatusCode::ACCEPTED;
        let action: Action<'a> = match route {
            ConnectionStatus => reply!(r.upstream.connection()),
            Capabilities => reply!(sub2ops_protocol::dto::CapabilitiesReply {
                api_version: 1,
                platforms: vec!["macos".into(), "android".into()],
                service: "Sub2API Ops Companion".into(),
                version: crate::VERSION.into(),
                implementation: "rust".into(),
                build_revision: crate::BUILD_REVISION.into(),
                upstream_connection: r.upstream.connection(),
                key_quota_fast_read: Some(true),
                operation_long_poll: Some(true),
                settlement: Some(r.settlement_admin.get().is_some()),
            }),
            Snapshot => Box::pin(async move {
                match r.snapshot_http(if_none_match, accepts_gzip).await? {
                    crate::snapshot::SnapshotReply::NotModified { etag, observed_at } => {
                        let mut response = StatusCode::NOT_MODIFIED.into_response();
                        let headers = response.headers_mut();
                        if let Ok(val) = HeaderValue::from_str(&etag) {
                            headers.insert(header::ETAG, val);
                        }
                        if let Ok(val) = HeaderValue::from_str(&observed_at) {
                            headers.insert("x-observed-at", val);
                        }
                        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
                        Ok(DispatchReply::Raw(response))
                    }
                    crate::snapshot::SnapshotReply::Full {
                        etag,
                        observed_at,
                        body,
                        gzipped,
                    } => {
                        let mut response = body.into_response();
                        let headers = response.headers_mut();
                        headers.insert(
                            header::CONTENT_TYPE,
                            HeaderValue::from_static("application/json"),
                        );
                        if gzipped {
                            headers
                                .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
                        }
                        if let Ok(val) = HeaderValue::from_str(&etag) {
                            headers.insert(header::ETAG, val);
                        }
                        if let Ok(val) = HeaderValue::from_str(&observed_at) {
                            headers.insert("x-observed-at", val);
                        }
                        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
                        Ok(DispatchReply::Raw(response))
                    }
                }
            }),
            Errors => {
                let account = q.number("account_id", 1, i64::MAX)?;
                let before = q.number("before_id", 1, i64::MAX)?;
                let limit = q.limit()?;
                let category = q.category()?;
                reply!(
                    r.actions
                        .queries
                        .errors(account, before, limit, category)
                        .await?
                )
            }
            ErrorDetail(id) => {
                let category = q.category()?;
                reply!(r.error_detail(id, category).await?)
            }
            Recoveries => {
                let before = q.number("before_id", 1, i64::MAX)?;
                let limit = q.limit()?;
                reply!(r.actions.queries.recoveries(before, limit).await?)
            }
            DetectionLogs => {
                let limit = q.limit()?;
                reply!(r.detection.logs(q.get("before"), limit)?)
            }
            UsageRecords => {
                let filter = q.usage_filter()?;
                reply!(
                    crate::usage_records::UsageRecords(r.db.clone())
                        .list_at(&filter, r.monitor.now())
                        .await?
                )
            }
            UsageRecord(id) => reply!(
                crate::usage_records::UsageRecords(r.db.clone())
                    .detail(id)
                    .await?
            ),
            UsageOptions => {
                let kind = q.get("kind").ok_or_else(Error::invalid)?;
                let user = q.number("user_id", 1, i64::MAX)?;
                let limit = q.limit()?;
                reply!(
                    crate::usage_records::UsageRecords(r.db.clone())
                        .options(kind, q.get("q"), user, q.get("cursor"), limit)
                        .await?
                )
            }
            AccountUsage(id) => {
                q.empty()?;
                reply!(r.account_usage(id, key, false).await?)
            }
            AccountKeyQuota(id) => {
                q.empty()?;
                reply!(r.account_key_quota(id).await?)
            }
            AccountSettings(id) => reply!(r.actions.settings_view(id).await?),
            AccountModels(id) => {
                let test_models = match q.get("purpose") {
                    None => false,
                    Some("model_test") => true,
                    _ => return Err(Error::invalid()),
                };
                let refresh = q.flag("refresh")?;
                reply!(account_models(r, key, id, test_models, refresh).await?)
            }
            SubmitOperation(id) => {
                let submission = crate::request_schema::submission(p)?;
                reply!(accepted, {
                    let auth = verified_auth
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    r.operations.submit_http(id, submission, key, auth).await?
                })
            }
            ApplyCredentials(id) => {
                q.empty()?;
                reply!(r.apply_oauth_credentials(id, key, p).await?)
            }
            Detection(id) if method == Method::GET => reply!(r.detection.view(id).await?),
            Detection(id) => reply!(r.detection.save_validated(id, p).await?),
            Keepalive(id) if method == Method::GET => reply!(r.keepalive.view(id).await?),
            Keepalive(id) => reply!(r.keepalive.save_validated(id, p).await?),
            AccountQuota(id) => reply!(
                r.key_quota_settings(id, (method == Method::PUT).then_some(p))
                    .await?
            ),
            AccountToken(id) => {
                q.empty()?;
                reply!({
                    r.key_quota_settings(id, None).await?;
                    r.key_quota.account_access_token(id)?
                })
            }
            StartModelTest(id) => reply!(r.tests.start_validated(id, p, None).await?),
            LatestModelTest(id) => reply!(r.tests.latest(id)?),
            ModelTest(id) => reply!(r.tests.get(id)?),
            CancelModelTest(id) => reply!(r.tests.cancel(id).await?),
            RetryModelTest(id) => reply!(r.tests.retry_failed(id, string(&p["request_id"])).await?),
            Operations => {
                let batch_id = q.get("batch_id");
                let wait_ms = if batch_id.is_some() {
                    q.number("wait_ms", 0, 1500)?.unwrap_or(0) as u64
                } else {
                    if q.get("wait_ms").is_some() {
                        return Err(Error::invalid());
                    }
                    0
                };
                reply!(r.operations.listing_wait(batch_id, wait_ms).await?)
            }
            SubmitBatch | ApplyTemplate => reply!(accepted, {
                let auth = verified_auth
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                r.operations
                    .submit_batch_http(p, key, route == ApplyTemplate, auth)
                    .await?
            }),
            CancelBatch(id) => reply!(r.operations.cancel_batch(id).await?),
            Operation(id) => {
                let after = q.number("after_event", 0, i64::MAX)?.map(|v| v as usize);
                let wait_ms = q.number("wait_ms", 0, 1500)?.unwrap_or(0) as u64;
                reply!(r.operations.get_wait(id, after, wait_ms).await?)
            }
            CancelOperation(id) => reply!(r.operations.cancel(id).await?),
            Priorities if method == Method::GET => reply!(r.priorities.view().await?),
            Priorities => reply!(r.priorities.set_parallelism_validated(p).await?),
            PriorityOrders => reply!({
                let order = r.priorities.submit_validated(p).await?;
                r.priorities.tick().await?;
                order
            }),
            PriorityOrder(id) => reply!(r.priorities.get(id, q.get("details") != Some("0"))?),
            CancelOrder(id) => reply!(r.priorities.cancel(id)?),
            Templates if method == Method::GET => {
                let id = q.number("account_id", 1, i64::MAX)?;
                reply!({
                    let row = match id {
                        Some(id) => Some(r.actions.account_metadata(id, None).await?),
                        None => None,
                    };
                    r.actions.templates.view(row.as_ref())?
                })
            }
            Templates => reply!(r.actions.templates.edit(None, p, false)?),
            Template(id) => {
                reply!(r
                    .actions
                    .templates
                    .edit(Some(id), p, method == Method::DELETE)?)
            }
            Proxies => reply!(r.actions.proxies(key).await?),
            ProbeProxy(id, action) => reply!(r.proxies.run(key, id, action).await?),
            ManageProxies | ProxyData | ProxyBatch | ProxyCredentials(_) | ProxyAccounts(_)
            | ManageProxy(_) => reply!(
                crate::proxy_management::handle(&r.actions, key, path, method.clone(), q.map(), p)
                    .await?
            ),
            Config => reply!(r.config.snapshot(None)?),
            GlobalQuota if method == Method::GET => reply!(r.key_quota.settings()?),
            GlobalQuota => reply!(r.key_quota.save_settings_validated(p, None)?),
            EditConfig(section) => reply!(
                r.config
                    .save(
                        section,
                        &p["changes"],
                        "desktop:admin",
                        Some(string(&p["expected_revision"]))
                    )
                    .await?
            ),
            BarkTest => reply!(bark_test(r).await?),
            QuotaRefresh if method == Method::GET => reply!(r.quota_progress()),
            QuotaRefresh => reply!(r.start_quota_refresh(key).await?),
            Bank("lm-detector") => reply!(r.tests.lm_bank.public().await?),
            Bank(_) => reply!(r.tests.bank.public()),
            SyncBank("lm-detector") => reply!(r.tests.lm_bank.request_sync().await?),
            SyncBank(_) => reply!(r.tests.bank.request_sync()?),
            SystemVersion | CheckUpdates | SystemUpdate | SystemRestart => {
                reply!(system_request(&r.actions, key, path[1], q.map()).await?)
            }
            HostConfig | HostOperation | ValidateHost | ApplyHost => {
                q.empty()?;
                let action = path.get(1).copied().unwrap_or("read");
                Box::pin(async move {
                    let raw = r
                        .sub2api_config
                        .request_raw_bytes(action, &r.upstream.active_url(), key, p)
                        .await?;
                    Ok(DispatchReply::Json(StatusCode::OK, raw))
                })
            }
            CreateAccount
            | CreationOptions
            | CreationSource(_)
            | CreationCatalog(_)
            | CreationAuth(_, _)
            | CreationImport(_)
            | CreationCheck
            | CreationModels
            | CreationGroupPreview => {
                let sync = route == CreateAccount
                    && q.map().len() == 1
                    && q.get("sync_models") == Some("true");
                if !sync {
                    q.empty()?;
                }
                reply!(crate::account_creation::handle(&r.actions, key, path, p, sync).await?)
            }
            SettlementMe
            | SettlementBootstrap
            | SettlementOverview
            | SettlementCatalog
            | SettlementHistory
            | SettlementAudit
            | SettlementAuditExport
            | SettlementOperationsStatus
            | SettlementAccountsState
            | SettlementAccountFree(_)
            | SettlementAccountUpgradePaid(_)
            | SettlementDeletions
            | SettlementDeletionRetry(_)
            | SettlementDeletionCancel(_)
            | SettlementVendors
            | SettlementVendorMembers(_)
            | SettlementVendorRenew(_)
            | SettlementVendorArchive(_)
            | SettlementVendorPeriod(_)
            | SettlementVendorStartConfirm(_)
            | SettlementVendorBillPreviews(_)
            | SettlementVendorBillConfirm(_)
            | SettlementVendorPeriodVoid(_)
            | SettlementVendorUnmatched(_, _)
            | SettlementCycles
            | SettlementCycle(_)
            | SettlementStartCandidate(_)
            | SettlementCycleStartConfirm(_)
            | SettlementCycleBillPreviews(_)
            | SettlementCycleBillConfirm(_)
            | SettlementCycleUnmatched(_, _)
            | SettlementPreviews
            | SettlementExpenses
            | SettlementExpense(_)
            | SettlementSettlements
            | SettlementVoid(_)
            | SettlementNettingBalances
            | SettlementNettingPair(_, _)
            | SettlementNettingPayments
            | SettlementNettingPayment(_)
            | SettlementOrders
            | SettlementOrder(_)
            | SettlementOrderActions(_) => Box::pin(async move {
                let call = crate::settlement_admin::AdminCall {
                    method: method.as_str().to_owned(),
                    path: crate::settlement_admin::api_path(&path[1..]),
                    query: raw_query.map(str::to_owned),
                    idempotency_key: idempotency_key.map(str::to_owned),
                    body: (method != Method::GET).then(|| p.clone()),
                };
                settlement_request(r, call).await
            }),
        };
        Ok(action)
    }
}

async fn settlement_request(
    runtime: &Runtime,
    call: crate::settlement_admin::AdminCall,
) -> Result<DispatchReply> {
    use crate::settlement_admin::AdminReply;
    let admin = runtime.settlement_admin.get().ok_or_else(|| {
        Error::new(
            503,
            json!({"code":"settlement_disabled","message":"结算中心未启用"}),
        )
    })?;
    let (status, raw) = match admin.call(call).await {
        AdminReply::Json { status, body } => {
            let status = StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY);
            if !status.is_success() {
                let detail = match &body["detail"] {
                    detail @ (Value::String(_) | Value::Object(_)) => detail.clone(),
                    _ => "结算中心未能完成请求".into(),
                };
                return Err(Error { status, detail });
            }
            (status, serde_json::to_vec(&body)?)
        }
        AdminReply::File { file_name, content } => {
            let content = String::from_utf8(content)
                .map_err(|_| Error::new(502, "结算中心导出的文件不是 UTF-8 文本"))?;
            let file = sub2ops_protocol::dto::SettlementFileReply { file_name, content };
            (StatusCode::OK, serde_json::to_vec(&file)?)
        }
    };
    Ok(DispatchReply::Json(status, raw))
}

async fn account_models(
    runtime: &Runtime,
    key: &str,
    account_id: i64,
    test_models: bool,
    refresh: bool,
) -> Result<Value> {
    Ok(if test_models {
        let row = runtime
            .actions
            .queries
            .private_account_metadata(account_id)
            .await?;
        if crate::model_target::supported(&row) {
            json!(
                runtime
                    .actions
                    .model_test_candidates(&row, key, refresh)
                    .await?
            )
        } else {
            let identity = runtime.actions.candidate_source(&row, key).await?;
            let actions = runtime.actions.clone();
            let key = key.to_owned();
            let fetch = async move {
                let result: Result<Vec<Value>> = async {
                    let models = match crate::model_directory::account_models_read(
                        &actions.queries.db,
                        account_id,
                    )
                    .await
                    {
                        Ok(models) => models,
                        Err(error) if error.status.as_u16() == 422 => {
                            let data = actions.admin_models(account_id, &key).await?;
                            let items = data
                                .as_array()
                                .ok_or_else(|| Error::new(502, "模型列表格式无效"))?;
                            if items.len() > 10_000 {
                                return Err(Error::new(502, "上游模型列表超过限制"));
                            }
                            crate::actions::filter_models(items, &[])
                        }
                        Err(error) => return Err(error),
                    };
                    Ok(models)
                }
                .await;
                result.map_err(|error| {
                    if error.status.is_server_error()
                        && error.detail["code"] != crate::model_directory::DIRECTORY_REVOKED
                    {
                        crate::model_candidates::Failure::temporary(error)
                    } else {
                        crate::model_candidates::Failure::permanent(error)
                    }
                })
            };
            json!(
                runtime
                    .actions
                    .candidates
                    .get(identity, refresh, fetch)
                    .await?
            )
        }
    } else {
        json!(runtime.actions.models(account_id, key).await?)
    })
}

async fn system_request(
    actions: &crate::actions::Actions,
    key: &str,
    action: &str,
    query: &BTreeMap<String, String>,
) -> Result<Value> {
    if !query.is_empty()
        && !(action == "check-updates"
            && query.len() == 1
            && query
                .get("force")
                .is_some_and(|value| matches!(value.as_str(), "true" | "false")))
    {
        return Err(Error::invalid());
    }
    let write = matches!(action, "update" | "restart");
    let path = format!(
        "system/{action}{}",
        if query.get("force").is_some_and(|value| value == "true") {
            "?force=true"
        } else {
            ""
        }
    );
    // Native updates can take 15 minutes. Only this operation gets a longer deadline.
    // Send each write once; native operations continue even after a disconnected client.
    let response = actions
        .request(
            if write {
                reqwest::Method::POST
            } else {
                reqwest::Method::GET
            },
            &path,
            key,
            None,
            std::time::Duration::from_secs(if action == "update" { 915 } else { 30 }),
            false,
        )
        .await?;
    let status = response.status();
    let body: Value =
        serde_json::from_slice(&crate::upstream::read_limited(response, 8_000_000).await?)
            .map_err(|_| Error::new(502, "无法读取 Sub2API 响应"))?;
    if !status.is_success() || body["code"] != 0 {
        let message = crate::security::safe_error(&body["message"], 1500);
        return Err(Error::new(
            if status.is_success() {
                502
            } else {
                status.as_u16()
            },
            if message.is_empty() {
                "Sub2API 未确认操作成功".into()
            } else {
                message
            },
        ));
    }
    if !body["data"].is_object() {
        return Err(Error::new(502, "无法读取 Sub2API 响应"));
    }
    Ok(body["data"].clone())
}

async fn bark_test(r: &Runtime) -> Result<Value> {
    let push = r
        .config
        .bark
        .push(
            "Sub2API Ops Companion",
            "Bark 推送通道正常。",
            8,
            &json!({}),
        )
        .await;
    if !push.success {
        return Err(Error::new(
            502,
            format!("Bark 测试失败：{}", push.error_code),
        ));
    }
    Ok(json!({"message":"Bark 测试消息已发送"}))
}
