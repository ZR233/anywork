use axum::{
    Json,
    response::{IntoResponse, Response},
};
use serde::Serialize;

use super::{Model, Operation, Provider, Rejection};

pub(super) fn serve(provider: &Provider, query: Option<&str>) -> Result<Response, Rejection> {
    if provider.dialect.is_google() {
        return gemini(provider, query);
    }
    if query.is_some() {
        return Err(Rejection::InvalidRequest);
    }
    let data = provider
        .models
        .iter()
        .map(|model| OpenAiModel {
            id: &model.id,
            object: "model",
            owned_by: &provider.id,
        })
        .collect();
    Ok(Json(OpenAiCatalog {
        object: "list",
        data,
    })
    .into_response())
}

#[derive(Serialize)]
struct OpenAiCatalog<'a> {
    object: &'static str,
    data: Vec<OpenAiModel<'a>>,
}

#[derive(Serialize)]
struct OpenAiModel<'a> {
    id: &'a str,
    object: &'static str,
    owned_by: &'a str,
}

fn gemini(provider: &Provider, query: Option<&str>) -> Result<Response, Rejection> {
    // Use a second page whenever the configured inventory has at least two models.
    let (models, next_page_token) = match query {
        Some("pageSize=1000") if provider.models.len() > 1 => {
            (&provider.models[..1], Some("fixture-next"))
        }
        Some("pageSize=1000") => (provider.models.as_slice(), None),
        Some("pageSize=1000&pageToken=fixture-next") if provider.models.len() > 1 => {
            (&provider.models[1..], None)
        }
        _ => return Err(Rejection::InvalidRequest),
    };
    let models = models.iter().map(GeminiModel::from).collect();
    Ok(Json(GeminiCatalog {
        models,
        next_page_token,
    })
    .into_response())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GeminiCatalog<'a> {
    models: Vec<GeminiModel<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_page_token: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GeminiModel<'a> {
    name: String,
    display_name: &'a str,
    supported_generation_methods: &'static [&'static str],
    #[serde(skip_serializing_if = "Option::is_none")]
    input_token_limit: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_token_limit: Option<u64>,
    thinking: bool,
}

impl<'a> From<&'a Model> for GeminiModel<'a> {
    fn from(model: &'a Model) -> Self {
        Self {
            name: format!("models/{}", model.id),
            display_name: &model.display_name,
            supported_generation_methods: if model.operations.contains(&Operation::Gemini) {
                &["streamGenerateContent"]
            } else {
                &[]
            },
            input_token_limit: model.context_window,
            output_token_limit: model.max_output_tokens,
            thinking: model.reasoning,
        }
    }
}
