use serde::{Deserialize, Serialize};

use crate::{MODEL_COLLECTION, VERTEX_PUBLISHER};

pub const GENERATE_CONTENT: &str = "generateContent";
pub const PAGE_SIZE: &str = "pageSize";
pub const PAGE_TOKEN: &str = "pageToken";

/// Rows may be parsed as raw objects when retaining provider-native fields.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<R = Model, E = serde_json::Value> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<R>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub publisher_models: Option<Vec<R>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_page_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<E>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<E>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Model {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_token_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_token_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported_generation_methods: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking: Option<bool>,
}

pub fn model_name(id: &str) -> String {
    format!("{MODEL_COLLECTION}/{id}")
}

pub fn model_id(name: &str) -> &str {
    let name = name.trim();
    name.strip_prefix(VERTEX_PUBLISHER)
        .and_then(|rest| rest.strip_prefix('/'))
        .and_then(strip_model_collection)
        .or_else(|| strip_model_collection(name))
        .unwrap_or(name)
}

fn strip_model_collection(resource: &str) -> Option<&str> {
    resource
        .strip_prefix(MODEL_COLLECTION)
        .and_then(|rest| rest.strip_prefix('/'))
}
