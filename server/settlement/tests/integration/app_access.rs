//! The App's entry: API calls from the embedding server as one configured
//! administrator, and the account deletions they lead to.
use crate::support;

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use axum::{
    Json, Router,
    http::StatusCode,
    routing::{delete, get},
};
use serde_json::{Value, json};
use settlement::{Call, Deletion, Embedded, Reply, error::Result};
use support::{
    host::FakeHost,
    http::{HttpHarness, Session, default_fake_auth},
    legacy::fixture_data,
};

const ADMIN: i64 = 1;
const START: &str = "2025-01-01T00:00:00+00:00";
const END: &str = "2025-02-01T00:00:00+00:00";

struct Setup {
    web: HttpHarness,
    service: Embedded,
    host: Arc<FakeHost>,
    /// Deletions Sub2API received from the settlement service itself.
    web_deletions: Arc<AtomicUsize>,
}

impl Setup {
    async fn new(external_writes: bool) -> Self {
        let host = Arc::new(FakeHost::default());
        let web_deletions = Arc::new(AtomicUsize::new(0));
        let counter = web_deletions.clone();
        let upstream = Router::new()
            .route("/api/v1/auth/me", get(default_fake_auth))
            .route(
                "/api/v1/admin/accounts/{id}",
                delete(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                    std::future::ready(Json(json!({"code": 0})))
                }),
            );
        let (web, service) =
            HttpHarness::embedded(fixture_data(), upstream, host.clone(), |config| {
                config.external_writes = external_writes;
            })
            .await;
        // Joins or follows the first sync, which runs in the background.
        web.app.service.sync(true).await.expect("fixture sync");
        Self {
            web,
            service,
            host,
            web_deletions,
        }
    }

    async fn call(&self, method: &str, path: &str, body: Value, key: &str) -> Result<Value> {
        call(&self.service, method, path, body, key).await
    }

    async fn ok(&self, method: &str, path: &str, body: Value, key: &str) -> Value {
        self.call(method, path, body, key)
            .await
            .unwrap_or_else(|error| panic!("{method} {path}: {} {error}", error.status))
    }

    /// Settle an account's cycle and queue its deletion, both from the App.
    async fn settle_and_delete(&self, account: i64) -> i64 {
        let key = |step: &str| format!("app-{step}-{account}");
        let cycle = self
            .ok("POST", "cycles", cycle(account), &key("cycle"))
            .await["id"]
            .clone();
        let preview = self
            .ok(
                "POST",
                "previews",
                json!({"ids":[cycle],"expense_ids":[],"end":END}),
                &key("preview"),
            )
            .await["id"]
            .clone();
        let payload = json!({"preview_id":preview,"renewals":[],"delete_cycle_ids":[cycle]});
        let result = self
            .ok("POST", "settlements", payload, &key("settle"))
            .await;
        let job = &result["deletions"][0];
        assert_eq!(job["account_id"], account);
        assert!(job.get("origin").is_none() && job.get("session_id").is_none());
        job["id"].as_i64().unwrap()
    }

    async fn job(&self, id: i64) -> Value {
        job(&self.web, id).await
    }

    /// The task once the background job is done with it.
    async fn handled(&self, id: i64) -> Value {
        for _ in 0..400 {
            let job = self.job(id).await;
            if job["status"] != "queued" && job["status"] != "running" {
                return job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("deletion {id} was not handled");
    }

    /// Mark accounts as deleted in the source database.
    fn deletes_from_source(&self) -> impl Fn(i64) + Send + 'static {
        let path = self.web.fixture_path.clone();
        move |id| {
            edit_source(&path, |source| {
                for account in source["accounts"].as_array_mut().unwrap() {
                    if account["id"] == id {
                        account["deleted"] = json!(true);
                    }
                }
            })
        }
    }

    async fn close(self) {
        self.service.shutdown().await;
        self.web.close().await;
    }
}

async fn call(
    service: &Embedded,
    method: &str,
    path: &str,
    body: Value,
    key: &str,
) -> Result<Value> {
    let (path, query) = path
        .split_once('?')
        .map_or((path, None), |(p, q)| (p, Some(q)));
    let call = Call {
        method,
        path,
        query,
        idempotency_key: (!key.is_empty()).then_some(key),
        body: (method != "GET").then_some(body),
    };
    match service.call(ADMIN, call).await? {
        Reply::Json(value) => Ok(value),
        Reply::File { name, content } => {
            Ok(json!({"name":name,"content":String::from_utf8(content).unwrap()}))
        }
    }
}

fn cycle(account: i64) -> Value {
    json!({"account_id":account,"name":format!("Fixture root {account}"),"cost":"100.00","creditor_id":2,"start":START})
}

async fn job(web: &HttpHarness, id: i64) -> Value {
    let jobs = web.rows("account_deletions").await;
    jobs.into_iter().find(|job| job["id"] == id).unwrap()
}

fn edit_source(path: &std::path::Path, edit: impl FnOnce(&mut Value)) {
    let mut source: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    edit(&mut source);
    std::fs::write(path, serde_json::to_vec(&source).unwrap()).unwrap();
}

async fn web_retry(web: &HttpHarness, session: &Session, job: &Value, key: &str) -> Value {
    let path = format!("/account-deletions/{}/retry", job["id"]);
    let body = json!({"version": job["version"]});
    let (status, value) = web.post(session, &path, &body, key).await;
    assert_eq!(status, StatusCode::OK, "{value}");
    value
}

/// The marks on the audit entries of one deletion task, oldest first.
async fn deletion_audit(web: &HttpHarness, job: i64) -> Vec<(String, Value)> {
    web.rows("audit")
        .await
        .into_iter()
        .filter_map(|row| {
            let payload: Value = serde_json::from_str(row["payload"].as_str().unwrap()).unwrap();
            (payload["deletion_id"] == job).then(|| {
                (
                    row["action"].as_str().unwrap().to_owned(),
                    payload["via"].clone(),
                )
            })
        })
        .collect()
}

#[tokio::test]
async fn app_calls_share_the_web_api_and_mark_their_audit_entries() {
    let s = Setup::new(false).await;
    let session = s.web.login("fixture-admin-token", ADMIN).await;

    let expected = json!({
        "id": ADMIN, "name": "Fixture Admin", "role": "admin", "version": settlement::VERSION,
    });
    assert_eq!(s.ok("GET", "me", Value::Null, "").await, expected);
    let bootstrap = s.ok("GET", "bootstrap", Value::Null, "").await;
    assert_eq!(bootstrap["me"], expected);

    let (status, _) = s
        .web
        .post(&session, "/cycles", &cycle(100), "web-create")
        .await;
    assert_eq!(status, StatusCode::OK);
    let created = s.ok("POST", "cycles", cycle(200), "app-create").await;
    assert_eq!(
        s.ok("POST", "cycles", cycle(200), "app-create").await,
        created,
        "the same key replays"
    );
    let detail = s
        .ok("GET", &format!("cycles/{}", created["id"]), Value::Null, "")
        .await;
    assert_eq!(detail["cycle"]["account_id"], 200);
    let marks = s
        .web
        .rows("audit")
        .await
        .into_iter()
        .map(|row| {
            assert_eq!(row["actor_id"], ADMIN);
            serde_json::from_str::<Value>(row["payload"].as_str().unwrap()).unwrap()["via"].clone()
        })
        .collect::<Vec<_>>();
    assert_eq!(marks, [Value::Null, json!("app")]);
    // Both ways of reading the log tell them apart, newest first.
    let log = s.ok("GET", "audit", Value::Null, "").await;
    assert_eq!(log["items"][0]["payload"]["via"], "app");
    assert!(log["items"][1]["payload"].get("via").is_none());

    let export = s
        .ok("GET", "audit.csv?action=create_cycle", Value::Null, "")
        .await;
    assert_eq!(export["name"], "settlement-audit.csv");
    let content = export["content"].as_str().unwrap();
    assert!(content.starts_with('\u{feff}'));
    let marked: Vec<bool> = content
        .lines()
        .skip(1)
        .map(|row| row.contains(r#"""via"":""app"""#))
        .collect();
    assert_eq!(marked, [true, false]);

    for (method, path, key, status) in [
        ("POST", "cycles", "", 400),
        ("DELETE", "cycles", "app-method", 405),
        ("POST", "nowhere", "app-route", 404),
        ("GET", "orders?scope=nobody", "", 422),
        ("POST", "cycles", "app-create", 409),
    ] {
        let error = s
            .call(method, path, cycle(300), key)
            .await
            .expect_err("refused");
        assert_eq!(error.status, status, "{method} {path}: {error}");
    }

    let base = format!("http://{}", s.web.address);
    let client = &s.web.client;
    let health = client.get(format!("{base}/settlement/healthz")).send();
    assert_eq!(health.await.unwrap().status(), StatusCode::OK);
    let metrics = client.get(format!("{base}/metrics")).send().await.unwrap();
    assert_eq!(metrics.status(), StatusCode::NOT_FOUND);

    s.service.shutdown().await;
    let stopped = s.call("GET", "overview", Value::Null, "").await;
    assert_eq!(stopped.unwrap_err().status, 503);
    s.web.close().await;
}

#[tokio::test]
async fn app_identity_is_checked_against_the_source_on_every_call() {
    let s = Setup::new(false).await;
    s.ok("GET", "overview", Value::Null, "").await;
    let original = std::fs::read(&s.web.fixture_path).unwrap();
    for (field, value, reason) in [
        ("role", json!("user"), "不是管理员"),
        ("status", json!("disabled"), "已停用"),
        ("deleted", json!(true), "已删除"),
        ("id", json!(99), "不存在"),
    ] {
        edit_source(&s.web.fixture_path, |source| {
            source["users"][0][field] = value;
        });
        for (method, path) in [("GET", "overview"), ("POST", "cycles")] {
            let error = s
                .call(method, path, cycle(300), "app-identity")
                .await
                .expect_err(reason);
            assert_eq!(error.status, 403);
            assert_eq!(
                error.message,
                format!("App 操作身份不可用：用户 #1 {reason}，请检查 SETTLEMENT_APP_ADMIN_ID")
            );
        }
        std::fs::write(&s.web.fixture_path, &original).unwrap();
        s.ok("GET", "overview", Value::Null, "").await;
    }
    assert!(s.web.rows("cycles").await.is_empty());
    s.close().await;
}

#[tokio::test]
async fn app_deletions_go_through_the_host_and_web_tasks_keep_their_own_path() {
    let s = Setup::new(true).await;
    let session = s.web.login("fixture-admin-token", ADMIN).await;
    let remove = s.deletes_from_source();

    // Confirmed: the source no longer lists the account.
    s.host.on_delete(move |id| {
        remove(id);
        Deletion::Confirmed
    });
    let confirmed = s.settle_and_delete(200).await;
    let done = s.handled(confirmed).await;
    assert_eq!(
        (&done["status"], &done["origin"]),
        (&json!("done"), &json!("app"))
    );
    assert!(done["session_id"].is_null());
    assert_eq!(
        deletion_audit(&s.web, confirmed).await,
        [
            ("request_account_deletion".to_owned(), json!("app")),
            ("account_deletion_done".to_owned(), json!("app")),
        ]
    );

    // A definite refusal keeps the account and says why.
    s.host
        .on_delete(|_| Deletion::Failed("账号正在执行其他操作".into()));
    let refused = s.settle_and_delete(300).await;
    let failed = s.handled(refused).await;
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["error"], "账号正在执行其他操作");

    // A web retry leaves the App's path and checks the web session again.
    assert_eq!(s.web_deletions.load(Ordering::SeqCst), 0);
    web_retry(&s.web, &session, &failed, "web-retry").await;
    let retried = s.handled(refused).await;
    assert_eq!(s.web_deletions.load(Ordering::SeqCst), 1);
    assert_eq!(*s.host.deletions.lock().unwrap(), [200, 300]);
    assert_eq!(retried["origin"], "web");
    assert!(retried["session_id"].is_string());

    // An App retry hands it back to the host. An unknown outcome is not a
    // failure: a later look at the source decides.
    let retry = format!("account-deletions/{refused}/retry");
    s.host.on_delete(|_| Deletion::Unknown);
    let queued = s
        .ok(
            "POST",
            &retry,
            json!({"version":retried["version"]}),
            "app-retry-1",
        )
        .await;
    assert_eq!(queued["status"], "queued");
    let unknown = s.handled(refused).await;
    assert_eq!(unknown["status"], "verify");
    assert_eq!(unknown["origin"], "app");
    assert!(unknown["session_id"].is_null());
    s.service.app.pending_deletions().await.unwrap();
    let present = s.job(refused).await;
    assert_eq!(present["status"], "failed");
    assert_eq!(present["error"], "账号仍存在，请重试删除");

    // The administrator lost access while the task was waiting: the host is not asked.
    let original = std::fs::read(&s.web.fixture_path).unwrap();
    edit_source(&s.web.fixture_path, |source| {
        source["users"][0]["status"] = json!("disabled");
    });
    let mut db = s.web.app.service.store.write().await.unwrap();
    settlement::store::exec(
        &mut db,
        "UPDATE account_deletions SET status='queued' WHERE id=?",
        &[json!(refused)],
    )
    .await
    .unwrap();
    db.commit().await.unwrap();
    s.service.app.pending_deletions().await.unwrap();
    let present = s.job(refused).await;
    assert_eq!(present["status"], "failed");
    assert_eq!(
        present["error"],
        "App 操作身份不可用：用户 #1 已停用，请检查 SETTLEMENT_APP_ADMIN_ID"
    );
    std::fs::write(&s.web.fixture_path, &original).unwrap();

    let remove = s.deletes_from_source();
    s.host.on_delete(move |id| {
        remove(id);
        Deletion::Unknown
    });
    s.ok(
        "POST",
        &retry,
        json!({"version":present["version"]}),
        "app-retry-2",
    )
    .await;
    assert_eq!(s.handled(refused).await["status"], "done");
    assert_eq!(*s.host.deletions.lock().unwrap(), [200, 300, 300, 300]);
    assert_eq!(s.web_deletions.load(Ordering::SeqCst), 1);
    s.close().await;
}

#[tokio::test]
async fn deletions_continue_on_their_own_path_after_a_restart() {
    // Without external writes nothing is sent before the restart.
    let s = Setup::new(false).await;
    let session = s.web.login("fixture-admin-token", ADMIN).await;
    let from_app = s.settle_and_delete(200).await;
    let interrupted = s.settle_and_delete(300).await;
    let from_web = {
        let (_, cycle) = s
            .web
            .post(&session, "/cycles", &cycle(400), "web-cycle")
            .await;
        let body = json!({"ids":[cycle["id"]],"expense_ids":[],"end":END});
        let (_, preview) = s
            .web
            .post(&session, "/previews", &body, "web-preview")
            .await;
        let body =
            json!({"preview_id":preview["id"],"renewals":[],"delete_cycle_ids":[cycle["id"]]});
        let (status, settled) = s
            .web
            .post(&session, "/settlements", &body, "web-settle")
            .await;
        assert_eq!(status, StatusCode::OK, "{settled}");
        settled["deletions"][0]["id"].as_i64().unwrap()
    };
    // The process stops while the host is deleting 300.
    {
        let mut db = s.web.app.service.store.write().await.unwrap();
        sqlx::query("UPDATE account_deletions SET status='running' WHERE id=?")
            .bind(interrupted)
            .execute(&mut *db)
            .await
            .unwrap();
        db.commit().await.unwrap();
    }
    s.deletes_from_source()(300);
    s.service.shutdown().await;

    let remove = s.deletes_from_source();
    s.host.on_delete(move |id| {
        remove(id);
        Deletion::Confirmed
    });
    let mut config = s.web.app.config.clone();
    config.external_writes = true;
    let restarted = settlement::start(config, Some(s.host.clone()))
        .await
        .expect("restart on the same ledger");
    restarted.app.pending_deletions().await.unwrap();
    let mut db = restarted.app.service.store.read().await.unwrap();
    let states: Vec<(i64, String, String)> =
        sqlx::query_as("SELECT id,status,origin FROM account_deletions ORDER BY id")
            .fetch_all(&mut *db)
            .await
            .unwrap();
    drop(db);
    assert_eq!(
        states,
        [
            (from_app, "done".to_owned(), "app".to_owned()),
            (interrupted, "done".to_owned(), "app".to_owned()),
            // Sub2API confirmed it but the fixture still lists the account.
            (from_web, "failed".to_owned(), "web".to_owned()),
        ]
    );
    assert_eq!(*s.host.deletions.lock().unwrap(), [200]);
    assert_eq!(s.web_deletions.load(Ordering::SeqCst), 1);
    restarted.shutdown().await;
    s.web.close().await;
}

#[tokio::test]
async fn app_deletions_fail_clearly_without_a_host() {
    let s = Setup::new(false).await;
    let job = s.settle_and_delete(200).await;
    s.service.shutdown().await;
    let mut config = s.web.app.config.clone();
    config.external_writes = true;
    let alone = settlement::start(config, None).await.unwrap();
    alone.app.pending_deletions().await.unwrap();
    let mut db = alone.app.service.store.read().await.unwrap();
    let (status, error): (String, String) =
        sqlx::query_as("SELECT status,error FROM account_deletions WHERE id=?")
            .bind(job)
            .fetch_one(&mut *db)
            .await
            .unwrap();
    drop(db);
    assert_eq!(status, "failed");
    assert_eq!(error, "此删除由 App 发起，请在 Sub2Ops 中重试");
    assert!(s.host.deletions.lock().unwrap().is_empty());
    alone.shutdown().await;
    s.web.close().await;
}
