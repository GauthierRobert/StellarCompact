//! API errors rendered as RFC 9457 `application/problem+json`.
//!
//! Handlers return `Result<T, ApiError>`. Request-shape failures (malformed JSON body, bad
//! query string, bad path parameter) are mapped through the extractors in [`crate::extract`],
//! so *every* error leaving the API has the same shape:
//!
//! ```json
//! { "type": "about:blank", "title": "Not Found", "status": 404, "detail": "…", "instance": "…" }
//! ```

use std::fmt;

use axum::{
    extract::rejection::{JsonRejection, PathRejection, QueryRejection},
    response::{IntoResponse, Response},
};
use http::{HeaderValue, StatusCode, header};
use serde::Serialize;

/// Media type of every error body.
pub const PROBLEM_JSON: &str = "application/problem+json";

/// The opaque cause of an internal error. Logged, never sent to the client.
pub type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// Every error an API handler can produce.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// 404
    #[error("not found: {0}")]
    NotFound(String),
    /// 400
    #[error("bad request: {0}")]
    BadRequest(String),
    /// 401 (missing, malformed, expired or forged credentials)
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    /// 403 (authenticated, but not allowed)
    #[error("forbidden: {0}")]
    Forbidden(String),
    /// 409
    #[error("conflict: {0}")]
    Conflict(String),
    /// 413
    #[error("payload too large: {0}")]
    PayloadTooLarge(String),
    /// 429 (a rate or capacity limit of the caller was hit)
    #[error("too many requests: {0}")]
    TooManyRequests(String),
    /// 405
    #[error("method not allowed")]
    MethodNotAllowed,
    /// 408 (the handler exceeded `server.request_timeout`)
    #[error("request timed out")]
    Timeout,
    /// 503 (dependency down, draining, capacity exhausted)
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// 500 — the cause is logged and never leaves the process.
    #[error("internal error")]
    Internal(#[source] BoxError),
}

impl ApiError {
    /// 404 with a detail message.
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::NotFound(detail.into())
    }

    /// 400 with a detail message.
    pub fn bad_request(detail: impl Into<String>) -> Self {
        Self::BadRequest(detail.into())
    }

    /// 401 with a detail message.
    pub fn unauthorized(detail: impl Into<String>) -> Self {
        Self::Unauthorized(detail.into())
    }

    /// 403 with a detail message.
    pub fn forbidden(detail: impl Into<String>) -> Self {
        Self::Forbidden(detail.into())
    }

    /// 409 with a detail message.
    pub fn conflict(detail: impl Into<String>) -> Self {
        Self::Conflict(detail.into())
    }

    /// 429 with a detail message.
    pub fn too_many_requests(detail: impl Into<String>) -> Self {
        Self::TooManyRequests(detail.into())
    }

    /// 503 with a detail message.
    pub fn unavailable(detail: impl Into<String>) -> Self {
        Self::Unavailable(detail.into())
    }

    /// 500 wrapping any error; the cause is logged when the response is built.
    pub fn internal(cause: impl Into<BoxError>) -> Self {
        Self::Internal(cause.into())
    }

    /// The HTTP status of this error.
    #[must_use]
    pub fn status(&self) -> StatusCode {
        match self {
            Self::NotFound(_) => StatusCode::NOT_FOUND,
            Self::BadRequest(_) => StatusCode::BAD_REQUEST,
            Self::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            Self::Forbidden(_) => StatusCode::FORBIDDEN,
            Self::Conflict(_) => StatusCode::CONFLICT,
            Self::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::TooManyRequests(_) => StatusCode::TOO_MANY_REQUESTS,
            Self::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            Self::Timeout => StatusCode::REQUEST_TIMEOUT,
            Self::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The client-visible detail. Internal errors are deliberately generic.
    fn detail(&self) -> String {
        match self {
            Self::NotFound(d)
            | Self::BadRequest(d)
            | Self::Unauthorized(d)
            | Self::Forbidden(d)
            | Self::Conflict(d)
            | Self::PayloadTooLarge(d)
            | Self::TooManyRequests(d)
            | Self::Unavailable(d) => d.clone(),
            Self::MethodNotAllowed => "the method is not allowed for this resource".to_owned(),
            Self::Timeout => "the server timed out processing the request".to_owned(),
            Self::Internal(_) => "an internal error occurred".to_owned(),
        }
    }

    /// The problem document for this error.
    #[must_use]
    pub fn problem(&self) -> Problem {
        let status = self.status();
        Problem {
            type_uri: "about:blank",
            title: status.canonical_reason().unwrap_or("Error"),
            status: status.as_u16(),
            detail: self.detail(),
            instance: None,
        }
    }
}

/// An RFC 9457 problem document.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Problem {
    /// Problem type URI (`about:blank`: the title is the HTTP reason phrase).
    #[serde(rename = "type")]
    pub type_uri: &'static str,
    /// Short, stable summary.
    pub title: &'static str,
    /// HTTP status code.
    pub status: u16,
    /// Human-readable explanation for this occurrence.
    pub detail: String,
    /// The request path this occurrence concerns, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
}

impl Problem {
    /// Sets `instance`.
    #[must_use]
    pub fn with_instance(mut self, instance: impl Into<String>) -> Self {
        self.instance = Some(instance.into());
        self
    }
}

/// Marker stored in response extensions so the outer middleware can stamp `instance`
/// without re-parsing the body.
#[derive(Debug, Clone)]
pub(crate) struct ProblemMarker(pub(crate) Problem);

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        // Serialising this plain struct cannot fail; fall back to a fixed body regardless.
        let body = serde_json::to_vec(&self).unwrap_or_else(|_| {
            br#"{"type":"about:blank","title":"Internal Server Error","status":500,"detail":"an internal error occurred"}"#.to_vec()
        });
        let mut response = (status, body).into_response();
        response
            .headers_mut()
            .insert(header::CONTENT_TYPE, HeaderValue::from_static(PROBLEM_JSON));
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        if status == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response.extensions_mut().insert(ProblemMarker(self));
        response
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if let Self::Internal(cause) = &self {
            tracing::error!(error = %DisplayChain(cause.as_ref()), "internal error");
        }
        self.problem().into_response()
    }
}

/// Formats an error with its `source()` chain for logs.
struct DisplayChain<'a>(&'a (dyn std::error::Error + 'static));

impl fmt::Display for DisplayChain<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)?;
        let mut source = self.0.source();
        while let Some(cause) = source {
            write!(f, ": {cause}")?;
            source = cause.source();
        }
        Ok(())
    }
}

fn rejection(status: StatusCode, what: &str, text: String) -> ApiError {
    if status == StatusCode::PAYLOAD_TOO_LARGE {
        ApiError::PayloadTooLarge("the request body exceeds the configured limit".to_owned())
    } else if status.is_server_error() {
        ApiError::internal(text)
    } else {
        // 400/415/422 from axum all describe a malformed request; the contract is a plain 400.
        ApiError::BadRequest(format!("invalid {what}: {text}"))
    }
}

impl From<JsonRejection> for ApiError {
    fn from(r: JsonRejection) -> Self {
        rejection(r.status(), "JSON body", r.body_text())
    }
}

impl From<QueryRejection> for ApiError {
    fn from(r: QueryRejection) -> Self {
        rejection(r.status(), "query string", r.body_text())
    }
}

impl From<PathRejection> for ApiError {
    fn from(r: PathRejection) -> Self {
        rejection(r.status(), "path parameter", r.body_text())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_and_titles() {
        let cases = [
            (ApiError::not_found("x"), 404, "Not Found"),
            (ApiError::bad_request("x"), 400, "Bad Request"),
            (ApiError::unauthorized("x"), 401, "Unauthorized"),
            (ApiError::forbidden("x"), 403, "Forbidden"),
            (ApiError::conflict("x"), 409, "Conflict"),
            (
                ApiError::PayloadTooLarge("x".into()),
                413,
                "Payload Too Large",
            ),
            (ApiError::unavailable("x"), 503, "Service Unavailable"),
            (ApiError::internal("boom"), 500, "Internal Server Error"),
        ];
        for (error, status, title) in cases {
            let p = error.problem();
            assert_eq!(
                (p.status, p.title, p.type_uri),
                (status, title, "about:blank")
            );
        }
    }

    #[test]
    fn internal_cause_never_leaks() {
        let error = ApiError::internal("db password is hunter2");
        let problem = error.problem();
        assert!(!problem.detail.contains("hunter2"));
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()[header::CONTENT_TYPE], PROBLEM_JSON);
    }

    #[test]
    fn problem_json_shape() {
        let json = serde_json::to_value(ApiError::not_found("no such game").problem()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"type":"about:blank","title":"Not Found","status":404,"detail":"no such game"})
        );
        let json = serde_json::to_value(
            ApiError::not_found("x")
                .problem()
                .with_instance("/api/games/1"),
        )
        .unwrap();
        assert_eq!(json["instance"], "/api/games/1");
    }

    #[test]
    fn unauthorized_carries_a_bearer_challenge() {
        let response = ApiError::unauthorized("no token").into_response();
        assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
    }
}
