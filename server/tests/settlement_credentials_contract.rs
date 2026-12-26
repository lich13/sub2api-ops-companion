//! The upstream credential list the embedded settlement service reads: each
//! live API Key account's effective address, key and saved access token. It is
//! a call inside this process; the former internal HTTP route is gone.
#[path = "common/harness.rs"]
mod test_harness;

use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use std::{fs, path::Path};
use sub2ops_server::runtime::Runtime;

const FORMER_PATH: &str = "/api/internal/v1/settlement/upstream-credentials";

fn write_quota(dir: &Path, quota: &Value) {
    fs::write(
        dir.join("api-key-quota-config.json"),
        serde_json::to_vec(quota).unwrap(),
    )
    .expect("write fixture key-quota config");
}

#[tokio::test]
async fn effective_credentials_are_listed_in_process_only() {
    // Rows go in out of ID order so the listing's ordering is observable.
    let seed = r#"INSERT INTO accounts (id,name,platform,type,credentials,extra,parent_account_id,deleted_at) VALUES
        (8812,'fixture-malformed-parent','openai','apikey','{"base_url":"https://upstream-h.example.invalid","api_key":"sk-fixture-malformed"}','{"parent_account_id":"not-a-number"}',NULL,NULL),
        (8810,'fixture-standalone','anthropic','apikey','{"base_url":"https://upstream-b.example.invalid","api_key":"sk-fixture-standalone"}','{}',NULL,NULL),
        (8808,'fixture-oauth','openai','oauth','{"base_url":"https://upstream-c.example.invalid","api_key":"sk-fixture-oauth"}','{}',NULL,NULL),
        (8803,'fixture-extra-child','openai','apikey','{}','{"parent_account_id":"8801"}',NULL,NULL),
        (8801,'fixture-parent','openai','apikey','{"base_url":"https://upstream-a.example.invalid/","api_key":"sk-fixture-parent"}','{}',NULL,NULL),
        (8802,'fixture-column-child','openai','apikey','{"base_url":"https://ignored.example.invalid","api_key":"sk-fixture-ignored"}','{}',8801,NULL),
        (8804,'fixture-no-key','openai','apikey','{"base_url":"https://upstream-d.example.invalid","api_key":""}','{}',NULL,NULL),
        (8805,'fixture-no-url','openai','apikey','{"api_key":"sk-fixture-no-url"}','{}',NULL,NULL),
        (8811,'fixture-slash-url','openai','apikey','{"base_url":"/","api_key":"sk-fixture-slash"}','{}',NULL,NULL),
        (8807,'fixture-deleted-parent','openai','apikey','{"base_url":"https://upstream-e.example.invalid","api_key":"sk-fixture-deleted-parent"}','{}',NULL,now()),
        (8806,'fixture-orphan-child','openai','apikey','{"base_url":"https://upstream-f.example.invalid","api_key":"sk-fixture-orphan"}','{}',8807,NULL),
        (8809,'fixture-deleted','openai','apikey','{"base_url":"https://upstream-g.example.invalid","api_key":"sk-fixture-deleted"}','{}',NULL,now())"#;
    let mut database = test_harness::IsolatedDatabase::new("settlement", None, Some(seed)).await;
    let dir = tempfile::tempdir().expect("owned settlement state directory");
    write_quota(
        dir.path(),
        &json!({"seconds": 60, "accounts": {
            "8801": "nap_fixture_parent_token",
            "8804": "nap_fixture_excluded_token",
            "8808": "nap_fixture_oauth_token",
            "8810": "nap_fixture_standalone_token",
        }}),
    );
    let runtime = Runtime::new(test_harness::runtime_settings(
        database.runtime_url("settlement_runtime"),
        dir.path(),
        "http://127.0.0.1:9",
    ))
    .await
    .expect("runtime on fixture schema");

    let accounts = runtime.settlement_accounts().await.expect("listing");
    let listed = accounts
        .iter()
        .map(|a| {
            (
                a.account_id,
                a.base_url.as_str(),
                a.api_key.as_str(),
                a.access_token.as_deref(),
            )
        })
        .collect::<Vec<_>>();
    let parent = "https://upstream-a.example.invalid";
    assert_eq!(
        listed,
        [
            (
                8801,
                parent,
                "sk-fixture-parent",
                Some("nap_fixture_parent_token")
            ),
            // Children inherit the parent's upstream but not its access token.
            (8802, parent, "sk-fixture-parent", None),
            (8803, parent, "sk-fixture-parent", None),
            (
                8810,
                "https://upstream-b.example.invalid",
                "sk-fixture-standalone",
                Some("nap_fixture_standalone_token")
            ),
        ]
    );

    // A malformed saved token, or a token map replaced by another shape, fails
    // the whole read without echoing any secret.
    for quota in [
        json!({"seconds": 60, "accounts": {"8801": "nap fixture leaked value"}}),
        json!({"seconds": 60, "accounts": ["nap_fixture_parent_token"]}),
    ] {
        write_quota(dir.path(), &quota);
        let error = runtime.settlement_accounts().await.err().expect("refused");
        assert_eq!(error.status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!error.detail.to_string().contains("fixture"));
    }

    let (url, server) =
        test_harness::spawn_loopback(sub2ops_server::api::router(runtime.clone())).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    for method in [Method::GET, Method::POST] {
        let reply = client
            .request(method, format!("{url}{FORMER_PATH}"))
            .bearer_auth("fixture-settlement-token-0123456789abcdef")
            .send()
            .await
            .expect("loopback request");
        assert_eq!(reply.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            reply.json::<Value>().await.unwrap(),
            json!({"detail": "Not Found"})
        );
    }

    server.abort();
    let _ = server.await;
    runtime.close().await;
    drop(runtime);
    database.close(true).await;
}
