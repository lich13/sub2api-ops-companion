//! Settlement administration over the desktop API: every `/settlement` route
//! is forwarded as one call to the injected handler, and without a handler
//! the routes report that settlement is disabled.
#[path = "common/harness.rs"]
mod test_harness;

use axum::{routing::any, Json, Router};
use futures_util::future::BoxFuture;
use reqwest::{header, Method, StatusCode};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use sub2ops_server::{
    runtime::Runtime,
    settlement_admin::{Admin, AdminCall, AdminReply},
};
use tokio::task::JoinHandle;

const ADMIN_KEY: &str = "fixture-admin-key-settlement";
const API: &str = "/api/desktop/v1";
const PREVIEW: &str = "0123456789abcdef0123456789abcdef";
const CSV: &str = "\u{feff}记录编号,时间（UTC）\r\n1,2026-01-01T00:00:00Z\r\n";

#[derive(Clone, Debug, PartialEq)]
struct Forwarded {
    method: String,
    path: String,
    query: Option<String>,
    idempotency_key: Option<String>,
    body: Option<Value>,
}

/// Records each call, then answers by settlement path.
#[derive(Default)]
struct FakeSettlement {
    calls: Mutex<Vec<Forwarded>>,
}

impl FakeSettlement {
    fn take(&self) -> Vec<Forwarded> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
}

fn overview() -> Value {
    // Key order, nested nulls, large and fractional numbers must all survive.
    json!({
        "zeta": [{"id": 12, "cost_fen": "1200", "note": null}],
        "alpha": {"amount": 9007199254740993_i64, "rate": 0.1, "名称": "结算"},
        "version": "1.2.3",
    })
}

impl Admin for FakeSettlement {
    fn call(&self, call: AdminCall) -> BoxFuture<'_, AdminReply> {
        Box::pin(async move {
            let file = |file_name: &str, content: &[u8]| AdminReply::File {
                file_name: file_name.to_owned(),
                content: content.to_vec(),
            };
            let failed = |status: u16, body: Value| AdminReply::Json { status, body };
            let reply = match (call.method.as_str(), call.path.as_str()) {
                (_, "overview") => AdminReply::Json {
                    status: 200,
                    body: overview(),
                },
                ("POST", "expenses") => AdminReply::Json {
                    status: 201,
                    body: json!({"id": 9, "version": 1}),
                },
                (_, "audit.csv") => file("settlement-audit.csv", CSV.as_bytes()),
                (_, path) if path.starts_with("vendor-periods/") && path.ends_with(".csv") => {
                    file("settlement-unmatched.csv", &[0xff, 0xfe, b'a'])
                }
                (_, path) if path.ends_with("/unmatched.csv") => {
                    file("settlement-unmatched.csv", CSV.as_bytes())
                }
                ("POST", "settlements") => {
                    failed(409, json!({"detail": "周期已修改或已出单，请重新匹配"}))
                }
                ("POST", "previews") => failed(422, json!({"detail": "缺少必填字段：cycles"})),
                ("POST", "cycles") => failed(
                    429,
                    json!({"detail": {"code": "rate_limited", "message": "操作过于频繁"}}),
                ),
                ("POST", "netting/payments") => {
                    failed(403, json!({"detail": "仅净付款人可确认转账"}))
                }
                ("GET", "history") => failed(503, json!({"detail": "操作未完成，请刷新后重试"})),
                ("GET", "catalog") => failed(500, json!({"unexpected": true})),
                _ => AdminReply::Json {
                    status: 200,
                    body: json!({"path": call.path}),
                },
            };
            self.calls.lock().unwrap().push(Forwarded {
                method: call.method,
                path: call.path,
                query: call.query,
                idempotency_key: call.idempotency_key,
                body: call.body,
            });
            reply
        })
    }
}

struct Service {
    url: String,
    runtime: Arc<Runtime>,
    server: JoinHandle<()>,
    upstream: JoinHandle<()>,
    dir: tempfile::TempDir,
    database: test_harness::IsolatedDatabase,
    client: reqwest::Client,
}

struct Reply {
    status: StatusCode,
    headers: header::HeaderMap,
    text: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).expect("JSON reply")
    }
}

impl Service {
    /// A runtime on its own fixture database, behind a loopback Sub2API that
    /// accepts the administrator key.
    async fn start() -> Self {
        let database = test_harness::IsolatedDatabase::new("settlement_admin", None, None).await;
        let dir = tempfile::tempdir().expect("owned settlement admin state directory");
        let (upstream_url, upstream) = test_harness::spawn_loopback(
            Router::new().fallback(any(|| async { Json(json!({"code": 0, "data": []})) })),
        )
        .await;
        let settings = test_harness::verified_runtime_settings(
            dir.path(),
            database.runtime_url("settlement_admin_runtime"),
            &upstream_url,
        );
        let runtime = Runtime::new(settings.as_ref().clone())
            .await
            .expect("runtime on fixture schema");
        let (url, server) =
            test_harness::spawn_loopback(sub2ops_server::api::router(runtime.clone())).await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        Self {
            url,
            runtime,
            server,
            upstream,
            dir,
            database,
            client,
        }
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{API}{path}", self.url))
            .header("x-api-key", ADMIN_KEY)
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Reply {
        let response = request.send().await.expect("loopback request");
        let status = response.status();
        let headers = response.headers().clone();
        let text = response.text().await.unwrap();
        Reply {
            status,
            headers,
            text,
        }
    }

    async fn get(&self, path: &str) -> Reply {
        self.send(self.request(Method::GET, path)).await
    }

    async fn write(&self, method: Method, path: &str, body: &Value) -> Reply {
        self.send(self.request(method, path).json(body)).await
    }

    async fn close(mut self) {
        for task in [self.server, self.upstream] {
            task.abort();
            let _ = task.await;
        }
        self.runtime.close().await;
        drop(self.runtime);
        self.database.close(true).await;
        drop(self.dir);
    }
}

fn disabled() -> Value {
    json!({"detail": {"code": "settlement_disabled", "message": "结算中心未启用"}})
}

#[tokio::test]
async fn without_a_handler_settlement_is_disabled_and_everything_else_is_unchanged() {
    let service = Service::start().await;

    let capabilities = service.get("/capabilities").await;
    assert_eq!(capabilities.status, StatusCode::OK);
    let capabilities = capabilities.json();
    assert_eq!(capabilities["settlement"], false);
    assert_eq!(capabilities["key_quota_fast_read"], true);
    assert_eq!(capabilities["operation_long_poll"], true);

    for path in [
        "/settlement/overview?scope=all".to_owned(),
        "/settlement/audit-export".to_owned(),
        format!("/settlement/cycles/12/bill-previews/{PREVIEW}/unmatched-export"),
    ] {
        let reply = service.get(&path).await;
        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(reply.json(), disabled(), "{path}");
        assert_eq!(reply.headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(reply.headers["x-request-id"].len(), 32);
    }
    for (method, path) in [
        (Method::POST, "/settlement/previews"),
        (Method::PATCH, "/settlement/cycles/12"),
        (Method::PUT, "/settlement/accounts/7/free"),
    ] {
        let reply = service.write(method.clone(), path, &json!({})).await;
        assert_eq!(
            reply.status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{method} {path}"
        );
        assert_eq!(reply.json(), disabled(), "{method} {path}");
    }

    // Authentication, the route table and body shape are checked as for any route.
    let unauthenticated = service
        .send(
            service
                .client
                .get(format!("{}{API}/settlement/overview", service.url)),
        )
        .await;
    assert_eq!(unauthenticated.status, StatusCode::UNAUTHORIZED);
    for path in [
        "/settlement/inbox",
        "/settlement/audit.csv",
        "/settlement/unknown",
    ] {
        assert_eq!(
            service.get(path).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let refused = service
        .write(Method::POST, "/settlement/cycles/12", &json!({}))
        .await;
    assert_eq!(refused.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(refused.headers[header::ALLOW], "GET, PATCH");
    let array = service
        .write(Method::POST, "/settlement/previews", &json!([]))
        .await;
    assert_eq!(array.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(array.json()["detail"]["code"], "invalid_request");

    service.close().await;
}

/// Every declared route with the settlement API path it stands for.
fn routes() -> Vec<(Method, String, String)> {
    let unmatched = format!("bill-previews/{PREVIEW}/unmatched");
    let same = |method: Method, path: &str| (method, path.to_owned(), path.to_owned());
    vec![
        same(Method::GET, "me"),
        same(Method::GET, "bootstrap"),
        same(Method::GET, "overview"),
        same(Method::GET, "catalog"),
        same(Method::GET, "history"),
        same(Method::GET, "audit"),
        (Method::GET, "audit-export".into(), "audit.csv".into()),
        same(Method::GET, "operations/status"),
        same(Method::GET, "accounts/state"),
        same(Method::PUT, "accounts/7/free"),
        same(Method::POST, "accounts/7/upgrade-paid"),
        same(Method::GET, "account-deletions"),
        same(Method::POST, "account-deletions/3/retry"),
        same(Method::POST, "account-deletions/3/cancel"),
        same(Method::GET, "vendors"),
        same(Method::POST, "vendors"),
        same(Method::POST, "vendors/2/members"),
        same(Method::POST, "vendors/2/renew"),
        same(Method::POST, "vendors/2/archive"),
        same(Method::PATCH, "vendor-periods/5"),
        same(Method::POST, "vendor-periods/5/start-confirm"),
        same(Method::POST, "vendor-periods/5/bill-previews"),
        same(Method::POST, "vendor-periods/5/bill-confirm"),
        same(Method::POST, "vendor-periods/5/void"),
        (
            Method::GET,
            format!("vendor-periods/5/{unmatched}-export"),
            format!("vendor-periods/5/{unmatched}.csv"),
        ),
        same(Method::POST, "cycles"),
        same(Method::GET, "cycles/12"),
        same(Method::PATCH, "cycles/12"),
        same(Method::GET, "cycles/12/start-candidate"),
        same(Method::POST, "cycles/12/start-confirm"),
        same(Method::POST, "cycles/12/bill-previews"),
        same(Method::POST, "cycles/12/bill-confirm"),
        (
            Method::GET,
            format!("cycles/12/{unmatched}-export"),
            format!("cycles/12/{unmatched}.csv"),
        ),
        same(Method::POST, "previews"),
        same(Method::GET, "expenses"),
        same(Method::POST, "expenses"),
        same(Method::GET, "expenses/9"),
        same(Method::PATCH, "expenses/9"),
        same(Method::POST, "settlements"),
        same(Method::POST, "settlements/4/void"),
        same(Method::GET, "netting/balances"),
        same(Method::GET, "netting/balances/1/2"),
        same(Method::GET, "netting/payments"),
        same(Method::POST, "netting/payments"),
        same(Method::GET, "netting/payments/6"),
        same(Method::GET, "orders"),
        same(Method::GET, "orders/8"),
        same(Method::POST, "orders/8/actions"),
    ]
}

#[tokio::test]
async fn an_injected_handler_receives_every_route_and_its_replies_reach_the_client() {
    let service = Service::start().await;
    let settlement = Arc::new(FakeSettlement::default());
    assert!(service
        .runtime
        .settlement_admin
        .set(settlement.clone())
        .is_ok());
    assert_eq!(
        service.get("/capabilities").await.json()["settlement"],
        true
    );

    // Method and settlement path of every route, with the CSV names restored.
    let routes = routes();
    assert_eq!(routes.len(), 48);
    for (method, path, forwarded) in &routes {
        let request = service.request(method.clone(), &format!("/settlement/{path}"));
        let request = if method == Method::GET {
            request
        } else {
            request.json(&json!({"version": 3}))
        };
        service.send(request).await;
        assert_eq!(
            settlement.take(),
            [Forwarded {
                method: method.to_string(),
                path: forwarded.clone(),
                query: None,
                idempotency_key: None,
                body: (method != Method::GET).then(|| json!({"version": 3})),
            }],
            "{method} {path}"
        );
    }

    // The query string is forwarded as sent, and a JSON reply is returned as is.
    let query = "scope=all&view=full&name=%E7%BB%93%E7%AE%97&scope=mine";
    let read = service
        .send(
            service
                .request(Method::GET, &format!("/settlement/overview?{query}"))
                .header("Idempotency-Key", "fixture-read-key"),
        )
        .await;
    assert_eq!(read.status, StatusCode::OK);
    assert_eq!(read.headers[header::CONTENT_TYPE], "application/json");
    assert_eq!(read.text, serde_json::to_string(&overview()).unwrap());
    let forwarded = settlement.take();
    assert_eq!(forwarded[0].query.as_deref(), Some(query));
    assert_eq!(
        forwarded[0].idempotency_key.as_deref(),
        Some("fixture-read-key")
    );
    assert_eq!(forwarded[0].body, None);

    // A write carries its idempotency key and body; the reply keeps its status.
    let expense = json!({"name": "固定费用", "amount": "12.50", "members": [1, 2], "note": null});
    let created = service
        .send(
            service
                .request(Method::POST, "/settlement/expenses")
                .header("Idempotency-Key", "0f0e0d0c-fixture-key")
                .json(&expense),
        )
        .await;
    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(created.json(), json!({"id": 9, "version": 1}));
    assert_eq!(
        settlement.take(),
        [Forwarded {
            method: "POST".into(),
            path: "expenses".into(),
            query: None,
            idempotency_key: Some("0f0e0d0c-fixture-key".into()),
            body: Some(expense),
        }]
    );
    // Like settlement's own API, an empty body is an empty object.
    let empty = service
        .send(service.request(Method::POST, "/settlement/vendors/2/archive"))
        .await;
    assert_eq!(empty.status, StatusCode::OK);
    assert_eq!(settlement.take()[0].body, Some(json!({})));

    // Only the two bill imports accept more than the ordinary 2 MiB.
    let bill = json!({"version": 3, "file_name": "bill.csv", "csv": "x".repeat(3 * 1024 * 1024)});
    for path in [
        "/settlement/cycles/12/bill-previews",
        "/settlement/vendor-periods/5/bill-previews",
    ] {
        let imported = service.write(Method::POST, path, &bill).await;
        assert_eq!(imported.status, StatusCode::OK, "{path}");
        assert_eq!(settlement.take()[0].body.as_ref(), Some(&bill), "{path}");
    }
    let oversized = service
        .write(Method::POST, "/settlement/previews", &bill)
        .await;
    assert_eq!(oversized.status, StatusCode::UNPROCESSABLE_ENTITY);

    // CSV downloads arrive as a named JSON text file.
    for path in [
        "/settlement/audit-export?from=2026-01-01T00%3A00%3A00Z".to_owned(),
        format!("/settlement/cycles/12/bill-previews/{PREVIEW}/unmatched-export"),
    ] {
        let file = service.get(&path).await;
        assert_eq!(file.status, StatusCode::OK, "{path}");
        assert_eq!(file.headers[header::CONTENT_TYPE], "application/json");
        let name = if path.contains("audit") {
            "settlement-audit.csv"
        } else {
            "settlement-unmatched.csv"
        };
        assert_eq!(file.json(), json!({"file_name": name, "content": CSV}));
    }
    assert_eq!(
        settlement.take()[0].query.as_deref(),
        Some("from=2026-01-01T00%3A00%3A00Z")
    );
    let binary = service
        .get(&format!(
            "/settlement/vendor-periods/5/bill-previews/{PREVIEW}/unmatched-export"
        ))
        .await;
    assert_eq!(binary.status, StatusCode::BAD_GATEWAY);
    assert_eq!(binary.json()["detail"], "结算中心导出的文件不是 UTF-8 文本");
    settlement.take();

    // Settlement errors keep their status and detail in the desktop error envelope.
    for (method, path, status, detail) in [
        (
            Method::POST,
            "/settlement/settlements",
            409,
            json!("周期已修改或已出单，请重新匹配"),
        ),
        (
            Method::POST,
            "/settlement/previews",
            422,
            json!("缺少必填字段：cycles"),
        ),
        (
            Method::POST,
            "/settlement/cycles",
            429,
            json!({"code": "rate_limited", "message": "操作过于频繁"}),
        ),
        (
            Method::POST,
            "/settlement/netting/payments",
            403,
            json!("仅净付款人可确认转账"),
        ),
        (
            Method::GET,
            "/settlement/history",
            503,
            json!("操作未完成，请刷新后重试"),
        ),
        (
            Method::GET,
            "/settlement/catalog",
            500,
            json!("结算中心未能完成请求"),
        ),
    ] {
        let request = service.request(method.clone(), path);
        let request = if method == Method::GET {
            request
        } else {
            request.json(&json!({}))
        };
        let failed = service.send(request).await;
        assert_eq!(failed.status.as_u16(), status, "{method} {path}");
        assert_eq!(failed.json(), json!({"detail": detail}), "{method} {path}");
        assert_eq!(failed.headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(failed.headers["x-request-id"].len(), 32);
    }
    assert_eq!(settlement.take().len(), 6);

    // Nothing reaches settlement before authentication and shape validation.
    let unauthenticated = service
        .send(
            service
                .client
                .post(format!("{}{API}/settlement/settlements", service.url))
                .json(&json!({})),
        )
        .await;
    assert_eq!(unauthenticated.status, StatusCode::UNAUTHORIZED);
    let array = service
        .write(Method::POST, "/settlement/settlements", &json!([]))
        .await;
    assert_eq!(array.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(service.get("/settlement/inbox").await.status, 404);
    assert!(settlement.take().is_empty());

    service.close().await;
}
