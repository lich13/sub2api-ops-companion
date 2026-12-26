use crate::support;

use serde_json::{Value, json};
use settlement::{error::Result, input as input_contract, service::Prepared, store};
use support::{
    legacy::{
        END, Harness, START, admin, assert_error, cycle_for_account, cycle_row, mutate, payer,
        vendor_period_row,
    },
    vendor::{bill_csv, period_from_vendor, settle_group},
};

async fn create_group(harness: &Harness, account_ids: &[i64], key: &str) -> Value {
    mutate(
        harness,
        key,
        "create-vendor",
        &json!({
            "name":"Fixture account group",
            "cost":"6.00",
            "creditor_id":2,
            "account_ids":account_ids,
            "start":START,
            "start_mode":"exact"
        }),
    )
    .await
    .expect("create account group")
}

async fn confirm_vendor_bill(harness: &Harness, period: &Value) {
    support::vendor::confirm_vendor_bill(harness, period, bill_csv())
        .await
        .expect("confirm group bill");
}

async fn settle_group_with_deletes(
    harness: &Harness,
    cycle_ids: &[i64],
    delete_cycle_ids: &[i64],
    renewals: Value,
    key: &str,
) -> Result<Value> {
    let preview = harness
        .app
        .service
        .preview(
            &admin(),
            &json!({"ids":cycle_ids,"expense_ids":[],"end":END}),
        )
        .await?;
    let payload = json!({
        "preview_id":preview["id"],
        "renewals":[],
        "delete_cycle_ids":delete_cycle_ids,
        "vendor_renewals":renewals
    });
    let prepared = harness
        .app
        .service
        .prepare_settlement(&admin(), &payload)
        .await?;
    harness
        .app
        .service
        .mutate(&admin(), key, "settle", &payload, prepared, None)
        .await
}

async fn mark_deletion_failed(harness: &Harness, account_id: i64) {
    let mut db = harness.app.service.store.write().await.unwrap();
    sqlx::query("UPDATE account_deletions SET status='failed' WHERE account_id=?")
        .bind(account_id)
        .execute(&mut *db)
        .await
        .unwrap();
    db.commit().await.unwrap();
}

async fn insert_cancelled_locked_cycle(harness: &Harness, account_id: i64, start: &str) -> i64 {
    let mut db = harness.app.service.store.write().await.unwrap();
    sqlx::query(
        "INSERT INTO profiles(account_id,name,kind) VALUES(?,?,'paid') ON CONFLICT(account_id) DO UPDATE SET name=excluded.name,kind='paid'",
    )
    .bind(account_id)
    .bind(format!("Fixture account {account_id}"))
    .execute(&mut *db)
    .await
    .unwrap();
    let id = sqlx::query(
        "INSERT INTO cycles(account_id,name,cost_fen,creditor_id,start,start_mode,start_lower,start_confirmed,start_locked,cost_kind) VALUES(?,?,?,2,?,'exact',?,1,1,'exact')",
    )
    .bind(account_id)
    .bind(format!("Fixture account {account_id}"))
    .bind(100_i64)
    .bind(start)
    .bind(start)
    .execute(&mut *db)
    .await
    .unwrap()
    .last_insert_rowid();
    sqlx::query("UPDATE cycles SET status='cancelled' WHERE id=?")
        .bind(id)
        .execute(&mut *db)
        .await
        .unwrap();
    db.commit().await.unwrap();
    id
}

#[test]
fn vendor_input_normalization_keeps_group_payload_contract() {
    let created = input_contract::normalize(
        "create-vendor",
        json!({
            "name":"Fixture account group",
            "cost":"6.00",
            "creditor_id":"2",
            "account_ids":[100,200],
            "start":START
        }),
    )
    .expect("normalize create-vendor payload");
    assert_eq!(created["creditor_id"], 2);
    assert_eq!(created["account_ids"], json!([100, 200]));
    assert_eq!(created["start_mode"], "exact");

    let appended = input_contract::normalize(
        "add-vendor-members",
        json!({"version":"3","account_ids":[400]}),
    )
    .expect("normalize append payload");
    assert_eq!(appended["version"], 3);
    assert!(appended["period_version"].is_null());

    let renewed = input_contract::normalize(
        "renew-vendor",
        json!({"version":"4","period_version":"9","cost":"7.00","creditor_id":"2"}),
    )
    .expect("normalize direct renewal payload");
    assert_eq!(renewed["version"], 4);
    assert_eq!(renewed["period_version"], 9);
    assert!(renewed.get("cycle_ids").is_none());

    let settled = input_contract::normalize(
        "settle",
        json!({
            "preview_id":"fixture-preview",
            "renewals":[],
            "delete_cycle_ids":[],
            "vendor_renewals":[{"period_id":"9","version":"4","cost":"7.00","creditor_id":"2"}]
        }),
    )
    .expect("normalize settlement renewal payload");
    assert!(settled["vendor_renewals"][0].get("cycle_ids").is_none());
    assert_eq!(settled["vendor_renewals"][0]["period_id"], 9);
}

#[tokio::test]
async fn independent_create_and_group_create_have_one_winner_for_one_account() {
    let harness = Harness::new().await;
    let peer = harness.peer().await;
    let independent = json!({
        "account_id":400,
        "name":"Independent winner",
        "cost":"1.00",
        "creditor_id":2,
        "start":START,
        "start_mode":"exact",
        "cost_kind":"exact"
    });
    let grouped = json!({
        "name":"Group winner",
        "cost":"6.00",
        "creditor_id":2,
        "account_ids":[400],
        "start":START,
        "start_mode":"exact"
    });
    let actor = admin();
    let (independent_result, grouped_result) = tokio::join!(
        harness.app.service.mutate(
            &actor,
            "race-independent-create",
            "create",
            &independent,
            Prepared::default(),
            None,
        ),
        peer.service.mutate(
            &actor,
            "race-group-create",
            "create-vendor",
            &grouped,
            Prepared::default(),
            None,
        )
    );
    let independent_won = independent_result.is_ok();
    let grouped_won = grouped_result.is_ok();
    assert_eq!(
        independent_won as u8 + grouped_won as u8,
        1,
        "exactly one create path may win: independent={independent_result:?}, grouped={grouped_result:?}"
    );
    let loser = if independent_won {
        grouped_result.expect_err("group create must lose the race")
    } else {
        independent_result.expect_err("independent create must lose the race")
    };
    assert_eq!(
        loser.status, 409,
        "losing create must be a business conflict: {loser}"
    );
    assert_eq!(
        harness
            .rows("profiles")
            .await
            .into_iter()
            .filter(|profile| profile["account_id"] == 400)
            .count(),
        1
    );
    assert_eq!(
        harness
            .rows("cycles")
            .await
            .into_iter()
            .filter(|cycle| cycle["account_id"] == 400)
            .count(),
        1
    );
    let vendors = harness.app.service.vendors(&admin()).await.unwrap()["vendors"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(vendors, grouped_won as usize);
}

#[tokio::test]
async fn create_vendor_group_is_atomic_and_rejects_ineligible_mothers() {
    let harness = Harness::new().await;
    let rejected = mutate(
        &harness,
        "group-atomic-shadow",
        "create-vendor",
        &json!({
            "name":"Invalid account group",
            "cost":"6.00",
            "creditor_id":2,
            "account_ids":[100,101],
            "start":START,
            "start_mode":"exact"
        }),
    )
    .await;
    assert_error(rejected, 409, "待配置母账号");
    assert!(
        harness.app.service.vendors(&admin()).await.unwrap()["vendors"]
            .as_array()
            .unwrap()
            .is_empty(),
        "failed creation must not leave a vendor"
    );
    assert!(harness.rows("cycles").await.is_empty());
    assert!(harness.rows("profiles").await.is_empty());

    let vendor = create_group(&harness, &[100, 200], "group-atomic-valid").await;
    let period = period_from_vendor(&vendor);
    assert_eq!(period["vendor_id"], vendor["id"]);
    assert_eq!(period["status"], "open");
    for account_id in [100, 200] {
        let cycle = harness
            .rows("cycles")
            .await
            .into_iter()
            .find(|c| c["account_id"] == account_id)
            .expect("created group cycle");
        assert_eq!(cycle["vendor_id"], vendor["id"]);
        assert_eq!(cycle["vendor_period_id"], period["id"]);
        let profile = harness
            .rows("profiles")
            .await
            .into_iter()
            .find(|p| p["account_id"] == account_id)
            .expect("created group profile");
        assert_eq!(profile["vendor_id"], vendor["id"]);
    }
}

#[tokio::test]
async fn vendor_group_rejects_paid_free_deleted_and_shadow_accounts() {
    let paid = Harness::new().await;
    mutate(
        &paid,
        "qualification-paid",
        "create",
        &json!({
            "account_id":300,
            "name":"Already paid",
            "cost":"1.00",
            "creditor_id":2,
            "start":START,
            "start_mode":"exact",
            "cost_kind":"exact"
        }),
    )
    .await
    .expect("create paid qualification fixture");
    assert_error(
        mutate(
            &paid,
            "qualification-paid-group",
            "create-vendor",
            &json!({"name":"Paid","cost":"6.00","creditor_id":2,"account_ids":[300],"start":START,"start_mode":"exact"}),
        )
        .await,
        409,
        "待配置",
    );

    let free = Harness::new().await;
    mutate(
        &free,
        "qualification-free",
        "free:400",
        &json!({"name":"Free account","version":null}),
    )
    .await
    .expect("create free qualification fixture");
    assert_error(
        mutate(
            &free,
            "qualification-free-group",
            "create-vendor",
            &json!({"name":"Free","cost":"6.00","creditor_id":2,"account_ids":[400],"start":START,"start_mode":"exact"}),
        )
        .await,
        409,
        "待配置",
    );

    let deleted = Harness::new().await;
    let mut source = deleted.source();
    source["accounts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|account| account["id"] == 500)
        .unwrap()["deleted"] = json!(true);
    deleted.write_source(&source);
    deleted
        .app
        .service
        .sync(true)
        .await
        .expect("sync deleted account");
    assert_error(
        mutate(
            &deleted,
            "qualification-deleted-group",
            "create-vendor",
            &json!({"name":"Deleted","cost":"6.00","creditor_id":2,"account_ids":[500],"start":START,"start_mode":"exact"}),
        )
        .await,
        409,
        "待配置母账号",
    );

    let shadow = Harness::new().await;
    assert_error(
        mutate(
            &shadow,
            "qualification-shadow-group",
            "create-vendor",
            &json!({"name":"Shadow","cost":"6.00","creditor_id":2,"account_ids":[101],"start":START,"start_mode":"exact"}),
        )
        .await,
        409,
        "待配置母账号",
    );
}

#[tokio::test]
async fn add_vendor_members_is_versioned_and_persists_current_membership() {
    let harness = Harness::new().await;
    let vendor = create_group(&harness, &[100, 200], "group-add-create").await;
    let period = period_from_vendor(&vendor);
    let stale_vendor_version = vendor["version"].clone();
    let stale_period_version = period["version"].clone();
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    let added = mutate(
        &harness,
        "group-add-member",
        &format!("add-vendor-members:{}", vendor["id"].as_i64().unwrap()),
        &json!({
            "version":stale_vendor_version,
            "period_version":stale_period_version,
            "account_ids":[400]
        }),
    )
    .await
    .expect("append unconfigured member");
    assert_eq!(added["id"], vendor["id"]);
    let third = cycle_for_account(&harness, 400).await;
    let period_after = vendor_period_row(&harness, period["id"].as_i64().unwrap()).await;
    assert!(period_after["version"].as_i64().unwrap() > period["version"].as_i64().unwrap());
    for cycle_id in [first, second, third] {
        let cycle = harness
            .rows("cycles")
            .await
            .into_iter()
            .find(|c| c["id"] == cycle_id)
            .unwrap();
        assert_eq!(cycle["vendor_period_id"], period["id"]);
        assert_eq!(cycle["vendor_id"], vendor["id"]);
    }
    let member_profile = harness
        .rows("profiles")
        .await
        .into_iter()
        .find(|p| p["account_id"] == 400)
        .unwrap();
    assert_eq!(member_profile["vendor_id"], vendor["id"]);
    let group_view = harness.app.service.vendors(&admin()).await.unwrap()["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == vendor["id"])
        .cloned()
        .unwrap();
    assert_eq!(group_view["current_members"].as_array().unwrap().len(), 3);

    assert_error(
        mutate(
            &harness,
            "group-add-stale-vendor",
            &format!("add-vendor-members:{}", vendor["id"].as_i64().unwrap()),
            &json!({"version":vendor["version"],"period_version":period_after["version"],"account_ids":[500]}),
        )
        .await,
        409,
        "变化",
    );
    assert!(
        harness
            .rows("profiles")
            .await
            .into_iter()
            .all(|p| p["account_id"] != 500)
    );
    assert_error(
        mutate(
            &harness,
            "group-add-stale-period",
            &format!("add-vendor-members:{}", vendor["id"].as_i64().unwrap()),
            &json!({"version":added["version"],"period_version":stale_period_version,"account_ids":[500]}),
        )
        .await,
        409,
        "变化",
    );
    assert!(
        harness
            .rows("profiles")
            .await
            .into_iter()
            .all(|p| p["account_id"] != 500)
    );
}

#[tokio::test]
async fn settlement_keeps_vendor_membership_and_renews_as_one_group() {
    let harness = Harness::new().await;
    let vendor = create_group(&harness, &[100, 200], "group-renew-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    confirm_vendor_bill(&harness, &period).await;
    let current = vendor_period_row(&harness, period["id"].as_i64().unwrap()).await;
    let preview = harness
        .app
        .service
        .preview(
            &admin(),
            &json!({"ids":[first,second],"expense_ids":[],"end":END}),
        )
        .await
        .expect("preview group settlement");
    let partial = json!({
        "preview_id":preview["id"],
        "renewals":[],
        "delete_cycle_ids":[],
        "vendor_renewals":[{"period_id":period["id"],"version":current["version"],"cost":"6.00","creditor_id":2,"cycle_ids":[first]}]
    });
    assert_error(
        input_contract::normalize("settle", partial),
        422,
        "不支持的字段：cycle_ids",
    );
    assert_error(
        input_contract::normalize(
            "renew-vendor",
            json!({"version":vendor["version"],"period_version":current["version"],"cost":"6.00","creditor_id":2,"cycle_ids":[first]}),
        ),
        422,
        "不支持的字段：cycle_ids",
    );
    settle_group(
        &harness,
        &[first, second],
        json!([]),
        "group-settle-no-renewal",
    )
    .await
    .expect("settle group without renewal");
    for account_id in [100, 200] {
        let profile = harness
            .rows("profiles")
            .await
            .into_iter()
            .find(|p| p["account_id"] == account_id)
            .unwrap();
        assert_eq!(profile["vendor_id"], vendor["id"]);
    }
    let settled = vendor_period_row(&harness, period["id"].as_i64().unwrap()).await;
    assert_eq!(settled["status"], "settled");
    let vendor_view = harness.app.service.vendors(&admin()).await.unwrap()["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == vendor["id"])
        .cloned()
        .unwrap();
    assert_eq!(vendor_view["current_members"].as_array().unwrap().len(), 2);
    let renewed = mutate(
        &harness,
        "group-direct-renew",
        &format!("renew-vendor:{}", vendor["id"].as_i64().unwrap()),
        &json!({
            "version":vendor_view["version"],
            "period_version":settled["version"],
            "cost":"7.00",
            "creditor_id":2
        }),
    )
    .await
    .expect("renew whole vendor group");
    let next_id = renewed["id"].as_i64().unwrap();
    let next = vendor_period_row(&harness, next_id).await;
    assert_eq!(next["renewed_from_period_id"], period["id"]);
    assert_eq!(next["status"], "open");
    assert_eq!(next["start"], END.replace('+', ".000000+"));
    let current_cycles = harness
        .rows("cycles")
        .await
        .into_iter()
        .filter(|c| c["vendor_period_id"] == next_id)
        .collect::<Vec<_>>();
    assert_eq!(current_cycles.len(), 2);
    assert!(
        current_cycles
            .iter()
            .all(|c| c["vendor_id"] == vendor["id"])
    );
    assert_error(
        mutate(
            &harness,
            "group-direct-renew-stale",
            &format!("renew-vendor:{}", vendor["id"].as_i64().unwrap()),
            &json!({"version":vendor_view["version"],"period_version":settled["version"],"cost":"7.00","creditor_id":2}),
        )
        .await,
        409,
        "变化",
    );
}

#[tokio::test]
async fn closed_group_append_keeps_old_members_and_renews_with_new_member() {
    let harness = Harness::new().await;
    let vendor = create_group(&harness, &[100, 200], "group-closed-append-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    confirm_vendor_bill(&harness, &period).await;
    settle_group(
        &harness,
        &[first, second],
        json!([]),
        "group-closed-append-settle",
    )
    .await
    .expect("settle group before closed append");

    let settled = vendor_period_row(&harness, period["id"].as_i64().unwrap()).await;
    let before_append = harness.app.service.vendors(&admin()).await.unwrap()["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == vendor["id"])
        .cloned()
        .unwrap();
    let added = mutate(
        &harness,
        "group-closed-append",
        &format!("add-vendor-members:{}", vendor["id"].as_i64().unwrap()),
        &json!({"version":before_append["version"],"period_version":null,"account_ids":[400]}),
    )
    .await
    .expect("append member to settled group");
    let periods = harness.app.service.vendors(&admin()).await.unwrap()["vendors"][0]["periods"]
        .as_array()
        .unwrap()
        .clone();
    let old_view = periods
        .iter()
        .find(|p| p["id"] == period["id"])
        .expect("historical period remains visible");
    let old_accounts = old_view["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member["account_id"].as_i64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(old_accounts, vec![100, 200]);
    assert!(!old_accounts.contains(&400));

    let renewed = mutate(
        &harness,
        "group-closed-append-renew",
        &format!("renew-vendor:{}", vendor["id"].as_i64().unwrap()),
        &json!({
            "version":added["version"],
            "period_version":settled["version"],
            "cost":"7.00",
            "creditor_id":2
        }),
    )
    .await
    .expect("renew settled group with appended member");
    let next_id = renewed["id"].as_i64().unwrap();
    let next_accounts = harness
        .rows("cycles")
        .await
        .into_iter()
        .filter(|cycle| cycle["vendor_period_id"] == next_id)
        .map(|cycle| cycle["account_id"].as_i64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(next_accounts, vec![100, 200, 400]);
}

#[tokio::test]
async fn failed_member_deletion_stays_excluded_from_later_group_renewal() {
    let harness = Harness::new().await;
    let vendor = create_group(&harness, &[100, 200], "group-delete-renew-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    confirm_vendor_bill(&harness, &period).await;
    let settled_result = settle_group_with_deletes(
        &harness,
        &[first, second],
        &[second],
        json!([]),
        "group-delete-renew-settle",
    )
    .await
    .expect("settle group with one member deletion");
    assert!(
        settled_result["deletions"]
            .as_array()
            .is_some_and(|jobs| !jobs.is_empty())
    );
    mark_deletion_failed(&harness, 200).await;
    let failed_job = {
        let mut db = harness.app.service.store.read().await.unwrap();
        let row = store::one(
            &mut db,
            "SELECT * FROM account_deletions WHERE account_id=?",
            &[json!(200)],
            "deletion job missing",
        )
        .await
        .unwrap();
        db.commit().await.unwrap();
        row
    };
    assert_eq!(failed_job["status"], "failed");

    let settled = vendor_period_row(&harness, period["id"].as_i64().unwrap()).await;
    let current = harness.app.service.vendors(&admin()).await.unwrap()["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == vendor["id"])
        .cloned()
        .unwrap();
    assert_eq!(
        current["current_members"].as_array().unwrap().len(),
        1,
        "member queued for deletion is unbound from current_members"
    );
    assert_eq!(current["current_members"][0]["account_id"], 100);
    assert!(
        current["periods"][0]["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|member| member["account_id"] == 200),
        "historical vendor_period_members retains the deleted member"
    );
    let renewed = mutate(
        &harness,
        "group-delete-renew",
        &format!("renew-vendor:{}", vendor["id"].as_i64().unwrap()),
        &json!({
            "version":current["version"],
            "period_version":settled["version"],
            "cost":"7.00",
            "creditor_id":2
        }),
    )
    .await
    .expect("renew remaining group members");
    let next_id = renewed["id"].as_i64().unwrap();
    let next_cycles = harness
        .rows("cycles")
        .await
        .into_iter()
        .filter(|cycle| cycle["vendor_period_id"] == next_id)
        .collect::<Vec<_>>();
    assert_eq!(next_cycles.len(), 1);
    assert_eq!(next_cycles[0]["account_id"], 100);
}

#[tokio::test]
async fn cancelled_locked_cycle_blocks_an_earlier_reconfiguration_start() {
    let harness = Harness::new().await;
    let locked = insert_cancelled_locked_cycle(&harness, 400, END).await;
    assert_eq!(
        harness
            .rows("cycles")
            .await
            .into_iter()
            .find(|cycle| cycle["id"] == locked)
            .unwrap()["status"],
        "cancelled"
    );
    assert_error(
        mutate(
            &harness,
            "locked-start-group-boundary",
            "create",
            &json!({
                "account_id":400,
                "name":"Earlier replacement",
                "cost":"3.00",
                "creditor_id":2,
                "start":START,
                "start_mode":"exact",
                "cost_kind":"exact"
            }),
        )
        .await,
        409,
        "不能早于已锁定的升级付费起点",
    );
}

#[tokio::test]
async fn independent_create_and_free_cannot_bypass_group_membership() {
    let harness = Harness::new().await;
    let vendor = create_group(&harness, &[100, 200], "group-independent-create").await;
    let period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    confirm_vendor_bill(&harness, &period).await;
    settle_group(
        &harness,
        &[first, second],
        json!([]),
        "group-independent-settle",
    )
    .await
    .expect("settle group before independent entry checks");
    let profile = harness
        .rows("profiles")
        .await
        .into_iter()
        .find(|p| p["account_id"] == 100)
        .unwrap();
    assert_error(
        mutate(
            &harness,
            "group-independent-create-reject",
            "create",
            &json!({"account_id":100,"name":"Bypass","cost":"1.00","creditor_id":2,"start":END,"start_mode":"exact","cost_kind":"exact"}),
        )
        .await,
        409,
        "账号组",
    );
    assert_error(
        mutate(
            &harness,
            "group-independent-free-reject",
            "free:100",
            &json!({"name":"Bypass free","version":profile["version"]}),
        )
        .await,
        409,
        "账号组",
    );
}

#[tokio::test]
async fn empty_vendor_create_is_rejected_and_settled_append_then_archive_releases_profiles() {
    let harness = Harness::new().await;
    assert!(
        input_contract::normalize(
            "create-vendor",
            json!({"name":"Definition only","cost":"6.00","creditor_id":2}),
        )
        .is_err(),
        "empty definition-only vendor creation must be rejected"
    );
    let vendor = create_group(&harness, &[100, 200], "settled-append-create").await;
    let history_period = period_from_vendor(&vendor);
    let first = cycle_for_account(&harness, 100).await;
    let second = cycle_for_account(&harness, 200).await;
    confirm_vendor_bill(&harness, &history_period).await;
    settle_group(
        &harness,
        &[first, second],
        json!([]),
        "settled-append-history-settle",
    )
    .await
    .expect("settle history before null period append");
    let current_vendor = harness.app.service.vendors(&admin()).await.unwrap()["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == vendor["id"])
        .cloned()
        .unwrap();
    let added = mutate(
        &harness,
        "settled-append-member",
        &format!("add-vendor-members:{}", vendor["id"].as_i64().unwrap()),
        &json!({"version":current_vendor["version"],"period_version":null,"account_ids":[400]}),
    )
    .await
    .expect("append member while waiting for renewal");
    assert_eq!(added["id"], vendor["id"]);
    assert!(
        harness
            .rows("cycles")
            .await
            .iter()
            .all(|cycle| cycle["account_id"] != 400)
    );
    assert_eq!(harness.rows("profiles").await.len(), 3);
    mutate(
        &harness,
        "settled-append-archive",
        &format!("archive-vendor:{}", vendor["id"].as_i64().unwrap()),
        &json!({"version":added["version"]}),
    )
    .await
    .expect("archive vendor");
    assert!(harness.rows("profiles").await.is_empty());
    let view = harness.app.service.vendors(&admin()).await.unwrap();
    let archived = view["vendors"].as_array().unwrap().first().unwrap();
    assert!(archived["archived_at"].is_string());
    assert!(archived["current_members"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn vendor_group_settles_directly_on_local_consumption_writes_back_member_cost_and_resets_manual_basis()
 {
    let mut source = support::legacy::fixture_data();
    source["accounts"].as_array_mut().unwrap().push(json!({
        "id": 600,
        "name": "Fixture zero usage 600",
        "platform": "openai",
        "status": "active",
        "deleted": false,
        "parent_account_id": null,
        "created_at": "2024-12-01T00:00:00+00:00"
    }));
    let harness = Harness::with_fixture(source).await;
    // Account 100 and 200 have usage in [START, END); account 600 has 0 usage.
    let vendor = create_group(&harness, &[100, 200, 600], "local-direct-create").await;
    let period = period_from_vendor(&vendor);
    let period_id = period["id"].as_i64().unwrap();
    let c100 = cycle_for_account(&harness, 100).await;
    let c200 = cycle_for_account(&harness, 200).await;
    let c400 = cycle_for_account(&harness, 600).await;

    let overview = harness.app.service.overview(&admin()).await.unwrap();
    let acc_100 = overview["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == 100)
        .unwrap();
    assert_eq!(acc_100["cycle"]["cost_source"], "vendor_bill");
    assert_eq!(acc_100["can_settle"], true);
    assert_eq!(acc_100["allocation_pending"], false);
    assert!(acc_100["cycle"]["cost_fen"].as_i64().unwrap() > 0);
    let payer_overview = harness.app.service.overview(&payer()).await.unwrap();
    assert!(
        payer_overview["vendor_totals"][0]["members"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["amount_fen"].as_i64().unwrap_or(0) > 0),
        "real-time local_consumption split is visible in overview before settlement"
    );

    // Confirm a manual_basis, then reset back to local_consumption via edit-vendor-period cost_source="manual".
    let manual_preview = harness
        .app
        .service
        .vendor_bill_preview(
            &admin(),
            period_id,
            &json!({
                "version": period["version"],
                "end": END,
                "allocation_mode": "proportional",
                "manual_basis": {
                    "source": "local_only",
                    "rates": [
                        {"account_id": 100, "rate": "1"},
                        {"account_id": 200, "rate": "1"},
                        {"account_id": 600, "rate": "1"}
                    ],
                    "ambiguous_usage_ids": []
                }
            }),
        )
        .await
        .expect("preview local_only manual basis");
    let prepared_manual = harness
        .app
        .service
        .prepare_vendor_bill(
            &admin(),
            period_id,
            &json!({"preview_id": manual_preview["id"]}),
        )
        .await
        .unwrap();
    harness
        .app
        .service
        .mutate(
            &admin(),
            "confirm-manual-before-reset",
            &format!("vendor-bill-confirm:{period_id}"),
            &json!({"preview_id": manual_preview["id"], "version": period["version"]}),
            Prepared {
                vendor_bill: Some(prepared_manual),
                ..Prepared::default()
            },
            None,
        )
        .await
        .unwrap();
    let after_manual = vendor_period_row(&harness, period_id).await;
    assert!(after_manual["manual_basis_id"].is_i64());

    let r100 = cycle_row(&harness, c100).await;
    let r200 = cycle_row(&harness, c200).await;
    let r400 = cycle_row(&harness, c400).await;
    mutate(
        &harness,
        "reset-to-local-consumption",
        &format!("edit-vendor-period:{period_id}"),
        &json!({
            "version": after_manual["version"],
            "cost": "6.00",
            "creditor_id": 2,
            "start": START,
            "start_mode": "exact",
            "cost_source": "manual",
            "members": [
                {"cycle_id": c100, "version": r100["version"]},
                {"cycle_id": c200, "version": r200["version"]},
                {"cycle_id": c400, "version": r400["version"]}
            ]
        }),
    )
    .await
    .expect("reset group period back to local_consumption");
    let after_reset = vendor_period_row(&harness, period_id).await;
    assert!(after_reset["manual_basis_id"].is_null());
    assert!(after_reset["bill_end"].is_null());
    assert_eq!(
        cycle_row(&harness, c100).await["cost_source"],
        "vendor_bill"
    );

    // Settle directly on local_consumption without CSV or manual basis.
    settle_group(
        &harness,
        &[c100, c200, c400],
        json!([]),
        "local-direct-settle",
    )
    .await
    .expect("settle vendor group directly on local consumption");

    let settled_period = vendor_period_row(&harness, period_id).await;
    assert_eq!(settled_period["status"], "settled");
    let cost_100 = cycle_row(&harness, c100).await["cost_fen"]
        .as_i64()
        .unwrap();
    let cost_200 = cycle_row(&harness, c200).await["cost_fen"]
        .as_i64()
        .unwrap();
    let cost_400 = cycle_row(&harness, c400).await["cost_fen"]
        .as_i64()
        .unwrap();
    assert_eq!(cost_100 + cost_200 + cost_400, 600);
    assert!(cost_100 > 0 && cost_200 > 0);
    assert_eq!(cost_400, 0, "zero-consumption member gets 0 fen");

    let settlements = harness.rows("settlements").await;
    let snap_100: Value = serde_json::from_str(
        settlements.iter().find(|s| s["cycle_id"] == c100).unwrap()["snapshot"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let snap_400: Value = serde_json::from_str(
        settlements.iter().find(|s| s["cycle_id"] == c400).unwrap()["snapshot"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        snap_100["vendor_basis"]["split"]["basis"],
        "local_consumption"
    );
    assert_eq!(
        snap_400["allocations"],
        json!([]),
        "zero-consumption member snapshot must not emit ¥0.00 noise rows"
    );
    assert!(
        harness
            .app
            .service
            .cycle_detail(&admin(), c100)
            .await
            .unwrap()
            .get("vendor_basis")
            .is_some()
    );
    assert!(
        harness
            .app
            .service
            .cycle_detail(&payer(), c100)
            .await
            .unwrap()
            .get("vendor_basis")
            .is_none()
    );
}

#[tokio::test]
async fn vendor_group_full_delete_auto_archives_and_void_vendor_restores_all_and_partial_delete_renews()
 {
    let harness = Harness::new().await;
    let vendor = create_group(&harness, &[100, 200], "full-delete-create").await;
    let vendor_id = vendor["id"].as_i64().unwrap();
    let period = period_from_vendor(&vendor);
    let period_id = period["id"].as_i64().unwrap();
    let c100 = cycle_for_account(&harness, 100).await;
    let c200 = cycle_for_account(&harness, 200).await;

    // 1. Settle with all members marked for deletion -> unbinds profiles and auto-archives empty group.
    let result = settle_group_with_deletes(
        &harness,
        &[c100, c200],
        &[c100, c200],
        json!([]),
        "full-delete-settle",
    )
    .await
    .expect("settle and queue deletion for entire group");
    assert_eq!(result["deletions"].as_array().unwrap().len(), 2);

    let after_settle_vendor =
        harness.app.service.vendors(&admin()).await.unwrap()["vendors"][0].clone();
    assert!(
        after_settle_vendor["archived_at"].is_string(),
        "group with 0 surviving members and no renewal auto-archives on settlement"
    );
    assert!(
        after_settle_vendor["current_members"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 2. Void the settled group period -> cancels queued deletions, unarchives group, restores profiles & reopens cycles.
    let settled_period = vendor_period_row(&harness, period_id).await;
    mutate(
        &harness,
        "void-archived-group",
        &format!("void-vendor:{period_id}"),
        &json!({"version": settled_period["version"]}),
    )
    .await
    .expect("void-vendor cancels queued deletions and unarchives group");

    let deletions = {
        let mut db = harness.app.service.store.read().await.unwrap();
        let rows = store::all(&mut db, "SELECT * FROM account_deletions ORDER BY id", &[])
            .await
            .unwrap();
        db.commit().await.unwrap();
        rows
    };
    assert_eq!(deletions.len(), 2);
    assert!(deletions.iter().all(|row| row["status"] == "cancelled"));

    let restored_vendor =
        harness.app.service.vendors(&admin()).await.unwrap()["vendors"][0].clone();
    assert!(
        restored_vendor["archived_at"].is_null(),
        "void-vendor clears archived_at when live members are restored"
    );
    assert_eq!(
        restored_vendor["current_members"].as_array().unwrap().len(),
        2
    );
    assert_eq!(
        vendor_period_row(&harness, period_id).await["status"],
        "open"
    );
    assert_eq!(cycle_row(&harness, c100).await["status"], "open");
    assert_eq!(cycle_row(&harness, c100).await["cost_fen"], 0);
    assert_eq!(cycle_row(&harness, c200).await["status"], "open");
    assert_eq!(cycle_row(&harness, c200).await["cost_fen"], 0);

    // 3. Re-settle with partial member delete (200) + group renewal -> 200 queued & unbound, 100 renewed in open group!
    let reopened_period = vendor_period_row(&harness, period_id).await;
    let partial = settle_group_with_deletes(
        &harness,
        &[c100, c200],
        &[c200],
        json!([{
            "period_id": period_id,
            "version": reopened_period["version"],
            "cost": "8.00",
            "creditor_id": 2
        }]),
        "partial-delete-and-renew",
    )
    .await
    .expect("partial member delete + group renewal");
    assert_eq!(partial["deletions"].as_array().unwrap().len(), 1);
    assert_eq!(partial["deletions"][0]["account_id"], 200);
    assert_eq!(partial["vendor_renewals"].as_array().unwrap().len(), 1);

    let renewed_vendor = harness.app.service.vendors(&admin()).await.unwrap()["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == vendor_id)
        .cloned()
        .unwrap();
    assert!(renewed_vendor["archived_at"].is_null());
    assert_eq!(
        renewed_vendor["current_members"].as_array().unwrap().len(),
        1
    );
    assert_eq!(renewed_vendor["current_members"][0]["account_id"], 100);
    let next_open = renewed_vendor["periods"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["status"] == "open")
        .expect("renewed open period exists");
    assert_eq!(next_open["cost_fen"], 800);
    assert_eq!(next_open["members"].as_array().unwrap().len(), 1);
    assert_eq!(next_open["members"][0]["account_id"], 100);
}

#[tokio::test]
async fn vendor_group_void_blocks_on_unverifiable_deletion_and_reconciles_partial_upstream_deletion()
 {
    use axum::http::StatusCode;
    let web = support::http::HttpHarness::new().await;
    let admin_session = web.login("fixture-admin-token", 1).await;
    let user_session = web.login("fixture-creditor-token", 2).await;

    let (create_status, vendor) = web
        .post(
            &admin_session,
            "/vendors",
            &json!({
                "name": "Verify reconcile group",
                "cost": "6.00",
                "creditor_id": 2,
                "account_ids": [100, 200],
                "start": START,
                "start_mode": "exact"
            }),
            "verify-group-create",
        )
        .await;
    assert_eq!(create_status, StatusCode::OK);
    let vendor_id = vendor["id"].as_i64().unwrap();
    let period_id = vendor["period"]["id"].as_i64().unwrap();
    let cycles = web.rows("cycles").await;
    let c100 = cycles.iter().find(|m| m["account_id"] == 100).unwrap()["id"]
        .as_i64()
        .unwrap();
    let c200 = cycles.iter().find(|m| m["account_id"] == 200).unwrap()["id"]
        .as_i64()
        .unwrap();

    let (_, preview) = web
        .post(
            &admin_session,
            "/previews",
            &json!({"ids": [c100, c200], "end": END}),
            "verify-group-preview",
        )
        .await;
    let (settle_status, _) = web
        .post(
            &admin_session,
            "/settlements",
            &json!({
                "preview_id": preview["id"],
                "renewals": [],
                "delete_cycle_ids": [c100, c200]
            }),
            "verify-group-settle",
        )
        .await;
    assert_eq!(settle_status, StatusCode::OK);

    // Put both group deletion jobs into 'verify' while source DB is unreachable ("unknown").
    {
        let mut db = web.app.service.store.write().await.unwrap();
        sqlx::query("UPDATE account_deletions SET status='verify',error='确认超时，等待核验'")
            .execute(&mut *db)
            .await
            .unwrap();
        db.commit().await.unwrap();
    }
    let valid_bytes = std::fs::read(&web.fixture_path).unwrap();
    std::fs::write(&web.fixture_path, b"not-json").unwrap();
    let period_ver = web
        .rows("vendor_periods")
        .await
        .into_iter()
        .find(|p| p["id"] == period_id)
        .unwrap()["version"]
        .as_i64()
        .unwrap();

    let (non_admin_status, _) = web
        .post(
            &user_session,
            &format!("/vendor-periods/{period_id}/void"),
            &json!({"version": period_ver}),
            "verify-group-user-void",
        )
        .await;
    assert_eq!(non_admin_status, StatusCode::FORBIDDEN);

    let (offline_status, offline_body) = web
        .post(
            &admin_session,
            &format!("/vendor-periods/{period_id}/void"),
            &json!({"version": period_ver}),
            "verify-group-offline-void",
        )
        .await;
    assert_eq!(
        offline_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "void-vendor must refuse with 503 while verify outcome is unknown: {offline_body}"
    );
    assert!(
        web.rows("account_deletions")
            .await
            .iter()
            .all(|r| r["status"] == "verify"),
        "verify jobs must remain intact while source is unreachable"
    );
    assert!(
        web.rows("vendors")
            .await
            .into_iter()
            .find(|v| v["id"] == vendor_id)
            .unwrap()["archived_at"]
            .is_string()
    );

    // Source recovers: account 100 (+ shadows 101, 102) was actually deleted upstream, while 200 is still present!
    let mut partial_source: Value = serde_json::from_slice(&valid_bytes).unwrap();
    for account in partial_source["accounts"].as_array_mut().unwrap() {
        if [100, 101, 102].contains(&account["id"].as_i64().unwrap_or(0)) {
            account["deleted"] = json!(true);
        }
    }
    web.write_source(&partial_source);

    let (void_status, void_body) = web
        .post(
            &admin_session,
            &format!("/vendor-periods/{period_id}/void"),
            &json!({"version": period_ver}),
            "verify-group-partial-void",
        )
        .await;
    assert_eq!(
        void_status,
        StatusCode::OK,
        "void-vendor reconciles partial upstream deletion cleanly: {void_body}"
    );

    let jobs = web.rows("account_deletions").await;
    assert_eq!(
        jobs.iter().find(|r| r["account_id"] == 100).unwrap()["status"],
        "done",
        "upstream-deleted member 100 must settle to done, not cancelled"
    );
    assert_eq!(
        jobs.iter().find(|r| r["account_id"] == 200).unwrap()["status"],
        "cancelled",
        "still-present member 200 must transition failed -> cancelled"
    );
    assert_eq!(
        web.rows("accounts")
            .await
            .into_iter()
            .find(|a| a["id"] == 100)
            .unwrap()["deleted"],
        1
    );

    let (_, vendors_res) = web.get(&admin_session, "/vendors").await;
    let restored = vendors_res["vendors"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == vendor_id)
        .unwrap();
    assert!(restored["archived_at"].is_null());
    let live_members = restored["current_members"].as_array().unwrap();
    assert_eq!(
        live_members.len(),
        1,
        "deleted account 100 must NOT be re-bound into profiles: {live_members:?}"
    );
    assert_eq!(live_members[0]["account_id"], 200);
    for cid in [c100, c200] {
        let row = web
            .rows("cycles")
            .await
            .into_iter()
            .find(|c| c["id"] == cid)
            .unwrap();
        assert_eq!(row["status"], "open");
        assert_eq!(row["cost_fen"], 0);
    }
}

#[tokio::test]
async fn mixed_batch_settlement_combines_local_and_bill_groups_standalone_cycle_and_expense() {
    let harness = Harness::new().await;

    // Group A ([300, 400]): direct local_consumption, partial delete [c400] + group renewal.
    let group_a = mutate(
        &harness,
        "mixed-group-a",
        "create-vendor",
        &json!({
            "name": "Mixed Local Group A",
            "cost": "10.00",
            "creditor_id": 2,
            "account_ids": [300, 400],
            "start": START,
            "start_mode": "exact"
        }),
    )
    .await
    .unwrap();
    let vendor_a_id = group_a["id"].as_i64().unwrap();
    let period_a_id = group_a["period"]["id"].as_i64().unwrap();
    let c300 = cycle_for_account(&harness, 300).await;
    let c400 = cycle_for_account(&harness, 400).await;

    // Group B ([100, 200]): upstream CSV bill, full delete [c100, c200], no renewal -> auto-archives.
    let group_b = create_group(&harness, &[100, 200], "mixed-group-b").await;
    let vendor_b_id = group_b["id"].as_i64().unwrap();
    let period_b = period_from_vendor(&group_b);
    confirm_vendor_bill(&harness, &period_b).await;
    let c100 = cycle_for_account(&harness, 100).await;
    let c200 = cycle_for_account(&harness, 200).await;

    // Standalone cycle (500) + Fixed Expense.
    let cycle_500 = mutate(
        &harness,
        "mixed-cycle-500",
        "create",
        &json!({
            "account_id": 500,
            "name": "Standalone 500",
            "cost": "4.00",
            "creditor_id": 2,
            "start": START,
            "start_mode": "exact"
        }),
    )
    .await
    .unwrap();
    let c500 = cycle_500["id"].as_i64().unwrap();

    let expense = mutate(
        &harness,
        "mixed-expense",
        "create-expense",
        &json!({
            "name": "Shared Domain",
            "cost": "3.00",
            "incurred_on": "2025-01-15",
            "creditor_id": 2,
            "allocation_mode": "equal",
            "members": [{"user_id": 2}, {"user_id": 3}, {"user_id": 4}]
        }),
    )
    .await
    .unwrap();
    let exp_id = expense["id"].as_i64().unwrap();

    let period_a_row = vendor_period_row(&harness, period_a_id).await;
    let preview = harness
        .app
        .service
        .preview(
            &admin(),
            &json!({
                "ids": [c300, c400, c100, c200, c500],
                "expense_ids": [exp_id],
                "end": END
            }),
        )
        .await
        .expect("mixed batch preview");
    let payload = json!({
        "preview_id": preview["id"],
        "renewals": [{"cycle_id": c500, "cost": "4.50", "creditor_id": 2}],
        "vendor_renewals": [{
            "period_id": period_a_id,
            "version": period_a_row["version"],
            "cost": "9.00",
            "creditor_id": 2
        }],
        "delete_cycle_ids": [c400, c100, c200]
    });
    let prepared = harness
        .app
        .service
        .prepare_settlement(&admin(), &payload)
        .await
        .expect("prepare mixed batch settlement");
    let settled = harness
        .app
        .service
        .mutate(
            &admin(),
            "mixed-batch-settle",
            "settle",
            &payload,
            prepared,
            None,
        )
        .await
        .expect("execute mixed batch settlement");
    assert_eq!(settled["deletions"].as_array().unwrap().len(), 3);
    assert!(
        settled["settlements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["next_cycle"].is_i64())
    );
    assert_eq!(settled["vendor_renewals"].as_array().unwrap().len(), 1);

    let vendors = harness.app.service.vendors(&admin()).await.unwrap()["vendors"]
        .as_array()
        .unwrap()
        .clone();
    let va = vendors.iter().find(|v| v["id"] == vendor_a_id).unwrap();
    let vb = vendors.iter().find(|v| v["id"] == vendor_b_id).unwrap();
    assert!(va["archived_at"].is_null());
    assert_eq!(va["current_members"].as_array().unwrap().len(), 1);
    assert_eq!(va["current_members"][0]["account_id"], 300);
    assert!(
        vb["archived_at"].is_string(),
        "Group B with full deletion and no renewal auto-archives inside mixed batch"
    );

    // Voiding ONLY the standalone cycle's settlement succeeds and leaves Group A, Group B, and Expense settled.
    let settlements = harness.rows("settlements").await;
    let sid_100 = settlements.iter().find(|s| s["cycle_id"] == c100).unwrap()["id"]
        .as_i64()
        .unwrap();
    assert_error(
        mutate(
            &harness,
            "mixed-void-group-member",
            &format!("void:{sid_100}"),
            &json!({}),
        )
        .await,
        409,
        "账号组结算必须整组作废",
    );
    let sid_500 = settlements.iter().find(|s| s["cycle_id"] == c500).unwrap()["id"]
        .as_i64()
        .unwrap();
    mutate(
        &harness,
        "mixed-void-500",
        &format!("void:{sid_500}"),
        &json!({}),
    )
    .await
    .expect("void standalone cycle from mixed batch");
    assert_eq!(cycle_row(&harness, c500).await["status"], "open");
    assert_eq!(cycle_row(&harness, c300).await["status"], "settled");
    assert_eq!(cycle_row(&harness, c100).await["status"], "settled");
    assert_eq!(
        harness
            .rows("expenses")
            .await
            .into_iter()
            .find(|e| e["id"] == exp_id)
            .unwrap()["status"],
        "settled"
    );
}

#[tokio::test]
async fn delete_cycle_ids_rejects_concurrent_open_cycle_and_void_vendor_skips_recycled_or_reparented_accounts()
 {
    use axum::http::StatusCode;
    let web = support::http::HttpHarness::new().await;
    let admin_session = web.login("fixture-admin-token", 1).await;

    // 1. Item 3: Create vendor group [100, 200], settle Period 1 and renew into Period 2 (`status = 'open'`).
    let (create_status, vendor) = web
        .post(
            &admin_session,
            "/vendors",
            &json!({
                "name": "Concurrent open guard group",
                "cost": "6.00",
                "creditor_id": 2,
                "account_ids": [100, 200],
                "start": START,
                "start_mode": "exact"
            }),
            "open-guard-create",
        )
        .await;
    assert_eq!(create_status, StatusCode::OK);
    let vendor_id = vendor["id"].as_i64().unwrap();
    let p1_id = vendor["period"]["id"].as_i64().unwrap();
    let p1_cycles: Vec<i64> = web
        .rows("cycles")
        .await
        .into_iter()
        .filter(|c| c["vendor_period_id"] == p1_id)
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    let (_, p1_preview) = web
        .post(
            &admin_session,
            "/previews",
            &json!({"ids": p1_cycles, "end": END}),
            "open-guard-p1-preview",
        )
        .await;
    let (p1_settle_status, _) = web
        .post(
            &admin_session,
            "/settlements",
            &json!({
                "preview_id": p1_preview["id"],
                "renewals": [],
                "vendor_renewals": [{
                    "period_id": p1_id,
                    "version": vendor["period"]["version"],
                    "cost": "6.00",
                    "creditor_id": 2
                }]
            }),
            "open-guard-p1-settle",
        )
        .await;
    assert_eq!(p1_settle_status, StatusCode::OK);

    // Void Period 1 while Period 2 is still `open`.
    let p1_settled_ver = web
        .rows("vendor_periods")
        .await
        .into_iter()
        .find(|p| p["id"] == p1_id)
        .unwrap()["version"]
        .as_i64()
        .unwrap();
    let (void_p1_status, _) = web
        .post(
            &admin_session,
            &format!("/vendor-periods/{p1_id}/void"),
            &json!({"version": p1_settled_ver}),
            "open-guard-p1-void",
        )
        .await;
    assert_eq!(void_p1_status, StatusCode::OK);

    // Re-settling Period 1 with `delete_cycle_ids` while Period 2 is `open` MUST 409 without unbinding `profiles`!
    let (_, p1_repreview) = web
        .post(
            &admin_session,
            "/previews",
            &json!({"ids": p1_cycles, "end": END}),
            "open-guard-p1-repreview",
        )
        .await;
    let (conflict_status, conflict_body) = web
        .post(
            &admin_session,
            "/settlements",
            &json!({
                "preview_id": p1_repreview["id"],
                "renewals": [],
                "delete_cycle_ids": [p1_cycles[0]]
            }),
            "open-guard-p1-delete-conflict",
        )
        .await;
    assert_eq!(
        conflict_status,
        StatusCode::CONFLICT,
        "delete_cycle_ids must 409 when another open cycle exists: {conflict_body}"
    );
    assert_eq!(
        web.rows("profiles")
            .await
            .into_iter()
            .filter(|p| p["vendor_id"] == vendor_id)
            .count(),
        2,
        "profiles must remain intact after 409 rollback"
    );
    assert!(web.rows("account_deletions").await.is_empty());

    // Re-settling Period 1 WITHOUT `delete_cycle_ids` succeeds cleanly, or settling BOTH open periods [p1, p2]
    // together in a single batch WITH `delete_cycle_ids` also succeeds cleanly because zero open cycles remain!
    let p2_cycles: Vec<i64> = web
        .rows("cycles")
        .await
        .into_iter()
        .filter(|c| c["vendor_id"] == vendor_id && c["vendor_period_id"] != p1_id)
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    let both_cycles: Vec<i64> = p1_cycles.iter().chain(p2_cycles.iter()).copied().collect();
    let (_, both_preview) = web
        .post(
            &admin_session,
            "/previews",
            &json!({"ids": both_cycles, "end": "2025-02-15T00:00:00.000000+00:00"}),
            "open-guard-both-preview",
        )
        .await;
    let (ok_batch_delete_status, ok_batch_delete_body) = web
        .post(
            &admin_session,
            "/settlements",
            &json!({
                "preview_id": both_preview["id"],
                "renewals": [],
                "delete_cycle_ids": both_cycles
            }),
            "open-guard-both-settle-delete",
        )
        .await;
    assert_eq!(
        ok_batch_delete_status,
        StatusCode::OK,
        "settling all open cycles of an account in one batch with delete_cycle_ids must succeed: {ok_batch_delete_body}"
    );
    assert_eq!(
        ok_batch_delete_body["deletions"].as_array().unwrap().len(),
        2,
        "one deletion job per unique account_id must be enqueued"
    );

    // 2. Item 4: Create a second group [300, 500], settle with full `delete_cycle_ids` (auto-archives group),
    // then simulate account 300 replaced by a recycled-ID account (new `created_at`) and account 500 reparented
    // into a shadow child (`parent_account_id = 400`). Voiding the group must NOT bind either into `profiles`!
    let (g2_status, vendor2) = web
        .post(
            &admin_session,
            "/vendors",
            &json!({
                "name": "Recycled ID void guard group",
                "cost": "4.00",
                "creditor_id": 2,
                "account_ids": [300, 500],
                "start": START,
                "start_mode": "exact"
            }),
            "recycled-guard-create",
        )
        .await;
    assert_eq!(g2_status, StatusCode::OK);
    let vendor2_id = vendor2["id"].as_i64().unwrap();
    let p2_id = vendor2["period"]["id"].as_i64().unwrap();
    let g2_cycles: Vec<i64> = web
        .rows("cycles")
        .await
        .into_iter()
        .filter(|c| c["vendor_period_id"] == p2_id)
        .map(|c| c["id"].as_i64().unwrap())
        .collect();
    let (_, g2_preview) = web
        .post(
            &admin_session,
            "/previews",
            &json!({"ids": g2_cycles, "end": END}),
            "recycled-guard-preview",
        )
        .await;
    let (g2_settle_status, _) = web
        .post(
            &admin_session,
            "/settlements",
            &json!({
                "preview_id": g2_preview["id"],
                "renewals": [],
                "delete_cycle_ids": g2_cycles
            }),
            "recycled-guard-settle",
        )
        .await;
    assert_eq!(g2_settle_status, StatusCode::OK);

    let mut source: Value =
        serde_json::from_slice(&std::fs::read(&web.fixture_path).unwrap()).unwrap();
    for a in source["accounts"].as_array_mut().unwrap() {
        if a["id"] == 300 {
            a["created_at"] = json!("2026-06-01T00:00:00+00:00");
            a["name"] = json!("Recycled Replacement 300");
        } else if a["id"] == 500 {
            a["parent_account_id"] = json!(400);
        }
    }
    web.write_source(&source);
    web.app.service.sync(true).await.unwrap();
    assert_eq!(
        web.rows("accounts")
            .await
            .into_iter()
            .find(|a| a["id"] == 300)
            .unwrap()["created_at"],
        "2026-06-01T00:00:00.000000+00:00",
        "Inventory::persist_seq must update accounts.created_at on recycled account IDs"
    );

    let p2_settled_ver = web
        .rows("vendor_periods")
        .await
        .into_iter()
        .find(|p| p["id"] == p2_id)
        .unwrap()["version"]
        .as_i64()
        .unwrap();
    let (void2_status, void2_body) = web
        .post(
            &admin_session,
            &format!("/vendor-periods/{p2_id}/void"),
            &json!({"version": p2_settled_ver}),
            "recycled-guard-void",
        )
        .await;
    assert_eq!(
        void2_status,
        StatusCode::OK,
        "void-vendor succeeds cleanly: {void2_body}"
    );
    let vendor2_profiles: Vec<Value> = web
        .rows("profiles")
        .await
        .into_iter()
        .filter(|p| p["vendor_id"] == vendor2_id)
        .collect();
    assert!(
        vendor2_profiles.is_empty(),
        "neither recycled-ID account 300 nor reparented shadow 500 may be bound into profiles: {vendor2_profiles:?}"
    );
}
