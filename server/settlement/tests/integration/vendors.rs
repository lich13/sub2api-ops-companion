use crate::support;

use serde_json::json;
use settlement::service::Prepared;
use support::{
    legacy::{
        END, Harness, START, admin, assert_error, cycle_for_account, cycle_row, mutate, payer,
        vendor_period_row,
    },
    vendor::{
        bill_csv, confirm_vendor_bill, create_vendor, mutate_with_prepared, period_from_vendor,
        settle_group,
    },
};

#[tokio::test]
async fn vendor_group_edit_requires_complete_original_members() {
    let harness = Harness::new().await;
    let vendor = create_vendor(&harness, &[100, 200], "6.00", "vendor-edit-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    let period_id = period["id"].as_i64().unwrap();
    let first_row = cycle_row(&harness, first).await;
    assert_error(
        mutate(
            &harness,
            "vendor-edit-missing-member",
            &format!("edit-vendor-period:{period_id}"),
            &json!({
                "version":period["version"],
                "cost":"6.00",
                "creditor_id":2,
                "start":START,
                "start_mode":"exact",
                "members":[{"cycle_id":first,"version":first_row["version"]}]
            }),
        )
        .await,
        409,
        "不能移出",
    );

    // A separately configured cycle cannot be smuggled into an existing group.
    let third = mutate(
        &harness,
        "vendor-edit-third-independent",
        "create",
        &json!({
            "account_id":300,
            "name":"Independent fixture account",
            "cost":"1.00",
            "creditor_id":2,
            "start":START,
            "start_mode":"exact",
            "cost_kind":"exact"
        }),
    )
    .await
    .expect("create independent configured cycle")["id"]
        .as_i64()
        .unwrap();
    let second_row = cycle_row(&harness, second).await;
    let third_row = cycle_row(&harness, third).await;
    assert_error(
        mutate(
            &harness,
            "vendor-edit-extra-member",
            &format!("edit-vendor-period:{period_id}"),
            &json!({
                "version":period["version"],
                "cost":"6.00",
                "creditor_id":2,
                "start":START,
                "start_mode":"exact",
                "members":[
                    {"cycle_id":first,"version":first_row["version"]},
                    {"cycle_id":second,"version":second_row["version"]},
                    {"cycle_id":third,"version":third_row["version"]}
                ]
            }),
        )
        .await,
        409,
        "不能移出或替换成员",
    );
}

#[tokio::test]
async fn vendor_group_period_edit_rejects_detached_payload() {
    let harness = Harness::new().await;
    let vendor = create_vendor(&harness, &[100, 200], "6.00", "vendor-edit-detached-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    let first_row = cycle_row(&harness, first).await;
    let second_row = cycle_row(&harness, second).await;
    assert_error(
        settlement::input::normalize(
            "edit-vendor-period",
            json!({
                "version":period["version"],
                "cost":"6.00",
                "creditor_id":2,
                "start":START,
                "start_mode":"exact",
                "members":[
                    {"cycle_id":first,"version":first_row["version"]},
                    {"cycle_id":second,"version":second_row["version"]}
                ],
                "detached":[{"cycle_id":second,"version":second_row["version"],"cost":"2.50","creditor_id":3}]
            }),
        ),
        422,
        "不支持的字段：detached",
    );
}

#[tokio::test]
async fn vendor_group_blocks_old_account_paths_and_redacts_bill_allocation() {
    let harness = Harness::new().await;
    let vendor = create_vendor(&harness, &[100, 200], "6.00", "vendor-bound-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let first_row = cycle_row(&harness, first).await;
    assert_error(
        mutate(
            &harness,
            "vendor-bound-edit",
            &format!("edit:{first}"),
            &json!({
                "account_id":100,
                "name":"changed",
                "cost":"3.00",
                "creditor_id":2,
                "start":START,
                "start_mode":"exact",
                "cost_kind":"exact",
                "version":first_row["version"]
            }),
        )
        .await,
        409,
        "账号组周期",
    );
    assert_error(
        mutate(
            &harness,
            "vendor-bound-start",
            &format!("start-confirm:{first}"),
            &json!({"version":first_row["version"],"start":START,"method":"provided_time","source_usage_id":null}),
        )
        .await,
        409,
        "账号组周期",
    );
    assert_error(
        harness
            .app
            .service
            .bill_preview(
                &admin(),
                first,
                &json!({"version":first_row["version"],"end":END,"allocation_mode":"proportional","file_name":"x.csv","csv":bill_csv()}),
            )
            .await,
        409,
        "账号组周期",
    );
    assert_error(
        harness
            .app
            .service
            .preview(&admin(), &json!({"ids":[first],"expense_ids":[],"end":END}))
            .await,
        409,
        "必须包含全部成员",
    );
    confirm_vendor_bill(&harness, &period, bill_csv())
        .await
        .expect("confirm vendor bill");
    let detail = harness
        .app
        .service
        .cycle_detail(&payer(), first)
        .await
        .expect("regular user cycle detail");
    assert!(detail.get("vendor_basis").is_none());
    assert!(detail["bill"].get("matched").is_none());
    assert!(
        detail["allocations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|share| share["user_id"] == payer()["id"])
    );
}

#[tokio::test]
async fn vendor_bill_difference_requires_explicit_confirmation_and_keeps_c_source() {
    let harness = Harness::new().await;
    let vendor = create_vendor(&harness, &[100, 200], "5.00", "vendor-difference-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    let preview = harness
        .app
        .service
        .vendor_bill_preview(
            &admin(),
            period["id"].as_i64().unwrap(),
            &json!({"version":period["version"],"end":END,"allocation_mode":"proportional","file_name":"difference.csv","csv":bill_csv()}),
        )
        .await
        .expect("preview difference bill");
    assert_eq!(preview["difference_required"], true);
    let prepared = harness
        .app
        .service
        .prepare_vendor_bill(
            &admin(),
            period["id"].as_i64().unwrap(),
            &json!({"preview_id":preview["id"]}),
        )
        .await
        .expect("prepare difference bill");
    let accepted = mutate_with_prepared(
        &harness,
        "vendor-difference-accept",
        &format!("vendor-bill-confirm:{}", period["id"].as_i64().unwrap()),
        &json!({
            "preview_id":preview["id"],
            "version":period["version"]
        }),
        Prepared {
            vendor_bill: Some(prepared),
            ..Prepared::default()
        },
    )
    .await
    .expect("accept difference bill in one step");
    assert_eq!(accepted["id"], period["id"]);
    let saved_period = vendor_period_row(&harness, period["id"].as_i64().unwrap()).await;
    assert_eq!(saved_period["bill_difference_confirmed"], 1);
    assert_eq!(saved_period["bill_end"], "2025-02-01T00:00:00.000000+00:00");
    assert_eq!(saved_period["bill_import_id"], accepted["import_id"]);
    for id in [first, second] {
        let row = cycle_row(&harness, id).await;
        assert_eq!(row["cost_source"], "vendor_bill");
        assert_eq!(row["bill_end"], "2025-02-01T00:00:00.000000+00:00");
        assert!(row["bill_import_id"].is_null());
    }
    let first_cost = cycle_row(&harness, first).await["cost_fen"]
        .as_i64()
        .unwrap();
    let second_cost = cycle_row(&harness, second).await["cost_fen"]
        .as_i64()
        .unwrap();
    assert_eq!(first_cost + second_cost, 500);
    assert!(first_cost > 0 && second_cost > 0);
}

#[tokio::test]
async fn vendor_group_settles_as_one_renews_and_voids_only_as_a_group() {
    let harness = Harness::new().await;
    let vendor = create_vendor(&harness, &[100, 200], "6.00", "vendor-settle-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    confirm_vendor_bill(&harness, &period, bill_csv())
        .await
        .expect("confirm settlement bill");
    let current = vendor_period_row(&harness, period["id"].as_i64().unwrap()).await;
    let settled = settle_group(
        &harness,
        &[first, second],
        json!([{
            "period_id":period["id"],
            "version":current["version"],
            "cost":"6.00",
            "creditor_id":2
        }]),
        "vendor-settle-renew",
    )
    .await
    .expect("settle and renew vendor group");
    assert_eq!(cycle_row(&harness, first).await["status"], "settled");
    assert_eq!(cycle_row(&harness, second).await["status"], "settled");
    assert_eq!(
        vendor_period_row(&harness, period["id"].as_i64().unwrap()).await["status"],
        "settled"
    );
    let next_id = settled["vendor_renewals"][0]["id"].as_i64().unwrap();
    let next = vendor_period_row(&harness, next_id).await;
    assert_eq!(next["renewed_from_period_id"], period["id"]);
    assert_eq!(next["status"], "open");

    let first_settlement = cycle_row(&harness, first).await["settlement_id"].clone();
    assert_error(
        mutate(
            &harness,
            "vendor-settle-individual-void",
            &format!("void:{}", first_settlement.as_i64().unwrap()),
            &json!({}),
        )
        .await,
        409,
        "必须整组作废",
    );
    mutate(
        &harness,
        "vendor-settle-group-void",
        &format!("void-vendor:{}", period["id"].as_i64().unwrap()),
        &json!({"version":vendor_period_row(&harness, period["id"].as_i64().unwrap()).await["version"]}),
    )
    .await
    .expect("void group settlement");
    assert_eq!(cycle_row(&harness, first).await["status"], "open");
    assert_eq!(cycle_row(&harness, second).await["status"], "open");
    assert_eq!(
        vendor_period_row(&harness, period["id"].as_i64().unwrap()).await["status"],
        "open"
    );
}

#[tokio::test]
async fn vendor_group_payment_blocks_group_void() {
    let harness = Harness::new().await;
    let vendor = create_vendor(&harness, &[100, 200], "6.00", "vendor-paid-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    confirm_vendor_bill(&harness, &period, bill_csv())
        .await
        .expect("confirm paid vendor bill");
    settle_group(&harness, &[first, second], json!([]), "vendor-paid-settle")
        .await
        .expect("settle paid vendor group");
    for account_id in [100, 200] {
        let profile = harness
            .rows("profiles")
            .await
            .into_iter()
            .find(|profile| profile["account_id"] == account_id)
            .expect("group member profile");
        assert_eq!(profile["vendor_id"], vendor["id"]);
    }
    let order = harness
        .rows("orders")
        .await
        .into_iter()
        .find(|order| order["cycle_id"] == first || order["cycle_id"] == second)
        .expect("group settlement creates an order");
    let paid = mutate(
        &harness,
        "vendor-paid-submit",
        &format!("transition:{}", order["id"].as_i64().unwrap()),
        &json!({"action":"mark_paid","version":order["version"]}),
    )
    .await;
    assert_error(paid, 409, "付款方式已升级");
    let legacy_confirm = mutate(
        &harness,
        "vendor-paid-retired-confirm",
        &format!("transition:{}", order["id"].as_i64().unwrap()),
        &json!({"action":"confirm","version":order["version"]}),
    )
    .await;
    assert_error(legacy_confirm, 422, "订单操作无效");

    let mut db = harness.app.service.store.write().await.unwrap();
    sqlx::query("UPDATE orders SET status='submitted' WHERE id=?")
        .bind(order["id"].as_i64().unwrap())
        .execute(&mut *db)
        .await
        .unwrap();
    db.commit().await.unwrap();
    mutate(
        &harness,
        "vendor-paid-confirm",
        &format!("transition:{}", order["id"].as_i64().unwrap()),
        &json!({"action":"mark_paid","version":order["version"]}),
    )
    .await
    .expect("mark group order paid");
    let period_row = vendor_period_row(&harness, period["id"].as_i64().unwrap()).await;
    assert_error(
        mutate(
            &harness,
            "vendor-paid-group-void",
            &format!("void-vendor:{}", period["id"].as_i64().unwrap()),
            &json!({"version":period_row["version"]}),
        )
        .await,
        409,
        "已有报已付或结清订单",
    );
}

#[tokio::test]
async fn deleted_vendor_member_cannot_be_removed_from_open_group() {
    let harness = Harness::new().await;
    let vendor = create_vendor(&harness, &[100, 200], "6.00", "vendor-deleted-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    let mut source = harness.source();
    source["accounts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|account| account["id"] == 200)
        .unwrap()["deleted"] = json!(true);
    harness.write_source(&source);
    harness
        .app
        .service
        .sync(true)
        .await
        .expect("sync deleted member");

    let period_id = period["id"].as_i64().unwrap();
    let first_row = cycle_row(&harness, first).await;
    assert_error(
        mutate(
            &harness,
            "vendor-deleted-remove",
            &format!("edit-vendor-period:{period_id}"),
            &json!({
                "version":period["version"],
                "cost":"6.00",
                "creditor_id":2,
                "start":START,
                "start_mode":"exact",
                "members":[{"cycle_id":first,"version":first_row["version"]}]
            }),
        )
        .await,
        409,
        "不能移出",
    );
    let members = harness.app.service.vendors(&admin()).await.unwrap()["vendors"][0]["periods"][0]
        ["members"]
        .as_array()
        .unwrap()
        .clone();
    assert!(members.iter().any(|m| m["id"] == second));
}
