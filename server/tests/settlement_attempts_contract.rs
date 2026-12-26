//! The failed requests the embedded settlement service reads: upstream request
//! IDs from the error log, page by page, and only where the source has them.
#[path = "common/harness.rs"]
mod test_harness;

use settlement::FailedAttempts;
use sub2ops_server::runtime::Runtime;

type Attempt = (i64, i64, String, String);

/// The attempts, the last row looked at and whether more may follow.
async fn page(runtime: &Runtime, after: i64) -> Option<(Vec<Attempt>, i64, bool)> {
    match runtime.failed_attempts(after).await.expect("error log") {
        FailedAttempts::Unsupported => None,
        FailedAttempts::Page {
            attempts,
            last_id,
            more,
        } => {
            let attempts = attempts
                .into_iter()
                .map(|a| (a.account_id, a.user_id, a.upstream_request_id, a.created_at));
            Some((attempts.collect(), last_id, more))
        }
    }
}

#[tokio::test]
async fn failed_requests_are_paged_and_optional() {
    let seed = r#"DELETE FROM ops_error_logs;
        INSERT INTO ops_error_logs (id,created_at,user_id,upstream_errors) VALUES
        (11,'2025-01-10T01:00:00Z',3,'[{"account_id":601,"upstream_request_id":"fixture-up-1","message":"fixture"},{"account_id":"602","upstream_request_id":" fixture-up-2 "}]'),
        (12,'2025-01-10T02:00:00Z',NULL,'[{"account_id":601,"upstream_request_id":"fixture-no-user"}]'),
        (13,'2025-01-10T02:00:00Z',0,'[{"account_id":601,"upstream_request_id":"fixture-no-user"}]'),
        (14,'2025-01-10T03:00:00Z',3,'[{"account_id":601},{"account_id":601,"upstream_request_id":" "},{"upstream_request_id":"fixture-no-account"},{"account_id":"other","upstream_request_id":"fixture-no-account"},7]'),
        (15,'2025-01-10T04:00:00Z',3,'{"account_id":601,"upstream_request_id":"fixture-not-a-list"}'),
        (16,'2025-01-10T05:00:00.25Z',4,'[{"account_id":601,"upstream_request_id":"fixture-up-1"}]'),
        (17,'2025-01-10T06:00:00Z',4,'[]')"#;
    let mut database =
        test_harness::IsolatedDatabase::new("settlement_attempts", None, Some(seed)).await;
    let dir = tempfile::tempdir().expect("owned state directory");
    // Runtimes that overlap need a state directory each.
    let start = async |name: &str| {
        let state = dir.path().join(name);
        std::fs::create_dir(&state).expect("owned state directory");
        Runtime::new(test_harness::runtime_settings(
            database.runtime_url("settlement_runtime"),
            &state,
            "http://127.0.0.1:9",
        ))
        .await
        .expect("runtime on fixture schema")
    };
    let runtime = start("current").await;
    let row =
        |account: i64, user: i64, id: &str, at: &str| (account, user, id.to_owned(), at.to_owned());
    let last = row(601, 4, "fixture-up-1", "2025-01-10 05:00:00.250000+00:00");
    assert_eq!(
        page(&runtime, 0).await.expect("supported"),
        (
            vec![
                row(601, 3, "fixture-up-1", "2025-01-10 01:00:00+00:00"),
                row(602, 3, "fixture-up-2", "2025-01-10 01:00:00+00:00"),
                last.clone(),
            ],
            17,
            false
        )
    );
    assert_eq!(
        page(&runtime, 12).await.expect("supported"),
        (vec![last], 17, false)
    );
    assert_eq!(
        page(&runtime, 17).await.expect("supported"),
        (vec![], 17, false)
    );

    let pool = &runtime.db.pool;
    let run = async |statement: &'static str| {
        sqlx::query(statement).execute(pool).await.unwrap();
    };
    run("INSERT INTO ops_error_logs (id,user_id,upstream_errors) \
         SELECT 100+n,5,jsonb_build_array(jsonb_build_object('account_id',601,'upstream_request_id','fixture-many-'||n)) \
         FROM generate_series(1,2000) n")
    .await;
    let (first, reached, more) = page(&runtime, 17).await.expect("supported");
    assert_eq!((first.len(), reached, more), (2000, 2100, true));
    assert_eq!(
        page(&runtime, reached).await.expect("supported"),
        (vec![], 2100, false)
    );

    // An older source has no user or no upstream events on its error log. (One
    // without the log keeps Sub2Ops from starting.)
    run("ALTER TABLE ops_error_logs DROP COLUMN user_id").await;
    assert!(page(&runtime, 0).await.is_none());
    run("ALTER TABLE ops_error_logs ADD COLUMN user_id bigint, DROP COLUMN upstream_errors").await;
    let other = start("older").await;
    assert!(page(&other, 0).await.is_none());
    other.close().await;

    runtime.close().await;
    drop((other, runtime));
    database.close(true).await;
}
