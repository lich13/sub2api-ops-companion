//! The settlement service inside the server process: when it runs, its web
//! routes, the App's calls and deletions, its commands, and its shutdown.
#[path = "common/harness.rs"]
mod test_harness;

use axum::{
    extract::{Path as UrlPath, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{any, delete, get, post},
    Json, Router,
};
use reqwest::{header, Method};
use serde_json::{json, Value};
use settlement::{
    keys::LedgerLock,
    store::{self, Store},
};
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::Output,
    sync::{Arc, Mutex},
    time::Duration,
};
use sub2ops_server::{
    compat::account_version, error::Result, runtime::Runtime, settings::Settings,
};
use tokio::{sync::oneshot, task::JoinHandle};

const ADMIN_KEY: &str = "fixture-admin-key-embedded";
const WEB_TOKEN: &str = "fixture-web-token-embedded";
const API: &str = "/api/desktop/v1";
const ORIGIN: &str = "https://ops.example.invalid";
const START: &str = "2025-01-01T00:00:00+00:00";
const END: &str = "2025-02-01T00:00:00+00:00";

/// What settlement reads beyond the shared schema, and two billable accounts
/// whose addresses settlement refuses (no HTTPS), so nothing is probed.
const SEED: &str = r#"
ALTER TABLE users ADD COLUMN role text NOT NULL DEFAULT 'user';
CREATE TABLE usage_cleanup_tasks (
    id bigint PRIMARY KEY,
    filters jsonb NOT NULL DEFAULT '{}',
    deleted_rows bigint NOT NULL DEFAULT 0,
    finished_at timestamptz
);
INSERT INTO users (id,username,email,role) VALUES
    (1,'fixture-admin','admin@example.invalid','admin'),
    (2,'fixture-member','member@example.invalid','user');
INSERT INTO accounts (id,name,platform,type,status,credentials,created_at) VALUES
    (8901,'fixture-first','openai','apikey','active','{"base_url":"http://upstream-a.example.invalid","api_key":"sk-fixture-first"}','2024-12-01T00:00:00Z'),
    (8902,'fixture-second','openai','apikey','active','{"base_url":"http://upstream-b.example.invalid","api_key":"sk-fixture-second"}','2024-12-01T00:00:00Z');
INSERT INTO usage_logs (id,user_id,account_id,request_id,model,total_cost,created_at) VALUES
    (99000,2,8901,'fixture-embedded-0','fixture-model',0.5,'2024-12-31T00:00:00Z'),
    (99001,2,8901,'fixture-embedded-1','fixture-model',1.5,'2025-01-10T00:00:00Z'),
    (99002,2,8902,'fixture-embedded-2','fixture-model',2.5,'2025-01-11T00:00:00Z');
INSERT INTO ops_error_logs (id,user_id,created_at,upstream_errors) VALUES
    (99901,2,'2025-01-12T00:00:00Z','[{"account_id":8901,"upstream_request_id":"fixture-failed-1"}]');
"#;

/// A Sub2API that signs the web administrator in and deletes accounts, unless
/// told to answer a deletion with a status.
#[derive(Clone)]
struct Sub2Api {
    pool: sqlx::PgPool,
    refuse: Arc<Mutex<Option<StatusCode>>>,
    /// Deleted account and whether the administrator key came with it.
    deletions: Arc<Mutex<Vec<(i64, bool)>>>,
    /// Requests to the provider at this address.
    refused: Arc<Mutex<usize>>,
}

async fn sign_in(headers: HeaderMap) -> (StatusCode, Json<Value>) {
    if headers.get("authorization").map(|v| v.as_bytes())
        != Some(format!("Bearer {WEB_TOKEN}").as_bytes())
    {
        return (StatusCode::UNAUTHORIZED, Json(json!({"code": 401})));
    }
    let user = json!({"id": 1, "username": "fixture-admin", "role": "admin", "status": "active"});
    (StatusCode::OK, Json(json!({"code": 0, "data": user})))
}

async fn delete_account(
    State(state): State<Sub2Api>,
    UrlPath(id): UrlPath<i64>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    let key = headers.get("x-api-key").map(|v| v.as_bytes()) == Some(ADMIN_KEY.as_bytes());
    state.deletions.lock().unwrap().push((id, key));
    if let Some(status) = *state.refuse.lock().unwrap() {
        return (status, Json(json!({"code": 1})));
    }
    sqlx::query("UPDATE accounts SET deleted_at=now() WHERE id=$1")
        .bind(id)
        .execute(&state.pool)
        .await
        .unwrap();
    (StatusCode::OK, Json(json!({"code": 0})))
}

/// A provider that refuses every request under an ID of its own, which not all
/// of them give in the same header.
async fn refuse_request(State(state): State<Sub2Api>) -> impl IntoResponse {
    let mut refused = state.refused.lock().unwrap();
    *refused += 1;
    let mut headers = HeaderMap::new();
    let id = |name: &str| format!("fixture-{name}-{refused}").parse().unwrap();
    headers.insert("x-request-id", id("plain"));
    if *refused == 1 {
        headers.insert("x-oneapi-request-id", id("oneapi"));
    }
    (
        StatusCode::BAD_REQUEST,
        headers,
        Json(json!({"error": {"message": "fixture"}})),
    )
}

struct Fixture {
    database: test_harness::IsolatedDatabase,
    pool: sqlx::PgPool,
    sub2api: Sub2Api,
    sub2api_url: String,
    upstream: JoinHandle<()>,
    dir: tempfile::TempDir,
    client: reqwest::Client,
}

impl Fixture {
    async fn new(seed: Option<&str>) -> Self {
        let database = test_harness::IsolatedDatabase::new("settlement_embedded", None, seed).await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .connect(&database.runtime_url("settlement_fixture"))
            .await
            .unwrap();
        let sub2api = Sub2Api {
            pool: pool.clone(),
            refuse: Arc::default(),
            deletions: Arc::default(),
            refused: Arc::default(),
        };
        let router = Router::new()
            .route("/api/v1/auth/me", get(sign_in))
            .route("/api/v1/admin/accounts/{id}", delete(delete_account))
            .route(
                "/v1/models",
                get(|| async { Json(json!({"data": [{"id": "gpt-6-luna"}]})) }),
            )
            .route("/v1/responses", post(refuse_request))
            .fallback(any(|| async { Json(json!({"code": 0, "data": []})) }))
            .with_state(sub2api.clone());
        let (sub2api_url, upstream) = test_harness::spawn_loopback(router).await;
        let dir = tempfile::tempdir().expect("owned state directory");
        fs::write(
            dir.path().join("oauth-config.json"),
            serde_json::to_vec(&test_harness::idle_oauth_config()).unwrap(),
        )
        .unwrap();
        let assets = dir.path().join("web/assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(
            dir.path().join("web/index.html"),
            "<!doctype html><title>fixture-settlement</title>",
        )
        .unwrap();
        fs::write(assets.join("index-abc123.js"), "console.log('plain')").unwrap();
        fs::write(assets.join("index-abc123.js.br"), "fixture-brotli").unwrap();
        Self {
            database,
            pool,
            sub2api,
            sub2api_url,
            upstream,
            dir,
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
        }
    }

    /// The variables of a server without settlement.
    fn base_env(&self) -> BTreeMap<String, String> {
        let path = |name: &str| self.dir.path().join(name).display().to_string();
        [
            (
                "DATABASE_URL",
                self.database.runtime_url("settlement_server"),
            ),
            ("HOST", "127.0.0.1".into()),
            ("PORT", "0".into()),
            ("AUDIT_PATH", path("audit.jsonl")),
            ("USAGE_QUERY_STATE_PATH", path("usage-query-state.json")),
            ("OAUTH_CONFIG_PATH", path("oauth-config.json")),
            ("BARK_CONFIG_PATH", path("bark-config.json")),
            ("KEEPALIVE_CONFIG_PATH", path("keepalive-state.json")),
            ("SUB2API_CONFIG_PATH", path("sub2api-config.json")),
            ("SUB2API_BASE_URL", self.sub2api_url.clone()),
        ]
        .map(|(key, value)| (key.to_owned(), value))
        .into()
    }

    fn env(&self, app_admin: Option<&str>) -> BTreeMap<String, String> {
        let mut env = self.base_env();
        for (key, value) in [
            (
                "SOURCE_DATABASE_URL",
                self.database.runtime_url("settlement_source"),
            ),
            ("PUBLIC_ORIGIN", ORIGIN.into()),
            (
                "SETTLEMENT_ASSETS",
                self.dir.path().join("web").display().to_string(),
            ),
        ] {
            env.insert(key.into(), value);
        }
        if let Some(id) = app_admin {
            env.insert("SETTLEMENT_APP_ADMIN_ID".into(), id.into());
        }
        env
    }

    async fn serve(&self, env: &BTreeMap<String, String>) -> Server {
        let runtime = Runtime::new(Settings::from_env(env).expect("valid settings"))
            .await
            .expect("runtime on fixture schema");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn({
            let runtime = runtime.clone();
            async move {
                runtime
                    .serve(listener, async {
                        let _ = stopped.await;
                    })
                    .await
            }
        });
        let server = Server {
            runtime,
            url,
            client: self.client.clone(),
            stop,
            task,
        };
        eventually("the server to listen", || async {
            server.status("/healthz").await == Some(StatusCode::OK)
        })
        .await;
        server
    }

    fn ledger_directory(&self) -> std::path::PathBuf {
        self.dir.path().join("settlement")
    }

    async fn close(mut self) {
        self.upstream.abort();
        let _ = self.upstream.await;
        self.pool.close().await;
        self.database.close(true).await;
    }
}

struct Server {
    runtime: Arc<Runtime>,
    url: String,
    client: reqwest::Client,
    stop: oneshot::Sender<()>,
    task: JoinHandle<Result<()>>,
}

impl Server {
    async fn status(&self, path: &str) -> Option<StatusCode> {
        let request = self.client.get(format!("{}{path}", self.url));
        request.send().await.ok().map(|reply| reply.status())
    }

    async fn page(&self, path: &str) -> reqwest::Response {
        self.client
            .get(format!("{}{path}", self.url))
            .header(header::ACCEPT_ENCODING, "br, gzip")
            .send()
            .await
            .unwrap()
    }

    /// One desktop request with the administrator key.
    async fn app(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = self
            .client
            .request(method, format!("{}{API}{path}", self.url))
            .header("x-api-key", ADMIN_KEY)
            .header("idempotency-key", uuid::Uuid::new_v4().to_string());
        if let Some(body) = body {
            request = request.json(&body);
        }
        let reply = request.send().await.unwrap();
        (reply.status(), reply.json().await.unwrap())
    }

    async fn read(&self, path: &str) -> Value {
        let (status, value) = self.app(Method::GET, path, None).await;
        assert_eq!(status, StatusCode::OK, "{path}: {value}");
        value
    }

    async fn write(&self, path: &str, body: Value) -> Value {
        let (status, value) = self.app(Method::POST, path, Some(body)).await;
        assert_eq!(status, StatusCode::OK, "{path}: {value}");
        value
    }

    async fn synced(&self) {
        eventually("the first sync", || async {
            self.status("/settlement/healthz").await == Some(StatusCode::OK)
        })
        .await;
    }

    /// Test an account's model in three groups, one after the other.
    async fn test_model(&self, account: i64) {
        let actions = &self.runtime.actions;
        actions.queries.oauth.save_admin_token(ADMIN_KEY).unwrap();
        let row = actions.account(account, None).await.unwrap();
        let request = json!({
            "model_id": "gpt-6-luna",
            "expected_version": account_version(&row),
            "request_id": uuid::Uuid::new_v4().simple().to_string(),
            "sample_count": 3,
            "concurrency": 1,
        });
        let tests = &self.runtime.tests;
        let job = tests.start(account, &request, None).await.unwrap();
        eventually("the model test", || async {
            let job = tests.get(job["id"].as_str().unwrap()).unwrap();
            !job["completed_at"].is_null()
        })
        .await;
    }

    /// Settle an account's cycle from the App and delete the account with it.
    async fn settle_and_delete(&self, account: i64) {
        let cycle = self
            .write(
                "/settlement/cycles",
                json!({"account_id":account,"name":format!("fixture-{account}"),"cost":"100.00","creditor_id":1,"start":START}),
            )
            .await["id"]
            .clone();
        let preview = self
            .write(
                "/settlement/previews",
                json!({"ids":[cycle],"expense_ids":[],"end":END}),
            )
            .await["id"]
            .clone();
        let settled = self
            .write(
                "/settlement/settlements",
                json!({"preview_id":preview,"renewals":[],"delete_cycle_ids":[cycle]}),
            )
            .await;
        assert_eq!(settled["deletions"][0]["account_id"], account);
    }

    /// The newest deletion task of an account once it has left the queue.
    async fn deletion(&self, account: i64) -> Value {
        for _ in 0..400 {
            let list = self.read("/settlement/account-deletions").await;
            let task = list["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|task| task["account_id"] == account)
                .unwrap()
                .clone();
            if task["status"] != "queued" && task["status"] != "running" {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the deletion of {account} was not handled");
    }

    async fn shut_down(self) {
        let _ = self.stop.send(());
        tokio::time::timeout(Duration::from_secs(20), self.task)
            .await
            .expect("bounded shutdown")
            .unwrap()
            .expect("clean shutdown");
    }
}

async fn eventually<F: std::future::Future<Output = bool>>(what: &str, check: impl Fn() -> F) {
    for _ in 0..400 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timed out waiting for {what}");
}

/// Run the real binary with only these variables.
async fn command(env: &BTreeMap<String, String>, arguments: &[&str]) -> Output {
    tokio::time::timeout(
        Duration::from_secs(60),
        tokio::process::Command::new(env!("CARGO_BIN_EXE_sub2ops-server"))
            .env_clear()
            .envs(env)
            .args(arguments)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("bounded command")
    .expect("run the server binary")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[tokio::test]
async fn an_enabled_server_serves_the_web_app_and_the_app_from_one_ledger() {
    let fixture = Fixture::new(Some(SEED)).await;
    let env = fixture.env(Some("1"));
    let server = fixture.serve(&env).await;
    server.synced().await;

    // Web pages keep their own headers; nothing else of settlement is public.
    let index = server.page("/settlement/").await;
    assert_eq!(index.status(), StatusCode::OK);
    assert_eq!(index.headers()[header::CACHE_CONTROL], "no-store");
    assert!(index.headers().contains_key("content-security-policy"));
    assert!(index.headers().get("x-request-id").is_none());
    let asset = server.page("/settlement/assets/index-abc123.js").await;
    assert_eq!(asset.status(), StatusCode::OK);
    assert_eq!(
        asset.headers()[header::CACHE_CONTROL],
        "public, max-age=31536000, immutable"
    );
    assert_eq!(asset.headers()[header::CONTENT_ENCODING], "br");
    assert_eq!(asset.text().await.unwrap(), "fixture-brotli");
    let health: Value = server
        .page("/settlement/healthz")
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(health["revision"], sub2ops_server::BUILD_REVISION);
    for path in ["/metrics", "/settlement/unknown"] {
        assert_eq!(
            server.status(path).await,
            Some(StatusCode::NOT_FOUND),
            "{path}"
        );
    }
    assert_eq!(
        server.status("/settlement/api/v1/me").await,
        Some(StatusCode::UNAUTHORIZED)
    );

    // The web sign-in goes to the Sub2API address Sub2Ops already uses.
    let signed_in = server
        .page(&format!(
            "/settlement/sso/start?token={WEB_TOKEN}&user_id=1"
        ))
        .await;
    assert_eq!(signed_in.status(), StatusCode::SEE_OTHER);
    let cookie = signed_in.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    let me = fixture
        .client
        .get(format!("{}/settlement/api/v1/me", server.url))
        .header(header::COOKIE, cookie.split(';').next().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(me.status(), StatusCode::OK);

    // The credentials are read in this process as soon as the server runs.
    assert_eq!(server.read("/capabilities").await["settlement"], true);
    let mut companion = Value::Null;
    for _ in 0..200 {
        companion =
            server.read("/settlement/operations/status").await["upstream_companion"].clone();
        if !companion["last_success_at"].is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(companion["enabled"], true);
    assert_eq!(companion["accounts"], 2, "{companion}");

    // The App reads and writes the same ledger as the configured administrator.
    let cycle = server
        .write(
            "/settlement/cycles",
            json!({"account_id":8901,"name":"fixture-first","cost":"100.00","creditor_id":1,"start":START}),
        )
        .await;
    let detail = server
        .read(&format!("/settlement/cycles/{}", cycle["id"]))
        .await;
    assert_eq!(detail["cycle"]["account_id"], 8901);
    let audit = server.read("/settlement/audit?limit=10").await;
    let entry = &audit["items"][0];
    assert_eq!(entry["actor_id"], 1);
    assert_eq!(entry["payload"]["via"], "app", "{audit}");
    let export = server.read("/settlement/audit-export").await;
    assert_eq!(export["file_name"], "settlement-audit.csv");
    assert!(export["content"]
        .as_str()
        .unwrap()
        .contains("fixture-admin"));
    // Opening the cycle started another discovery round.
    eventually("discovery of the account with a cycle", || async {
        let status = server.read("/settlement/operations/status").await;
        status["upstream_sources"][0]["discovery_error"] == "invalid_base_url"
    })
    .await;

    // Failed requests reach the ledger without anybody asking for a preview.
    let ledger = Store::open(&fixture.ledger_directory().join("settlement.sqlite3"))
        .await
        .unwrap();
    eventually("the failed requests", || async {
        let mut db = ledger.read().await.unwrap();
        let copied = "SELECT user_id FROM upstream_attempts WHERE account_id=8901 AND request_id='fixture-failed-1'";
        store::optional(&mut db, copied, &[]).await.unwrap() == Some(json!({"user_id": 2}))
    })
    .await;
    ledger.close().await;

    // The administrator is checked in the source database on every call.
    sqlx::query("UPDATE users SET role='user' WHERE id=1")
        .execute(&fixture.pool)
        .await
        .unwrap();
    let (status, refused) = server.app(Method::GET, "/settlement/overview", None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        refused["detail"],
        "App 操作身份不可用：用户 #1 不是管理员，请检查 SETTLEMENT_APP_ADMIN_ID"
    );
    sqlx::query("UPDATE users SET role='admin' WHERE id=1")
        .execute(&fixture.pool)
        .await
        .unwrap();
    server.read("/settlement/overview").await;

    // The ledger belongs to this server until it has shut down.
    let ledger = fixture.ledger_directory();
    assert!(LedgerLock::acquire(&ledger).is_err());
    let busy = command(&env, &["settlement", "migrate"]).await;
    assert_eq!(busy.status.code(), Some(1));
    assert!(stderr(&busy).contains("账本正在使用"));
    server.shut_down().await;
    drop(LedgerLock::acquire(&ledger).expect("ledger released"));

    let again = fixture.serve(&env).await;
    again.synced().await;
    assert_eq!(
        again
            .read(&format!("/settlement/cycles/{}", cycle["id"]))
            .await["cycle"]["account_id"],
        8901
    );
    again.shut_down().await;
    fixture.close().await;
}

#[tokio::test]
async fn model_tests_are_kept_for_settlement_by_the_id_the_provider_gave_them() {
    let fixture = Fixture::new(Some(SEED)).await;
    sqlx::query("UPDATE accounts SET credentials=credentials||jsonb_build_object('base_url',$1::text) WHERE id=8901")
        .bind(&fixture.sub2api_url)
        .execute(&fixture.pool)
        .await
        .unwrap();
    let kept = |server: &Server| -> Vec<(i64, String)> {
        let requests = server.runtime.tests.take_own_requests();
        let id = |r: settlement::OwnRequest| (r.account_id, r.upstream_request_id);
        requests.into_iter().map(id).collect()
    };

    let server = fixture.serve(&fixture.env(Some("1"))).await;
    server.synced().await;
    server.test_model(8901).await;
    assert_eq!(
        kept(&server),
        [
            (8901, "fixture-oneapi-1".into()),
            (8901, "fixture-plain-2".into()),
            (8901, "fixture-plain-3".into())
        ]
    );
    assert_eq!(kept(&server), [], "they are handed over once");
    server.shut_down().await;

    // Nobody would ever take them without settlement.
    let server = fixture.serve(&fixture.base_env()).await;
    server.test_model(8901).await;
    assert!(*fixture.sub2api.refused.lock().unwrap() > 3);
    assert_eq!(kept(&server), []);
    server.shut_down().await;
    fixture.close().await;
}

#[tokio::test]
async fn app_deletions_use_the_server_side_account_deletion() {
    let fixture = Fixture::new(Some(SEED)).await;
    let server = fixture.serve(&fixture.env(Some("1"))).await;
    server.synced().await;

    server.settle_and_delete(8901).await;
    let done = server.deletion(8901).await;
    assert_eq!(done["status"], "done", "{done}");
    let log = fs::read_to_string(fixture.dir.path().join("audit.jsonl")).unwrap();
    assert!(log.contains("desktop_delete_account"));

    // Sub2API refused: the account stays and the task says so.
    *fixture.sub2api.refuse.lock().unwrap() = Some(StatusCode::FORBIDDEN);
    server.settle_and_delete(8902).await;
    let failed = server.deletion(8902).await;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["error"], "管理员密钥已失效，请重新连接后重试删除");

    // A server error leaves the outcome open for a later check.
    *fixture.sub2api.refuse.lock().unwrap() = Some(StatusCode::BAD_GATEWAY);
    let retry = format!("/settlement/account-deletions/{}/retry", failed["id"]);
    server
        .write(&retry, json!({"version": failed["version"]}))
        .await;
    let open = server.deletion(8902).await;
    assert_eq!(open["status"], "verify");
    assert_eq!(open["error"], "删除结果待核验，请勿重复结算");
    assert_eq!(
        *fixture.sub2api.deletions.lock().unwrap(),
        [(8901, true), (8902, true), (8902, true)]
    );

    server.shut_down().await;
    fixture.close().await;
}

#[tokio::test]
async fn without_its_settings_settlement_does_not_exist() {
    let fixture = Fixture::new(None).await;
    // The shared schema lacks what settlement needs: nothing may look at it.
    let server = fixture.serve(&fixture.base_env()).await;
    for path in [
        "/settlement/",
        "/settlement/healthz",
        "/settlement/api/v1/me",
        "/settlement/assets/index-abc123.js",
    ] {
        assert_eq!(
            server.status(path).await,
            Some(StatusCode::NOT_FOUND),
            "{path}"
        );
    }
    assert_eq!(server.read("/capabilities").await["settlement"], false);
    let (status, reply) = server.app(Method::GET, "/settlement/overview", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reply["detail"]["code"], "settlement_disabled");
    server.shut_down().await;
    assert!(!fixture.ledger_directory().exists());
    fixture.close().await;
}

#[tokio::test]
async fn without_an_app_administrator_only_the_web_app_runs() {
    let fixture = Fixture::new(Some(SEED)).await;
    let server = fixture.serve(&fixture.env(None)).await;
    server.synced().await;
    assert_eq!(server.status("/settlement/").await, Some(StatusCode::OK));
    assert_eq!(server.read("/capabilities").await["settlement"], false);
    let (status, reply) = server.app(Method::GET, "/settlement/overview", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reply["detail"]["code"], "settlement_disabled");
    server.shut_down().await;
    fixture.close().await;
}

#[tokio::test]
async fn a_misconfigured_settlement_refuses_to_start_without_naming_the_connection() {
    // Without the extra seed the source database does not fit settlement.
    let fixture = Fixture::new(None).await;
    let env = fixture.env(None);
    let without = |key: &str| {
        let mut env = env.clone();
        env.remove(key);
        env
    };
    let with = |key: &str, value: &str| {
        let mut env = env.clone();
        env.insert(key.into(), value.into());
        env
    };
    let private = [
        fixture.database.database_name.clone(),
        fixture.dir.path().display().to_string(),
        "127.0.0.1".to_owned(),
    ];
    for (env, diagnostic) in [
        (
            without("PUBLIC_ORIGIN"),
            "resource=settlement error_code=incomplete_config missing=PUBLIC_ORIGIN",
        ),
        (
            with("SOURCE_DATABASE_URL", " "),
            "resource=settlement error_code=incomplete_config missing=SOURCE_DATABASE_URL",
        ),
        (
            with("SETTLEMENT_APP_ADMIN_ID", "admin"),
            "resource=settlement_app_admin_id error_code=invalid_format",
        ),
        (
            env.clone(),
            "resource=settlement error_code=start_failed status=503 reason=源数据库字段缺失或类型不兼容：users.role",
        ),
    ] {
        let output = command(&env, &["serve"]).await;
        assert_eq!(output.status.code(), Some(1), "{diagnostic}");
        let printed = stderr(&output);
        assert!(
            printed.contains(&format!("startup_diagnostic {diagnostic}")),
            "{printed}"
        );
        for text in &private {
            assert!(!printed.contains(text), "{printed}");
        }
    }
    fixture.close().await;
}

#[tokio::test]
async fn settlement_settings_follow_the_server() {
    let fixture = Fixture::new(None).await;
    let mut env = fixture.env(Some(" 7 "));
    // Decided by the server: neither a second listener nor another directory.
    for (key, value) in [
        ("DATA_DIR", "/nonexistent/ledger"),
        ("SETTLEMENT_BIND", "not an address"),
        ("APP_REVISION", "fixture-revision"),
        ("SETTLEMENT_READ_ONLY", "true"),
    ] {
        env.insert(key.into(), value.into());
    }
    let parse = |env: &BTreeMap<String, String>| {
        Settings::from_env(env)
            .expect("valid settings")
            .settlement
            .expect("enabled")
    };
    let settings = parse(&env);
    assert_eq!(settings.app_admin_id, Some(7));
    assert_eq!(settings.config.data_dir, fixture.ledger_directory());
    assert_eq!(settings.config.revision, sub2ops_server::BUILD_REVISION);
    assert_eq!(settings.config.origin, ORIGIN);
    assert!(settings.config.read_only && !settings.config.external_writes);
    assert_eq!(settings.config.verify_url, fixture.sub2api_url);

    // The address saved in Sub2Ops, then its verification address, then ours.
    let saved = |value: Value| {
        fs::write(
            fixture.dir.path().join("sub2api-config.json"),
            serde_json::to_vec(&value).unwrap(),
        )
        .unwrap();
    };
    saved(json!({"base_url": "https://saved.example.invalid"}));
    assert_eq!(
        parse(&env).config.verify_url,
        "https://saved.example.invalid"
    );
    saved(
        json!({"base_url": "https://saved.example.invalid", "verify_base_url": "http://sub2api:8080"}),
    );
    assert_eq!(parse(&env).config.verify_url, "http://sub2api:8080");
    env.insert(
        "SUB2API_VERIFY_URL".into(),
        "http://verify.example.invalid/".into(),
    );
    assert_eq!(
        parse(&env).config.verify_url,
        "http://verify.example.invalid"
    );
    fixture.close().await;
}

#[tokio::test]
async fn ledger_commands_need_no_database_settings() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("usage-query-state.json");
    let env: BTreeMap<String, String> = [(
        "USAGE_QUERY_STATE_PATH".to_owned(),
        state.display().to_string(),
    )]
    .into();
    let run = |arguments: Vec<String>| {
        let env = env.clone();
        async move {
            let arguments = arguments.iter().map(String::as_str).collect::<Vec<_>>();
            command(&env, &arguments).await
        }
    };
    let ledger = |path: &Path| path.join("settlement/settlement.sqlite3");
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();

    let migrated = run(words("settlement migrate")).await;
    assert!(migrated.status.success(), "{}", stderr(&migrated));
    assert!(ledger(dir.path()).exists());
    let check = run(words("settlement migrate --check")).await;
    let check: Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(check["schema_version"], check["target_version"]);
    assert_eq!(check["pending"], json!([]));
    let copy = dir.path().join("copy.sqlite3");
    let backup = run(words(&format!(
        "settlement backup --output {}",
        copy.display()
    )))
    .await;
    assert!(backup.status.success(), "{}", stderr(&backup));
    assert!(copy.exists());

    let unknown = run(words("settlement serve")).await;
    assert_eq!(unknown.status.code(), Some(1));
    assert!(stderr(&unknown).contains("命令无效"));
    let help = run(words("--help")).await;
    let help = String::from_utf8_lossy(&help.stdout).into_owned();
    for command in ["backup", "migrate", "rotate-session-key", "upstream-import"] {
        assert!(help.contains(&format!("sub2ops-server settlement {command}")));
    }
}
