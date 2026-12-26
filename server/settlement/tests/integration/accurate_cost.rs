use crate::support;

use serde_json::{Value, json};
use settlement::store;
use support::legacy::{END, Harness, START, assert_error, cycle_row, mutate};

fn cycle_payload(account_id: i64, cost: &str, start: &str) -> Value {
    json!({
        "account_id": account_id,
        "name": format!("Fixture account {account_id}"),
        "cost": cost,
        "creditor_id": 2,
        "start": start,
    })
}

struct CycleFixture<'a> {
    account_id: i64,
    cost_fen: i64,
    cost_kind: &'a str,
    status: &'a str,
    start: &'a str,
    start_locked: i64,
    vendor_period_id: Option<i64>,
}

async fn insert_cycle(harness: &Harness, fixture: CycleFixture<'_>) -> i64 {
    let mut db = harness.app.service.store.write().await.unwrap();
    sqlx::query(
        "INSERT INTO profiles(account_id,name,kind) VALUES(?,?,'paid') ON CONFLICT(account_id) DO UPDATE SET name=excluded.name,kind='paid'",
    )
    .bind(fixture.account_id)
    .bind(format!("Fixture account {}", fixture.account_id))
    .execute(&mut *db)
    .await
    .unwrap();
    let id = sqlx::query(
        "INSERT INTO cycles(account_id,name,cost_fen,creditor_id,start,start_mode,start_lower,start_confirmed,start_locked,cost_kind,vendor_period_id) VALUES(?,?,?,2,?,'exact',?,1,?,?,?)",
    )
    .bind(fixture.account_id)
    .bind(format!("Fixture account {}", fixture.account_id))
    .bind(fixture.cost_fen)
    .bind(fixture.start)
    .bind(fixture.start)
    .bind(fixture.start_locked)
    .bind(fixture.cost_kind)
    .bind(fixture.vendor_period_id)
    .execute(&mut *db)
    .await
    .unwrap()
    .last_insert_rowid();
    if fixture.status != "open" {
        sqlx::query("UPDATE cycles SET status=? WHERE id=?")
            .bind(fixture.status)
            .bind(id)
            .execute(&mut *db)
            .await
            .unwrap();
    }
    db.commit().await.unwrap();
    id
}

async fn rows(harness: &Harness, table: &str) -> Vec<Value> {
    let mut db = harness.app.service.store.read().await.unwrap();
    let order = if table == "profiles" { "rowid" } else { "id" };
    let rows = store::all(
        &mut db,
        &format!("SELECT * FROM {table} ORDER BY {order}"),
        &[],
    )
    .await
    .unwrap();
    db.commit().await.unwrap();
    rows
}

#[tokio::test]
async fn cancelled_cycles_do_not_overlap_but_locked_upgrade_start_remains_a_boundary() {
    let harness = Harness::new().await;
    let cancelled = insert_cycle(
        &harness,
        CycleFixture {
            account_id: 100,
            cost_fen: 100,
            cost_kind: "estimated",
            status: "cancelled",
            start: START,
            start_locked: 0,
            vendor_period_id: None,
        },
    )
    .await;
    assert_eq!(cycle_row(&harness, cancelled).await["status"], "cancelled");
    let replacement = mutate(
        &harness,
        "cancelled-overlap-replacement",
        "create",
        &cycle_payload(100, "2.00", START),
    )
    .await
    .unwrap();
    assert_eq!(
        cycle_row(&harness, replacement["id"].as_i64().unwrap()).await["status"],
        "open"
    );

    let locked = insert_cycle(
        &harness,
        CycleFixture {
            account_id: 200,
            cost_fen: 200,
            cost_kind: "exact",
            status: "cancelled",
            start: END,
            start_locked: 1,
            vendor_period_id: None,
        },
    )
    .await;
    assert_eq!(cycle_row(&harness, locked).await["start_locked"], 1);
    assert_error(
        mutate(
            &harness,
            "locked-start-before-boundary",
            "create",
            &cycle_payload(200, "3.00", START),
        )
        .await,
        409,
        "不能早于已锁定的升级付费起点",
    );
    let at_boundary = mutate(
        &harness,
        "locked-start-at-boundary",
        "create",
        &cycle_payload(200, "3.00", END),
    )
    .await
    .unwrap();
    assert_eq!(
        cycle_row(&harness, at_boundary["id"].as_i64().unwrap()).await["start"],
        "2025-02-01T00:00:00.000000+00:00"
    );
}

#[tokio::test]
async fn accurate_cost_is_required_while_free_and_start_estimate_contracts_remain() {
    let harness = Harness::new().await;
    let free = json!({"name":"Fixture free account","version":null});
    let free_result = mutate(&harness, "free-300", "free:300", &free)
        .await
        .unwrap();
    assert_eq!(
        mutate(&harness, "free-300", "free:300", &free)
            .await
            .unwrap(),
        free_result
    );
    let mut changed_free = free.clone();
    changed_free["name"] = json!("changed");
    assert_error(
        mutate(&harness, "free-300", "free:300", &changed_free).await,
        409,
        "其他请求",
    );

    let estimated_upgrade = json!({
        "name":"Estimated upgrade",
        "cost":"10.00",
        "creditor_id":2,
        "cost_kind":"estimated",
        "version":1,
    });
    assert_error(
        mutate(
            &harness,
            "upgrade-estimated",
            "upgrade-paid:300",
            &estimated_upgrade,
        )
        .await,
        422,
        "准确成本",
    );
    assert!(rows(&harness, "cycles").await.is_empty());

    let exact_upgrade = json!({
        "name":"Exact upgrade",
        "cost":"10.00",
        "creditor_id":2,
        "cost_kind":"exact",
        "version":1,
    });
    let upgraded = mutate(
        &harness,
        "upgrade-exact",
        "upgrade-paid:300",
        &exact_upgrade,
    )
    .await
    .unwrap();
    assert_eq!(
        mutate(
            &harness,
            "upgrade-exact",
            "upgrade-paid:300",
            &exact_upgrade
        )
        .await
        .unwrap(),
        upgraded
    );
    let mut changed_upgrade = exact_upgrade.clone();
    changed_upgrade["cost"] = json!("11.00");
    assert_error(
        mutate(
            &harness,
            "upgrade-exact",
            "upgrade-paid:300",
            &changed_upgrade,
        )
        .await,
        409,
        "其他请求",
    );
    let upgraded_cycle = cycle_row(&harness, upgraded["cycle_id"].as_i64().unwrap()).await;
    assert_eq!(upgraded_cycle["cost_kind"], "exact");
    assert_eq!(upgraded_cycle["start_locked"], 1);

    let mut estimated_create = cycle_payload(400, "1.00", START);
    estimated_create["cost_kind"] = json!("estimated");
    assert_error(
        mutate(&harness, "create-estimated", "create", &estimated_create).await,
        422,
        "准确成本",
    );
    let mut date_estimate = cycle_payload(400, "1.00", "2025-01-10T14:30:59+08:00");
    date_estimate["start_mode"] = json!("date_estimate");
    date_estimate["cost_kind"] = json!("exact");
    let date_cycle = mutate(&harness, "create-date-estimate", "create", &date_estimate)
        .await
        .unwrap();
    let date_id = date_cycle["id"].as_i64().unwrap();
    let row = cycle_row(&harness, date_id).await;
    assert_eq!(row["cost_kind"], "exact");
    assert_eq!(row["start_confirmed"], 0);
    let mut stale_edit = date_estimate.clone();
    stale_edit["version"] = json!(0);
    assert_error(
        mutate(
            &harness,
            "date-estimate-stale-edit",
            &format!("edit:{date_id}"),
            &stale_edit,
        )
        .await,
        409,
        "周期已更新",
    );
}
