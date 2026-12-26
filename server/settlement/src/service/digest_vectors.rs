//! Frozen digest vectors. Every literal below was produced by the build whose
//! digests are already stored in ledgers, so a value that stops matching means
//! existing ledgers would stop matching too: fix the code, never the vector.
use super::*;
use crate::{
    billing::{self, BillRow, RequestDetail, UsageRow},
    deletions, input,
    json::{billing_digest, without},
    keys::Keyring,
    manual_billing,
    upstream::Upstream,
};

const START: &str = "2026-01-01T00:00:00.000000+00:00";
const END: &str = "2026-02-01T00:00:00.000000+00:00";

/// Keys are deliberately written out of alphabetical order throughout.
fn parse(text: &str) -> Value {
    serde_json::from_str(text).expect("fixture is valid JSON")
}

fn rows<T: serde::de::DeserializeOwned>(text: &str) -> Vec<T> {
    serde_json::from_str(text).expect("fixture rows are valid JSON")
}

const USAGE: &str = r#"[
{"user_id":2,"root_id":100,"id":1,"created_at":"2026-01-02T00:00:00.000000+00:00","amount":"1.000001","account_id":100},
{"user_id":10,"root_id":100,"id":2,"created_at":"2026-01-03T00:00:00.000000+00:00","amount":"2.50","account_id":101},
{"user_id":100,"root_id":200,"id":3,"created_at":"2026-01-04T00:00:00.000000+00:00","amount":"0.30000000000000004","account_id":200},
{"user_id":10,"root_id":200,"id":4,"created_at":"2026-01-05T00:00:00.000000+00:00","amount":"1.6242374183804897","account_id":200},
{"user_id":2,"root_id":100,"id":5,"created_at":"2026-01-06T00:00:00.000000+00:00","amount":"4","account_id":100}
]"#;

const DETAILS: [&str; 5] = [
    r#"{"cache_creation_tokens":0,"cache_read_tokens":3,"input_tokens":10,"model":"模型-a","output_tokens":20,"request_id":"req-1","requested_model":null,"upstream_model":null,"upstream_request_id":null,"upstream_response_model":null}"#,
    r#"{"cache_creation_tokens":0,"cache_read_tokens":0,"input_tokens":11,"model":"model-b","output_tokens":21,"request_id":"req-2","requested_model":null,"upstream_model":null,"upstream_request_id":"up-2","upstream_response_model":null}"#,
    r#"{"cache_creation_tokens":0,"cache_read_tokens":0,"input_tokens":12,"model":"model-b","output_tokens":22,"request_id":"req-3","requested_model":null,"upstream_model":null,"upstream_request_id":null,"upstream_response_model":null}"#,
    r#"{"cache_creation_tokens":4,"cache_read_tokens":0,"input_tokens":13,"model":"model-c","output_tokens":23,"request_id":null,"requested_model":"model-alias","upstream_model":null,"upstream_request_id":null,"upstream_response_model":null}"#,
    r#"{"cache_creation_tokens":0,"cache_read_tokens":0,"input_tokens":14,"model":"model-b","output_tokens":24,"request_id":"req-5","requested_model":null,"upstream_model":null,"upstream_request_id":null,"upstream_response_model":null}"#,
];

/// Matched by ID (users 2, 10 and 100) and by tokens, one missing, one outside.
const BILL: &str = r#"[
{"row":2,"request_id":"req-1","output_tokens":20,"model":"模型-a","input_tokens":10,"created_at":"2026-01-02T00:00:01.000000+00:00","cache_read_tokens":3,"cache_creation_tokens":0,"amount":"3.000003"},
{"row":3,"request_id":"up-2","output_tokens":21,"model":"model-b","input_tokens":11,"created_at":"2026-01-03T00:00:00.000000+00:00","cache_read_tokens":0,"cache_creation_tokens":0,"amount":"0.1"},
{"row":4,"request_id":"req-3","output_tokens":22,"model":"model-b","input_tokens":12,"created_at":"2026-01-04T00:00:00.000000+00:00","cache_read_tokens":0,"cache_creation_tokens":0,"amount":"1.7795511911401727"},
{"row":5,"request_id":"","output_tokens":23,"model":"model-alias","input_tokens":13,"created_at":"2026-01-05T00:00:03.000000+00:00","cache_read_tokens":0,"cache_creation_tokens":4,"amount":"0.000000000000000001"},
{"row":6,"request_id":"req-missing","output_tokens":1,"model":"model-b","input_tokens":1,"created_at":"2026-01-07T00:00:00.000000+00:00","cache_read_tokens":0,"cache_creation_tokens":0,"amount":"0.25"},
{"row":7,"request_id":"req-late","output_tokens":1,"model":"model-b","input_tokens":1,"created_at":"2026-02-02T00:00:00.000000+00:00","cache_read_tokens":0,"cache_creation_tokens":0,"amount":"9.99"}
]"#;

const MANUAL: &str = r#"{"source":"upstream","rates":[{"rate":"1.250000","account_id":200},{"rate":"0.1","account_id":100}],"ambiguous_usage_ids":[]}"#;
const MANUAL_LOCAL: &str = r#"{"source":"local_only","rates":[{"rate":"0.333333","account_id":100},{"rate":"2","account_id":200}],"ambiguous_usage_ids":[]}"#;

fn details() -> BTreeMap<i64, RequestDetail> {
    (1..)
        .zip(DETAILS)
        .map(|(id, d)| (id, serde_json::from_str(d).expect("valid detail")))
        .collect()
}

/// The result reduced to what its digest covers.
fn digested(result: &Value) -> Value {
    let mut bill = without(
        result.clone(),
        &["digest", "billable_cost_fen", "excluded_amount"],
    );
    if result["allocation_mode"] == "proportional" {
        bill = without(bill, &["allocation_mode", "rules_version"]);
    }
    bill
}

fn check(actual: &[(&str, String)], frozen: &[(&str, &str)]) {
    let actual: Vec<_> = actual.iter().map(|(k, v)| (*k, v.as_str())).collect();
    assert_eq!(actual, frozen);
}

#[test]
fn bill_digests_are_frozen() {
    let (usage, bill) = (rows::<UsageRow>(USAGE), rows::<BillRow>(BILL));
    let details = details();
    let mut actual = Vec::new();
    for (name, mode) in [
        ("bill proportional", "proportional"),
        ("bill matched_only", "matched_only"),
    ] {
        let result = billing::reconcile(&bill, &usage, &details, START, END, mode).unwrap();
        let weights = result["weights"].as_object().unwrap();
        assert_eq!(weights.len(), 3);
        assert!(["2", "10", "100"].iter().all(|k| weights.contains_key(*k)));
        assert_eq!(result["digest"], billing_digest(&digested(&result)));
        actual.push((name, text(&result, "digest").to_owned()));
    }
    for (name, mode, config) in [
        ("manual proportional", "proportional", MANUAL),
        ("manual matched_only", "matched_only", MANUAL),
        ("manual local_only", "proportional", MANUAL_LOCAL),
    ] {
        let config = parse(config);
        let result = manual_billing::reconcile(
            &bill,
            &usage,
            &details,
            START,
            END,
            mode,
            &config,
            &[100, 200],
        )
        .unwrap();
        actual.push((name, text(&result, "digest").to_owned()));
    }
    // Weights stay in numeric order, every other object is alphabetical at any
    // depth; numbers print the way they always have.
    actual.push((
        "nested bill",
        billing_digest(&parse(
            r#"{"weights":{"100":"1.7795511911401727","2":"3.000003","10":"0.1"},"total":"5.1295541911401727","rules_version":2,
"manual_summary":{"source":"upstream","amount":"0","accounts":[{"rate":null,"account_id":200,"10":{"b":1,"a":[{"d":false,"c":1.5}]},"2":"x"}]},
"matched":[{"user_id":10,"amount":"0.1"}],"allocation_mode":"matched_only","unmatched":[],"cost_fen":513}"#,
        )),
    ));
    check(
        &actual,
        &[
            (
                "bill proportional",
                "cbf5a440f23a5977eeb9cffdea4eeda5643c370799fc43d5065d7b904df379a7",
            ),
            (
                "bill matched_only",
                "c8e44e2140d89be48593208ef036e48e4b8537d632b45760406a088c82729924",
            ),
            (
                "manual proportional",
                "bb0a799f08d86929238155880d3b11c3310f125ac709cc46edf0b4875dc098b9",
            ),
            (
                "manual matched_only",
                "f4919069d40ded453dfa7b36bbef45ae4727090c6379a0a6bd9c66c07d782713",
            ),
            (
                "manual local_only",
                "ac07b67012d5ed9a514a729627b39b25ca6baf6d2ce504985413378d544654e9",
            ),
            (
                "nested bill",
                "1a9d5f42f33e1b42d6797b023dc5b32fdcee5be67862b0791142dd8421ff6528",
            ),
        ],
    );
}

const LEDGER: &str = r#"
INSERT INTO users(id,name,role,status,deleted) VALUES
 (1,'Fixture Admin','admin','active',0),(2,'甲','user','active',0),(10,'Fixture "Ten"','user','active',0),(100,'Fixture Hundred','user','active',0);
INSERT INTO accounts(id,name,root_id,platform,status,deleted,created_at) VALUES
 (100,'母账号 100',100,'openai','active',0,'2025-12-01T00:00:00.000000+00:00'),
 (101,'Shadow 101',100,'openai','active',0,'2025-12-02T00:00:00.000000+00:00'),
 (102,'Deleted 102',100,'openai','active',1,'2025-12-02T00:00:00.000000+00:00'),
 (200,'Fixture 200',200,'openai','active',0,'2025-12-01T00:00:00.000000+00:00'),
 (300,'Fixture 300',300,'grok','active',0,'2025-12-01T00:00:00.000000+00:00'),
 (400,'Fixture 400',400,'grok','active',0,'2025-12-01T00:00:00.000000+00:00');
INSERT OR REPLACE INTO meta(key,value) VALUES
 ('coverage_from','"2025-12-01T00:00:00.000000+00:00"'),
 ('coverage_gaps','[{"start":"2026-01-10T00:00:00.000000+00:00","root_id":200,"id":7,"end":"2026-01-11T00:00:00.000000+00:00"}]');
INSERT INTO usage(id,account_id,root_id,user_id,amount,created_at) VALUES
 (6,300,300,2,'0.0917699491006606','2026-01-08T00:00:00.000000+00:00'),
 (7,300,300,100,'12.5','2026-01-09T00:00:00.000000+00:00'),
 (8,400,400,10,'3.25','2026-01-08T00:00:00.000000+00:00'),
 (9,400,400,2,'1','2026-01-20T00:00:00.000000+00:00');
INSERT INTO usage_details(usage_id,payload) VALUES
 (6,'{"cache_creation_tokens":0,"cache_read_tokens":0,"input_tokens":15,"model":"model-b","output_tokens":25,"request_id":"req-6","requested_model":null,"upstream_model":null,"upstream_request_id":null,"upstream_response_model":null}'),
 (7,'{"cache_creation_tokens":0,"cache_read_tokens":0,"input_tokens":16,"model":"model-b","output_tokens":26,"request_id":"req-7","requested_model":null,"upstream_model":null,"upstream_request_id":null,"upstream_response_model":null}');
INSERT INTO vendors(id,name,cost_fen,creditor_id,created_at) VALUES
 (1,'组一',5000,2,'2026-01-01T00:00:00.000000+00:00'),(2,'组二',513,10,'2026-01-01T00:00:00.000000+00:00'),
 (3,'组三',900,2,'2026-01-01T00:00:00.000000+00:00'),(4,'组四',901,100,'2026-01-01T00:00:00.000000+00:00');
INSERT INTO vendor_periods(id,vendor_id,name,cost_fen,creditor_id,start,created_at) SELECT id,id,name,cost_fen,creditor_id,created_at,created_at FROM vendors;
INSERT INTO cycles(id,account_id,name,cost_fen,creditor_id,start,vendor_id,vendor_period_id)
 SELECT p.id*10+a.id/100,a.id,a.name,p.cost_fen,p.creditor_id,p.start,p.vendor_id,p.id FROM vendor_periods p JOIN accounts a ON a.id IN (100,200);
INSERT INTO cycles(id,account_id,name,cost_fen,creditor_id,start) VALUES
 (1,100,'本地',1000,2,'2026-01-01T00:00:00.000000+00:00'),
 (2,100,'账单按比例',513,2,'2026-01-01T00:00:00.000000+00:00'),
 (3,100,'账单仅匹配',513,2,'2026-01-01T00:00:00.000000+00:00'),
 (4,100,'历史补计',513,2,'2026-01-01T00:00:00.000000+00:00'),
 (5,300,'上游实扣',700,2,'2026-01-01T00:00:00.000000+00:00'),
 (6,400,'上游倍率',700,2,'2026-01-01T00:00:00.000000+00:00');
INSERT INTO upstream_sources(account_id,kind,base_url,auth,enabled,version,generation,created_at,updated_at) VALUES
 (300,'new_api','https://example.invalid','access_token',1,1,1,'2026-01-01T00:00:00.000000+00:00','2026-01-01T00:00:00.000000+00:00'),
 (400,'sub2api_rate','https://example.invalid','api_key',1,1,2,'2026-01-01T00:00:00.000000+00:00','2026-01-01T00:00:00.000000+00:00');
INSERT INTO upstream_state(generation,account_id,kind,covered_from,covered_until,refund_from,refund_until,version) VALUES
 (1,300,'new_api','2025-12-01T00:00:00.000000+00:00','2026-02-02T00:00:00.000000+00:00','2025-12-01T00:00:00.000000+00:00','2026-02-02T00:00:00.000000+00:00',1),
 (2,400,'sub2api_rate','2025-12-01T00:00:00.000000+00:00','2026-02-02T00:00:00.000000+00:00',NULL,NULL,1);
INSERT INTO upstream_records(account_id,generation,request_id,created_at,model,input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,amount,origin,tool_amount) VALUES
 (300,1,'req-6','2026-01-08T00:00:00.000000+00:00','model-b',15,25,0,0,'1.5252794647499455','api','0.09176994910066061'),
 (300,1,'req-7','2026-01-09T00:00:00.000000+00:00','model-b',16,26,0,0,'2.000000','api',NULL);
INSERT INTO upstream_refunds(account_id,generation,refund_key,original_request_id,refund_amount,created_at,origin) VALUES
 (300,1,'refund-1','req-7','0.500001','2026-01-10T00:00:00.000000+00:00','api');
INSERT INTO upstream_rate_spans(id,account_id,generation,rate,start_at,end_at) VALUES
 (1,400,2,'1.8704683583925155','2026-01-07T00:00:00.000000+00:00','2026-01-09T00:00:00.000000+00:00');
INSERT INTO upstream_daily_rates(generation,account_id,date,requests,cost,actual_cost,observed_at) VALUES
 (2,400,'2026-01-20',3,'7.1','1.0647','2026-01-21T00:00:00.000000+00:00');
INSERT INTO expenses(id,name,cost_fen,incurred_on,creditor_id,allocation_mode,members,created_at) VALUES
 (1,'固定费用 "一"',3001,'2026-01-15',2,'percent','[{"weight":6667,"user_id":2},{"weight":3333,"user_id":10},{"weight":0,"user_id":100}]','2026-01-15T08:00:00.123456+00:00');
INSERT INTO orders(id,settlement_id,cycle_id,expense_id,payer_id,creditor_id,payer_name,creditor_name,account_name,amount_fen,created_at,submitted_at) VALUES
 (1,1,1,NULL,10,2,'Fixture "Ten"','甲','母账号 100',1234,'2026-01-15T08:00:00.123456+00:00',NULL),
 (2,2,NULL,1,2,10,'甲','Fixture "Ten"','固定费用',34,'2026-01-16T08:00:00.000000+00:00','2026-01-17T08:00:00.000000+00:00');
"#;

/// Bills and bases whose digests are frozen below, attached to their owners.
async fn attach(db: &mut Db) {
    let run = async |db: &mut Db, sql: &str, args: &[Value]| {
        store::exec(db, sql, args).await.unwrap();
    };
    for u in rows::<Value>(USAGE) {
        run(
            db,
            "INSERT INTO usage(id,account_id,root_id,user_id,amount,created_at) VALUES(?,?,?,?,?,?)",
            &["id", "account_id", "root_id", "user_id", "amount", "created_at"]
                .map(|k| u[k].clone()),
        )
        .await;
    }
    for (id, detail) in (1..).zip(DETAILS) {
        run(
            db,
            "INSERT INTO usage_details(usage_id,payload) VALUES(?,?)",
            &[json!(id), json!(detail)],
        )
        .await;
    }
    let hash = "0123456789abcdef".repeat(4);
    run(
        db,
        "INSERT INTO vendor_bill_imports(id,vendor_period_id,file_name,file_hash,rows,created_by,created_at) VALUES(1,2,'fixture.csv',?,?,1,?),(2,3,'fixture.csv',?,?,1,?)",
        &[json!(hash), json!(BILL), json!(START), json!(hash), json!(BILL), json!(START)],
    )
    .await;
    run(
        db,
        "INSERT INTO bill_imports(id,cycle_id,file_name,file_hash,rows,created_by,created_at) VALUES(1,2,'fixture.csv',?,?,1,?),(2,3,'fixture.csv',?,?,1,?)",
        &[json!(hash), json!(BILL), json!(START), json!(hash), json!(BILL), json!(START)],
    )
    .await;
    let cycle_basis = r#"{"source":"local_only","rates":[{"rate":"1.5","account_id":100}],"ambiguous_usage_ids":[]}"#;
    run(
        db,
        "INSERT INTO manual_bill_bases(id,cycle_id,vendor_period_id,config,result,created_by,created_at) VALUES(1,NULL,3,?,'{}',1,?),(2,NULL,4,?,'{}',1,?),(3,4,NULL,?,'{}',1,?)",
        &[json!(MANUAL), json!(START), json!(MANUAL_LOCAL), json!(START), json!(cycle_basis), json!(START)],
    )
    .await;
    for sql in [
        "UPDATE vendor_periods SET bill_import_id=1 WHERE id=2",
        "UPDATE vendor_periods SET bill_import_id=2,manual_basis_id=1 WHERE id=3",
        "UPDATE vendor_periods SET manual_basis_id=2 WHERE id=4",
        "UPDATE cycles SET cost_source='upstream_bill',bill_import_id=1 WHERE id=2",
        "UPDATE cycles SET cost_source='upstream_bill',bill_import_id=2,bill_allocation_mode='matched_only' WHERE id=3",
        "UPDATE cycles SET cost_source='manual_bill',manual_basis_id=3 WHERE id=4",
    ] {
        run(db, sql, &[]).await;
    }
}

async fn ledger() -> (tempfile::TempDir, Service) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(&directory.path().join("settlement.sqlite3"))
        .await
        .unwrap();
    let mut db = store.write().await.unwrap();
    sqlx::raw_sql(LEDGER).execute(&mut *db).await.unwrap();
    attach(&mut db).await;
    db.commit().await.unwrap();
    let upstream = Upstream::new(Arc::new(Keyring::offline()), false, None).unwrap();
    let service = Service::new(store, Source::offline(), Arc::new(upstream))
        .await
        .unwrap();
    (directory, service)
}

#[tokio::test]
async fn ledger_digests_are_frozen() {
    let (_directory, service) = ledger().await;
    let mut conn = service.store.conn().await.unwrap();
    let db: &mut Db = &mut conn;
    let names = Service::names(db).await.unwrap();
    let mut actual = Vec::new();
    for (id, name) in [
        (1, "vendor period local"),
        (2, "vendor period bill"),
        (3, "vendor period manual"),
        (4, "vendor period manual local_only"),
    ] {
        let digest = service.vendor_period_digest(db, id, END).await.unwrap();
        actual.push((name, digest));
    }
    for (id, settled, basis) in [
        (1, "cycle local", None),
        (
            2,
            "cycle proportional",
            Some(("bill", "cycle bill proportional")),
        ),
        (
            3,
            "cycle matched_only",
            Some(("bill", "cycle bill matched_only")),
        ),
        (4, "cycle manual", Some(("bill", "cycle bill manual"))),
        (5, "cycle new_api", Some(("upstream", "upstream new_api"))),
        (
            6,
            "cycle sub2api_rate",
            Some(("upstream", "upstream sub2api_rate")),
        ),
    ] {
        let cycle = store::one(
            db,
            "SELECT * FROM cycles WHERE id=?",
            &[json!(id)],
            "missing",
        )
        .await
        .unwrap();
        let digest = service.cycle_digest(db, &cycle, END).await.unwrap();
        let calc = service
            .calculate_with_names(db, &cycle, END, names.clone())
            .await
            .unwrap();
        assert_eq!(calc["digest"], digest);
        actual.push((settled, digest));
        if let Some((field, name)) = basis {
            assert!(int(&calc[field], "matched_count") > 0 || name == "cycle bill manual");
            actual.push((name, text(&calc[field], "digest").to_owned()));
        }
    }
    let scope = deletions::scope_from_db(db, 100).await.unwrap();
    actual.push(("deletion scope", text(&scope, "digest").to_owned()));
    let expense = store::one(db, "SELECT * FROM expenses WHERE id=1", &[], "missing")
        .await
        .unwrap();
    let expense = Service::expense_calculation_with_names(&expense, &names).unwrap();
    actual.push(("fixed expense", text(&expense, "digest").to_owned()));
    // Reminders and netting payments both store the digest of this balance.
    let pending = Service::pending(db, Some((2, 10)), None).await.unwrap();
    let balance = Service::balance(db, &pending).await.unwrap();
    actual.push(("pending balance", text(&balance, "digest").to_owned()));
    check(
        &actual,
        &[
            (
                "vendor period local",
                "390eb27fbb4c1311100e27cac9e131d44df3e2d700b03e9ea6ab1d5ecda64fb2",
            ),
            (
                "vendor period bill",
                "f856b5148d1fc8fb22806ce37bcd239c3722f6ffb9e467df79d330a940bdc89f",
            ),
            (
                "vendor period manual",
                "35332fd616053f395d5305d6614cc67fa53045d033b4ba49ffc2b266075dcf87",
            ),
            (
                "vendor period manual local_only",
                "000c4b046aac1cf3a25d47f4521a658c69883d87ce238c24ec4b254cc7026680",
            ),
            (
                "cycle local",
                "a9fee4f7a692ec2a014f95089f184c1bbb342b9ab43c5d09e863c7c600779ce7",
            ),
            (
                "cycle proportional",
                "4bc318500f48a07917a2a5b22ae89ae71569a75ec594ebe4409c0af910f9e408",
            ),
            (
                "cycle bill proportional",
                "b5bf49c0a8efa5709364b68bfa6bb3e9dd017b0d2edab851dc88c9a41155f893",
            ),
            (
                "cycle matched_only",
                "767fb745cc56ac31a61dd181d9376da7571a746c73e3f6adc546559d3d11037e",
            ),
            (
                "cycle bill matched_only",
                "65cb366ba329b6a22a1697efed24e65c81802f349f491b888511d99c28d5a8cb",
            ),
            (
                "cycle manual",
                "5310bf8a308c774cf5cc83f392853231e3408f8e40613f1055ffd815b6128d6d",
            ),
            (
                "cycle bill manual",
                "934e581682162482b6b5eff097db6d01bbf6a42fc1cc5b9f1c4bb7cfe6c5a1f5",
            ),
            (
                "cycle new_api",
                "f45c1c36f7a53a019be876882ab46c4e99973de2d2da0f92036fe774baae117b",
            ),
            (
                "upstream new_api",
                "46bda80e0b2db76fb97030d1b89d62567575a7df6a2ae34c10b765a225d99c98",
            ),
            (
                "cycle sub2api_rate",
                "59afc3503069edc09eaa9fb7a239cc74f07293ef5f2462add95338ac3c3bbc9b",
            ),
            (
                "upstream sub2api_rate",
                "ba64c60c564431d1976812a9d7f8bdaae6839f323d28a3f098a6a000badd87d2",
            ),
            (
                "deletion scope",
                "3f592a3bcac357bce8fa7767dc4b5dddbfccb16f143c0bca33916d771382324c",
            ),
            (
                "fixed expense",
                "59e413e7e8b054ff2a56745abf3792744ed974c7d80c8a7b0e5607eccadebcd3",
            ),
            (
                "pending balance",
                "886ca1a69f574dc8128429a064645b77348626e9784dcb3705d26c736c39317e",
            ),
        ],
    );
}

/// The signature column of an earlier request must still recognise the same
/// request sent again; a different signature is refused as a key conflict.
#[tokio::test]
async fn idempotency_signatures_are_frozen() {
    let (_directory, service) = ledger().await;
    let actor = json!({"id":1,"name":"Fixture Admin","role":"admin"});
    for (action, body, signature) in [
        (
            "create",
            r#"{"start_mode":"exact","start":"2026-01-01T08:00:00+08:00","name":"母账号 \"100\"","creditor_id":2,"cost":"0.30","account_id":100}"#,
            "f170925449e2610ba832b95bcd07cb8f1a52d6f8046caffa579a74d1d7ee5e3e",
        ),
        (
            "edit:7",
            r#"{"version":3,"name":"Fixture","creditor_id":10,"cost_source":"upstream_feed","cost":"1234567.89","account_id":100}"#,
            "9eba646a57c71be30d5d77e0fde9e64893514531641f7a0725978f94d339a2ad",
        ),
        (
            "create-vendor",
            r#"{"start":"2026-01-01T00:00:00Z","name":"组一","creditor_id":2,"cost":"6.00","account_ids":[200,100]}"#,
            "c72400d0b0f05c800a1c7e63831899cce622ba0d99be4bb1a0dafbf0a17ae62b",
        ),
        (
            "edit-vendor-period:3",
            r#"{"version":2,"start_mode":"minute_estimate","start":"2026-01-01T08:00:00+08:00","members":[{"version":4,"cycle_id":32},{"version":1,"cycle_id":31}],"creditor_id":2,"cost":"9"}"#,
            "5c1b2aaf578c312fa18c7051f3be3605d0a7ee9a109a67ce1302154334ee42b8",
        ),
        (
            "create-expense",
            r#"{"name":"固定费用","members":[{"user_id":10,"percent":"33.33"},{"percent":"66.67","user_id":2}],"incurred_on":"2026-01-15","creditor_id":2,"cost":"30.01","allocation_mode":"custom"}"#,
            "22b23613e9ba813a7e13b1c0797f505eb81d030a2a4e03398ebf2de93c120f30",
        ),
        (
            "settle",
            r#"{"vendor_renewals":[{"version":5,"period_id":3,"creditor_id":10,"cost":"9.90"}],"renewals":[{"cycle_id":1,"creditor_id":2,"cost":"10.05"}],"preview_id":"0123456789abcdef","delete_scopes":{"2":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","100":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","10":"cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"},"delete_cycle_ids":[2,10,100]}"#,
            "df0e8171af7297efd13c079d4ed01a74802e1dd8b5eb5c5b3984a2228a7c73ee",
        ),
        (
            "netting-payment",
            r#"{"user_b":10,"user_a":2,"reference":"","note":"线下已付","digest":"dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"}"#,
            "fb57681b08e1151c4ca1ba869bb7c80d1d2deb2a542ec876ccfb6882d3e31a8a",
        ),
    ] {
        let raw = parse(body);
        let kind = action.split(':').next().unwrap();
        let payload = input::normalize(kind, raw.clone()).unwrap();
        let mut db = service.store.write().await.unwrap();
        store::exec(
            &mut db,
            "INSERT INTO requests(actor_id,key,signature,response) VALUES(1,?,?,'{}')",
            &[json!(format!("frozen-{kind}")), json!(signature)],
        )
        .await
        .unwrap();
        db.commit().await.unwrap();
        let replay = service
            .replay_with_raw(
                &actor,
                &format!("frozen-{kind}"),
                action,
                &payload,
                Some(&raw),
            )
            .await
            .unwrap_or_else(|e| panic!("{action}: {}", e.message));
        assert_eq!(replay, Some(json!({})), "{action}");
    }
}
