use super::*;
use crate::{backup, json::hash, time};
use serde::Serialize;

const HISTORY: &str = "CREATE TABLE IF NOT EXISTS rust_schema_migrations(version INTEGER PRIMARY KEY,checksum TEXT NOT NULL,applied_at TEXT NOT NULL)";
const LATEST: i64 = 12;

const SYNC_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS rust_sync_state (
    id INTEGER PRIMARY KEY CHECK(id=1),
    watermark INTEGER NOT NULL DEFAULT 0,
    last_incremental TEXT NOT NULL,
    last_reconciled TEXT NOT NULL,
    scanned_rows INTEGER NOT NULL DEFAULT 0,
    mode TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS rust_usage_fingerprints (
    account_id INTEGER NOT NULL,
    day TEXT NOT NULL,
    record_count INTEGER NOT NULL,
    amount TEXT NOT NULL,
    digest TEXT NOT NULL,
    PRIMARY KEY(account_id,day)
);
CREATE TABLE IF NOT EXISTS rust_sync_roots (
    account_id INTEGER PRIMARY KEY,
    root_id INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS rust_usage_account_time ON usage(account_id,created_at,id);
"#;

const SECURITY_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS rust_session_keys (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    key_id TEXT NOT NULL
);
"#;

const PAYMENT_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS rust_payment_notes (
    payment_id INTEGER PRIMARY KEY REFERENCES netting_payments(id),
    note TEXT NOT NULL,
    reference TEXT NOT NULL,
    created_by INTEGER NOT NULL,
    created_at TEXT NOT NULL
);
CREATE TRIGGER IF NOT EXISTS rust_payment_notes_immutable_update BEFORE UPDATE ON rust_payment_notes BEGIN SELECT RAISE(ABORT,'payment notes are immutable'); END;
CREATE TRIGGER IF NOT EXISTS rust_payment_notes_immutable_delete BEFORE DELETE ON rust_payment_notes BEGIN SELECT RAISE(ABORT,'payment notes are immutable'); END;
"#;

const DELETION_SCOPE_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS rust_deletion_scopes (
    deletion_id INTEGER PRIMARY KEY REFERENCES account_deletions(id),
    digest TEXT NOT NULL,
    snapshot TEXT NOT NULL
);
"#;

const REMINDER_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS rust_reminders (
    id TEXT PRIMARY KEY,
    user_a INTEGER NOT NULL,
    user_b INTEGER NOT NULL,
    reminder_day TEXT NOT NULL,
    digest TEXT NOT NULL,
    payload TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'queued' CHECK(status IN ('queued','sending','sent','obsolete','failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt TEXT NOT NULL,
    created_at TEXT NOT NULL,
    sent_at TEXT,
    error TEXT,
    UNIQUE(user_a,user_b,reminder_day)
);
CREATE INDEX IF NOT EXISTS rust_reminder_due ON rust_reminders(status,next_attempt);
"#;

const OPERATIONS_SCHEMA: &str = r#"CREATE INDEX IF NOT EXISTS rust_audit_action_page ON audit(action,id DESC);
CREATE INDEX IF NOT EXISTS rust_audit_time ON audit(created_at,id);
"#;

pub const VENDOR_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS vendors(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL,
    cost_fen INTEGER NOT NULL CHECK(cost_fen>=0),
    creditor_id INTEGER NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    archived_at TEXT
);
CREATE TABLE IF NOT EXISTS vendor_periods(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    vendor_id INTEGER NOT NULL REFERENCES vendors(id),
    name TEXT NOT NULL,
    cost_fen INTEGER NOT NULL CHECK(cost_fen>=0),
    creditor_id INTEGER NOT NULL,
    start TEXT NOT NULL,
    end TEXT,
    start_mode TEXT NOT NULL DEFAULT 'exact',
    start_upper TEXT,
    start_confirmed INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'open',
    version INTEGER NOT NULL DEFAULT 1,
    bill_import_id INTEGER,
    bill_end TEXT,
    bill_digest TEXT,
    bill_difference_confirmed INTEGER NOT NULL DEFAULT 0,
    renewed_from_period_id INTEGER REFERENCES vendor_periods(id),
    created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS vendor_current_period ON vendor_periods(vendor_id) WHERE status='open' AND end IS NULL;
CREATE INDEX IF NOT EXISTS vendor_period_history ON vendor_periods(vendor_id,id);
CREATE TABLE IF NOT EXISTS vendor_bill_imports(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    vendor_period_id INTEGER NOT NULL REFERENCES vendor_periods(id),
    file_name TEXT NOT NULL,
    file_hash TEXT NOT NULL,
    rows TEXT NOT NULL,
    created_by INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    UNIQUE(vendor_period_id,file_hash)
);
CREATE TABLE IF NOT EXISTS vendor_bill_previews(
    id TEXT PRIMARY KEY,
    actor_id INTEGER NOT NULL,
    vendor_period_id INTEGER NOT NULL REFERENCES vendor_periods(id),
    payload TEXT NOT NULL,
    expires_at TEXT NOT NULL
);
"#;

pub const MANUAL_BILLING_SCHEMA: &str = r#"CREATE TABLE manual_bill_bases (
    id INTEGER PRIMARY KEY,
    cycle_id INTEGER REFERENCES cycles(id),
    vendor_period_id INTEGER REFERENCES vendor_periods(id),
    config TEXT NOT NULL,
    result TEXT NOT NULL,
    created_by INTEGER NOT NULL REFERENCES users(id),
    created_at TEXT NOT NULL,
    CHECK ((cycle_id IS NULL) != (vendor_period_id IS NULL))
);
CREATE INDEX manual_bill_cycle ON manual_bill_bases(cycle_id,id);
CREATE INDEX manual_bill_vendor ON manual_bill_bases(vendor_period_id,id);
ALTER TABLE cycles ADD COLUMN manual_basis_id INTEGER REFERENCES manual_bill_bases(id);
ALTER TABLE vendor_periods ADD COLUMN manual_basis_id INTEGER REFERENCES manual_bill_bases(id);
CREATE TABLE manual_bill_drafts (
    cycle_id INTEGER UNIQUE REFERENCES cycles(id),
    vendor_period_id INTEGER UNIQUE REFERENCES vendor_periods(id),
    created_at TEXT NOT NULL,
    CHECK ((cycle_id IS NULL) != (vendor_period_id IS NULL))
);
"#;

pub const UPSTREAM_SCHEMA: &str = r#"CREATE TABLE upstream_sequence (
    id INTEGER PRIMARY KEY CHECK(id=1),
    value INTEGER NOT NULL
);
INSERT INTO upstream_sequence(id,value) VALUES(1,0);
CREATE TABLE upstream_sources (
    account_id INTEGER PRIMARY KEY,
    kind TEXT NOT NULL CHECK(kind IN ('new_api','sub2api_rate')),
    base_url TEXT NOT NULL,
    credential TEXT,
    token_name TEXT,
    user_id TEXT,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)),
    version INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    updated_by INTEGER
);
CREATE TABLE upstream_generations (
    generation INTEGER PRIMARY KEY,
    account_id INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('new_api','sub2api_rate')),
    base_url TEXT NOT NULL,
    token_name TEXT,
    user_id TEXT,
    created_at TEXT NOT NULL
);
CREATE TABLE upstream_state (
    generation INTEGER PRIMARY KEY,
    account_id INTEGER NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('new_api','sub2api_rate')),
    covered_from TEXT,
    covered_until TEXT,
    last_attempt_at TEXT,
    last_success_at TEXT,
    last_error_code TEXT,
    version INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE upstream_records (
    account_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    request_id TEXT NOT NULL,
    created_at TEXT NOT NULL,
    model TEXT NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    cache_read_tokens INTEGER NOT NULL,
    cache_creation_tokens INTEGER NOT NULL,
    amount TEXT NOT NULL,
    origin TEXT NOT NULL CHECK(origin IN ('api','csv')),
    PRIMARY KEY(generation,request_id)
);
CREATE INDEX upstream_record_time ON upstream_records(generation,created_at);
CREATE TABLE upstream_refunds (
    account_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    refund_key TEXT NOT NULL,
    original_request_id TEXT NOT NULL,
    refund_amount TEXT NOT NULL,
    created_at TEXT NOT NULL,
    origin TEXT NOT NULL CHECK(origin IN ('api','csv')),
    PRIMARY KEY(generation,refund_key)
);
CREATE INDEX upstream_refund_original ON upstream_refunds(generation,original_request_id);
CREATE TABLE upstream_rate_spans (
    id INTEGER PRIMARY KEY,
    account_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    rate TEXT NOT NULL,
    start_at TEXT NOT NULL,
    end_at TEXT NOT NULL
);
CREATE INDEX upstream_rate_span_time ON upstream_rate_spans(generation,start_at);
ALTER TABLE cycles ADD COLUMN upstream_basis TEXT NOT NULL DEFAULT 'auto' CHECK(upstream_basis IN ('auto','local'));
"#;

/// Automatic upstream discovery: credentials from Sub2Ops, new-api
/// key-mode logs, sub2api daily rates and tool-call surcharges. Earlier new-api
/// rows stored the access token as `credential`; it moves to `access_token`.
pub const UPSTREAM_AUTO_SCHEMA: &str = r#"ALTER TABLE upstream_sources ADD COLUMN access_token TEXT;
ALTER TABLE upstream_sources ADD COLUMN auth TEXT CHECK(auth IS NULL OR auth IN ('access_token','api_key'));
UPDATE upstream_sources SET access_token=credential, credential=NULL, auth='access_token' WHERE kind='new_api' AND credential IS NOT NULL;
UPDATE upstream_sources SET auth='api_key' WHERE kind='sub2api_rate' AND credential IS NOT NULL;
ALTER TABLE upstream_sources ADD COLUMN token_origin TEXT;
ALTER TABLE upstream_sources ADD COLUMN token_fingerprint TEXT;
ALTER TABLE upstream_records ADD COLUMN tool_amount TEXT;
ALTER TABLE upstream_state ADD COLUMN refund_from TEXT;
ALTER TABLE upstream_state ADD COLUMN refund_until TEXT;
ALTER TABLE upstream_state ADD COLUMN daily_error_code TEXT;
UPDATE upstream_state SET refund_from=covered_from, refund_until=covered_until WHERE kind='new_api';
CREATE TABLE upstream_daily_rates (
    generation INTEGER NOT NULL,
    account_id INTEGER NOT NULL,
    date TEXT NOT NULL,
    requests INTEGER NOT NULL,
    cost TEXT NOT NULL,
    actual_cost TEXT NOT NULL,
    observed_at TEXT NOT NULL,
    PRIMARY KEY(generation,date)
);
CREATE TABLE upstream_discovery (
    account_id INTEGER PRIMARY KEY,
    origin TEXT,
    kind TEXT CHECK(kind IS NULL OR kind IN ('new_api','sub2api_rate')),
    auth TEXT CHECK(auth IS NULL OR auth IN ('access_token','api_key')),
    status TEXT NOT NULL CHECK(status IN ('ok','unsupported','error','pending','disabled')),
    error TEXT,
    checked_at TEXT,
    updated_at TEXT NOT NULL
);
"#;

/// Settlement inside Sub2Ops. Append further statements for 0.2.0 here; the
/// checksum is only frozen (see the tests) once the version is released.
/// `account_deletions.origin` is the entry point that queued or retried a task.
/// `upstream_attempts` holds the upstream request IDs of failed requests, under
/// the account that made them; its state row says how far the log was read.
const EMBEDDED_SCHEMA: &str = r#"ALTER TABLE account_deletions ADD COLUMN origin TEXT NOT NULL DEFAULT 'web' CHECK(origin IN ('web','app'));
CREATE TABLE upstream_attempts (
    request_id TEXT NOT NULL,
    account_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY(request_id,account_id,user_id)
);
CREATE INDEX upstream_attempt_time ON upstream_attempts(account_id,created_at);
CREATE TABLE upstream_attempt_state (
    id INTEGER PRIMARY KEY CHECK(id=1),
    supported INTEGER NOT NULL,
    watermark INTEGER NOT NULL DEFAULT 0,
    covered_until TEXT
);
"#;

const INDEX_CONVERGENCE: &str = r#"
DROP INDEX IF EXISTS usage_account_time;
DROP INDEX IF EXISTS rust_stage_root;
DROP INDEX IF EXISTS usage_root_time;
CREATE INDEX IF NOT EXISTS usage_root_time_id ON usage(root_id, created_at, id);
CREATE INDEX IF NOT EXISTS notification_user_read ON notifications(user_id, read, id DESC);
CREATE INDEX IF NOT EXISTS order_settlement ON orders(settlement_id);
CREATE INDEX IF NOT EXISTS order_batch ON orders(batch_id);
CREATE INDEX IF NOT EXISTS order_status_id ON orders(status, id DESC);
CREATE INDEX IF NOT EXISTS netting_user_b ON netting_payments(user_b, id DESC);
CREATE INDEX IF NOT EXISTS settlement_cycle ON settlements(cycle_id);
CREATE INDEX IF NOT EXISTS settlement_active_drift ON settlements(status, drift);
CREATE INDEX IF NOT EXISTS bill_preview_cycle ON bill_previews(cycle_id, actor_id);
CREATE INDEX IF NOT EXISTS vendor_bill_preview_period ON vendor_bill_previews(vendor_period_id, actor_id);
CREATE INDEX IF NOT EXISTS cycle_settlement ON cycles(settlement_id);
CREATE INDEX IF NOT EXISTS deletion_status_id ON account_deletions(status, id);
CREATE INDEX IF NOT EXISTS notification_user_id ON notifications(user_id, id DESC);
CREATE INDEX IF NOT EXISTS session_expires ON sessions(expires_at);
CREATE INDEX IF NOT EXISTS session_user_expires ON sessions(user_id, expires_at DESC);
CREATE INDEX IF NOT EXISTS vendor_period_open ON vendor_periods(id) WHERE status='open';
CREATE INDEX IF NOT EXISTS expense_open ON expenses(id) WHERE status='open';
CREATE INDEX IF NOT EXISTS order_payer_id ON orders(payer_id, id DESC);
CREATE INDEX IF NOT EXISTS order_creditor_id ON orders(creditor_id, id DESC);
"#;

const DROPPED_LEGACY_INDEXES: &[&str] =
    &["usage_account_time", "rust_stage_root", "usage_root_time"];

const EXPECTED_CONVERGED_INDEXES: &[&str] = &[
    "usage_root_time_id",
    "notification_user_read",
    "order_settlement",
    "order_batch",
    "order_status_id",
    "netting_user_b",
    "settlement_cycle",
    "settlement_active_drift",
    "bill_preview_cycle",
    "vendor_bill_preview_period",
    "cycle_settlement",
    "deletion_status_id",
    "notification_user_id",
    "session_expires",
    "session_user_expires",
    "vendor_period_open",
    "expense_open",
    "order_payer_id",
    "order_creditor_id",
];

#[derive(Serialize)]
pub struct Inspection {
    pub schema_version: i64,
    pub target_version: i64,
    pub pending: Vec<i64>,
    pub existing: bool,
}

fn checksum(version: i64) -> String {
    // v0.10.0/v0.10.1 included legacy.rs source bytes in this checksum. Preserve
    // that released value across implementation-only refactors; schema changes
    // must use a new migration instead of rewriting this historical contract.
    if version == 1 {
        return "2f7d2bb503201536c4f0b51471b56dec24fa3e4a43eee98f777ef55e6f2ee176".into();
    }
    let bytes = match version {
        2 => SYNC_SCHEMA,
        3 => SECURITY_SCHEMA,
        4 => PAYMENT_SCHEMA,
        5 => DELETION_SCOPE_SCHEMA,
        6 => REMINDER_SCHEMA,
        7 => OPERATIONS_SCHEMA,
        8 => VENDOR_SCHEMA,
        9 => MANUAL_BILLING_SCHEMA,
        10 => UPSTREAM_SCHEMA,
        11 => UPSTREAM_AUTO_SCHEMA,
        12 => EMBEDDED_SCHEMA,
        _ => "",
    };
    hash(bytes.as_bytes())
}

async fn applied(db: &mut SqliteConnection) -> Result<i64> {
    if optional(
        db,
        "SELECT name FROM sqlite_master WHERE type='table' AND name='rust_schema_migrations'",
        &[],
    )
    .await?
    .is_none()
    {
        return Ok(0);
    }
    let versions = all(
        db,
        "SELECT version,checksum FROM rust_schema_migrations ORDER BY version",
        &[],
    )
    .await?;
    let mut last = 0;
    for row in versions {
        let version = row["version"].as_i64().unwrap_or(0);
        if version != last + 1 || version > LATEST || row["checksum"] != checksum(version) {
            return Err(Error::conflict(
                "账本迁移版本或校验值不兼容，请保留账本并使用匹配版本",
            ));
        }
        last = version;
    }
    Ok(last)
}

/// Offline readers refuse a ledger this build would first have to migrate.
pub(crate) async fn require_latest(db: &mut SqliteConnection) -> Result<()> {
    if applied(db).await? != LATEST {
        return Err(Error::conflict(
            "账本结构版本与本程序不一致，请使用匹配版本",
        ));
    }
    Ok(())
}

async fn inspect_versions(path: &Path) -> Result<Inspection> {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .read_only(true)
                .create_if_missing(false)
                .busy_timeout(Duration::from_secs(15)),
        )
        .await?;
    let result = async {
        let mut db = pool.acquire().await?;
        let version = applied(&mut db).await?;
        let existing = optional(
            &mut db,
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' LIMIT 1",
            &[],
        )
        .await?
        .is_some();
        Ok(Inspection {
            schema_version: version,
            target_version: LATEST,
            pending: ((version + 1)..=LATEST).collect(),
            existing,
        })
    }
    .await;
    pool.close().await;
    result
}

pub async fn inspect(path: &Path) -> Result<Inspection> {
    if !path.exists() || std::fs::metadata(path)?.len() == 0 {
        return Ok(Inspection {
            schema_version: 0,
            target_version: LATEST,
            pending: (1..=LATEST).collect(),
            existing: false,
        });
    }
    backup::check(path).await?;
    inspect_versions(path).await
}

pub(super) async fn protect(path: &Path) -> Result<()> {
    if !path.exists() || std::fs::metadata(path)?.len() == 0 {
        return Ok(());
    }
    let check = inspect_versions(path).await?;
    if check.existing && !check.pending.is_empty() {
        let directory = path
            .parent()
            .ok_or_else(Error::unavailable)?
            .join("backups");
        std::fs::create_dir_all(&directory)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))?;
        }
        let name = format!("before-schema-{LATEST}-{}.sqlite3", uuid::Uuid::new_v4());
        backup::create(path, &directory.join(&name)).await?;
        if let Err(err) = keep_only(&directory, &name) {
            tracing::warn!(error = %err, "removing earlier schema backups failed");
        }
    }
    Ok(())
}

/// Remove the schema backups before `latest`, which is complete and checked: a
/// migration that keeps failing would otherwise add a copy of the ledger with
/// every restart. Files under any other name are left alone.
fn keep_only(directory: &Path, latest: &str) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let earlier = name.to_str().is_some_and(|name| {
            name != latest
                && name
                    .strip_prefix("before-schema-")
                    .and_then(|rest| rest.strip_suffix(".sqlite3"))
                    .and_then(|rest| rest.split_once('-'))
                    .is_some_and(|(version, id)| {
                        version.parse::<u32>().is_ok()
                            && id.len() == 36
                            && uuid::Uuid::try_parse(id).is_ok()
                    })
        });
        if earlier && entry.file_type()?.is_file() {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

pub(super) async fn apply(db: &mut SqliteConnection) -> Result<()> {
    let previous = applied(db).await?;
    sqlx::raw_sql(HISTORY).execute(&mut *db).await?;
    for version in (previous + 1)..=LATEST {
        match version {
            1 => {
                sqlx::raw_sql(SCHEMA).execute(&mut *db).await?;
                super::legacy::migrate(db).await?;
            }
            2 => {
                sqlx::raw_sql(SYNC_SCHEMA).execute(&mut *db).await?;
            }
            3 => {
                sqlx::raw_sql(SECURITY_SCHEMA).execute(&mut *db).await?;
            }
            4 => {
                sqlx::raw_sql(PAYMENT_SCHEMA).execute(&mut *db).await?;
            }
            5 => {
                sqlx::raw_sql(DELETION_SCOPE_SCHEMA)
                    .execute(&mut *db)
                    .await?;
            }
            6 => {
                sqlx::raw_sql(REMINDER_SCHEMA).execute(&mut *db).await?;
            }
            7 => {
                sqlx::raw_sql(OPERATIONS_SCHEMA).execute(&mut *db).await?;
            }
            8 => {
                sqlx::raw_sql(VENDOR_SCHEMA).execute(&mut *db).await?;
                super::legacy::vendor_columns(db).await?;
            }
            9 => {
                sqlx::raw_sql(MANUAL_BILLING_SCHEMA)
                    .execute(&mut *db)
                    .await?;
            }
            10 => {
                sqlx::raw_sql(UPSTREAM_SCHEMA).execute(&mut *db).await?;
            }
            11 => {
                sqlx::raw_sql(UPSTREAM_AUTO_SCHEMA)
                    .execute(&mut *db)
                    .await?;
            }
            12 => {
                sqlx::raw_sql(EMBEDDED_SCHEMA).execute(&mut *db).await?;
            }
            _ => unreachable!(),
        }
        exec(
            db,
            "INSERT INTO rust_schema_migrations(version,checksum,applied_at) VALUES(?,?,?)",
            &[json!(version), json!(checksum(version)), json!(time::now())],
        )
        .await?;
    }
    let existing_indexes: std::collections::HashSet<String> =
        sqlx::query_scalar::<_, String>("SELECT name FROM sqlite_schema WHERE type='index'")
            .fetch_all(&mut *db)
            .await?
            .into_iter()
            .collect();
    let indexes_converged = DROPPED_LEGACY_INDEXES
        .iter()
        .all(|name| !existing_indexes.contains(*name))
        && EXPECTED_CONVERGED_INDEXES
            .iter()
            .all(|name| existing_indexes.contains(*name));
    if !indexes_converged {
        sqlx::raw_sql(INDEX_CONVERGENCE).execute(&mut *db).await?;
    }
    let integrity = all(db, "PRAGMA foreign_key_check", &[]).await?;
    if !integrity.is_empty() {
        return Err(Error::conflict("迁移后的账本外键检查未通过"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inlined_migration_checksums_remain_byte_identical() {
        // Released versions only.
        let expected = [
            "2f7d2bb503201536c4f0b51471b56dec24fa3e4a43eee98f777ef55e6f2ee176",
            "30d331e26fec4786252dbd5ba5353b477002a943ba971c3eb7765f2a36e46ac0",
            "ff99cd10deeb058026124228ac96d6cc333948bbeb590c09e4bfe77e33f5954d",
            "8c27e69c2df11b7cb062e12ab71ec605f2ab2cc96476fa15e01481f16b839fe2",
            "c6318f749e4276b2774c258a81dc31a3ca8f704b033d0fd822fe189ec9853d2b",
            "8c11465571dfeb251884247febafc2852b4a292364e496afe69393a9caebec54",
            "f6a9788b9fb5818fef31c4866aa8716d43f9d2ecd637c09129658a45c5efb53b",
            "82f898a4551e9db353c389a5f5d08b8de42ff4235cc763a29af7234c59d909e6",
            "59cdd9454199bb9eec9f4b76c866780d4a7975d82974cf95c44e1f6fd549f29b",
            "8630585678f90358026fb7d5e944cc5a147a0b0e5268a563a9274477bcf0edb3",
            "b3f82098d9e06727d3abcd91b73866cacc20f99f8204120f4440609c5afb0c05",
        ];
        for (idx, expected_checksum) in expected.iter().enumerate() {
            assert_eq!(checksum(idx as i64 + 1), *expected_checksum);
        }
    }
}
