use crate::support;

use axum::http::{StatusCode, header};
use serde_json::{Value, json};
use settlement::{service::Prepared, store::all};
use support::http::HttpHarness;

const END: &str = "2025-02-01T00:00:00+00:00";

async fn start_server() -> HttpHarness {
    let mut source = support::legacy::fixture_data();
    source["usage"].as_array_mut().unwrap().push(json!({
        "id": 10,
        "account_id": 100,
        "user_id": 3,
        "amount": "3",
        "created_at": "2025-01-10T00:00:00+00:00",
        "request_id": "fixture-2",
        "model": "fixture-model",
        "input_tokens": 10,
        "output_tokens": 20,
        "cache_read_tokens": 0,
        "cache_creation_tokens": 0
    }));
    HttpHarness::with_source(source).await
}

async fn snapshot(server: &HttpHarness) -> Value {
    let mut db = server.app.service.store.read().await.unwrap();
    let mut snapshot = serde_json::Map::new();
    for table in [
        "cycles",
        "settlements",
        "orders",
        "bill_imports",
        "bill_previews",
        "audit",
        "requests",
    ] {
        snapshot.insert(
            table.to_owned(),
            Value::Array(
                all(
                    &mut db,
                    &format!("SELECT * FROM {table} ORDER BY rowid"),
                    &[],
                )
                .await
                .unwrap(),
            ),
        );
    }
    db.commit().await.unwrap();
    Value::Object(snapshot)
}

async fn set_cycle_state(server: &HttpHarness, cycle_id: i64, version: i64, status: &str) {
    let mut db = server.app.service.store.write().await.unwrap();
    settlement::store::exec(
        &mut db,
        "UPDATE cycles SET version=?,status=? WHERE id=?",
        &[json!(version), json!(status), json!(cycle_id)],
    )
    .await
    .unwrap();
    db.commit().await.unwrap();
}

async fn set_preview_expiry(server: &HttpHarness, preview_id: &str, expires_at: &str) {
    let mut db = server.app.service.store.write().await.unwrap();
    settlement::store::exec(
        &mut db,
        "UPDATE bill_previews SET expires_at=? WHERE id=?",
        &[json!(expires_at), json!(preview_id)],
    )
    .await
    .unwrap();
    db.commit().await.unwrap();
}

async fn create_cycle(server: &HttpHarness, account_id: i64, key: &str) -> i64 {
    let created = server
        .app
        .service
        .mutate(
            &json!({"id":1,"name":"Fixture Admin","role":"admin"}),
            key,
            "create",
            &json!({
                "account_id":account_id,
                "name":format!("Synthetic account {account_id}"),
                "cost":"100.00",
                "creditor_id":2,
                "start":"2025-01-01T00:00:00+00:00"
            }),
            Prepared::default(),
            None,
        )
        .await
        .expect("create synthetic cycle");
    created["id"].as_i64().unwrap()
}

#[tokio::test]
async fn unmatched_bill_csv_requires_a_fresh_owned_admin_preview_and_is_read_only() {
    let server = start_server().await;
    let admin = server.login("fixture-admin-token", 1).await;
    let other_admin = server.login("fixture-other-admin-token", 6).await;
    let user = server.login("fixture-user-token", 3).await;
    let cycle_id = create_cycle(&server, 100, "unmatched-cycle").await;
    let other_cycle_id = create_cycle(&server, 200, "other-unmatched-cycle").await;

    let path = format!("/cycles/{cycle_id}/bill-previews");
    let csv = concat!(
        "Time,Billed Cost,Model,Input Tokens,Output Tokens,Cache Read Tokens,Cache Creation Tokens,Request ID\r\n",
        "2025-01-01T00:00:00Z,1.25,fixture-model,10,20,0,0,fixture-1\r\n",
        "2025-01-10T00:00:00Z,2.00,fixture-model,10,20,0,0,fixture-2\r\n",
        "2025-01-25T00:00:00Z,0.000000000000000123,fixture-model,0,0,0,0,\"=SUM(1,2)\"\r\n",
        "2025-02-01T00:00:00Z,0.03,fixture-model,0,0,0,0,@SUM(A1:A2)\r\n",
    );
    let created_preview = server
        .raw_post(
            &admin,
            &path,
            &json!({
                "version":1,
                "end":END,
                "csv":csv,
                "file_name":"synthetic.csv"
            }),
            "unmatched-preview",
        )
        .await;
    assert_eq!(created_preview.status(), StatusCode::OK);
    let preview = created_preview.json::<Value>().await.unwrap();
    let preview_id = preview["id"].as_str().expect("preview id").to_owned();
    assert_eq!(preview["matched_count"], 1);
    assert_eq!(preview["unmatched_count"], 2);
    assert_eq!(preview["outside_count"], 1);

    let download_path = format!("/cycles/{cycle_id}/bill-previews/{preview_id}/unmatched.csv");
    let unauthenticated = server.raw_get(None, &download_path).await;
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

    let ordinary_user = server.raw_get(Some(&user), &download_path).await;
    assert_eq!(ordinary_user.status(), StatusCode::FORBIDDEN);

    let other_admin_response = server.raw_get(Some(&other_admin), &download_path).await;
    assert_eq!(other_admin_response.status(), StatusCode::NOT_FOUND);

    let mismatched_cycle = server
        .raw_get(
            Some(&admin),
            &format!("/cycles/{other_cycle_id}/bill-previews/{preview_id}/unmatched.csv"),
        )
        .await;
    assert_eq!(mismatched_cycle.status(), StatusCode::NOT_FOUND);

    let before_download = snapshot(&server).await;
    let response = server.raw_get(Some(&admin), &download_path).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/csv; charset=utf-8"
    );
    assert!(
        response
            .headers()
            .get(header::CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("settlement-unmatched.csv")
    );
    let bytes = response.bytes().await.unwrap();
    assert!(bytes.starts_with(b"\xef\xbb\xbf"));
    let csv_text = std::str::from_utf8(&bytes[3..]).unwrap();
    assert!(csv_text.as_bytes().windows(2).any(|pair| pair == b"\r\n"));
    assert!(!csv_text.replace("\r\n", "").contains(['\r', '\n']));
    let mut reader = csv::ReaderBuilder::new().from_reader(csv_text.as_bytes());
    let headers = reader.headers().unwrap().clone();
    assert_eq!(headers.len(), 10);
    let rows = reader.records().map(Result::unwrap).collect::<Vec<_>>();
    assert_eq!(rows.len(), 3);

    let ambiguous = rows
        .iter()
        .find(|row| row.get(3) == Some("fixture-2"))
        .expect("ambiguous detail included");
    assert_eq!(ambiguous.get(8), Some("2.00"));
    assert_eq!(ambiguous.get(9), Some("存在歧义"));

    let missing = rows
        .iter()
        .find(|row| row.get(3) == Some("'=SUM(1,2)"))
        .expect("missing formula detail included and escaped");
    assert_eq!(missing.get(8), Some("1.23E-16"));
    assert_eq!(missing.get(9), Some("未找到本地请求"));

    let outside = rows
        .iter()
        .find(|row| row.get(3) == Some("'@SUM(A1:A2)"))
        .expect("outside formula detail included and escaped");
    assert_eq!(outside.get(8), Some("0.03"));
    assert_eq!(outside.get(9), Some("周期范围外"));
    assert!(rows.iter().all(|row| row.get(3) != Some("fixture-1")));
    assert_eq!(
        snapshot(&server).await,
        before_download,
        "download changes no ledger rows"
    );

    set_cycle_state(&server, cycle_id, 2, "open").await;
    let stale_version = server.raw_get(Some(&admin), &download_path).await;
    assert_eq!(stale_version.status(), StatusCode::CONFLICT);
    set_cycle_state(&server, cycle_id, 1, "open").await;

    set_preview_expiry(&server, &preview_id, "2000-01-01T00:00:00.000000+00:00").await;
    let expired = server.raw_get(Some(&admin), &download_path).await;
    assert_eq!(expired.status(), StatusCode::CONFLICT);
    set_preview_expiry(&server, &preview_id, "2999-01-01T00:00:00.000000+00:00").await;

    set_cycle_state(&server, cycle_id, 1, "settled").await;
    let settled = server.raw_get(Some(&admin), &download_path).await;
    assert_eq!(settled.status(), StatusCode::CONFLICT);
}
