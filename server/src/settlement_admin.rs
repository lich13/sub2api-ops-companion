//! Settlement administration for the desktop clients. Each desktop route under
//! `/settlement` becomes one call to the handler held by the runtime; without
//! a handler the routes answer that settlement is disabled.
use futures_util::future::BoxFuture;
use serde_json::Value;

/// One settlement API request made on behalf of an authenticated administrator.
pub struct AdminCall {
    /// `GET`, `POST`, `PUT` or `PATCH`.
    pub method: String,
    /// The settlement API path without a leading slash, e.g. `cycles/12/bill-previews`.
    pub path: String,
    /// The request's raw query string, without the `?`.
    pub query: Option<String>,
    /// The `Idempotency-Key` request header.
    pub idempotency_key: Option<String>,
    /// The JSON object sent with a write; `None` for `GET`.
    pub body: Option<Value>,
}

pub enum AdminReply {
    /// A settlement response and its HTTP status. A non-2xx status reaches the
    /// client as an error carrying the body's `detail`.
    Json { status: u16, body: Value },
    /// A CSV download as UTF-8 text.
    File { file_name: String, content: Vec<u8> },
}

pub trait Admin: Send + Sync {
    fn call(&self, call: AdminCall) -> BoxFuture<'_, AdminReply>;
}

/// The settlement API path of a desktop route, given its segments after
/// `settlement`. The CSV routes are declared without a dot.
pub(crate) fn api_path(segments: &[&str]) -> String {
    let mut segments = segments.to_vec();
    if let Some(last) = segments.last_mut() {
        *last = match *last {
            "audit-export" => "audit.csv",
            "unmatched-export" => "unmatched.csv",
            other => other,
        };
    }
    segments.join("/")
}
