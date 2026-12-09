//! Error types and conversions for the HTTP layer.
//!
//! AppError is defined in yakassist-core, so we cannot implement foreign traits
//! (IntoResponse, From) directly on it here due to the orphan rule. Instead we
//! wrap it in a local newtype, ApiError, which Axum handlers return.

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;
use yakassist_core::{AppError, ErrorCode};

/// Local error wrapper used by Axum handlers.
#[derive(Debug)]
pub struct ApiError(pub AppError);

impl ApiError {
    /// Build an ApiError from an ErrorCode and message.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self(AppError::new(code, message))
    }
}

impl From<AppError> for ApiError {
    fn from(err: AppError) -> Self {
        Self(err)
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(err: sqlx::Error) -> Self {
        Self(AppError::from(err))
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(err: serde_json::Error) -> Self {
        Self(AppError::new(
            ErrorCode::ValidationError,
            format!("JSON error: {err}"),
        ))
    }
}

impl From<std::io::Error> for ApiError {
    fn from(err: std::io::Error) -> Self {
        Self(AppError::new(
            ErrorCode::Internal,
            format!("IO error: {err}"),
        ))
    }
}

impl From<reqwest::Error> for ApiError {
    fn from(err: reqwest::Error) -> Self {
        Self(AppError::new(
            ErrorCode::Internal,
            format!("HTTP client error: {err}"),
        ))
    }
}

impl From<std::net::AddrParseError> for ApiError {
    fn from(err: std::net::AddrParseError) -> Self {
        Self(AppError::new(
            ErrorCode::Internal,
            format!("Invalid address: {err}"),
        ))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let error = self.0;
        let status = match error.code {
            ErrorCode::Unauthorized => StatusCode::UNAUTHORIZED,
            ErrorCode::NotFound => StatusCode::NOT_FOUND,
            ErrorCode::ValidationError => StatusCode::BAD_REQUEST,
            ErrorCode::Conflict => StatusCode::CONFLICT,
            ErrorCode::ConfirmationRequired => StatusCode::BAD_REQUEST,
            ErrorCode::CurrencyMismatch => StatusCode::BAD_REQUEST,
            ErrorCode::AiUncertain => StatusCode::BAD_REQUEST,
            ErrorCode::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            ErrorCode::PermissionDenied => StatusCode::FORBIDDEN,
            ErrorCode::Internal => StatusCode::INTERNAL_SERVER_ERROR,
        };

        let body = json!({
            "success": false,
            "error": {
                "code": error.code,
                "message": error.message,
                "message_dari": error.message_dari,
                "source": error.source,
            }
        });

        (status, Json(body)).into_response()
    }
}
