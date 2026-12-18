//! Internal read-only feed for the settlement service (sub2api-settlement).
//! It lists each API Key account's effective upstream (base URL and key, a
//! child account inheriting its parent's) with the saved new-api account
//! access token, so settlement can split costs by what upstreams charged.
//!
//! The route exists only when `SUB2OPS_SETTLEMENT_TOKEN` is set, is not part
//! of the desktop route table, writes no audit, and never logs, caches or
//! echoes the credentials it returns.
use crate::{
    compat::{integer, string},
    db::OptionalColumns,
    error::{Error, Result},
    runtime::Runtime,
};
use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, Method},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{borrow::Cow, sync::Arc};

pub const PATH: &str = "/api/internal/v1/settlement/upstream-credentials";
pub const TOKEN_ENV: &str = "SUB2OPS_SETTLEMENT_TOKEN";

/// The shared bearer token, kept only as its SHA-256 digest.
#[derive(Clone)]
pub struct Token([u8; 32]);

impl Token {
    /// `None` when unset or blank, which leaves the route undefined.
    pub fn parse(value: Option<&str>) -> Result<Option<Self>> {
        let Some(value) = value.filter(|value| !value.trim().is_empty()) else {
            return Ok(None);
        };
        if !(32..=256).contains(&value.len()) || !value.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::new(503, "结算服务令牌格式无效"));
        }
        Ok(Some(Self(Sha256::digest(value.as_bytes()).into())))
    }

    /// Exactly one `Authorization: Bearer <token>` header. Comparing digests
    /// keeps the time taken independent of the configured token.
    fn accepts(&self, headers: &HeaderMap) -> bool {
        let mut values = headers.get_all(header::AUTHORIZATION).iter();
        let (Some(value), None) = (values.next(), values.next()) else {
            return false;
        };
        let value = value.as_bytes();
        if value.len() < 7 || !value[..7].eq_ignore_ascii_case(b"bearer ") {
            return false;
        }
        let digest: [u8; 32] = Sha256::digest(value[7..].trim_ascii()).into();
        digest
            .iter()
            .zip(self.0)
            .fold(0, |diff, (left, right)| diff | (left ^ right))
            == 0
    }
}

#[derive(Serialize)]
struct Account {
    account_id: i64,
    name: String,
    platform: String,
    parent_account_id: Option<i64>,
    base_url: String,
    api_key: String,
    access_token: Option<String>,
}

#[derive(Serialize)]
struct Reply {
    accounts: Vec<Account>,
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
        "SELECT a.id,a.name,a.platform,a.extra,a.credentials,{declared} AS parent_account_id, \
         p.id AS effective_parent_id,p.credentials AS parent_credentials \
         FROM accounts a LEFT JOIN accounts p ON p.id={parent} AND p.deleted_at IS NULL \
         WHERE a.deleted_at IS NULL AND a.type='apikey' ORDER BY a.id"
    ))
}

impl Runtime {
    async fn settlement_accounts(&self) -> Result<Vec<Account>> {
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
            let Ok((parent_account_id, credentials)) = crate::key_quota::effective_credentials(row)
            else {
                continue;
            };
            let (base_url, api_key) = crate::key_quota::upstream(credentials);
            if base_url.trim().is_empty() || api_key.trim().is_empty() {
                continue;
            }
            accounts.push(Account {
                account_id,
                name: string(&row["name"]).to_owned(),
                platform: string(&row["platform"]).to_owned(),
                parent_account_id,
                base_url,
                api_key,
                access_token: access_token(account_id)?,
            });
        }
        Ok(accounts)
    }
}

/// GET only. Other methods are refused before authentication, like the
/// desktop routes; every answer is uncacheable.
pub(crate) async fn upstream_credentials(
    State(runtime): State<Arc<Runtime>>,
    method: Method,
    headers: HeaderMap,
) -> Response {
    let mut response = reply(&runtime, &method, &headers)
        .await
        .unwrap_or_else(IntoResponse::into_response);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn reply(runtime: &Runtime, method: &Method, headers: &HeaderMap) -> Result<Response> {
    if method != Method::GET {
        let mut response = Error::new(405, "Method Not Allowed").into_response();
        response
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET"));
        return Ok(response);
    }
    // The router only adds this route with a token; stay closed regardless.
    let token = runtime
        .settings
        .settlement_token
        .as_ref()
        .ok_or_else(|| Error::new(404, "Not Found"))?;
    if !token.accepts(headers) {
        let mut response = Error::new(401, "Unauthorized").into_response();
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return Ok(response);
    }
    let accounts = runtime.settlement_accounts().await?;
    let body = serde_json::to_vec(&Reply { accounts })?;
    Ok((
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(header::AUTHORIZATION, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn token_format_is_checked_and_blank_disables_the_route() {
        for blank in [None, Some(""), Some("   ")] {
            assert!(Token::parse(blank).unwrap().is_none());
        }
        for valid in [
            "a".repeat(32),
            "~".repeat(256),
            "fixture!#$%&'()*+,-./0123456789:;<=>?@".into(),
        ] {
            assert!(Token::parse(Some(&valid)).unwrap().is_some());
        }
        let invalid = [
            "a".repeat(31),
            "a".repeat(257),
            format!("{} b", "a".repeat(32)),
            format!("{}\t", "a".repeat(32)),
            format!("{}é", "a".repeat(32)),
        ];
        for value in invalid {
            let error = Token::parse(Some(&value)).err().unwrap();
            assert_eq!(error.status.as_u16(), 503);
            assert!(!error.detail.to_string().contains("aaaa"));
        }
    }

    #[test]
    fn only_one_exact_bearer_header_is_accepted() {
        let secret = "fixture-settlement-token-unit-0123456789";
        let token = Token::parse(Some(secret)).unwrap().unwrap();
        for accepted in [
            format!("Bearer {secret}"),
            format!("bearer {secret}"),
            format!("BEARER  {secret} "),
        ] {
            assert!(token.accepts(&headers(&[&accepted])), "{accepted:?}");
        }
        let rejected = [
            String::new(),
            secret.to_owned(),
            "Bearer".to_owned(),
            "Bearer ".to_owned(),
            format!("Basic {secret}"),
            format!("Bearer{secret}"),
            format!("Bearer {secret}x"),
            format!("Bearer {}", &secret[1..]),
        ];
        for value in rejected {
            assert!(!token.accepts(&headers(&[&value])), "{value:?}");
        }
        assert!(!token.accepts(&HeaderMap::new()));
        let valid = format!("Bearer {secret}");
        assert!(!token.accepts(&headers(&[&valid, &valid])));
        let mut api_key = HeaderMap::new();
        api_key.insert("x-api-key", HeaderValue::from_str(secret).unwrap());
        assert!(!token.accepts(&api_key));
    }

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
}
