use crate::{
    actions::Actions,
    compat::{config_revision, integer, pick, string, truthy},
    error::{Error, Result},
    model_directory::CLIENT_VERSION,
    model_test_stream::Target,
};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

static VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\A[0-9]+(?:\.[0-9]+){1,3}(?:-[0-9A-Za-z.]+)?\z").unwrap());
static TRAILER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(([^();/]+);\s*[^()]*\)\s*$").unwrap());
fn valid_version(value: &Value) -> Option<String> {
    let text = if truthy(value) {
        crate::compat::text(value)
    } else {
        String::new()
    };
    let text = text.trim();
    (text.len() <= 64 && VERSION.is_match(text)).then(|| text.to_owned())
}
pub fn standard_agent(version: &str) -> String {
    format!("codex-tui/{version} (Ubuntu 22.4.0; x86_64) xterm-256color")
}
pub fn originator(value: &str) -> Option<String> {
    if value.is_empty() || value.len() > 64 || !value.bytes().all(|b| (32..=126).contains(&b)) {
        return None;
    }
    let lower = value.to_lowercase();
    if [
        "codex_cli_rs",
        "codex-tui",
        "codex_vscode",
        "codex_vscode_copilot",
        "codex_app",
        "codex_chatgpt_desktop",
        "codex_atlas",
        "codex_exec",
        "codex_sdk_ts",
    ]
    .contains(&lower.as_str())
    {
        Some(lower)
    } else if lower.starts_with("codex ") {
        Some(value.into())
    } else {
        None
    }
}
pub fn synced_agent(custom: &Value, version: &str) -> String {
    let text = if truthy(custom) {
        crate::compat::text(custom)
    } else {
        String::new()
    };
    if text.is_empty() || text.len() > 512 || !text.bytes().all(|b| (32..=126).contains(&b)) {
        return standard_agent(version);
    }
    let text = text.trim();
    let Some((client, rest)) = text.split_once('/') else {
        return standard_agent(version);
    };
    let trailer = TRAILER.captures(text);
    let origin = originator(client.trim())
        .or_else(|| trailer.as_ref().and_then(|m| originator(m[1].trim())));
    let Some(origin) = origin.filter(|_| !rest.trim().is_empty()) else {
        return standard_agent(version);
    };
    let tail = rest.find(' ').map(|index| &rest[index..]).unwrap_or("");
    let mut text = format!("{origin}/{version}{tail}");
    if let Some(trailer) = TRAILER.captures(&text) {
        if originator(trailer[1].trim()).is_some() {
            text = format!(
                "{}({}; {version})",
                &text[..trailer.get(0).unwrap().start()],
                trailer[1].trim()
            );
        }
    }
    text
}
pub fn identity(values: &Value) -> (String, String) {
    let candidate = valid_version(&values["openai_codex_client_version"])
        .or_else(|| valid_version(&values["openai_codex_client_version_synced"]))
        .unwrap_or_else(|| CLIENT_VERSION.into());
    let mut parts = candidate
        .split('-')
        .next()
        .unwrap()
        .split('.')
        .map(|v| v.parse::<u64>().unwrap_or(u64::MAX))
        .collect::<Vec<_>>();
    parts.resize(3, 0);
    let version = if parts[..3] >= [0, 144, 0][..] {
        candidate
    } else {
        CLIENT_VERSION.into()
    };
    let agent = synced_agent(&values["openai_codex_user_agent"], &version);
    (version, agent)
}
pub fn signature(row: &Value) -> String {
    let mut stable = pick(
        row,
        &[
            "id",
            "parent_account_id",
            "platform",
            "type",
            "credentials",
            "proxy_id",
        ],
    );
    stable["protocol"] = pick(
        &row["extra"],
        &["openai_responses_mode", "openai_responses_supported"],
    );
    if let Some(auth) = row["extra"].get("anthropic_apikey_auth_scheme") {
        stable["protocol"]["anthropic_apikey_auth_scheme"] = auth.clone();
    }
    config_revision(&stable)
}
pub fn supported(row: &Value) -> bool {
    row["platform"] == "openai" && matches!(string(&row["type"]), "oauth" | "apikey")
        || row["type"] == "apikey"
            && matches!(string(&row["platform"]), "anthropic" | "grok" | "deepseek")
}
pub async fn account(actions: &Actions, id: i64) -> Result<Value> {
    match actions.queries.private_account_metadata(id).await {
        Ok(row) if supported(&row) => Ok(row),
        Ok(_) => Err(Error::new(422, "此账号类型不支持模型检测")),
        Err(error) if error.status.as_u16() == 404 => {
            Err(Error::new(422, "此账号类型不支持模型检测"))
        }
        Err(error) => Err(error),
    }
}

pub async fn target(actions: &Actions, row: &Value, model: &str) -> Result<(Target, Value)> {
    let target = connection(actions, row, model).await?;
    if !actions
        .model_allowed_prepared(row, model, &target.0, &target.1)
        .await?
    {
        return Err(Error::new(422, "所选模型不在当前账号上游模型目录中"));
    }
    Ok(target)
}

pub(crate) async fn owner(actions: &Actions, row: &Value) -> Result<Value> {
    let owner = if let Some(parent) = integer(&row["parent_account_id"])
        .or_else(|| integer(&row["extra"]["parent_account_id"]))
        .filter(|id| *id > 0)
    {
        account(actions, parent).await?
    } else {
        row.clone()
    };
    if truthy(&owner["parent_account_id"]) || truthy(&owner["extra"]["parent_account_id"]) {
        return Err(Error::new(422, "母账号关系无效"));
    }
    if owner["type"] != row["type"] || owner["platform"] != row["platform"] {
        return Err(Error::new(422, "母账号凭据类型不一致"));
    }
    Ok(owner)
}

/// Resolve the same credentials, protocol and proxy for discovery and inference.
/// Discovery does not validate its own candidate list recursively.
pub(crate) async fn connection(
    actions: &Actions,
    row: &Value,
    model: &str,
) -> Result<(Target, Value)> {
    let owner = owner(actions, row).await?;
    let platform = string(&owner["platform"]);
    let oauth = owner["type"] == "oauth";
    let credentials = &owner["credentials"];
    let extra = &owner["extra"];
    let token = credentials[if oauth { "access_token" } else { "api_key" }]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::new(409, "账号凭据不可用"))?;
    let protocol = match platform {
        "anthropic" => "messages",
        "grok" => "chat_completions",
        "deepseek" => match string(&credentials["api_protocol"]) {
            "" | "adaptive" | "chat_completions" => "chat_completions",
            "responses" => "responses",
            "anthropic" => "messages",
            _ => return Err(Error::new(422, "账号请求协议不受支持")),
        },
        "openai"
            if oauth
                || extra["openai_responses_mode"] == "force_responses"
                || extra["openai_responses_mode"] != "force_chat_completions"
                    && extra["openai_responses_supported"] != false =>
        {
            "responses"
        }
        "openai" => "chat_completions",
        _ => return Err(Error::new(422, "此平台不支持模型检测")),
    };
    let default_base = match platform {
        "anthropic" => "https://api.anthropic.com",
        "grok" => "https://api.x.ai",
        "deepseek" if protocol == "messages" => "https://api.deepseek.com/anthropic",
        "deepseek" => "https://api.deepseek.com",
        _ => "https://api.openai.com",
    };
    let adaptive_base = (platform == "deepseek"
        && matches!(string(&credentials["api_protocol"]), "" | "adaptive"))
    .then(|| credentials["api_base_urls"][protocol].as_str())
    .flatten();
    let base = if oauth {
        "https://chatgpt.com/backend-api/codex"
    } else {
        adaptive_base
            .filter(|v| !v.is_empty())
            .or_else(|| credentials["base_url"].as_str().filter(|v| !v.is_empty()))
            .unwrap_or(default_base)
    };
    let explicit = base.ends_with('#');
    let base = base.strip_suffix('#').unwrap_or(base).trim_end_matches('/');
    let endpoint = match protocol {
        "messages" => "/messages",
        "responses" => "/responses",
        _ => "/chat/completions",
    };
    let url = format!(
        "{base}{}{endpoint}",
        if oauth || explicit || base.ends_with("/v1") {
            ""
        } else {
            "/v1"
        }
    );
    let parsed = reqwest::Url::parse(&url).map_err(|_| Error::new(422, "上游地址无效"))?;
    if !matches!(parsed.scheme(), "https" | "http")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(Error::new(422, "上游地址无效"));
    }
    let (version, agent) = if platform == "openai" {
        let rows = match actions
            .queries
            .db
            .all(
                "SELECT key,value FROM settings WHERE key IN ('openai_codex_user_agent','openai_codex_client_version','openai_codex_client_version_synced')",
                &[],
            )
            .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(
                    category = "model_target",
                    status = error.status.as_u16(),
                    "codex_identity_settings_query_failed"
                );
                Vec::new()
            }
        };
        let values = rows
            .into_iter()
            .filter_map(|row| {
                row["key"]
                    .as_str()
                    .map(|key| (key.to_owned(), row["value"].clone()))
            })
            .collect::<serde_json::Map<_, _>>();
        identity(&Value::Object(values))
    } else {
        (
            String::new(),
            format!("Sub2Ops/{}", env!("CARGO_PKG_VERSION")),
        )
    };
    let mut headers = reqwest::header::HeaderMap::new();
    for (key, value) in [
        ("authorization", format!("Bearer {token}")),
        ("content-type", "application/json".into()),
        ("accept", "text/event-stream".into()),
        ("user-agent", agent.clone()),
    ] {
        headers.insert(
            reqwest::header::HeaderName::from_static(key),
            value
                .parse()
                .map_err(|_| Error::new(409, "账号凭据不可用"))?,
        );
    }
    if protocol == "messages" {
        headers.insert(
            "anthropic-version",
            reqwest::header::HeaderValue::from_static("2023-06-01"),
        );
        if extra["anthropic_apikey_auth_scheme"] != "authorization_bearer" {
            headers.remove("authorization");
            headers.insert(
                "x-api-key",
                token
                    .parse()
                    .map_err(|_| Error::new(409, "账号凭据不可用"))?,
            );
        }
    }
    if oauth {
        for (key, value) in [
            ("openai-beta", "responses=experimental".into()),
            (
                "originator",
                originator(agent.split('/').next().unwrap_or("").trim())
                    .unwrap_or_else(|| "codex-tui".into()),
            ),
            ("version", version),
        ] {
            headers.insert(
                reqwest::header::HeaderName::from_static(key),
                value
                    .parse()
                    .map_err(|_| Error::new(409, "账号凭据不可用"))?,
            );
        }
        if truthy(&credentials["chatgpt_account_id"]) {
            headers.insert(
                "chatgpt-account-id",
                crate::compat::text(&credentials["chatgpt_account_id"])
                    .parse()
                    .map_err(|_| Error::new(409, "账号凭据不可用"))?,
            );
        }
    }
    if credentials["header_override_enabled"] == true {
        for (name, value) in credentials["header_overrides"]
            .as_object()
            .ok_or_else(|| Error::new(422, "账号请求头配置无效"))?
        {
            let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| Error::new(422, "账号请求头配置无效"))?;
            let value = value
                .as_str()
                .ok_or_else(|| Error::new(422, "账号请求头配置无效"))?;
            if value.is_empty() {
                headers.remove(name);
            } else {
                headers.insert(
                    name,
                    value
                        .parse()
                        .map_err(|_| Error::new(422, "账号请求头配置无效"))?,
                );
            }
        }
    }
    let proxy_id = integer(&row["proxy_id"])
        .filter(|v| *v > 0)
        .or_else(|| integer(&owner["proxy_id"]).filter(|v| *v > 0));
    let proxy = if let Some(id) = proxy_id {
        Some(proxy_url_for_id(&actions.queries.db, id, 409).await?)
    } else {
        None
    };
    Ok((
        Target {
            platform: platform.into(),
            url,
            headers,
            proxy,
            model: model.into(),
            oauth,
            protocol: protocol.into(),
        },
        owner,
    ))
}

pub(crate) async fn proxy_url_for_id(
    db: &crate::db::Database,
    id: i64,
    error_status: u16,
) -> Result<String> {
    let proxy = db
        .one(
            "SELECT protocol,host,port,username,password FROM proxies WHERE id=$1 AND deleted_at IS NULL",
            &[id.into()],
        )
        .await?
        .ok_or_else(|| Error::new(error_status, "账号代理不可用"))?;
    format_proxy_url(&proxy).map_err(|_| Error::new(error_status, "账号代理不可用"))
}

pub(crate) fn format_proxy_url(p: &Value) -> Result<String> {
    let host = string(&p["host"]);
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let mut url = reqwest::Url::parse(&format!(
        "{}://{}:{}",
        string(&p["protocol"]),
        host,
        integer(&p["port"]).unwrap_or(0)
    ))
    .map_err(|_| Error::new(409, "账号代理不可用"))?;
    if truthy(&p["username"]) {
        url.set_username(string(&p["username"]))
            .map_err(|_| Error::new(409, "账号代理不可用"))?;
        url.set_password(Some(string(&p["password"])))
            .map_err(|_| Error::new(409, "账号代理不可用"))?;
    }
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn proxy_url_wraps_bare_ipv6_hosts() {
        let bare = json!({
            "protocol": "socks5",
            "host": "2001:db8::1",
            "port": 1080,
            "username": "alice",
            "password": "secret"
        });
        assert_eq!(
            format_proxy_url(&bare).unwrap(),
            "socks5://alice:secret@[2001:db8::1]:1080"
        );
        let bracketed = json!({
            "protocol": "http",
            "host": "[::1]",
            "port": 8080,
            "username": "",
            "password": ""
        });
        assert_eq!(format_proxy_url(&bracketed).unwrap(), "http://[::1]:8080/");
    }
}
