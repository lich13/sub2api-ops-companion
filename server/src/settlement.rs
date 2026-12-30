//! The settlement service inside this process: its settings, what it asks of
//! the runtime, and the handler behind the desktop settlement routes.
//!
//! Settlement keeps its own ledger, background jobs and web sign-in. A failure
//! there never stops the Sub2Ops supervisor.
use crate::{
    compat::{account_version, integer},
    db::OptionalColumns,
    error::{Error, Result},
    runtime::Runtime,
    settlement_admin::{Admin, AdminCall, AdminReply},
};
use ::settlement::{
    config::Config, key_requests::KeyRequests, Call, Deletion, Embedded, FailedAttempt,
    FailedAttempts, Hooks, OwnRequest, Reply, UpstreamAccount,
};
use futures_util::future::BoxFuture;
use serde_json::json;
use std::{
    borrow::Cow,
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Weak},
};

pub const SOURCE_ENV: &str = "SOURCE_DATABASE_URL";
pub const ORIGIN_ENV: &str = "PUBLIC_ORIGIN";
pub const APP_ADMIN_ENV: &str = "SETTLEMENT_APP_ADMIN_ID";

#[derive(Clone)]
pub struct Settings {
    pub config: Config,
    /// The Sub2API administrator the App acts as; without it the App has no
    /// settlement entry.
    pub app_admin_id: Option<i64>,
}

impl Settings {
    /// `None` unless both the source database and the public address are set.
    /// `sub2api_url` is where Sub2Ops reaches Sub2API.
    pub(crate) fn from_env(
        env: &BTreeMap<String, String>,
        data_dir: &Path,
        sub2api_url: &str,
    ) -> Result<Option<Self>> {
        let get = |key: &str| env.get(key).filter(|v| !v.trim().is_empty());
        let missing = match (get(SOURCE_ENV), get(ORIGIN_ENV)) {
            (None, None) => return Ok(None),
            (Some(_), Some(_)) => None,
            (None, _) => Some(SOURCE_ENV),
            (_, None) => Some(ORIGIN_ENV),
        };
        if let Some(missing) = missing {
            eprintln!(
                "startup_diagnostic resource=settlement error_code=incomplete_config missing={missing}"
            );
            return Err(Error::new(503, "结算中心配置不完整"));
        }
        let app_admin_id = get(APP_ADMIN_ENV)
            .map(|value| {
                value
                    .trim()
                    .parse::<i64>()
                    .ok()
                    .filter(|id| *id > 0)
                    .ok_or_else(|| {
                        eprintln!("startup_diagnostic resource=settlement_app_admin_id error_code=invalid_format");
                        Error::new(503, "结算中心管理员编号无效")
                    })
            })
            .transpose()?;
        let config = config(env, data_dir, sub2api_url).map_err(|error| {
            eprintln!("startup_diagnostic resource=settlement error_code=invalid_config");
            Error::new(error.status, error.message)
        })?;
        Ok(Some(Self {
            config,
            app_admin_id,
        }))
    }
}

/// Settlement reads its usual variables, except those this process decides: the
/// ledger lives in the Sub2Ops data directory and there is no listener.
fn config(
    env: &BTreeMap<String, String>,
    data_dir: &Path,
    sub2api_url: &str,
) -> ::settlement::error::Result<Config> {
    let get = |key: &str| env.get(key).filter(|v| !v.trim().is_empty()).cloned();
    let mut config = Config::from_vars(|key| match key {
        "DATA_DIR" | "SETTLEMENT_BIND" => None,
        "APP_REVISION" => Some(crate::BUILD_REVISION.to_owned()),
        "SUB2API_VERIFY_URL" => {
            get(key).or_else(|| (!sub2api_url.is_empty()).then(|| sub2api_url.to_owned()))
        }
        _ => get(key),
    })?;
    config.data_dir = data_dir.join("settlement");
    Ok(config)
}

/// `sub2ops-server settlement …`: ledger commands that need neither the Sub2Ops
/// database nor the settlement settings.
pub async fn cli(arguments: &[String]) -> ::settlement::error::Result<()> {
    let env = crate::settings::env_map();
    let config = config(&env, &crate::settings::data_dir(&env), "")?;
    ::settlement::cli(&config, arguments).await
}

/// Open the ledger and start the background jobs.
pub(crate) async fn start(runtime: &Arc<Runtime>, settings: &Settings) -> Result<Arc<Embedded>> {
    let host = Arc::new(Host {
        runtime: Arc::downgrade(runtime),
        key_requests: runtime.key_quota.key_requests(),
    });
    ::settlement::start(settings.config.clone(), Some(host))
        .await
        .map(Arc::new)
        .map_err(|error| {
            // Settlement's messages are written for its users and name no address.
            eprintln!(
                "startup_diagnostic resource=settlement error_code=start_failed status={} reason={}",
                error.status, error.message
            );
            Error::new(503, "结算中心启动失败")
        })
}

/// The desktop settlement routes, answered as one Sub2API administrator.
pub(crate) struct AppAdmin {
    pub service: Arc<Embedded>,
    pub admin_id: i64,
}

impl Admin for AppAdmin {
    fn call(&self, call: AdminCall) -> BoxFuture<'_, AdminReply> {
        Box::pin(async move {
            let request = Call {
                method: &call.method,
                path: &call.path,
                query: call.query.as_deref(),
                idempotency_key: call.idempotency_key.as_deref(),
                body: call.body,
            };
            match self.service.call(self.admin_id, request).await {
                Ok(Reply::Json(body)) => AdminReply::Json { status: 200, body },
                Ok(Reply::File { name, content }) => AdminReply::File {
                    file_name: name.to_owned(),
                    content,
                },
                Err(error) => AdminReply::Json {
                    status: error.status,
                    body: json!({"detail": error.message}),
                },
            }
        })
    }
}

/// The runtime as settlement sees it. Weak, because the runtime owns settlement.
struct Host {
    runtime: Weak<Runtime>,
    key_requests: Arc<KeyRequests>,
}

impl Hooks for Host {
    fn upstream_accounts(
        &self,
    ) -> BoxFuture<'_, std::result::Result<Vec<UpstreamAccount>, &'static str>> {
        Box::pin(async move {
            let runtime = self.runtime.upgrade().ok_or("stopped")?;
            runtime.settlement_accounts().await.map_err(|error| {
                if error.status == 503 {
                    "quota_config"
                } else {
                    "database"
                }
            })
        })
    }

    fn failed_attempts(
        &self,
        after: i64,
    ) -> BoxFuture<'_, std::result::Result<FailedAttempts, &'static str>> {
        Box::pin(async move {
            let runtime = self.runtime.upgrade().ok_or("stopped")?;
            runtime.failed_attempts(after).await.map_err(|_| "database")
        })
    }

    fn own_requests(&self) -> Vec<OwnRequest> {
        self.runtime
            .upgrade()
            .map_or_else(Vec::new, |runtime| runtime.tests.take_own_requests())
    }

    fn key_requests(&self) -> Arc<KeyRequests> {
        self.key_requests.clone()
    }

    fn delete_account(&self, account_id: i64) -> BoxFuture<'_, Deletion> {
        Box::pin(async move {
            match self.runtime.upgrade() {
                Some(runtime) => runtime.settlement_delete(account_id).await,
                None => Deletion::Unknown,
            }
        })
    }
}

fn accounts_sql(cols: OptionalColumns) -> Cow<'static, str> {
    // Same parent resolution as the per-account usage and key-quota reads,
    // except that a non-numeric `extra.parent_account_id` cannot fail the
    // whole listing; such rows are skipped below.
    let extra = "CASE WHEN (a.extra->>'parent_account_id') ~ '^[0-9]{1,18}$' THEN (a.extra->>'parent_account_id')::bigint END";
    let (declared, parent) = if cols.account_parent_id {
        (
            "nullif(a.parent_account_id::text,'')::bigint".to_owned(),
            format!("coalesce(nullif(a.parent_account_id::text,'')::bigint,{extra})"),
        )
    } else {
        ("NULL::bigint".to_owned(), extra.to_owned())
    };
    Cow::Owned(format!(
        "SELECT a.id,a.extra,a.credentials,{declared} AS parent_account_id, \
         p.id AS effective_parent_id,p.credentials AS parent_credentials \
         FROM accounts a LEFT JOIN accounts p ON p.id={parent} AND p.deleted_at IS NULL \
         WHERE a.deleted_at IS NULL AND a.type='apikey' ORDER BY a.id"
    ))
}

/// Error-log rows looked at in one page of failed attempts.
const ATTEMPT_PAGE: i64 = 2000;

/// One page of the error log after row `$1`: only who made a failed request, when,
/// through which account and under which upstream request ID. Always answers at
/// least one row, which says how far the page reached.
fn attempts_sql(cols: OptionalColumns) -> Cow<'static, str> {
    if !(cols.error_user_id && cols.error_upstream_errors) {
        return "SELECT FALSE AS supported WHERE $1::bigint IS NOT NULL".into();
    }
    format!(
        "WITH page AS (SELECT id,created_at,user_id,to_jsonb(upstream_errors) AS events \
           FROM ops_error_logs WHERE id>$1::bigint ORDER BY id LIMIT {ATTEMPT_PAGE}) \
         SELECT TRUE AS supported,scan.count,scan.last_id,found.* \
         FROM (SELECT count(*) AS count,max(id) AS last_id FROM page) scan \
         LEFT JOIN (SELECT p.id,p.created_at,p.user_id,e.event->>'account_id' AS account_id, \
             btrim(e.event->>'upstream_request_id') AS upstream_request_id \
           FROM page p CROSS JOIN LATERAL jsonb_array_elements( \
             CASE WHEN jsonb_typeof(p.events)='array' THEN p.events ELSE '[]'::jsonb END) AS e(event) \
           WHERE p.user_id>0 AND btrim(e.event->>'upstream_request_id')<>'') found ON TRUE \
         ORDER BY found.id"
    )
    .into()
}

impl Runtime {
    /// The upstream request IDs that failed requests recorded, one page of the
    /// error log at a time. Reads no message, body or response.
    pub async fn failed_attempts(&self, after: i64) -> Result<FailedAttempts> {
        let rows = self
            .db
            .all_with_columns(attempts_sql, &[after.into()])
            .await?;
        let scan = rows.first().ok_or_else(Error::internal)?;
        if scan["supported"] != true {
            return Ok(FailedAttempts::Unsupported);
        }
        let attempts = rows
            .iter()
            .filter_map(|row| {
                Some(FailedAttempt {
                    account_id: integer(&row["account_id"])?,
                    user_id: integer(&row["user_id"])?,
                    upstream_request_id: row["upstream_request_id"].as_str()?.to_owned(),
                    created_at: row["created_at"].as_str()?.to_owned(),
                })
            })
            .collect();
        Ok(FailedAttempts::Page {
            attempts,
            last_id: integer(&scan["last_id"]).unwrap_or(after),
            more: integer(&scan["count"]) == Some(ATTEMPT_PAGE),
        })
    }

    /// Each live API Key account's effective upstream (a child account inherits
    /// its parent's) with its saved new-api access token. Never logged or cached.
    pub async fn settlement_accounts(&self) -> Result<Vec<UpstreamAccount>> {
        let rows = self.db.all_with_columns(accounts_sql, &[]).await?;
        let access_token = self.key_quota.access_tokens()?;
        let mut accounts = Vec::new();
        for row in &rows {
            let account_id = integer(&row["id"]).ok_or_else(Error::internal)?;
            let extra_parent = &row["extra"]["parent_account_id"];
            if row["parent_account_id"].is_null()
                && !(extra_parent.is_null() || extra_parent == "")
                && integer(extra_parent).is_none()
            {
                continue; // malformed parent reference: upstream unknown
            }
            // A child whose parent is gone has no effective upstream.
            let Ok((_, credentials)) = crate::key_quota::effective_credentials(row) else {
                continue;
            };
            let (base_url, api_key) = crate::key_quota::upstream(credentials);
            if base_url.trim().is_empty() || api_key.trim().is_empty() {
                continue;
            }
            accounts.push(UpstreamAccount {
                account_id,
                base_url,
                api_key,
                access_token: access_token(account_id)?,
            });
        }
        Ok(accounts)
    }

    /// Delete an account the way the desktop clients do, with the saved
    /// administrator key and the account's current version.
    async fn settlement_delete(&self, id: i64) -> Deletion {
        let key = match self.actions.queries.oauth.admin_token() {
            Ok(key) if !key.is_empty() => key,
            _ => {
                return Deletion::Failed(
                    "Sub2Ops 没有已保存的管理员密钥，请重新连接后重试删除".into(),
                )
            }
        };
        // Nothing is sent before the account has been read.
        let row = match self.actions.account_metadata(id, None).await {
            Ok(row) => row,
            Err(_) => return Deletion::Failed("无法读取账号当前状态，请稍后重试删除".into()),
        };
        let payload = json!({"expected_version": account_version(&row)});
        match self.delete_account(id, &payload, &key).await {
            Ok(_) => Deletion::Confirmed,
            Err(error) => refused(&error).map_or(Deletion::Unknown, Deletion::Failed),
        }
    }
}

/// Why a deletion certainly did not happen; `None` when it may have. Every 4xx
/// comes from a check made before the request is sent.
fn refused(error: &Error) -> Option<String> {
    if error.status.is_client_error() {
        let message = error.detail.as_str().or(error.detail["message"].as_str());
        return Some(message.unwrap_or("删除未执行，请稍后重试").to_owned());
    }
    match error.detail["code"].as_str()? {
        "http_401" | "http_403" => Some("管理员密钥已失效，请重新连接后重试删除".into()),
        code if code.starts_with("http_4") || code == "upstream_rejected" => {
            Some("Sub2API 拒绝删除，请核对账号状态后重试".into())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_sql_reads_only_live_api_key_accounts_in_id_order() {
        for parent_column in [true, false] {
            let cols = OptionalColumns {
                account_parent_id: parent_column,
                ..OptionalColumns::all()
            };
            let sql = accounts_sql(cols);
            assert!(sql.contains("WHERE a.deleted_at IS NULL AND a.type='apikey' ORDER BY a.id"));
            assert!(sql.contains("~ '^[0-9]{1,18}$'"));
            assert!(!sql.contains("nullif(a.extra->>'parent_account_id','')::bigint"));
            assert!(sql.contains("p.deleted_at IS NULL"));
            assert_eq!(sql.contains("a.parent_account_id"), parent_column);
        }
    }

    #[test]
    fn only_answers_that_rule_a_deletion_out_count_as_refused() {
        let upstream = |code: &str| {
            refused(&Error::new(
                502,
                json!({"message": "删除未确认，请刷新核对实际状态", "code": code}),
            ))
        };
        for code in ["http_400", "http_403", "http_409", "upstream_rejected"] {
            assert!(upstream(code).is_some(), "{code}");
        }
        for code in [
            "http_500",
            "http_502",
            "result_uncertain",
            "readback_mismatch",
        ] {
            assert!(upstream(code).is_none(), "{code}");
        }
        assert_eq!(
            refused(&Error::new(409, "账号已变化，请刷新后重试")).as_deref(),
            Some("账号已变化，请刷新后重试")
        );
        assert!(refused(&Error::new(503, "服务正在停止")).is_none());
        assert!(refused(&Error::internal()).is_none());
    }
}
