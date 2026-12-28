//! Error payloads only. Consumers decide status precedence, retry and redaction.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum StringOrNumber {
    Text(String),
    Number(serde_json::Number),
}

impl From<StringOrNumber> for String {
    fn from(value: StringOrNumber) -> Self {
        match value {
            StringOrNumber::Text(text) => text,
            StringOrNumber::Number(number) => number.to_string(),
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
pub struct ErrorFields {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<StringOrNumber>,
    #[serde(rename = "type")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub param: Option<StringOrNumber>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_code: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<StringOrNumber>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_in_seconds: Option<Value>,
}

#[derive(Serialize, Deserialize)]
pub struct ErrorEnvelope {
    pub error: ErrorFields,
}

#[derive(Serialize, Deserialize)]
pub struct MiniMaxBaseResponse {
    pub status_code: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_msg: Option<String>,
}
