use crate::{
    compat::string,
    error::{Error, Result},
    runtime::Runtime,
    usage_records::Filter,
    validation,
};
mod dispatch;
use axum::{
    body::{to_bytes, Body},
    extract::{Query, Request, State},
    http::{header, HeaderValue, Method, StatusCode},
    middleware::{from_fn, Next},
    response::{IntoResponse, Response},
    routing::{any, get},
    Json, Router,
};
use futures_util::{FutureExt, StreamExt};
use serde_json::{json, Value};
use std::{collections::BTreeMap, panic::AssertUnwindSafe, sync::Arc};
use sub2ops_protocol::routes::{RequestBody, Route};
use tracing::Instrument;

struct QueryParams(BTreeMap<String, String>);
impl QueryParams {
    fn parse(request: &Request, route: Route<&str, i64>) -> Result<Self> {
        let pairs = Query::<Vec<(String, String)>>::try_from_uri(request.uri())
            .map_err(|_| Error::invalid())?
            .0;
        let count = pairs.len();
        let map = pairs.into_iter().collect::<BTreeMap<_, _>>();
        if matches!(
            route,
            Route::Priorities
                | Route::PriorityOrders
                | Route::PriorityOrder(_)
                | Route::CancelOrder(_)
        ) {
            if count != map.len()
                || request.uri().query().is_some_and(str::is_empty)
                || map.iter().any(|(name, value)| match name.as_str() {
                    "schema" => value != "2",
                    "details" => !matches!(route, Route::PriorityOrder(_)) || value != "0",
                    _ => true,
                })
            {
                return Err(Error::invalid());
            }
            if !map.contains_key("schema") {
                return Err(crate::priority_orders::upgrade_required());
            }
        }
        Ok(Self(map))
    }
    fn map(&self) -> &BTreeMap<String, String> {
        &self.0
    }
    fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }
    fn empty(&self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(Error::invalid())
        }
    }
    fn number(&self, name: &str, min: i64, max: i64) -> Result<Option<i64>> {
        self.get(name)
            .map(|v| {
                if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                    v.parse::<i64>()
                        .ok()
                        .filter(|n| (min..=max).contains(n))
                        .ok_or_else(Error::invalid)
                } else {
                    validation::coercible_integer(&json!(v), min, max)
                }
            })
            .transpose()
    }
    fn flag(&self, name: &str) -> Result<bool> {
        self.get(name)
            .map(|v| validation::coercible_boolean(&json!(v)))
            .transpose()
            .map(Option::unwrap_or_default)
    }
    fn limit(&self) -> Result<usize> {
        Ok(self.number("limit", 1, 100)?.unwrap_or(50) as usize)
    }
    fn category(&self) -> Result<Option<&str>> {
        match self.get("category") {
            None => Ok(None),
            Some(v @ ("degradation" | "other")) => Ok(Some(v)),
            _ => Err(Error::new(422, "错误分类无效")),
        }
    }
    fn usage_filter(&self) -> Result<Filter> {
        Ok(Filter {
            from_at: self.0.get("from_at").cloned(),
            to_at: self.0.get("to_at").cloned(),
            start_date: self.0.get("start_date").cloned(),
            end_date: self.0.get("end_date").cloned(),
            include_summary: self.flag("include_summary")?,
            account_id: self.number("account_id", i64::MIN, i64::MAX)?,
            platform: self.0.get("platform").filter(|v| !v.is_empty()).cloned(),
            api_key_id: self.number("api_key_id", i64::MIN, i64::MAX)?,
            user_id: self.number("user_id", i64::MIN, i64::MAX)?,
            model: self.0.get("model").cloned(),
            request_type: self.0.get("request_type").cloned(),
            mismatch_only: self.flag("mismatch_only")?,
            cursor: self.0.get("cursor").cloned(),
            after_id: self.number("after_id", i64::MIN, i64::MAX)?,
            limit: self.number("limit", 1, 100)?.map(|v| v as usize),
        })
    }
}

// Ordinary JSON routes cap inbound payloads at 2 MiB. Routes that legitimately
// carry test media (two 16 MiB fields), bulk account imports (e.g. grok-sso),
// bulk proxy imports (up to 8 MiB / 1000 proxies), or a settlement bill CSV
// (settlement accepts 20 MiB) get 36 MiB, and only after authenticating with
// the upstream before buffering beyond 2 MiB.
const NORMAL_REQUEST_BODY_BYTES: usize = 2 * 1024 * 1024;
const LARGE_REQUEST_BODY_BYTES: usize = 36 * 1024 * 1024;
const GZIP_MIN_BYTES: usize = 4096;
const GZIP_BLOCKING_MIN_BYTES: usize = 64 * 1024;

fn is_large_body_route(route: Route<&str, i64>, method: &Method) -> bool {
    matches!(
        (route, method),
        (Route::SubmitOperation(_), &Method::POST)
            | (Route::CreationImport(_), &Method::POST)
            | (Route::ProxyData, &Method::POST)
            | (Route::SettlementCycleBillPreviews(_), &Method::POST)
            | (Route::SettlementVendorBillPreviews(_), &Method::POST)
    )
}

// Writes whose effects reach the snapshot. Settlement keeps its own ledger.
fn mutates_snapshot(route: Route<&str, i64>, method: &Method, body: RequestBody) -> bool {
    method != Method::GET
        && body != RequestBody::Settlement
        && !matches!(
            route,
            Route::ProbeProxy(_, _)
                | Route::CreationAuth(_, _)
                | Route::CreationCheck
                | Route::CreationModels
                | Route::CreationGroupPreview
                | Route::BarkTest
                | Route::ValidateHost
                | Route::SubmitOperation(_)
                | Route::SubmitBatch
                | Route::CancelOperation(_)
                | Route::CancelBatch(_)
                | Route::ApplyTemplate
                | Route::StartModelTest(_)
                | Route::CancelModelTest(_)
                | Route::RetryModelTest(_)
        )
}

async fn read_json_payload_with_gate<F, Fut>(
    body: Body,
    empty_object: bool,
    content_length: Option<usize>,
    large_route: bool,
    authenticate_large: F,
) -> Result<(Value, bool)>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let mut authenticated = false;
    let mut auth = Some(authenticate_large);
    let raw: Vec<u8> = if large_route {
        if content_length.is_some_and(|len| len > NORMAL_REQUEST_BODY_BYTES) {
            // Authenticate before reading any bytes beyond the normal 2 MiB budget.
            if let Some(f) = auth.take() {
                f().await?;
                authenticated = true;
            }
            to_bytes(body, LARGE_REQUEST_BODY_BYTES)
                .await
                .map_err(|_| Error::invalid())?
                .to_vec()
        } else {
            let mut stream = body.into_data_stream();
            let mut buf = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|_| Error::invalid())?;
                let next_len = buf.len().saturating_add(chunk.len());
                if !authenticated && next_len > NORMAL_REQUEST_BODY_BYTES {
                    if let Some(f) = auth.take() {
                        f().await?;
                        authenticated = true;
                    }
                }
                if next_len > LARGE_REQUEST_BODY_BYTES {
                    return Err(Error::invalid());
                }
                buf.extend_from_slice(&chunk);
            }
            buf
        }
    } else {
        to_bytes(body, NORMAL_REQUEST_BODY_BYTES)
            .await
            .map_err(|_| Error::invalid())?
            .to_vec()
    };
    if empty_object && raw.is_empty() {
        return Ok((json!({}), authenticated));
    }
    let value = serde_json::from_slice(&raw).map_err(|_| Error::invalid())?;
    Ok((value, authenticated))
}

pub(super) async fn json_bytes_response(
    status: StatusCode,
    raw: Vec<u8>,
    accepts_gzip: bool,
) -> Result<Response> {
    let mut response = if accepts_gzip && raw.len() > GZIP_MIN_BYTES {
        let compressed = if raw.len() >= GZIP_BLOCKING_MIN_BYTES {
            crate::snapshot::compress_gzip_async(axum::body::Bytes::from(raw)).await?
        } else {
            crate::snapshot::compress_gzip(&raw)?
        };
        let mut res = (status, compressed).into_response();
        res.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        res
    } else {
        (status, raw).into_response()
    };
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    Ok(response)
}

#[cfg(test)]
pub(super) async fn json_response<T: serde::Serialize>(
    status: StatusCode,
    value: &T,
    accepts_gzip: bool,
) -> Result<Response> {
    let raw = serde_json::to_vec(value).map_err(|_| Error::internal())?;
    json_bytes_response(status, raw, accepts_gzip).await
}

pub fn router(runtime: Arc<Runtime>) -> Router {
    let mut router = Router::new()
        .route("/healthz", get(health))
        .route("/api/desktop/v1/{*path}", any(desktop));
    // Without a token the route is absent and answers like any unknown path.
    if runtime.settings.settlement_token.is_some() {
        router = router.route(
            crate::settlement::PATH,
            any(crate::settlement::upstream_credentials),
        );
    }
    router
        .fallback(|| async { Error::new(404, "Not Found") })
        .layer(from_fn(desktop_response))
        .with_state(runtime)
}

async fn desktop_response(request: Request, next: Next) -> Response {
    let desktop = request.uri().path().starts_with("/api/desktop/v1/");
    if !desktop {
        return next.run(request).await;
    }
    let request_id = uuid::Uuid::new_v4().simple().to_string();
    async {
        let mut response = AssertUnwindSafe(next.run(request))
            .catch_unwind()
            .await
            .unwrap_or_else(|_| Error::internal().into_response());
        if let Some(failure) = response.extensions().get::<crate::error::InternalFailure>() {
            // Neither the URL nor the nested error is safe to include in logs.
            tracing::error!("desktop_failure");
            let mut detail = failure.0.clone();
            detail["request_id"] = request_id.clone().into();
            let (mut parts, _) = response.into_parts();
            parts.headers.remove(header::CONTENT_LENGTH);
            response = Response::from_parts(
                parts,
                Json(json!({"detail":detail})).into_response().into_body(),
            );
        }
        response.headers_mut().insert(
            "x-request-id",
            HeaderValue::from_str(&request_id).expect("UUID is a valid header value"),
        );
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        response
    }
    .instrument(tracing::info_span!("desktop", request_id = %request_id))
    .await
}

fn accepts_gzip(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .any(|part| {
            let mut segs = part.trim().split(';');
            let coding = segs.next().unwrap_or("").trim();
            if !coding.eq_ignore_ascii_case("gzip") {
                return false;
            }
            !segs.any(|param| {
                let p = param.trim();
                p.strip_prefix("q=")
                    .or_else(|| p.strip_prefix("Q="))
                    .and_then(|q| q.trim().parse::<f32>().ok())
                    .is_some_and(|q| q <= 0.0)
            })
        })
}

async fn health(State(runtime): State<Arc<Runtime>>) -> Result<Json<Value>> {
    runtime.db.one("SELECT 1 AS ok", &[]).await?;
    Ok(Json(json!({"status":"ok"})))
}
async fn desktop(State(runtime): State<Arc<Runtime>>, request: Request) -> Result<Response> {
    let uri = request.uri().clone();
    let path = uri
        .path()
        .strip_prefix("/api/desktop/v1/")
        .unwrap_or("")
        .trim_end_matches('/')
        .split('/')
        .collect::<Vec<_>>();
    let route = Route::resolve(&path).ok_or_else(|| Error::new(404, "Not Found"))?;
    let method = request.method().clone();
    let Some(endpoint) = route.endpoint(method.as_str()) else {
        let allow = route
            .endpoints()
            .iter()
            .map(|e| e.method)
            .collect::<Vec<_>>()
            .join(", ");
        let mut response = Error::new(405, "Method Not Allowed").into_response();
        response.headers_mut().insert(
            header::ALLOW,
            HeaderValue::from_str(&allow).expect("static method list"),
        );
        return Ok(response);
    };
    let route = route.parse_numbers(|id| {
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
            id.parse::<i64>().map_err(|_| Error::invalid())
        } else {
            validation::coercible_integer(&json!(id), i64::MIN, i64::MAX)
        }
    })?;
    let query = QueryParams::parse(&request, route)?;
    let accepts_gzip = accepts_gzip(request.headers());
    let if_none_match = request
        .headers()
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let key = request
        .headers()
        .get("x-api-key")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let idempotency_key = request
        .headers()
        .get("idempotency-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let content_length = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<usize>().ok());
    let large_route = is_large_body_route(route, &method);
    let fresh_auth = method != Method::GET;
    let verified_auth: std::sync::Mutex<Option<crate::upstream::VerifiedAuth>> =
        std::sync::Mutex::new(None);
    let (mut payload, authenticated) = match endpoint.body {
        RequestBody::None => (Value::Null, false),
        // Like settlement's own API, an empty body is an empty object.
        RequestBody::CancelOrder | RequestBody::Settlement => {
            read_json_payload_with_gate(
                request.into_body(),
                true,
                content_length,
                large_route,
                || async {
                    let token = runtime.authenticate_with_token(&key, fresh_auth).await?;
                    *verified_auth.lock().unwrap_or_else(|e| e.into_inner()) = token;
                    Ok(())
                },
            )
            .await?
        }
        _ => {
            read_json_payload_with_gate(
                request.into_body(),
                false,
                content_length,
                large_route,
                || async {
                    let token = runtime.authenticate_with_token(&key, fresh_auth).await?;
                    *verified_auth.lock().unwrap_or_else(|e| e.into_inner()) = token;
                    Ok(())
                },
            )
            .await?
        }
    };
    crate::request_schema::validate(endpoint.body, &path, method.as_str(), &mut payload)?;
    let call = dispatch::Call {
        runtime: &runtime,
        key: &key,
        path: &path,
        query: &query,
        raw_query: uri.query(),
        idempotency_key: idempotency_key.as_deref(),
        method: &method,
        payload: &payload,
        accepts_gzip,
        if_none_match: if_none_match.as_deref(),
        verified_auth: &verified_auth,
    };
    let action = call.prepare(route)?;
    if route == Route::ConnectionStatus {
        if let Err(error) = runtime.authenticate(&key, true).await {
            if error.detail["connection"].is_object() {
                return Ok(Json(error.detail["connection"].clone()).into_response());
            }
            return Err(error);
        }
    } else if !authenticated
        && !(route == Route::HostOperation && runtime.sub2api_config.owns_operation(&key))
    {
        let token = runtime.authenticate_with_token(&key, fresh_auth).await?;
        *verified_auth.lock().unwrap_or_else(|e| e.into_inner()) = token;
    }
    if method != Method::GET {
        runtime.writable()?;
    }
    let invalidate_guard = mutates_snapshot(route, &method, endpoint.body).then(|| {
        let rt = runtime.clone();
        crate::supervision::on_drop(move || rt.invalidate_snapshot())
    });
    let response = match action.await? {
        dispatch::DispatchReply::Raw(response) => response,
        dispatch::DispatchReply::Json(status, raw) => {
            json_bytes_response(status, raw, accepts_gzip).await?
        }
    };
    drop(invalidate_guard);
    Ok(response)
}

#[cfg(test)]
mod response_tests {
    use super::*;
    use std::convert::Infallible;

    #[tokio::test]
    async fn request_limit_accepts_boundary_and_rejects_chunked_overflow() {
        for (large_route, limit) in [
            (false, NORMAL_REQUEST_BODY_BYTES),
            (true, LARGE_REQUEST_BODY_BYTES),
        ] {
            for (length, chunked) in [
                (limit, false),
                (limit, true),
                (limit + 1, false),
                (limit + 1, true),
            ] {
                let mut bytes = vec![b' '; length];
                bytes[..2].copy_from_slice(b"{}");
                let content_len = (!chunked).then_some(length);
                let body = if chunked {
                    let bytes = axum::body::Bytes::from(bytes);
                    let chunks: Vec<_> = (0..bytes.len())
                        .step_by(65_536)
                        .map(|start| {
                            Ok::<_, Infallible>(
                                bytes.slice(start..(start + 65_536).min(bytes.len())),
                            )
                        })
                        .collect();
                    Body::from_stream(futures_util::stream::iter(chunks))
                } else {
                    Body::from(bytes)
                };
                let result =
                    read_json_payload_with_gate(body, false, content_len, large_route, || async {
                        Ok(())
                    })
                    .await;
                if length == limit {
                    let (val, authed) = result.unwrap();
                    assert_eq!(val, json!({}));
                    assert_eq!(authed, large_route);
                } else {
                    let error = result.unwrap_err();
                    assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
                    assert_eq!(error.detail["code"], "invalid_request");
                }
            }
        }
        // Unauthenticated oversized payloads on large routes fail fast with 401.
        let mut oversized = vec![b' '; NORMAL_REQUEST_BODY_BYTES + 1];
        oversized[..2].copy_from_slice(b"{}");
        let unauth_err = read_json_payload_with_gate(
            Body::from(oversized.clone()),
            false,
            Some(oversized.len()),
            true,
            || async { Err(Error::new(401, "管理员 API Key 无效")) },
        )
        .await
        .unwrap_err();
        assert_eq!(unauth_err.status, StatusCode::UNAUTHORIZED);
        let unauth_chunked =
            read_json_payload_with_gate(Body::from(oversized), false, None, true, || async {
                Err(Error::new(401, "管理员 API Key 无效"))
            })
            .await
            .unwrap_err();
        assert_eq!(unauth_chunked.status, StatusCode::UNAUTHORIZED);
        assert!(is_large_body_route(
            Route::SubmitOperation(1),
            &Method::POST
        ));
        assert!(is_large_body_route(
            Route::CreationImport("grok-sso"),
            &Method::POST
        ));
        assert!(is_large_body_route(Route::ProxyData, &Method::POST));
        assert!(!is_large_body_route(Route::ProxyData, &Method::GET));
        assert!(is_large_body_route(
            Route::SettlementCycleBillPreviews(1),
            &Method::POST
        ));
        assert!(is_large_body_route(
            Route::SettlementVendorBillPreviews(1),
            &Method::POST
        ));
        assert!(!is_large_body_route(
            Route::SettlementCycleBillConfirm(1),
            &Method::POST
        ));
        assert!(!is_large_body_route(
            Route::SettlementPreviews,
            &Method::POST
        ));
        assert!(!is_large_body_route(
            Route::EditConfig("bark"),
            &Method::PUT
        ));

        for invalid in [
            br#"{"value": NaN}"#.as_slice(),
            br#"{"value": Infinity}"#.as_slice(),
        ] {
            let error = read_json_payload_with_gate(
                Body::from(invalid.to_vec()),
                false,
                Some(invalid.len()),
                false,
                || async { Ok(()) },
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(error.detail["code"], "invalid_request");
        }
    }

    #[test]
    fn settlement_writes_leave_the_snapshot_valid() {
        for (route, method, body, mutates) in [
            (Route::Config, Method::GET, RequestBody::None, false),
            (
                Route::EditConfig("bark"),
                Method::PUT,
                RequestBody::Config,
                true,
            ),
            (Route::BarkTest, Method::POST, RequestBody::None, false),
            (
                Route::SettlementSettlements,
                Method::POST,
                RequestBody::Settlement,
                false,
            ),
            (
                Route::SettlementCycle(1),
                Method::PATCH,
                RequestBody::Settlement,
                false,
            ),
            (
                Route::SettlementAccountFree(1),
                Method::PUT,
                RequestBody::Settlement,
                false,
            ),
        ] {
            assert_eq!(
                mutates_snapshot(route, &method, body),
                mutates,
                "{method} {route:?}"
            );
        }
    }

    #[tokio::test]
    async fn json_response_gzips_large_payloads_when_client_accepts_gzip() {
        use std::io::Read;
        let large = json!({"payload": "x".repeat(8192)});
        let compressed = json_response(StatusCode::OK, &large, true).await.unwrap();
        assert_eq!(compressed.headers()[header::CONTENT_ENCODING], "gzip");
        assert_eq!(compressed.headers()[header::VARY], "Accept-Encoding");
        let raw_bytes = to_bytes(compressed.into_body(), 65_536).await.unwrap();
        assert!(raw_bytes.len() < 1024);
        let mut decoder = flate2::read::GzDecoder::new(raw_bytes.as_ref());
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&decoded).unwrap(), large);

        let small = json!({"ok": true});
        let plain = json_response(StatusCode::OK, &small, true).await.unwrap();
        assert!(!plain.headers().contains_key(header::CONTENT_ENCODING));
        let plain_no_gzip = json_response(StatusCode::OK, &large, false).await.unwrap();
        assert!(!plain_no_gzip
            .headers()
            .contains_key(header::CONTENT_ENCODING));
    }

    #[tokio::test]
    async fn desktop_failures_are_correlated_private_and_uncacheable() {
        // The subprocess isolates the process-wide panic hook and lets the
        // parent inspect the actual stderr, including caught panic output.
        const CHILD: &str = "SUB2OPS_ERROR_CONTRACT_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "api::response_tests::desktop_failures_are_correlated_private_and_uncacheable",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "response contract process failed");
            let logs = String::from_utf8(output.stderr).unwrap();
            assert_eq!(logs.matches("desktop_failure").count(), 2);
            assert!(logs.contains("Sub2Ops internal task failed"));
            assert!(logs.contains("api.rs") && logs.contains("line="));
            assert!(logs.contains("request_id=") && logs.contains("category="));
            assert!(!logs.contains("fixture-private"));
            assert!(!String::from_utf8(output.stdout)
                .unwrap()
                .contains("fixture-private"));
            return;
        }
        crate::error::install_panic_redaction();
        let routes = Router::new()
            .route(
                "/api/desktop/v1/failure",
                get(|| async { Error::from(std::io::Error::other("fixture-private-error")) }),
            )
            .route(
                "/api/desktop/v1/panic",
                get(|| async {
                    panic!("fixture-private-panic");
                    #[allow(unreachable_code)]
                    Error::internal()
                }),
            )
            .route(
                "/api/desktop/v1/invalid",
                get(|| async { Error::invalid() }),
            )
            .route(
                "/api/desktop/v1/auth",
                get(|| async { Error::new(401, "管理员 API Key 无效") }),
            )
            .route(
                "/api/desktop/v1/ok",
                get(|| async { Json(json!({"ok":true})) }),
            )
            .route("/healthz", get(|| async { Json(json!({"status":"ok"})) }))
            .fallback(|| async { Error::new(404, "Not Found") })
            .layer(from_fn(desktop_response));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut ids = std::collections::BTreeSet::new();
        for (path, status) in [
            ("failure", 500),
            ("panic", 500),
            ("invalid", 422),
            ("auth", 401),
            ("ok", 200),
            ("missing", 404),
        ] {
            let response = client
                .get(format!(
                    "http://{address}/api/desktop/v1/{path}?key=fixture-private-query"
                ))
                .header("x-request-id", "fixture-private-client-value")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), status);
            assert_eq!(response.headers()["cache-control"], "no-store");
            let request_id = response.headers()["x-request-id"]
                .to_str()
                .unwrap()
                .to_owned();
            assert_eq!(request_id.len(), 32);
            assert!(request_id.bytes().all(|byte| byte.is_ascii_hexdigit()));
            assert!(
                ids.insert(request_id.clone()),
                "each response needs a distinct correlation ID"
            );
            let body = response.text().await.unwrap();
            assert!(!body.contains("fixture-private"));
            let value: Value = serde_json::from_str(&body).unwrap();
            if status == 500 {
                assert_eq!(value["detail"]["request_id"], request_id);
                assert_eq!(value["detail"]["code"], "internal_error");
            } else if status == 401 {
                assert_eq!(value["detail"], "管理员 API Key 无效");
            } else if status == 422 {
                assert_eq!(value["detail"]["code"], "invalid_request");
            }
        }
        let health = client
            .get(format!("http://{address}/healthz"))
            .send()
            .await
            .unwrap();
        assert!(!health.headers().contains_key("x-request-id"));
        server.abort();
        let _ = server.await;
    }
}
