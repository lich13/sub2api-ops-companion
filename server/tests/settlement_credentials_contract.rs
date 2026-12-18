//! Internal settlement feed: enabled only by its token, Bearer-only, GET-only,
//! and listing each live API Key account's effective upstream credentials.
#[path = "common/harness.rs"]
mod test_harness;

use reqwest::{header, Method, StatusCode};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, sync::Arc};
use sub2ops_server::{
    runtime::Runtime,
    settings::Settings,
    settlement::{Token, PATH, TOKEN_ENV},
};
use tokio::task::JoinHandle;

const TOKEN: &str = "fixture-settlement-token-0123456789abcdef";
const WRONG_TOKEN: &str = "fixture-settlement-token-0123456789abcdeX";

struct Service {
    url: String,
    runtime: Arc<Runtime>,
    server: JoinHandle<()>,
    dir: tempfile::TempDir,
    database: test_harness::IsolatedDatabase,
    client: reqwest::Client,
}

impl Service {
    /// A fresh loopback fixture database per service, so the listing only
    /// ever contains synthetic accounts.
    async fn start(token: Option<&str>, quota: Value, seed: Option<&str>) -> Self {
        let database = test_harness::IsolatedDatabase::new("settlement", None, seed).await;
        let dir = tempfile::tempdir().expect("owned settlement state directory");
        write_quota(&dir, &quota);
        let settings = Settings {
            settlement_token: Token::parse(token).expect("fixture token format"),
            ..test_harness::runtime_settings(
                database.runtime_url("settlement_runtime"),
                dir.path(),
                "http://127.0.0.1:9",
            )
        };
        let runtime = Runtime::new(settings)
            .await
            .expect("runtime on fixture schema");
        let (url, server) =
            test_harness::spawn_loopback(sub2ops_server::api::router(runtime.clone())).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        Self {
            url,
            runtime,
            server,
            dir,
            database,
            client,
        }
    }

    async fn send(&self, method: Method, path: &str, headers: &[(&str, &str)]) -> Reply {
        let mut request = self.client.request(method, format!("{}{path}", self.url));
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request.send().await.expect("loopback request");
        let status = response.status();
        let headers = response.headers().clone();
        let body = response.text().await.unwrap();
        Reply {
            status,
            headers,
            body,
        }
    }

    async fn close(mut self) {
        self.server.abort();
        let _ = self.server.await;
        self.runtime.close().await;
        drop(self.runtime);
        self.database.close(true).await;
        drop(self.dir);
    }
}

struct Reply {
    status: StatusCode,
    headers: header::HeaderMap,
    body: String,
}

impl Reply {
    fn header(&self, name: impl header::AsHeaderName) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }
}

fn write_quota(dir: &tempfile::TempDir, quota: &Value) {
    fs::write(
        dir.path().join("api-key-quota-config.json"),
        serde_json::to_vec(quota).unwrap(),
    )
    .expect("write fixture key-quota config");
}

fn bearer(token: &str) -> String {
    format!("Bearer {token}")
}

#[test]
fn settlement_token_is_validated_at_startup() {
    let dir = tempfile::tempdir().unwrap();
    let env = |token: Option<&str>| {
        let mut env: BTreeMap<String, String> = BTreeMap::from([
            (
                "DATABASE_URL".into(),
                "postgres://example.invalid/sub2ops".into(),
            ),
            (
                "OAUTH_CONFIG_PATH".into(),
                dir.path().join("oauth-config.json").display().to_string(),
            ),
            (
                "BARK_CONFIG_PATH".into(),
                dir.path().join("bark-config.json").display().to_string(),
            ),
        ]);
        if let Some(token) = token {
            env.insert(TOKEN_ENV.to_owned(), token.to_owned());
        }
        env
    };
    for disabled in [None, Some(""), Some("  ")] {
        let settings = Settings::from_env(&env(disabled)).expect("unset token is valid");
        assert!(settings.settlement_token.is_none());
    }
    assert!(Settings::from_env(&env(Some(TOKEN)))
        .unwrap()
        .settlement_token
        .is_some());
    for invalid in ["fixture-short", "fixture settlement token with spaces 0123"] {
        let error = Settings::from_env(&env(Some(invalid)))
            .err()
            .expect("startup refuses");
        assert_eq!(error.status.as_u16(), 503);
        assert!(!error.detail.to_string().contains("fixture"));
    }
}

#[tokio::test]
async fn unset_token_leaves_the_route_undefined() {
    let service = Service::start(None, json!({"seconds": 60, "accounts": {}}), None).await;
    let unknown = service
        .send(Method::GET, "/api/internal/v1/settlement/unknown", &[])
        .await;
    assert_eq!(unknown.status, StatusCode::NOT_FOUND);
    let auth = bearer(TOKEN);
    for method in [Method::GET, Method::POST, Method::DELETE] {
        for headers in [vec![], vec![("authorization", auth.as_str())]] {
            let reply = service.send(method.clone(), PATH, &headers).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{method}");
            assert_eq!(reply.body, unknown.body);
            assert_eq!(
                reply.header(header::CONTENT_TYPE),
                unknown.header(header::CONTENT_TYPE)
            );
            assert_eq!(
                reply.header(header::CACHE_CONTROL),
                unknown.header(header::CACHE_CONTROL)
            );
            assert!(reply.header(header::ALLOW).is_none());
            assert!(reply.header(header::WWW_AUTHENTICATE).is_none());
        }
    }
    service.close().await;
}

#[tokio::test]
async fn configured_route_authenticates_and_lists_effective_credentials() {
    let quota = json!({"seconds": 60, "accounts": {
        "8801": "nap_fixture_parent_token",
        "8804": "nap_fixture_excluded_token",
        "8808": "nap_fixture_oauth_token",
        "8810": "nap_fixture_standalone_token",
    }});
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
    let service = Service::start(Some(TOKEN), quota, Some(seed)).await;

    let wrong = bearer(WRONG_TOKEN);
    let short = bearer(&TOKEN[..TOKEN.len() - 1]);
    let basic = format!("Basic {TOKEN}");
    let rejected: [Vec<(&str, &str)>; 6] = [
        vec![],
        vec![("authorization", wrong.as_str())],
        vec![("authorization", short.as_str())],
        vec![("authorization", TOKEN)],
        vec![("authorization", basic.as_str())],
        vec![("x-api-key", TOKEN)],
    ];
    for headers in rejected {
        let reply = service.send(Method::GET, PATH, &headers).await;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
        assert_eq!(
            serde_json::from_str::<Value>(&reply.body).unwrap(),
            json!({"detail": "Unauthorized"})
        );
        assert_eq!(reply.header(header::WWW_AUTHENTICATE), Some("Bearer"));
        assert_eq!(reply.header(header::CACHE_CONTROL), Some("no-store"));
        assert!(!reply.body.contains("fixture"));
    }

    let auth = bearer(TOKEN);
    for method in [
        Method::POST,
        Method::PUT,
        Method::PATCH,
        Method::DELETE,
        Method::HEAD,
    ] {
        for headers in [vec![], vec![("authorization", auth.as_str())]] {
            let reply = service.send(method.clone(), PATH, &headers).await;
            assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
            assert_eq!(reply.header(header::ALLOW), Some("GET"));
            assert_eq!(reply.header(header::CACHE_CONTROL), Some("no-store"));
            assert!(!reply.body.contains("fixture"));
        }
    }

    let reply = service
        .send(Method::GET, PATH, &[("authorization", auth.as_str())])
        .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header(header::CONTENT_TYPE), Some("application/json"));
    assert_eq!(reply.header(header::CACHE_CONTROL), Some("no-store"));
    assert!(reply.header(header::CONTENT_ENCODING).is_none());
    assert!(
        reply.header("x-request-id").is_none(),
        "not a desktop route"
    );
    let parent =
        json!({"base_url": "https://upstream-a.example.invalid", "api_key": "sk-fixture-parent"});
    let account =
        |id: i64, name: &str, platform: &str, parent_id: Value, upstream: &Value, token: Value| {
            json!({
                "account_id": id,
                "name": name,
                "platform": platform,
                "parent_account_id": parent_id,
                "base_url": upstream["base_url"],
                "api_key": upstream["api_key"],
                "access_token": token,
            })
        };
    let expected = json!({"accounts": [
        account(8801, "fixture-parent", "openai", Value::Null, &parent, json!("nap_fixture_parent_token")),
        // Children inherit the parent's upstream but not its access token.
        account(8802, "fixture-column-child", "openai", json!(8801), &parent, Value::Null),
        account(8803, "fixture-extra-child", "openai", json!(8801), &parent, Value::Null),
        account(
            8810,
            "fixture-standalone",
            "anthropic",
            Value::Null,
            &json!({"base_url": "https://upstream-b.example.invalid", "api_key": "sk-fixture-standalone"}),
            json!("nap_fixture_standalone_token"),
        ),
    ]});
    assert_eq!(
        serde_json::from_str::<Value>(&reply.body).unwrap(),
        expected
    );
    // The wire order of fields is the documented one.
    assert!(reply.body.starts_with(
        r#"{"accounts":[{"account_id":8801,"name":"fixture-parent","platform":"openai","parent_account_id":null,"base_url":"https://upstream-a.example.invalid","api_key":"sk-fixture-parent","access_token":"nap_fixture_parent_token"}"#
    ));

    // A malformed saved token, or a token map replaced by another shape,
    // fails the read without echoing any secret.
    for quota in [
        json!({"seconds": 60, "accounts": {"8801": "nap fixture leaked value"}}),
        json!({"seconds": 60, "accounts": ["nap_fixture_parent_token"]}),
    ] {
        write_quota(&service.dir, &quota);
        let broken = service
            .send(Method::GET, PATH, &[("authorization", auth.as_str())])
            .await;
        assert_eq!(broken.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(broken.header(header::CACHE_CONTROL), Some("no-store"));
        assert!(!broken.body.contains("fixture") && !broken.body.contains("sk-"));
    }

    // Desktop routes keep their own authentication and envelope.
    let desktop = service
        .send(
            Method::GET,
            "/api/desktop/v1/snapshot",
            &[("authorization", auth.as_str())],
        )
        .await;
    assert_eq!(desktop.status, StatusCode::UNAUTHORIZED);
    assert!(desktop.header("x-request-id").is_some());
    service.close().await;
}
