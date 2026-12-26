use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

#[derive(Debug)]
pub struct Error {
    pub status: u16,
    pub message: String,
}
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    pub fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(409, message)
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(422, message)
    }
    pub fn unavailable() -> Self {
        Self::new(503, "操作未完成，请刷新后重试")
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
impl std::error::Error for Error {}
impl From<sqlx::Error> for Error {
    fn from(err: sqlx::Error) -> Self {
        // The message may name hosts, users or stored values.
        let category = match &err {
            sqlx::Error::PoolTimedOut => "timeout",
            sqlx::Error::PoolClosed => "closed",
            sqlx::Error::Io(_) | sqlx::Error::Tls(_) => "connection",
            sqlx::Error::Database(_) => "query",
            _ => "other",
        };
        let code = err.as_database_error().and_then(|e| e.code());
        tracing::error!(
            category,
            code = code.as_deref(),
            "database operation failed"
        );
        Self::unavailable()
    }
}
impl From<std::io::Error> for Error {
    fn from(err: std::io::Error) -> Self {
        tracing::error!(kind = ?err.kind(), "filesystem operation failed");
        Self::unavailable()
    }
}
impl From<serde_json::Error> for Error {
    fn from(err: serde_json::Error) -> Self {
        tracing::error!(kind = ?err.classify(), "json serialization failed");
        Self::unavailable()
    }
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let mut response = (
            StatusCode::from_u16(self.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
            Json(json!({"detail": self.message})),
        )
            .into_response();
        if self.status == 429 {
            response
                .headers_mut()
                .insert("Retry-After", axum::http::HeaderValue::from_static("60"));
        }
        response
    }
}
