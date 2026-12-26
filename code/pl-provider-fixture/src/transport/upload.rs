use super::http::{Violation, reject, respond};
use crate::AppState;
use anyhow::Result;
use axum::extract::multipart::MultipartRejection;
use axum::extract::{Multipart, State};
use axum::response::Response;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub(crate) async fn files(
    State(state): State<AppState>,
    multipart: Result<Multipart, MultipartRejection>,
) -> Response {
    let body = match multipart {
        Ok(fields) => read_fields(fields).await,
        Err(_) => None,
    };
    match body {
        Some(body) => respond(&state, "POST", "/v1/files", &body),
        None => reject(&state, "POST", "/v1/files", Violation::Multipart),
    }
}

pub(crate) async fn read_fields(mut multipart: Multipart) -> Option<Value> {
    let mut fields = serde_json::Map::new();
    while let Some(field) = multipart.next_field().await.ok()? {
        let name = field.name()?.to_owned();
        if fields.contains_key(&name) {
            return None;
        }
        let value = if name == "file" {
            file_evidence(field, fields.contains_key("purpose")).await?
        } else {
            Value::String(field.text().await.ok()?)
        };
        fields.insert(name, value);
    }
    Some(Value::Object(fields))
}

async fn file_evidence(
    field: axum::extract::multipart::Field<'_>,
    purpose_precedes_file: bool,
) -> Option<Value> {
    #[derive(Serialize)]
    struct Upload {
        filename: String,
        mime_type: String,
        sha256: String,
        purpose_precedes_file: bool,
    }
    let upload = Upload {
        filename: field.file_name().unwrap_or_default().to_owned(),
        mime_type: field.content_type().unwrap_or_default().to_owned(),
        sha256: hex::encode(Sha256::digest(field.bytes().await.ok()?)),
        purpose_precedes_file,
    };
    Some(serde_json::to_value(upload).expect("upload metadata serializes"))
}
