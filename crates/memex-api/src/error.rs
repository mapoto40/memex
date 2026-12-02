use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use memex_core::{Error, ErrorKind};
use serde_json::json;

/// Error returned by every JSON endpoint:
/// `{"error": {"kind": "...", "code": "error-…", "message": "…"}}`.
#[derive(Debug)]
pub struct ApiError(pub Error);

pub type ApiResult<T> = Result<T, ApiError>;

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        ApiError(e)
    }
}

pub fn status_of(kind: ErrorKind) -> StatusCode {
    match kind {
        ErrorKind::NotFound => StatusCode::NOT_FOUND,
        ErrorKind::Forbidden => StatusCode::FORBIDDEN,
        ErrorKind::Unauthorized => StatusCode::UNAUTHORIZED,
        ErrorKind::Conflict => StatusCode::CONFLICT,
        ErrorKind::Invalid => StatusCode::BAD_REQUEST,
        ErrorKind::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        ErrorKind::RateLimited => StatusCode::TOO_MANY_REQUESTS,
        ErrorKind::Internal => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = status_of(self.0.kind);
        let message = if self.0.kind == ErrorKind::Internal {
            // Details stay in the logs.
            tracing::error!("internal error: {}", self.0.message);
            "internal server error".to_string()
        } else {
            self.0.message.clone()
        };
        (status, Json(json!({ "error": { "kind": self.0.kind, "code": self.0.code, "message": message } })))
            .into_response()
    }
}

pub fn rate_limited() -> ApiError {
    ApiError(Error::new(ErrorKind::RateLimited, "error-rate-limited", "too many attempts, try again later"))
}

pub fn invalid(message: &str) -> ApiError {
    ApiError(Error::invalid("error-invalid", message))
}
