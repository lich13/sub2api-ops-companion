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
use settlement::{UpstreamAccount, store, time, upstream};
use support::{
    host::FakeHost,
    http::{HttpHarness, Session, default_fake_auth},
    legacy::edit_source,
};
use tempfile::TempDir;
use tokio::net::TcpListener;

const TOKEN: &str = "feed-token-0001";
/// A second token the fake new-api also accepts.
const OTHER_TOKEN: &str = "feed-token-0002";
const API_KEY: &str = "sk-feed-key-0001";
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
    /// Behave like a sub2api upstream: no new-api `/api/status`.
    sub2api: bool,
    /// `/v1/usage` daily rows.
    daily: Vec<Value>,
    /// Answer key-mode listings with 429 and `Retry-After`.
    limit_key: bool,
    /// Answer `/api/status` with this status code and body instead.
    status_failure: Option<(StatusCode, Value)>,
    /// Leave `success` out of the `/api/status` body.
    bare_status: bool,
    /// Refuse the access token with `success: false` and an auth message (HTTP 200).
    deny_logs: bool,
    /// Answer `/v1/usage` with 503.
    fail_daily: bool,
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
            .route("/api/log/token", get(key_logs))
            .route("/v1/sub2api/billing", get(billing))
            .route("/v1/usage", get(usage))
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
    async fn sub2api() -> Self {
        let upstream = Self::start().await;
        upstream.with(|f| f.sub2api = true);
        upstream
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
    let (huge, per_unit, sub2api, failure, bare) = {
        let mut feed = feed.lock().unwrap();
        feed.requests.push(uri.to_string());
        (
            feed.huge_status,
            feed.per_unit.unwrap_or(QUOTA_PER_UNIT),
            feed.sub2api,
            feed.status_failure.clone(),
            feed.bare_status,
        )
    };
    if sub2api {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some((code, body)) = failure {
        return (code, Json(body)).into_response();
    }
    if bare {
        return Json(json!({"data":{"quota_per_unit":per_unit}})).into_response();
    }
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
    if !bearer(headers, TOKEN) && !bearer(headers, OTHER_TOKEN) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"success":false})));
    }
    if feed.deny_logs {
        return (
            StatusCode::OK,
            Json(json!({"success":false,"message":"无权进行此操作，access token 无效"})),
        );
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

/// new-api key mode: the key's latest consumption rows, newest first, at most 1000.
async fn key_logs(State(feed): State<Shared>, uri: Uri, headers: HeaderMap) -> Response {
    let (delay, response) = {
        let mut feed = feed.lock().unwrap();
        (feed.delay_ms, list_key_logs(&mut feed, &uri, &headers))
    };
    if delay > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
    }
    response
}

fn list_key_logs(feed: &mut Feed, uri: &Uri, headers: &HeaderMap) -> Response {
    feed.requests.push(uri.to_string());
    if feed.limit_key {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "30")],
            Json(json!({})),
        )
            .into_response();
    }
    if !bearer(headers, API_KEY) {
        return (StatusCode::UNAUTHORIZED, Json(json!({"success":false}))).into_response();
    }
    let mut items = feed.consumption.clone();
    items.sort_by_key(|item| std::cmp::Reverse(item["created_at"].as_i64().unwrap()));
    items.truncate(1000);
    Json(json!({"success":true,"message":"","data":items})).into_response()
}

async fn usage(
    State(feed): State<Shared>,
    uri: Uri,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    let mut feed = feed.lock().unwrap();
    feed.requests.push(uri.to_string());
    if !bearer(&headers, RATE_KEY) {
        return (StatusCode::UNAUTHORIZED, Json(json!({})));
    }
    if feed.fail_daily {
        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
    }
    (StatusCode::OK, Json(json!({"daily_usage": feed.daily})))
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
            account(1200, None),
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
            usage(clock, 51, 1200, 2, "3", 60, "tie-day", 0),
            usage(clock, 52, 1200, 3, "2", 600, "tie-span", 0),
            edge(clock.at(EDGE - 3), 42, 2, "edge-model", "edge-0"),
            edge(clock.at(EDGE).replace(".000000+", ".200000+"), 43, 3, "edge-model", "edge-1"),
            edge(clock.at(EDGE).replace(".000000+", ".400000+"), 44, 4, "edge-model-2", "edge-2"),
        ],
        "cleanups": [],
    })
}

/// Upstream rows for account 600: two ID matches (one Anthropic, one refunded),
/// one token fallback with OpenAI cache semantics and one upstream-only row.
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
    feed.refunds = vec![refund("req-b", clock.unix(3000), 500_000)];
}

struct Setup {
    clock: Clock,
    harness: HttpHarness,
    admin: Session,
    host: Arc<FakeHost>,
}

async fn setup() -> Setup {
    let clock = Clock::new();
    let harness = HttpHarness::with_source(local_source(&clock)).await;
    let admin = harness.login("fixture-admin-token", 1).await;
    Setup {
        clock,
        harness,
        admin,
        host: Arc::default(),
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
    /// List an account in the fake Sub2Ops, replacing an earlier entry.
    fn list(&self, account: i64, base: &str, api_key: &str, access_token: Option<&str>) {
        self.unlist(account);
        self.host.accounts.lock().unwrap().push(UpstreamAccount {
            account_id: account,
            base_url: base.to_owned(),
            api_key: api_key.to_owned(),
            access_token: access_token.map(str::to_owned),
        });
    }
    fn unlist(&self, account: i64) {
        self.host
            .accounts
            .lock()
            .unwrap()
            .retain(|a| a.account_id != account);
    }
    async fn try_discover(&self) -> settlement::error::Result<Value> {
        let service = &self.harness.app.service;
        service
            .upstream
            .discover(&service.store, self.host.as_ref())
            .await
    }
    async fn discover(&self) -> Value {
        self.try_discover().await.unwrap()
    }
    async fn source(&self, account: i64) -> Value {
        self.rows(&format!(
            "SELECT kind,base_url,auth,credential,access_token,token_origin,enabled,version,generation FROM upstream_sources WHERE account_id={account}"
        ))
        .await
        .into_iter()
        .next()
        .unwrap_or(Value::Null)
    }
    async fn discovery(&self, account: i64) -> Value {
        let (_, view) = self.harness.get(&self.admin, "operations/status").await;
        view["upstream_sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["account_id"] == account)
            .cloned()
            .unwrap_or(Value::Null)
    }
    /// A new-api account listed with token and key and found by discovery, which
    /// only looks at root accounts with an open cycle: create the cycle first.
    async fn new_api_source(&self, account: i64, upstream: &FakeUpstream) -> Value {
        self.list(account, &upstream.base, API_KEY, Some(TOKEN));
        self.discover().await;
        let source = self.source(account).await;
        assert_eq!(source["kind"], "new_api", "{source}");
        source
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

/// The listed row of an account without an enabled source: nothing but its state.
fn unused(account: i64, discovery: &str) -> Value {
    json!({
        "account_id": account, "account_name": format!("Upstream fixture {account}"),
        "kind": null, "auth": null, "discovery": discovery, "discovery_error": null,
        "origin": null, "generation": null, "covered_from": null, "covered_until": null,
        "covered_all": false, "last_success_at": null, "last_error_code": null,
        "latest_rate": null, "latest_record_at": null, "refunds_available": false,
        "daily_days": null, "checked_at": null,
    })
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
async fn discovery_identifies_upstreams_and_never_exposes_credentials() {
    let s = setup().await;
    let newapi = FakeUpstream::start().await;
    let rate = FakeUpstream::sub2api().await;
    rate.with(|f| f.rate = Some(rate_body(s.clock.at(30))));
    for account in [600, 700, 800, 900] {
        s.create_cycle(account, "1.00", 0).await;
    }
    s.list(600, &format!("{}/v1/", newapi.base), API_KEY, Some(TOKEN));
    // A child account is never in scope; 700 is in scope but not listed.
    s.list(601, &newapi.base, API_KEY, None);
    s.list(800, &rate.base, RATE_KEY, None);
    // Neither protocol accepts this key: unsupported, not an error.
    s.list(900, &rate.base, "sk-unknown-0001", None);

    *s.host.listing_error.lock().unwrap() = Some("db_query");
    let error = s.try_discover().await.unwrap_err();
    assert_eq!(error.status, 503);
    assert!(s.rows("SELECT * FROM upstream_sources").await.is_empty());
    let (_, status_view) = s.harness.get(&s.admin, "operations/status").await;
    assert_eq!(
        status_view["upstream_companion"]["last_error_code"],
        "db_query"
    );
    // Nothing is known about any account in scope yet.
    assert_eq!(status_view["upstream_sources"], json!([]));

    *s.host.listing_error.lock().unwrap() = None;
    let counts = s.discover().await;
    assert_eq!(
        counts,
        json!({"listed": 4, "statuses": {"ok": 2, "unsupported": 1}})
    );
    let (_, status_view) = s.harness.get(&s.admin, "operations/status").await;
    assert!(status_view["upstream_companion"]["last_error_code"].is_null());
    assert_eq!(status_view["upstream_companion"]["accounts"], 4);
    let sources = status_view["upstream_sources"].as_array().unwrap();
    assert_eq!(
        sources
            .iter()
            .map(|r| r["account_id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        // 700 is no API key account: it never has a source.
        [600, 800, 900]
    );
    for row in sources {
        let mut keys: Vec<&str> = row
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "account_id",
                "account_name",
                "auth",
                "checked_at",
                "covered_all",
                "covered_from",
                "covered_until",
                "daily_days",
                "discovery",
                "discovery_error",
                "generation",
                "kind",
                "last_error_code",
                "last_success_at",
                "latest_rate",
                "latest_record_at",
                "origin",
                "refunds_available",
            ]
        );
    }
    let found = &sources[0];
    assert_eq!(found["account_name"], "Upstream fixture 600");
    assert_eq!(found["kind"], "new_api");
    assert_eq!(found["auth"], "access_token");
    // Identified and enabled, but nothing has been read yet.
    assert_eq!(found["discovery"], "pending");
    assert_eq!(found["origin"], newapi.base);
    assert_eq!(found["refunds_available"], true);
    assert!(found["daily_days"].is_null());
    assert!(found["generation"].is_i64());
    assert!(!found["checked_at"].is_null());
    let rated = &sources[1];
    assert_eq!(rated["kind"], "sub2api_rate");
    assert_eq!(rated["auth"], "api_key");
    assert_eq!(rated["refunds_available"], false);
    assert_eq!(rated["daily_days"], 0);
    let unsupported = &sources[2];
    assert_eq!(unsupported["discovery"], "unsupported");
    assert!(unsupported["kind"].is_null() && unsupported["auth"].is_null());
    assert!(unsupported["generation"].is_null());
    assert!(unsupported["discovery_error"].is_null());
    assert_eq!(unsupported["origin"], rate.base);
    // The `/v1` suffix stays on the stored address; new-api paths drop it.
    assert_eq!(
        s.source(600).await["base_url"],
        format!("{}/v1", newapi.base)
    );
    assert!(newapi.requests().iter().any(|r| r == "/api/status"));
    assert!(newapi.requests().iter().all(|r| !r.starts_with("/v1/")));

    let secrets = [TOKEN, API_KEY, RATE_KEY, "sk-unknown-0001"];
    let mut texts = vec![status_view.to_string()];
    for table in [
        "upstream_sources",
        "upstream_discovery",
        "audit",
        "requests",
    ] {
        for row in s.rows(&format!("SELECT * FROM {table}")).await {
            texts.push(row.to_string());
        }
    }
    for text in &texts {
        for secret in secrets {
            assert!(!text.contains(secret), "{text}");
        }
    }
    let stored = s.source(600).await;
    assert!(stored["credential"].is_string() && stored["access_token"].is_string());

    // Sources are no longer edited by hand.
    for method in [Method::PUT, Method::DELETE] {
        let (status, _) = s
            .write(method, "upstream-sources/600", json!({"version": 1}))
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let payer = s.harness.login("fixture-payer-token", 3).await;
    let (status, _) = s.harness.get(&payer, "operations/status").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn accounts_out_of_scope_are_left_alone_and_resume_where_they_stopped() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let grouped = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    let cycle = s.create_cycle(600, "315.00", 0).await;
    s.ok(
        Method::POST,
        "vendors",
        json!({
            "name": "Upstream group", "cost": "6.00", "creditor_id": 2,
            "account_ids": [900], "start": s.clock.at(0), "start_mode": "exact",
        }),
    )
    .await;
    s.list(900, &grouped.base, API_KEY, Some(TOKEN));
    s.new_api_source(600, &feed).await;
    // Accounts without an open cycle, and members of an account group, are neither
    // probed nor listed.
    assert!(grouped.requests().is_empty());
    assert!(s.source(900).await.is_null());
    let listed = || async {
        let (_, view) = s.harness.get(&s.admin, "operations/status").await;
        view["upstream_sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["account_id"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed().await, [600]);

    // Settled without a renewal: off the list at once, no longer polled, and only
    // the discovery outcome is dropped.
    let preview = s.preview(&[cycle], 3600).await;
    let settled = s
        .ok(
            Method::POST,
            "settlements",
            json!({"preview_id": preview["id"]}),
        )
        .await;
    assert!(listed().await.is_empty());
    let stored = || async {
        let mut rows = Vec::new();
        for table in [
            "upstream_sources",
            "upstream_generations",
            "upstream_state",
            "upstream_records",
            "upstream_refunds",
        ] {
            rows.push(s.rows(&format!("SELECT * FROM {table}")).await);
        }
        rows
    };
    let before = stored().await;
    let sent = feed.requests().len();
    s.discover().await;
    s.harness.app.service.upstream_tick().await.unwrap();
    assert_eq!(feed.requests().len(), sent);
    assert_eq!(stored().await, before);
    assert_eq!(before[0][0]["enabled"], 1);
    assert!(s.rows("SELECT * FROM upstream_discovery").await.is_empty());

    // Reopened: the same source goes on from the coverage it had.
    let settlement = &settled["settlements"][0]["settlement_id"];
    s.ok(
        Method::POST,
        &format!("settlements/{settlement}/void"),
        json!({}),
    )
    .await;
    assert_eq!(listed().await, [600]);
    s.discover().await;
    assert_eq!(stored().await, before);
    let found = s.discovery(600).await;
    assert_eq!(found["discovery"], "ok");
    assert_eq!(found["covered_from"], s.clock.at(-120));
    let service = &s.harness.app.service;
    let polls = service.upstream.tick(&service.store).await.unwrap();
    assert_eq!(polls.len(), 1);
}

#[tokio::test]
async fn sources_not_in_use_show_nothing_of_what_they_read_before() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let other = FakeUpstream::sub2api().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    let cycle = s.create_cycle(600, "315.00", 0).await;
    let created = s.new_api_source(600, &feed).await;
    s.preview(&[cycle], 3600).await;
    let used = s.discovery(600).await;
    assert_eq!(used["discovery"], "ok");
    assert!(!used["latest_record_at"].is_null() && !used["last_success_at"].is_null());

    // An address that cannot be used stops the source; the old one is not read on.
    s.list(600, "http://ai.example.invalid", API_KEY, Some(TOKEN));
    s.discover().await;
    assert_eq!(s.source(600).await["enabled"], 0);
    let mut expected = unused(600, "error");
    expected["discovery_error"] = json!("invalid_base_url");
    let mut found = s.discovery(600).await;
    assert!(!found["checked_at"].take().is_null());
    assert_eq!(found, expected);
    let sent = feed.requests().len();
    s.harness.app.service.upstream_tick().await.unwrap();
    assert_eq!(feed.requests().len(), sent);

    // No longer a known kind of upstream: only the address just tried is shown.
    s.list(600, &other.base, "sk-unknown-0001", None);
    s.discover().await;
    let mut expected = unused(600, "unsupported");
    expected["origin"] = json!(other.base);
    let mut found = s.discovery(600).await;
    assert!(!found["checked_at"].take().is_null());
    assert_eq!(found, expected);

    // The usable address again: the same feed with everything it had read.
    s.list(600, &feed.base, API_KEY, Some(TOKEN));
    s.discover().await;
    assert_eq!(s.source(600).await["generation"], created["generation"]);
    let back = s.discovery(600).await;
    for key in [
        "discovery",
        "origin",
        "covered_from",
        "covered_until",
        "last_success_at",
        "latest_record_at",
    ] {
        assert_eq!(back[key], used[key], "{key}");
    }

    // Deleted upstream with its cycle still open: listed, stopped, and empty.
    let mut source = local_source(&s.clock);
    source["accounts"][0]["deleted"] = json!(true);
    s.harness.write_source(&source);
    s.harness.app.service.sync(true).await.unwrap();
    s.unlist(600);
    s.discover().await;
    assert_eq!(s.source(600).await["enabled"], 0);
    let mut expected = unused(600, "disabled");
    expected["discovery_error"] = json!("not_listed");
    assert_eq!(s.discovery(600).await, expected);
}

#[tokio::test]
async fn opening_a_cycle_asks_for_discovery_at_once() {
    use futures_util::FutureExt;
    let s = setup().await;
    let asked = || {
        s.harness
            .app
            .discovery_wake
            .notified()
            .now_or_never()
            .is_some()
    };
    let cycle = s.create_cycle(700, "10.00", -3600).await;
    assert!(asked());
    let preview = s.preview(&[cycle], 0).await;
    let settled = s
        .ok(
            Method::POST,
            "settlements",
            json!({"preview_id": preview["id"]}),
        )
        .await;
    s.ok(
        Method::PUT,
        "accounts/600/free",
        json!({"name": "Upstream 600"}),
    )
    .await;
    assert!(!asked());
    s.ok(
        Method::POST,
        "accounts/600/upgrade-paid",
        json!({"name": "Upstream 600", "cost": "1.00", "creditor_id": 2, "version": 1}),
    )
    .await;
    assert!(asked());
    let settlement = &settled["settlements"][0]["settlement_id"];
    s.ok(
        Method::POST,
        &format!("settlements/{settlement}/void"),
        json!({}),
    )
    .await;
    assert!(asked());
}

/// Opening a cycle only asks the background for discovery; a preview right after
/// it must not fall back to local consumption because that round has not run.
#[tokio::test]
async fn a_new_account_is_identified_before_its_first_preview() {
    let clock = Clock::new();
    let host = Arc::new(FakeHost::default());
    let router = Router::new().route("/api/v1/auth/me", get(default_fake_auth));
    let (harness, _service) =
        HttpHarness::embedded(local_source(&clock), router, host.clone(), |_| {}).await;
    harness.app.service.sync(true).await.expect("fixture sync");
    let admin = harness.login("fixture-admin-token", 1).await;
    let s = Setup {
        clock,
        harness,
        admin,
        host,
    };
    let feed = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    let cycle = s.create_cycle(600, "315.00", 0).await;

    // Not listed: nothing to ask, the split follows local consumption.
    let preview = s.preview(&[cycle], 3600).await;
    assert!(preview["cycles"][0]["upstream"].is_null());
    assert!(feed.requests().is_empty());

    s.list(600, &feed.base, API_KEY, Some(TOKEN));
    assert!(s.source(600).await.is_null());
    let preview = s.preview(&[cycle], 3600).await;
    let summary = &preview["cycles"][0]["upstream"];
    assert_eq!(summary["status"], "partial", "{preview}");
    assert_eq!(summary["matched_count"], 3);
}

#[tokio::test]
async fn new_api_feed_weights_partial_matches_and_freezes_the_settlement_snapshot() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    let cycle = s.create_cycle(600, "315.00", 0).await;
    s.new_api_source(600, &feed).await;

    let preview = s.preview(&[cycle], 3600).await;
    let calc = &preview["cycles"][0];
    let summary = &calc["upstream"];
    assert_eq!(summary["kind"], "new_api");
    assert_eq!(summary["label"], "上游实扣");
    assert_eq!(summary["status"], "partial", "{calc}");
    assert_eq!(summary["basis"], "auto");
    assert_eq!(summary["available"], true);
    assert_eq!(summary["auth"], "access_token");
    assert_eq!(summary["refunds_available"], true);
    assert_eq!(summary["tool_amount"], "0");
    assert_eq!(summary["tool_count"], 0);
    assert_eq!(summary["daily_matched_count"], 0);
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
        assert_eq!(row["tool_amount"], "0", "{row}");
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
    assert!(log_requests.iter().all(|r| !r.contains("token_name")));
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
    let cycle = s.create_cycle(600, "315.00", 0).await;
    s.new_api_source(600, &feed).await;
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
        "UPDATE upstream_state SET covered_until='{0}',refund_until='{0}' WHERE account_id=600",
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
    let cycle = s.create_cycle(600, "315.00", 0).await;
    s.new_api_source(600, &feed).await;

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
        "UPDATE upstream_state SET covered_until='{0}',refund_until='{0}' WHERE account_id=600",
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
        "UPDATE upstream_state SET covered_from='{0}',refund_from='{0}' WHERE account_id=600",
        s.clock.at(100)
    ))
    .await;
    let backfilled = s.preview(&[cycle], 3600).await;
    assert_eq!(backfilled["cycles"][0]["upstream"]["status"], "partial");
    assert_eq!(
        s.rows("SELECT covered_from FROM upstream_state WHERE account_id=600")
            .await[0]["covered_from"],
        s.clock.at(-120)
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
    let cycle = s.create_cycle(600, "315.00", 0).await;
    s.new_api_source(600, &feed).await;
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
        "UPDATE upstream_state SET covered_until='{0}',refund_until='{0}' WHERE account_id=600",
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
    let feed = FakeUpstream::sub2api().await;
    let cycle = s.create_cycle(800, "10.00", 0).await;
    rate_source(&s, 800, &feed).await;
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
    assert!(feed.requests().iter().all(|r| {
        ["/api/status", "/v1/sub2api/billing", "/v1/usage"]
            .iter()
            .any(|path| r.starts_with(path))
    }));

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
    let none = s.create_cycle(700, "10.00", -3600).await;
    let zeroed = s.create_cycle(600, "90.00", 0).await;
    let stuck = s.create_cycle(900, "10.00", 0).await;
    s.new_api_source(700, &empty).await;
    s.new_api_source(600, &zero).await;
    s.new_api_source(900, &blocked).await;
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
    let cycle = s.create_cycle(600, "315.00", 0).await;
    s.new_api_source(600, &feed).await;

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

    // Accounts that leave the Sub2Ops list are neither polled nor applied.
    s.unlist(600);
    s.discover().await;
    assert_eq!(s.source(600).await["enabled"], 0);
    let found = s.discovery(600).await;
    assert_eq!(found["discovery"], "disabled");
    assert_eq!(found["discovery_error"], "not_listed");
    assert!(found["kind"].is_null());
    let before = feed.requests().len();
    s.harness.app.service.upstream_tick().await.unwrap();
    assert_eq!(feed.requests().len(), before);
    let off = s.preview(&[cycle], 3600).await;
    assert!(off["cycles"][0].get("upstream").is_none());
    assert_eq!(allocation(&off["cycles"][0], 3)["amount_fen"], 10500);
    assert!(
        !s.rows("SELECT * FROM upstream_records WHERE account_id=600")
            .await
            .is_empty(),
        "disabling a source keeps fetched rows"
    );
    // Listed again, the same feed resumes.
    s.list(600, &feed.base, API_KEY, Some(TOKEN));
    s.discover().await;
    let on = s.preview(&[cycle], 3600).await;
    assert_eq!(on["cycles"][0]["upstream"]["status"], "partial");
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
    let earliest = *shifted_times.iter().min().unwrap();
    s.create_cycle(600, "1.00", earliest - s.clock.base - 60)
        .await;
    s.new_api_source(600, &feed).await;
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

/// A new-api source without credentials, as an upgraded ledger may hold one:
/// CSV imports land there and it is never polled.
async fn import_only_source(s: &Setup, account: i64, base: &str, token_name: Option<&str>) {
    s.execute("UPDATE upstream_sequence SET value=value+1 WHERE id=1")
        .await;
    let token_name = token_name.map_or("NULL".to_owned(), |name| format!("'{name}'"));
    s.execute(&format!(
        "INSERT INTO upstream_sources(account_id,kind,base_url,token_name,version,generation,created_at,updated_at) \
         SELECT {account},'new_api','{base}',{token_name},value,value,'2026-12-18T00:00:00.000000+00:00','2026-12-18T00:00:00.000000+00:00' FROM upstream_sequence"
    ))
    .await;
}

#[tokio::test]
async fn csv_import_converts_local_time_filters_types_and_is_idempotent() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    import_only_source(&s, 600, &feed.base, None).await;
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
    assert_eq!(records[0]["tool_amount"], "0");
    // 「详情」 carries the tool-call fee of the second request.
    assert_eq!(
        records[1]["request_id"],
        "20261218023600003500000000sampleA02"
    );
    assert_eq!(records[1]["tool_amount"], "0.0015");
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
    import_only_source(&s, 900, &feed.base, None).await;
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
    let error = import(&s, 900, &SAMPLE_CSV.replace("＄0.001500", "＄1.2.3"), None)
        .await
        .unwrap_err();
    assert_eq!(error.message, "第 3 行字段「详情」无效");
    assert!(s.rows("SELECT * FROM upstream_records").await.is_empty());
    assert!(s.rows("SELECT * FROM upstream_refunds").await.is_empty());
    assert!(s.rows("SELECT * FROM upstream_state").await.is_empty());

    let rate = FakeUpstream::sub2api().await;
    s.create_cycle(800, "1.00", 0).await;
    rate_source(&s, 800, &rate).await;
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
    s.create_cycle(600, "1.00", 0).await;
    s.new_api_source(600, &feed).await;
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
        let printed = String::from_utf8_lossy(&output.stderr);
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

fn rate_body(observed_at: String) -> Value {
    json!({
        "object": "sub2api.key_billing", "effective_rate_multiplier": 0.06,
        "observed_at": observed_at,
    })
}

/// A sub2api account found by discovery (create its cycle first). Identification
/// needs a billing answer; afterwards the fake serves the test's own rate again.
async fn rate_source(s: &Setup, account: i64, feed: &FakeUpstream) -> Value {
    let rate = feed.with(|f| f.rate.replace(rate_body(s.clock.at(0))));
    s.list(account, &feed.base, RATE_KEY, None);
    s.discover().await;
    feed.with(|f| f.rate = rate);
    let source = s.source(account).await;
    assert_eq!(source["kind"], "sub2api_rate", "{source}");
    source
}

#[tokio::test]
async fn key_changes_keep_the_generation_and_new_origins_start_one() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let other = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    let cycle = s.create_cycle(600, "315.00", 0).await;
    let created = s.new_api_source(600, &feed).await;
    let first = s.preview(&[cycle], 3600).await;
    assert_eq!(first["cycles"][0]["upstream"]["status"], "partial");

    // A new key keeps the feed and its version; only the sealed key changes.
    s.list(600, &feed.base, "sk-feed-key-0002", Some(TOKEN));
    s.discover().await;
    let rekeyed = s.source(600).await;
    assert_eq!(rekeyed["generation"], created["generation"]);
    assert_eq!(rekeyed["version"], created["version"]);
    assert_ne!(rekeyed["credential"], created["credential"]);
    assert_eq!(rekeyed["access_token"], created["access_token"]);
    // Without a token the feed reads with the key: same generation, new version.
    s.list(600, &feed.base, "sk-feed-key-0002", None);
    s.discover().await;
    let keyed = s.source(600).await;
    assert_eq!(keyed["generation"], created["generation"]);
    assert_eq!(keyed["auth"], "api_key");
    assert!(keyed["access_token"].is_null());
    assert!(keyed["version"].as_i64() > created["version"].as_i64());
    let preview = s.preview(&[cycle], 3600).await;
    let summary = &preview["cycles"][0]["upstream"];
    assert_eq!(summary["auth"], "api_key");
    assert_eq!(summary["refunds_available"], false);

    // Another site starts a new generation with its own coverage; old rows stay.
    // Sub2Ops keeps tokens per account: the token issued for the old site is not
    // sent to the new one, which reads with the key until the token changes.
    s.list(600, &other.base, API_KEY, Some(TOKEN));
    s.discover().await;
    let moved = s.source(600).await;
    assert!(moved["generation"].as_i64() > created["generation"].as_i64());
    assert_eq!(moved["auth"], "api_key");
    assert_eq!(moved["token_origin"], feed.base);
    assert!(current_state(&s, 600).await["covered_until"].is_null());
    let found = s.discovery(600).await;
    assert_eq!(found["auth"], "api_key");
    assert_eq!(found["discovery_error"], "token_origin_changed");
    // The old generation's rows do not count; the key listing for the new site
    // waits for the account's once-a-minute pace, so nothing is covered yet.
    let preview = s.preview(&[cycle], 3600).await;
    let summary = &preview["cycles"][0]["upstream"];
    assert_eq!(summary["status"], "stale", "{summary}");
    assert_eq!(summary["matched_count"], 0);
    assert_eq!(summary["auth"], "api_key");
    assert!(
        other
            .requests()
            .iter()
            .all(|r| !r.starts_with("/api/log/self")),
        "the old site's token went to the new site"
    );
    assert_eq!(
        s.rows("SELECT generation FROM upstream_sources WHERE account_id=600")
            .await[0]["generation"],
        moved["generation"]
    );
    // A different token in Sub2Ops is bound to the new site and used there.
    s.list(600, &other.base, API_KEY, Some(OTHER_TOKEN));
    s.discover().await;
    let rebound = s.source(600).await;
    assert_eq!(rebound["generation"], moved["generation"]);
    assert_eq!(rebound["auth"], "access_token");
    assert_eq!(rebound["token_origin"], other.base);
    assert!(s.discovery(600).await["discovery_error"].is_null());
    s.preview(&[cycle], 3600).await;
    assert!(
        other
            .requests()
            .iter()
            .any(|r| r.starts_with("/api/log/self"))
    );
    assert_eq!(
        s.rows(
            "SELECT generation,COUNT(*) AS n FROM upstream_records WHERE account_id=600 GROUP BY generation ORDER BY generation"
        )
        .await,
        vec![json!({"generation": created["generation"], "n": 4})]
    );

    // Gone from the list: disabled with its rows kept; listed again: it resumes.
    s.unlist(600);
    s.discover().await;
    let off = s.source(600).await;
    assert_eq!(off["enabled"], 0);
    s.list(600, &other.base, API_KEY, Some(TOKEN));
    s.discover().await;
    let back = s.source(600).await;
    assert_eq!(back["enabled"], 1);
    assert_eq!(back["generation"], moved["generation"]);
    assert!(back["version"].as_i64() > off["version"].as_i64());
    // Re-identified (new key) as neither protocol: unsupported, source disabled.
    other.with(|f| f.sub2api = true);
    s.list(600, &other.base, "sk-feed-key-0003", Some(TOKEN));
    s.discover().await;
    assert_eq!(s.source(600).await["enabled"], 0);
    let found = s.discovery(600).await;
    assert_eq!(found["discovery"], "unsupported");
    assert!(found["kind"].is_null());
}

#[tokio::test]
async fn fetches_started_before_a_source_change_are_discarded() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let other = FakeUpstream::start().await;
    feed.with(|f| {
        account_600_feed(&s.clock, f);
        f.delay_ms = 300;
    });
    s.create_cycle(600, "315.00", 0).await;
    s.new_api_source(600, &feed).await;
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
    // Moving to another site starts a new generation while the fetch is in flight.
    s.list(600, &other.base, API_KEY, Some(TOKEN));
    s.discover().await;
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
    let cycle = s.create_cycle(1100, "10.00", 0).await;
    s.new_api_source(1100, &feed).await;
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
    s.create_cycle(600, "1.00", 0).await;
    s.new_api_source(600, &feed).await;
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
    s.create_cycle(600, "1.00", 0).await;
    s.create_cycle(900, "1.00", 0).await;
    s.new_api_source(600, &feed).await;
    s.new_api_source(900, &dense).await;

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
    s.create_cycle(600, "1.00", 0).await;
    s.create_cycle(900, "1.00", 0).await;
    s.new_api_source(600, &first).await;
    s.new_api_source(900, &second).await;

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
    import_only_source(&s, 600, &feed.base, Some("1")).await;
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
    import_only_source(&s, 700, &feed.base, None).await;
    assert_eq!(
        import(&s, 700, without_token, None).await.unwrap()["consumption"]["inserted"],
        1
    );
}

#[tokio::test]
async fn rate_span_gaps_use_sub_second_precision() {
    let s = setup().await;
    let feed = FakeUpstream::sub2api().await;
    s.create_cycle(800, "1.00", 0).await;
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
async fn a_longer_rate_span_expires_results_only_once_it_covers_usage() {
    let s = setup().await;
    let feed = FakeUpstream::sub2api().await;
    let cycle = s.create_cycle(800, "10.00", 0).await;
    rate_source(&s, 800, &feed).await;
    let observe = async |offset: i64| {
        feed.with(|f| f.rate = Some(rate_body(s.clock.at(offset))));
        assert!(s.refresh(800).await);
        // The overview caches what the detail then shows.
        s.harness.get(&s.admin, "overview").await;
        let (_, detail) = s.harness.get(&s.admin, &format!("cycles/{cycle}")).await;
        let version = s
            .rows("SELECT version FROM upstream_state WHERE account_id=800")
            .await[0]["version"]
            .as_i64()
            .unwrap();
        (version, detail["upstream"]["matched_count"].clone())
    };
    // The account's requests were made at 60 and 600.
    let (first, matched) = observe(30).await;
    assert_eq!(matched, 0);
    assert_eq!(observe(50).await, (first, json!(0)));
    assert_eq!(observe(60).await, (first + 1, json!(1)));
    assert_eq!(observe(300).await, (first + 1, json!(1)));

    // A request logged late, inside the span, still changes the result.
    edit_source(&s.harness.fixture_path, |source| {
        let usage = source["usage"].as_array_mut().unwrap();
        let mut late = usage.iter().find(|u| u["id"] == 21).unwrap().clone();
        late["id"] = json!(23);
        late["created_at"] = json!(s.clock.at(200));
        usage.push(late);
    });
    s.harness.app.service.sync(true).await.unwrap();
    assert_eq!(observe(310).await, (first + 1, json!(2)));
}

#[tokio::test]
async fn a_cycle_detail_after_the_overview_is_what_it_would_compute_itself() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    let cycle = s.create_cycle(600, "10.00", 0).await;
    s.new_api_source(600, &feed).await;
    assert!(s.refresh(600).await);
    s.harness.get(&s.admin, "overview").await;
    let (status, detail) = s.harness.get(&s.admin, &format!("cycles/{cycle}")).await;
    assert_eq!(status, StatusCode::OK);
    let service = &s.harness.app.service;
    let mut db = service.store.read().await.unwrap();
    let row = store::all(&mut db, "SELECT * FROM cycles WHERE id=?", &[json!(cycle)])
        .await
        .unwrap()
        .remove(0);
    let own = service
        .preview_calculation(&mut db, &row, detail["end"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(own["upstream"]["matched_count"], 3, "{own}");
    for (key, value) in own.as_object().unwrap() {
        // The page names the cycle after its account.
        if key != "allocations" && key != "cycle" {
            assert_eq!(&detail[key], value, "{key}");
        }
    }
    for share in own["allocations"].as_array().unwrap() {
        let shown = allocation(&detail, share["user_id"].as_i64().unwrap());
        for (key, value) in share.as_object().unwrap() {
            assert_eq!(&shown[key], value, "{key}");
        }
    }
}

#[tokio::test]
async fn settlement_version_checks_cover_only_cycles_that_can_use_a_feed() {
    let s = setup().await;
    let feed = FakeUpstream::sub2api().await;
    feed.with(|f| f.rate = Some(rate_body(s.clock.at(30))));
    let local = s.create_cycle(800, "10.00", 0).await;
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
    let failing = FakeUpstream::sub2api().await;
    let healthy = FakeUpstream::sub2api().await;
    healthy.with(|f| f.rate = Some(rate_body(s.clock.at(30))));
    s.create_cycle(800, "1.00", 0).await;
    s.create_cycle(900, "1.00", 0).await;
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
    s.create_cycle(600, "1.00", 0).await;
    s.new_api_source(600, &feed).await;
    feed.with(|f| f.huge_status = true);
    assert!(!s.refresh(600).await);
    assert_eq!(current_state(&s, 600).await["last_error_code"], "too_large");
}

#[tokio::test]
async fn token_mode_falls_back_to_key_mode_when_the_token_is_rejected() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    let cycle = s.create_cycle(600, "315.00", 0).await;
    s.list(600, &feed.base, API_KEY, Some("rejected-token-0001"));
    s.discover().await;
    let created = s.source(600).await;
    assert_eq!(created["auth"], "access_token");

    let preview = s.preview(&[cycle], 3600).await;
    let calc = &preview["cycles"][0];
    let summary = &calc["upstream"];
    assert_eq!(summary["auth"], "api_key", "{summary}");
    assert_eq!(summary["refunds_available"], false);
    assert_eq!(summary["status"], "partial");
    // The key sees no refunds: req-b counts at its full 3.
    assert_eq!(summary["matched_upstream_amount"], "4.5");
    assert_eq!(summary["refund_amount"], "0");
    assert_eq!(calc["can_settle"], true);
    let source = s.source(600).await;
    assert_eq!(source["auth"], "api_key");
    assert_eq!(source["generation"], created["generation"]);
    let found = s.discovery(600).await;
    assert_eq!(found["auth"], "api_key");
    assert_eq!(found["discovery_error"], "token_rejected:http_401");
    assert_eq!(found["refunds_available"], false);
    // Fewer than 1000 rows is the key's whole history: no lower bound.
    assert_eq!(found["discovery"], "ok");
    assert_eq!(found["covered_all"], true);
    assert!(found["covered_from"].is_null());
    assert!(!found["covered_until"].is_null());
    assert!(feed.requests().iter().any(|r| r == "/api/log/token"));
    let keyed = current_state(&s, 600).await;

    // A re-identification (forced here by another path on the same site) tries the
    // rejected token again. The key-mode coverage stays meanwhile and stays when
    // the token is refused once more.
    s.list(
        600,
        &format!("{}/v1", feed.base),
        API_KEY,
        Some("rejected-token-0001"),
    );
    s.discover().await;
    let retried = s.source(600).await;
    assert_eq!(retried["auth"], "access_token");
    assert_eq!(retried["generation"], created["generation"]);
    let pending = current_state(&s, 600).await;
    assert_eq!(pending["covered_from"], keyed["covered_from"]);
    assert_eq!(pending["covered_until"], keyed["covered_until"]);
    let preview = s.preview(&[cycle], 3600).await;
    let calc = &preview["cycles"][0];
    assert_eq!(calc["upstream"]["auth"], "api_key");
    assert_eq!(calc["upstream"]["status"], "partial");
    assert_eq!(calc["can_settle"], true);
    assert_eq!(s.source(600).await["auth"], "api_key");
    assert_eq!(
        s.discovery(600).await["discovery_error"],
        "token_rejected:http_401"
    );
    let after = current_state(&s, 600).await;
    assert_eq!(after["covered_from"], keyed["covered_from"]);
    assert!(after["refund_from"].is_null());

    // A new token in Sub2Ops is tried again and reads the cycle with its refunds.
    s.list(600, &feed.base, API_KEY, Some(TOKEN));
    s.discover().await;
    let renewed = s.source(600).await;
    assert_eq!(renewed["auth"], "access_token");
    assert_eq!(renewed["generation"], created["generation"]);
    let preview = s.preview(&[cycle], 3600).await;
    let summary = &preview["cycles"][0]["upstream"];
    assert_eq!(summary["auth"], "access_token");
    assert_eq!(summary["refunds_available"], true);
    assert_eq!(summary["refund_amount"], "1");
    assert_eq!(summary["matched_upstream_amount"], "3.5");
    assert!(s.discovery(600).await["discovery_error"].is_null());
    // The key-mode coverage joined the token's: nothing was dropped.
    let joined = current_state(&s, 600).await;
    assert_eq!(joined["covered_from"], keyed["covered_from"]);
    assert_eq!(joined["refund_from"], s.clock.at(-120));

    // Only the log endpoint refusing the token switches modes: a failing
    // `/api/status` (401, 403 or `success: false`) is an ordinary fetch error.
    s.execute(&format!(
        "UPDATE upstream_state SET covered_until='{0}',refund_until='{0}' WHERE account_id=600",
        s.clock.at(150)
    ))
    .await;
    for failure in [
        (StatusCode::UNAUTHORIZED, json!({"success": false})),
        (StatusCode::FORBIDDEN, json!({})),
        (
            StatusCode::OK,
            json!({"success": false, "message": "未登录"}),
        ),
    ] {
        feed.with(|f| f.status_failure = Some(failure.clone()));
        s.refresh(600).await;
        assert_eq!(s.source(600).await["auth"], "access_token", "{failure:?}");
        assert!(s.discovery(600).await["discovery_error"].is_null());
    }
    assert_eq!(s.discovery(600).await["last_error_code"], "success_false");
    // An explicit refusal with HTTP 200 does.
    feed.with(|f| {
        f.status_failure = None;
        f.deny_logs = true;
    });
    s.refresh(600).await;
    assert_eq!(s.source(600).await["auth"], "api_key");
    assert_eq!(
        s.discovery(600).await["discovery_error"],
        "token_rejected:denied"
    );
}

#[tokio::test]
async fn key_mode_covers_the_latest_rows_and_backs_off_when_rate_limited() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let limited = FakeUpstream::start().await;
    feed.with(|f| {
        account_600_feed(&s.clock, f);
        for n in 0..997 {
            f.consumption.push(consumption(
                &format!("k-{n:04}"),
                s.clock.unix(1000 + n),
                1_000,
                1,
                1,
                json!({}),
            ));
        }
    });
    limited.with(|f| f.limit_key = true);
    let cycle = s.create_cycle(600, "315.00", 0).await;
    let capped = s.create_cycle(900, "10.00", 0).await;
    s.list(600, &feed.base, API_KEY, None);
    s.list(900, &limited.base, API_KEY, None);
    s.discover().await;
    assert_eq!(s.source(600).await["auth"], "api_key");

    let preview = s.preview(&[cycle, capped], 3600).await;
    let by_id = |id: i64| {
        preview["cycles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["cycle"]["id"] == id)
            .cloned()
            .unwrap()
    };
    // 1001 rows upstream: the oldest (req-a) falls outside the listing, so
    // coverage starts the second after req-b and req-a is estimated, not awaited.
    let calc = by_id(cycle);
    let summary = &calc["upstream"];
    assert_eq!(summary["status"], "partial", "{summary}");
    assert_eq!(summary["matched_count"], 2);
    assert_eq!(summary["unmatched_local_count"], 2);
    assert_eq!(summary["unmatched_local_amount"], "3");
    assert_eq!(summary["upstream_only_count"], 998);
    assert_eq!(calc["can_settle"], true);
    assert_eq!(
        s.rows("SELECT COUNT(*) AS n FROM upstream_records WHERE account_id=600")
            .await[0]["n"],
        1000
    );
    let found = s.discovery(600).await;
    assert_eq!(found["covered_from"], s.clock.at(120));
    assert_eq!(found["covered_all"], false);

    let limited_calc = by_id(capped);
    assert_eq!(limited_calc["upstream"]["status"], "stale");
    assert_eq!(limited_calc["can_settle"], false);
    assert_eq!(
        limited_calc["cost_warning"],
        "上游接口限流，记录尚未覆盖到结束时间，请稍后重新预览"
    );
    assert_eq!(s.discovery(900).await["last_error_code"], "http_429");
    // No request goes out while the Retry-After pause lasts, identification included.
    let sent = limited.requests().len();
    s.preview(&[capped], 3600).await;
    assert_eq!(limited.requests().len(), sent);
    s.list(900, &format!("{}/v1", limited.base), API_KEY, None);
    s.discover().await;
    assert_eq!(limited.requests().len(), sent);
    let probed = s.discovery(900).await;
    assert_eq!(probed["discovery"], "error");
    assert_eq!(probed["discovery_error"], "http_429");
    assert_eq!(s.source(900).await["enabled"], 1);

    // An uncovered tail blocks settlement until the next fetch.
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
}

#[tokio::test]
async fn sub2api_daily_rates_fill_gaps_between_rate_observations() {
    let s = setup().await;
    let feed = FakeUpstream::sub2api().await;
    let cycle = s.create_cycle(800, "10.00", 0).await;
    let day = |offset: i64| {
        time::format_date(
            time::OffsetDateTime::from_unix_timestamp(s.clock.unix(offset))
                .unwrap()
                .to_offset(time::LOCAL_OFFSET)
                .date(),
        )
    };
    let dates: std::collections::BTreeSet<String> = [60, 600].map(day).into_iter().collect();
    feed.with(|f| {
        // Observed after both records, so the rate span covers neither of them.
        f.rate = Some(rate_body(s.clock.at(3000)));
        f.daily = dates
            .iter()
            .map(|date| {
                json!({
                    "date": date, "requests": 1, "input_tokens": 1, "output_tokens": 1,
                    "cache_read_tokens": 0, "cache_write_tokens": 0, "total_tokens": 2,
                    "cost": 20, "actual_cost": 1,
                })
            })
            .collect();
    });
    rate_source(&s, 800, &feed).await;
    // An older day kept from earlier fetches, and figures the next fetch replaces.
    let first = dates.iter().next().unwrap();
    for (date, actual) in [("2026-01-01", "0.06"), (first.as_str(), "2")] {
        s.execute(&format!(
            "INSERT INTO upstream_daily_rates(generation,account_id,date,requests,cost,actual_cost,observed_at) \
             SELECT generation,800,'{date}',1,'20','{actual}','2026-01-02T00:00:00.000000+00:00' FROM upstream_sources WHERE account_id=800"
        ))
        .await;
    }

    let preview = s.preview(&[cycle], 3600).await;
    let calc = &preview["cycles"][0];
    let summary = &calc["upstream"];
    // No rate span covers either record: both use their day's rate.
    assert_eq!(summary["status"], "ok", "{summary}");
    assert_eq!(summary["daily_matched_count"], 2);
    assert_eq!(summary["matched_upstream_amount"], "1");
    assert_eq!(summary["ratio"], "0.05");
    assert_eq!(calc["can_settle"], true);
    let days = s
        .rows(
            "SELECT date,actual_cost FROM upstream_daily_rates WHERE account_id=800 ORDER BY date",
        )
        .await;
    assert_eq!(days.len(), dates.len() + 1);
    assert_eq!(
        days[0],
        json!({"date": "2026-01-01", "actual_cost": "0.06"})
    );
    assert!(
        days[1..].iter().all(|d| d["actual_cost"] == "1"),
        "{days:?}"
    );
    let found = s.discovery(800).await;
    assert_eq!(found["daily_days"], dates.len() + 1);
    assert_eq!(found["latest_rate"], "0.06");
}

#[tokio::test]
async fn tool_fees_stay_with_the_requester_and_out_of_the_ratio() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| {
        account_600_feed(&s.clock, f);
        f.consumption[0] = consumption(
            "req-a",
            s.clock.unix(59),
            500_000,
            10,
            20,
            json!({
                "claude": true, "cache_tokens": 5, "group_ratio": 0.15, "user_group_ratio": -1,
                "tool_surcharges": [{"name": "web_search", "count": 5, "price": 10}],
            }),
        );
    });
    let cycle = s.create_cycle(600, "315.00", 0).await;
    s.new_api_source(600, &feed).await;
    let preview = s.preview(&[cycle], 3600).await;
    let calc = &preview["cycles"][0];
    let summary = &calc["upstream"];
    assert_eq!(summary["tool_amount"], "0.0075");
    assert_eq!(summary["tool_count"], 1);
    assert_eq!(summary["matched_upstream_amount"], "3.5");
    // (3.5 − 0.0075) / 8: tool fees are not spread over unmatched records.
    assert_eq!(summary["ratio"], "0.4365625");
    let requester = allocation(calc, 2);
    assert_eq!(requester["upstream_amount"], "1");
    assert_eq!(requester["tool_amount"], "0.0075");
    assert_eq!(requester["tool_count"], 1);
    let other = allocation(calc, 3);
    assert_eq!(other["tool_amount"], "0");
    assert_eq!(other["tool_count"], 0);
    assert_eq!(other["estimated_amount"], "0.4365625");
    assert_eq!(
        s.rows("SELECT tool_amount FROM upstream_records WHERE request_id='req-a'")
            .await[0]["tool_amount"],
        "0.0075"
    );

    // A different tool fee within the same deduction changes the weights: a
    // preview made before it no longer settles.
    s.execute("UPDATE upstream_records SET tool_amount='0.5' WHERE request_id='req-a'")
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
    assert_eq!(fresh["cycles"][0]["upstream"]["tool_amount"], "0.5");
    assert_eq!(
        fresh["cycles"][0]["upstream"]["matched_upstream_amount"],
        "3.5"
    );
    assert_ne!(
        fresh["cycles"][0]["upstream"]["digest"],
        calc["upstream"]["digest"]
    );
}

#[tokio::test]
async fn unknown_tool_fees_are_filled_in_but_known_ones_are_kept() {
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
    });
    s.create_cycle(600, "1.00", 0).await;
    s.new_api_source(600, &feed).await;
    assert!(s.refresh(600).await);
    let record = |request: &'static str| {
        let s = &s;
        async move {
            s.rows(&format!(
                "SELECT amount,tool_amount,origin FROM upstream_records WHERE request_id='{request}'"
            ))
            .await[0]
                .clone()
        }
    };
    // The API reports a known zero.
    assert_eq!(
        record("req-b").await,
        json!({"amount": "0.004086", "tool_amount": "0", "origin": "api"})
    );
    let csv = |request: &str, at: i64, detail: Option<&str>| {
        let header = csv_header();
        let (header, detail) = match detail {
            Some(detail) => (header.to_owned(), format!(",\"{detail}\"")),
            None => (
                header.trim_end_matches(",\"详情\"").to_owned(),
                String::new(),
            ),
        };
        format!(
            "{header}\n\"{}\",\"消耗\",\"1\",\"g\",\"fixture-model\",\"是\",\"10\",\"20\",\"0\",\"0\",\"$0.004086\",\"1s\",\"\",\"{request}\"{detail}\n",
            local_time(s.clock.unix(at)),
        )
    };
    // Rows stored before tool fees were tracked have none known.
    s.execute("UPDATE upstream_records SET tool_amount=NULL WHERE request_id='req-b'")
        .await;
    let filled = import(
        &s,
        600,
        &csv("req-b", 119, Some("web_search 调用 1 次，调用花费 $0.0005")),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        filled["consumption"],
        json!({"inserted":0,"updated":1,"unchanged":0})
    );
    // Filled in on the API row, whose amount keeps the API's precision.
    assert_eq!(
        record("req-b").await,
        json!({"amount": "0.004086", "tool_amount": "0.0005", "origin": "api"})
    );
    // A known fee is never replaced by a CSV.
    let kept = import(
        &s,
        600,
        &csv("req-b", 119, Some("web_search 调用 2 次，调用花费 $0.001")),
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        kept["consumption"],
        json!({"inserted":0,"updated":0,"unchanged":1})
    );
    assert_eq!(record("req-b").await["tool_amount"], "0.0005");

    // Without a 详情 column the fee stays unknown until a file with one arrives.
    import(&s, 600, &csv("csv-c", 130, None), None)
        .await
        .unwrap();
    assert!(record("csv-c").await["tool_amount"].is_null());
    import(
        &s,
        600,
        &csv("csv-c", 130, Some("web_search 调用 1 次，调用花费 $0.0002")),
        None,
    )
    .await
    .unwrap();
    assert_eq!(record("csv-c").await["tool_amount"], "0.0002");
    import(&s, 600, &csv("csv-c", 130, None), None)
        .await
        .unwrap();
    assert_eq!(record("csv-c").await["tool_amount"], "0.0002");
    // An amount in another notation makes the whole file invalid.
    let err = import(
        &s,
        600,
        &csv("csv-d", 131, Some("web_search 调用 1 次，调用花费 $1e-3")),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err.to_string(), "第 2 行字段「详情」无效");
    assert!(
        s.rows("SELECT * FROM upstream_records WHERE request_id='csv-d'")
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn key_fetches_started_before_switching_to_token_mode_are_discarded() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| {
        account_600_feed(&s.clock, f);
        f.delay_ms = 300;
    });
    s.create_cycle(600, "315.00", 0).await;
    s.list(600, &feed.base, API_KEY, None);
    s.discover().await;
    let keyed = s.source(600).await;
    assert_eq!(keyed["auth"], "api_key");
    let service = &s.harness.app.service;
    let (upstream, store) = (service.upstream.clone(), service.store.clone());
    let pending = tokio::spawn(async move { upstream.refresh(&store, 600).await });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !feed.requests().iter().any(|r| r == "/api/log/token") {
        assert!(std::time::Instant::now() < deadline, "fetch never started");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    // Sub2Ops lists a token while the key listing is in flight: same feed, new version.
    s.list(600, &feed.base, API_KEY, Some(TOKEN));
    s.discover().await;
    let switched = s.source(600).await;
    assert_eq!(switched["auth"], "access_token");
    assert_eq!(switched["generation"], keyed["generation"]);
    assert!(switched["version"].as_i64() > keyed["version"].as_i64());
    assert!(pending.await.unwrap().is_ok());
    // The key listing (no refunds) was not written as the token feed's coverage.
    assert!(s.rows("SELECT * FROM upstream_records").await.is_empty());
    let state = current_state(&s, 600).await;
    assert!(state["covered_until"].is_null(), "{state}");
    assert!(state["refund_until"].is_null(), "{state}");
}

#[tokio::test]
async fn key_mode_counts_against_the_sites_limit_and_shares_its_pause() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    let requests = s.harness.app.service.upstream.key_requests.clone();
    let site = upstream::site(&feed.base).unwrap();
    let listings = || {
        let sent = feed.requests();
        sent.iter().filter(|r| *r == "/api/log/token").count()
    };
    for id in [600, 700, 900] {
        s.create_cycle(id, "1.00", 0).await;
        s.list(id, &format!("{}/v1", feed.base), API_KEY, None);
    }
    s.discover().await;
    // The host used all but one of the site's requests.
    let now = now_unix() as u64;
    for _ in 0..17 {
        requests.take(&site, false, now).unwrap();
    }
    assert!(s.refresh(600).await);
    assert_eq!(listings(), 1);
    // No room: the source pauses as after a 429 and nothing is sent.
    assert!(!s.refresh(700).await);
    assert_eq!(s.discovery(700).await["last_error_code"], "http_429");
    assert_eq!(listings(), 1);
    let sent = feed.requests().len();
    assert!(s.refresh(700).await);
    assert_eq!(feed.requests().len(), sent);

    // A 429 holds back the other accounts and the host at that site.
    let limited = FakeUpstream::start().await;
    limited.with(|f| f.limit_key = true);
    let site = upstream::site(&limited.base).unwrap();
    s.list(900, &limited.base, API_KEY, None);
    s.discover().await;
    assert!(!s.refresh(900).await);
    let until = requests.blocked_until(&site, false, now).unwrap();
    assert!((now + 30..now + 60).contains(&until), "{until}");
}

#[tokio::test]
async fn upgraded_import_only_sources_keep_their_coverage_when_first_discovered() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    let cycle = s.create_cycle(600, "315.00", 0).await;
    // A v0.16 source configured for CSV imports only (no credentials, auth NULL).
    import_only_source(&s, 600, &feed.base, None).await;
    let csv = format!(
        "{}\n\"{}\",\"消耗\",\"1\",\"g\",\"fixture-model\",\"是\",\"10\",\"20\",\"0\",\"0\",\"$1\",\"1s\",\"\",\"req-a\",\"\"\n",
        csv_header(),
        local_time(s.clock.unix(59)),
    );
    let from = s.clock.at(-120);
    let until = s.clock.at(3000);
    upstream::import_csv(
        &s.harness.app.service.store,
        600,
        csv.as_bytes(),
        upstream::parse_utc_offset("+08:00").unwrap(),
        Some(&from),
        Some(&until),
    )
    .await
    .unwrap();
    let imported = s.source(600).await;
    assert!(imported["auth"].is_null());
    let before = current_state(&s, 600).await;
    assert_eq!(before["refund_from"], from);
    assert_eq!(before["refund_until"], until);

    // First discovery after the upgrade: Sub2Ops lists a token for the same site.
    s.list(600, &feed.base, API_KEY, Some(TOKEN));
    s.discover().await;
    let found = s.source(600).await;
    assert_eq!(found["auth"], "access_token");
    assert_eq!(found["generation"], imported["generation"]);
    let kept = current_state(&s, 600).await;
    for column in [
        "covered_from",
        "covered_until",
        "refund_from",
        "refund_until",
    ] {
        assert_eq!(kept[column], before[column], "{column}");
    }
    // The token continues after the imported range instead of reading it again.
    let preview = s.preview(&[cycle], 3600).await;
    assert_ne!(preview["cycles"][0]["upstream"]["status"], "backfilling");
    let starts: Vec<i64> = feed
        .requests()
        .iter()
        .filter(|r| r.starts_with("/api/log/self"))
        .filter_map(|r| {
            let query: HashMap<String, String> =
                serde_urlencoded::from_str(r.split_once('?')?.1).ok()?;
            query.get("start_timestamp")?.parse().ok()
        })
        .collect();
    assert!(!starts.is_empty());
    assert!(
        starts
            .iter()
            .all(|start| *start >= s.clock.unix(3000) - 120),
        "{starts:?}"
    );
    let after = current_state(&s, 600).await;
    assert_eq!(after["covered_from"], from);
    assert_eq!(after["refund_from"], from);
}

#[tokio::test]
async fn identification_accepts_what_fetches_accept() {
    let s = setup().await;
    let newapi = FakeUpstream::start().await;
    let sub2api = FakeUpstream::sub2api().await;
    newapi.with(|f| {
        account_600_feed(&s.clock, f);
        // No `success` field on `/api/status`.
        f.bare_status = true;
    });
    // The rate as a string.
    sub2api.with(|f| {
        f.rate = Some(json!({
            "object": "sub2api.key_billing", "effective_rate_multiplier": "0.06",
            "observed_at": s.clock.at(3000),
        }));
    });
    let cycle = s.create_cycle(600, "315.00", 0).await;
    let rated = s.create_cycle(800, "10.00", 0).await;
    s.list(600, &newapi.base, API_KEY, Some(TOKEN));
    s.list(800, &sub2api.base, RATE_KEY, None);
    s.discover().await;
    assert_eq!(s.source(600).await["kind"], "new_api");
    assert_eq!(s.source(800).await["kind"], "sub2api_rate");
    let preview = s.preview(&[cycle, rated], 3600).await;
    let statuses: Vec<&Value> = preview["cycles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| &c["upstream"]["status"])
        .collect();
    assert!(statuses.contains(&&json!("partial")), "{statuses:?}");
    assert_eq!(s.discovery(800).await["latest_rate"], "0.06");
    assert!(s.discovery(600).await["last_error_code"].is_null());
}

#[tokio::test]
async fn daily_rates_split_exactly_and_tie_with_rate_spans() {
    let s = setup().await;
    let feed = FakeUpstream::sub2api().await;
    let cycle = s.create_cycle(1200, "0.03", 0).await;
    let day = |offset: i64| {
        time::format_date(
            time::OffsetDateTime::from_unix_timestamp(s.clock.unix(offset))
                .unwrap()
                .to_offset(time::LOCAL_OFFSET)
                .date(),
        )
    };
    let dates: std::collections::BTreeSet<String> = [60, 600].map(day).into_iter().collect();
    feed.with(|f| {
        f.rate = Some(json!({
            "object": "sub2api.key_billing", "effective_rate_multiplier": "0.5",
            "observed_at": s.clock.at(3000),
        }));
        // actual / cost = 1/3, a repeating decimal.
        f.daily = dates
            .iter()
            .map(|date| {
                json!({
                    "date": date, "requests": 1, "input_tokens": 1, "output_tokens": 1,
                    "cache_read_tokens": 0, "cache_write_tokens": 0, "total_tokens": 2,
                    "cost": 3, "actual_cost": 1,
                })
            })
            .collect();
    });
    rate_source(&s, 1200, &feed).await;
    // The record at 600 lies in an observed rate span; the one at 60 has only its day.
    s.execute(&format!(
        "INSERT INTO upstream_rate_spans(account_id,generation,rate,start_at,end_at)          SELECT 1200,generation,'0.5','{}','{}' FROM upstream_sources WHERE account_id=1200",
        s.clock.at(590),
        s.clock.at(610)
    ))
    .await;
    let preview = s.preview(&[cycle], 3600).await;
    let calc = &preview["cycles"][0];
    let summary = &calc["upstream"];
    assert_eq!(summary["status"], "ok", "{summary}");
    assert_eq!(summary["daily_matched_count"], 1);
    // 3 × 1/3 and 2 × 0.5: exactly equal deductions.
    assert_eq!(summary["matched_upstream_amount"], "2");
    let (day_user, span_user) = (allocation(calc, 2), allocation(calc, 3));
    assert_eq!(day_user["upstream_amount"], "1");
    assert_eq!(span_user["upstream_amount"], "1");
    // 3 fen split 1.5 / 1.5: the tie goes to the lower user ID, as with any tie.
    // A rounded 1/3 would have left user 2 just below user 3.
    assert_eq!(day_user["amount_fen"], 2);
    assert_eq!(span_user["amount_fen"], 1);
    assert_eq!(calc["can_settle"], true);
}

#[tokio::test]
async fn sub2api_rate_and_daily_usage_report_their_own_failures() {
    let s = setup().await;
    let day = time::format_date(
        time::OffsetDateTime::from_unix_timestamp(s.clock.unix(60))
            .unwrap()
            .to_offset(time::LOCAL_OFFSET)
            .date(),
    );
    let daily = json!([{
        "date": day, "requests": 1, "input_tokens": 1, "output_tokens": 1,
        "cache_read_tokens": 0, "cache_write_tokens": 0, "total_tokens": 2,
        "cost": 20, "actual_cost": 1,
    }]);
    // The rate request fails; the daily summary is fetched all the same.
    let failing_rate = FakeUpstream::sub2api().await;
    failing_rate.with(|f| f.daily = serde_json::from_value(daily.clone()).unwrap());
    s.create_cycle(800, "10.00", 0).await;
    rate_source(&s, 800, &failing_rate).await;
    assert!(!s.refresh(800).await);
    assert_eq!(
        s.rows("SELECT COUNT(*) AS n FROM upstream_daily_rates WHERE account_id=800")
            .await[0]["n"],
        1
    );
    assert_eq!(s.discovery(800).await["last_error_code"], "http_5xx");

    // The daily summary fails while the rate works: its error shows, and a later
    // successful rate request does not clear it.
    let failing_daily = FakeUpstream::sub2api().await;
    failing_daily.with(|f| {
        f.rate = Some(rate_body(s.clock.at(3000)));
        f.fail_daily = true;
    });
    s.create_cycle(900, "10.00", 0).await;
    rate_source(&s, 900, &failing_daily).await;
    assert!(s.refresh(900).await);
    assert_eq!(s.discovery(900).await["last_error_code"], "daily:http_5xx");
    failing_daily.with(|f| f.rate = Some(rate_body(s.clock.at(3100))));
    assert!(s.refresh(900).await);
    assert_eq!(s.discovery(900).await["last_error_code"], "daily:http_5xx");
    // The summary keeps its own ten-minute pace.
    assert_eq!(
        failing_daily
            .requests()
            .iter()
            .filter(|r| r.as_str() == "/v1/usage")
            .count(),
        1
    );
}

#[tokio::test]
async fn key_pacing_starts_when_the_listing_is_sent() {
    let s = setup().await;
    let feed = FakeUpstream::start().await;
    feed.with(|f| account_600_feed(&s.clock, f));
    s.create_cycle(600, "315.00", 0).await;
    s.list(600, &feed.base, API_KEY, None);
    s.discover().await;
    assert_eq!(s.source(600).await["auth"], "api_key");
    feed.with(|f| f.status_failure = Some((StatusCode::BAD_GATEWAY, json!({}))));
    assert!(!s.refresh(600).await);
    assert!(feed.requests().iter().all(|r| r != "/api/log/token"));
    assert_eq!(s.discovery(600).await["last_error_code"], "http_5xx");
    // The listing was never sent, so the next attempt does not wait a minute.
    feed.with(|f| f.status_failure = None);
    assert!(s.refresh(600).await);
    assert!(feed.requests().iter().any(|r| r == "/api/log/token"));
    assert!(s.discovery(600).await["last_error_code"].is_null());
}
