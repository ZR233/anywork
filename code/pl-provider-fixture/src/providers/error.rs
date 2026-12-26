use axum::{
    Json,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde_json::json;

use super::{Dialect, TOKEN};

#[derive(Debug, Clone, Copy)]
pub(super) enum Rejection {
    UnknownRoute,
    UnknownModel,
    InvalidRequest,
    Authentication,
}

impl Rejection {
    pub(super) fn status(self) -> StatusCode {
        match self {
            Self::UnknownRoute | Self::UnknownModel => StatusCode::NOT_FOUND,
            Self::InvalidRequest => StatusCode::BAD_REQUEST,
            Self::Authentication => StatusCode::UNAUTHORIZED,
        }
    }

    pub(super) fn message(self) -> &'static str {
        match self {
            Self::UnknownRoute => "Provider fixture route was not registered",
            Self::UnknownModel => "Model does not support the requested fixture operation",
            Self::InvalidRequest => "Request did not match the provider fixture wire contract",
            Self::Authentication => "Invalid fixture credential",
        }
    }

    pub(super) fn response(self, dialect: Option<Dialect>) -> Response {
        let status = self.status();
        let body = if dialect.is_some_and(Dialect::is_google) {
            let code = match self {
                Self::UnknownRoute | Self::UnknownModel => "NOT_FOUND",
                Self::InvalidRequest => "INVALID_ARGUMENT",
                Self::Authentication => "UNAUTHENTICATED",
            };
            json!({"error": {"code": status.as_u16(), "status": code, "message": self.message()}})
        } else {
            let code = match self {
                Self::UnknownRoute | Self::UnknownModel => "model_not_found",
                Self::InvalidRequest => "invalid_request_error",
                Self::Authentication => "invalid_api_key",
            };
            crate::protocol::error_body(code, self.message())
        };
        (status, Json(body)).into_response()
    }
}

/// Deliberately echoes a public fixture credential to exercise client-side redaction.
pub(super) fn provider(dialect: Dialect) -> Response {
    let message = format!("Fixture provider rejected credential {TOKEN}");
    let (status, body) = match dialect {
        Dialect::OpenAi => (
            429,
            crate::protocol::error_body("insufficient_quota", &message),
        ),
        Dialect::OpenAiCompatible => (
            401,
            crate::protocol::error_body("invalid_api_key", &message),
        ),
        Dialect::DeepSeek => (
            402,
            json!({"error":{"type":"insufficient_balance","message":message}}),
        ),
        Dialect::Glm => (429, json!({"error":{"code":1113,"message":message}})),
        Dialect::MiMo => (421, json!({"error":{"message":message}})),
        Dialect::MiniMax => (
            200,
            json!({"base_resp":{"status_code":1008,"status_msg":message}}),
        ),
        Dialect::Xai => (
            429,
            json!({"error":{"type":"permission_error","message":message}}),
        ),
        Dialect::Gemini | Dialect::VertexAi => (
            429,
            json!({"error":{
                "code":429, "status":"RESOURCE_EXHAUSTED", "message":message,
                "details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure",
                    "violations":[{"quotaId":"GenerateRequestsPerDayPerProjectPerModel"}]}]
            }}),
        ),
    };
    (
        StatusCode::from_u16(status).expect("valid fixture status"),
        [(
            header::HeaderName::from_static("x-request-id"),
            "fixture-provider-request",
        )],
        Json(body),
    )
        .into_response()
}
