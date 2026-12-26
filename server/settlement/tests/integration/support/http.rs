use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, header},
    routing::get,
};
use reqwest::{Client, Method, Response};
use serde_json::{Value, json};
use settlement::{
    Embedded,
    config::Config,
    http::App,
    json::hash,
    store::{all, optional},
};
use tempfile::TempDir;
use tokio::{net::TcpListener, task::JoinHandle};

use super::{host::FakeHost, legacy};

pub struct Session {
    pub cookie: String,
    pub csrf: String,
    pub user_id: i64,
}

pub struct HttpHarness {
    pub _temporary: TempDir,
    pub fixture_path: PathBuf,
    pub app: App,
    pub address: SocketAddr,
    pub base: String,
    pub client: Client,
    auth_task: Option<JoinHandle<()>>,
    api_task: Option<JoinHandle<()>>,
}

impl HttpHarness {
    pub async fn new() -> Self {
        Self::with_source(legacy::fixture_data()).await
    }

    pub async fn with_source(source: Value) -> Self {
        Self::with_config(source, true, |_| {}).await
    }

    pub async fn with_config(
        source: Value,
        sync_initial: bool,
        configure: impl FnOnce(&mut Config),
    ) -> Self {
        Self::with_upstream_router(
            source,
            sync_initial,
            Router::new().route("/api/v1/auth/me", get(default_fake_auth)),
            configure,
        )
        .await
    }

    pub async fn with_upstream_router(
        source: Value,
        sync_initial: bool,
        upstream: Router,
        configure: impl FnOnce(&mut Config),
    ) -> Self {
        let (temporary, config, auth_task) = Self::prepare(source, upstream, configure).await;
        let app = App::new(config).await.expect("isolated app");
        if sync_initial {
            app.service.sync(true).await.expect("initial fixture sync");
        }
        let router = app.router();
        Self::serve(temporary, app, router, auth_task).await
    }

    /// The service as a host runs it, reachable at the same routes.
    pub async fn embedded(
        source: Value,
        upstream: Router,
        host: Arc<FakeHost>,
        configure: impl FnOnce(&mut Config),
    ) -> (Self, Embedded) {
        let (temporary, config, auth_task) = Self::prepare(source, upstream, configure).await;
        let service = settlement::start(config, Some(host))
            .await
            .expect("embedded service");
        let harness =
            Self::serve(temporary, service.app.clone(), service.router(), auth_task).await;
        (harness, service)
    }

    async fn prepare(
        source: Value,
        upstream: Router,
        configure: impl FnOnce(&mut Config),
    ) -> (TempDir, Config, JoinHandle<()>) {
        let temporary = TempDir::new().expect("isolated test directory");
        let fixture_path = temporary.path().join("source.json");
        std::fs::write(&fixture_path, serde_json::to_vec(&source).unwrap())
            .expect("write synthetic source fixture");

        let auth_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let auth_address = auth_listener.local_addr().unwrap();
        let auth_task = tokio::spawn(async move {
            axum::serve(auth_listener, upstream).await.unwrap();
        });

        let mut config = default_config(temporary.path(), fixture_path);
        config.verify_url = format!("http://{auth_address}");
        configure(&mut config);
        (temporary, config, auth_task)
    }

    async fn serve(
        temporary: TempDir,
        app: App,
        router: Router,
        auth_task: JoinHandle<()>,
    ) -> Self {
        let api_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = api_listener.local_addr().unwrap();
        let router = router.into_make_service_with_connect_info::<SocketAddr>();
        let api_task = tokio::spawn(async move {
            axum::serve(api_listener, router).await.unwrap();
        });
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();

        Self {
            fixture_path: temporary.path().join("source.json"),
            _temporary: temporary,
            app,
            address,
            base: format!("http://{address}/settlement/api/v1"),
            client,
            auth_task: Some(auth_task),
            api_task: Some(api_task),
        }
    }

    pub async fn login(&self, token: &str, user_id: i64) -> Session {
        let response = self
            .client
            .get(format!(
                "http://{}/settlement/sso/start?token={token}&user_id={user_id}",
                self.address
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let cookie = response
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let raw = cookie.split_once('=').unwrap().1;
        let mut db = self.app.service.store.read().await.unwrap();
        let row = optional(
            &mut db,
            "SELECT csrf FROM sessions WHERE id=?",
            &[json!(hash(raw.as_bytes()))],
        )
        .await
        .unwrap()
        .expect("SSO session was saved");
        db.commit().await.unwrap();
        Session {
            cookie,
            csrf: row["csrf"].as_str().unwrap().to_owned(),
            user_id,
        }
    }

    pub fn api_url(&self, path: &str) -> String {
        if path.starts_with('/') {
            format!("{}{path}", self.base)
        } else {
            format!("{}/{path}", self.base)
        }
    }

    pub async fn get(&self, session: &Session, path: &str) -> (StatusCode, Value) {
        self.request(Method::GET, session, path, None, None).await
    }

    pub async fn post(
        &self,
        session: &Session,
        path: &str,
        body: &Value,
        key: &str,
    ) -> (StatusCode, Value) {
        self.request(Method::POST, session, path, Some(body), Some(key))
            .await
    }

    pub async fn patch(
        &self,
        session: &Session,
        path: &str,
        body: &Value,
        key: &str,
    ) -> (StatusCode, Value) {
        self.request(Method::PATCH, session, path, Some(body), Some(key))
            .await
    }

    pub async fn request(
        &self,
        method: Method,
        session: &Session,
        path: &str,
        body: Option<&Value>,
        key: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut request = self
            .client
            .request(method, self.api_url(path))
            .header(header::COOKIE, &session.cookie)
            .header(header::ORIGIN, &self.app.config.origin)
            .header("X-Settlement-User", session.user_id.to_string());
        if let Some(key) = key {
            request = request
                .header("X-CSRF-Token", &session.csrf)
                .header("Idempotency-Key", key)
                .json(body.expect("write requests include a JSON body"));
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let bytes = response.bytes().await.unwrap();
        let value = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
        (status, value)
    }

    pub async fn raw_get(&self, session: Option<&Session>, path: &str) -> Response {
        let mut request = self.client.get(self.api_url(path));
        if let Some(session) = session {
            request = request
                .header(header::COOKIE, &session.cookie)
                .header("X-Settlement-User", session.user_id.to_string());
        }
        request.send().await.unwrap()
    }

    pub async fn raw_post(
        &self,
        session: &Session,
        path: &str,
        body: &Value,
        key: &str,
    ) -> Response {
        self.client
            .request(Method::POST, self.api_url(path))
            .header(header::COOKIE, &session.cookie)
            .header(header::ORIGIN, &self.app.config.origin)
            .header("X-Settlement-User", session.user_id.to_string())
            .header("X-CSRF-Token", &session.csrf)
            .header("Idempotency-Key", key)
            .json(body)
            .send()
            .await
            .unwrap()
    }

    pub async fn unauthenticated(&self, method: Method, path: &str) -> StatusCode {
        self.client
            .request(method, self.api_url(path))
            .send()
            .await
            .expect("route request")
            .status()
    }

    pub async fn rows(&self, table: &str) -> Vec<Value> {
        assert!(
            [
                "accounts",
                "audit",
                "bill_imports",
                "bill_previews",
                "cycles",
                "settlements",
                "orders",
                "netting_payments",
                "account_deletions",
                "rust_deletion_scopes",
                "rust_payment_notes",
                "requests",
                "vendors",
                "vendor_periods",
                "profiles",
            ]
            .contains(&table),
            "unexpected test table {table}"
        );
        let mut db = self.app.service.store.read().await.unwrap();
        let rows = all(
            &mut db,
            &format!("SELECT * FROM {table} ORDER BY rowid"),
            &[],
        )
        .await
        .unwrap();
        db.commit().await.unwrap();
        rows
    }

    pub fn write_source(&self, source: &Value) {
        std::fs::write(&self.fixture_path, serde_json::to_vec(source).unwrap())
            .expect("write synthetic source fixture");
    }

    pub async fn restart_ledger(&mut self) -> App {
        if let Some(task) = self.api_task.take() {
            task.abort();
            let _ = task.await;
        }
        if let Some(task) = self.auth_task.take() {
            task.abort();
            let _ = task.await;
        }
        let directory = self._temporary.path().to_owned();
        self.app.service.source.close().await;
        self.app.service.store.close().await;
        App::new(default_config(&directory, self.fixture_path.clone()))
            .await
            .expect("reopen isolated ledger")
    }

    pub async fn close(mut self) {
        if let Some(task) = self.api_task.take() {
            task.abort();
            let _ = task.await;
        }
        if let Some(task) = self.auth_task.take() {
            task.abort();
            let _ = task.await;
        }
        self.app.service.source.close().await;
        self.app.service.store.close().await;
    }
}

impl Drop for HttpHarness {
    fn drop(&mut self) {
        if let Some(task) = &self.api_task {
            task.abort();
        }
        if let Some(task) = &self.auth_task {
            task.abort();
        }
    }
}

fn default_config(directory: &Path, fixture: PathBuf) -> Config {
    Config {
        data_dir: directory.join("data"),
        source_url: String::new(),
        fixture: Some(fixture),
        origin: "https://example.invalid".to_owned(),
        verify_url: "http://127.0.0.1:1".to_owned(),
        bind: "127.0.0.1:0".parse().unwrap(),
        background: false,
        read_only: false,
        external_writes: false,
        test: true,
        revision: "http-harness-test".to_owned(),
        assets: directory.join("assets"),
    }
}

pub async fn default_fake_auth(headers: HeaderMap) -> (StatusCode, Json<Value>) {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    let (id, username, role) = match token {
        "Bearer fixture-admin-token" => (1, "Fixture Admin", "admin"),
        "Bearer fixture-creditor-token" => (2, "Fixture Creditor", "user"),
        "Bearer fixture-payer-token" | "Bearer fixture-user-token" => (3, "Fixture Payer", "user"),
        "Bearer fixture-other-token" => (4, "Fixture Other", "user"),
        "Bearer fixture-stranger-token" => (5, "Fixture Stranger", "user"),
        "Bearer fixture-other-admin-token" => (6, "Fixture Other Admin", "admin"),
        "Bearer ops-user-token" => (7, "Fixture User", "user"),
        "Bearer ops-admin-token" => (9, "Fixture Admin", "admin"),
        _ => return (StatusCode::UNAUTHORIZED, Json(json!({"code": 1}))),
    };
    (
        StatusCode::OK,
        Json(json!({
            "code": 0,
            "data": {"id": id, "username": username, "role": role, "status": "active"}
        })),
    )
}
