use super::*;
use axum::{
    body::Body,
    extract::Request,
    http::{Response, StatusCode},
    routing::any,
    Router,
};
use std::{
    future::Future,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
};
use tokio::{
    net::TcpListener,
    sync::{Barrier, Notify},
    task::JoinHandle,
};

struct Site {
    base: String,
    task: JoinHandle<()>,
}
impl Drop for Site {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn site<F, Fut>(handler: F) -> Site
where
    F: Fn(Request) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Response<Body>> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/site/v1", listener.local_addr().unwrap());
    let handler = Arc::new(handler);
    let router = Router::new().fallback(any(move |request: Request| {
        let handler = handler.clone();
        async move { handler(request).await }
    }));
    Site {
        base,
        task: tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        }),
    }
}
fn reply(status: u16, value: Value) -> Response<Body> {
    Response::builder()
        .status(status)
        .body(Body::from(value.to_string()))
        .unwrap()
}
fn fixture() -> (tempfile::TempDir, Service) {
    let dir = tempfile::tempdir().unwrap();
    let service = Service::new(dir.path().join("quota.json")).unwrap();
    (dir, service)
}
fn input(service: &Service, site: &Site, id: i64) -> Query {
    service
        .input(
            id,
            &json!({"base_url":site.base,"api_key":"fixture-key"}),
            &json!({"account":id,"parent":null}),
        )
        .unwrap()
}
fn set_seconds(s: &Service, seconds: u64) {
    let payload = json!({"expected_revision":s.settings().unwrap()["revision"],"seconds":seconds});
    settings_request(&payload, false).unwrap();
    s.save_settings_validated(&payload, None).unwrap();
}
fn set_token(s: &Service, id: i64, token: &str) {
    let payload = json!({"expected_revision":s.account_settings(id).unwrap()["revision"],"access_token":token});
    settings_request(&payload, true).unwrap();
    s.save_settings_validated(&payload, Some(id)).unwrap();
}

#[tokio::test]
async fn refresh_defaults_cache_disable_and_manual_read_are_preserved() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let site = site(move |req| {
        let counted = counted.clone();
        async move {
            assert_eq!(req.method(), "GET");
            assert_eq!(req.uri().path(), "/site/v1/usage");
            assert_eq!(req.headers()["authorization"], "Bearer fixture-key");
            counted.fetch_add(1, Ordering::SeqCst);
            reply(200, json!({"balance":0}))
        }
    })
    .await;
    let (_dir, s) = fixture();
    assert_eq!(s.settings().unwrap()["seconds"], 60);
    let a = s.query(input(&s, &site, 1), false).await.unwrap();
    assert_eq!(a.plans[0].remaining, Some(0.));
    s.query(input(&s, &site, 1), false).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    s.query(input(&s, &site, 1), true).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    set_seconds(&s, 0);
    assert_eq!(
        s.query(input(&s, &site, 2), false).await.unwrap().state,
        "idle"
    );
    s.query(input(&s, &site, 2), true).await.unwrap();
    assert_eq!(hits.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn failure_keeps_success_and_manual_queries_honor_retry_after() {
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let site = site(move |_| {
        let counted = counted.clone();
        async move {
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                reply(200, json!({"balance":7}))
            } else {
                Response::builder()
                    .status(429)
                    .header("retry-after", "120")
                    .body(Body::empty())
                    .unwrap()
            }
        }
    })
    .await;
    let (_dir, s) = fixture();
    let old = s.query(input(&s, &site, 1), true).await.unwrap();
    let failed = s.query(input(&s, &site, 1), true).await.unwrap();
    assert_eq!(failed.state, "error");
    assert_eq!(failed.plans, old.plans);
    assert_eq!(failed.success_at, old.success_at);
    assert!(failed.retry_at.unwrap() >= unix(&s.clock) + 119);
    let repeated = s.query(input(&s, &site, 1), true).await.unwrap();
    assert_eq!(repeated.retry_at, failed.retry_at);
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn duplicate_queries_share_a_flight_and_separate_auto_and_manual_slots() {
    let count = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new(Barrier::new(2));
    let (c, g) = (count.clone(), gate.clone());
    let site = site(move |_| {
        let (c, g) = (c.clone(), g.clone());
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            g.wait().await;
            reply(200, json!({"balance":5}))
        }
    })
    .await;
    let (_dir, s) = fixture();
    let (a, b, _) = tokio::join!(
        s.query(input(&s, &site, 1), true),
        s.query(input(&s, &site, 1), true),
        gate.wait()
    );
    assert!(a.is_ok() && b.is_ok());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    drop(site);

    // Auto reads (force = false) share 3 slots, and manual refresh (force = true)
    // upgrades a queued auto-read immediately via manual_permits(6) without waiting!
    let auto_active = Arc::new(AtomicUsize::new(0));
    let auto_max = Arc::new(AtomicUsize::new(0));
    let auto_count = Arc::new(AtomicUsize::new(0));
    let auto_gate = Arc::new(Barrier::new(4));
    let (a, m, c, g) = (
        auto_active.clone(),
        auto_max.clone(),
        auto_count.clone(),
        auto_gate.clone(),
    );
    let site = self::site(move |_| {
        let (a, m, c, g) = (a.clone(), m.clone(), c.clone(), g.clone());
        async move {
            let current = a.fetch_add(1, Ordering::SeqCst) + 1;
            m.fetch_max(current, Ordering::SeqCst);
            if c.fetch_add(1, Ordering::SeqCst) < 3 {
                g.wait().await;
            }
            a.fetch_sub(1, Ordering::SeqCst);
            reply(200, json!({"balance":6}))
        }
    })
    .await;
    let queries = (1..=5).map(|id| s.query(input(&s, &site, id), false));
    let (results, _) = tokio::join!(futures_util::future::join_all(queries), auto_gate.wait());
    assert!(results.into_iter().all(|r| r.is_ok()));
    assert_eq!(auto_count.load(Ordering::SeqCst), 5);
    assert_eq!(auto_max.load(Ordering::SeqCst), 3);
    drop(site);

    // Hold all 3 auto_permits on accounts 10..=12, queue auto-read on account 13,
    // then issue manual refresh (force = true) on account 13: must complete immediately!
    let release_slow = Arc::new(Notify::new());
    let three_started = Arc::new(Barrier::new(4));
    let acct13_hits = Arc::new(AtomicUsize::new(0));
    let (rel, bar, h13) = (
        release_slow.clone(),
        three_started.clone(),
        acct13_hits.clone(),
    );
    let site = self::site(move |req| {
        let (rel, bar, h13) = (rel.clone(), bar.clone(), h13.clone());
        async move {
            if req.headers()["authorization"] == "Bearer slow-auto" {
                bar.wait().await;
                rel.notified().await;
                reply(200, json!({"balance":1}))
            } else {
                h13.fetch_add(1, Ordering::SeqCst);
                reply(200, json!({"balance":42}))
            }
        }
    })
    .await;
    let (_dir2, s2) = fixture();
    let mut slow_tasks = Vec::new();
    for id in 10..=12 {
        let s_clone = s2.clone();
        let q = s2
            .input(
                id,
                &json!({"base_url":site.base,"api_key":"slow-auto"}),
                &json!({"account":id}),
            )
            .unwrap();
        slow_tasks.push(tokio::spawn(async move { s_clone.query(q, false).await }));
    }
    three_started.wait().await;
    let q13_auto = input(&s2, &site, 13);
    let s2_auto = s2.clone();
    let auto_13 = tokio::spawn(async move { s2_auto.query(q13_auto, false).await });
    tokio::task::yield_now().await;

    let manual_res = tokio::time::timeout(
        Duration::from_secs(1),
        s2.query(input(&s2, &site, 13), true),
    )
    .await
    .expect("manual refresh must bypass 3 blocked auto_permits")
    .unwrap();
    assert_eq!(manual_res.plans[0].remaining, Some(42.));
    let auto_res = tokio::time::timeout(Duration::from_secs(1), auto_13)
        .await
        .expect("upgraded flight resolves queued auto waiter too")
        .unwrap()
        .unwrap();
    assert_eq!(auto_res.plans[0].remaining, Some(42.));
    assert_eq!(acct13_hits.load(Ordering::SeqCst), 1);
    release_slow.notify_waiters();
    for task in slow_tasks {
        task.await.unwrap().unwrap();
    }
}

type Answers = Arc<Mutex<HashMap<&'static str, (u16, Option<&'static str>, Value)>>>;

/// A new-api site on a clock that only the test moves. It answers more than 20 key
/// requests in 20 minutes with a bare 429, like the real ones.
struct NewApi {
    site: Site,
    now: Arc<AtomicU64>,
    /// Path, bearer token and time of each request.
    seen: Arc<Mutex<Vec<(String, String, u64)>>>,
    /// Answers to give instead of the usual ones, by path.
    instead: Answers,
    /// Requests to `/api/user/self` wait here when set.
    gate: Arc<Mutex<Option<Arc<Barrier>>>>,
}
const START: u64 = 1_900_000_000;
const KEY: &str = "/api/usage/token/";
const BALANCE: &str = "/api/user/self";
const STATUS: &str = "/api/status";

impl NewApi {
    async fn start() -> (tempfile::TempDir, Service, Self) {
        let now = Arc::new(AtomicU64::new(START));
        let seen = Arc::new(Mutex::new(Vec::<(String, String, u64)>::new()));
        let instead = Answers::default();
        let gate: Arc<Mutex<Option<Arc<Barrier>>>> = Arc::default();
        let (dir, mut service) = fixture();
        let clock = now.clone();
        service.clock = Arc::new(move || {
            chrono::DateTime::from_timestamp(clock.load(Ordering::SeqCst) as i64, 0).unwrap()
        });
        let shared = (now.clone(), seen.clone(), instead.clone(), gate.clone());
        let site = site(move |req| {
            let (now, seen, instead, gate) = shared.clone();
            async move {
                let path = req.uri().path().trim_start_matches("/site").to_owned();
                let token = req
                    .headers()
                    .get("authorization")
                    .map_or("", |v| v.to_str().unwrap())
                    .trim_start_matches("Bearer ")
                    .to_owned();
                let at = now.load(Ordering::SeqCst);
                let recent = {
                    let mut seen = seen.lock().unwrap();
                    seen.push((path.clone(), token, at));
                    let recent = seen.iter().filter(|(p, _, t)| *p == path && t + 1200 > at);
                    recent.count()
                };
                let wait = gate.lock().unwrap().clone().filter(|_| path == BALANCE);
                if let Some(gate) = wait {
                    gate.wait().await;
                    gate.wait().await;
                }
                let other = instead.lock().unwrap().get(path.as_str()).cloned();
                if let Some((status, retry, body)) = other {
                    let response = Response::builder().status(status);
                    let response = match retry {
                        Some(retry) => response.header("retry-after", retry),
                        None => response,
                    };
                    return response.body(Body::from(body.to_string())).unwrap();
                }
                match path.as_str() {
                    KEY if recent > 20 => reply(429, json!({})),
                    KEY => reply(200, json!({"success":true,"data":{"object":"token_usage","total_available":500000 + recent,"expires_at":2_000_000_000}})),
                    BALANCE => reply(200, json!({"success":true,"data":{"quota":750000,"used_quota":250000,"request_count":12}})),
                    STATUS => reply(200, json!({"data":{"quota_per_unit":500000,"quota_display_type":"USD"}})),
                    "/v1/usage" => reply(404, json!({})),
                    _ => panic!("unexpected route"),
                }
            }
        })
        .await;
        let upstream = Self {
            site,
            now,
            seen,
            instead,
            gate,
        };
        (dir, service, upstream)
    }
    fn advance(&self, seconds: u64) {
        self.now.fetch_add(seconds, Ordering::SeqCst);
    }
    fn answer(&self, path: &'static str, status: u16, retry: Option<&'static str>, body: Value) {
        self.instead
            .lock()
            .unwrap()
            .insert(path, (status, retry, body));
    }
    fn usual(&self, path: &'static str) {
        self.instead.lock().unwrap().remove(path);
    }
    fn times(&self, path: &str, token: Option<&str>) -> Vec<u64> {
        let seen = self.seen.lock().unwrap();
        seen.iter()
            .filter(|(p, t, _)| p == path && token.is_none_or(|token| t == token))
            .map(|(_, _, at)| *at)
            .collect()
    }
    fn count(&self, path: &str) -> usize {
        self.times(path, None).len()
    }
    fn input(&self, service: &Service, id: i64, key: &str) -> Query {
        service
            .input(
                id,
                &json!({"base_url":self.site.base,"api_key":key}),
                &json!({"account":id}),
            )
            .unwrap()
    }
    fn site(&self) -> String {
        site_of(&self.site.base)
    }
}
fn site_of(base: &str) -> String {
    ::settlement::upstream::site(base).unwrap()
}
/// The most of `times` within any 20 minutes.
fn busiest(times: &[u64]) -> usize {
    let within = |end: u64| {
        let times = times.iter();
        times.filter(|t| **t <= end && **t + 1200 > end).count()
    };
    times.iter().map(|end| within(*end)).max().unwrap()
}

#[tokio::test]
async fn polling_a_site_leaves_room_for_settlement_and_manual_queries() {
    // Tokens per account, whether settlement also reads the site, whether somebody
    // keeps pressing refresh; then the most key requests in any 20 minutes:
    // automatic, settlement, all.
    for (tokens, settlement, pressing, expected) in [
        (&[true, true][..], false, false, (6, 0, 6)),
        (&[true][..], false, false, (5, 0, 5)),
        (&[false][..], true, false, (5, 10, 15)),
        (&[true, false][..], true, true, (3, 5, 18)),
    ] {
        let (_dir, s, upstream) = NewApi::start().await;
        let keys = ["fixture-key-a", "fixture-key-b"];
        for (id, token) in (1..).zip(tokens) {
            if *token {
                set_token(&s, id, "fixture-account");
            }
        }
        let (mut automatic, mut settled, mut manual) = (vec![], vec![], vec![]);
        // An hour of polling every account every minute in the same order.
        for minute in 0..60 {
            for (id, key) in (1..).zip(keys).take(tokens.len()) {
                let before = upstream.count(KEY);
                let input = upstream.input(&s, id, key);
                let view = s.query(input, false).await.unwrap();
                assert_eq!((view.state.as_str(), &view.error), ("ok", &None));
                automatic.extend(upstream.times(KEY, None).drain(before..));
            }
            let now = unix(&s.clock);
            if settlement && minute % 2 == 0 {
                let site = upstream.site();
                if s.key_requests().take(&site, false, now).is_ok() {
                    settled.push(now);
                }
            }
            if pressing {
                let before = upstream.count(KEY);
                s.query(upstream.input(&s, 1, keys[0]), true).await.unwrap();
                manual.extend(upstream.times(KEY, None).drain(before..));
            }
            upstream.advance(60);
        }
        let all = [&automatic[..], &settled, &manual].concat();
        let most = |times: &[u64]| if times.is_empty() { 0 } else { busiest(times) };
        assert_eq!((most(&automatic), most(&settled), most(&all)), expected);
        assert!(busiest(&all) <= 18 && busiest(&automatic) <= 6);
        // Every key had its turns, and balances never waited for them.
        let turns: Vec<usize> = keys[..tokens.len()]
            .iter()
            .map(|key| upstream.times(KEY, Some(key)).len())
            .collect();
        assert!(turns.iter().all(|n| *n >= 6), "{turns:?}");
        let balances = tokens.iter().filter(|token| **token).count() * 60;
        assert!(upstream.count(BALANCE) >= balances);
        assert_eq!(upstream.count(STATUS), 1);
    }
}

#[tokio::test]
async fn a_limited_key_keeps_its_quota_while_the_balance_goes_on() {
    let (_dir, s, upstream) = NewApi::start().await;
    set_token(&s, 1, "fixture-account");
    let query = |force| s.query(upstream.input(&s, 1, "fixture-key"), force);
    // Limited before anything was read: just the balance, without an error.
    upstream.answer(KEY, 429, None, json!({}));
    let first = query(false).await.unwrap();
    assert_eq!(first.state, "ok");
    assert_eq!(first.plans.len(), 1);
    assert_eq!(first.plans[0].name, "账户余额");
    assert_eq!(first.plans[0].unit, "USD");
    assert_eq!(first.plans[0].remaining, Some(1.5));
    assert_eq!((&first.error, first.retry_at), (&None, None));
    assert_eq!(first.key_success_at, None);
    assert!(!serde_json::to_string(&first).unwrap().contains("fixture-"));
    // Nobody at the site asks for five minutes, not even by hand.
    upstream.usual(KEY);
    upstream.advance(299);
    query(true).await.unwrap();
    assert_eq!(upstream.count(KEY), 1);
    upstream.advance(1);
    let read = query(true).await.unwrap();
    assert_eq!(upstream.count(KEY), 2);
    assert_eq!(read.plans[1].name, "Key 额度");
    assert_eq!(read.key_success_at, Some(START + 300));

    // A minute after the next 429 the balance is read again; the quota stays.
    upstream.advance(240);
    upstream.answer(KEY, 429, Some("90.5"), json!({}));
    query(false).await.unwrap();
    assert_eq!(upstream.count(KEY), 3);
    upstream.advance(60);
    let balances = upstream.count(BALANCE);
    let later = query(false).await.unwrap();
    assert_eq!(upstream.count(BALANCE), balances + 1);
    assert_eq!(upstream.count(KEY), 3);
    assert_eq!(later.plans, read.plans);
    assert_eq!(later.expires_at_unix, Some(2_000_000_000));
    assert_eq!((later.state.as_str(), &later.error), ("ok", &None));
    assert_eq!(later.retry_at, None);
    assert_eq!(later.success_at, Some(START + 600));
    assert_eq!(later.key_success_at, read.key_success_at);
    // The key is next as soon as the pause is over.
    upstream.usual(KEY);
    upstream.advance(60);
    query(false).await.unwrap();
    assert_eq!(upstream.count(KEY), 4);
}

#[tokio::test]
async fn accounts_share_one_key_and_keep_the_last_result_between_its_turns() {
    let (_dir, s, upstream) = NewApi::start().await;
    let query = |id, key, force| s.query(upstream.input(&s, id, key), force);
    let (a, b) = tokio::join!(query(1, "shared", false), query(2, "shared", false));
    let first = a.unwrap();
    assert_eq!(first.plans, b.unwrap().plans);
    assert_eq!(upstream.count(KEY), 1);
    // Not this key's turn: the reading keeps its time, the check does not.
    upstream.advance(60);
    let kept = query(1, "shared", false).await.unwrap();
    assert_eq!(upstream.count(KEY), 1);
    assert_eq!((kept.state.as_str(), &kept.plans), ("ok", &first.plans));
    assert_eq!(kept.checked_at, Some(START + 60));
    assert_eq!(kept.success_at, Some(START));
    assert_eq!(kept.next_refresh_at, Some(START + 120));
    // A second key at the site doubles the interval while it is in use.
    upstream.advance(140);
    query(3, "other", false).await.unwrap();
    query(2, "shared", false).await.unwrap();
    assert_eq!(upstream.times(KEY, Some("shared")), [START]);
    upstream.advance(180);
    query(1, "shared", false).await.unwrap();
    query(2, "shared", false).await.unwrap();
    assert_eq!(upstream.times(KEY, Some("shared")), [START, START + 380]);
    // A deleted account does not count any more.
    query(3, "other", true).await.unwrap();
    s.forget(3);
    upstream.advance(200);
    query(1, "shared", false).await.unwrap();
    assert_eq!(upstream.times(KEY, Some("shared")).len(), 3);

    // With new credentials nothing old is left, even when the site has no room.
    s.key_requests().pause(&upstream.site(), START + 1000);
    let replaced = query(1, "replaced", false).await.unwrap();
    assert_eq!(replaced.state, "error");
    assert!(replaced.plans.is_empty() && replaced.success_at.is_none());
    assert_eq!(replaced.error.as_deref(), Some("额度查询被限流"));
    assert_eq!(replaced.retry_at, Some(START + 1000));
    // An account that was read before shows no error.
    upstream.advance(60);
    let kept = query(2, "shared", true).await.unwrap();
    assert_eq!((kept.state.as_str(), kept.retry_at), ("ok", None));
    assert_eq!(kept.success_at, Some(START + 580));
}

#[tokio::test]
async fn a_failed_key_request_is_shown_once_and_the_reading_stays() {
    let (_dir, s, upstream) = NewApi::start().await;
    let query = || s.query(upstream.input(&s, 1, "fixture-key"), false);
    let read = query().await.unwrap();
    upstream.answer(KEY, 302, None, json!({}));
    upstream.advance(200);
    let failed = query().await.unwrap();
    assert_eq!(
        (failed.state.as_str(), &failed.plans),
        ("error", &read.plans)
    );
    // Neither between its turns nor while the site pauses is there anything new to report.
    upstream.advance(60);
    let between = query().await.unwrap();
    s.key_requests().pause(&upstream.site(), START + 900);
    upstream.advance(200);
    for kept in [between, query().await.unwrap()] {
        assert_eq!((kept.state.as_str(), &kept.error), ("ok", &None));
        assert_eq!((kept.success_at, &kept.plans), (Some(START), &read.plans));
    }
    assert_eq!(upstream.count(KEY), 2);
}

#[tokio::test]
async fn a_manual_query_does_not_bring_replaced_credentials_back() {
    let (_dir, s, upstream) = NewApi::start().await;
    set_token(&s, 1, "fixture-account");
    let query = |key, force| {
        let (s, input) = (s.clone(), upstream.input(&s, 1, key));
        async move { s.query(input, force).await.unwrap() }
    };
    query("old", false).await;
    upstream.advance(60);
    // Only a manual query still has room.
    let now = unix(&s.clock);
    while s.key_requests().take(&upstream.site(), true, now).is_ok() {}
    let gate = Arc::new(Barrier::new(2));
    *upstream.gate.lock().unwrap() = Some(gate.clone());
    let automatic = tokio::spawn(query("old", false));
    gate.wait().await;
    *upstream.gate.lock().unwrap() = None;
    let manual = tokio::spawn(query("old", true));
    tokio::task::yield_now().await;
    let replaced = query("new", false).await;
    gate.wait().await;
    automatic.await.unwrap();
    manual.await.unwrap();
    assert_eq!(upstream.times(KEY, Some("old")), [START]);
    let shown = s.cached(&upstream.input(&s, 1, "new"));
    assert_eq!(shown.unwrap().unwrap().version, replaced.version);
}

#[tokio::test]
async fn a_manual_query_catches_up_on_the_key_an_automatic_one_skipped() {
    let (_dir, s, upstream) = NewApi::start().await;
    set_token(&s, 1, "fixture-account");
    let query = |force| {
        let (s, input) = (s.clone(), upstream.input(&s, 1, "fixture-key"));
        async move { s.query(input, force).await.unwrap() }
    };
    query(false).await;
    for room in [true, false] {
        upstream.advance(60);
        let asked = upstream.count(KEY);
        if !room {
            let now = unix(&s.clock);
            while s.key_requests().take(&upstream.site(), false, now).is_ok() {}
        }
        let gate = Arc::new(Barrier::new(2));
        *upstream.gate.lock().unwrap() = Some(gate.clone());
        let automatic = tokio::spawn(query(false));
        gate.wait().await;
        *upstream.gate.lock().unwrap() = None;
        let manual = tokio::spawn(query(true));
        tokio::task::yield_now().await;
        gate.wait().await;
        let read = automatic.await.unwrap().key_success_at.unwrap();
        let manual = tokio::time::timeout(Duration::from_secs(5), manual)
            .await
            .expect("a manual query does not wait for room")
            .unwrap();
        assert_eq!(upstream.count(KEY), asked + usize::from(room));
        let now = unix(&s.clock);
        assert_eq!(manual.key_success_at, Some(if room { now } else { read }));
        assert_eq!((manual.state.as_str(), manual.retry_at), ("ok", None));
    }
}

#[tokio::test]
async fn only_complete_units_are_kept_and_a_limited_status_does_not_stop_the_key() {
    let (_dir, s, upstream) = NewApi::start().await;
    let query = || s.query(upstream.input(&s, 1, "fixture-key"), true);
    for (body, asked) in [
        (json!({"data":{"quota_per_unit":500000}}), 1),
        (json!({}), 2),
    ] {
        upstream.answer(STATUS, 200, None, body);
        let raw = query().await.unwrap();
        assert_eq!(raw.plans[0].unit, "额度单位");
        assert_eq!(upstream.count(STATUS), asked);
    }
    for (retry, wait) in [(Some("1.5"), 2), (None, 60)] {
        upstream.answer(STATUS, 429, retry, json!({}));
        let limited = query().await.unwrap();
        assert_eq!((limited.state.as_str(), limited.retry_at), ("ok", None));
        assert_eq!(limited.plans[0].unit, "额度单位");
        assert_eq!(
            limited.error.as_deref(),
            Some("额度已更新，单位查询失败：额度查询被限流")
        );
        let asked = (upstream.count(STATUS), upstream.count(KEY));
        upstream.advance(wait - 1);
        query().await.unwrap();
        assert_eq!(
            (upstream.count(STATUS), upstream.count(KEY)),
            (asked.0, asked.1 + 1)
        );
        upstream.advance(1);
    }
    upstream.usual(STATUS);
    let asked = upstream.count(STATUS) + 1;
    for (wait, expected) in [(0, asked), (6 * 3600 - 1, asked), (1, asked + 1)] {
        upstream.advance(wait);
        let shown = query().await.unwrap();
        assert_eq!((shown.plans[0].unit.as_str(), &shown.error), ("USD", &None));
        assert_eq!(upstream.count(STATUS), expected);
    }
    // A failed or empty answer after that keeps the units that were known.
    upstream.advance(6 * 3600);
    for code in [500, 200] {
        upstream.answer(STATUS, code, None, json!({}));
        assert_eq!(query().await.unwrap().plans[0].unit, "USD");
    }
}

#[tokio::test]
async fn automatic_detection_falls_back_and_redacts_echoed_secrets() {
    let site=site(|req| async move {
        match req.uri().path() {
            "/site/v1/usage" => reply(404,json!({})),
            "/site/api/usage/token/" => reply(200,json!({"success":true,"data":{"object":"token_usage","total_available":1000,"total_used":500,"total_granted":1500,"subscriptions":[{"name":"fixture-key","amount_total":2000,"amount_used":1000}]}})),
            "/site/api/status" => reply(200,json!({"data":{"quota_per_unit":100,"quota_display_type":"CNY","usd_exchange_rate":7}})),
            _ => panic!("unexpected protocol"),
        }
    }).await;
    let (_dir, s) = fixture();
    let v = s.query(input(&s, &site, 1), true).await.unwrap();
    assert_eq!(v.source.as_deref(), Some("newapi"));
    assert_eq!(v.plans[0].remaining, Some(70.));
    assert_eq!(v.subscriptions[0].plans[0].remaining, Some(70.));
    assert!(v.subscriptions[0].name.is_none());
}

#[tokio::test]
async fn replacing_credentials_does_not_allow_old_flight_to_overwrite_new_cache() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (e, r) = (entered.clone(), release.clone());
    let site = site(move |req| {
        let (e, r) = (e.clone(), r.clone());
        async move {
            if req.headers()["authorization"] == "Bearer fixture-key" {
                e.notify_one();
                r.notified().await;
                reply(200, json!({"balance":1}))
            } else {
                reply(200, json!({"balance":9}))
            }
        }
    })
    .await;
    let (_dir, s) = fixture();
    let old = input(&s, &site, 1);
    let task = {
        let s = s.clone();
        tokio::spawn(async move { s.query(old, true).await })
    };
    entered.notified().await;
    let replacement = || {
        s.input(
            1,
            &json!({"base_url":site.base,"api_key":"fixture-new-key"}),
            &json!({"parent":2}),
        )
        .unwrap()
    };
    let new = s.query(replacement(), true).await.unwrap();
    release.notify_one();
    task.await.unwrap().unwrap();
    let cached = s.query(replacement(), false).await.unwrap();
    assert_eq!(cached.plans, new.plans);
    assert_eq!(cached.plans[0].remaining, Some(9.));
}

#[tokio::test]
async fn unsupported_auth_network_and_redirect_are_distinct() {
    for (status, state, text) in [
        (404, "unsupported", "不可查询"),
        (401, "error", "认证失败"),
        (503, "error", "暂时不可用"),
        (302, "error", "跳转"),
    ] {
        let site = site(move |_| async move { reply(status, json!({})) }).await;
        let (_dir, s) = fixture();
        let v = s.query(input(&s, &site, 1), true).await.unwrap();
        assert_eq!(v.state, state);
        assert!(v.error.unwrap().contains(text));
    }
    let site = site(|_| async { reply(StatusCode::OK.as_u16(), json!({"balance":4})) }).await;
    let (_dir, s) = fixture();
    s.query(input(&s, &site, 1), true).await.unwrap();
    site.task.abort();
    let v = s.query(input(&s, &site, 1), true).await.unwrap();
    assert_eq!(v.state, "error");
    assert_eq!(v.plans[0].remaining, Some(4.));
}

#[test]
fn settings_are_private_persistent_conflict_checked_and_allow_explicit_clear() {
    let (dir, s) = fixture();
    let initial = s.settings().unwrap();
    for n in [1, 9, 86401] {
        assert!(settings_request(
            &json!({"seconds":n,"expected_revision":initial["revision"]}),
            false
        )
        .is_err());
    }
    set_seconds(&s, 120);
    assert!(s
        .save_settings_validated(
            &json!({"seconds":60,"expected_revision":initial["revision"]}),
            None
        )
        .is_err());
    set_token(&s, 1, "fixture-account");
    let public = s.account_settings(1).unwrap();
    assert_eq!(public["has_access_token"], true);
    assert!(!public.to_string().contains("fixture-account"));
    assert_eq!(
        s.account_access_token(1).unwrap(),
        json!({"account_id":1,"access_token":"fixture-account"})
    );
    assert_eq!(s.account_access_token(2).unwrap_err().status.as_u16(), 404);
    s.save_settings_validated(&json!({"expected_revision":public["revision"]}), Some(1))
        .unwrap();
    assert_eq!(s.account_settings(1).unwrap(), public);
    let restored = Service::new(dir.path().join("quota.json")).unwrap();
    assert_eq!(restored.settings().unwrap()["seconds"], 120);
    assert_eq!(restored.account_settings(1).unwrap(), public);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(dir.path().join("quota.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    set_token(&s, 1, "");
    assert_eq!(s.account_settings(1).unwrap()["has_access_token"], false);
    assert!(s.account_access_token(1).is_err());
}

#[tokio::test]
async fn unit_query_backoff_keeps_raw_values_and_respects_http_date_and_fractional_delay() {
    let at = chrono::Utc::now();
    for (code, retry) in [
        (429, "1.5".to_string()),
        (
            503,
            httpdate::fmt_http_date(SystemTime::from(at) + Duration::from_secs(180)),
        ),
    ] {
        let requests = Arc::new(AtomicUsize::new(0));
        let calls = requests.clone();
        let site = site(move |req| {
            let (calls,retry)=(calls.clone(),retry.clone());
            async move {
                calls.fetch_add(1,Ordering::SeqCst);
                match req.uri().path() {
                    "/site/v1/usage" => reply(404,json!({})),
                    "/site/api/usage/token/" => reply(200,json!({"success":true,"data":{"object":"token_usage","total_available":1000}})),
                    "/site/api/status" => Response::builder().status(code).header("retry-after",retry).body(Body::empty()).unwrap(),
                    _ => panic!("unexpected route"),
                }
            }
        }).await;
        let (_dir, mut s) = fixture();
        s.clock = Arc::new(move || at);
        let value = s.query(input(&s, &site, 1), true).await.unwrap();
        assert_eq!(value.state, "ok");
        assert_eq!(value.plans[0].unit, "额度单位");
        assert_eq!(value.plans[0].remaining, Some(1000.));
        assert!(value.error.is_some());
        // Only the units wait; the account and its key can be asked again.
        assert_eq!(value.retry_at, None);
        let wait = {
            let units = s.shared.units.lock().unwrap();
            let failure = units.values().next().unwrap().failure.clone();
            failure.unwrap().retry_at.unwrap() - unix(&s.clock)
        };
        assert!(if code == 429 {
            wait == 2
        } else {
            (180..=181).contains(&wait)
        });
        s.query(input(&s, &site, 1), true).await.unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 4);
    }
}

#[tokio::test]
async fn shutdown_releases_coalesced_waiters_queued_slots_and_blocks_new_queries() {
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let site = site(move |_| {
        let count = count.clone();
        async move {
            count.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<Response<Body>>().await
        }
    })
    .await;
    let (_dir, s) = fixture();
    let mut queries = Vec::new();
    for id in [1, 1, 2, 3, 4] {
        let q = input(&s, &site, id);
        let service = s.clone();
        queries.push(tokio::spawn(async move { service.query(q, false).await }));
    }
    tokio::time::timeout(Duration::from_secs(3), async {
        while hits.load(Ordering::SeqCst) < 3 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    s.close().await;
    for query in queries {
        assert!(tokio::time::timeout(Duration::from_secs(1), query)
            .await
            .unwrap()
            .unwrap()
            .is_err());
    }
    assert_eq!(hits.load(Ordering::SeqCst), 3);
    assert!(s.shared.entries.lock().unwrap().is_empty());
    assert_eq!(s.shared.auto_permits.available_permits(), 3);
    assert_eq!(s.shared.manual_permits.available_permits(), 6);
    assert!(s.query(input(&s, &site, 5), true).await.is_err());
    assert_eq!(hits.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn removed_accounts_do_not_repopulate_samples_and_keep_live_cache_and_settings() {
    let gate = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    let (g, n) = (gate.clone(), started.clone());
    let site = site(move |_| {
        let (g, n) = (g.clone(), n.clone());
        async move {
            n.notify_one();
            g.notified().await;
            reply(200, json!({"balance":12}))
        }
    })
    .await;
    let (_dir, s) = fixture();
    let service = s.clone();
    let q = input(&s, &site, 1);
    set_token(&s, 1, "fixture-saved-access-token");
    let settings = s.account_settings(1).unwrap();
    let query = tokio::spawn(async move { service.query(q, true).await });
    started.notified().await;
    s.forget(1);
    gate.notify_one();
    assert_eq!(query.await.unwrap().unwrap().state, "ok");
    assert!(!s.shared.entries.lock().unwrap().contains_key("1"));
    let service = s.clone();
    let q = input(&s, &site, 2);
    let query = tokio::spawn(async move { service.query(q, true).await });
    started.notified().await;
    gate.notify_one();
    let live = query.await.unwrap().unwrap();
    s.retain_accounts(&[json!({"id":2})]);
    assert_eq!(
        s.query(input(&s, &site, 2), false)
            .await
            .unwrap()
            .checked_at,
        live.checked_at
    );
    assert_eq!(s.account_settings(1).unwrap(), settings);
    s.remove_deleted_accounts(&BTreeSet::from([1, 999]))
        .unwrap();
    assert_eq!(s.account_settings(1).unwrap()["has_access_token"], false);
    s.retain_accounts(&[]);
    assert!(s.shared.entries.lock().unwrap().is_empty());
    s.close().await;
}

#[tokio::test]
async fn protocol_kind_cache_skips_redundant_sub2_probe_and_falls_back_on_404() {
    let sub_hits = Arc::new(AtomicUsize::new(0));
    let new_mode = Arc::new(AtomicUsize::new(0));
    let (sh, nm) = (sub_hits.clone(), new_mode.clone());
    let site = site(move |req| {
        let (sh, nm) = (sh.clone(), nm.clone());
        async move {
            match req.uri().path() {
                "/site/v1/usage" => {
                    let count = sh.fetch_add(1, Ordering::SeqCst);
                    if nm.load(Ordering::SeqCst) == 1 && count >= 1 {
                        reply(200, json!({"balance":99}))
                    } else {
                        reply(404, json!({}))
                    }
                }
                "/site/api/usage/token/" => {
                    if nm.load(Ordering::SeqCst) == 0 {
                        reply(
                            200,
                            json!({"success":true,"data":{"object":"token_usage","total_available":500}}),
                        )
                    } else {
                        reply(404, json!({}))
                    }
                }
                "/site/api/status" => reply(
                    200,
                    json!({"data":{"quota_per_unit":100,"quota_display_type":"USD"}}),
                ),
                _ => panic!("unexpected route"),
            }
        }
    })
    .await;
    let (_dir, s) = fixture();
    assert!(s.cached(&input(&s, &site, 1)).unwrap().is_none());
    let v1 = s.query(input(&s, &site, 1), true).await.unwrap();
    assert_eq!(v1.source.as_deref(), Some("newapi"));
    assert_eq!(v1.plans[0].remaining, Some(5.));
    assert_eq!(sub_hits.load(Ordering::SeqCst), 1);
    assert_eq!(
        s.cached(&input(&s, &site, 1)).unwrap().unwrap().plans[0].remaining,
        Some(5.)
    );

    // Second manual query against same base_url skips /v1/usage probe!
    let v2 = s.query(input(&s, &site, 2), true).await.unwrap();
    assert_eq!(v2.source.as_deref(), Some("newapi"));
    assert_eq!(sub_hits.load(Ordering::SeqCst), 1);

    // If /api/usage/token/ later returns 404, falls back to /v1/usage seamlessly!
    new_mode.store(1, Ordering::SeqCst);
    let v3 = s.query(input(&s, &site, 2), true).await.unwrap();
    assert_eq!(v3.source.as_deref(), Some("sub2api"));
    assert_eq!(v3.plans[0].remaining, Some(99.));
    assert_eq!(sub_hits.load(Ordering::SeqCst), 2);
}
