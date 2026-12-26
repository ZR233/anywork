use crate::{
    AppState, FixtureOptions, agent_definitions, delegation, files, handle, model_catalog,
    provider_usage, timeline_concept, unexpected_route, wait_events, web_search, websocket_route,
};
use axum::routing::{get, post};
use axum::{
    Json, Router,
    extract::{Request, State},
    response::{IntoResponse, Response},
};

pub(super) fn routes(options: &FixtureOptions) -> Router<AppState> {
    let responses_route = if options.agent_definitions.is_some() {
        post(agent_definitions::responses)
    } else if options.delegation.is_some() {
        post(delegation::responses)
    } else if options.web_search.is_some() {
        post(web_search::responses)
    } else if options.wait_events {
        post(wait_events::responses)
    } else {
        post(handle)
    };
    let app = Router::new()
        .route(
            "/__timeline_concept/{stage}",
            get(timeline_concept::reached).post(timeline_concept::release),
        )
        .route(
            "/v1/responses",
            responses_route
                .get(websocket_route)
                .fallback(unexpected_route),
        )
        .route(
            "/v1/chat/completions",
            post(handle).fallback(unexpected_route),
        )
        .route(
            "/v1/models/{action}",
            post(handle).fallback(unexpected_route),
        )
        .route("/v1/files", post(files).fallback(unexpected_route))
        .route(
            "/v1/alpha/search",
            post(web_search::openai_search).fallback(unexpected_route),
        )
        .route(
            "/alpha/search",
            post(web_search::openai_search).fallback(unexpected_route),
        )
        .route(
            "/v1/tools/search",
            post(web_search::deepseek_search).fallback(unexpected_route),
        )
        .route(
            "/tools/search",
            post(web_search::deepseek_search).fallback(unexpected_route),
        )
        .route(
            "/v1/tools/fetch",
            post(web_search::deepseek_fetch).fallback(unexpected_route),
        )
        .route(
            "/tools/fetch",
            post(web_search::deepseek_fetch).fallback(unexpected_route),
        )
        .route(
            "/mcp",
            post(web_search::mcp_post)
                .get(web_search::mcp_get)
                .fallback(unexpected_route),
        );
    let app = discovery(app, options.provider_usage);
    let app = if options.model_catalog.is_some() {
        catalog(app, options)
    } else {
        app
    };
    let app = if options.delegation.is_some() {
        delegation::routes(app)
    } else {
        app
    };
    app.fallback(unexpected_route)
}

fn discovery(app: Router<AppState>, usage: bool) -> Router<AppState> {
    if usage {
        app.route(
            "/user/balance",
            get(provider_usage::deepseek_balance_get).fallback(unexpected_route),
        )
        .route(
            "/api/monitor/usage/quota/limit",
            get(provider_usage::zhipu_quota_get).fallback(unexpected_route),
        )
        .route(
            "/v1/models",
            get(provider_usage::models_get).fallback(unexpected_route),
        )
        .route(
            provider_usage::MCP_PATH,
            post(provider_usage::mcp_post)
                .get(provider_usage::mcp_get)
                .fallback(unexpected_route),
        )
        .route(
            provider_usage::STATE_PATH,
            get(provider_usage::live_state).fallback(unexpected_route),
        )
        .route(
            provider_usage::RELEASE_PATH,
            post(provider_usage::release).fallback(unexpected_route),
        )
        .route(
            provider_usage::CONTROL_PATH,
            post(provider_usage::control).fallback(unexpected_route),
        )
    } else {
        app.route("/v1/models", get(models).fallback(unexpected_route))
    }
}

async fn models(State(state): State<AppState>, request: Request) -> Response {
    // Background discovery stays independent unless a script owns the route.
    // Extensions may register the first catalog exchange after startup.
    let scripted = state
        .script
        .lock()
        .expect("fixture state poisoned")
        .steps
        .iter()
        .any(|step| step.protocol == crate::Protocol::Models);
    if scripted {
        handle(State(state), request).await
    } else {
        Json(serde_json::json!({"data": []})).into_response()
    }
}

fn catalog(app: Router<AppState>, options: &FixtureOptions) -> Router<AppState> {
    app.route(
        model_catalog::CONTROL_PATH,
        post(model_catalog::control).fallback(unexpected_route),
    )
    .route(
        model_catalog::OPENAI_PATH,
        get(model_catalog::openai_models).fallback(unexpected_route),
    )
    .route(
        model_catalog::OPENAI_SECOND_PATH,
        get(model_catalog::openai_second_models).fallback(unexpected_route),
    )
    .route(
        model_catalog::DEEPSEEK_PATH,
        get(model_catalog::deepseek_models).fallback(unexpected_route),
    )
    .route(
        model_catalog::MIMO_PATH,
        get(model_catalog::mimo_models).fallback(unexpected_route),
    )
    .route(
        "/v1/openai/responses",
        (if options.agent_definitions.is_some() {
            post(agent_definitions::responses)
        } else {
            post(handle)
        })
        .get(websocket_route)
        .fallback(unexpected_route),
    )
    .route(
        "/v1/openai/chat/completions",
        post(handle).fallback(unexpected_route),
    )
    .route(
        "/v1/openai-second/responses",
        post(handle).get(websocket_route).fallback(unexpected_route),
    )
    .route(
        "/v1/openai-second/chat/completions",
        post(handle).fallback(unexpected_route),
    )
    .route(
        "/v1/deepseek/responses",
        post(handle).fallback(unexpected_route),
    )
    .route(
        "/v1/deepseek/chat/completions",
        post(handle).fallback(unexpected_route),
    )
    .route(
        "/v1/mimo/responses",
        post(handle).fallback(unexpected_route),
    )
    .route(
        "/v1/mimo/chat/completions",
        post(handle).fallback(unexpected_route),
    )
}
