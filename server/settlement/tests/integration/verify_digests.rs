use crate::support;

use serde_json::json;
use settlement::service::verify;
use support::{
    legacy::{END, Harness, START, admin, assert_error, mutate},
    vendor::{bill_csv, confirm_vendor_bill, create_vendor, period_from_vendor, settle_group},
};

#[tokio::test]
async fn offline_verification_reads_a_closed_ledger_and_reports_tampering() {
    let harness = Harness::new().await;
    let vendor = create_vendor(&harness, &[100, 200], "6.00", "verify-vendor").await;
    confirm_vendor_bill(&harness, &period_from_vendor(&vendor), bill_csv())
        .await
        .expect("confirm group bill");
    let members: Vec<i64> = harness
        .rows("cycles")
        .await
        .iter()
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    settle_group(&harness, &members, json!([]), "verify-settle-group")
        .await
        .expect("settle group");
    let cycle = mutate(
        &harness,
        "verify-cycle",
        "create",
        &json!({"account_id":400,"name":"Fixture 400","cost":"7.01","creditor_id":2,"start":START,"start_mode":"exact","cost_kind":"exact"}),
    )
    .await
    .expect("create cycle");
    let expense = mutate(
        &harness,
        "verify-expense",
        "create-expense",
        &json!({"name":"Fixture expense","cost":"17.03","incurred_on":"2025-01-15","creditor_id":2,"allocation_mode":"equal","members":[{"user_id":3,"percent":null},{"user_id":4,"percent":null}]}),
    )
    .await
    .expect("create expense");
    let service = &harness.app.service;
    let preview = service
        .preview(
            &admin(),
            &json!({"ids":[cycle["id"]],"expense_ids":[expense["id"]],"end":END}),
        )
        .await
        .expect("preview settlement");
    let payload = json!({"preview_id":preview["id"],"renewals":[],"delete_cycle_ids":[]});
    let prepared = service
        .prepare_settlement(&admin(), &payload)
        .await
        .expect("prepare settlement");
    support::vendor::mutate_with_prepared(&harness, "verify-settle", "settle", &payload, prepared)
        .await
        .expect("settle cycle and expense");

    let path = service.store.path.clone();
    assert_error(verify::run(&path).await, 409, "WAL");
    service.store.close().await;
    let before = std::fs::read(&path).unwrap();
    assert!(verify::run(&path).await.unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let edit = |sql: &'static str| {
        let path = path.clone();
        async move {
            let store = settlement::store::Store::open(&path).await.unwrap();
            let mut db = store.write().await.unwrap();
            sqlx::query(sql).execute(&mut *db).await.unwrap();
            db.commit().await.unwrap();
            store.close().await;
        }
    };
    edit("UPDATE vendor_periods SET cost_fen=cost_fen+1").await;
    assert!(!verify::run(&path).await.unwrap());
    edit("DELETE FROM rust_schema_migrations WHERE version=(SELECT max(version) FROM rust_schema_migrations)").await;
    assert_error(verify::run(&path).await, 409, "账本结构版本");
}
