use crate::support;

use axum::http::StatusCode;
use serde_json::{Value, json};
use settlement::{http::App, service::Prepared};
use support::http::{HttpHarness as ApiHarness, Session};

const START: &str = "2025-01-01T00:00:00+00:00";
const END: &str = "2025-02-01T00:00:00+00:00";

fn admin() -> Value {
    json!({"id":1,"name":"Fixture Admin","role":"admin"})
}

fn payer() -> Value {
    json!({"id":3,"name":"Fixture Payer","role":"user"})
}

async fn create_expense(
    app: &App,
    name: &str,
    cost: &str,
    creditor_id: i64,
    members: &[i64],
    key: &str,
) -> Value {
    let payload = json!({
        "name": name,
        "cost": cost,
        "incurred_on": "2025-01-20",
        "creditor_id": creditor_id,
        "allocation_mode": "equal",
        "members": members.iter().map(|id| json!({"user_id":id,"percent":null})).collect::<Vec<_>>(),
    });
    app.service
        .mutate(
            &admin(),
            key,
            "create-expense",
            &payload,
            Prepared::default(),
            None,
        )
        .await
        .expect("create synthetic expense")
}

async fn settle_expense(app: &App, expense_id: i64, key: &str) {
    let preview = app
        .service
        .preview(
            &admin(),
            &json!({"ids":[],"expense_ids":[expense_id],"end":END}),
        )
        .await
        .expect("preview synthetic expense");
    let payload = json!({"preview_id":preview["id"],"renewals":[]});
    let prepared = app
        .service
        .prepare_settlement(&admin(), &payload)
        .await
        .expect("prepare synthetic expense settlement");
    app.service
        .mutate(&admin(), key, "settle", &payload, prepared, None)
        .await
        .expect("settle synthetic expense");
}

async fn create_netting_pair(app: &App, prefix: &str) {
    let forward = create_expense(
        app,
        "Forward cents",
        "0.03",
        2,
        &[3, 4],
        &format!("{prefix}-forward"),
    )
    .await;
    settle_expense(
        app,
        forward["id"].as_i64().unwrap(),
        &format!("{prefix}-forward-settle"),
    )
    .await;
    let reverse = create_expense(
        app,
        "Reverse cent",
        "0.01",
        3,
        &[2, 4],
        &format!("{prefix}-reverse"),
    )
    .await;
    settle_expense(
        app,
        reverse["id"].as_i64().unwrap(),
        &format!("{prefix}-reverse-settle"),
    )
    .await;
}

async fn create_cycle(app: &App, account_id: i64, key: &str) -> Value {
    app.service
        .mutate(
            &admin(),
            key,
            "create",
            &json!({"account_id":account_id,"name":format!("Fixture account {account_id}"),"cost":"100.00","creditor_id":2,"start":START}),
            Prepared::default(),
            None,
        )
        .await
        .expect("create isolated cycle")
}

async fn cycle_preview(web: &ApiHarness, session: &Session, cycle_id: i64, key: &str) -> Value {
    let (status, preview) = web
        .post(
            session,
            "/previews",
            &json!({"ids":[cycle_id],"expense_ids":[],"end":END}),
            key,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "preview response: {preview}");
    preview
}

#[tokio::test]
async fn payment_memos_validate_permissions_idempotency_immutability_and_reopen() {
    let mut web = ApiHarness::new().await;
    create_netting_pair(&web.app, "memo-payment").await;
    let payer_session = web.login("fixture-payer-token", 3).await;
    let creditor_session = web.login("fixture-creditor-token", 2).await;
    let stranger_session = web.login("fixture-stranger-token", 5).await;
    let admin_session = web.login("fixture-admin-token", 1).await;
    let balance = web
        .app
        .service
        .netting_balance(&payer(), 2, 3)
        .await
        .expect("fixture pair balance");
    for (key, body) in [
        (
            "memo-note-too-long",
            json!({"user_a":2,"user_b":3,"digest":balance["digest"],"note":"备".repeat(501)}),
        ),
        (
            "memo-reference-too-long",
            json!({"user_a":2,"user_b":3,"digest":balance["digest"],"reference":"号".repeat(129)}),
        ),
    ] {
        let (status, _) = web
            .post(&payer_session, "/netting/payments", &body, key)
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    assert!(web.rows("netting_payments").await.is_empty());

    let note = "备".repeat(500);
    let reference = "号".repeat(128);
    let payload =
        json!({"user_a":2,"user_b":3,"digest":balance["digest"],"note":note,"reference":reference});
    let (status, created) = web
        .post(
            &payer_session,
            "/netting/payments",
            &payload,
            "memo-payment-key",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "payment response: {created}");
    let (replay_status, replay) = web
        .post(
            &payer_session,
            "/netting/payments",
            &payload,
            "memo-payment-key",
        )
        .await;
    assert_eq!(replay_status, StatusCode::OK);
    assert_eq!(replay, created);
    let mut changed = payload.clone();
    changed["note"] = json!("不同备注");
    let (changed_status, _) = web
        .post(
            &payer_session,
            "/netting/payments",
            &changed,
            "memo-payment-key",
        )
        .await;
    assert_eq!(changed_status, StatusCode::CONFLICT);
    assert_eq!(web.rows("netting_payments").await.len(), 1);
    assert_eq!(web.rows("rust_payment_notes").await.len(), 1);

    let payment_id = created["id"].as_i64().unwrap();
    let (payer_status, detail) = web
        .get(&payer_session, &format!("/netting/payments/{payment_id}"))
        .await;
    assert_eq!(payer_status, StatusCode::OK);
    assert_eq!(detail["note"], note);
    assert_eq!(detail["reference"], reference);
    let (creditor_status, _) = web
        .get(
            &creditor_session,
            &format!("/netting/payments/{payment_id}"),
        )
        .await;
    assert_eq!(creditor_status, StatusCode::OK);
    let (stranger_status, _) = web
        .get(
            &stranger_session,
            &format!("/netting/payments/{payment_id}"),
        )
        .await;
    assert_eq!(stranger_status, StatusCode::NOT_FOUND);
    let (all_status, _) = web
        .get(&stranger_session, "/netting/payments?scope=all")
        .await;
    assert_eq!(all_status, StatusCode::FORBIDDEN);
    let (admin_status, all) = web.get(&admin_session, "/netting/payments?scope=all").await;
    assert_eq!(admin_status, StatusCode::OK);
    assert_eq!(all["payments"][0]["note"], note);

    let mut db = web.app.service.store.write().await.unwrap();
    let immutable = sqlx::query("UPDATE rust_payment_notes SET note='tampered' WHERE payment_id=?")
        .bind(payment_id)
        .execute(&mut *db)
        .await
        .expect_err("payment memo updates must be rejected");
    assert!(
        immutable
            .to_string()
            .contains("payment notes are immutable")
    );
    db.rollback().await.unwrap();

    create_netting_pair(&web.app, "legacy-payment").await;
    let balance = web
        .app
        .service
        .netting_balance(&payer(), 2, 3)
        .await
        .expect("legacy pair balance");
    let legacy_payload = json!({"user_a":2,"user_b":3,"digest":balance["digest"]});
    let (legacy_status, legacy_payment) = web
        .post(
            &payer_session,
            "/netting/payments",
            &legacy_payload,
            "legacy-payment-key",
        )
        .await;
    assert_eq!(
        legacy_status,
        StatusCode::OK,
        "legacy request: {legacy_payment}"
    );
    let (legacy_detail_status, legacy_detail) = web
        .get(
            &payer_session,
            &format!("/netting/payments/{}", legacy_payment["id"]),
        )
        .await;
    assert_eq!(legacy_detail_status, StatusCode::OK);
    assert!(legacy_detail.get("note").is_none());
    assert!(legacy_detail.get("reference").is_none());
    assert_eq!(web.rows("rust_payment_notes").await.len(), 1);

    let reopened = web.restart_ledger().await;
    let persisted = reopened
        .service
        .netting_payments(&payer(), "mine", Some(payment_id))
        .await
        .expect("payment notes survive reopening the ledger");
    assert_eq!(persisted["note"], note);
    assert_eq!(persisted["reference"], reference);
}

#[tokio::test]
async fn deletion_scope_route_is_retired_while_one_step_delete_retry_and_pre_upgrade_scope_work() {
    let web = ApiHarness::with_config(support::legacy::fixture_data(), true, |cfg| {
        cfg.external_writes = true;
    })
    .await;
    let admin_session = web.login("fixture-admin-token", 1).await;
    let payer_session = web.login("fixture-payer-token", 3).await;

    let (scope_status, _) = web
        .get(&admin_session, "/accounts/100/deletion-scope")
        .await;
    assert_eq!(scope_status, StatusCode::NOT_FOUND);
    let (user_status, _) = web
        .get(&payer_session, "/accounts/100/deletion-scope")
        .await;
    assert_eq!(user_status, StatusCode::NOT_FOUND);

    let cycle = create_cycle(&web.app, 100, "one-step-delete-cycle").await;
    let cycle_id = cycle["id"].as_i64().unwrap();
    let preview = cycle_preview(&web, &admin_session, cycle_id, "one-step-delete-preview").await;
    let payload = json!({
        "preview_id": preview["id"],
        "renewals": [],
        "delete_cycle_ids": [cycle_id]
    });
    let (status, result) = web
        .post(&admin_session, "/settlements", &payload, "one-step-settle")
        .await;
    assert_eq!(status, StatusCode::OK, "settlement response: {result}");
    let job_id = result["deletions"][0]["id"].as_i64().unwrap();
    assert_eq!(result["deletions"][0]["status"], "queued");
    assert!(web.rows("rust_deletion_scopes").await.is_empty());

    // Simulate a pre-upgrade `rust_deletion_scopes` row saved before v0.14.0, then add a shadow child.
    let mut db = web.app.service.store.write().await.unwrap();
    sqlx::query("INSERT INTO rust_deletion_scopes(deletion_id,digest,snapshot) VALUES(?,?,?)")
        .bind(job_id)
        .bind("pre-upgrade-stale-digest")
        .bind("{\"digest\":\"pre-upgrade-stale-digest\",\"targets\":[]}")
        .execute(&mut *db)
        .await
        .unwrap();
    db.commit().await.unwrap();

    let mut source: Value =
        serde_json::from_slice(&std::fs::read(&web.fixture_path).unwrap()).unwrap();
    source["accounts"].as_array_mut().unwrap().push(json!({
        "id":103,"name":"Fixture child 103","platform":"openai","status":"active",
        "deleted":false,"parent_account_id":100,"created_at":"2025-01-01T00:00:00+00:00"
    }));
    web.write_source(&source);
    web.app
        .service
        .sync(true)
        .await
        .expect("sync newly observed shadow account");

    web.app
        .pending_deletions()
        .await
        .expect("pre-upgrade scope mismatch fails job safely without panicking");
    let failed_job = &web.rows("account_deletions").await[0];
    assert_eq!(failed_job["status"], "failed");
    assert!(
        failed_job["error"]
            .as_str()
            .unwrap_or("")
            .contains("删除范围已变化"),
        "unexpected error: {failed_job}"
    );
    let failed_version = failed_job["version"].as_i64().unwrap();

    // One-step retry without `scope_digest` clears the pre-upgrade scope row and re-queues cleanly,
    // and repeating with the same Idempotency-Key replays the cached response without version drift.
    let retry_path = format!("/account-deletions/{job_id}/retry");
    let (retry_status, retried) = web
        .post(
            &admin_session,
            &retry_path,
            &json!({"version": failed_version}),
            "one-step-retry",
        )
        .await;
    assert_eq!(retry_status, StatusCode::OK, "retry response: {retried}");
    assert_eq!(retried["status"], "queued");
    assert!(
        web.rows("rust_deletion_scopes").await.is_empty(),
        "stale pre-upgrade scope row is cleared on explicit admin retry"
    );

    let (replay_status, replayed) = web
        .post(
            &admin_session,
            &retry_path,
            &json!({"version": failed_version}),
            "one-step-retry",
        )
        .await;
    assert_eq!(replay_status, StatusCode::OK);
    assert_eq!(replayed, retried);
}

#[tokio::test]
async fn verify_offline_creates_no_audit_spam_multi_session_falls_back_and_void_reconciles_external_deletion()
 {
    use axum::{
        Json, Router,
        extract::{Path as AxumPath, State},
        http::{HeaderMap, header},
        routing::get,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    #[derive(Clone)]
    struct UpstreamState {
        fixture_path: std::path::PathBuf,
        expire_first_token: Arc<AtomicBool>,
        auth_503: Arc<AtomicBool>,
        delete_200_calls: Arc<AtomicUsize>,
    }

    async fn upstream_auth(
        State(state): State<UpstreamState>,
        headers: HeaderMap,
    ) -> (StatusCode, Json<Value>) {
        if state.auth_503.load(Ordering::SeqCst) {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"code": 503, "message": "upstream unavailable"})),
            );
        }
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        match token {
            "Bearer expired-admin-token" if !state.expire_first_token.load(Ordering::SeqCst) => (
                StatusCode::OK,
                Json(
                    json!({"code":0,"data":{"id":1,"username":"Fixture Admin","role":"admin","status":"active"}}),
                ),
            ),
            "Bearer valid-admin-token" => (
                StatusCode::OK,
                Json(
                    json!({"code":0,"data":{"id":1,"username":"Fixture Admin","role":"admin","status":"active"}}),
                ),
            ),
            "Bearer user-token" => (
                StatusCode::OK,
                Json(
                    json!({"code":0,"data":{"id":2,"username":"Fixture Creditor","role":"user","status":"active"}}),
                ),
            ),
            _ => (StatusCode::UNAUTHORIZED, Json(json!({"code": 1}))),
        }
    }

    async fn upstream_delete_account(
        State(state): State<UpstreamState>,
        headers: HeaderMap,
        AxumPath(id): AxumPath<i64>,
    ) -> (StatusCode, Json<Value>) {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if token != "Bearer valid-admin-token" {
            return (StatusCode::UNAUTHORIZED, Json(json!({"code": 401})));
        }
        if id == 200 {
            state.delete_200_calls.fetch_add(1, Ordering::SeqCst);
        }
        let mut source: Value =
            serde_json::from_slice(&std::fs::read(&state.fixture_path).unwrap()).unwrap();
        for account in source["accounts"].as_array_mut().unwrap() {
            if account["id"] == id {
                account["deleted"] = json!(true);
            }
        }
        std::fs::write(&state.fixture_path, serde_json::to_vec(&source).unwrap()).unwrap();
        (StatusCode::OK, Json(json!({"code": 0})))
    }

    let shared_path = Arc::new(std::sync::Mutex::new(std::path::PathBuf::new()));
    let expire_first_token = Arc::new(AtomicBool::new(false));
    let auth_503 = Arc::new(AtomicBool::new(false));
    let delete_200_calls = Arc::new(AtomicUsize::new(0));
    let router = Router::new()
        .route(
            "/api/v1/auth/me",
            get({
                let path_holder = shared_path.clone();
                let expire_flag = expire_first_token.clone();
                let auth_503_flag = auth_503.clone();
                let calls_flag = delete_200_calls.clone();
                move |headers| {
                    let st = UpstreamState {
                        fixture_path: path_holder.lock().unwrap().clone(),
                        expire_first_token: expire_flag.clone(),
                        auth_503: auth_503_flag.clone(),
                        delete_200_calls: calls_flag.clone(),
                    };
                    upstream_auth(State(st), headers)
                }
            }),
        )
        .route(
            "/api/v1/admin/accounts/{id}",
            axum::routing::delete({
                let path_holder = shared_path.clone();
                let expire_flag = expire_first_token.clone();
                let auth_503_flag = auth_503.clone();
                let calls_flag = delete_200_calls.clone();
                move |headers, id| {
                    let st = UpstreamState {
                        fixture_path: path_holder.lock().unwrap().clone(),
                        expire_first_token: expire_flag.clone(),
                        auth_503: auth_503_flag.clone(),
                        delete_200_calls: calls_flag.clone(),
                    };
                    upstream_delete_account(State(st), headers, id)
                }
            }),
        );

    let web =
        ApiHarness::with_upstream_router(support::legacy::fixture_data(), true, router, |cfg| {
            *shared_path.lock().unwrap() = cfg.fixture.clone().unwrap();
            cfg.external_writes = true;
        })
        .await;

    let session_expired = web.login("expired-admin-token", 1).await;
    let session_valid = web.login("valid-admin-token", 1).await;
    let session_user = web.login("user-token", 2).await;

    // 1. Multi-session fallback: settle cycle 200 with session_expired, then expire its upstream token.
    let c200 = create_cycle(&web.app, 200, "fallback-cycle-200").await["id"]
        .as_i64()
        .unwrap();
    let p200 = cycle_preview(&web, &session_expired, c200, "fallback-preview-200").await;
    let (s200_status, s200_res) = web
        .post(
            &session_expired,
            "/settlements",
            &json!({"preview_id": p200["id"], "renewals": [], "delete_cycle_ids": [c200]}),
            "fallback-settle-200",
        )
        .await;
    assert_eq!(s200_status, StatusCode::OK);
    let job_200 = s200_res["deletions"][0]["id"].as_i64().unwrap();

    expire_first_token.store(true, Ordering::SeqCst);
    web.app.pending_deletions().await.unwrap();
    let row_200 = web
        .rows("account_deletions")
        .await
        .into_iter()
        .find(|r| r["id"] == job_200)
        .unwrap();
    assert_eq!(
        row_200["status"], "done",
        "delete_upstream falls back to another active session of the same admin actor: {row_200}"
    );
    assert_eq!(delete_200_calls.load(Ordering::SeqCst), 1);

    // 2. Offline verify zero-audit-spam: put account 100 job into 'verify' while inventory source is unreachable ("unknown").
    let c100 = create_cycle(&web.app, 100, "verify-race-cycle-100").await["id"]
        .as_i64()
        .unwrap();
    let p100 = cycle_preview(&web, &session_valid, c100, "verify-race-preview-100").await;
    let (s100_status, s100_res) = web
        .post(
            &session_valid,
            "/settlements",
            &json!({"preview_id": p100["id"], "renewals": [], "delete_cycle_ids": [c100]}),
            "verify-race-settle-100",
        )
        .await;
    assert_eq!(s100_status, StatusCode::OK);
    let job_100 = s100_res["deletions"][0]["id"].as_i64().unwrap();

    {
        let mut db = web.app.service.store.write().await.unwrap();
        sqlx::query(
            "UPDATE account_deletions SET status='verify',error='确认超时，等待核验' WHERE id=?",
        )
        .bind(job_100)
        .execute(&mut *db)
        .await
        .unwrap();
        db.commit().await.unwrap();
    }
    let valid_source_bytes = std::fs::read(&web.fixture_path).unwrap();
    std::fs::write(&web.fixture_path, b"not-valid-json").unwrap();
    let before_audit_len = web.rows("audit").await.len();
    let before_version = web
        .rows("account_deletions")
        .await
        .into_iter()
        .find(|r| r["id"] == job_100)
        .unwrap()["version"]
        .as_i64()
        .unwrap();

    for _ in 0..3 {
        web.app.pending_deletions().await.unwrap();
    }
    let after_offline = web
        .rows("account_deletions")
        .await
        .into_iter()
        .find(|r| r["id"] == job_100)
        .unwrap();
    assert_eq!(after_offline["status"], "verify");
    assert_eq!(
        after_offline["version"].as_i64().unwrap(),
        before_version,
        "offline verify must not bump version on every poll"
    );
    assert_eq!(
        web.rows("audit").await.len(),
        before_audit_len,
        "offline verify must not spam duplicate audit rows"
    );

    // 2b. While source is offline ("unknown"), non-admin void is rejected 403 immediately before touching
    // deletion_lock/reconcile, and admin void returns 503 preserving the 'verify' job intact!
    let sid_100 = web
        .rows("settlements")
        .await
        .into_iter()
        .find(|s| s["cycle_id"] == c100 && s["status"] == "active")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let (user_void_status, _) = web
        .post(
            &session_user,
            &format!("/settlements/{sid_100}/void"),
            &json!({}),
            "non-admin-void-offline-100",
        )
        .await;
    assert_eq!(user_void_status, StatusCode::FORBIDDEN);
    let (offline_void_status, offline_void_res) = web
        .post(
            &session_valid,
            &format!("/settlements/{sid_100}/void"),
            &json!({}),
            "admin-void-offline-100",
        )
        .await;
    assert_eq!(
        offline_void_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "void must refuse with 503 when verify job outcome is unknown: {offline_void_res}"
    );
    assert_eq!(
        web.rows("account_deletions")
            .await
            .into_iter()
            .find(|r| r["id"] == job_100)
            .unwrap()["status"],
        "verify",
        "verify job must NOT be wiped to cancelled while source is unreachable"
    );

    // 2c. Source recovers and shows account 100 still present -> void reconciles 'verify' -> 'failed' -> 'cancelled' and reopens cycle.
    std::fs::write(&web.fixture_path, &valid_source_bytes).unwrap();
    let (present_void_status, present_void_res) = web
        .post(
            &session_valid,
            &format!("/settlements/{sid_100}/void"),
            &json!({}),
            "void-reconciles-present-100",
        )
        .await;
    assert_eq!(
        present_void_status,
        StatusCode::OK,
        "void cancels verify job once source confirms account is still present: {present_void_res}"
    );
    assert_eq!(
        web.rows("account_deletions")
            .await
            .into_iter()
            .find(|r| r["id"] == job_100)
            .unwrap()["status"],
        "cancelled"
    );

    // 2d. Re-settle c100 and trigger transient upstream auth 503 during delete_upstream -> records transient message, not credential blame.
    let p100_b = cycle_preview(&web, &session_valid, c100, "verify-race-preview-100-b").await;
    let (s100_b_status, s100_b_res) = web
        .post(
            &session_valid,
            "/settlements",
            &json!({"preview_id": p100_b["id"], "renewals": [], "delete_cycle_ids": [c100]}),
            "verify-race-settle-100-b",
        )
        .await;
    assert_eq!(s100_b_status, StatusCode::OK);
    let job_100_b = s100_b_res["deletions"][0]["id"].as_i64().unwrap();
    auth_503.store(true, Ordering::SeqCst);
    web.app.pending_deletions().await.unwrap();
    auth_503.store(false, Ordering::SeqCst);
    let failed_503_row = web
        .rows("account_deletions")
        .await
        .into_iter()
        .find(|r| r["id"] == job_100_b)
        .unwrap();
    assert_eq!(failed_503_row["status"], "failed");
    assert_eq!(failed_503_row["error"], "登录校验暂不可用，请稍后重试删除");

    // 3. Void vs external deletion race: job_100_b is 'verify' while upstream source shows account 100 & shadows deleted.
    {
        let mut db = web.app.service.store.write().await.unwrap();
        sqlx::query(
            "UPDATE account_deletions SET status='verify',error='确认超时，等待核验' WHERE id=?",
        )
        .bind(job_100_b)
        .execute(&mut *db)
        .await
        .unwrap();
        db.commit().await.unwrap();
    }
    let mut deleted_source: Value = serde_json::from_slice(&valid_source_bytes).unwrap();
    for account in deleted_source["accounts"].as_array_mut().unwrap() {
        if [100, 101, 102].contains(&account["id"].as_i64().unwrap_or(0)) {
            account["deleted"] = json!(true);
        }
    }
    web.write_source(&deleted_source);
    let sid_100_b = web
        .rows("settlements")
        .await
        .into_iter()
        .find(|s| s["cycle_id"] == c100 && s["status"] == "active")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    let (void_status, void_res) = web
        .post(
            &session_valid,
            &format!("/settlements/{sid_100_b}/void"),
            &json!({}),
            "void-reconciles-verify-100",
        )
        .await;
    assert_eq!(
        void_status,
        StatusCode::OK,
        "void reconciles already-deleted verify job instead of 409 deadlock: {void_res}"
    );
    let reconciled_100 = web
        .rows("account_deletions")
        .await
        .into_iter()
        .find(|r| r["id"] == job_100_b)
        .unwrap();
    assert_eq!(reconciled_100["status"], "done");
    assert_eq!(
        web.rows("cycles")
            .await
            .into_iter()
            .find(|c| c["id"] == c100)
            .unwrap()["status"],
        "open"
    );
}

#[tokio::test]
async fn deleted_account_retains_open_cycle_and_history_while_http_hardening_holds() {
    let web = ApiHarness::new().await;
    let admin_session = web.login("fixture-admin-token", 1).await;

    // 1. HTTP hardening: malformed query -> 422; trailing slash -> relative redirect; start-confirm without source_usage_id.
    let (bad_percent_status, _) = web.get(&admin_session, "/orders?scope=mine&bad=%FF").await;
    assert_eq!(bad_percent_status, StatusCode::UNPROCESSABLE_ENTITY);
    let (dup_key_status, _) = web
        .get(&admin_session, "/orders?scope=mine&scope=all")
        .await;
    assert_eq!(dup_key_status, StatusCode::UNPROCESSABLE_ENTITY);
    let (bad_limit_status, _) = web.get(&admin_session, "/audit?limit=not-an-int").await;
    assert_eq!(bad_limit_status, StatusCode::UNPROCESSABLE_ENTITY);

    let slash_resp = web.raw_get(Some(&admin_session), "/overview/?x=1").await;
    assert!(slash_resp.status().is_redirection());
    let location = slash_resp
        .headers()
        .get(axum::http::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(location, "/settlement/api/v1/overview?x=1");

    let (est_status, est_cycle) = web
        .post(
            &admin_session,
            "/cycles",
            &json!({
                "account_id": 200,
                "name": "Date estimate 200",
                "cost": "5.00",
                "creditor_id": 2,
                "start": "2025-01-01T00:00:00+00:00",
                "start_mode": "date_estimate"
            }),
            "create-est-200",
        )
        .await;
    assert_eq!(est_status, StatusCode::OK);
    let est_id = est_cycle["id"].as_i64().unwrap();
    let (confirm_status, _) = web
        .post(
            &admin_session,
            &format!("/cycles/{est_id}/start-confirm"),
            &json!({
                "version": 1,
                "start": "2025-01-01T00:00:00+00:00",
                "method": "first_usage_after"
            }),
            "confirm-without-source-usage-id",
        )
        .await;
    assert_eq!(confirm_status, StatusCode::OK);

    // 2. Deleted-account financial retention: open cycle stays in overview & settles cleanly; settled cycle stays in history & voids.
    let c100 = create_cycle(&web.app, 100, "deleted-open-100").await["id"]
        .as_i64()
        .unwrap();
    let mut source: Value =
        serde_json::from_slice(&std::fs::read(&web.fixture_path).unwrap()).unwrap();
    for account in source["accounts"].as_array_mut().unwrap() {
        if account["id"] == 100 {
            account["deleted"] = json!(true);
        }
    }
    web.write_source(&source);
    web.app.service.sync(true).await.unwrap();

    let (ov_status, overview) = web.get(&admin_session, "/overview").await;
    assert_eq!(ov_status, StatusCode::OK);
    assert!(overview["unread_count"].is_i64());
    let acc_100 = overview["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == 100)
        .expect("deleted account with open cycle must remain visible in overview");
    assert_eq!(acc_100["deleted"], true);
    assert_eq!(acc_100["cycle"]["id"], c100);

    // Settling with delete_cycle_ids containing an already-deleted account skips duplicate deletion queueing idempotently.
    let p100 = cycle_preview(&web, &admin_session, c100, "deleted-preview-100").await;
    let (settle_status, settle_res) = web
        .post(
            &admin_session,
            "/settlements",
            &json!({"preview_id": p100["id"], "renewals": [], "delete_cycle_ids": [c100]}),
            "deleted-settle-100",
        )
        .await;
    assert_eq!(settle_status, StatusCode::OK);
    assert!(
        settle_res
            .get("deletions")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty),
        "already-deleted account must not queue a duplicate account_deletions row"
    );
    assert!(web.rows("account_deletions").await.is_empty());

    // Once settled (no open cycle), deleted account leaves active overview but stays in /history and can be voided.
    let (_, overview_after) = web.get(&admin_session, "/overview").await;
    assert!(
        overview_after["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["id"] != 100)
    );
    let (_, history) = web.get(&admin_session, "/history").await;
    let hist_100 = history["cycles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == c100)
        .expect("settled cycle of deleted account remains in history");
    assert_eq!(hist_100["status"], "settled");
    let sid_100 = hist_100["settlement_id"].as_i64().unwrap();

    let (void_status, _) = web
        .post(
            &admin_session,
            &format!("/settlements/{sid_100}/void"),
            &json!({}),
            "deleted-void-100",
        )
        .await;
    assert_eq!(void_status, StatusCode::OK);

    // Independent open cycle on a deleted account propagates `account_deleted == 1` in `/previews`.
    let preview_reopened =
        cycle_preview(&web, &admin_session, c100, "deleted-reopened-preview-100").await;
    assert_eq!(preview_reopened["cycles"][0]["cycle"]["account_deleted"], 1);
}

#[tokio::test]
async fn reparented_target_and_detached_shadow_child_guard_deletion_safety_and_cross_upgrade_idempotency_replays()
 {
    use axum::{
        Json, Router,
        extract::{Path as AxumPath, State},
        http::{HeaderMap, header},
        routing::get,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[derive(Clone)]
    struct Upstream {
        fixture_path: std::path::PathBuf,
        delete_200_calls: Arc<AtomicUsize>,
        delete_100_calls: Arc<AtomicUsize>,
    }

    async fn auth(headers: HeaderMap) -> (StatusCode, Json<Value>) {
        let token = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if token == "Bearer valid-admin" {
            (
                StatusCode::OK,
                Json(
                    json!({"code":0,"data":{"id":1,"username":"Fixture Admin","role":"admin","status":"active"}}),
                ),
            )
        } else {
            (StatusCode::UNAUTHORIZED, Json(json!({"code": 1})))
        }
    }

    async fn delete_account(
        State(state): State<Upstream>,
        AxumPath(id): AxumPath<i64>,
    ) -> (StatusCode, Json<Value>) {
        if id == 200 {
            state.delete_200_calls.fetch_add(1, Ordering::SeqCst);
        }
        if id == 100 {
            state.delete_100_calls.fetch_add(1, Ordering::SeqCst);
            // Simulate PostgreSQL `ON DELETE SET NULL`: parent 100 is deleted, while former shadow child 101
            // detaches (`parent_account_id = null`, so `inventory::roots` gives `101` `root_id = 101`) and survives!
            let mut source: Value =
                serde_json::from_slice(&std::fs::read(&state.fixture_path).unwrap()).unwrap();
            for account in source["accounts"].as_array_mut().unwrap() {
                if account["id"] == 100 {
                    account["deleted"] = json!(true);
                } else if account["id"] == 101 || account["id"] == 102 {
                    account["parent_account_id"] = Value::Null;
                    account["deleted"] = json!(account["id"] == 102);
                }
            }
            std::fs::write(&state.fixture_path, serde_json::to_vec(&source).unwrap()).unwrap();
        }
        (StatusCode::OK, Json(json!({"code": 0})))
    }

    let shared_path = Arc::new(std::sync::Mutex::new(std::path::PathBuf::new()));
    let delete_200_calls = Arc::new(AtomicUsize::new(0));
    let delete_100_calls = Arc::new(AtomicUsize::new(0));
    let router = Router::new().route("/api/v1/auth/me", get(auth)).route(
        "/api/v1/admin/accounts/{id}",
        axum::routing::delete({
            let path_holder = shared_path.clone();
            let d200 = delete_200_calls.clone();
            let d100 = delete_100_calls.clone();
            move |id| {
                let st = Upstream {
                    fixture_path: path_holder.lock().unwrap().clone(),
                    delete_200_calls: d200.clone(),
                    delete_100_calls: d100.clone(),
                };
                delete_account(State(st), id)
            }
        }),
    );

    let web =
        ApiHarness::with_upstream_router(support::legacy::fixture_data(), true, router, |cfg| {
            *shared_path.lock().unwrap() = cfg.fixture.clone().unwrap();
            cfg.external_writes = true;
        })
        .await;
    let admin_session = web.login("valid-admin", 1).await;

    // 1a. Enqueue guard: if account 300 was reparented into a shadow child (`root_id != id`), `settle` rejects `delete_cycle_ids`.
    let c300 = create_cycle(&web.app, 300, "reparent-before-settle-300").await["id"]
        .as_i64()
        .unwrap();
    let p300 = cycle_preview(&web, &admin_session, c300, "reparent-preview-300").await;
    {
        let mut source: Value =
            serde_json::from_slice(&std::fs::read(&web.fixture_path).unwrap()).unwrap();
        for a in source["accounts"].as_array_mut().unwrap() {
            if a["id"] == 300 {
                a["parent_account_id"] = json!(200);
            }
        }
        web.write_source(&source);
        web.app.service.sync(true).await.unwrap();
    }
    let (s300_status, s300_body) = web
        .post(
            &admin_session,
            "/settlements",
            &json!({"preview_id": p300["id"], "renewals": [], "delete_cycle_ids": [c300]}),
            "reparent-settle-300",
        )
        .await;
    assert_eq!(
        s300_status,
        StatusCode::CONFLICT,
        "reparented account must be rejected on settle delete enqueue: {s300_body}"
    );
    assert!(web.rows("account_deletions").await.is_empty());

    // Restore 300 to root, then test 1b: reparenting account 200 AFTER enqueue causes `probe_deletion` to return `"changed"` without calling upstream DELETE!
    {
        let mut source: Value =
            serde_json::from_slice(&std::fs::read(&web.fixture_path).unwrap()).unwrap();
        for a in source["accounts"].as_array_mut().unwrap() {
            if a["id"] == 300 {
                a["parent_account_id"] = Value::Null;
            }
        }
        web.write_source(&source);
        web.app.service.sync(true).await.unwrap();
    }
    let c200 = create_cycle(&web.app, 200, "reparent-after-enqueue-200").await["id"]
        .as_i64()
        .unwrap();
    let p200 = cycle_preview(&web, &admin_session, c200, "reparent-preview-200").await;
    let (s200_status, s200_res) = web
        .post(
            &admin_session,
            "/settlements",
            &json!({"preview_id": p200["id"], "renewals": [], "delete_cycle_ids": [c200]}),
            "reparent-settle-200",
        )
        .await;
    assert_eq!(s200_status, StatusCode::OK);
    let job_200 = s200_res["deletions"][0]["id"].as_i64().unwrap();
    {
        let mut source: Value =
            serde_json::from_slice(&std::fs::read(&web.fixture_path).unwrap()).unwrap();
        for a in source["accounts"].as_array_mut().unwrap() {
            if a["id"] == 200 {
                a["parent_account_id"] = json!(300);
            }
        }
        web.write_source(&source);
    }
    web.app.pending_deletions().await.unwrap();
    assert_eq!(
        delete_200_calls.load(Ordering::SeqCst),
        0,
        "upstream DELETE must NEVER be called on a reparented account"
    );
    let row_200 = web
        .rows("account_deletions")
        .await
        .into_iter()
        .find(|r| r["id"] == job_200)
        .unwrap();
    assert_eq!(row_200["status"], "failed");
    assert_eq!(row_200["error"], "账号身份已变化，未执行删除");

    // If reparented account 200 is subsequently deleted upstream (`deleted = true`) with no surviving children,
    // retrying the failed job must settle cleanly to `"done"` instead of getting stuck on `"changed"`.
    {
        let mut source: Value =
            serde_json::from_slice(&std::fs::read(&web.fixture_path).unwrap()).unwrap();
        for a in source["accounts"].as_array_mut().unwrap() {
            if a["id"] == 200 {
                a["deleted"] = json!(true);
            }
        }
        web.write_source(&source);
    }
    let (retry_200_status, _) = web
        .post(
            &admin_session,
            &format!("/account-deletions/{job_200}/retry"),
            &json!({"version": row_200["version"]}),
            "retry-reparented-deleted-200",
        )
        .await;
    assert_eq!(retry_200_status, StatusCode::OK);
    web.app.pending_deletions().await.unwrap();
    assert_eq!(delete_200_calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        web.rows("account_deletions")
            .await
            .into_iter()
            .find(|r| r["id"] == job_200)
            .unwrap()["status"],
        "done",
        "already-deleted account must settle to done even if reparented before deletion"
    );

    // 2. Post-DELETE detached shadow child absence check:
    // Account 100 has shadow children 101 & 102. Upstream DELETE deletes 100 and 102, while 101 detaches (`root_id = 101`) and survives!
    let c100 = create_cycle(&web.app, 100, "detached-shadow-100").await["id"]
        .as_i64()
        .unwrap();
    let p100 = cycle_preview(&web, &admin_session, c100, "detached-shadow-preview-100").await;
    let (s100_status, s100_res) = web
        .post(
            &admin_session,
            "/settlements",
            &json!({"preview_id": p100["id"], "renewals": [], "delete_cycle_ids": [c100]}),
            "detached-shadow-settle-100",
        )
        .await;
    assert_eq!(s100_status, StatusCode::OK);
    let job_100 = s100_res["deletions"][0]["id"].as_i64().unwrap();

    web.app.pending_deletions().await.unwrap();
    assert_eq!(delete_100_calls.load(Ordering::SeqCst), 1);
    let row_100 = web
        .rows("account_deletions")
        .await
        .into_iter()
        .find(|r| r["id"] == job_100)
        .unwrap();
    assert_eq!(
        row_100["status"], "failed",
        "surviving detached shadow child 101 (root_id == 101) must prevent false 'done': {row_100}"
    );
    assert!(
        !web.rows("rust_deletion_scopes").await.is_empty(),
        "queued -> running must snapshot live target set into rust_deletion_scopes"
    );

    // Even if job is in 'verify' and later shadow child 101 is replaced by a recycled ID 101 with a different created_at,
    // probe_deletion checks matching created_at so once original 101 is gone, verify settles to 'done'.
    {
        let mut db = web.app.service.store.write().await.unwrap();
        sqlx::query("UPDATE account_deletions SET status='verify' WHERE id=?")
            .bind(job_100)
            .execute(&mut *db)
            .await
            .unwrap();
        db.commit().await.unwrap();
    }
    web.app.pending_deletions().await.unwrap();
    assert_eq!(
        web.rows("account_deletions")
            .await
            .into_iter()
            .find(|r| r["id"] == job_100)
            .unwrap()["status"],
        "failed",
        "verify polling also catches surviving detached shadow child 101"
    );

    // Explicit admin one-step retry (`POST /account-deletions/{id}/retry` without `scope_digest`) while
    // parent 100 is already `deleted = 1` and detached shadow child 101 is STILL alive MUST preserve
    // the recorded target snapshot and keep the job `failed` instead of falsely marking it `"done"`.
    let failed_ver_100 = web
        .rows("account_deletions")
        .await
        .into_iter()
        .find(|r| r["id"] == job_100)
        .unwrap()["version"]
        .as_i64()
        .unwrap();
    let (retry_100_status, _) = web
        .post(
            &admin_session,
            &format!("/account-deletions/{job_100}/retry"),
            &json!({"version": failed_ver_100}),
            "retry-detached-shadow-still-alive-100",
        )
        .await;
    assert_eq!(retry_100_status, StatusCode::OK);
    web.app.pending_deletions().await.unwrap();
    assert_eq!(
        delete_100_calls.load(Ordering::SeqCst),
        1,
        "already-deleted parent must not receive redundant upstream DELETE"
    );
    let after_retry_100 = web
        .rows("account_deletions")
        .await
        .into_iter()
        .find(|r| r["id"] == job_100)
        .unwrap();
    assert_eq!(
        after_retry_100["status"], "failed",
        "one-step retry must NOT drop rust_deletion_scopes.snapshot or falsely mark 'done' while detached 101 survives"
    );

    // Once detached shadow child 101 is deleted or recycled with a new `created_at`, one-step retry settles cleanly to `"done"`.
    {
        let mut source: Value =
            serde_json::from_slice(&std::fs::read(&web.fixture_path).unwrap()).unwrap();
        for a in source["accounts"].as_array_mut().unwrap() {
            if a["id"] == 101 {
                a["created_at"] = json!("2026-09-01T00:00:00+00:00");
            }
        }
        web.write_source(&source);
    }
    let (retry2_100_status, _) = web
        .post(
            &admin_session,
            &format!("/account-deletions/{job_100}/retry"),
            &json!({"version": after_retry_100["version"]}),
            "retry-detached-shadow-gone-100",
        )
        .await;
    assert_eq!(retry2_100_status, StatusCode::OK);
    web.app.pending_deletions().await.unwrap();
    assert_eq!(
        web.rows("account_deletions")
            .await
            .into_iter()
            .find(|r| r["id"] == job_100)
            .unwrap()["status"],
        "done",
        "recycled child ID with different created_at does not block deletion completion"
    );

    // 5. Cross-upgrade Idempotency-Key replay compatibility:
    // Seed a pre-upgrade `requests` row hashed under fd3f4ed's legacy `normalize_datetime` format.
    let pre_upgrade_legacy_payload = json!({
        "account_id": 300,
        "name": "Pre-upgrade cycle",
        "cost": "12.00",
        "creditor_id": 2,
        "start": "2025-01-01T08:00:00+08:00",
        "start_mode": "exact",
        "cost_kind": "exact",
    });
    let pre_upgrade_sig = settlement::json::digest(&json!(["create", pre_upgrade_legacy_payload]));
    let stored_response = json!({"id": 777});
    {
        let mut db = web.app.service.store.write().await.unwrap();
        sqlx::query("INSERT INTO requests(actor_id,key,signature,response) VALUES(1,?,?,?)")
            .bind("pre-upgrade-idem-key")
            .bind(&pre_upgrade_sig)
            .bind(settlement::json::dumps(&stored_response))
            .execute(&mut *db)
            .await
            .unwrap();
        db.commit().await.unwrap();
    }

    let before_cycles = web.rows("cycles").await.len();
    let (replay_status, replay_body) = web
        .post(
            &admin_session,
            "/cycles",
            &json!({
                "account_id": 300,
                "name": "Pre-upgrade cycle",
                "cost": "12.00",
                "creditor_id": 2,
                "start": "2025-01-01T08:00:00+08:00",
                "start_mode": "exact"
            }),
            "pre-upgrade-idem-key",
        )
        .await;
    assert_eq!(
        replay_status,
        StatusCode::OK,
        "retrying in-flight pre-upgrade request with same Idempotency-Key must replay: {replay_body}"
    );
    assert_eq!(replay_body, stored_response);
    assert_eq!(web.rows("cycles").await.len(), before_cycles);

    let (conflict_status, _) = web
        .post(
            &admin_session,
            "/cycles",
            &json!({
                "account_id": 300,
                "name": "Pre-upgrade cycle",
                "cost": "12.00",
                "creditor_id": 2,
                "start": "2025-01-01T08:00:01+08:00",
                "start_mode": "exact"
            }),
            "pre-upgrade-idem-key",
        )
        .await;
    assert_eq!(
        conflict_status,
        StatusCode::CONFLICT,
        "different timestamp under same Idempotency-Key must still 409"
    );
}
