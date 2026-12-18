use crate::support;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use reqwest::Method;
use serde_json::{Value, json};
use settlement::{store, time, upstream};
use support::http::{HttpHarness, Session};
use tempfile::TempDir;
use tokio::net::TcpListener;

const TOKEN: &str = "feed-token-0001";
const RATE_KEY: &str = "sk-rate-key-0001";
const QUOTA_PER_UNIT: i64 = 500_000;

#[derive(Default)]
struct Feed {
    consumption: Vec<Value>,
    refunds: Vec<Value>,
    rate: Option<Value>,
    fail_logs: bool,
    fail_on_page: Option<u64>,
    requests: Vec<String>,
    /// `quota_per_unit` reported by `/api/status` (default 500000).
    per_unit: Option<i64>,
    /// Stream an oversized `/api/status` body without Content-Length.
    huge_status: bool,
    /// Delay every log listing response.
    delay_ms: u64,
    /// Later pages start one row early, repeating the previous page's last row.
    shift_pages: bool,
    /// Report page 1 for every page.
    wrong_page: bool,
    /// Listings spanning more seconds than this report the 10000-row cap.
    cap_window: Option<i64>,
}

type Shared = Arc<Mutex<Feed>>;

struct FakeUpstream {
    base: String,
    feed: Shared,
    task: tokio::task::JoinHandle<()>,
}

impl FakeUpstream {
    async fn start() -> Self {
        let feed: Shared = Arc::default();
        let router = Router::new()
            .route("/api/status", get(status))
            .route("/api/log/self", get(logs))
            .route("/v1/sub2api/billing", get(billing))
            .with_state(feed.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        Self {
            base: format!("http://{address}"),
            feed,
            task,
        }
    }
    fn with<R>(&self, change: impl FnOnce(&mut Feed) -> R) -> R {
        change(&mut self.feed.lock().unwrap())
    }
    fn requests(&self) -> Vec<String> {
        self.with(|feed| feed.requests.clone())
    }
}

impl Drop for FakeUpstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn status(State(feed): State<Shared>, uri: Uri) -> Response {
    let (huge, per_unit) = {
        let mut feed = feed.lock().unwrap();
        feed.requests.push(uri.to_string());
        (feed.huge_status, feed.per_unit.unwrap_or(QUOTA_PER_UNIT))
    };
    if huge {
        let chunks = (0..17).map(|_| Ok::<_, std::io::Error>(Bytes::from(vec![b' '; 1 << 20])));
        return Body::from_stream(futures_util::stream::iter(chunks)).into_response();
    }
    Json(json!({"success":true,"message":"","data":{"quota_per_unit":per_unit}})).into_response()
}

fn bearer(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        == Some(format!("Bearer {expected}").as_str())
}

async fn logs(
    State(feed): State<Shared>,
    uri: Uri,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    let (delay, response) = {
        let mut feed = feed.lock().unwrap();
        (feed.delay_ms, list_logs(&mut feed, &uri, &headers))
    };
    if delay > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    }
    response
}

fn list_logs(feed: &mut Feed, uri: &Uri, headers: &HeaderMap) -> (StatusCode, Json<Value>) {
    feed.requests.push(uri.to_string());
    if !bearer(headers, TOKEN) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"success":false})));
    }
    let query: HashMap<String, String> =
        serde_urlencoded::from_str(uri.query().unwrap_or("")).unwrap();
    let page: u64 = query["p"].parse().unwrap();
    if feed.fail_logs || feed.fail_on_page == Some(page) {
        return (StatusCode::BAD_GATEWAY, Json(json!({})));
    }
    let number = |key: &str| query[key].parse::<i64>().unwrap();
    let (from, to, size) = (
        number("start_timestamp"),
        number("end_timestamp"),
        number("page_size") as usize,
    );
    let source = if number("type") == 2 {
        &feed.consumption
    } else {
        &feed.refunds
    };
    let mut items: Vec<Value> = source
        .iter()
        .filter(|item| {
            let at = item["created_at"].as_i64().unwrap();
            at >= from
                && at <= to
                && query
                    .get("token_name")
                    .is_none_or(|name| item["token_name"] == name.as_str())
        })
        .cloned()
        .collect();
    items.sort_by_key(|item| {
        (
            std::cmp::Reverse(item["created_at"].as_i64().unwrap()),
            item["request_id"].as_str().unwrap_or("").to_owned(),
        )
    });
    let mut total = items.len();
    if feed.cap_window.is_some_and(|cap| to - from > cap) && total > 0 {
        total = 10_000;
    }
    let skip =
        ((page as usize - 1) * size).saturating_sub(usize::from(feed.shift_pages && page > 1));
    let reported_page = if feed.wrong_page { 1 } else { page };
    let take = if feed.shift_pages {
        size.min(items.len().saturating_sub((page as usize - 1) * size))
    } else {
        size
    };
    let items: Vec<Value> = items
        .into_iter()
        .skip(skip)
        .take(take)
        .enumerate()
        .map(|(index, mut item)| {
            item["id"] = json!(index + 1);
            item
        })
        .collect();
    (
        StatusCode::OK,
        Json(
            json!({"success":true,"message":"","data":{"items":items,"total":total,"page":reported_page,"page_size":size}}),
        ),
    )
}

async fn billing(
    State(feed): State<Shared>,
    uri: Uri,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    let mut feed = feed.lock().unwrap();
    feed.requests.push(uri.to_string());
    if !bearer(&headers, RATE_KEY) {
        return (StatusCode::UNAUTHORIZED, Json(json!({})));
    }
    match &feed.rate {
        Some(rate) => (StatusCode::OK, Json(rate.clone())),
        None => (StatusCode::SERVICE_UNAVAILABLE, Json(json!({}))),
    }
}

fn consumption(
    request_id: &str,
    created_at: i64,
    quota: i64,
    prompt: i64,
    completion: i64,
    other: Value,
) -> Value {
    json!({
        "id": 0, "user_id": 1, "created_at": created_at, "type": 2, "content": "",
        "username": "sample-user", "token_name": "1", "model_name": "fixture-model",
        "quota": quota, "prompt_tokens": prompt, "completion_tokens": completion,
        "use_time": 1, "is_stream": true, "channel": 0, "channel_name": "", "token_id": 1,
        "group": "default", "ip": "", "request_id": request_id, "upstream_request_id": "",
        "other": other.to_string(),
    })
}

fn refund(request_id: &str, created_at: i64, quota: i64) -> Value {
    json!({
        "id": 0, "user_id": 1, "created_at": created_at, "type": 6, "content": "",
        "username": "sample-user", "token_name": "1", "model_name": "fixture-model",
        "quota": quota, "prompt_tokens": 0, "completion_tokens": 0, "request_id": request_id,
        "other": json!({
            "refund_type": "gpt_cache90", "batch_id": "batch-1", "original_log_id": 1,
            "original_request_id": request_id, "refund_quota": quota,
        }).to_string(),
    })
}

struct Clock {
    base: i64,
}

impl Clock {
    fn new() -> Self {
        let now = time::parse(&time::now()).unwrap().unix_timestamp();
        Self {
            base: now - now.rem_euclid(60) - 7200,
        }
    }
    fn unix(&self, offset: i64) -> i64 {
        self.base + offset
    }
    fn at(&self, offset: i64) -> String {
        stamp(self.base + offset)
    }
}

fn stamp(unix: i64) -> String {
    time::format(time::OffsetDateTime::from_unix_timestamp(unix).unwrap())
}

fn now_unix() -> i64 {
    time::parse(&time::now()).unwrap().unix_timestamp()
}

/// Boundary between the two adjacent windows used for account 1100.
const EDGE: i64 = 1800;

fn edge(created_at: String, id: i64, user: i64, model: &str, request_id: &str) -> Value {
    json!({
        "id": id, "account_id": 1100, "user_id": user, "amount": "1",
        "created_at": created_at, "request_id": request_id, "model": model,
        "input_tokens": 7, "output_tokens": 8, "cache_read_tokens": 0,
        "cache_creation_tokens": 0,
    })
}

fn local_source(clock: &Clock) -> Value {
    let account = |id: i64, parent: Option<i64>| {
        json!({
            "id": id, "name": format!("Upstream fixture {id}"), "platform": "openai",
            "status": "active", "deleted": false, "parent_account_id": parent,
            "created_at": "2024-12-01T00:00:00+00:00",
        })
    };
    #[allow(clippy::too_many_arguments)]
    fn usage(
        clock: &Clock,
        id: i64,
        account: i64,
        user: i64,
        amount: &str,
        offset: i64,
        request_id: &str,
        cache_read: i64,
    ) -> Value {
        json!({
            "id": id, "account_id": account, "user_id": user, "amount": amount,
            "created_at": clock.at(offset), "request_id": request_id, "model": "fixture-model",
            "input_tokens": 10, "output_tokens": 20, "cache_read_tokens": cache_read,
            "cache_creation_tokens": 0,
        })
    }
    json!({
        "accounts": [
            account(600, None), account(601, Some(600)), account(700, None),
            account(800, None), account(900, None), account(1100, None),
        ],
        "users": support::legacy::fixture_data()["users"].clone(),
        "usage": [
            usage(clock, 1, 700, 2, "1", -3600, "anchor-1", 0),
            usage(clock, 11, 600, 2, "2", 60, "req-a", 5),
            usage(clock, 12, 600, 3, "2", 120, "req-b", 0),
            usage(clock, 13, 601, 4, "4", 180, "local-c", 100),
            usage(clock, 14, 600, 3, "1", 240, "req-d", 0),
            usage(clock, 21, 800, 2, "10", 60, "rate-1", 0),
            usage(clock, 22, 800, 3, "10", 600, "rate-2", 0),
            usage(clock, 31, 900, 2, "0", 60, "zero-1", 0),
            usage(clock, 32, 900, 3, "1", 120, "zero-2", 0),
            usage(clock, 41, 1100, 2, "1", 60, "edge-start", 0),
            edge(clock.at(EDGE - 3), 42, 2, "edge-model", "edge-0"),
            edge(clock.at(EDGE).replace(".000000+", ".200000+"), 43, 3, "edge-model", "edge-1"),
            edge(clock.at(EDGE).replace(".000000+", ".400000+"), 44, 4, "edge-model-2", "edge-2"),
        ],
        "cleanups": [],
    })
}

/// Upstream rows for account 600: two ID matches (one Anthropic, one refunded),
/// one token fallback with OpenAI cache semantics, one upstream-only row and a
/// row for another token that the token filter must exclude.
fn account_600_feed(clock: &Clock, feed: &mut Feed) {
    feed.consumption = vec![
        consumption(
            "req-a",
            clock.unix(59),
            500_000,
            10,
            20,
            json!({"claude":true,"cache_tokens":5}),
        ),
        consumption("req-b", clock.unix(119), 1_500_000, 10, 20, json!({})),
        consumption(
            "up-c",
            clock.unix(179),
            250_000,
            110,
            20,
            json!({"cache_tokens":100,"request_path":"/v1/responses"}),
        ),
        consumption("req-x", clock.unix(300), 100_000, 999, 1, json!({})),
    ];
    let mut foreign = consumption("foreign-token", clock.unix(200), 900_000, 1, 1, json!({}));
    foreign["token_name"] = json!("2");
    feed.consumption.push(foreign);
    feed.refunds = vec![refund("req-b", clock.unix(3000), 500_000)];
}

struct Setup {
    clock: Clock,
    harness: HttpHarness,
    admin: Session,
}

async fn setup() -> Setup {
    let clock = Clock::new();
    let harness = HttpHarness::with_source(local_source(&clock)).await;
    let admin = harness.login("fixture-admin-token", 1).await;
    Setup {
        clock,
        harness,
        admin,
    }
}

impl Setup {
    async fn write(&self, method: Method, path: &str, body: Value) -> (StatusCode, Value) {
        self.write_as(&self.admin, method, path, body).await
    }
    async fn write_as(
        &self,
        session: &Session,
        method: Method,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        self.harness
            .request(
                method,
                session,
                path,
                Some(&body),
                Some(&uuid::Uuid::new_v4().to_string()),
            )
            .await
    }
    async fn ok(&self, method: Method, path: &str, body: Value) -> Value {
        let (status, value) = self.write(method, path, body).await;
        assert_eq!(status, StatusCode::OK, "{path}: {value}");
        value
    }
    async fn put_source(&self, account: i64, body: Value) -> Value {
        self.ok(Method::PUT, &format!("upstream-sources/{account}"), body)
            .await
    }
    async fn new_api_source(&self, account: i64, upstream: &FakeUpstream) -> Value {
        self.put_source(
            account,
            json!({
                "version": null, "kind": "new_api", "base_url": upstream.base,
                "credential": TOKEN, "token_name": "1", "user_id": null, "enabled": true,
            }),
        )
        .await
    }
    async fn create_cycle(&self, account: i64, cost: &str, start: i64) -> i64 {
        self.ok(
            Method::POST,
            "cycles",
            json!({
                "account_id": account, "name": format!("Upstream {account}"), "cost": cost,
                "creditor_id": 2, "start": self.clock.at(start), "start_mode": "exact",
                "cost_kind": "exact",
            }),
        )
        .await["id"]
            .as_i64()
            .unwrap()
    }
    async fn preview(&self, ids: &[i64], end: i64) -> Value {
        self.ok(
            Method::POST,
            "previews",
            json!({"ids": ids, "end": self.clock.at(end)}),
        )
        .await
    }
    async fn edit_basis(
        &self,
        cycle: i64,
        account: i64,
        cost: &str,
        cost_source: &str,
    ) -> (StatusCode, Value) {
        let (_, detail) = self
            .harness
            .get(&self.admin, &format!("cycles/{cycle}"))
            .await;
        self.write(
            Method::PATCH,
            &format!("cycles/{cycle}"),
            json!({
                "account_id": account, "name": format!("Upstream {account}"), "cost": cost,
                "creditor_id": 2, "start": detail["cycle"]["start"], "start_mode": "exact",
                "cost_kind": "exact", "cost_source": cost_source,
                "version": detail["cycle"]["version"],
            }),
        )
        .await
    }
    async fn rows(&self, sql: &str) -> Vec<Value> {
        let mut db = self.harness.app.service.store.read().await.unwrap();
        let rows = store::all(&mut db, sql, &[]).await.unwrap();
        db.commit().await.unwrap();
        rows
    }
    async fn execute(&self, sql: &str) {
        let mut db = self.harness.app.service.store.write().await.unwrap();
        store::exec(&mut db, sql, &[]).await.unwrap();
        db.commit().await.unwrap();
    }
    async fn refresh(&self, account: i64) -> bool {
        let service = &self.harness.app.service;
        service
            .upstream
            .refresh(&service.store, account)
            .await
            .is_ok()
    }
}

fn allocation(calc: &Value, user: i64) -> Value {
    calc["allocations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["user_id"] == user)
        .cloned()
        .unwrap_or_else(|| panic!("allocation for user {user} missing: {calc}"))
}

#[tokio::test]
async fn source_settings_are_admin_only_versioned_and_never_echo_credentials() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let payer = s.harness.login("fixture-payer-token", 3).await;
    let body = |version: Value, kind: &str, credential: Option<&str>| {
        let mut body = json!({
            "version": version, "kind": kind, "base_url": format!("{}/", feed.base),
            "token_name": " 1 ", "user_id": null, "enabled": true,
        });
        if let Some(credential) = credential {
            body["credential"] = json!(credential);
        }
        body
    };
    let (status, _) = s
        .write_as(
            &payer,
            Method::PUT,
            "upstream-sources/600",
            body(Value::Null, "new_api", Some(TOKEN)),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    for account in [601, 999] {
        let (status, value) = s
            .write(
                Method::PUT,
                &format!("upstream-sources/{account}"),
                body(Value::Null, "new_api", Some(TOKEN)),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    }
    let (status, value) = s
        .write(
            Method::PUT,
            "upstream-sources/800",
            body(Value::Null, "sub2api_rate", None),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value["detail"], "需要填写 sk 密钥");
    let mut insecure = body(Value::Null, "new_api", Some(TOKEN));
    insecure["base_url"] = json!("http://example.invalid");
    let (status, _) = s.write(Method::PUT, "upstream-sources/600", insecure).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let spaced = body(Value::Null, "new_api", Some("has space"));
    let (status, value) = s.write(Method::PUT, "upstream-sources/600", spaced).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!value.to_string().contains("has space"));

    let created = s
        .put_source(600, body(Value::Null, "new_api", Some(TOKEN)))
        .await;
    assert_eq!(created["version"], 1);
    assert_eq!(created["has_credential"], true);
    assert_eq!(created["base_url"], feed.base);
    assert_eq!(created["token_name"], "1");
    assert_eq!(created["account_name"], "Upstream fixture 600");
    assert!(created.get("credential").is_none());
    let (status, _) = s
        .write(
            Method::PUT,
            "upstream-sources/600",
            body(Value::Null, "new_api", Some(TOKEN)),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let sealed = s
        .rows("SELECT credential FROM upstream_sources WHERE account_id=600")
        .await[0]["credential"]
        .clone();
    assert_ne!(sealed, json!(TOKEN));

    let kept = s.put_source(600, body(json!(1), "new_api", Some(""))).await;
    assert_eq!(kept["version"], 2);
    assert_eq!(kept["has_credential"], true);
    assert_eq!(
        s.rows("SELECT credential FROM upstream_sources WHERE account_id=600")
            .await[0]["credential"],
        sealed
    );
    let (status, value) = s
        .write(
            Method::PUT,
            "upstream-sources/600",
            body(json!(2), "sub2api_rate", None),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(value["detail"], "需要填写 sk 密钥");
    let switched = s
        .put_source(600, body(json!(2), "sub2api_rate", Some(RATE_KEY)))
        .await;
    assert_eq!(switched["kind"], "sub2api_rate");
    let back = s.put_source(600, body(json!(3), "new_api", None)).await;
    assert_eq!(back["has_credential"], false);
    assert_eq!(back["version"], 4);

    let (_, status_view) = s.harness.get(&s.admin, "operations/status").await;
    let sources = status_view["upstream_sources"].as_array().unwrap();
    assert_eq!(sources.len(), 1);
    for key in [
        "account_id",
        "account_name",
        "kind",
        "base_url",
        "has_credential",
        "token_name",
        "user_id",
        "enabled",
        "version",
        "updated_at",
        "covered_from",
        "covered_until",
        "last_attempt_at",
        "last_success_at",
        "last_error_code",
        "latest_rate",
        "latest_record_at",
    ] {
        assert!(sources[0].get(key).is_some(), "missing {key}");
    }
    let (status, _) = s.harness.get(&payer, "operations/status").await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _) = s
        .write(
            Method::DELETE,
            "upstream-sources/600",
            json!({"version": 3}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let deleted = s
        .ok(
            Method::DELETE,
            "upstream-sources/600",
            json!({"version": 4}),
        )
        .await;
    assert_eq!(deleted["deleted"], true);
    let (_, status_view) = s.harness.get(&s.admin, "operations/status").await;
    assert_eq!(status_view["upstream_sources"], json!([]));

    let audit = s
        .rows("SELECT action,payload FROM audit WHERE action LIKE 'upstream_source_%' ORDER BY id")
        .await;
    assert_eq!(audit.len(), 5);
    assert_eq!(audit[4]["action"], "upstream_source_deleted");
    let saved: Value = serde_json::from_str(audit[0]["payload"].as_str().unwrap()).unwrap();
    assert_eq!(saved["base_url_host"], "127.0.0.1");
    assert_eq!(saved["credential_updated"], true);
    for table in ["audit", "requests"] {
        for row in s.rows(&format!("SELECT * FROM {table}")).await {
            let text = row.to_string();
            assert!(
                !text.contains(TOKEN) && !text.contains(RATE_KEY),
                "{table}: {text}"
            );
        }
    }
}

#[tokio::test]
async fn new_api_feed_weights_partial_matches_and_freezes_the_settlement_snapshot() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    s.new_api_source(600, &feed).await;
    let cycle = s.create_cycle(600, "315.00", 0).await;

    let preview = s.preview(&[cycle], 3600).await;
    let calc = &preview["cycles"][0];
    let summary = &calc["upstream"];
    assert_eq!(summary["kind"], "new_api");
    assert_eq!(summary["label"], "上游实扣");
    assert_eq!(summary["status"], "partial", "{calc}");
    assert_eq!(summary["basis"], "auto");
    assert_eq!(summary["available"], true);
    assert_eq!(summary["matched_count"], 3);
    assert_eq!(summary["matched_local_amount"], "8");
    assert_eq!(summary["matched_upstream_amount"], "3.5");
    assert_eq!(summary["unmatched_local_count"], 1);
    assert_eq!(summary["unmatched_local_amount"], "1");
    assert_eq!(summary["upstream_only_count"], 1);
    assert_eq!(summary["upstream_only_amount"], "0.2");
    assert_eq!(summary["refund_amount"], "1");
    assert_eq!(summary["ratio"], "0.4375");
    assert!(summary.get("_last_local_at").is_none());
    assert_eq!(calc["can_settle"], true);
    assert!(calc["cost_warning"].is_null());
    assert_eq!(calc["total_consumption"], "9");
    for (user, fen, local, matched, estimated) in [
        (2, 8000, "2", "1", "0"),
        (3, 19500, "3", "2", "0.4375"),
        (4, 4000, "4", "0.5", "0"),
    ] {
        let row = allocation(calc, user);
        assert_eq!(row["amount_fen"], fen, "{row}");
        assert_eq!(row["consumption"], local, "{row}");
        assert_eq!(row["upstream_amount"], matched, "{row}");
        assert_eq!(row["estimated_amount"], estimated, "{row}");
    }

    let records = s
        .rows("SELECT request_id,created_at,input_tokens,cache_read_tokens,amount FROM upstream_records WHERE account_id=600 ORDER BY request_id")
        .await;
    assert_eq!(
        records
            .iter()
            .map(|r| r["request_id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["req-a", "req-b", "req-x", "up-c"]
    );
    assert_eq!(
        records[0]["input_tokens"], 10,
        "anthropic prompt keeps cache"
    );
    assert_eq!(records[0]["cache_read_tokens"], 5);
    assert_eq!(records[0]["created_at"], s.clock.at(59));
    assert_eq!(records[1]["amount"], "3");
    assert_eq!(
        records[3]["input_tokens"], 10,
        "openai prompt includes cache"
    );
    assert_eq!(records[3]["cache_read_tokens"], 100);
    let log_requests: Vec<String> = feed
        .requests()
        .into_iter()
        .filter(|r| r.starts_with("/api/log/self"))
        .collect();
    assert!(log_requests.iter().all(|r| r.contains("token_name=1")));
    assert!(log_requests.iter().any(|r| r.contains("type=6")));

    let (_, overview) = s.harness.get(&s.admin, "overview").await;
    let row = overview["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["cycle"]["id"] == cycle)
        .cloned()
        .expect("overview row for upstream cycle");
    assert_eq!(row["upstream"]["status"], "partial");
    assert!(row["upstream"].get("digest").is_none());

    let settled = s
        .ok(
            Method::POST,
            "settlements",
            json!({"preview_id": preview["id"]}),
        )
        .await;
    assert!(settled.to_string().contains("settlement_id"), "{settled}");
    let snapshot: Value = serde_json::from_str(
        s.rows("SELECT snapshot FROM settlements ORDER BY id DESC LIMIT 1")
            .await[0]["snapshot"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(snapshot["upstream"]["status"], "partial");
    assert_eq!(snapshot["upstream"]["digest"], summary["digest"]);
    assert!(snapshot["upstream"].get("_last_local_at").is_none());
    let orders = s
        .rows("SELECT payer_id,amount_fen FROM orders ORDER BY payer_id")
        .await;
    assert_eq!(
        orders,
        vec![
            json!({"payer_id":3,"amount_fen":19500}),
            json!({"payer_id":4,"amount_fen":4000})
        ]
    );

    // Later refunds neither change the frozen snapshot nor mark local drift.
    s.execute(&format!(
        "INSERT INTO upstream_refunds(account_id,generation,refund_key,original_request_id,refund_amount,created_at,origin) \
         SELECT 600,generation,'late','req-a','1','{}','api' FROM upstream_sources WHERE account_id=600",
        s.clock.at(4000)
    ))
    .await;
    s.harness.app.service.sync(true).await.unwrap();
    assert_eq!(
        s.rows("SELECT drift FROM settlements ORDER BY id DESC LIMIT 1")
            .await[0]["drift"],
        0
    );
    let payer = s.harness.login("fixture-payer-token", 3).await;
    let (status, detail) = s.harness.get(&payer, &format!("cycles/{cycle}")).await;
    assert_eq!(status, StatusCode::OK);
    let public = detail["upstream"].as_object().unwrap();
    let mut keys: Vec<&str> = public.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["basis", "covered_until", "kind", "label", "status"]);
    let allocations = detail["allocations"].as_array().unwrap();
    assert_eq!(allocations.len(), 1);
    assert_eq!(allocations[0]["user_id"], 3);
    assert_eq!(allocations[0]["upstream_amount"], "2");
    assert_eq!(allocations[0]["estimated_amount"], "0.4375");
    assert_eq!(allocations[0]["amount_fen"], 19500);
}

#[tokio::test]
async fn refund_fetched_after_preview_requires_a_new_preview() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    s.new_api_source(600, &feed).await;
    let cycle = s.create_cycle(600, "315.00", 0).await;
    let preview = s.preview(&[cycle], 3600).await;
    assert_eq!(preview["cycles"][0]["can_settle"], true);

    let refunded_at = now_unix() - 6;
    feed.with(|f| {
        f.refunds.push(refund("req-a", refunded_at, 250_000));
        // Refunds above the deduction clamp the upstream-only row at zero.
        f.refunds.push(refund("req-x", refunded_at - 1, 200_000));
        f.refunds.push(refund("req-x", refunded_at, 100_000));
    });
    s.execute(&format!(
        "UPDATE upstream_state SET covered_until='{}' WHERE account_id=600",
        stamp(refunded_at - 30)
    ))
    .await;
    let (status, value) = s
        .write(
            Method::POST,
            "settlements",
            json!({"preview_id": preview["id"]}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");
    assert_eq!(value["detail"], "上游实扣记录已更新，请重新预览");

    let fresh = s.preview(&[cycle], 3600).await;
    let summary = &fresh["cycles"][0]["upstream"];
    assert_eq!(summary["refund_amount"], "1.7");
    assert_eq!(summary["upstream_only_count"], 1);
    assert_eq!(summary["upstream_only_amount"], "0");
    assert_eq!(summary["over_refund_count"], 1);
    assert_eq!(allocation(&fresh["cycles"][0], 2)["upstream_amount"], "0.5");
    s.ok(
        Method::POST,
        "settlements",
        json!({"preview_id": fresh["id"]}),
    )
    .await;
}

#[tokio::test]
async fn failed_or_lagging_fetches_block_settlement_until_refetched() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| {
        account_600_feed(&s.clock, f);
        f.fail_logs = true;
    });
    s.new_api_source(600, &feed).await;
    let cycle = s.create_cycle(600, "315.00", 0).await;

    let blocked = s.preview(&[cycle], 3600).await;
    let calc = &blocked["cycles"][0];
    assert_eq!(calc["upstream"]["status"], "backfilling");
    assert_eq!(calc["can_settle"], false);
    assert_eq!(calc["cost_warning"], "上游实扣记录正在回补，请稍后重新预览");
    let (_, status_view) = s.harness.get(&s.admin, "operations/status").await;
    assert_eq!(
        status_view["upstream_sources"][0]["last_error_code"],
        "http_5xx"
    );
    assert!(status_view["sync_error"].is_null());
    assert!(
        s.rows("SELECT * FROM upstream_records").await.is_empty(),
        "a failed window must not be committed"
    );

    feed.with(|f| f.fail_logs = false);
    let ready = s.preview(&[cycle], 3600).await;
    assert_eq!(ready["cycles"][0]["upstream"]["status"], "partial");
    assert_eq!(ready["cycles"][0]["can_settle"], true);
    let (_, status_view) = s.harness.get(&s.admin, "operations/status").await;
    assert!(status_view["upstream_sources"][0]["last_error_code"].is_null());
    assert!(!status_view["upstream_sources"][0]["last_success_at"].is_null());

    // Coverage that stops before newer local records is stale until refetched.
    feed.with(|f| f.fail_logs = true);
    s.execute(&format!(
        "UPDATE upstream_state SET covered_until='{}' WHERE account_id=600",
        s.clock.at(150)
    ))
    .await;
    let stale = s.preview(&[cycle], 3600).await;
    assert_eq!(stale["cycles"][0]["upstream"]["status"], "stale");
    assert_eq!(stale["cycles"][0]["can_settle"], false);
    assert_eq!(
        stale["cycles"][0]["cost_warning"],
        "上游实扣记录尚未覆盖到结束时间，请重新抓取并核算"
    );
    feed.with(|f| f.fail_logs = false);
    let ready = s.preview(&[cycle], 3600).await;
    assert_eq!(ready["cycles"][0]["upstream"]["status"], "partial");

    // Moving coverage after the cycle start triggers an automatic backfill.
    s.execute(&format!(
        "UPDATE upstream_state SET covered_from='{}' WHERE account_id=600",
        s.clock.at(100)
    ))
    .await;
    let backfilled = s.preview(&[cycle], 3600).await;
    assert_eq!(backfilled["cycles"][0]["upstream"]["status"], "partial");
    assert_eq!(
        s.rows("SELECT covered_from FROM upstream_state WHERE account_id=600")
            .await[0]["covered_from"],
        s.clock.at(-10)
    );
}

#[tokio::test]
async fn pagination_requires_every_page_and_overlap_refetches_are_idempotent() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| {
        account_600_feed(&s.clock, f);
        for n in 0..250 {
            f.consumption.push(consumption(
                &format!("page-{n:03}"),
                s.clock.unix(400 + n),
                1_000,
                1,
                1,
                json!({}),
            ));
        }
        f.fail_on_page = Some(2);
    });
    s.new_api_source(600, &feed).await;
    let cycle = s.create_cycle(600, "315.00", 0).await;
    assert!(!s.refresh(600).await);
    assert!(s.rows("SELECT * FROM upstream_records").await.is_empty());
    assert!(
        s.rows("SELECT covered_until FROM upstream_state WHERE account_id=600")
            .await[0]["covered_until"]
            .is_null()
    );

    feed.with(|f| f.fail_on_page = None);
    let preview = s.preview(&[cycle], 3600).await;
    assert_eq!(preview["cycles"][0]["upstream"]["upstream_only_count"], 251);
    assert!(feed.requests().iter().any(|r| r.contains("p=3")));
    let count = |rows: Vec<Value>| rows[0]["n"].as_i64().unwrap();
    assert_eq!(
        count(s.rows("SELECT COUNT(*) AS n FROM upstream_records").await),
        254
    );
    let version = s
        .rows("SELECT version FROM upstream_state WHERE account_id=600")
        .await[0]["version"]
        .clone();
    s.execute(&format!(
        "UPDATE upstream_state SET covered_until='{}' WHERE account_id=600",
        s.clock.at(500)
    ))
    .await;
    assert!(s.refresh(600).await);
    assert_eq!(
        count(s.rows("SELECT COUNT(*) AS n FROM upstream_records").await),
        254
    );
    assert_eq!(
        count(s.rows("SELECT COUNT(*) AS n FROM upstream_refunds").await),
        1
    );
    assert_eq!(
        s.rows("SELECT version FROM upstream_state WHERE account_id=600")
            .await[0]["version"],
        version
    );
}

#[tokio::test]
async fn rate_spans_extend_on_equal_close_observations_and_estimate_gaps() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    s.put_source(
        800,
        json!({
            "version": null, "kind": "sub2api_rate", "base_url": feed.base,
            "credential": RATE_KEY, "token_name": null, "user_id": null, "enabled": true,
        }),
    )
    .await;
    let observe = |offset: i64, rate: &str| {
        let observed = s.clock.at(offset).replace(".000000+00:00", ".407128564Z");
        feed.with(|f| {
            f.rate = Some(json!({
                "object": "sub2api.key_billing", "schema_version": 1, "billing_scope": "token",
                "effective_rate_multiplier": rate.parse::<f64>().unwrap(),
                "observed_at": observed,
            }))
        });
    };
    for (offset, rate) in [(30, "0.06"), (200, "0.06"), (700, "0.06"), (760, "0.08")] {
        observe(offset, rate);
        assert!(s.refresh(800).await);
    }
    let spans = s
        .rows("SELECT rate,start_at,end_at FROM upstream_rate_spans WHERE account_id=800 ORDER BY start_at")
        .await;
    let at = |offset: i64| s.clock.at(offset).replace(".000000+", ".407128+");
    assert_eq!(
        spans,
        vec![
            json!({"rate":"0.06","start_at":at(30),"end_at":at(200)}),
            json!({"rate":"0.06","start_at":at(700),"end_at":at(700)}),
            json!({"rate":"0.08","start_at":at(760),"end_at":at(760)}),
        ]
    );
    assert!(
        feed.requests()
            .iter()
            .all(|r| r.starts_with("/v1/sub2api/billing"))
    );

    let cycle = s.create_cycle(800, "10.00", 0).await;
    let preview = s.preview(&[cycle], 3600).await;
    let calc = &preview["cycles"][0];
    assert_eq!(calc["upstream"]["kind"], "sub2api_rate");
    assert_eq!(calc["upstream"]["label"], "倍率估算");
    assert_eq!(calc["upstream"]["status"], "partial", "{calc}");
    assert_eq!(calc["upstream"]["matched_upstream_amount"], "0.6");
    assert_eq!(calc["can_settle"], true);
    assert_eq!(allocation(calc, 2)["amount_fen"], 500);
    assert_eq!(allocation(calc, 3)["amount_fen"], 500);
    let (_, status_view) = s.harness.get(&s.admin, "operations/status").await;
    assert_eq!(status_view["upstream_sources"][0]["latest_rate"], "0.08");
}

#[tokio::test]
async fn fallback_statuses_and_blocked_estimates_follow_matching_results() {
    let s = setup().await;
    let empty = FakeUpstream::start().await;
    let zero = FakeUpstream::start().await;
    let blocked = FakeUpstream::start().await;
    zero.with(|f| {
        f.consumption = vec![consumption("req-a", s.clock.unix(59), 0, 10, 20, json!({}))];
    });
    blocked.with(|f| {
        f.consumption = vec![consumption(
            "zero-1",
            s.clock.unix(59),
            500_000,
            10,
            20,
            json!({}),
        )];
    });
    s.new_api_source(700, &empty).await;
    s.new_api_source(600, &zero).await;
    s.new_api_source(900, &blocked).await;
    let none = s.create_cycle(700, "10.00", -3600).await;
    let zeroed = s.create_cycle(600, "90.00", 0).await;
    let stuck = s.create_cycle(900, "10.00", 0).await;
    let preview = s.preview(&[none, zeroed, stuck], 3600).await;
    let by_id = |id: i64| {
        preview["cycles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["cycle"]["id"] == id)
            .cloned()
            .unwrap()
    };
    let no_match = by_id(none);
    assert_eq!(no_match["upstream"]["status"], "no_match");
    assert_eq!(no_match["can_settle"], true);
    assert!(no_match["cost_warning"].is_null());
    let zero_upstream = by_id(zeroed);
    assert_eq!(zero_upstream["upstream"]["status"], "zero_upstream");
    assert_eq!(zero_upstream["can_settle"], true);
    assert!(zero_upstream["cost_warning"].is_null());
    assert_eq!(allocation(&zero_upstream, 2)["amount_fen"], 2000);
    assert_eq!(allocation(&zero_upstream, 3)["amount_fen"], 3000);
    assert_eq!(allocation(&zero_upstream, 4)["amount_fen"], 4000);
    assert_eq!(allocation(&zero_upstream, 2)["upstream_amount"], "0");
    let blocked_calc = by_id(stuck);
    assert_eq!(blocked_calc["upstream"]["status"], "blocked");
    assert_eq!(blocked_calc["can_settle"], false);
    // Users with upstream deductions but no local consumption stay listed; shares are pending.
    assert_eq!(blocked_calc["allocations"].as_array().unwrap().len(), 2);
    for (user, local, matched) in [(2, "0", "1"), (3, "1", "0")] {
        let row = allocation(&blocked_calc, user);
        assert_eq!(row["consumption"], local, "{row}");
        assert_eq!(row["upstream_amount"], matched, "{row}");
        assert_eq!(row["pending"], true, "{row}");
        assert!(
            row["amount_fen"].is_null() && row["share"].is_null(),
            "{row}"
        );
        assert!(row["estimated_amount"].is_null(), "{row}");
    }
    assert!(
        blocked_calc["cost_warning"]
            .as_str()
            .unwrap()
            .contains("按本地消费比例")
    );
}

#[tokio::test]
async fn basis_switches_respect_csv_precedence_disable_and_delete() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    let created = s.new_api_source(600, &feed).await;
    let cycle = s.create_cycle(600, "315.00", 0).await;

    let (status, _) = s.edit_basis(cycle, 600, "315.00", "manual").await;
    assert_eq!(status, StatusCode::OK);
    let local = s.preview(&[cycle], 3600).await;
    let calc = &local["cycles"][0];
    assert_eq!(calc["upstream"]["basis"], "local");
    assert_eq!(calc["cycle"]["upstream_basis"], "local");
    assert!(calc["upstream"]["status"].is_null());
    assert_eq!(allocation(calc, 2)["amount_fen"], 7000);
    assert_eq!(allocation(calc, 3)["amount_fen"], 10500);
    assert_eq!(allocation(calc, 4)["amount_fen"], 14000);

    let (status, _) = s.edit_basis(cycle, 600, "315.00", "upstream_feed").await;
    assert_eq!(status, StatusCode::OK);
    let auto = s.preview(&[cycle], 3600).await;
    assert_eq!(auto["cycles"][0]["upstream"]["basis"], "auto");
    assert_eq!(auto["cycles"][0]["cycle"]["upstream_basis"], "auto");
    assert_eq!(auto["cycles"][0]["upstream"]["status"], "partial");

    let other = s.create_cycle(700, "10.00", -3600).await;
    let (status, value) = s.edit_basis(other, 700, "10.00", "upstream_feed").await;
    assert_eq!(status, StatusCode::CONFLICT, "{value}");

    // A confirmed CSV bill takes precedence over the feed.
    let version = auto["cycles"][0]["cycle"]["version"].clone();
    let csv = format!(
        "Time,Billed Cost,Model,Input Tokens,Output Tokens,Cache Read Tokens,Cache Creation Tokens,Request ID\n{},5.00,fixture-model,10,20,5,0,req-a\n",
        s.clock.at(59)
    );
    let bill = s
        .ok(
            Method::POST,
            &format!("cycles/{cycle}/bill-previews"),
            json!({"version": version, "end": s.clock.at(3600), "allocation_mode": "matched_only", "csv": csv}),
        )
        .await;
    s.ok(
        Method::POST,
        &format!("cycles/{cycle}/bill-confirm"),
        json!({"version": version, "preview_id": bill["id"]}),
    )
    .await;
    let with_bill = s.preview(&[cycle], 3600).await;
    assert!(with_bill["cycles"][0].get("upstream").is_none());
    assert!(!with_bill["cycles"][0]["bill"].is_null());
    let (status, _) = s.edit_basis(cycle, 600, "315.00", "upstream_feed").await;
    assert_eq!(status, StatusCode::OK);
    let restored = s.preview(&[cycle], 3600).await;
    assert_eq!(restored["cycles"][0]["upstream"]["status"], "partial");

    // Disabled sources are neither polled nor applied; settings apply without restart.
    let mut disabled = json!({
        "version": created["version"], "kind": "new_api", "base_url": feed.base,
        "token_name": "1", "user_id": null, "enabled": false,
    });
    let saved = s.put_source(600, disabled.clone()).await;
    let before = feed.requests().len();
    s.harness.app.service.upstream_tick().await.unwrap();
    assert_eq!(feed.requests().len(), before);
    let off = s.preview(&[cycle], 3600).await;
    assert!(off["cycles"][0].get("upstream").is_none());
    disabled["version"] = saved["version"].clone();
    disabled["enabled"] = json!(true);
    let enabled = s.put_source(600, disabled).await;
    let on = s.preview(&[cycle], 3600).await;
    assert_eq!(on["cycles"][0]["upstream"]["status"], "partial");
    s.ok(
        Method::DELETE,
        "upstream-sources/600",
        json!({"version": enabled["version"]}),
    )
    .await;
    let gone = s.preview(&[cycle], 3600).await;
    assert!(gone["cycles"][0].get("upstream").is_none());
    assert_eq!(allocation(&gone["cycles"][0], 3)["amount_fen"], 10500);
    assert!(
        !s.rows("SELECT * FROM upstream_records WHERE account_id=600")
            .await
            .is_empty(),
        "deleting a source keeps fetched rows"
    );
}

#[tokio::test]
async fn sanitized_production_sample_parses_tokens_amounts_and_refund_keys() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let sample: Value =
        serde_json::from_str(include_str!("fixtures/newapi-log-sample.json")).unwrap();
    let rows = sample["rows"].as_array().unwrap();
    let latest = |kind: i64| {
        rows.iter()
            .filter(|r| r["type"] == kind)
            .map(|r| r["created_at"].as_i64().unwrap())
            .max()
            .unwrap()
    };
    // Keep each kind's spacing but move both into the synthetic source's coverage.
    let consumption_shift = s.clock.unix(3000) - latest(2);
    let refund_shift = s.clock.unix(3100) - latest(6);
    let mut shifted_times = Vec::new();
    feed.with(|f| {
        for row in rows {
            let mut row = row.clone();
            let refund = row["type"] == 6;
            let at = row["created_at"].as_i64().unwrap()
                + if refund {
                    refund_shift
                } else {
                    consumption_shift
                };
            row["created_at"] = json!(at);
            shifted_times.push(at);
            if refund {
                f.refunds.push(row);
            } else {
                f.consumption.push(row);
            }
        }
    });
    s.put_source(
        600,
        json!({
            "version": null, "kind": "new_api", "base_url": feed.base,
            "credential": TOKEN, "token_name": "sample-token", "user_id": null, "enabled": true,
        }),
    )
    .await;
    let earliest = *shifted_times.iter().min().unwrap();
    s.create_cycle(600, "1.00", earliest - s.clock.base - 60)
        .await;
    assert!(s.refresh(600).await);
    let first = &s
        .rows("SELECT * FROM upstream_records WHERE request_id LIKE '%sample01'")
        .await[0];
    assert_eq!(first["input_tokens"], 131_446 - 130_321);
    assert_eq!(first["cache_read_tokens"], 130_321);
    assert_eq!(first["cache_creation_tokens"], 0);
    assert_eq!(first["output_tokens"], 6);
    assert_eq!(first["amount"], "0.009206");
    assert_eq!(first["model"], "gpt-6.3-astra");
    let refunds = s
        .rows("SELECT refund_key,original_request_id,refund_amount FROM upstream_refunds ORDER BY refund_key")
        .await;
    assert_eq!(refunds.len(), 3);
    let refund_at = shifted_times[4];
    assert_eq!(
        refunds[0]["refund_key"],
        format!("202612180000000000050abcdef0sample05:{refund_at}")
    );
    assert_eq!(
        refunds
            .iter()
            .map(|r| r["refund_amount"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["0.000188", "0.000112", "0.000404"]
    );
}

const SAMPLE_CSV: &str = "\u{feff}\"时间\",\"类型\",\"令牌\",\"分组\",\"模型\",\"流\",\"输入 Token\",\"输出 Token\",\"缓存读取\",\"缓存写入\",\"费用\",\"耗时\",\"IP\",\"请求 ID\",\"详情\"
\"2026-12-18 10:41:49\",\"消耗\",\"1\",\"【GPT】Team5X号池\",\"gpt-6.3-astra\",\"是\",\"126206\",\"2144\",\"124079\",\"0\",\"$0.022862\",\"49s\",\"\",\"20261218024100003500000000sampleA01\",\"\"
\"2026-12-18 10:36:35\",\"消耗\",\"1\",\"【GPT】Team5X号池\",\"gpt-6.3-astra\",\"是\",\"119650\",\"388\",\"111488\",\"0\",\"$0.020312\",\"16s\",\"\",\"20261218023600003500000000sampleA02\",\"web_search 调用 1 次，调用花费 ＄0.001500\"
\"2026-12-17 17:51:37\",\"退款\",\"1\",\"【GPT】Team5X号池\",\"gpt-6.3-astra\",\"否\",\"0\",\"0\",\"0\",\"0\",\"$0.000188\",\"\",\"\",\"20261217082400003500000000sampleA03\",\"GPT 缓存补差：……已退 $0.000188 至永久余额。原请求 20261217082400003500000000sampleA03。\"
\"2026-12-17 16:22:35\",\"错误\",\"1\",\"auto\",\"gpt-6.3-astra\",\"是\",\"0\",\"0\",\"0\",\"0\",\"$0\",\"5s\",\"\",\"20261217082200003500000000sampleA04\",\"status_code=503, ……\"
\"2026-12-17 17:51:37\",\"系统\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"sample-batch-1\",\"GPT 缓存补差汇总：……\"
\"2026-12-16 11:04:57\",\"充值\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"\",\"20261216030400003500000000sampleA05\",\"在线充值成功……\"
";

fn csv_header() -> &'static str {
    SAMPLE_CSV.lines().next().unwrap()
}

fn local_time(unix: i64) -> String {
    let at = time::OffsetDateTime::from_unix_timestamp(unix)
        .unwrap()
        .to_offset(time::LOCAL_OFFSET);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        at.year(),
        at.month() as u8,
        at.day(),
        at.hour(),
        at.minute(),
        at.second()
    )
}

async fn import(
    s: &Setup,
    account: i64,
    csv: &str,
    from: Option<&str>,
) -> settlement::error::Result<Value> {
    upstream::import_csv(
        &s.harness.app.service.store,
        account,
        csv.as_bytes(),
        upstream::parse_utc_offset("+08:00").unwrap(),
        from,
        None,
    )
    .await
}

async fn import_only_source(s: &Setup, account: i64, base: &str) {
    s.put_source(
        account,
        json!({
            "version": null, "kind": "new_api", "base_url": base,
            "token_name": null, "user_id": null, "enabled": true,
        }),
    )
    .await;
}

#[tokio::test]
async fn csv_import_converts_local_time_filters_types_and_is_idempotent() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    import_only_source(&s, 600, &feed.base).await;
    let summary = import(&s, 600, SAMPLE_CSV, None).await.unwrap();
    assert_eq!(
        summary,
        json!({
            "status": "imported", "account_id": 600,
            "consumption": {"inserted": 2, "updated": 0, "unchanged": 0},
            "refunds": {"inserted": 1, "duplicate": 0},
            "ignored": 3,
            "covered_from": "2026-12-16T03:04:57.000000+00:00",
            "covered_until": "2026-12-18T02:41:49.000000+00:00",
            "consumption_amount": "0.043174",
            "refund_amount": "0.000188",
        })
    );
    assert!(!summary.to_string().contains("sampleA0"));
    let records = s
        .rows("SELECT * FROM upstream_records WHERE account_id=600 ORDER BY created_at DESC")
        .await;
    assert_eq!(
        records[0]["request_id"],
        "20261218024100003500000000sampleA01"
    );
    assert_eq!(records[0]["created_at"], "2026-12-18T02:41:49.000000+00:00");
    assert_eq!(records[0]["input_tokens"], 2127);
    assert_eq!(records[0]["cache_read_tokens"], 124_079);
    assert_eq!(records[0]["output_tokens"], 2144);
    assert_eq!(records[0]["amount"], "0.022862");
    let refund_at = time::parse("2026-12-17T09:51:37Z")
        .unwrap()
        .unix_timestamp();
    assert_eq!(
        s.rows("SELECT refund_key FROM upstream_refunds").await[0]["refund_key"],
        format!("20261217082400003500000000sampleA03:{refund_at}")
    );
    let version = s
        .rows("SELECT version FROM upstream_state WHERE account_id=600")
        .await[0]["version"]
        .clone();
    let again = import(&s, 600, SAMPLE_CSV, None).await.unwrap();
    assert_eq!(
        again["consumption"],
        json!({"inserted":0,"updated":0,"unchanged":2})
    );
    assert_eq!(again["refunds"], json!({"inserted":0,"duplicate":1}));
    assert_eq!(
        s.rows("SELECT version FROM upstream_state WHERE account_id=600")
            .await[0]["version"],
        version
    );

    // Import-only sources are never polled, even by the background task.
    s.harness.app.service.upstream_tick().await.unwrap();
    s.create_cycle(600, "1.00", 0).await;
    s.harness.app.service.upstream_tick().await.unwrap();
    assert!(feed.requests().is_empty());

    // Disjoint coverage is rejected; an explicit start that touches it is merged.
    let later = format!(
        "{}\n\"2027-01-10 08:00:00\",\"消耗\",\"1\",\"g\",\"m\",\"是\",\"5\",\"1\",\"0\",\"0\",\"$0.1\",\"1s\",\"\",\"later-1\",\"\"\n",
        csv_header()
    );
    let error = import(&s, 600, &later, None).await.unwrap_err();
    assert_eq!(error.status, 409);
    assert!(
        s.rows("SELECT * FROM upstream_records WHERE request_id='later-1'")
            .await
            .is_empty()
    );
    let merged = import(&s, 600, &later, Some("2026-12-18T02:41:49Z"))
        .await
        .unwrap();
    assert_eq!(merged["covered_from"], "2026-12-16T03:04:57.000000+00:00");
    assert_eq!(merged["covered_until"], "2027-01-10T00:00:00.000000+00:00");
}

#[tokio::test]
async fn csv_import_rejects_whole_files_and_non_new_api_sources() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    import_only_source(&s, 900, &feed.base).await;
    let broken = SAMPLE_CSV.replace("$0.020312", "$0.0203121");
    let error = import(&s, 900, &broken, None).await.unwrap_err();
    assert_eq!(error.message, "第 3 行字段「费用」无效");
    let error = import(&s, 900, &SAMPLE_CSV.replace("\"2144\"", "\"x\""), None)
        .await
        .unwrap_err();
    assert_eq!(error.message, "第 2 行字段「输出 Token」无效");
    let error = import(
        &s,
        900,
        &SAMPLE_CSV.replace("\"请求 ID\"", "\"编号\""),
        None,
    )
    .await
    .unwrap_err();
    assert!(error.message.contains("请求 ID"));
    assert!(s.rows("SELECT * FROM upstream_records").await.is_empty());
    assert!(s.rows("SELECT * FROM upstream_refunds").await.is_empty());
    assert!(s.rows("SELECT * FROM upstream_state").await.is_empty());

    s.put_source(
        800,
        json!({
            "version": null, "kind": "sub2api_rate", "base_url": feed.base,
            "credential": RATE_KEY, "token_name": null, "user_id": null, "enabled": true,
        }),
    )
    .await;
    for account in [700, 800] {
        assert_eq!(
            import(&s, account, SAMPLE_CSV, None)
                .await
                .unwrap_err()
                .status,
            422
        );
    }
}

#[tokio::test]
async fn api_and_csv_record_the_same_refund_and_consumption_once() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| {
        f.consumption = vec![consumption(
            "req-b",
            s.clock.unix(119),
            2043,
            10,
            20,
            json!({}),
        )];
        f.refunds = vec![refund("req-b", s.clock.unix(3000), 94)];
    });
    s.new_api_source(600, &feed).await;
    s.create_cycle(600, "1.00", 0).await;
    assert!(s.refresh(600).await);
    let csv = format!(
        "{}\n\"{}\",\"消耗\",\"1\",\"g\",\"fixture-model\",\"是\",\"10\",\"20\",\"0\",\"0\",\"$0.004086\",\"1s\",\"\",\"req-b\",\"\"\n\"{}\",\"退款\",\"1\",\"g\",\"fixture-model\",\"否\",\"0\",\"0\",\"0\",\"0\",\"$0.000188\",\"\",\"\",\"req-b\",\"\"\n",
        csv_header(),
        local_time(s.clock.unix(119)),
        local_time(s.clock.unix(3000)),
    );
    let summary = import(&s, 600, &csv, None).await.unwrap();
    assert_eq!(
        summary["consumption"],
        json!({"inserted":0,"updated":0,"unchanged":1})
    );
    assert_eq!(summary["refunds"], json!({"inserted":0,"duplicate":1}));
}

#[tokio::test]
async fn upstream_import_command_requires_a_configured_new_api_source() {
    let temporary = TempDir::new().unwrap();
    let data = temporary.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let ledger = data.join("settlement.sqlite3");
    let opened = store::Store::open(&ledger).await.unwrap();
    {
        let mut db = opened.write().await.unwrap();
        sqlx::query("INSERT INTO upstream_sources(account_id,kind,base_url,version,generation,created_at,updated_at) VALUES(600,'new_api','https://example.invalid',1,1,'2026-12-18T00:00:00.000000+00:00','2026-12-18T00:00:00.000000+00:00')")
            .execute(&mut *db)
            .await
            .unwrap();
        db.commit().await.unwrap();
    }
    opened.close().await;
    let file = temporary.path().join("export.csv");
    std::fs::write(&file, SAMPLE_CSV).unwrap();
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_settlement"))
            .env_clear()
            .env("DATA_DIR", &data)
            .env("SETTLEMENT_ENV", "test")
            .env("SOURCE_DATABASE_URL", "")
            .arg("upstream-import")
            .args(args)
            .output()
            .unwrap()
    };
    let file = file.to_str().unwrap();
    // A sparse file over the limit: rejected by size before anything is read.
    let big = temporary.path().join("big.csv");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(upstream::MAX_IMPORT_BYTES + 1)
        .unwrap();
    let big = big.to_str().unwrap();
    let output = run(&[
        "--account-id",
        "600",
        "--file",
        file,
        "--utc-offset",
        "+08:00",
    ]);
    assert!(output.status.success(), "{output:?}");
    let summary: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(summary["consumption"]["inserted"], 2);
    assert_eq!(summary["covered_until"], "2026-12-18T02:41:49.000000+00:00");
    for (args, reason) in [
        (
            vec!["--account-id", "601", "--file", file],
            "该账号未配置 new_api 上游来源",
        ),
        (vec!["--account-id", "600"], "upstream-import"),
        (
            vec!["--account-id", "600", "--file", file, "--utc-offset", "8"],
            "时区",
        ),
        (vec!["--account-id", "600", "--file"], "upstream-import"),
        (vec!["--account-id", "600", "--file", big], "64 MiB"),
    ] {
        let output = run(&args);
        assert!(!output.status.success(), "{args:?}");
        let printed = String::from_utf8_lossy(&output.stdout);
        assert!(printed.contains(reason), "{args:?}: {printed}");
        assert!(!printed.contains("imported"), "{printed}");
    }
}

async fn current_state(s: &Setup, account: i64) -> Value {
    s.rows(&format!(
        "SELECT st.* FROM upstream_state st JOIN upstream_sources s ON st.generation=s.generation WHERE s.account_id={account}"
    ))
    .await
    .into_iter()
    .next()
    .unwrap_or(Value::Null)
}

fn source_body(version: &Value, kind: &str, base: &str, token_name: Value) -> Value {
    json!({
        "version": version, "kind": kind, "base_url": base,
        "token_name": token_name, "user_id": null, "enabled": true,
    })
}

fn with_credential(mut body: Value, credential: &str) -> Value {
    body["credential"] = json!(credential);
    body
}

fn rate_body(observed_at: String) -> Value {
    json!({
        "object": "sub2api.key_billing", "effective_rate_multiplier": 0.06,
        "observed_at": observed_at,
    })
}

async fn rate_source(s: &Setup, account: i64, feed: &FakeUpstream) -> Value {
    s.put_source(
        account,
        with_credential(
            source_body(&Value::Null, "sub2api_rate", &feed.base, Value::Null),
            RATE_KEY,
        ),
    )
    .await
}

#[tokio::test]
async fn re_pointing_a_source_needs_a_new_credential_and_starts_a_new_generation() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let other = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    let created = s.new_api_source(600, &feed).await;
    let cycle = s.create_cycle(600, "315.00", 0).await;
    let first = s.preview(&[cycle], 3600).await;
    assert_eq!(first["cycles"][0]["upstream"]["status"], "partial");

    // Another site: the stored token must not follow the address.
    let (status, value) = s
        .write(
            Method::PUT,
            "upstream-sources/600",
            source_body(&created["version"], "new_api", &other.base, json!("1")),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{value}");
    assert_eq!(value["detail"], "更换上游地址需要重新填写令牌");
    // Same site, another path: the credential stays, the feed starts over.
    let moved = s
        .put_source(
            600,
            source_body(
                &created["version"],
                "new_api",
                &format!("{}/relay", feed.base),
                json!("1"),
            ),
        )
        .await;
    assert_eq!(moved["has_credential"], true);
    assert_ne!(moved["generation"], created["generation"]);
    assert!(moved["covered_until"].is_null());
    // Another token on the original address: again a new generation, used alone.
    let renamed = s
        .put_source(
            600,
            source_body(&moved["version"], "new_api", &feed.base, json!("2")),
        )
        .await;
    assert!(renamed["generation"].as_i64() > moved["generation"].as_i64());
    let preview = s.preview(&[cycle], 3600).await;
    let summary = &preview["cycles"][0]["upstream"];
    assert_eq!(summary["status"], "no_match", "{summary}");
    assert_eq!(summary["matched_count"], 0);
    assert_eq!(summary["upstream_only_count"], 1);
    assert_eq!(summary["upstream_only_amount"], "1.8");
    assert_eq!(
        s.rows(
            "SELECT generation,COUNT(*) AS n FROM upstream_records WHERE account_id=600 GROUP BY generation ORDER BY generation"
        )
        .await,
        vec![
            json!({"generation": created["generation"], "n": 4}),
            json!({"generation": renamed["generation"], "n": 1}),
        ]
    );
    assert!(other.requests().is_empty());
    // Switching back to the first token is still a new generation with its own coverage.
    let back = s
        .put_source(
            600,
            source_body(&renamed["version"], "new_api", &feed.base, json!("1")),
        )
        .await;
    assert!(back["generation"].as_i64() > renamed["generation"].as_i64());
    assert!(back["covered_until"].is_null());

    // Import-only sources hold no credential and may move freely.
    let import_only = s
        .put_source(
            700,
            source_body(&Value::Null, "new_api", &feed.base, Value::Null),
        )
        .await;
    let relocated = s
        .put_source(
            700,
            source_body(&import_only["version"], "new_api", &other.base, Value::Null),
        )
        .await;
    assert_eq!(relocated["has_credential"], false);

    // Versions and generations are never reused after a delete.
    s.ok(
        Method::DELETE,
        "upstream-sources/700",
        json!({"version": relocated["version"]}),
    )
    .await;
    let recreated = s
        .put_source(
            700,
            with_credential(
                source_body(&Value::Null, "new_api", &feed.base, Value::Null),
                TOKEN,
            ),
        )
        .await;
    assert!(recreated["version"].as_i64() > relocated["version"].as_i64());
    assert!(recreated["generation"].as_i64() > relocated["generation"].as_i64());
    for (method, body) in [
        (Method::DELETE, json!({"version": relocated["version"]})),
        (
            Method::PUT,
            source_body(&relocated["version"], "new_api", &feed.base, Value::Null),
        ),
    ] {
        let (status, _) = s.write(method, "upstream-sources/700", body).await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
}

#[tokio::test]
async fn fetches_started_before_a_source_change_are_discarded() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| {
        account_600_feed(&s.clock, f);
        f.delay_ms = 300;
    });
    let created = s.new_api_source(600, &feed).await;
    s.create_cycle(600, "315.00", 0).await;
    let service = &s.harness.app.service;
    let (upstream, store) = (service.upstream.clone(), service.store.clone());
    let pending = tokio::spawn(async move { upstream.refresh(&store, 600).await });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !feed
        .requests()
        .iter()
        .any(|r| r.starts_with("/api/log/self"))
    {
        assert!(std::time::Instant::now() < deadline, "fetch never started");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    s.put_source(
        600,
        source_body(&created["version"], "new_api", &feed.base, json!("2")),
    )
    .await;
    assert!(pending.await.unwrap().is_ok());
    assert!(s.rows("SELECT * FROM upstream_records").await.is_empty());
    assert!(
        s.rows("SELECT * FROM upstream_state")
            .await
            .iter()
            .all(|row| row["covered_until"].is_null())
    );
}

fn edge_upstream(request_id: &str, created_at: i64, model: &str) -> Value {
    let mut row = consumption(request_id, created_at, 500_000, 7, 8, json!({}));
    row["model_name"] = json!(model);
    row
}

#[tokio::test]
async fn deductions_next_to_a_cycle_boundary_are_matched_once() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| {
        f.consumption = vec![
            edge_upstream("up-u", s.clock.unix(EDGE - 1), "edge-model"),
            edge_upstream("up-u2", s.clock.unix(EDGE - 1), "edge-model-2"),
        ];
    });
    s.new_api_source(1100, &feed).await;
    let cycle = s.create_cycle(1100, "10.00", 0).await;
    // Window before the boundary: `up-u` fits a record on each side, so it is
    // ambiguous; `up-u2` belongs to the record just after the boundary.
    let before = s.preview(&[cycle], EDGE).await;
    let summary = &before["cycles"][0]["upstream"];
    assert_eq!(summary["matched_count"], 0, "{summary}");
    assert_eq!(summary["unmatched_local_count"], 2);
    assert_eq!(summary["upstream_only_count"], 1);
    assert_eq!(summary["upstream_only_amount"], "1");

    // The adjacent window starting at the boundary sees the same candidates.
    let (_, detail) = s.harness.get(&s.admin, &format!("cycles/{cycle}")).await;
    s.ok(
        Method::PATCH,
        &format!("cycles/{cycle}"),
        json!({
            "account_id": 1100, "name": "Upstream 1100", "cost": "10.00", "creditor_id": 2,
            "start": s.clock.at(EDGE), "start_mode": "exact", "cost_kind": "exact",
            "cost_source": "upstream_feed", "version": detail["cycle"]["version"],
        }),
    )
    .await;
    let after = s.preview(&[cycle], 3600).await;
    let calc = &after["cycles"][0];
    assert_eq!(calc["upstream"]["matched_count"], 1, "{calc}");
    assert_eq!(calc["upstream"]["matched_upstream_amount"], "1");
    assert_eq!(calc["upstream"]["unmatched_local_count"], 1);
    assert_eq!(calc["upstream"]["upstream_only_count"], 0);
    assert_eq!(allocation(calc, 4)["upstream_amount"], "1");
    assert_eq!(allocation(calc, 3)["upstream_amount"], "0");
}

#[tokio::test]
async fn shifted_or_mislabelled_pages_never_advance_coverage() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| {
        for n in 0..150 {
            f.consumption.push(consumption(
                &format!("p-{n:03}"),
                s.clock.unix(400 + n),
                1_000,
                1,
                1,
                json!({}),
            ));
        }
    });
    s.new_api_source(600, &feed).await;
    s.create_cycle(600, "1.00", 0).await;
    for fault in ["shift", "label"] {
        feed.with(|f| {
            f.shift_pages = fault == "shift";
            f.wrong_page = fault == "label";
        });
        assert!(!s.refresh(600).await, "{fault}");
        let state = current_state(&s, 600).await;
        assert_eq!(state["last_error_code"], "incomplete_pages", "{fault}");
        assert!(state["covered_until"].is_null());
        assert!(s.rows("SELECT * FROM upstream_records").await.is_empty());
    }
    feed.with(|f| {
        f.shift_pages = false;
        f.wrong_page = false;
    });
    assert!(s.refresh(600).await);
    assert_eq!(s.rows("SELECT * FROM upstream_records").await.len(), 150);
}

#[tokio::test]
async fn oversized_windows_are_split_until_they_fit() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let dense = FakeUpstream::start().await;
    feed.with(|f| {
        for (n, offset) in [100, 900, 1700, 2500].into_iter().enumerate() {
            f.consumption.push(consumption(
                &format!("w-{n}"),
                s.clock.unix(offset),
                1_000,
                1,
                1,
                json!({}),
            ));
        }
        f.refunds = vec![refund("w-0", s.clock.unix(2600), 500)];
        f.cap_window = Some(600);
    });
    dense.with(|f| {
        f.consumption = vec![consumption(
            "d-0",
            s.clock.unix(100),
            1_000,
            1,
            1,
            json!({}),
        )];
        f.cap_window = Some(30);
    });
    s.new_api_source(600, &feed).await;
    s.new_api_source(900, &dense).await;
    s.create_cycle(600, "1.00", 0).await;
    s.create_cycle(900, "1.00", 0).await;

    assert!(s.refresh(600).await);
    assert_eq!(s.rows("SELECT * FROM upstream_records").await.len(), 4);
    assert_eq!(s.rows("SELECT * FROM upstream_refunds").await.len(), 1);
    let windows: std::collections::BTreeSet<String> = feed
        .requests()
        .into_iter()
        .filter(|r| r.starts_with("/api/log/self") && r.contains("type=2"))
        .collect();
    assert!(windows.len() > 4, "{windows:?}");
    assert!(!current_state(&s, 600).await["covered_until"].is_null());

    // Windows never shrink below a minute; a listing still too large there fails.
    assert!(!s.refresh(900).await);
    let state = current_state(&s, 900).await;
    assert_eq!(state["last_error_code"], "window_too_large");
    assert!(state["covered_until"].is_null());
}

#[tokio::test]
async fn api_precision_wins_over_csv_rounding_in_either_order() {
    let s = setup().await;
    let first = FakeUpstream::start().await;
    let second = FakeUpstream::start().await;
    for (feed, request) in [(&first, "req-b"), (&second, "zero-1")] {
        feed.with(|f| {
            f.per_unit = Some(300_000);
            f.consumption = vec![consumption(
                request,
                s.clock.unix(119),
                1_000,
                10,
                20,
                json!({}),
            )];
            f.refunds = vec![refund(request, s.clock.unix(3000), 100)];
        });
    }
    let csv = |request: &str| {
        format!(
            "{}\n\"{}\",\"消耗\",\"1\",\"g\",\"fixture-model\",\"是\",\"10\",\"20\",\"0\",\"0\",\"$0.003333\",\"1s\",\"\",\"{request}\",\"\"\n\"{}\",\"退款\",\"1\",\"g\",\"fixture-model\",\"否\",\"0\",\"0\",\"0\",\"0\",\"$0.000333\",\"\",\"\",\"{request}\",\"\"\n",
            csv_header(),
            local_time(s.clock.unix(119)),
            local_time(s.clock.unix(3000)),
        )
    };
    s.new_api_source(600, &first).await;
    s.new_api_source(900, &second).await;
    s.create_cycle(600, "1.00", 0).await;
    s.create_cycle(900, "1.00", 0).await;

    // API first: the CSV import keeps the full-precision values.
    assert!(s.refresh(600).await);
    let summary = import(&s, 600, &csv("req-b"), None).await.unwrap();
    assert_eq!(
        summary["consumption"],
        json!({"inserted":0,"updated":0,"unchanged":1})
    );
    assert_eq!(summary["refunds"], json!({"inserted":0,"duplicate":1}));
    // CSV first: the API values replace the rounded ones.
    let summary = import(&s, 900, &csv("zero-1"), None).await.unwrap();
    assert_eq!(summary["consumption"]["inserted"], 1);
    assert_eq!(summary["refunds"]["inserted"], 1);
    assert_eq!(
        s.rows("SELECT amount,origin FROM upstream_records WHERE account_id=900")
            .await,
        vec![json!({"amount":"0.003333","origin":"csv"})]
    );
    assert!(s.refresh(900).await);

    for account in [600, 900] {
        let record = &s
            .rows(&format!(
                "SELECT amount,origin FROM upstream_records WHERE account_id={account}"
            ))
            .await[0];
        let amount = record["amount"].as_str().unwrap();
        assert!(amount.starts_with("0.0033333333"), "{amount}");
        assert_eq!(record["origin"], "api");
        let refunds = s
            .rows(&format!(
                "SELECT refund_amount,origin FROM upstream_refunds WHERE account_id={account}"
            ))
            .await;
        assert_eq!(refunds.len(), 1, "{refunds:?}");
        let amount = refunds[0]["refund_amount"].as_str().unwrap();
        assert!(amount.starts_with("0.0003333333"), "{amount}");
        assert_eq!(refunds[0]["origin"], "api");
    }
}

#[tokio::test]
async fn csv_import_follows_the_source_token_filter() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    s.put_source(
        600,
        source_body(&Value::Null, "new_api", &feed.base, json!("1")),
    )
    .await;
    let mixed = SAMPLE_CSV.replace(
        "\"2026-12-18 10:36:35\",\"消耗\",\"1\"",
        "\"2026-12-18 10:36:35\",\"消耗\",\"2\"",
    );
    let summary = import(&s, 600, &mixed, None).await.unwrap();
    assert_eq!(summary["consumption"]["inserted"], 1);
    assert_eq!(summary["ignored"], 4);
    let without_token = "\"时间\",\"类型\",\"模型\",\"输入 Token\",\"输出 Token\",\"缓存读取\",\"缓存写入\",\"费用\",\"请求 ID\"\n\"2026-12-18 10:00:00\",\"消耗\",\"m\",\"1\",\"1\",\"0\",\"0\",\"$0.1\",\"t-1\"\n";
    let error = import(&s, 600, without_token, None).await.unwrap_err();
    assert_eq!(error.message, "CSV 缺少必要字段：令牌");
    // Without a token filter the column is not needed.
    s.put_source(
        700,
        source_body(&Value::Null, "new_api", &feed.base, Value::Null),
    )
    .await;
    assert_eq!(
        import(&s, 700, without_token, None).await.unwrap()["consumption"]["inserted"],
        1
    );
}

#[tokio::test]
async fn rate_span_gaps_use_sub_second_precision() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    rate_source(&s, 800, &feed).await;
    // 300.8 seconds apart: whole seconds would say 300 and wrongly extend the span.
    for observed in [
        s.clock.at(30).replace(".000000+00:00", ".100000Z"),
        s.clock.at(330).replace(".000000+00:00", ".900000Z"),
    ] {
        feed.with(|f| f.rate = Some(rate_body(observed)));
        assert!(s.refresh(800).await);
    }
    assert_eq!(s.rows("SELECT * FROM upstream_rate_spans").await.len(), 2);
}

#[tokio::test]
async fn settlement_version_checks_cover_only_cycles_that_can_use_a_feed() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| f.rate = Some(rate_body(s.clock.at(30))));
    rate_source(&s, 800, &feed).await;
    assert!(s.refresh(800).await);
    let service = &s.harness.app.service;
    let actor = json!({"id": 1, "name": "Fixture Admin", "role": "admin"});
    let settle = async |payload: Value, change: &str| {
        let prepared = service.prepare_settlement(&actor, &payload).await.unwrap();
        s.execute(change).await;
        service
            .mutate(
                &actor,
                &uuid::Uuid::new_v4().to_string(),
                "settle",
                &payload,
                prepared,
                None,
            )
            .await
    };

    // A cycle split by local proportions ignores feed progress (e.g. an equal-rate span extension).
    let local = s.create_cycle(800, "10.00", 0).await;
    let (status, _) = s.edit_basis(local, 800, "10.00", "manual").await;
    assert_eq!(status, StatusCode::OK);
    let preview = s.preview(&[local], 3600).await;
    settle(
        json!({"preview_id": preview["id"]}),
        "UPDATE upstream_state SET version=version+1 WHERE account_id=800",
    )
    .await
    .unwrap();
    assert_eq!(
        s.rows("SELECT version FROM upstream_state WHERE account_id=800")
            .await
            .len(),
        1
    );

    // A cycle that can use a feed notices a source added while it was being settled.
    let open = s.create_cycle(700, "10.00", -3600).await;
    let preview = s.preview(&[open], 3600).await;
    let error = settle(
        json!({"preview_id": preview["id"]}),
        "INSERT INTO upstream_sources(account_id,kind,base_url,version,generation,created_at,updated_at) \
         VALUES(700,'new_api','https://example.invalid',999,999,'2026-12-18T00:00:00.000000+00:00','2026-12-18T00:00:00.000000+00:00')",
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, 409);
    assert_eq!(error.message, "上游实扣记录已更新，请重新预览");
}

#[tokio::test]
async fn clearing_a_bill_without_a_source_keeps_the_cycle_ready_for_a_later_feed() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let cycle = s.create_cycle(700, "10.00", -3600).await;
    let version = s.preview(&[cycle], 3600).await["cycles"][0]["cycle"]["version"].clone();
    let csv = format!(
        "Time,Billed Cost,Model,Input Tokens,Output Tokens,Cache Read Tokens,Cache Creation Tokens,Request ID\n{},5.00,fixture-model,10,20,0,0,anchor-1\n",
        s.clock.at(-3600)
    );
    let bill = s
        .ok(
            Method::POST,
            &format!("cycles/{cycle}/bill-previews"),
            json!({"version": version, "end": s.clock.at(3600), "allocation_mode": "matched_only", "csv": csv}),
        )
        .await;
    s.ok(
        Method::POST,
        &format!("cycles/{cycle}/bill-confirm"),
        json!({"version": version, "preview_id": bill["id"]}),
    )
    .await;
    let (status, _) = s.edit_basis(cycle, 700, "10.00", "manual").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        s.rows(&format!(
            "SELECT upstream_basis FROM cycles WHERE id={cycle}"
        ))
        .await[0]["upstream_basis"],
        "auto"
    );
    s.new_api_source(700, &feed).await;
    let preview = s.preview(&[cycle], 3600).await;
    assert!(preview["cycles"][0]["bill"].is_null());
    assert_eq!(preview["cycles"][0]["upstream"]["basis"], "auto");
    assert_eq!(preview["cycles"][0]["upstream"]["status"], "no_match");
}

#[tokio::test]
async fn each_source_polls_on_its_own_schedule() {
    let s = setup().await;
    let failing = FakeUpstream::start().await;
    let healthy = FakeUpstream::start().await;
    healthy.with(|f| f.rate = Some(rate_body(s.clock.at(30))));
    rate_source(&s, 800, &failing).await;
    rate_source(&s, 900, &healthy).await;
    let service = &s.harness.app.service;
    let started = service.upstream.tick(&service.store).await.unwrap();
    assert_eq!(started.len(), 2);
    for task in started {
        task.await.unwrap();
    }
    assert_eq!(current_state(&s, 800).await["last_error_code"], "http_5xx");
    let healthy_state = current_state(&s, 900).await;
    assert!(healthy_state["last_error_code"].is_null());
    assert!(!healthy_state["last_success_at"].is_null());
    // Neither source is due again right away, whatever the other one did.
    assert!(
        service
            .upstream
            .tick(&service.store)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn oversized_bodies_without_length_are_cut_off() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| f.huge_status = true);
    s.new_api_source(600, &feed).await;
    s.create_cycle(600, "1.00", 0).await;
    assert!(!s.refresh(600).await);
    assert_eq!(current_state(&s, 600).await["last_error_code"], "too_large");
}
