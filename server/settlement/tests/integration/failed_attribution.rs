//! Deductions of requests that failed locally: charged to the user whose failed
//! request recorded the upstream request ID, and to nobody on any doubt.
use crate::support;

use std::sync::Arc;

use axum::{Router, http::StatusCode, routing::get};
use reqwest::Method;
use serde_json::{Value, json};
use settlement::{Embedded, FailedAttempt, store};
use support::{
    host::FakeHost,
    http::{HttpHarness, Session, default_fake_auth},
};

const START: &str = "2025-01-01T00:00:00+00:00";
const END: &str = "2025-02-01T00:00:00+00:00";
const STALE_ATTEMPTS: &str = "失败请求记录尚未读取到结束时间，请稍后重新预览";
const CHANGED: &str = "上游实扣记录已更新，请重新预览";

/// Every request here has the same model and tokens, so an unexplained deduction
/// pairs with any successful request within five seconds.
fn local(id: i64, account: i64, user: i64, amount: &str, at: &str, request_id: &str) -> Value {
    json!({
        "id": id, "account_id": account, "user_id": user, "amount": amount,
        "created_at": at, "request_id": request_id, "model": "fixture-model",
        "input_tokens": 10, "output_tokens": 20, "cache_read_tokens": 0,
        "cache_creation_tokens": 0,
    })
}

fn failed(row: i64, account: i64, user: i64, request_id: &str, at: &str) -> (i64, FailedAttempt) {
    (
        row,
        FailedAttempt {
            account_id: account,
            user_id: user,
            upstream_request_id: request_id.to_owned(),
            created_at: at.to_owned(),
        },
    )
}

struct Setup {
    web: HttpHarness,
    _service: Embedded,
    host: Arc<FakeHost>,
    admin: Session,
}

impl Setup {
    /// Accounts 600 (child 601) and 700 with import-only new-api sources that
    /// cover the whole period, so that nothing is fetched.
    async fn new(mut usage: Vec<Value>, log: Option<Vec<(i64, FailedAttempt)>>) -> Self {
        let account = |id: i64, parent: Option<i64>| {
            json!({
                "id": id, "name": format!("Fixture {id}"), "platform": "openai",
                "status": "active", "deleted": false, "parent_account_id": parent,
                "created_at": "2024-12-01T00:00:00+00:00",
            })
        };
        usage.push(local(1, 800, 2, "1", "2024-12-31T00:00:00+00:00", "anchor"));
        let source = json!({
            "accounts": [account(600, None), account(601, Some(600)), account(700, None), account(800, None)],
            "users": support::legacy::fixture_data()["users"].clone(),
            "usage": usage,
            "cleanups": [],
        });
        let host = Arc::new(FakeHost::default());
        *host.attempts.lock().unwrap() = log;
        let router = Router::new().route("/api/v1/auth/me", get(default_fake_auth));
        let (web, service) = HttpHarness::embedded(source, router, host.clone(), |_| {}).await;
        web.app.service.sync(true).await.expect("fixture sync");
        let admin = web.login("fixture-admin-token", 1).await;
        let s = Self {
            web,
            _service: service,
            host,
            admin,
        };
        for account in [600, 700] {
            s.execute(&format!(
                "INSERT INTO upstream_sources(account_id,kind,base_url,enabled,version,generation,created_at,updated_at) \
                 VALUES({account},'new_api','https://upstream.example.invalid',1,1,{account},'{START}','{START}')"
            ))
            .await;
            s.execute(&format!(
                "INSERT INTO upstream_state(generation,account_id,kind,covered_from,covered_until,refund_from,refund_until,version) \
                 VALUES({account},{account},'new_api','2024-12-01T00:00:00.000000+00:00','2025-02-02T00:00:00.000000+00:00', \
                        '2024-12-01T00:00:00.000000+00:00','2025-02-02T00:00:00.000000+00:00',1)"
            ))
            .await;
        }
        s
    }

    async fn execute(&self, sql: &str) {
        let mut db = self.web.app.service.store.write().await.unwrap();
        store::exec(&mut db, sql, &[]).await.unwrap();
        db.commit().await.unwrap();
    }

    async fn value(&self, sql: &str) -> Value {
        let mut db = self.web.app.service.store.read().await.unwrap();
        let rows = store::all(&mut db, sql, &[]).await.unwrap();
        db.commit().await.unwrap();
        rows[0]["value"].clone()
    }

    /// An upstream deduction `(request ID, time within the period, amount)`.
    async fn charged(&self, account: i64, records: &[(&str, &str, &str)]) {
        for (request_id, at, amount) in records {
            self.execute(&format!(
                "INSERT INTO upstream_records(account_id,generation,request_id,created_at,model,input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,amount,origin) \
                 VALUES({account},{account},'{request_id}','{at}.000000+00:00','fixture-model',10,20,0,0,'{amount}','api')"
            ))
            .await;
        }
    }

    async fn refunded(&self, account: i64, request_id: &str, amount: &str) {
        self.execute(&format!(
            "INSERT INTO upstream_refunds(account_id,generation,refund_key,original_request_id,refund_amount,created_at,origin) \
             VALUES({account},{account},'refund-{request_id}','{request_id}','{amount}','2025-01-20T00:00:00.000000+00:00','api')"
        ))
        .await;
    }

    fn log(&self, entry: (i64, FailedAttempt)) {
        self.host
            .attempts
            .lock()
            .unwrap()
            .get_or_insert_default()
            .push(entry);
    }

    async fn write(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let key = uuid::Uuid::new_v4().to_string();
        self.web
            .request(Method::POST, &self.admin, path, Some(&body), Some(&key))
            .await
    }

    async fn cycle(&self, account: i64, cost: &str) -> i64 {
        let (status, cycle) = self
            .write(
                "cycles",
                json!({
                    "account_id": account, "name": format!("Fixture {account}"), "cost": cost,
                    "creditor_id": 2, "start": START, "start_mode": "exact", "cost_kind": "exact",
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{cycle}");
        cycle["id"].as_i64().unwrap()
    }

    /// The preview ID and the cycle's calculation.
    async fn preview(&self, cycle: i64) -> (Value, Value) {
        let (status, preview) = self
            .write("previews", json!({"ids": [cycle], "end": END}))
            .await;
        assert_eq!(status, StatusCode::OK, "{preview}");
        (preview["id"].clone(), preview["cycles"][0].clone())
    }

    async fn settle(&self, preview: &Value) -> (StatusCode, Value) {
        self.write("settlements", json!({"preview_id": preview}))
            .await
    }
}

/// `user → (amount in fen, consumption, matched, attributed)`.
fn split(calc: &Value) -> Vec<(i64, Option<i64>, &str, &str, &str)> {
    calc["allocations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            (
                a["user_id"].as_i64().unwrap(),
                a["amount_fen"].as_i64(),
                a["consumption"].as_str().unwrap(),
                a["upstream_amount"].as_str().unwrap(),
                a["attributed_amount"].as_str().unwrap_or("none"),
            )
        })
        .collect()
}

fn attribution(calc: &Value) -> Value {
    let summary = &calc["upstream"];
    json!([
        summary["status"],
        summary["attributed_count"],
        summary["attributed_amount"],
        summary["attributed_applied"],
    ])
}

#[tokio::test]
async fn a_failed_charge_goes_to_its_user_instead_of_a_similar_request() {
    let s = Setup::new(
        vec![
            local(11, 600, 2, "10", "2025-01-10T01:00:00+00:00", "id-a"),
            local(12, 600, 3, "5", "2025-01-10T02:00:00+00:00", "id-b"),
        ],
        Some(Vec::new()),
    )
    .await;
    s.charged(
        600,
        &[
            ("id-a", "2025-01-10T01:00:00", "1"),
            ("up-failed", "2025-01-10T02:00:03", "0.5"),
        ],
    )
    .await;
    let cycle = s.cycle(600, "20.00").await;

    // Nothing explains the second deduction, so it pairs by model, tokens and time.
    let (_, before) = s.preview(cycle).await;
    assert_eq!(attribution(&before), json!(["ok", null, null, null]));
    assert_eq!(
        split(&before),
        [
            (2, Some(1333), "10", "1", "none"),
            (3, Some(667), "5", "0.5", "none")
        ]
    );

    // It was another user's failed request on the child account.
    for row in 1..5 {
        s.log(failed(row, 600, 2, &format!("other-{row}"), START));
    }
    s.log(failed(5, 601, 4, "up-failed", "2025-01-10T02:00:04+00:00"));
    let (_, calc) = s.preview(cycle).await;
    assert_eq!(attribution(&calc), json!(["partial", 1, "0.5", true]));
    let summary = &calc["upstream"];
    assert_eq!(summary["matched_count"], 1);
    assert_eq!(summary["unmatched_local_count"], 1);
    assert_eq!(summary["upstream_only_count"], 0);
    assert_eq!(summary["ratio"], "0.1", "the attribution is not in it");
    // L×(m+a) + (M−T)×n: 10×1, 1×5 and 10×0.5.
    assert_eq!(
        split(&calc),
        [
            (2, Some(1000), "10", "1", "0"),
            (3, Some(500), "5", "0", "0"),
            (4, Some(500), "0", "0", "0.5"),
        ]
    );
    assert_eq!(calc["allocations"][1]["estimated_amount"], "0.5");
    assert_eq!(calc["can_settle"], true);

    // Users see their own amount and whether it counts, not the totals.
    let other = s.web.login("fixture-other-token", 4).await;
    let (_, detail) = s.web.get(&other, &format!("cycles/{cycle}")).await;
    assert_eq!(detail["upstream"]["attributed_applied"], true);
    assert!(detail["upstream"].get("attributed_count").is_none());
    assert_eq!(split(&detail).len(), 1);
    assert_eq!(detail["allocations"][0]["attributed_amount"], "0.5");
}

#[tokio::test]
async fn doubtful_ids_stay_unattributed_and_repeated_ones_count_once() {
    let at = "2025-01-10T03:00:00+00:00";
    let s = Setup::new(
        vec![
            local(11, 600, 2, "2", "2025-01-10T01:00:00+00:00", "succeeded"),
            local(12, 600, 2, "3", "2025-02-01T00:01:00+00:00", "across-end"),
        ],
        Some(vec![
            failed(1, 600, 3, "succeeded", at),
            failed(2, 600, 3, "across-end", at),
            failed(3, 600, 3, "two-users", at),
            failed(4, 601, 4, "two-users", at),
            failed(5, 600, 4, "repeated", at),
            failed(6, 600, 4, "repeated", "2025-01-10T03:00:01+00:00"),
            failed(7, 601, 4, "repeated", at),
            failed(8, 700, 4, "elsewhere", at),
            failed(9, 600, 3, "nothing", at),
        ]),
    )
    .await;
    s.charged(
        600,
        &[
            ("succeeded", "2025-01-10T01:00:00", "1"),
            ("two-users", "2025-01-11T00:00:00", "1"),
            ("repeated", "2025-01-12T00:00:00", "1"),
            ("elsewhere", "2025-01-13T00:00:00", "1"),
            ("nothing", "2025-01-14T00:00:00", "0"),
            ("across-end", "2025-01-31T23:59:30", "1"),
        ],
    )
    .await;
    let cycle = s.cycle(600, "10.00").await;
    let (_, calc) = s.preview(cycle).await;
    assert_eq!(attribution(&calc), json!(["ok", 2, "1", true]));
    assert_eq!(calc["upstream"]["matched_count"], 1);
    assert_eq!(calc["upstream"]["upstream_only_count"], 3);
    assert_eq!(calc["upstream"]["upstream_only_amount"], "3");
    assert_eq!(
        split(&calc),
        [(2, Some(500), "2", "1", "0"), (4, Some(500), "0", "0", "1")]
    );

    // Reading the log again neither repeats evidence nor expires anything.
    let versions = "SELECT group_concat(version) AS value FROM upstream_state";
    let count = "SELECT count(*) AS value FROM upstream_attempts";
    let before = (s.value(versions).await, s.value(count).await);
    assert_eq!(before.1, 8);
    s.web.app.service.sync_attempts().await.unwrap();
    assert_eq!((s.value(versions).await, s.value(count).await), before);
    let (_, again) = s.preview(cycle).await;
    assert_eq!(again["upstream"], calc["upstream"]);
}

#[tokio::test]
async fn failed_charges_alone_split_a_cycle_net_of_refunds() {
    let s = Setup::new(
        Vec::new(),
        Some(vec![
            failed(1, 600, 3, "failed-1", "2025-01-10T00:00:00+00:00"),
            failed(2, 600, 4, "failed-2", "2025-01-11T00:00:00+00:00"),
            failed(3, 600, 4, "failed-3", "2025-01-12T00:00:00+00:00"),
            failed(4, 700, 4, "failed-4", "2025-01-12T00:00:00+00:00"),
        ]),
    )
    .await;
    s.charged(
        600,
        &[
            ("failed-1", "2025-01-10T00:00:00", "3"),
            ("failed-2", "2025-01-11T00:00:00", "1"),
            ("failed-3", "2025-01-12T00:00:00", "2"),
        ],
    )
    .await;
    s.refunded(600, "failed-3", "1").await;
    s.charged(700, &[("failed-4", "2025-01-12T00:00:00", "2")])
        .await;
    s.refunded(700, "failed-4", "2").await;

    let cycle = s.cycle(600, "10.00").await;
    let (_, calc) = s.preview(cycle).await;
    assert_eq!(attribution(&calc), json!(["ok", 3, "5", true]));
    assert_eq!(calc["upstream"]["refund_amount"], "1");
    assert_eq!(calc["total_consumption"], "0");
    let expected = [(3, Some(600), "0", "0", "3"), (4, Some(400), "0", "0", "2")];
    assert_eq!(split(&calc), expected);

    // Without local records too, the deductions must reach the last failure.
    s.execute("UPDATE upstream_state SET refund_until='2025-01-11T12:00:00.000000+00:00' WHERE generation=600")
        .await;
    let (_, stale) = s.preview(cycle).await;
    assert_eq!(stale["upstream"]["status"], "stale");
    assert_eq!(stale["can_settle"], false);
    s.execute("UPDATE upstream_state SET refund_until='2025-02-02T00:00:00.000000+00:00' WHERE generation=600")
        .await;

    let (id, _) = s.preview(cycle).await;
    let (status, settled) = s.settle(&id).await;
    assert_eq!(status, StatusCode::OK, "{settled}");
    let snapshot: Value = serde_json::from_str(
        s.value("SELECT snapshot AS value FROM settlements")
            .await
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(split(&snapshot), expected);
    assert_eq!(
        s.value("SELECT group_concat(payer_id||':'||amount_fen) AS value FROM orders")
            .await,
        "3:600,4:400"
    );

    // A fully refunded charge has no amount to split by.
    let cycle = s.cycle(700, "10.00").await;
    let (_, calc) = s.preview(cycle).await;
    assert_eq!(attribution(&calc), json!(["no_match", 1, "0", false]));
    assert_eq!(split(&calc), [(2, Some(1000), "0", "0", "0")]);
}

#[tokio::test]
async fn attribution_is_reported_but_unused_without_a_ratio() {
    let at = "2025-01-10T03:00:00+00:00";
    let s = Setup::new(
        vec![
            local(11, 600, 2, "4", "2025-01-10T01:00:00+00:00", "id-a"),
            local(12, 700, 2, "0", "2025-01-10T01:00:00+00:00", "id-b"),
            local(13, 700, 3, "1", "2025-01-10T02:00:00+00:00", "id-c"),
        ],
        Some(vec![
            failed(1, 600, 4, "failed-1", at),
            failed(2, 700, 4, "failed-2", at),
        ]),
    )
    .await;
    s.charged(600, &[("failed-1", "2025-01-10T03:00:00", "0.5")])
        .await;
    s.charged(
        700,
        &[
            ("id-b", "2025-01-10T01:00:00", "1"),
            ("failed-2", "2025-01-10T03:00:00", "0.5"),
        ],
    )
    .await;

    // No local record is matched: the local split stays, the user is listed.
    let cycle = s.cycle(600, "10.00").await;
    let (_, calc) = s.preview(cycle).await;
    assert_eq!(attribution(&calc), json!(["no_match", 1, "0.5", false]));
    assert_eq!(
        split(&calc),
        [
            (2, Some(1000), "4", "0", "0"),
            (4, Some(0), "0", "0", "0.5")
        ]
    );
    assert_eq!(calc["allocations"][1]["share"], "0");
    assert_eq!(calc["can_settle"], true);

    // The matched local consumption is zero: the split stays pending.
    let cycle = s.cycle(700, "10.00").await;
    let (_, calc) = s.preview(cycle).await;
    assert_eq!(attribution(&calc), json!(["blocked", 1, "0.5", false]));
    assert_eq!(
        split(&calc),
        [
            (2, None, "0", "1", "0"),
            (3, None, "1", "0", "0"),
            (4, None, "0", "0", "0.5"),
        ]
    );
    assert_eq!(calc["allocations"][2]["pending"], true);
}

#[tokio::test]
async fn a_late_failure_expires_views_and_previews() {
    let s = Setup::new(
        vec![local(11, 600, 2, "4", "2025-01-10T01:00:00+00:00", "id-a")],
        Some(vec![failed(9, 600, 2, "unrelated", START)]),
    )
    .await;
    s.charged(
        600,
        &[
            ("id-a", "2025-01-10T01:00:00", "1"),
            ("late", "2025-01-10T03:00:00", "1"),
        ],
    )
    .await;
    let cycle = s.cycle(600, "10.00").await;
    let (id, calc) = s.preview(cycle).await;
    assert_eq!(attribution(&calc), json!(["ok", null, null, null]));
    s.execute("UPDATE upstream_state SET refund_until='2099-01-01T00:00:00.000000+00:00'")
        .await;
    let row = async || {
        let (_, overview) = s.web.get(&s.admin, "overview").await;
        let accounts = overview["accounts"].as_array().unwrap().clone();
        accounts.into_iter().find(|a| a["id"] == 600).unwrap()["upstream"].clone()
    };
    assert!(row().await.get("attributed_count").is_none());

    // Its row got an ID below the last one read before it was committed.
    s.log(failed(5, 600, 3, "late", "2025-01-10T03:00:05+00:00"));
    s.web.app.service.sync_attempts().await.unwrap();
    assert_eq!(row().await["attributed_count"], 1);

    let (status, error) = s.settle(&id).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(error["detail"], CHANGED);
    let (id, calc) = s.preview(cycle).await;
    assert_eq!(attribution(&calc), json!(["ok", 1, "1", true]));

    // Evidence arriving while a settlement is under way stops it too.
    let service = &s.web.app.service;
    let admin = support::legacy::admin();
    let payload = json!({"preview_id": id});
    let prepared = service.prepare_settlement(&admin, &payload).await.unwrap();
    s.log(failed(10, 600, 4, "later", "2025-01-10T04:00:00+00:00"));
    service.sync_attempts().await.unwrap();
    let mut db = service.store.write().await.unwrap();
    let settled = service
        .settle(&mut db, &admin, &payload, prepared, None)
        .await;
    support::legacy::assert_error(settled, 409, CHANGED);
    drop(db);

    assert_eq!(s.settle(&id).await.0, StatusCode::OK);
}

#[tokio::test]
async fn an_unread_log_blocks_settlement_but_a_missing_one_does_not() {
    let usage = || {
        vec![
            local(11, 600, 2, "4", "2025-01-10T01:00:00+00:00", "id-a"),
            local(12, 600, 3, "4", "2025-01-10T02:00:00+00:00", "id-b"),
        ]
    };
    let records = [
        ("id-a", "2025-01-10T01:00:00", "1"),
        ("unexplained", "2025-01-10T05:00:00", "1"),
    ];
    // An older Sub2API without the log columns: as if there were no such feature.
    let s = Setup::new(usage(), None).await;
    s.charged(600, &records).await;
    let cycle = s.cycle(600, "10.00").await;
    let (_, plain) = s.preview(cycle).await;
    assert_eq!(plain["upstream"]["status"], "partial");
    assert_eq!(plain["can_settle"], true);
    assert!(!plain.to_string().contains("attributed"));
    assert_eq!(
        s.value("SELECT supported AS value FROM upstream_attempt_state")
            .await,
        0
    );

    let s = Setup::new(usage(), Some(vec![failed(1, 600, 4, "not-charged", START)])).await;
    s.charged(600, &records).await;
    let cycle = s.cycle(600, "10.00").await;
    let empty = s.cycle(700, "10.00").await;
    *s.host.attempts_error.lock().unwrap() = Some("database");
    for cycle in [cycle, empty] {
        let (id, calc) = s.preview(cycle).await;
        assert_eq!(calc["upstream"]["status"], "stale");
        assert_eq!(calc["can_settle"], false);
        assert_eq!(calc["cost_warning"], STALE_ATTEMPTS);
        let (status, error) = s.settle(&id).await;
        assert_eq!(status, StatusCode::CONFLICT, "{error}");
        assert_eq!(error["detail"], STALE_ATTEMPTS);
    }

    *s.host.attempts_error.lock().unwrap() = None;
    let (id, calc) = s.preview(cycle).await;
    // Failures the upstream did not charge for change nothing, digest included.
    assert_eq!(calc["upstream"], plain["upstream"]);
    assert_eq!(calc["allocations"], plain["allocations"]);
    assert_eq!(s.settle(&id).await.0, StatusCode::OK);
    assert_eq!(s.preview(empty).await.1["can_settle"], true);
}
