use serde_json::{Value, json};
use settlement::{error::Result, service::Prepared};

use super::legacy::{END, Harness, START, admin, mutate};

pub async fn mutate_with_prepared(
    harness: &Harness,
    key: &str,
    action: &str,
    payload: &Value,
    prepared: Prepared,
) -> Result<Value> {
    harness
        .app
        .service
        .mutate(&admin(), key, action, payload, prepared, None)
        .await
}

pub async fn create_vendor(harness: &Harness, account_ids: &[i64], cost: &str, key: &str) -> Value {
    mutate(
        harness,
        key,
        "create-vendor",
        &json!({
            "name": "Fixture Vendor",
            "cost": cost,
            "creditor_id": 2,
            "account_ids": account_ids,
            "start": START,
            "start_mode": "exact"
        }),
    )
    .await
    .expect("create vendor group")
}

pub fn period_from_vendor(vendor: &Value) -> Value {
    vendor
        .get("period")
        .cloned()
        .unwrap_or_else(|| panic!("create-vendor must return period: {vendor}"))
}

pub fn bill_csv() -> String {
    concat!(
        "Time,Billed Cost,Model,Input Tokens,Output Tokens,Cache Read Tokens,Cache Creation Tokens,Request ID\n",
        "2025-01-01T00:00:00+00:00,1.00,fixture-model,10,20,0,0,fixture-1\n",
        "2025-01-10T00:00:00+00:00,3.00,fixture-model,10,20,0,0,fixture-2\n",
        "2025-01-05T00:00:00+00:00,2.00,fixture-model,10,20,0,0,fixture-6\n"
    )
    .to_owned()
}

pub async fn confirm_vendor_bill(harness: &Harness, period: &Value, csv: String) -> Result<Value> {
    let preview = harness
        .app
        .service
        .vendor_bill_preview(
            &admin(),
            period["id"].as_i64().unwrap(),
            &json!({
                "version": period["version"],
                "end": END,
                "allocation_mode": "proportional",
                "file_name": "fixture-vendor.csv",
                "csv": csv
            }),
        )
        .await?;
    let prepared = harness
        .app
        .service
        .prepare_vendor_bill(
            &admin(),
            period["id"].as_i64().unwrap(),
            &json!({"preview_id": preview["id"]}),
        )
        .await?;
    mutate_with_prepared(
        harness,
        &format!("vendor-bill-confirm-key-{}", period["id"].as_i64().unwrap()),
        &format!("vendor-bill-confirm:{}", period["id"].as_i64().unwrap()),
        &json!({
            "preview_id": preview["id"],
            "version": period["version"],
        }),
        Prepared {
            vendor_bill: Some(prepared),
            ..Prepared::default()
        },
    )
    .await
}

pub async fn settle_group(
    harness: &Harness,
    cycle_ids: &[i64],
    vendor_renewals: Value,
    key: &str,
) -> Result<Value> {
    let preview = harness
        .app
        .service
        .preview(
            &admin(),
            &json!({"ids": cycle_ids, "expense_ids": [], "end": END}),
        )
        .await?;
    let payload = json!({
        "preview_id": preview["id"],
        "renewals": [],
        "delete_cycle_ids": [],
        "vendor_renewals": vendor_renewals
    });
    let prepared = harness
        .app
        .service
        .prepare_settlement(&admin(), &payload)
        .await?;
    mutate_with_prepared(harness, key, "settle", &payload, prepared).await
}
