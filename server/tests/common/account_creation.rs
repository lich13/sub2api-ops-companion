use super::*;
use sub2ops_server::account_creation::{auth_route, SCHEMA};

pub(super) fn mock(method: &Method, path: &str, body: &Value) -> Option<Response> {
    if method == Method::GET && path == "/api/v1/admin/settings/web-search-emulation" {
        return Some(response(
            StatusCode::OK,
            json!({"code":0,"data":{"enabled":true,"providers":[],"api_key":"fixture-secret"}}),
        ));
    }
    if method != Method::POST {
        return None;
    }
    let route = path.strip_prefix("/api/v1/admin/")?;
    let data = if route == "accounts" {
        if body["name"] == "fixture-rejected" {
            return Some(response(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"code":422,"message":"fixture-secret-echo"}),
            ));
        }
        if body["name"] == "fixture-unknown" {
            return Some(response(
                StatusCode::BAD_GATEWAY,
                json!({"code":502,"message":"fixture-secret-echo"}),
            ));
        }
        json!({"id":777,"name":body["name"],"platform":body["platform"],"type":body["type"],"credentials":{"access_token":"fixture-native-secret"},"extra":{"private":"fixture-private"}})
    } else if route == "accounts/check-mixed-channel" {
        json!({"has_risk":true,"private":"fixture-private"})
    } else if route == "accounts/777/models/sync-upstream"
        || route == "accounts/777/upstream-billing-probe"
    {
        json!({})
    } else if route == "accounts/models/sync-upstream-preview" {
        json!({"models":["fixture-model"],"warnings":[]})
    } else if route == "accounts/upstream-billing-probe/group-preview" {
        if body["api_key"] == "fixture-legacy-404" {
            return Some((StatusCode::NOT_FOUND, "404 page not found").into_response());
        }
        if body["api_key"] == "fixture-upstream-502" {
            return Some(response(
                StatusCode::BAD_GATEWAY,
                json!({"code":502,"reason":"UPSTREAM_GROUP_PREVIEW_FAILED","message":"fixture-secret-echo"}),
            ));
        }
        if body["api_key"] == "fixture-blank-group" {
            json!({"group_name":"   ","group_description":"\n\t  "})
        } else {
            json!({"group_name":"Upstream VIP","group_description":"Synced description","private":"fixture-private"})
        }
    } else if route == "accounts/import/codex-session" {
        json!({"created":1,"updated":1,"skipped":0,"failed":1,"errors":[{"index":3,"message":"fixture-secret-echo"}],"warnings":[]})
    } else if route == "openai/create-from-codex-pat" {
        json!({"id":777,"name":"Fixture","platform":"openai","type":"oauth","credentials":{"access_token":"fixture-native-secret"}})
    } else if route == "grok/sso-to-oauth" {
        json!({"created":[{"index":0,"account":{"id":777,"name":"Fixture","platform":"grok","type":"oauth","credentials":{"access_token":"fixture-native-secret"}}}],"failed":[{"index":1,"error":"fixture-secret-echo"}]})
    } else {
        let auth = [
            "anthropic",
            "setup-token",
            "openai",
            "gemini",
            "antigravity",
            "grok",
        ]
        .iter()
        .flat_map(|p| ["authorize", "exchange", "refresh", "cookie"].map(|a| (*p, a)))
        .find(|(p, a)| auth_route(p, a) == Some(route));
        let (_, action) = auth?;
        if action == "authorize" {
            json!({"auth_url":"https://example.invalid/authorize?state=fixture","session_id":"fixture-session","state":"fixture","private":"fixture-native-secret"})
        } else {
            json!({"access_token":"fixture-access","refresh_token":"fixture-refresh","expires_at":2000000000,"extra":{"drive_storage_limit":0,"private":"fixture-native-secret"},"sso_token":"fixture-native-secret"})
        }
    };
    Some(response(StatusCode::OK, json!({"code":0,"data":data})))
}

#[tokio::test]
async fn account_creation_http_forwards_supported_types_and_native_auth_without_secret_echoes() {
    let mut h = Harness::new().await;
    let (_, cap, _) = h.request(Method::GET, "capabilities", None).await;
    assert_eq!(cap["api_version"], 1);
    let (status, options, text) = h
        .request(Method::GET, "account-creation/options", None)
        .await;
    assert_eq!(status, 200);
    assert!(options["groups"].is_array());
    assert!(!text.contains("fixture-proxy-password"));
    assert!(!text.contains("proxy-address"));
    let (status, web, text) = h
        .request(Method::GET, "account-creation/catalog/web-search", None)
        .await;
    assert_eq!(status, 200);
    assert_eq!(web, json!({"enabled":false}));
    assert!(!text.contains("fixture-secret"));
    for p in SCHEMA["platforms"].as_array().unwrap() {
        for kind in p["types"].as_array().unwrap() {
            let body = json!({"name":"Fixture","platform":p["id"],"type":kind,"credentials":{"access_token":"fixture-access"},"extra":{},"priority":0,"concurrency":1,"rate_multiplier":0,"load_factor":null,"auto_pause_on_expired":false,"group_ids":[]});
            let (status, result, text) = h
                .request(Method::POST, "account-creation", Some(body.clone()))
                .await;
            assert_eq!(status, 200, "{} {}", p["id"], kind);
            assert_eq!(result["account"]["id"], 777);
            assert!(!text.contains("fixture-native-secret"));
            let calls = h.upstream.matching(Method::POST, "/api/v1/admin/accounts");
            assert_eq!(calls.last().unwrap().body, body);
            assert_eq!(calls.last().unwrap().api_key, ADMIN_KEY);
        }
    }
    for provider in [
        "anthropic",
        "setup-token",
        "openai",
        "gemini",
        "antigravity",
        "grok",
    ] {
        for action in ["authorize", "exchange", "refresh", "cookie"] {
            let Some(native) = auth_route(provider, action) else {
                continue;
            };
            let body = match action {
                "authorize" => json!({}),
                "exchange" => {
                    json!({"session_id":"fixture-session","code":"fixture-code","state":"fixture"})
                }
                "refresh" => json!({"refresh_token":"fixture-refresh"}),
                _ => json!({"code":"fixture-cookie"}),
            };
            let path = format!("account-creation/auth/{provider}/{action}");
            let (status, result, text) = h.request(Method::POST, &path, Some(body.clone())).await;
            assert_eq!(status, 200, "{path}");
            assert!(!text.contains("fixture-native-secret"));
            assert!(result
                .get(if action == "authorize" {
                    "auth_url"
                } else {
                    "access_token"
                })
                .is_some());
            assert_eq!(
                h.upstream
                    .matching(Method::POST, &format!("/api/v1/admin/{native}"))
                    .last()
                    .unwrap()
                    .body,
                body
            );
        }
    }
    let body = json!({"name":"Fixture","platform":"openai","type":"apikey","credentials":{"api_key":"fixture-key","model_mapping":{"fixture-model":"fixture-model"}},"upstream_billing_probe_enabled":true});
    assert_eq!(
        h.request(Method::POST, "account-creation", Some(body))
            .await
            .0,
        200
    );
    assert_eq!(
        h.upstream
            .matching(
                Method::POST,
                "/api/v1/admin/accounts/777/models/sync-upstream"
            )
            .len(),
        1
    );
    assert_eq!(
        h.upstream
            .matching(
                Method::POST,
                "/api/v1/admin/accounts/777/upstream-billing-probe"
            )
            .len(),
        1
    );
    let body = json!({"name":"Fixture preview","platform":"grok","type":"apikey","credentials":{"api_key":"fixture-key"}});
    assert_eq!(
        h.request(
            Method::POST,
            "account-creation?sync_models=true",
            Some(body.clone())
        )
        .await
        .0,
        200
    );
    assert_eq!(
        h.upstream
            .matching(
                Method::POST,
                "/api/v1/admin/accounts/777/models/sync-upstream"
            )
            .len(),
        2
    );
    assert_eq!(
        h.upstream
            .matching(Method::POST, "/api/v1/admin/accounts")
            .last()
            .unwrap()
            .body,
        body
    );
    for (name, status) in [("fixture-rejected", 422), ("fixture-unknown", 502)] {
        let count = h
            .upstream
            .matching(Method::POST, "/api/v1/admin/accounts")
            .len();
        let (got,_,text)=h.request(Method::POST,"account-creation",Some(json!({"name":name,"platform":"openai","type":"apikey","credentials":{"api_key":"fixture-key"}}))).await;
        assert_eq!(got, status);
        assert!(!text.contains("fixture-secret-echo"));
        assert_eq!(
            h.upstream
                .matching(Method::POST, "/api/v1/admin/accounts")
                .len(),
            count + 1
        );
    }
    for (kind, body) in [
        (
            "codex-session",
            json!({"content":"fixture-content","update_existing":true}),
        ),
        ("codex-pat", json!({"access_token":"fixture-pat"})),
        ("grok-sso", json!({"sso_tokens":["fixture-sso"]})),
    ] {
        let (status, result, text) = h
            .request(
                Method::POST,
                &format!("account-creation/import/{kind}"),
                Some(body),
            )
            .await;
        assert_eq!(status, 200);
        assert!(!text.contains("fixture-native-secret"));
        assert!(!text.contains("fixture-secret-echo"));
        if kind == "codex-session" {
            assert_eq!(result["failed"], 1);
            assert_eq!(result["errors"][0]["index"], 3);
        }
    }
    // > 2 MiB legal grok-sso import is allowed for authenticated callers (36 MiB route cap),
    // rejected with 401 and 0 upstream calls when unauthenticated (without buffering the body),
    // and > 2 MiB on ordinary routes returns 422.
    let large_tokens = (0..120)
        .map(|i| format!("fixture-sso-{i:04}-{}", "x".repeat(20_000)))
        .collect::<Vec<_>>();
    let large_body = json!({"sso_tokens": large_tokens});
    let large_bytes = serde_json::to_vec(&large_body).unwrap();
    assert!(large_bytes.len() > 2 * 1024 * 1024);
    let upstream_before_unauth = h
        .upstream
        .matching(Method::POST, "/api/v1/admin/grok/sso-to-oauth")
        .len();
    let addr = h.base_url.strip_prefix("http://").unwrap();
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST /api/desktop/v1/account-creation/import/grok-sso HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            large_bytes.len()
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).await.unwrap();
        let head = String::from_utf8_lossy(&resp);
        assert!(
            head.starts_with("HTTP/1.1 401 "),
            "expected immediate 401 before body read, got: {head}"
        );
    }
    assert_eq!(
        h.upstream
            .matching(Method::POST, "/api/v1/admin/grok/sso-to-oauth")
            .len(),
        upstream_before_unauth,
        "unauthenticated >2 MiB import must fail locally with 0 upstream calls"
    );
    let (large_status, _, large_text) = h
        .request(
            Method::POST,
            "account-creation/import/grok-sso",
            Some(large_body),
        )
        .await;
    assert_eq!(large_status, 200);
    assert!(!large_text.contains("fixture-native-secret"));
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let ordinary_oversize_bytes =
            serde_json::to_vec(&json!({"platform": "a".repeat(2_200_000), "group_ids": []}))
                .unwrap();
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (mut rd, mut wr) = stream.split();
        let head = format!(
            "POST /api/desktop/v1/account-creation/check-mixed-channel HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nx-api-key: {ADMIN_KEY}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            ordinary_oversize_bytes.len()
        );
        let write_fut = async move {
            let _ = wr.write_all(head.as_bytes()).await;
            let _ = wr.write_all(&ordinary_oversize_bytes).await;
        };
        let read_fut = async move {
            let mut resp = Vec::new();
            let _ = rd.read_to_end(&mut resp).await;
            resp
        };
        let (_, resp) = tokio::join!(write_fut, read_fut);
        let text = String::from_utf8_lossy(&resp);
        assert!(
            text.starts_with("HTTP/1.1 422 "),
            "expected 422 for >2 MiB ordinary route, got: {text}"
        );
    }
    let (_, risk, text) = h
        .request(
            Method::POST,
            "account-creation/check-mixed-channel",
            Some(json!({"platform":"anthropic","group_ids":[]})),
        )
        .await;
    assert_eq!(risk, json!({"has_risk":true}));
    assert!(!text.contains("private"));
    assert_eq!(
        h.request_with_key(
            Method::GET,
            "account-creation/options",
            None,
            "fixture-invalid"
        )
        .await
        .0,
        401
    );
    assert_eq!(
        h.request(Method::GET, "account-creation/options?extra=1", None)
            .await
            .0,
        422
    );
    assert_eq!(
        h.request(
            Method::POST,
            "account-creation/auth/gemini/refresh",
            Some(json!({}))
        )
        .await
        .0,
        404
    );
    let (status, preview, text) = h
        .request(
            Method::POST,
            "account-creation/upstream-group",
            Some(json!({"platform":"openai","base_url":"https://example.invalid/v1","api_key":"fixture-key","proxy_id":7})),
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(
        preview,
        json!({"group_name":"Upstream VIP","group_description":"Synced description"})
    );
    assert!(!text.contains("fixture-private"));
    let (status, blank_preview, _) = h
        .request(
            Method::POST,
            "account-creation/upstream-group",
            Some(json!({"platform":"openai","base_url":"https://example.invalid/v1","api_key":"fixture-blank-group"})),
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(
        blank_preview,
        json!({"group_name":"","group_description":""})
    );
    let (status, _, legacy_text) = h
        .request(
            Method::POST,
            "account-creation/upstream-group",
            Some(json!({"platform":"openai","base_url":"https://example.invalid/v1","api_key":"fixture-legacy-404"})),
        )
        .await;
    assert_eq!(status, 404);
    assert!(legacy_text.contains("不支持同步上游分组信息"));
    assert!(!legacy_text.contains("刷新账号核对"));
    let (status, _, fail_text) = h
        .request(
            Method::POST,
            "account-creation/upstream-group",
            Some(json!({"platform":"openai","base_url":"https://example.invalid/v1","api_key":"fixture-upstream-502"})),
        )
        .await;
    assert_eq!(status, 502);
    assert!(fail_text.contains("无法从上游读取分组信息"));
    assert!(!fail_text.contains("创建结果未确认"));
    assert!(!fail_text.contains("fixture-secret-echo"));
    for bad in [
        json!({"platform":"openai","base_url":"ftp://example.invalid","api_key":"fixture-key"}),
        json!({"platform":"openai","base_url":"https://user:secret@example.invalid","api_key":"fixture-key"}),
        json!({"platform":"openai","base_url":"https://example.invalid","api_key":""}),
    ] {
        assert_eq!(
            h.request(Method::POST, "account-creation/upstream-group", Some(bad))
                .await
                .0,
            422
        );
    }
    let valid_0225 = json!({
        "name":"Fixture 0.2.25",
        "platform":"openai",
        "type":"apikey",
        "credentials":{
            "api_key":"fixture-key",
            "header_override_enabled":true,
            "header_overrides":{"X-User":"{{user_id}}:{{ request_id }}"},
            "model_mapping":{"gpt-6.2-sol":"gpt-6.2-sol"}
        },
        "extra":{
            "openai_passthrough":true,
            "openai_passthrough_model_filter":true
        },
        "upstream_billing_probe_enabled":true,
        "upstream_billing_group_sync_enabled":true
    });
    assert_eq!(
        h.request(Method::POST, "account-creation", Some(valid_0225))
            .await
            .0,
        200
    );
    for invalid_0225 in [
        json!({"name":"Bad sync","platform":"openai","type":"apikey","credentials":{"api_key":"fixture-key"},"upstream_billing_probe_enabled":false,"upstream_billing_group_sync_enabled":true}),
        json!({"name":"Bad var","platform":"openai","type":"apikey","credentials":{"api_key":"fixture-key","header_override_enabled":true,"header_overrides":{"X-User":"{{unknown}}"}}}),
        json!({"name":"OAuth var","platform":"grok","type":"oauth","credentials":{"access_token":"fixture-access","header_override_enabled":true,"header_overrides":{"X-User":"{{user_id}}"}}}),
    ] {
        assert_eq!(
            h.request(Method::POST, "account-creation", Some(invalid_0225))
                .await
                .0,
            422
        );
    }
    h.finish().await;
}

#[tokio::test]
async fn account_creation_reuse_and_access_token_http_are_uncached_and_isolated() {
    let mut h = Harness::new().await;
    let id=h.insert_account("openai","apikey",json!({"alias":"fixture-model"}),json!({"quota_limit":0,"quota_used":9,"email":"fixture@example.invalid","openai_passthrough":false}),None,&[]).await;
    let url = format!("{}/api/desktop/v1/account-creation/source/{id}", h.base_url);
    let response = h
        .client
        .get(&url)
        .header("x-api-key", ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    let value: Value = response.json().await.unwrap();
    assert_eq!(
        value["credentials"]["model_mapping"],
        json!({"alias":"fixture-model"})
    );
    assert_eq!(value["extra"]["quota_limit"], 0);
    assert_eq!(value["extra"]["openai_passthrough"], false);
    assert!(value["extra"].get("quota_used").is_none());
    assert!(value["extra"].get("email").is_none());
    assert!(value["credentials"].get("api_key").is_none());
    let token_path = format!("accounts/{id}/key-quota-settings");
    let (_, settings, _) = h.request(Method::GET, &token_path, None).await;
    let (status,_,text)=h.request(Method::PUT,&token_path,Some(json!({"expected_revision":settings["revision"],"access_token":"fixture-reveal-secret"}))).await;
    assert_eq!(status, 200);
    assert!(!text.contains("fixture-reveal-secret"));
    let reveal = format!("{token_path}/access-token");
    assert_eq!(
        h.request_with_key(Method::GET, &reveal, None, "fixture-invalid")
            .await
            .0,
        401
    );
    assert_eq!(
        h.request(Method::POST, &reveal, Some(json!({}))).await.0,
        405
    );
    let response = h
        .client
        .get(format!("{}/api/desktop/v1/{reveal}", h.base_url))
        .header("x-api-key", ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(
        response.json::<Value>().await.unwrap(),
        json!({"account_id":id,"access_token":"fixture-reveal-secret"})
    );
    assert!(!h
        .request(Method::GET, &token_path, None)
        .await
        .2
        .contains("fixture-reveal-secret"));
    sqlx::query("DELETE FROM accounts WHERE id=$1")
        .bind(id)
        .execute(&h.runtime.db.pool)
        .await
        .unwrap();
    assert_eq!(
        h.request(Method::GET, &format!("account-creation/source/{id}"), None)
            .await
            .0,
        404
    );
    h.finish().await;
}
