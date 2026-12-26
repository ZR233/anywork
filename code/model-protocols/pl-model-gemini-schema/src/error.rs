use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

#[derive(Debug, Deserialize, Serialize)]
pub struct ErrorEnvelope {
    pub error: GoogleError,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct GoogleError {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<GoogleCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<Value>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum GoogleCode {
    Number(Number),
    Text(String),
}

impl From<GoogleCode> for String {
    fn from(code: GoogleCode) -> Self {
        match code {
            GoogleCode::Number(code) => code.to_string(),
            GoogleCode::Text(code) => code,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "@type")]
pub enum GoogleDetail {
    #[serde(
        rename = "type.googleapis.com/google.rpc.RetryInfo",
        rename_all = "camelCase"
    )]
    RetryInfo { retry_delay: String },
    #[serde(rename = "type.googleapis.com/google.rpc.QuotaFailure")]
    QuotaFailure { violations: Vec<QuotaViolation> },
    #[serde(rename = "type.googleapis.com/google.rpc.ErrorInfo")]
    ErrorInfo { reason: String },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaViolation {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota_metric: Option<String>,
}
