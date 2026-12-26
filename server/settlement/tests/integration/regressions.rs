use crate::support;

use std::{
    sync::{
        Arc,
        atomic::{AtomicU16, AtomicUsize, Ordering},
    },
    time::Duration,
};

use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, header},
    routing::get,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Method;
use serde_json::{Value, json};
use settlement::store::{exec, optional, put};
use support::{
    http::HttpHarness,
    legacy::{END, START, fixture_data},
};
use tokio::sync::Notify;

#[tokio::test]
async fn bootstrap_returns_aggregated_state_and_deduplicates_in_flight_auth_with_zero_ttl() {
    let auth_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&auth_hits);
    let upstream = Router::new().route(
        "/api/v1/auth/me",
        get(move |headers: HeaderMap| {
            let hits = Arc::clone(&hits_clone);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(80)).await;
                support::http::default_fake_auth(headers).await
            }
        }),
    );

    let harness = HttpHarness::with_upstream_router(fixture_data(), true, upstream, |_| {}).await;
    let admin_session = harness.login("fixture-admin-token", 1).await;
    let hits_after_login = auth_hits.load(Ordering::SeqCst);
    assert_eq!(hits_after_login, 1, "SSO start calls upstream once");

    // 3 concurrent /bootstrap requests with the same session token share 1 in-flight upstream verify.
    let (r1, r2, r3) = tokio::join!(
        harness.get(&admin_session, "/bootstrap"),
        harness.get(&admin_session, "/bootstrap"),
        harness.get(&admin_session, "/bootstrap"),
    );
    for (status, body) in [&r1, &r2, &r3] {
        assert_eq!(*status, StatusCode::OK);
        assert_eq!(body["me"]["id"], 1);
        assert_eq!(body["me"]["role"], "admin");
        assert!(body["me"]["version"].as_str().is_some());
        assert!(body["overview"]["accounts"].is_array());
        assert!(body["vendors"]["vendors"].is_array());
        assert!(body["account_state"]["active_ids"].is_array());
    }
    assert_eq!(
        auth_hits.load(Ordering::SeqCst),
        hits_after_login + 1,
        "concurrent in-flight requests must deduplicate into 1 upstream auth/me call"
    );

    // A subsequent sequential request MUST hit upstream again (strict 0ms TTL — no completed-auth cache).
    let (s4, _) = harness.get(&admin_session, "/bootstrap").await;
    assert_eq!(s4, StatusCode::OK);
    assert_eq!(
        auth_hits.load(Ordering::SeqCst),
        hits_after_login + 2,
        "completed auth must NOT be cached across sequential requests"
    );

    harness.close().await;
}

#[tokio::test]
async fn http_compression_gzip_json_and_precompressed_static_assets() {
    let harness = HttpHarness::with_config(fixture_data(), true, |cfg| {
        let assets = cfg.assets.join("assets");
        std::fs::create_dir_all(&assets).unwrap();
        std::fs::write(cfg.assets.join("index.html"), b"<html>ok</html>").unwrap();
        let raw_js = "console.log('".to_owned() + &"a".repeat(2048) + "');";
        std::fs::write(assets.join("app.js"), raw_js.as_bytes()).unwrap();
        std::fs::write(assets.join("app.js.br"), b"FAKE-BR-PAYLOAD").unwrap();
        std::fs::write(assets.join("app.js.gz"), b"FAKE-GZ-PAYLOAD").unwrap();
    })
    .await;
    let admin_session = harness.login("fixture-admin-token", 1).await;

    // Precompressed brotli static asset
    let br_res = harness
        .client
        .get(format!(
            "http://{}/settlement/assets/app.js",
            harness.address
        ))
        .header(header::ACCEPT_ENCODING, "br, gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(br_res.status(), StatusCode::OK);
    assert_eq!(
        br_res
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("br")
    );
    assert_eq!(br_res.bytes().await.unwrap().as_ref(), b"FAKE-BR-PAYLOAD");

    // Precompressed gzip static asset
    let gz_res = harness
        .client
        .get(format!(
            "http://{}/settlement/assets/app.js",
            harness.address
        ))
        .header(header::ACCEPT_ENCODING, "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(gz_res.status(), StatusCode::OK);
    assert_eq!(
        gz_res
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert_eq!(gz_res.bytes().await.unwrap().as_ref(), b"FAKE-GZ-PAYLOAD");

    // Dynamic JSON gzip compression on /bootstrap (>512 bytes)
    let api_res = harness
        .client
        .get(harness.api_url("/bootstrap"))
        .header(header::COOKIE, &admin_session.cookie)
        .header("X-Settlement-User", admin_session.user_id.to_string())
        .header(header::ACCEPT_ENCODING, "gzip")
        .send()
        .await
        .unwrap();
    assert_eq!(api_res.status(), StatusCode::OK);
    assert_eq!(
        api_res
            .headers()
            .get(header::CONTENT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    let wire = api_res.bytes().await.unwrap();
    assert!(
        wire.len() >= 2 && wire[0] == 0x1f && wire[1] == 0x8b,
        "gzip response must start with RFC 1952 magic header"
    );

    harness.close().await;
}

#[tokio::test]
async fn http_hardening_cookies_expired_jwt_method_order_and_body_limits() {
    let harness = HttpHarness::new().await;
    let admin_session = harness.login("fixture-admin-token", 1).await;

    // 1. Multiple HTTP/2 Cookie headers: session cookie is in the 2nd header.
    let multi_cookie = harness
        .client
        .get(harness.api_url("/me"))
        .header(header::COOKIE, "other=ignored")
        .header(header::COOKIE, &admin_session.cookie)
        .header("X-Settlement-User", admin_session.user_id.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(multi_cookie.status(), StatusCode::OK);

    // 2. Empty cookie short-circuits to 401 without hitting DB.
    let empty_cookie = harness
        .client
        .get(harness.api_url("/me"))
        .header(header::COOKIE, "settlement_session=")
        .send()
        .await
        .unwrap();
    assert_eq!(empty_cookie.status(), StatusCode::UNAUTHORIZED);

    // 3. Expired JWT rejected with 401 in /settlement/sso/start instead of 303 redirect loop.
    let header_b64 = URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256","typ":"JWT"}"#);
    let payload_b64 = URL_SAFE_NO_PAD.encode(br#"{"exp":1000000000,"sub":"1"}"#);
    let expired_jwt = format!("{header_b64}.{payload_b64}.sig");
    let expired_res = harness
        .client
        .get(format!(
            "http://{}/settlement/sso/start?token={expired_jwt}",
            harness.address
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(expired_res.status(), StatusCode::UNAUTHORIZED);

    // 4. 405 Method Not Allowed checked before trailing-slash 307 redirect.
    let wrong_method = harness
        .client
        .request(Method::DELETE, harness.api_url("/overview/"))
        .header(header::COOKIE, &admin_session.cookie)
        .header(header::ORIGIN, &harness.app.config.origin)
        .header("X-Settlement-User", admin_session.user_id.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(wrong_method.status(), StatusCode::METHOD_NOT_ALLOWED);

    // 5. GET skips body reading (large body does not trigger 413).
    let get_with_body = harness
        .client
        .get(harness.api_url("/overview"))
        .header(header::COOKIE, &admin_session.cookie)
        .header("X-Settlement-User", admin_session.user_id.to_string())
        .body(vec![b'x'; 2 * 1024 * 1024])
        .send()
        .await
        .unwrap();
    assert_eq!(get_with_body.status(), StatusCode::OK);

    // 6. Non-CSV write route enforces 1 MiB body limit (not 20 MiB).
    let oversized_write = harness
        .client
        .post(harness.api_url("/cycles"))
        .header(header::COOKIE, &admin_session.cookie)
        .header(header::ORIGIN, &harness.app.config.origin)
        .header("X-Settlement-User", admin_session.user_id.to_string())
        .header("X-CSRF-Token", &admin_session.csrf)
        .header("Idempotency-Key", "oversized-cycle-write")
        .header(header::CONTENT_TYPE, "application/json")
        .body(vec![b' '; 1_100_000])
        .send()
        .await
        .unwrap();
    assert_eq!(oversized_write.status(), StatusCode::PAYLOAD_TOO_LARGE);

    // 7. Create a cycle and verify multi-byte UTF-8 CSV >10 MiB bytes (but <4M chars) is rejected in O(1).
    let (status, created) = harness
        .post(
            &admin_session,
            "/cycles",
            &json!({
                "account_id": 100,
                "name": "Limit Check",
                "cost": "10.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact"
            }),
            "create-limit-cycle",
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let cid = created["id"].as_i64().unwrap();
    // 3.6M × 3-byte UTF-8 char ≈ 10.8 MiB (> 10 MiB byte limit, < 10M char count!)
    let mut big_csv = String::from("{\"file_name\":\"big.csv\",\"csv\":\"");
    for _ in 0..3_600_000 {
        big_csv.push('中');
    }
    big_csv.push_str("\"}");
    let big_csv_res = harness
        .client
        .post(harness.api_url(&format!("/cycles/{cid}/bill-previews")))
        .header(header::COOKIE, &admin_session.cookie)
        .header(header::ORIGIN, &harness.app.config.origin)
        .header("X-Settlement-User", admin_session.user_id.to_string())
        .header("X-CSRF-Token", &admin_session.csrf)
        .header("Idempotency-Key", "big-csv-utf8-bytes")
        .header(header::CONTENT_TYPE, "application/json")
        .body(big_csv)
        .send()
        .await
        .unwrap();
    assert!(
        big_csv_res.status() == StatusCode::BAD_REQUEST
            || big_csv_res.status() == StatusCode::UNPROCESSABLE_ENTITY
            || big_csv_res.status() == StatusCode::PAYLOAD_TOO_LARGE,
        "multi-byte UTF-8 CSV > 10 MiB bytes must be rejected, got {}",
        big_csv_res.status()
    );

    harness.close().await;
}

#[tokio::test]
async fn invalidate_vendor_clears_member_bill_end_and_keeps_overview_history_detail_consistent() {
    let harness = HttpHarness::new().await;
    let admin_session = harness.login("fixture-admin-token", 1).await;

    // Create a 2-member vendor group (root accounts 100 and 200).
    let (status, vendor) = harness
        .post(
            &admin_session,
            "/vendors",
            &json!({
                "name": "Consistency Group",
                "cost": "60.00",
                "creditor_id": 2,
                "account_ids": [100, 200],
                "start": START,
                "start_mode": "exact"
            }),
            "create-consistency-group",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{vendor}");
    let period_id = vendor["period"]["id"].as_i64().unwrap();
    let period_version = vendor["period"]["version"].as_i64().unwrap();
    let member_cycle_id = harness
        .rows("cycles")
        .await
        .into_iter()
        .find(|c| c["vendor_period_id"].as_i64() == Some(period_id))
        .unwrap()["id"]
        .as_i64()
        .unwrap();

    // Preview & confirm a vendor CSV bill matching fixture-1 so vendor_periods.bill_end & member cycles.bill_end are populated.
    let csv = "Time,Billed Cost,Model,Input Tokens,Output Tokens,Cache Read Tokens,Cache Creation Tokens,Request ID\n\
         2025-01-01T00:00:00Z,10.00,fixture-model,10,20,0,0,fixture-1\n";
    let (status, bill_preview) = harness
        .post(
            &admin_session,
            &format!("/vendor-periods/{period_id}/bill-previews"),
            &json!({
                "version": period_version,
                "file_name": "vendor.csv",
                "csv": csv,
                "end": END,
                "allocation_mode": "proportional"
            }),
            "preview-vendor-bill-consistency",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{bill_preview}");
    let preview_id = bill_preview["id"].as_str().unwrap();

    let (status, confirmed) = harness
        .post(
            &admin_session,
            &format!("/vendor-periods/{period_id}/bill-confirm"),
            &json!({
                "preview_id": preview_id,
                "version": period_version
            }),
            "confirm-vendor-bill-consistency",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{confirmed}");
    let next_version = confirmed["version"].as_i64().unwrap_or(period_version + 1);

    // Edit vendor period cost -> triggers invalidate_vendor(), which MUST clear member cycles.cost_fen=0 and bill_end=NULL.
    let member_versions: Vec<Value> = harness
        .rows("cycles")
        .await
        .into_iter()
        .filter(|c| c["vendor_period_id"].as_i64() == Some(period_id))
        .map(|c| json!({"cycle_id": c["id"], "version": c["version"]}))
        .collect();
    let (status, edited) = harness
        .patch(
            &admin_session,
            &format!("/vendor-periods/{period_id}"),
            &json!({
                "cost": "75.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact",
                "version": next_version,
                "members": member_versions
            }),
            "edit-vendor-invalidates-bill",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{edited}");

    // Verify member cycles in SQLite have cost_fen=0 and bill_end=NULL.
    let cycles = harness.rows("cycles").await;
    let group_members: Vec<&Value> = cycles
        .iter()
        .filter(|c| c["vendor_period_id"].as_i64() == Some(period_id))
        .collect();
    assert_eq!(group_members.len(), 2);
    for m in &group_members {
        assert_eq!(
            m["cost_fen"].as_i64(),
            Some(0),
            "member cost_fen must be cleared"
        );
        assert!(
            m["bill_end"].is_null(),
            "member bill_end must be NULL after invalidate_vendor"
        );
    }

    // Verify /overview, /history, and /cycles/{id} all agree that bill_end is NULL.
    let (s_ov, ov) = harness.get(&admin_session, "/overview").await;
    assert_eq!(s_ov, StatusCode::OK);
    let ov_acc = ov["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["cycle"]["id"].as_i64() == Some(member_cycle_id))
        .unwrap();
    assert!(ov_acc["cycle"]["bill_end"].is_null());

    let (s_hi, hi) = harness.get(&admin_session, "/history").await;
    assert_eq!(s_hi, StatusCode::OK);
    let hi_cycle = hi["cycles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"].as_i64() == Some(member_cycle_id))
        .unwrap();
    assert!(hi_cycle["bill_end"].is_null());

    let (s_dt, dt) = harness
        .get(&admin_session, &format!("/cycles/{member_cycle_id}"))
        .await;
    assert_eq!(s_dt, StatusCode::OK);
    assert!(dt["cycle"]["bill_end"].is_null());

    harness.close().await;
}

#[tokio::test]
async fn domain_fixes_upgrade_paid_same_microsecond_batch_paid_queued_deletion_and_sync_maintenance()
 {
    let upstream = Router::new()
        .route("/api/v1/auth/me", get(support::http::default_fake_auth))
        .route(
            "/api/v1/admin/accounts/{id}",
            get(|| async { (StatusCode::SERVICE_UNAVAILABLE, Json(json!({"code": 1}))) }),
        );
    let harness = HttpHarness::with_upstream_router(fixture_data(), true, upstream, |cfg| {
        cfg.external_writes = true;
    })
    .await;
    let admin_session = harness.login("fixture-admin-token", 1).await;

    // 1. upgrade_paid at exact same microsecond as now succeeds (not 422).
    let (status, free_profile) = harness
        .request(
            Method::PUT,
            &admin_session,
            "/accounts/200/free",
            Some(&json!({"name": "Fixture root 200"})),
            Some("mark-200-free"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{free_profile}");
    let free_version = free_profile["profile"]["version"]
        .as_i64()
        .or_else(|| free_profile["version"].as_i64())
        .unwrap_or(1);
    let (status, upgraded) = harness
        .post(
            &admin_session,
            "/accounts/200/upgrade-paid",
            &json!({
                "name": "Fixture root 200",
                "version": free_version,
                "cost": "20.00",
                "creditor_id": 2
            }),
            "upgrade-200-exact-microsecond",
        )
        .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "exact-microsecond upgrade_paid must succeed: {upgraded}"
    );

    // 2. transition(mark_paid) marks both orders.status='paid' AND batches.status='paid'.
    let (status, created) = harness
        .post(
            &admin_session,
            "/cycles",
            &json!({
                "account_id": 100,
                "name": "Batch Transition Cycle",
                "cost": "10.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact"
            }),
            "create-batch-transition-cycle",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let cid = created["id"].as_i64().unwrap();
    let (status, prev) = harness
        .post(
            &admin_session,
            "/previews",
            &json!({"ids": [cid], "expense_ids": [], "end": END}),
            "preview-batch-transition",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{prev}");
    let (status, settled) = harness
        .post(
            &admin_session,
            "/settlements",
            &json!({"preview_id": prev["id"], "renewals": []}),
            "settle-batch-transition",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{settled}");
    let orders = harness.rows("orders").await;
    let order = orders.first().unwrap();
    let order_id = order["id"].as_i64().unwrap();
    let settlement_id = order["settlement_id"].as_i64().unwrap();
    let payer_id = order["payer_id"].as_i64().unwrap();
    let creditor_id = order["creditor_id"].as_i64().unwrap();
    let batch_id = {
        let mut db = harness.app.service.store.write().await.unwrap();
        let bid = exec(
            &mut db,
            "INSERT INTO batches(payer_id,creditor_id,status,created_at) VALUES(?,?,'submitted',?)",
            &[json!(payer_id), json!(creditor_id), json!(END)],
        )
        .await
        .unwrap()
        .last_insert_rowid();
        exec(
            &mut db,
            "UPDATE orders SET status='submitted',batch_id=? WHERE id=?",
            &[json!(bid), json!(order_id)],
        )
        .await
        .unwrap();
        db.commit().await.unwrap();
        bid
    };
    let (status, confirmed_order) = harness
        .post(
            &admin_session,
            &format!("/orders/{order_id}/actions"),
            &json!({"action": "mark_paid", "version": order["version"]}),
            "confirm-legacy-batch-order",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{confirmed_order}");
    {
        let mut db = harness.app.service.store.read().await.unwrap();
        let batch = optional(
            &mut db,
            "SELECT status FROM batches WHERE id=?",
            &[json!(batch_id)],
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(batch["status"].as_str(), Some("paid"));
        let ord = optional(
            &mut db,
            "SELECT status FROM orders WHERE id=?",
            &[json!(order_id)],
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(ord["status"].as_str(), Some("paid"));
        db.commit().await.unwrap();
    }

    // 3. 'queued' deletion stays 'queued' when source DB probe returns "unknown" instead of flipping to 'verify'/'failed'.
    {
        let mut db = harness.app.service.store.write().await.unwrap();
        exec(
            &mut db,
            "INSERT INTO account_deletions(id,account_id,settlement_id,account_name,account_created_at,actor_id,session_id,status,created_at,updated_at) \
             VALUES(995,100,?,'Queued Probe','2026-01-01T00:00:00Z',1,'sess-probe','queued',?,?)",
            &[json!(settlement_id), json!(END), json!(END)],
        )
        .await
        .unwrap();
        db.commit().await.unwrap();
    }
    let saved_fixture = std::fs::read(&harness.fixture_path).unwrap();
    std::fs::write(&harness.fixture_path, b"{broken json for unknown probe").unwrap();
    let _ = harness.app.pending_deletions().await;
    std::fs::write(&harness.fixture_path, &saved_fixture).unwrap();
    {
        let mut db = harness.app.service.store.read().await.unwrap();
        let job = optional(
            &mut db,
            "SELECT status FROM account_deletions WHERE id=995",
            &[],
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            job["status"].as_str(),
            Some("queued"),
            "transient unknown probe must leave queued job in queued state"
        );
        db.commit().await.unwrap();
    }

    // 4. Steady-state incremental sync (scopes mutated to Some([])) cleans expired sessions/previews and sets last_incremental.
    {
        let mut db = harness.app.service.store.write().await.unwrap();
        exec(
            &mut db,
            "INSERT INTO sessions VALUES('expired-sess',1,'tok','csrf',1000000000)",
            &[],
        )
        .await
        .unwrap();
        exec(
            &mut db,
            "INSERT INTO previews VALUES('expired-prev',1,'{}','2020-01-01T00:00:00Z')",
            &[],
        )
        .await
        .unwrap();
        db.commit().await.unwrap();
    }
    let mut harness = harness;
    let reopened = harness.restart_ledger().await;
    reopened.service.sync(false).await.unwrap();
    {
        let mut db = reopened.service.store.read().await.unwrap();
        let sess = optional(
            &mut db,
            "SELECT id FROM sessions WHERE id='expired-sess'",
            &[],
        )
        .await
        .unwrap();
        let prev = optional(
            &mut db,
            "SELECT id FROM previews WHERE id='expired-prev'",
            &[],
        )
        .await
        .unwrap();
        assert!(
            sess.is_none(),
            "steady-state incremental sync must clean expired sessions"
        );
        assert!(
            prev.is_none(),
            "steady-state incremental sync must clean expired previews"
        );
        let sync_state = optional(
            &mut db,
            "SELECT last_incremental, mode FROM rust_sync_state WHERE id=1",
            &[],
        )
        .await
        .unwrap()
        .expect("rust_sync_state row exists");
        assert_eq!(sync_state["mode"].as_str(), Some("incremental"));
        assert!(
            !sync_state["last_incremental"]
                .as_str()
                .unwrap_or("")
                .is_empty(),
            "steady-state incremental sync must update rust_sync_state.last_incremental"
        );
        db.commit().await.unwrap();
    }
    reopened.service.source.close().await;
    reopened.service.store.close().await;

    // 5. A failing sync(false) must NOT update sync_lock, so an immediate retry sync(false) after recovery actually runs.
    let retry_harness = HttpHarness::with_config(fixture_data(), false, |_| {}).await;
    let valid_fixture = std::fs::read(&retry_harness.fixture_path).unwrap();
    std::fs::write(&retry_harness.fixture_path, b"{invalid json").unwrap();
    assert!(retry_harness.app.service.sync(false).await.is_err());

    std::fs::write(&retry_harness.fixture_path, &valid_fixture).unwrap();
    retry_harness.app.service.sync(false).await.unwrap();
    {
        let mut db = retry_harness.app.service.store.read().await.unwrap();
        let last_sync = optional(&mut db, "SELECT value FROM meta WHERE key='last_sync'", &[])
            .await
            .unwrap();
        assert!(
            last_sync.is_some(),
            "recovery sync(false) must actually execute instead of being throttled by failed sync_lock"
        );
        db.commit().await.unwrap();
    }
    retry_harness.close().await;
}

#[tokio::test]
async fn manual_billing_end_to_end_preview_confirm_and_settle() {
    let harness = HttpHarness::new().await;
    let admin_session = harness.login("fixture-admin-token", 1).await;

    // Create a vendor group (accounts 100 & 200) and run manual local-only billing -> preview -> confirm -> settle.
    let (status, vendor) = harness
        .post(
            &admin_session,
            "/vendors",
            &json!({
                "name": "Manual E2E Group",
                "cost": "10.00",
                "creditor_id": 2,
                "account_ids": [100, 200],
                "start": START,
                "start_mode": "exact"
            }),
            "manual-e2e-create",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{vendor}");
    let period_id = vendor["period"]["id"].as_i64().unwrap();
    let period_version = vendor["period"]["version"].as_i64().unwrap();
    let member_ids: Vec<i64> = harness
        .rows("cycles")
        .await
        .into_iter()
        .filter(|c| c["vendor_period_id"].as_i64() == Some(period_id))
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    assert_eq!(member_ids.len(), 2);

    // Preview manual local-only billing basis over HTTP
    let (status, mb_preview) = harness
        .post(
            &admin_session,
            &format!("/vendor-periods/{period_id}/bill-previews"),
            &json!({
                "version": period_version,
                "end": END,
                "allocation_mode": "proportional",
                "manual_basis": {
                    "source": "local_only",
                    "rates": [
                        {"account_id": 100, "rate": "2.0"},
                        {"account_id": 200, "rate": "1.0"}
                    ],
                    "ambiguous_usage_ids": []
                }
            }),
            "manual-e2e-bill-preview",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{mb_preview}");
    assert_eq!(mb_preview["can_confirm"], true);
    let bp_id = mb_preview["id"].as_str().unwrap();

    // Confirm manual bill
    let (status, confirmed) = harness
        .post(
            &admin_session,
            &format!("/vendor-periods/{period_id}/bill-confirm"),
            &json!({
                "preview_id": bp_id,
                "version": period_version
            }),
            "manual-e2e-bill-confirm",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{confirmed}");

    // Settlement preview + settle
    let (status, s_preview) = harness
        .post(
            &admin_session,
            "/previews",
            &json!({
                "ids": member_ids,
                "expense_ids": [],
                "end": END
            }),
            "manual-e2e-settle-preview",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{s_preview}");
    assert_eq!(s_preview["cycles"][0]["can_settle"], true);
    let sp_id = s_preview["id"].as_str().unwrap();

    let (status, settled) = harness
        .post(
            &admin_session,
            "/settlements",
            &json!({
                "preview_id": sp_id,
                "renewals": []
            }),
            "manual-e2e-settle",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{settled}");

    let orders = harness.rows("orders").await;
    assert!(
        !orders.is_empty(),
        "manual-billed settlement must persist payer orders"
    );

    harness.close().await;
}

#[tokio::test]
async fn overview_cache_invalidates_upstream_bill_cycle_when_coverage_gap_changes() {
    let harness = HttpHarness::new().await;
    let admin_session = harness.login("fixture-admin-token", 1).await;

    let (status, created) = harness
        .post(
            &admin_session,
            "/cycles",
            &json!({
                "account_id": 100,
                "name": "Cached Bill Cycle",
                "cost": "10.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact"
            }),
            "create-cached-bill-cycle",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let cid = created["id"].as_i64().unwrap();
    let version = 1_i64;

    // CSV matches fixture-1 with zero unmatched rows -> bill_difference_confirmed=0, can_settle=true.
    let csv = "Time,Billed Cost,Model,Input Tokens,Output Tokens,Cache Read Tokens,Cache Creation Tokens,Request ID\n\
         2025-01-01T00:00:00Z,10.00,fixture-model,10,20,0,0,fixture-1\n";
    let (status, preview) = harness
        .post(
            &admin_session,
            &format!("/cycles/{cid}/bill-previews"),
            &json!({
                "version": version,
                "file_name": "bill.csv",
                "csv": csv,
                "end": END,
                "allocation_mode": "proportional"
            }),
            "preview-cached-bill-cycle",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let (status, confirmed) = harness
        .post(
            &admin_session,
            &format!("/cycles/{cid}/bill-confirm"),
            &json!({
                "preview_id": preview["id"],
                "version": version
            }),
            "confirm-cached-bill-cycle",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{confirmed}");

    // Warm OverviewCalcCache while no coverage gap exists.
    let (status, ov1) = harness.get(&admin_session, "/overview").await;
    assert_eq!(status, StatusCode::OK);
    let acc1 = ov1["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["cycle"]["id"].as_i64() == Some(cid))
        .unwrap();
    assert_eq!(acc1["can_settle"], true);
    assert!(acc1["cost_warning"].is_null());

    // Introduce a coverage gap overlapping [START, END) without changing cycle/usage versions.
    {
        let mut db = harness.app.service.store.write().await.unwrap();
        put(
            &mut db,
            "coverage_gaps",
            &json!([{
                "account_id": 100,
                "start": START,
                "end": END,
                "reason": "upstream cleanup gap"
            }]),
        )
        .await
        .unwrap();
        db.commit().await.unwrap();
    }

    // /overview must NOT return the stale cached can_settle=true result.
    let (status, ov2) = harness.get(&admin_session, "/overview").await;
    assert_eq!(status, StatusCode::OK);
    let acc2 = ov2["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["cycle"]["id"].as_i64() == Some(cid))
        .unwrap();
    assert_eq!(
        acc2["can_settle"], false,
        "coverage gap change must invalidate OverviewCalcCache for upstream_bill cycle"
    );
    assert_eq!(
        acc2["cost_warning"].as_str(),
        Some("请确认上游账单与本地记录的差异")
    );

    harness.close().await;
}

#[tokio::test]
async fn cycle_detail_and_preview_use_authoritative_vendor_period_bill_end_over_stale_member_column()
 {
    let harness = HttpHarness::new().await;
    let admin_session = harness.login("fixture-admin-token", 1).await;

    let (status, vendor) = harness
        .post(
            &admin_session,
            "/vendors",
            &json!({
                "name": "Legacy Stale BillEnd Group",
                "cost": "60.00",
                "creditor_id": 2,
                "account_ids": [100, 200],
                "start": START,
                "start_mode": "exact"
            }),
            "create-stale-billend-group",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{vendor}");
    let period_id = vendor["period"]["id"].as_i64().unwrap();
    let member_cycle_id = harness
        .rows("cycles")
        .await
        .into_iter()
        .find(|c| c["vendor_period_id"].as_i64() == Some(period_id))
        .unwrap()["id"]
        .as_i64()
        .unwrap();

    // Simulate pre-v0.15 stale member cycles.bill_end while vendor_periods.bill_end is NULL.
    {
        let mut db = harness.app.service.store.write().await.unwrap();
        exec(
            &mut db,
            "UPDATE cycles SET bill_end='2025-01-15T00:00:00.000000+00:00' WHERE vendor_period_id=?",
            &[json!(period_id)],
        )
        .await
        .unwrap();
        db.commit().await.unwrap();
    }

    let (s_ov, ov) = harness.get(&admin_session, "/overview").await;
    assert_eq!(s_ov, StatusCode::OK);
    let ov_acc = ov["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["cycle"]["id"].as_i64() == Some(member_cycle_id))
        .unwrap();
    assert!(ov_acc["cycle"]["bill_end"].is_null());

    let (s_hi, hi) = harness.get(&admin_session, "/history").await;
    assert_eq!(s_hi, StatusCode::OK);
    let hi_cycle = hi["cycles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"].as_i64() == Some(member_cycle_id))
        .unwrap();
    assert!(hi_cycle["bill_end"].is_null());

    let (s_dt, dt) = harness
        .get(&admin_session, &format!("/cycles/{member_cycle_id}"))
        .await;
    assert_eq!(s_dt, StatusCode::OK);
    assert!(
        dt["cycle"]["bill_end"].is_null(),
        "GET /cycles/{{id}} must expose authoritative vendor_periods.bill_end, got {:?}",
        dt["cycle"]["bill_end"]
    );

    let find_vendor_member = |vendors_body: &Value| {
        vendors_body["vendors"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|v| v["periods"].as_array().unwrap().iter())
            .find(|p| p["id"].as_i64() == Some(period_id))
            .unwrap()["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"].as_i64() == Some(member_cycle_id))
            .unwrap()
            .clone()
    };

    let (s_boot, boot) = harness.get(&admin_session, "/bootstrap").await;
    assert_eq!(s_boot, StatusCode::OK);
    let boot_ov_acc = boot["overview"]["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["cycle"]["id"].as_i64() == Some(member_cycle_id))
        .unwrap();
    assert!(boot_ov_acc["cycle"]["bill_end"].is_null());
    let boot_member = find_vendor_member(&boot["vendors"]);
    assert!(
        boot_member["bill_end"].is_null(),
        "GET /bootstrap must normalize open vendor member bill_end to authoritative period bill_end, got {:?}",
        boot_member["bill_end"]
    );

    let (s_v, v_full) = harness.get(&admin_session, "/vendors").await;
    assert_eq!(s_v, StatusCode::OK);
    let full_member = find_vendor_member(&v_full);
    assert!(
        full_member["bill_end"].is_null(),
        "GET /vendors must normalize open vendor member bill_end to authoritative period bill_end, got {:?}",
        full_member["bill_end"]
    );

    let (s_vs, v_summary) = harness.get(&admin_session, "/vendors?view=summary").await;
    assert_eq!(s_vs, StatusCode::OK);
    let summary_member = find_vendor_member(&v_summary);
    assert!(
        summary_member["bill_end"].is_null(),
        "GET /vendors?view=summary must normalize open vendor member bill_end to authoritative period bill_end, got {:?}",
        summary_member["bill_end"]
    );

    harness.close().await;
}

#[tokio::test]
async fn single_flight_auth_recovers_from_leader_cancellation_and_propagates_errors_with_zero_ttl()
{
    let calls = Arc::new(AtomicUsize::new(0));
    let mode = Arc::new(AtomicU16::new(200));
    let first_entered = Arc::new(Notify::new());
    let first_release = Arc::new(Notify::new());

    let calls_h = Arc::clone(&calls);
    let mode_h = Arc::clone(&mode);
    let entered_h = Arc::clone(&first_entered);
    let release_h = Arc::clone(&first_release);

    let upstream = Router::new().route(
        "/api/v1/auth/me",
        get(move |headers: HeaderMap| {
            let calls = Arc::clone(&calls_h);
            let mode = Arc::clone(&mode_h);
            let entered = Arc::clone(&entered_h);
            let release = Arc::clone(&release_h);
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    entered.notify_one();
                    release.notified().await;
                } else {
                    tokio::time::sleep(Duration::from_millis(60)).await;
                }
                match mode.load(Ordering::SeqCst) {
                    503 => (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({"code": 1, "message": "upstream down"})),
                    ),
                    401 => (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({"code": 1, "message": "unauthorized"})),
                    ),
                    _ => support::http::default_fake_auth(headers).await,
                }
            }
        }),
    );

    let harness = HttpHarness::with_upstream_router(fixture_data(), true, upstream, |_| {}).await;
    let app = harness.app.clone();

    // 1. Leader enters upstream call #1 and blocks; follower joins the same in-flight watch;
    //    then leader is aborted mid-flight -> follower must cleanly become new leader (call #2) and succeed.
    let leader_app = app.clone();
    let leader = tokio::spawn(async move { leader_app.validate("fixture-admin-token").await });
    first_entered.notified().await;

    let follower_app = app.clone();
    let follower = tokio::spawn(async move { follower_app.validate("fixture-admin-token").await });
    tokio::time::sleep(Duration::from_millis(20)).await;

    leader.abort();
    let _ = leader.await;
    let follower_res = tokio::time::timeout(Duration::from_secs(5), follower)
        .await
        .expect("follower must not hang after leader cancellation")
        .unwrap();
    assert_eq!(follower_res.unwrap()["id"], 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    first_release.notify_one();

    // 2. Upstream 503 propagates to all concurrent followers with 1 upstream call and 0ms TTL.
    mode.store(503, Ordering::SeqCst);
    let (e1, e2) = tokio::join!(
        app.validate("fixture-admin-token"),
        app.validate("fixture-admin-token"),
    );
    assert_eq!(e1.unwrap_err().status, 503);
    assert_eq!(e2.unwrap_err().status, 503);
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // 3. Upstream 401 is hit immediately on next concurrent pair (503 was NOT cached) and propagates 401.
    mode.store(401, Ordering::SeqCst);
    let (u1, u2) = tokio::join!(
        app.validate("fixture-admin-token"),
        app.validate("fixture-admin-token"),
    );
    assert_eq!(u1.unwrap_err().status, 401);
    assert_eq!(u2.unwrap_err().status, 401);
    assert_eq!(calls.load(Ordering::SeqCst), 4);

    // 4. Subsequent sequential 200 succeeds immediately (401 was NOT cached).
    mode.store(200, Ordering::SeqCst);
    let ok = app.validate("fixture-admin-token").await.unwrap();
    assert_eq!(ok["id"], 1);
    assert_eq!(calls.load(Ordering::SeqCst), 5);

    harness.close().await;
}

#[tokio::test]
async fn concurrent_cold_bootstrap_returns_consistent_billed_vendor_and_cycle_results() {
    let harness = HttpHarness::new().await;
    let admin = harness.login("fixture-admin-token", 1).await;

    let (status, _) = harness
        .post(
            &admin,
            "/cycles",
            &json!({
                "account_id": 100,
                "name": "Concurrent Cycle",
                "cost": "10.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact",
                "cost_kind": "exact"
            }),
            "conc-boot-cycle",
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, vendor) = harness
        .post(
            &admin,
            "/vendors",
            &json!({
                "name": "Concurrent Vendor",
                "cost": "20.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact",
                "account_ids": [200]
            }),
            "conc-boot-vendor",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{vendor}");
    let pid = vendor["period"]["id"].as_i64().unwrap();
    let pver = vendor["period"]["version"].as_i64().unwrap();
    let csv = "Time,Billed Cost,Model,Input Tokens,Output Tokens,Cache Read Tokens,Cache Creation Tokens,Request ID\n\
         2025-01-05T00:00:00Z,20.00,fixture-model,10,20,0,0,fixture-6\n";
    let (status, prev) = harness
        .post(
            &admin,
            &format!("/vendor-periods/{pid}/bill-previews"),
            &json!({
                "csv": csv,
                "file_name": "v.csv",
                "end": END,
                "version": pver,
                "allocation_mode": "proportional"
            }),
            "conc-boot-vprev",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{prev}");
    let (status, conf) = harness
        .post(
            &admin,
            &format!("/vendor-periods/{pid}/bill-confirm"),
            &json!({
                "preview_id": prev["id"],
                "version": pver
            }),
            "conc-boot-vconf",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{conf}");

    let (status, local_vendor) = harness
        .post(
            &admin,
            "/vendors",
            &json!({
                "name": "Concurrent Local Vendor",
                "cost": "15.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact",
                "account_ids": [400, 500]
            }),
            "conc-boot-vlocal",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{local_vendor}");

    // Fire 8 concurrent cold /bootstrap requests on an empty OverviewCalcCache.
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let client = harness.client.clone();
        let url = format!("{}/bootstrap", harness.base);
        let cookie = admin.cookie.clone();
        set.spawn(async move {
            let res = client
                .get(url)
                .header(header::COOKIE, cookie)
                .send()
                .await
                .unwrap();
            let status = res.status();
            let body: Value = res.json().await.unwrap();
            (status, body)
        });
    }
    let mut bodies = Vec::new();
    while let Some(item) = set.join_next().await {
        let (status, body) = item.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        bodies.push(body);
    }
    assert_eq!(bodies.len(), 8);
    let expected_accounts = bodies[0]["overview"]["accounts"].as_array().unwrap();
    let acc100 = expected_accounts
        .iter()
        .find(|a| a["id"] == 100)
        .expect("standalone account 100");
    assert_eq!(acc100["record_count"], 5);
    assert_eq!(acc100["can_settle"], true);
    let acc200 = expected_accounts
        .iter()
        .find(|a| a["id"] == 200)
        .expect("billed vendor account 200");
    assert_eq!(acc200["can_settle"], true);
    assert_eq!(acc200["cycle"]["cost_fen"], 2000);
    let acc400 = expected_accounts
        .iter()
        .find(|a| a["id"] == 400)
        .expect("local vendor account 400");
    assert_eq!(acc400["can_settle"], true);
    let strip_live_end = |accounts: &Value| {
        let mut cloned = accounts.clone();
        for acc in cloned.as_array_mut().unwrap() {
            if let Some(vp) = acc.get_mut("vendor_period").and_then(Value::as_object_mut)
                && vp.get("bill_end").is_some_and(Value::is_null)
            {
                vp.remove("end");
            }
        }
        cloned
    };
    let expected_norm = strip_live_end(&bodies[0]["overview"]["accounts"]);
    for body in &bodies[1..] {
        assert_eq!(strip_live_end(&body["overview"]["accounts"]), expected_norm);
        assert_eq!(
            body["overview"]["vendor_totals"],
            bodies[0]["overview"]["vendor_totals"]
        );
    }
    harness.close().await;
}

#[tokio::test]
async fn overview_cache_recovers_from_aborted_leader_and_invalidates_on_usage_boundary() {
    let harness = HttpHarness::new().await;
    let admin = harness.login("fixture-admin-token", 1).await;

    let (status, _) = harness
        .post(
            &admin,
            "/cycles",
            &json!({
                "account_id": 100,
                "name": "Cancel Boundary Cycle",
                "cost": "10.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact",
                "cost_kind": "exact"
            }),
            "cancel-cycle",
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, vendor) = harness
        .post(
            &admin,
            "/vendors",
            &json!({
                "name": "Cancel Billed Vendor",
                "cost": "20.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact",
                "account_ids": [200]
            }),
            "cancel-vendor",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{vendor}");
    let pid = vendor["period"]["id"].as_i64().unwrap();
    let pver = vendor["period"]["version"].as_i64().unwrap();
    let csv = "Time,Billed Cost,Model,Input Tokens,Output Tokens,Cache Read Tokens,Cache Creation Tokens,Request ID\n\
         2025-01-05T00:00:00Z,20.00,fixture-model,10,20,0,0,fixture-6\n";
    let (status, prev) = harness
        .post(
            &admin,
            &format!("/vendor-periods/{pid}/bill-previews"),
            &json!({
                "csv": csv,
                "file_name": "v.csv",
                "end": END,
                "version": pver,
                "allocation_mode": "proportional"
            }),
            "cancel-vprev",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{prev}");
    let (status, conf) = harness
        .post(
            &admin,
            &format!("/vendor-periods/{pid}/bill-confirm"),
            &json!({
                "preview_id": prev["id"],
                "version": pver
            }),
            "cancel-vconf",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{conf}");

    let (status, _) = harness
        .post(
            &admin,
            "/vendors",
            &json!({
                "name": "Cancel Local Vendor",
                "cost": "15.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact",
                "account_ids": [400, 500]
            }),
            "cancel-vlocal",
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // Part A: Hold all CPU permits so the cold leader blocks mid-compute while followers wait,
    // then abort the leader and release permits. Every remaining follower must recover cleanly.
    let actor = json!({"id": 1, "name": "Admin", "role": "admin"});
    let service = harness.app.service.clone();
    let cap = service.cpu.available_permits() as u32;
    assert!(cap >= 1);
    let held_permits = service.cpu.clone().acquire_many_owned(cap).await.unwrap();

    let leader_svc = service.clone();
    let leader_actor = actor.clone();
    let leader = tokio::spawn(async move { leader_svc.bootstrap(&leader_actor).await });
    // Let leader enter overview_calculation_with_names and park on service.cpu with inflight guard held.
    tokio::time::sleep(Duration::from_millis(40)).await;

    let mut followers = tokio::task::JoinSet::new();
    for _ in 0..7 {
        let svc = service.clone();
        let act = actor.clone();
        followers.spawn(async move { svc.bootstrap(&act).await });
    }
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Abort the blocked leader while 7 followers are waiting on inflight / read pool, then unblock CPU.
    leader.abort();
    let _ = leader.await;
    drop(held_permits);

    let mut results = Vec::new();
    while let Some(joined) = tokio::time::timeout(Duration::from_secs(5), followers.join_next())
        .await
        .expect("followers must not hang after leader abort")
    {
        results.push(joined.unwrap().expect("follower bootstrap must succeed"));
    }
    assert_eq!(results.len(), 7);
    let acc_count = |body: &Value, aid: i64| {
        body["overview"]["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == aid)
            .unwrap()["record_count"]
            .as_i64()
            .unwrap()
    };
    for body in &results {
        assert_eq!(acc_count(body, 100), 5);
        assert_eq!(acc_count(body, 400), 1);
    }

    // Part B: Boundary invalidation on both root_version bump and next_usage_at crossing
    // (without bumping root_version a second time).
    let future_ts = settlement::time::format(
        settlement::time::parse(&settlement::time::now()).unwrap()
            + settlement::time::Duration::milliseconds(150),
    );
    {
        let mut db = service.store.write().await.unwrap();
        // Immediate row (past timestamp) with root_version bump -> must invalidate cached count.
        exec(
            &mut db,
            "INSERT INTO usage(id,account_id,root_id,user_id,amount,created_at) VALUES(990001,100,100,2,'1.00','2025-01-06T00:00:00.000000+00:00')",
            &[],
        )
        .await
        .unwrap();
        exec(
            &mut db,
            "INSERT INTO usage(id,account_id,root_id,user_id,amount,created_at) VALUES(990002,400,400,2,'2.00','2025-01-06T00:00:00.000000+00:00')",
            &[],
        )
        .await
        .unwrap();
        // Future-boundary rows (150ms ahead) inserted in the SAME root_version so next_usage_at is recorded.
        exec(
            &mut db,
            "INSERT INTO usage(id,account_id,root_id,user_id,amount,created_at) VALUES(990003,100,100,2,'3.00',?)",
            &[json!(future_ts)],
        )
        .await
        .unwrap();
        exec(
            &mut db,
            "INSERT INTO usage(id,account_id,root_id,user_id,amount,created_at) VALUES(990004,400,400,2,'4.00',?)",
            &[json!(future_ts)],
        )
        .await
        .unwrap();
        exec(
            &mut db,
            "INSERT INTO rust_root_versions(root_id,version) VALUES(100,1),(400,1) ON CONFLICT(root_id) DO UPDATE SET version=version+1",
            &[],
        )
        .await
        .unwrap();
        db.commit().await.unwrap();
    }

    // Before future_ts: root_version bump must show +1 immediate row (6 and 2), excluding future_ts.
    let (status, before_boundary) = harness.get(&admin, "/bootstrap").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(acc_count(&before_boundary, 100), 6);
    assert_eq!(acc_count(&before_boundary, 400), 2);

    // Wait past future_ts WITHOUT touching root_version: next_usage_at must force recompute -> 7 and 3.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (status, after_boundary) = harness.get(&admin, "/bootstrap").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(acc_count(&after_boundary, 100), 7);
    assert_eq!(acc_count(&after_boundary, 400), 3);

    harness.close().await;
}

#[tokio::test]
async fn vendors_summary_view_returns_slim_periods_and_validates_query_param() {
    let harness = HttpHarness::new().await;
    let admin = harness.login("fixture-admin-token", 1).await;

    let (status, created) = harness
        .post(
            &admin,
            "/vendors",
            &json!({
                "name": "Summary View Pool",
                "cost": "60.00",
                "creditor_id": 2,
                "account_ids": [100, 200],
                "start": START,
                "start_mode": "exact"
            }),
            "create-summary-view-pool",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let vendor_id = created["id"].as_i64().unwrap();
    let p1_id = created["period"]["id"].as_i64().unwrap();

    // Helper to settle the currently open period of this vendor at a given cutoff.
    async fn settle_open_period(
        harness: &HttpHarness,
        admin: &crate::support::http::Session,
        period_id: i64,
        end: &str,
        key: &str,
    ) {
        let cycle_ids: Vec<i64> = harness
            .rows("cycles")
            .await
            .into_iter()
            .filter(|c| c["vendor_period_id"].as_i64() == Some(period_id))
            .map(|c| c["id"].as_i64().unwrap())
            .collect();
        let (ps, preview) = harness
            .post(
                admin,
                "/previews",
                &json!({"ids": cycle_ids, "end": end}),
                &format!("preview-{key}"),
            )
            .await;
        assert_eq!(ps, StatusCode::OK, "{preview}");
        let (ss, settled) = harness
            .post(
                admin,
                "/settlements",
                &json!({"preview_id": preview["id"]}),
                key,
            )
            .await;
        assert_eq!(ss, StatusCode::OK, "{settled}");
    }

    // Period 1 -> settled, Period 2 -> renewed & settled (2 settled periods, 0 open).
    settle_open_period(
        &harness,
        &admin,
        p1_id,
        "2025-01-10T00:00:00Z",
        "settle-summary-p1",
    )
    .await;
    let (s_v1, v1_body) = harness.get(&admin, "/vendors").await;
    assert_eq!(s_v1, StatusCode::OK);
    let v1 = v1_body["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"].as_i64() == Some(vendor_id))
        .unwrap();
    let (rs2, p2) = harness
        .post(
            &admin,
            &format!("/vendors/{vendor_id}/renew"),
            &json!({
                "version": v1["version"],
                "period_version": v1["periods"][0]["version"],
                "cost": "70.00",
                "creditor_id": 2,
            }),
            "renew-summary-p2",
        )
        .await;
    assert_eq!(rs2, StatusCode::OK, "{p2}");
    let p2_id = p2["id"].as_i64().unwrap();

    settle_open_period(
        &harness,
        &admin,
        p2_id,
        "2025-01-20T00:00:00Z",
        "settle-summary-p2",
    )
    .await;

    let period_ids = |body: &Value| -> Vec<i64> {
        body["vendors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["id"].as_i64() == Some(vendor_id))
            .unwrap()["periods"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].as_i64().unwrap())
            .collect()
    };

    // With 2 settled periods and 0 open: full returns [p2, p1], summary returns [p2] (matching /bootstrap).
    let (sf, full) = harness.get(&admin, "/vendors").await;
    assert_eq!(sf, StatusCode::OK);
    assert_eq!(period_ids(&full), vec![p2_id, p1_id]);

    let (ss, summary) = harness.get(&admin, "/vendors?view=summary").await;
    assert_eq!(ss, StatusCode::OK);
    assert_eq!(period_ids(&summary), vec![p2_id]);

    let (sb, boot) = harness.get(&admin, "/bootstrap").await;
    assert_eq!(sb, StatusCode::OK);
    assert_eq!(period_ids(&boot["vendors"]), vec![p2_id]);

    // Renew to Period 3 (1 open + 2 settled): full returns [p3, p2, p1], summary returns [p3].
    let v2 = full["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"].as_i64() == Some(vendor_id))
        .unwrap();
    let (rs3, p3) = harness
        .post(
            &admin,
            &format!("/vendors/{vendor_id}/renew"),
            &json!({
                "version": v2["version"],
                "period_version": v2["periods"][0]["version"],
                "cost": "80.00",
                "creditor_id": 2,
            }),
            "renew-summary-p3",
        )
        .await;
    assert_eq!(rs3, StatusCode::OK, "{p3}");
    let p3_id = p3["id"].as_i64().unwrap();

    let (sf2, full2) = harness.get(&admin, "/vendors").await;
    assert_eq!(sf2, StatusCode::OK);
    assert_eq!(period_ids(&full2), vec![p3_id, p2_id, p1_id]);

    let (ss2, summary2) = harness.get(&admin, "/vendors?view=summary").await;
    assert_eq!(ss2, StatusCode::OK);
    assert_eq!(period_ids(&summary2), vec![p3_id]);

    // Invalid view parameter is rejected with 422.
    let (sbad, bad) = harness.get(&admin, "/vendors?view=bogus").await;
    assert_eq!(sbad, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");

    harness.close().await;
}

#[tokio::test]
async fn prepare_bill_does_not_deadlock_under_single_cpu_permit_and_saturated_read_pool() {
    let harness = HttpHarness::new().await;
    let admin = harness.login("fixture-admin-token", 1).await;

    let (status, created) = harness
        .post(
            &admin,
            "/cycles",
            &json!({
                "account_id": 100,
                "name": "Lock Order Cycle",
                "cost": "10.00",
                "creditor_id": 2,
                "start": START,
                "start_mode": "exact",
                "cost_kind": "exact"
            }),
            "create-lock-order-cycle",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let cid = created["id"].as_i64().unwrap();

    let csv = "Time,Billed Cost,Model,Input Tokens,Output Tokens,Cache Read Tokens,Cache Creation Tokens,Request ID\n\
         2025-01-01T00:00:00Z,10.00,fixture-model,10,20,0,0,fixture-1\n";
    let (status, preview) = harness
        .post(
            &admin,
            &format!("/cycles/{cid}/bill-previews"),
            &json!({
                "version": 1,
                "file_name": "lock-order.csv",
                "csv": csv,
                "end": END,
                "allocation_mode": "proportional"
            }),
            "preview-lock-order-bill",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let preview_id = preview["id"].as_str().unwrap().to_owned();
    let expected_digest = preview["digest"].as_str().unwrap().to_owned();

    // Constrain service.cpu to 1 active permit while saturating all 4 read pool connections
    // with concurrent cold overview() reads alongside prepare_bill().
    // Under the old (cpu -> store.read) order this AB-BA deadlocks for 15s (pool timeout).
    let service = harness.app.service.clone();
    let actor = json!({"id": 1, "name": "Admin", "role": "admin"});
    let cap = service.cpu.available_permits() as u32;
    assert!(cap >= 1);
    let _cap_to_one = if cap > 1 {
        Some(
            service
                .cpu
                .clone()
                .acquire_many_owned(cap - 1)
                .await
                .unwrap(),
        )
    } else {
        None
    };
    assert_eq!(service.cpu.available_permits(), 1);

    // Phase 1: Deterministic saturation — hold the last CPU permit so 4 overview() tasks fill all
    // 4 read-pool connections (1 leader queued on cpu, 3 followers waiting), then release the CPU
    // permit while simultaneously running prepare_bill().
    let last_permit = service.cpu.clone().acquire_owned().await.unwrap();
    let mut overview_set = tokio::task::JoinSet::new();
    for _ in 0..4 {
        let svc = service.clone();
        let act = actor.clone();
        overview_set.spawn(async move { svc.overview(&act).await });
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        service.store.reads.num_idle(),
        0,
        "all 4 read-pool connections should be saturated by overview tasks"
    );

    let bill_svc = service.clone();
    let bill_actor = actor.clone();
    let bill_data = json!({"preview_id": preview_id, "version": 1});
    let bill_task =
        tokio::spawn(async move { bill_svc.prepare_bill(&bill_actor, cid, &bill_data).await });
    // Release the single CPU permit so all 4 overviews + prepare_bill contend on 1 permit & 4 read conns.
    drop(last_permit);

    let (fresh, _rev) = tokio::time::timeout(Duration::from_secs(4), bill_task)
        .await
        .expect(
            "prepare_bill must not AB-BA deadlock under 1 CPU permit and 4 saturated read conns",
        )
        .unwrap()
        .expect("prepare_bill should succeed");
    assert_eq!(fresh["digest"].as_str(), Some(expected_digest.as_str()));

    while let Some(res) = tokio::time::timeout(Duration::from_secs(4), overview_set.join_next())
        .await
        .expect("overview reads must complete without deadlock")
    {
        res.unwrap().expect("overview should succeed");
    }

    // Phase 2: Repeat concurrent burst where prepare_bill starts immediately alongside 4 overviews.
    let mut burst = tokio::task::JoinSet::new();
    for i in 0..5 {
        let svc = service.clone();
        let act = actor.clone();
        let pid = preview_id.clone();
        burst.spawn(async move {
            if i == 0 {
                svc.prepare_bill(&act, cid, &json!({"preview_id": pid, "version": 1}))
                    .await
                    .map(|_| ())
            } else {
                svc.overview(&act).await.map(|_| ())
            }
        });
    }
    while let Some(res) = tokio::time::timeout(Duration::from_secs(4), burst.join_next())
        .await
        .expect("concurrent burst must not AB-BA deadlock")
    {
        res.unwrap().expect("burst task should succeed");
    }

    drop(_cap_to_one);
    harness.close().await;
}
