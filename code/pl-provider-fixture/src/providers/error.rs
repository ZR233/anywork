use axum::{
    Json,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use pl_model_gemini_schema::error::{
    ErrorEnvelope as GoogleEnvelope, GoogleCode, GoogleDetail, GoogleError, QuotaViolation,
};
use pl_model_openai_schema::error::{
    ErrorEnvelope, ErrorFields, MiniMaxBaseResponse, StringOrNumber,
};
use serde_json::{Value, json};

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
            google_error(status.as_u16(), code, self.message().into(), Vec::new())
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
        Dialect::DeepSeek => (402, failure(Some("insufficient_balance"), None, message)),
        Dialect::Glm => (429, failure(None, Some(1113), message)),
        Dialect::MiMo => (421, failure(None, None, message)),
        Dialect::MiniMax => (
            200,
            json!({"base_resp":MiniMaxBaseResponse { status_code: 1008, status_msg: Some(message) }}),
        ),
        Dialect::Xai => (429, failure(Some("permission_error"), None, message)),
        Dialect::Gemini | Dialect::VertexAi => (
            429,
            google_error(
                429,
                "RESOURCE_EXHAUSTED",
                message,
                vec![GoogleDetail::QuotaFailure {
                    violations: vec![QuotaViolation {
                        quota_id: Some("GenerateRequestsPerDayPerProjectPerModel".into()),
                        quota_metric: None,
                    }],
                }],
            ),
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

fn failure(kind: Option<&str>, code: Option<i64>, message: String) -> serde_json::Value {
    json!(ErrorEnvelope {
        error: ErrorFields {
            error_type: kind.map(str::to_owned),
            code: code.map(|value| StringOrNumber::Number(value.into())),
            message: Some(message),
            ..Default::default()
        }
    })
}

fn google_error(code: u16, status: &str, message: String, details: Vec<GoogleDetail>) -> Value {
    serde_json::to_value(GoogleEnvelope {
        error: GoogleError {
            code: Some(GoogleCode::Number(code.into())),
            status: Some(status.into()),
            message: Some(message),
            details: details
                .into_iter()
                .map(|detail| {
                    serde_json::to_value(detail).expect("fixture Google RPC detail serializes")
                })
                .collect(),
        },
    })
    .expect("fixture Google RPC error serializes")
}
