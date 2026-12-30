use serde_json::Value;
use std::{future::Future, path::Path, time::Duration};

const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_OPERATION_JSON_BYTES: usize = 128 * 1024 * 1024;
// A bill preview of 50,000 rows is about 10 MB, and an exported CSV travels as JSON text.
const MAX_SETTLEMENT_JSON_BYTES: usize = 64 * 1024 * 1024;

fn response_kind(value: &str) -> &'static str {
    match value.split(';').next().unwrap_or("").trim() {
        "application/json" => "json",
        "text/html" => "html",
        "text/plain" => "text",
        "" => "missing",
        _ => "other",
    }
}

/// Adds one line to a small private log, which starts over past 64 KiB. The line
/// goes out in a single write, so that concurrent writers cannot interleave.
pub(crate) fn append_log(file: &Path, line: &str) {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    if file
        .parent()
        .is_none_or(|dir| std::fs::create_dir_all(dir).is_err())
    {
        return;
    }
    let truncate = std::fs::metadata(file).is_ok_and(|m| m.len() > 64 * 1024);
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!truncate)
        .truncate(truncate)
        .mode(0o600)
        .open(file)
    else {
        return;
    };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let _ = file.write_all(format!("{stamp} {line}\n").as_bytes());
}

fn diagnostic(
    file: &Path,
    method: &str,
    path: &str,
    status: u16,
    kind: &str,
    stage: &str,
    request_id: &str,
) {
    let route = path
        .split('?')
        .next()
        .unwrap_or("")
        .split('/')
        .map(|s| {
            if s.parse::<u64>().is_ok() {
                ":id"
            } else if s
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c == b'-' || c == b'_')
            {
                s
            } else {
                "unknown"
            }
        })
        .collect::<Vec<_>>()
        .join("/");
    append_log(
        file,
        &format!("method={method} path={route} status={status} type={kind} stage={stage} request_id={request_id}"),
    );
}

#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct HttpFailure {
    #[serde(flatten)]
    pub failure: sub2ops_protocol::dto::BridgeFailure,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection: Option<Value>,
}
impl HttpFailure {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            failure: sub2ops_protocol::dto::BridgeFailure::new(code, message),
            connection: None,
        }
    }
    pub fn background() -> Self {
        Self {
            failure: sub2ops_protocol::dto::BridgeFailure::background(),
            connection: None,
        }
    }
    /// The exchange broke off, which says nothing about the server or the key.
    pub fn interrupted(&self) -> bool {
        matches!(
            self.code.as_str(),
            "network_timeout" | "network_unavailable" | "body_timeout" | "body_interrupted"
        )
    }
    /// It broke off before the server gave a status.
    pub fn unanswered(&self) -> bool {
        self.interrupted() && self.status.is_none()
    }
}
impl std::ops::Deref for HttpFailure {
    type Target = sub2ops_protocol::dto::BridgeFailure;
    fn deref(&self) -> &Self::Target {
        &self.failure
    }
}
impl From<String> for HttpFailure {
    fn from(message: String) -> Self {
        Self::new("client_error", message)
    }
}
impl From<&str> for HttpFailure {
    fn from(message: &str) -> Self {
        Self::new("client_error", message)
    }
}

fn model_directory_request(method: &str, path: &str) -> bool {
    use sub2ops_protocol::routes::{client_endpoint, Reply};
    match client_endpoint(method, path).map(|e| e.reply) {
        Some(Reply::Models) => path.split_once('?').is_some_and(|(_, q)| {
            url::form_urlencoded::parse(q.as_bytes())
                .any(|(k, v)| k == "purpose" && v == "model_test")
        }),
        Some(Reply::ModelTest) => {
            method == "POST"
                && path
                    .split('?')
                    .next()
                    .is_some_and(|p| p.ends_with("/model-tests"))
        }
        Some(Reply::Detection) => method == "PUT",
        _ => false,
    }
}

#[derive(Debug)]
pub(crate) enum SnapshotFetch {
    Full {
        data: Value,
        etag: Option<String>,
    },
    NotModified {
        etag: Option<String>,
        observed_at: Option<String>,
    },
}

/// How long a snapshot read may take. A slow link that keeps delivering gets the
/// whole budget, one that stops is given up on early. A client-wide read timeout
/// would also cut the requests that wait minutes for their answer.
#[derive(Clone, Copy)]
pub(crate) struct SnapshotLimits {
    pub headers: Duration,
    pub stall: Duration,
    pub total: Duration,
}

pub(crate) const SNAPSHOT_LIMITS: SnapshotLimits = SnapshotLimits {
    headers: Duration::from_secs(10),
    stall: Duration::from_secs(10),
    total: Duration::from_secs(45),
};

/// How long whoever asked for a read waits for it.
#[derive(Clone, Copy)]
pub(crate) struct ReadLimits {
    /// Until the first try is given up without a status.
    pub first: Duration,
    /// In all, the second try included.
    pub total: Duration,
    /// A snapshot read that is older gives way to a refresh asked for meanwhile.
    pub stale: Duration,
}

pub(crate) const READ_LIMITS: ReadLimits = ReadLimits {
    first: Duration::from_secs(10),
    total: Duration::from_secs(20),
    stale: Duration::from_secs(3),
};

/// A write is never sent again, so it is given longer than one try of a read.
const WRITE_TIMEOUT: Duration = Duration::from_secs(20);

/// With PING, a connection that no longer answers fails its requests and leaves
/// the pool, even where a local proxy keeps acknowledging the TCP side. An idle
/// one is watched too, so that the next request does not have to find out.
pub(crate) fn client_builder(
    ping_interval: Duration,
    ping_timeout: Duration,
) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        // Includes the TLS handshake, which takes up to 9 s on a lossy link.
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(10))
        .http2_keep_alive_interval(ping_interval)
        .http2_keep_alive_timeout(ping_timeout)
        .http2_keep_alive_while_idle(true)
        .tcp_nodelay(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
}

pub(crate) fn build_client() -> reqwest::Result<reqwest::Client> {
    client_builder(Duration::from_secs(5), Duration::from_secs(5)).build()
}

#[derive(Clone, Copy, Default)]
pub(crate) struct RequestSpec<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub body: Option<&'a Value>,
    pub if_none_match: Option<&'a str>,
    pub idempotency_key: Option<&'a str>,
    pub snapshot: Option<SnapshotLimits>,
    /// Until the status, for a read that is sent again without one.
    pub headers: Option<Duration>,
    /// In all, where neither the snapshot nor the route has a limit of its own.
    pub total: Option<Duration>,
}

pub(crate) async fn http_snapshot(
    client: &reqwest::Client,
    base: &str,
    key: &str,
    if_none_match: Option<&str>,
    limits: SnapshotLimits,
    log: &Path,
) -> Result<SnapshotFetch, HttpFailure> {
    http_detailed_inner(
        client,
        base,
        key,
        RequestSpec {
            method: "GET",
            path: "/snapshot",
            if_none_match,
            snapshot: Some(limits),
            ..Default::default()
        },
        log,
    )
    .await
}

pub(crate) async fn http_detailed(
    client: &reqwest::Client,
    base: &str,
    key: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
    log: &Path,
) -> Result<Value, HttpFailure> {
    let spec = RequestSpec {
        method,
        path,
        body: body.as_ref(),
        ..Default::default()
    };
    match http_detailed_inner(client, base, key, spec, log).await? {
        SnapshotFetch::Full { data, .. } => Ok(data),
        SnapshotFetch::NotModified { .. } => Err(HttpFailure::new("http", "请求失败 [304]")),
    }
}

/// The reply as JSON text.
pub(crate) async fn http_detailed_raw(
    client: &reqwest::Client,
    base: &str,
    key: &str,
    spec: RequestSpec<'_>,
    log: &Path,
) -> Result<String, HttpFailure> {
    match http_detailed_inner(client, base, key, spec, log).await? {
        SnapshotFetch::Full { data, .. } => {
            serde_json::to_string(&data).map_err(|_| HttpFailure::new("json", "响应序列化失败"))
        }
        SnapshotFetch::NotModified { .. } => Err(HttpFailure::new("http", "请求失败 [304]")),
    }
}

/// The part of a settlement route after `/settlement/`.
fn settlement_route(path: &str) -> Option<&str> {
    path.split('?').next()?.strip_prefix("/settlement/")
}

/// Settlement previews, settlements, bill imports and cycle start confirmations
/// first sync usage from the source database, which may wait behind a scheduled
/// sync (one statement of up to 90 s); bill imports and exports also move whole
/// files. A vendor start confirmation only edits the ledger.
fn settlement_slow(path: &str) -> bool {
    settlement_route(path).is_some_and(|route| {
        matches!(route, "previews" | "settlements")
            || route.starts_with("cycles/") && route.ends_with("/start-confirm")
            || ["/bill-previews", "/bill-confirm", "/void", "-export"]
                .iter()
                .any(|suffix| route.ends_with(suffix))
    })
}

fn settlement_large_reply(path: &str) -> bool {
    settlement_route(path)
        .is_some_and(|route| route.ends_with("/bill-previews") || route.ends_with("-export"))
}

fn request_timeout(method: &str, path: &str) -> Option<Duration> {
    let route = path.split('?').next().unwrap_or("");
    match route {
        "/sub2api-system/update" => Some(Duration::from_secs(930)),
        r if r.ends_with("/apply-oauth-credentials")
            || r == "/account-creation"
            || r.starts_with("/account-creation/") =>
        {
            Some(Duration::from_secs(390))
        }
        r if r.starts_with("/proxies/")
            || r.starts_with("/proxy-management")
            || r.ends_with("/usage")
            || settlement_slow(r) =>
        {
            Some(Duration::from_secs(105))
        }
        r if r.starts_with("/sub2api-config") => Some(Duration::from_secs(65)),
        // The server gives Sub2API 30 s to ask for its releases.
        "/sub2api-system/check-updates" => Some(Duration::from_secs(35)),
        _ if model_directory_request(method, path) || method == "DELETE" => {
            Some(Duration::from_secs(20))
        }
        _ => None,
    }
}

/// Whether a request may be sent again. A route with a timeout of its own has the
/// server do some work, and the polling repeats the snapshot anyway.
pub(crate) fn repeatable(method: &str, path: &str) -> bool {
    method == "GET"
        && path.split('?').next() != Some("/snapshot")
        && request_timeout(method, path).is_none()
}

/// `Err(true)` when the read ran out of time.
async fn within<T>(
    limit: Option<Duration>,
    read: impl Future<Output = reqwest::Result<T>>,
) -> Result<T, bool> {
    let read = match limit {
        Some(limit) => match tokio::time::timeout(limit, read).await {
            Ok(read) => read,
            Err(_) => return Err(true),
        },
        None => read.await,
    };
    read.map_err(|e| e.is_timeout())
}

async fn http_detailed_inner(
    client: &reqwest::Client,
    base: &str,
    key: &str,
    spec: RequestSpec<'_>,
    log: &Path,
) -> Result<SnapshotFetch, HttpFailure> {
    let RequestSpec {
        method,
        path,
        body,
        if_none_match,
        idempotency_key,
        snapshot,
        headers,
        total,
    } = spec;
    let parsed_method =
        reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| "请求方式无效")?;
    let mut req = client
        .request(parsed_method, format!("{base}/api/desktop/v1{path}"))
        .header("x-api-key", key)
        .header("Accept", "application/json");
    if let Some(tag) = if_none_match.filter(|t| !t.is_empty()) {
        req = req.header(reqwest::header::IF_NONE_MATCH, tag);
    }
    if let Some(key) = idempotency_key {
        req = req.header("Idempotency-Key", key);
    }
    if let Some(timeout) = snapshot
        .map(|limits| limits.total)
        .or_else(|| request_timeout(method, path))
        .or(total)
        .or((method != "GET").then_some(WRITE_TIMEOUT))
    {
        req = req.timeout(timeout);
    }
    if let Some(body) = body {
        req = req.json(body);
    }
    let headers = snapshot.map(|limits| limits.headers).or(headers);
    let timed_out_message = |what: &str| match method {
        "GET" => format!("{what}超时"),
        _ => format!("{what}超时，未重放操作"),
    };
    let mut response = within(headers, req.send()).await.map_err(|timed_out| {
        diagnostic(
            log,
            method,
            path,
            0,
            "missing",
            if timed_out {
                "headers_timeout"
            } else {
                "connect"
            },
            "-",
        );
        if timed_out {
            HttpFailure::new("network_timeout", timed_out_message("连接"))
        } else {
            HttpFailure::new("network_unavailable", "连接暂时中断")
        }
    })?;
    let status = response.status().as_u16();
    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256 && s.is_ascii())
        .map(str::to_owned);
    let observed_at = response
        .headers()
        .get("x-observed-at")
        .and_then(|h| h.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_graphic()))
        .map(str::to_owned);
    let kind = response_kind(
        response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .unwrap_or(""),
    );
    let request_id = response
        .headers()
        .get("x-request-id")
        .and_then(|h| h.to_str().ok())
        .filter(|s| s.len() <= 64 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
        .unwrap_or("-")
        .to_string();
    let fail = |stage: &str, message: &str| {
        diagnostic(log, method, path, status, kind, stage, &request_id);
        let mut error = HttpFailure::new(stage, message);
        error.failure.status = Some(status);
        error.failure.request_id = (request_id != "-").then(|| request_id.clone());
        error
    };
    let limit = if path.starts_with("/account-operations/") {
        MAX_OPERATION_JSON_BYTES
    } else if settlement_large_reply(path) {
        MAX_SETTLEMENT_JSON_BYTES
    } else {
        MAX_JSON_BYTES
    };
    let mut bytes = Vec::new();
    loop {
        match within(snapshot.map(|limits| limits.stall), response.chunk()).await {
            Ok(Some(chunk)) if bytes.len() + chunk.len() > limit => {
                return Err(fail("size", "服务响应超过大小限制"));
            }
            Ok(Some(chunk)) => bytes.extend_from_slice(&chunk),
            Ok(None) => break,
            // The status already says that the key was refused.
            Err(_) if snapshot.is_some() && matches!(status, 401 | 403) => break,
            Err(true) => return Err(fail("body_timeout", &timed_out_message("响应读取"))),
            Err(false) => return Err(fail("body_interrupted", "响应读取中断")),
        }
    }
    if status == 304 && if_none_match.is_some() {
        return Ok(SnapshotFetch::NotModified { etag, observed_at });
    }
    let parsed = serde_json::from_slice::<Value>(&bytes);
    if !(200..300).contains(&status) {
        let fallback = match status {
            401 | 403 => "管理员 API Key 被拒绝，请重新连接",
            429 => "请求过于频繁",
            502..=504 => "网关暂不可用",
            500..=599 => "服务暂不可用",
            _ => "请求失败",
        };
        let detail = parsed.as_ref().ok().and_then(|d| d.get("detail"));
        let message = detail
            .and_then(Value::as_str)
            .or_else(|| detail.and_then(|d| d["message"].as_str()))
            .unwrap_or(fallback);
        let mut error = fail(
            if status == 401 || status == 403 {
                "auth"
            } else {
                "http"
            },
            &format!(
                "{} [{}]",
                if path.starts_with("/proxies/") || path.starts_with("/sub2api-config") {
                    message.to_string()
                } else {
                    message.chars().take(240).collect::<String>()
                },
                status
            ),
        );
        error.failure.code = match status {
            401 | 403 if detail.is_some_and(|d| d["code"] == "model_directory_revoked") => {
                "model_directory_revoked"
            }
            401 | 403 => "auth_rejected",
            409 => "conflict",
            _ => detail
                .and_then(|d| d["code"].as_str())
                .filter(|code| {
                    code.len() <= 64 && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                })
                .unwrap_or("http_error"),
        }
        .to_owned();
        error.connection = detail
            .and_then(|d| d.get("connection"))
            .and_then(sub2ops_protocol::response::connection);
        return Err(error);
    }
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(fail("empty", "服务返回空响应"));
    }
    if kind != "json" {
        return Err(fail("content_type", "服务返回了非 JSON 响应"));
    }
    let data = parsed.map_err(|_| fail("json", "服务 JSON 响应不完整或格式无效"))?;
    let projected = sub2ops_protocol::response::client_response(method, path, data)
        .ok_or_else(|| fail("schema", "服务数据结构不兼容，请检查客户端与服务版本"))?;
    Ok(SnapshotFetch::Full {
        data: projected,
        etag,
    })
}

#[cfg(test)]
mod tests {
    use super::http_detailed as http;
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    #[tokio::test]
    async fn response_limits_cover_exact_boundaries_and_chunked_overflow() {
        for (path, limit) in [
            ("/snapshot", MAX_JSON_BYTES),
            ("/account-operations/fixture", MAX_OPERATION_JSON_BYTES),
            ("/settlement/audit-export", MAX_SETTLEMENT_JSON_BYTES),
        ] {
            for (extra, chunked) in [(0, false), (0, true), (1, false), (1, true)] {
                let length = limit + extra;
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let base = format!("http://{}", listener.local_addr().unwrap());
                let server = std::thread::spawn(move || {
                    let (mut socket, _) = listener.accept().unwrap();
                    socket
                        .set_write_timeout(Some(Duration::from_secs(20)))
                        .unwrap();
                    let mut request = [0; 4096];
                    let _ = socket.read(&mut request);
                    let framing = if chunked {
                        "Transfer-Encoding: chunked".to_owned()
                    } else {
                        format!("Content-Length: {length}")
                    };
                    // An HTTP failure is intentional: it proves that a body at
                    // the boundary reaches ordinary status handling, not size rejection.
                    let headers = format!("HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\n{framing}\r\nConnection: close\r\n\r\n");
                    if socket.write_all(headers.as_bytes()).is_err() {
                        return;
                    }
                    let mut block = vec![b' '; 65_536];
                    let mut sent = 0;
                    while sent < length {
                        if sent == 0 {
                            block[..2].copy_from_slice(b"{}");
                        } else {
                            block[..2].fill(b' ');
                        }
                        let size = block.len().min(length - sent);
                        if chunked && write!(socket, "{size:x}\r\n").is_err() {
                            return;
                        }
                        if socket.write_all(&block[..size]).is_err() {
                            return;
                        }
                        if chunked && socket.write_all(b"\r\n").is_err() {
                            return;
                        }
                        sent += size;
                    }
                    if chunked {
                        let _ = socket.write_all(b"0\r\n\r\n");
                    }
                });
                let directory = tempfile::tempdir().unwrap();
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(30))
                    .build()
                    .unwrap();
                let error = http(
                    &client,
                    &base,
                    "fixture-admin-key",
                    "GET",
                    path,
                    None,
                    &directory.path().join("network.log"),
                )
                .await
                .unwrap_err();
                server.join().unwrap();
                if extra == 0 {
                    assert!(
                        error.message.contains("网关暂不可用 [502]"),
                        "at-limit body must reach HTTP status handling"
                    );
                } else {
                    assert!(
                        error.message.contains("服务响应超过大小限制"),
                        "oversize body must be rejected"
                    );
                }
                assert!(
                    !std::fs::read_to_string(directory.path().join("network.log"))
                        .unwrap_or_default()
                        .contains("fixture-admin-key")
                );
            }
        }
    }

    async fn serve(
        status: &str,
        headers: &str,
        body: &str,
        delay: bool,
    ) -> (Result<Value, String>, String) {
        serve_path("/snapshot", status, headers, body, delay).await
    }

    async fn serve_path(
        path: &str,
        status: &str,
        headers: &str,
        body: &str,
        delay: bool,
    ) -> (Result<Value, String>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let reply = format!("HTTP/1.1 {status}\r\n{headers}\r\nx-request-id: test-request\r\nConnection: close\r\n\r\n{body}");
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(reply.as_bytes());
            if delay {
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let log = temp.path().join("network.log");
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(100))
            .build()
            .unwrap();
        let result = http(&client, &base, "secret-admin-key", "GET", path, None, &log).await;
        thread.join().unwrap();
        (
            result.map_err(|error| error.failure.message),
            std::fs::read_to_string(log).unwrap_or_default(),
        )
    }

    #[tokio::test]
    async fn http_projects_token_reply_and_checks_requested_account() {
        let path = "/accounts/7/key-quota-settings/access-token";
        for id in [7, 8] {
            let body = serde_json::json!({"account_id":id,"access_token":"fixture","debug_field":"hidden"}).to_string();
            let (result, _) = serve_path(
                path,
                "200 OK",
                "Content-Type: application/json",
                &body,
                false,
            )
            .await;
            if id == 7 {
                assert_eq!(
                    result.unwrap(),
                    serde_json::json!({"account_id":7,"access_token":"fixture"})
                );
            } else {
                assert!(result.unwrap_err().contains("服务数据结构不兼容"));
            }
        }
    }

    #[tokio::test]
    async fn classifies_failures_without_leaking_body_or_key() {
        for (status, headers, body, expected, stage, delay) in [
            (
                "502 Bad Gateway",
                "Content-Type: text/html",
                "<html>secret-body</html>",
                "网关暂不可用 [502]",
                "http",
                false,
            ),
            (
                "200 OK",
                "Content-Type: application/json",
                "",
                "空响应",
                "empty",
                false,
            ),
            (
                "200 OK",
                "Content-Type: text/html",
                "secret-body",
                "非 JSON",
                "content_type",
                false,
            ),
            (
                "200 OK",
                "Content-Type: application/json",
                "{",
                "JSON 响应不完整",
                "json",
                false,
            ),
            (
                "200 OK",
                "Content-Type: application/json",
                "{}",
                "数据结构不兼容",
                "schema",
                false,
            ),
            (
                "401 Unauthorized",
                "Content-Type: text/html",
                "secret-body",
                "API Key 被拒绝",
                "auth",
                false,
            ),
            (
                "200 OK",
                "Content-Type: application/json\r\nContent-Length: 1000",
                "{",
                "读取中断",
                "body_interrupted",
                false,
            ),
            (
                "200 OK",
                "Content-Type: application/json\r\nContent-Length: 1000",
                "{",
                "读取超时",
                "body_timeout",
                true,
            ),
        ] {
            let (result, log) = serve(status, headers, body, delay).await;
            assert!(result.unwrap_err().contains(expected));
            assert!(log.contains(&format!("stage={stage}")));
            assert!(!log.contains("secret"));
        }
    }

    #[tokio::test]
    async fn structured_upstream_failure_survives_transport() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let connection = serde_json::json!({"state":"auth_rejected","endpoint":"verify","http_status":403,
            "message":"管理员 Key 被拒绝","retryable":false,"checked_at":"2026-10-07T00:00:00Z"});
        let mut received = connection.clone();
        received["debug_field"] = "fixture-hidden".into();
        let body = serde_json::json!({"detail":{"code":"auth_rejected","message":"管理员 Key 被拒绝","connection":received}}).to_string();
        let reply = format!("HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(reply.as_bytes());
        });
        let temp = tempfile::tempdir().unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let error = http_detailed(
            &client,
            &base,
            "fixture-key",
            "GET",
            "/snapshot",
            None,
            &temp.path().join("network.log"),
        )
        .await
        .unwrap_err();
        thread.join().unwrap();
        assert_eq!(error.connection, Some(connection));
        assert!(error.message.contains("管理员 Key 被拒绝"));
        assert!(!std::fs::read_to_string(temp.path().join("network.log"))
            .unwrap()
            .contains("fixture-key"));
    }

    #[tokio::test]
    async fn valid_snapshot_and_structure_guard() {
        let body = r#"{"observed_at":"2026-09-25T00:00:00Z","accounts":[],"groups":[],"errors":[],"recoveries":[]}"#;
        let (result, log) = serve("200 OK", "Content-Type: application/json", body, false).await;
        assert!(result.is_ok());
        assert!(log.is_empty());
        let (bad, _) = serve(
            "200 OK",
            "Content-Type: application/json",
            r#"{"accounts":null}"#,
            false,
        )
        .await;
        assert!(bad.unwrap_err().contains("数据结构不兼容"));
    }

    #[tokio::test]
    async fn proxy_diagnostics_use_the_extended_request_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let body = serde_json::json!({
            "success": true, "message": "fixture ok", "latency_ms": 31,
            "ip_address": "203.0.113.7", "city": "Taipei", "region": "Taiwan",
            "country": "Taiwan", "country_code": "TW"
        })
        .to_string();
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(), body
        );
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request);
            std::thread::sleep(Duration::from_millis(200));
            let _ = stream.write_all(reply.as_bytes());
        });
        let temp = tempfile::tempdir().unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_millis(100))
            .build()
            .unwrap();
        let result = http_detailed(
            &client,
            &base,
            "fixture-key",
            "POST",
            "/proxies/7/test",
            Some(serde_json::json!({})),
            &temp.path().join("network.log"),
        )
        .await;
        thread.join().unwrap();
        assert!(result.is_ok(), "{result:?}");
        assert!(!temp.path().join("network.log").exists());
    }

    #[tokio::test]
    async fn model_directory_routes_extend_timeout_without_replaying_writes() {
        for (method, path) in [
            ("GET", "/accounts/7/models?purpose=model_test"),
            ("GET", "/accounts/7/models?purpose=model_test&refresh=true"),
            ("POST", "/accounts/7/model-tests"),
            ("PUT", "/accounts/7/model-detection"),
        ] {
            assert!(model_directory_request(method, path));
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let expected_method = method.to_owned();
            let thread = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                let size = stream.read(&mut request).unwrap();
                assert!(String::from_utf8_lossy(&request[..size]).starts_with(&expected_method));
                std::thread::sleep(Duration::from_millis(200));
                stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
                listener.set_nonblocking(true).unwrap();
                std::thread::sleep(Duration::from_millis(50));
                assert_eq!(
                    listener.accept().unwrap_err().kind(),
                    std::io::ErrorKind::WouldBlock
                );
            });
            let directory = tempfile::tempdir().unwrap();
            let client = reqwest::Client::builder()
                .no_proxy()
                .retry(reqwest::retry::never())
                .timeout(Duration::from_millis(100))
                .build()
                .unwrap();
            let error = http_detailed(
                &client,
                &base,
                "fixture-admin-key",
                method,
                path,
                (method != "GET").then(|| serde_json::json!({})),
                &directory.path().join("network.log"),
            )
            .await
            .unwrap_err();
            assert!(
                error.message.contains("503"),
                "extended timeout must receive the HTTP response"
            );
            thread.join().unwrap();
        }
        for query in [
            "refresh=true&purpose=model_test",
            "purpose=model_test&refresh=false",
        ] {
            assert!(model_directory_request(
                "GET",
                &format!("/accounts/7/models?{query}")
            ));
        }
        for (method, path) in [
            ("GET", "/accounts/7/models"),
            ("GET", "/accounts/7/model-detection"),
            ("POST", "/accounts/7/model-detection"),
            ("GET", "/snapshot"),
            ("GET", "/accounts/0/models?purpose=model_test"),
        ] {
            assert!(!model_directory_request(method, path));
        }
    }

    #[tokio::test]
    async fn writes_outlive_the_default_http_timeout_without_replay() {
        for path in ["/sub2api-system/update", "/actions/bark-test"] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = [0; 4096];
                let count = socket.read(&mut request).unwrap();
                assert!(String::from_utf8_lossy(&request[..count])
                    .starts_with(&format!("POST /api/desktop/v1{path} ")));
                std::thread::sleep(Duration::from_millis(120));
                let body = r#"{"message":"Updated","need_restart":true}"#;
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                listener.set_nonblocking(true).unwrap();
                assert!(listener.accept().is_err());
            });
            let client = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_millis(30))
                .build()
                .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let result = http(
                &client,
                &base,
                "fixture-key",
                "POST",
                path,
                None,
                &dir.path().join("network.log"),
            )
            .await
            .unwrap();
            assert_eq!(result["message"], "Updated");
            server.join().unwrap();
        }
    }

    #[tokio::test]
    async fn conditional_snapshot_returns_not_modified_with_etag_and_observed_at() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let count = socket.read(&mut request).unwrap();
            let req_text = String::from_utf8_lossy(&request[..count]).to_ascii_lowercase();
            assert!(req_text.contains("if-none-match: w/\"snap-tag-1\""));
            write!(
                socket,
                "HTTP/1.1 304 Not Modified\r\nETag: W/\"snap-tag-1\"\r\nx-observed-at: 2026-11-25T00:00:02Z\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let outcome = http_snapshot(
            &client,
            &base,
            "fixture-key",
            Some("W/\"snap-tag-1\""),
            SNAPSHOT_LIMITS,
            &dir.path().join("network.log"),
        )
        .await
        .unwrap();
        match outcome {
            SnapshotFetch::NotModified { etag, observed_at } => {
                assert_eq!(etag.as_deref(), Some("W/\"snap-tag-1\""));
                assert_eq!(observed_at.as_deref(), Some("2026-11-25T00:00:02Z"));
            }
            SnapshotFetch::Full { .. } => panic!("expected 304 NotModified"),
        }
        server.join().unwrap();
    }

    fn limits(headers: u64, stall: u64, total: u64) -> SnapshotLimits {
        let [headers, stall, total] = [headers, stall, total].map(Duration::from_millis);
        SnapshotLimits {
            headers,
            stall,
            total,
        }
    }

    fn http2_client(ping_interval: u64, ping_timeout: u64) -> reqwest::Client {
        client_builder(
            Duration::from_millis(ping_interval),
            Duration::from_millis(ping_timeout),
        )
        .no_proxy()
        .http2_prior_knowledge()
        .build()
        .unwrap()
    }

    #[tokio::test]
    async fn a_connection_that_ignores_ping_is_replaced_and_its_requests_are_not_replayed() {
        use crate::fixture::Reply::{Dead, Full};
        let (base, requests) = crate::fixture::http2(&[&[Dead], &[Full]]).await;
        let client = http2_client(50, 100);
        let directory = tempfile::tempdir().unwrap();
        let log = directory.path().join("network.log");
        let started = std::time::Instant::now();
        // A write that may wait for a quarter of an hour shares the connection.
        let (snapshot, write) = tokio::join!(
            http_snapshot(&client, &base, "fixture-key", None, SNAPSHOT_LIMITS, &log),
            async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                http(
                    &client,
                    &base,
                    "fixture-key",
                    "POST",
                    "/sub2api-system/update",
                    None,
                    &log,
                )
                .await
            },
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(snapshot.unwrap_err().interrupted());
        assert!(write.unwrap_err().interrupted());
        http_snapshot(&client, &base, "fixture-key", None, SNAPSHOT_LIMITS, &log)
            .await
            .unwrap();
        assert_eq!(*requests.lock().unwrap(), ["0 /snapshot", "1 /snapshot"]);
    }

    #[tokio::test]
    async fn a_body_that_stalls_is_given_up_although_ping_is_answered() {
        use crate::fixture::Reply::{Full, Stall};
        let (base, requests) = crate::fixture::http2(&[&[Stall, Full]]).await;
        let client = http2_client(20, 5_000);
        let directory = tempfile::tempdir().unwrap();
        let log = directory.path().join("network.log");
        let started = std::time::Instant::now();
        let read = || {
            http_snapshot(
                &client,
                &base,
                "fixture-key",
                None,
                limits(5_000, 150, 30_000),
                &log,
            )
        };
        assert_eq!(read().await.unwrap_err().code, "body_timeout");
        assert!(started.elapsed() < Duration::from_secs(5));
        // The connection itself is in order.
        read().await.unwrap();
        assert_eq!(*requests.lock().unwrap(), ["0 /snapshot", "0 /snapshot"]);
    }

    /// Reads a snapshot from a server that writes `parts`, each after a pause, and
    /// then holds the connection for `hold`.
    async fn read_in_parts(
        parts: Vec<String>,
        pause: u64,
        hold: u64,
        limits: SnapshotLimits,
    ) -> Result<SnapshotFetch, HttpFailure> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            for part in parts {
                std::thread::sleep(Duration::from_millis(pause));
                if stream.write_all(part.as_bytes()).is_err() {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(hold));
        });
        let directory = tempfile::tempdir().unwrap();
        let client = client_builder(Duration::from_secs(5), Duration::from_secs(10))
            .no_proxy()
            .build()
            .unwrap();
        let result = http_snapshot(
            &client,
            &base,
            "fixture-key",
            None,
            limits,
            &directory.path().join("network.log"),
        )
        .await;
        server.join().unwrap();
        result
    }

    fn head(status: &str, length: usize) -> String {
        format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n")
    }

    #[tokio::test]
    async fn http1_connections_that_break_off_count_as_interrupted() {
        for (parts, hold, code) in [
            // Closed without an answer, no answer at all, closed inside the body.
            (vec![], 0, "network_unavailable"),
            (vec![], 1_000, "network_timeout"),
            (vec![head("200 OK", 1000) + "{"], 0, "body_interrupted"),
        ] {
            let error = read_in_parts(parts, 0, hold, limits(500, 5_000, 30_000))
                .await
                .unwrap_err();
            assert_eq!(error.code, code);
            assert!(error.interrupted());
        }
    }

    #[tokio::test]
    async fn a_slow_snapshot_arrives_as_long_as_it_keeps_moving() {
        let body = r#"{"observed_at":"2026-09-25T00:00:00Z","accounts":[],"groups":[],"errors":[],"recoveries":[]}"#;
        let parts = || {
            let mut parts = vec![head("200 OK", body.len())];
            parts.extend(
                body.as_bytes()
                    .chunks(10)
                    .map(|part| String::from_utf8(part.to_vec()).unwrap()),
            );
            parts
        };
        // Ten parts take twice as long as a pause may last.
        read_in_parts(parts(), 60, 0, limits(5_000, 300, 30_000))
            .await
            .unwrap();
        let error = read_in_parts(parts(), 60, 0, limits(5_000, 300, 250))
            .await
            .unwrap_err();
        assert_eq!(error.code, "body_timeout");
    }

    #[tokio::test]
    async fn a_refused_key_counts_even_if_the_body_never_ends() {
        for (status, code) in [
            ("401 Unauthorized", "auth_rejected"),
            ("403 Forbidden", "auth_rejected"),
            ("502 Bad Gateway", "body_timeout"),
        ] {
            let parts = vec![head(status, 1000) + "{"];
            let error = read_in_parts(parts, 0, 300, limits(5_000, 100, 30_000))
                .await
                .unwrap_err();
            assert_eq!(error.code, code, "{status}");
            assert_eq!(error.interrupted(), code == "body_timeout");
        }
    }

    #[test]
    fn log_lines_from_several_threads_stay_whole() {
        let directory = tempfile::tempdir().unwrap();
        let log = directory.path().join("logs/network.log");
        std::thread::scope(|scope| {
            for writer in 0..4 {
                let log = &log;
                scope.spawn(move || {
                    for _ in 0..50 {
                        append_log(log, &format!("stage=fixture writer={writer}"));
                    }
                });
            }
        });
        let text = std::fs::read_to_string(log).unwrap();
        assert_eq!(text.lines().count(), 200);
        for line in text.lines() {
            let (stamp, rest) = line.split_once(' ').unwrap();
            assert!(stamp.parse::<u128>().is_ok());
            assert!(rest.starts_with("stage=fixture writer=") && rest.len() == 22);
        }
    }

    #[test]
    fn request_timeout_strips_query_and_preserves_proxy_delete_budget() {
        assert_eq!(
            request_timeout("POST", "/sub2api-system/update"),
            Some(Duration::from_secs(930))
        );
        assert_eq!(
            request_timeout("POST", "/account-creation?sync_models=true"),
            Some(Duration::from_secs(390))
        );
        assert_eq!(
            request_timeout("DELETE", "/proxy-management/42?force=true"),
            Some(Duration::from_secs(105))
        );
        assert_eq!(
            request_timeout("DELETE", "/proxies/7"),
            Some(Duration::from_secs(105))
        );
        assert_eq!(
            request_timeout("GET", "/accounts/7/usage?refresh=true"),
            Some(Duration::from_secs(105))
        );
        assert_eq!(
            request_timeout("GET", "/sub2api-config?schema=2"),
            Some(Duration::from_secs(65))
        );
        assert_eq!(
            request_timeout("DELETE", "/accounts/7"),
            Some(Duration::from_secs(20))
        );
        assert_eq!(request_timeout("GET", "/snapshot"), None);
    }

    #[test]
    fn only_reads_without_a_timeout_of_their_own_are_repeatable() {
        for path in [
            "/usage-records?after_id=42",
            "/accounts/7/key-quota",
            "/account-operations?batch_id=7&wait_ms=1500",
            "/settlement/overview",
            "/proxies",
            "/config",
        ] {
            assert!(repeatable("GET", path), "{path}");
            assert!(!repeatable("POST", path), "{path}");
        }
        for path in [
            "/snapshot",
            "/accounts/7/usage",
            "/accounts/7/models?purpose=model_test&refresh=true",
            "/proxies/7/test",
            "/proxy-management",
            "/account-creation/options",
            "/sub2api-system/check-updates?force=true",
            "/settlement/audit-export",
            "/sub2api-config",
        ] {
            assert!(!repeatable("GET", path), "{path}");
        }
    }

    #[test]
    fn settlement_sync_and_file_routes_get_the_long_timeout_and_reply_limit() {
        let preview = "0123456789abcdef0123456789abcdef";
        let cycle_export =
            format!("/settlement/cycles/12/bill-previews/{preview}/unmatched-export");
        let vendor_export =
            format!("/settlement/vendor-periods/5/bill-previews/{preview}/unmatched-export");
        // (method, path, long timeout, large reply)
        for (method, path, slow, large) in [
            ("POST", "/settlement/previews", true, false),
            ("POST", "/settlement/settlements", true, false),
            ("POST", "/settlement/cycles/12/bill-previews", true, true),
            ("POST", "/settlement/cycles/12/bill-confirm", true, false),
            ("POST", "/settlement/cycles/12/start-confirm", true, false),
            (
                "POST",
                "/settlement/vendor-periods/5/bill-previews",
                true,
                true,
            ),
            (
                "POST",
                "/settlement/vendor-periods/5/bill-confirm",
                true,
                false,
            ),
            (
                "POST",
                "/settlement/vendor-periods/5/start-confirm",
                false,
                false,
            ),
            (
                "GET",
                "/settlement/audit-export?from=2026-01-01",
                true,
                true,
            ),
            ("GET", cycle_export.as_str(), true, true),
            ("GET", vendor_export.as_str(), true, true),
            ("GET", "/settlement/overview?scope=all", false, false),
            ("GET", "/settlement/audit", false, false),
            ("GET", "/settlement/cycles/12/start-candidate", false, false),
            ("PATCH", "/settlement/cycles/12", false, false),
            ("POST", "/settlement/expenses", false, false),
            ("POST", "/settlement/settlements/4/void", true, false),
            ("POST", "/previews", false, false),
            ("GET", "/accounts/7/bill-previews", false, false),
        ] {
            assert_eq!(
                request_timeout(method, path),
                slow.then_some(Duration::from_secs(105)),
                "{method} {path}"
            );
            assert_eq!(settlement_large_reply(path), large, "{method} {path}");
        }
    }
}
