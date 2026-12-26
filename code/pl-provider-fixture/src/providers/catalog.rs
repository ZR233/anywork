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
    use pl_model_gemini_schema::catalog::{PAGE_SIZE, PAGE_TOKEN, Page};

    // Use a second page whenever the configured inventory has at least two models.
    let first = format!("{PAGE_SIZE}=1000");
    let second = format!("{first}&{PAGE_TOKEN}=fixture-next");
    let (models, next_page_token) = match query {
        Some(query) if query == first && provider.models.len() > 1 => {
            (&provider.models[..1], Some("fixture-next".into()))
        }
        Some(query) if query == first => (provider.models.as_slice(), None),
        Some(query) if query == second && provider.models.len() > 1 => {
            (&provider.models[1..], None)
        }
        _ => return Err(Rejection::InvalidRequest),
    };
    let page: Page = Page {
        models: Some(models.iter().map(gemini_model).collect()),
        publisher_models: None,
        next_page_token,
        error: None,
        data: None,
    };
    Ok(Json(page).into_response())
}

fn gemini_model(model: &Model) -> pl_model_gemini_schema::catalog::Model {
    use pl_model_gemini_schema::{
        STREAM_GENERATE_CONTENT,
        catalog::{Model, model_name},
    };

    Model {
        name: Some(model_name(&model.id)),
        display_name: Some(model.display_name.clone()),
        supported_generation_methods: Some(if model.operations.contains(&Operation::Gemini) {
            vec![STREAM_GENERATE_CONTENT.into()]
        } else {
            Vec::new()
        }),
        input_token_limit: model.context_window,
        output_token_limit: model.max_output_tokens,
        thinking: Some(model.reasoning),
        ..Model::default()
    }
}
