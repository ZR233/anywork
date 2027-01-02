//! Stateless loopback counterparts for registered provider deployments.
//!
//! Supply the deployment inventory from the application's registry. The peer
//! validates shared wire data independently and records sanitized request evidence.

mod catalog;
mod error;
mod gemini;
mod openai;
mod request;
mod services;
#[cfg(test)]
mod speech_tests;

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
};

use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{
        Path, Request, State, WebSocketUpgrade, rejection::PathRejection,
        ws::rejection::WebSocketUpgradeRejection,
    },
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use self::error::Rejection;
use crate::provider_usage::fast_deepseek_balance;

pub const TOKEN: &str = "fixture-provider-token";
pub const ANSWER: &str = "The local provider fixture is ready.";
pub const TOOL_NAME: &str = "fixture_lookup";
pub const TOOL_CALL_ID: &str = "fixture-tool-call";
pub const TOOL_RESULT: &str = "fixture tool result";
pub const SPEECH_FIXTURE_PROVIDER_ID: &str = "speech-fixture";

/// Dedicated local DeepSeek endpoint for GUI speech acceptance.
pub fn speech_fixture_provider() -> Provider {
    let mut provider = Provider::new(
        SPEECH_FIXTURE_PROVIDER_ID,
        Dialect::DeepSeek,
        vec![Model::new(
            "speech-fixture-model",
            vec![Operation::ChatCompletions],
        )],
    );
    provider.services.speech = true;
    provider
}

/// Wire differences belong to the provider, independently of its account or model names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    OpenAi,
    OpenAiCompatible,
    DeepSeek,
    Glm,
    MiMo,
    MiniMax,
    Xai,
    Gemini,
    VertexAi,
}

/// An inference, media, or account operation handled by the fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    ChatCompletions,
    ResponsesHttp,
    ResponsesWebSocket,
    Compaction,
    Gemini,
    Images,
    Models,
    Upload,
    Search,
    Fetch,
    Balance,
    SubscriptionUsage,
    SpeechAsr,
    SpeechTts,
}

/// Model identity, endpoint alias and operations copied from the host's metadata.
#[derive(Debug, Clone)]
pub struct Model {
    pub id: String,
    pub api_model: Option<String>,
    pub operations: Vec<Operation>,
    pub display_name: String,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub reasoning: bool,
}

impl Model {
    pub fn new(id: impl Into<String>, operations: Vec<Operation>) -> Self {
        let id = id.into();
        Self {
            display_name: id.clone(),
            id,
            api_model: None,
            operations,
            context_window: None,
            max_output_tokens: None,
            reasoning: false,
        }
    }

    fn wire_name(&self) -> &str {
        self.api_model.as_deref().unwrap_or(&self.id)
    }
}

/// The outcome returned after a request has passed protocol validation.
#[derive(Debug, Clone, Copy, Default)]
pub enum Behavior {
    #[default]
    Text,
    ToolRoundTrip,
    ProviderError,
}

/// One loopback endpoint, generally corresponding to an account template.
#[derive(Debug, Clone)]
pub struct Provider {
    pub id: String,
    pub dialect: Dialect,
    pub discovery: bool,
    pub models: Vec<Model>,
    pub behavior: Behavior,
    pub services: Services,
}

/// Standalone routes enabled by the host's deployment capabilities.
#[derive(Debug, Clone, Copy, Default)]
pub struct Services {
    pub upload: bool,
    pub standalone_search: bool,
    pub speech: bool,
    pub remote_compaction: bool,
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usage {
    Balance,
    Subscription,
}

impl Services {
    fn validate(self, dialect: Dialect) -> Result<()> {
        ensure!(
            (!self.upload || matches!(dialect, Dialect::DeepSeek | Dialect::MiniMax))
                && (!self.standalone_search
                    || matches!(dialect, Dialect::OpenAi | Dialect::DeepSeek))
                && (!self.speech || dialect == Dialect::DeepSeek)
                && (!self.remote_compaction || dialect == Dialect::OpenAi)
                && (self.usage.is_none() || dialect == Dialect::MiniMax),
            "standalone service does not belong to {dialect:?}"
        );
        Ok(())
    }
}

impl Provider {
    pub fn new(id: impl Into<String>, dialect: Dialect, models: Vec<Model>) -> Self {
        Self {
            id: id.into(),
            dialect,
            discovery: dialect != Dialect::VertexAi,
            models,
            behavior: Behavior::default(),
            services: Services::default(),
        }
    }

    fn prefix(&self) -> &'static str {
        match self.dialect {
            Dialect::Gemini => "v1beta",
            Dialect::VertexAi => "v1/publishers/google",
            _ => "v1",
        }
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.is_empty()
                && self
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'),
            "provider IDs must be nonempty URL segments"
        );
        self.services.validate(self.dialect)?;
        let mut ids = std::collections::BTreeSet::new();
        let mut bindings = Vec::new();
        for model in &self.models {
            ensure!(
                !model.id.trim().is_empty() && ids.insert(&model.id),
                "invalid or duplicate model ID for provider {}",
                self.id
            );
            ensure!(
                !model.wire_name().trim().is_empty() && !model.operations.is_empty(),
                "model {} must declare a wire name and operations",
                model.id
            );
            for &operation in &model.operations {
                ensure!(
                    matches!(
                        operation,
                        Operation::ChatCompletions
                            | Operation::ResponsesHttp
                            | Operation::ResponsesWebSocket
                            | Operation::Gemini
                            | Operation::Images
                    ) && (operation == Operation::Gemini) == self.dialect.is_google()
                        && (self.dialect != Dialect::MiniMax
                            || operation == Operation::ChatCompletions)
                        && (operation != Operation::Images || self.dialect == Dialect::OpenAi),
                    "invalid {operation:?} operation for provider {}",
                    self.id
                );
                ensure!(
                    !bindings.contains(&(model.wire_name(), operation)),
                    "duplicate {operation:?} binding for model {}",
                    model.wire_name()
                );
                bindings.push((model.wire_name(), operation));
            }
        }
        Ok(())
    }

    fn model(&self, model: &str, operation: Operation) -> Result<&Model, Rejection> {
        self.models
            .iter()
            .find(|entry| entry.wire_name() == model && entry.operations.contains(&operation))
            .ok_or(Rejection::UnknownModel)
    }
}

impl Dialect {
    fn is_google(self) -> bool {
        matches!(self, Self::Gemini | Self::VertexAi)
    }
}

/// Sanitized evidence. No request headers, raw URLs, body, or provider error text is retained.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub dropped: u64,
    pub requests: VecDeque<RequestRecord>,
}

impl Report {
    /// Reject incomplete evidence and unexpected protocol violations.
    pub fn verify(&self) -> Result<()> {
        ensure!(
            self.dropped == 0,
            "provider fixture discarded {} request records",
            self.dropped
        );
        if let Some(request) = self.requests.iter().find(|record| record.rejected) {
            anyhow::bail!("provider fixture rejected a request: {request:?}");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RequestRecord {
    pub provider: Option<String>,
    pub operation: Option<Operation>,
    pub model: Option<String>,
    pub status: u16,
    pub rejected: bool,
}

#[derive(Default)]
struct StateData {
    providers: BTreeMap<String, Provider>,
    report: Mutex<Report>,
}

/// An immutable provider inventory with a bounded request report shared across routers.
#[derive(Clone)]
pub struct ProviderSet {
    data: Arc<StateData>,
}

impl ProviderSet {
    pub fn new(providers: impl IntoIterator<Item = Provider>) -> Result<Self> {
        let mut data = StateData::default();
        for provider in providers {
            provider.validate()?;
            let id = provider.id.clone();
            ensure!(
                data.providers.insert(id.clone(), provider).is_none(),
                "duplicate provider {id}"
            );
        }
        Ok(Self {
            data: Arc::new(data),
        })
    }

    /// Return a deployment's base path, excluding the listening origin.
    pub fn endpoint_path(&self, provider: &str) -> Option<String> {
        let provider = self.data.providers.get(provider)?;
        Some(format!("/providers/{}/{}", provider.id, provider.prefix()))
    }

    /// Mount this inventory on another router. Cancel `stopping` to close upgraded sockets.
    pub fn router(&self, stopping: CancellationToken) -> Router {
        Router::new()
            .route("/providers/{provider}/{*path}", any(handle))
            .with_state((self.clone(), stopping))
    }

    pub fn report(&self) -> Report {
        self.data.report.lock().expect("provider report").clone()
    }

    fn record(
        &self,
        provider: Option<&Provider>,
        operation: Option<Operation>,
        model: Option<&Model>,
        status: StatusCode,
        rejected: bool,
    ) {
        const MAX_REQUESTS: usize = 4096;
        let mut report = self.data.report.lock().expect("provider report");
        if report.requests.len() == MAX_REQUESTS {
            report.requests.pop_front();
            report.dropped = report.dropped.saturating_add(1);
        }
        report.requests.push_back(RequestRecord {
            provider: provider.map(|provider| provider.id.clone()),
            operation,
            model: model.map(|model| model.id.clone()),
            status: status.as_u16(),
            rejected,
        });
    }
}

/// Standalone server for a provider inventory.
pub struct ProviderServer {
    providers: ProviderSet,
    listener: crate::LoopbackServer,
}

impl ProviderServer {
    pub async fn start(providers: ProviderSet, port: Option<u16>) -> Result<Self> {
        let stopping = CancellationToken::new();
        let mut routes = providers.router(stopping.clone());
        // The account page queries the origin, not the versioned provider URL.
        // Only the dedicated GUI speech server owns this unprefixed route.
        if providers.data.providers.len() == 1
            && providers
                .data
                .providers
                .get(SPEECH_FIXTURE_PROVIDER_ID)
                .is_some_and(|provider| provider.services.speech)
        {
            routes = routes.route(
                "/user/balance",
                any(speech_balance).with_state(providers.clone()),
            );
        }
        let unknown = providers.clone();
        let listener = crate::LoopbackServer::bind(
            routes.fallback(move || async move {
                let error = Rejection::UnknownRoute;
                unknown.record(None, None, None, error.status(), true);
                error.response(None)
            }),
            port,
            stopping,
        )
        .await?;
        Ok(Self {
            providers,
            listener,
        })
    }

    pub fn address(&self) -> std::net::SocketAddr {
        self.listener.address()
    }

    pub fn endpoint(&self, provider: &str) -> Option<String> {
        self.providers
            .endpoint_path(provider)
            .map(|path| format!("http://{}{path}", self.address()))
    }

    pub fn report(&self) -> Report {
        self.providers.report()
    }

    pub async fn shutdown(self) -> Result<Report> {
        self.listener.shutdown().await?;
        Ok(self.providers.report())
    }
}

async fn speech_balance(State(set): State<ProviderSet>, request: Request) -> Response {
    let provider = &set.data.providers[SPEECH_FIXTURE_PROVIDER_ID];
    let validation = if request.method() != Method::GET {
        Err(Rejection::UnknownRoute)
    } else if request.uri().query().is_some() {
        Err(Rejection::InvalidRequest)
    } else {
        authenticate(provider.dialect, request.headers())
    };
    let response = match validation {
        Ok(()) => Json(fast_deepseek_balance("88.00", "8.00")).into_response(),
        Err(error) => error.response(Some(provider.dialect)),
    };
    set.record(
        Some(provider),
        Some(Operation::Balance),
        None,
        response.status(),
        validation.is_err(),
    );
    response
}

async fn handle(
    State((set, stopping)): State<(ProviderSet, CancellationToken)>,
    path: Result<Path<(String, String)>, PathRejection>,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
    request: Request,
) -> Response {
    let Ok(Path((id, path))) = path else {
        let error = Rejection::InvalidRequest;
        set.record(None, None, None, error.status(), true);
        return error.response(None);
    };
    let Some(provider) = set.data.providers.get(&id) else {
        let error = Rejection::UnknownRoute;
        set.record(None, None, None, error.status(), true);
        return error.response(None);
    };
    let route = Route::recognize(provider, &path, request.method());
    let operation = route.as_ref().ok().map(Route::operation);
    let mut model = None;
    let mut operation = operation;
    let result = match route {
        Ok(route) => {
            serve(
                &set,
                provider,
                route,
                (upgrade, stopping),
                request,
                &mut model,
                &mut operation,
            )
            .await
        }
        Err(error) => Err(error),
    };
    let rejected = result.is_err();
    let response = result.unwrap_or_else(|error| error.response(Some(provider.dialect)));
    // WebSocket request messages receive an independent record after validation.
    set.record(
        Some(provider),
        operation,
        model,
        response.status(),
        rejected,
    );
    response
}

async fn serve<'a>(
    set: &ProviderSet,
    provider: &'a Provider,
    route: Route<'_>,
    (upgrade, stopping): (
        Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
        CancellationToken,
    ),
    request: Request,
    model: &mut Option<&'a Model>,
    observed_operation: &mut Option<Operation>,
) -> Result<Response, Rejection> {
    authenticate(provider.dialect, request.headers())?;
    let query = request.uri().query();
    if route.operation() == Operation::Models {
        return catalog::serve(provider, query);
    }
    route.validate_query(query)?;
    if let Route::Service(service) = route {
        return services::serve(provider, service, request).await;
    }
    if route.operation() == Operation::ResponsesWebSocket {
        let upgrade = upgrade.map_err(|_| Rejection::InvalidRequest)?;
        if !provider
            .models
            .iter()
            .any(|model| model.operations.contains(&Operation::ResponsesWebSocket))
        {
            return Err(Rejection::UnknownRoute);
        }
        let provider = provider.id.clone();
        let set = set.clone();
        let task = request
            .extensions()
            .get::<tokio_util::task::TaskTracker>()
            .map(tokio_util::task::TaskTracker::token);
        return Ok(upgrade.max_message_size(request::MAX_BODY).on_upgrade(
            move |socket| async move {
                let _task = task;
                tokio::select! {
                    _ = stopping.cancelled() => {}
                    _ = openai::websocket(socket, set, provider) => {}
                }
            },
        ));
    }
    let uri_model = route.model();
    let compaction_header = request
        .headers()
        .get("x-codex-beta-features")
        .and_then(|features| features.to_str().ok())
        .is_some_and(|features| {
            features
                .split(',')
                .any(|feature| feature.trim() == "remote_compaction_v2")
        });
    let body = request::json_body(request).await?;
    let operation = route.operation();
    let request = request::decode(operation, provider.dialect, uri_model, &body)?;
    let selected = provider.model(&request.model, operation)?;
    *model = Some(selected);
    if request.compaction {
        *observed_operation = Some(Operation::Compaction);
        if !provider.services.remote_compaction || !compaction_header || !request.stream {
            return Err(Rejection::InvalidRequest);
        }
        return Ok(if matches!(provider.behavior, Behavior::ProviderError) {
            error::provider(provider.dialect)
        } else {
            openai::compact(selected, stopping)
        });
    }
    match (operation, provider.behavior) {
        (_, Behavior::ProviderError) => Ok(error::provider(provider.dialect)),
        (Operation::Gemini, _) => gemini::reply(provider, selected, &request, stopping),
        (Operation::Images, _) => Ok(openai::image()),
        _ => openai::http(provider, selected, operation, &request, stopping),
    }
}

fn authenticate(dialect: Dialect, headers: &HeaderMap) -> Result<(), Rejection> {
    let authorization: Vec<_> = headers.get_all(header::AUTHORIZATION).iter().collect();
    let google: Vec<_> = headers.get_all("x-goog-api-key").iter().collect();
    let authorized = if dialect.is_google() {
        authorization.is_empty() && google.len() == 1 && google[0] == TOKEN
    } else {
        google.is_empty()
            && authorization.len() == 1
            && authorization[0]
                .to_str()
                .ok()
                .and_then(|value| value.strip_prefix("Bearer "))
                == Some(TOKEN)
    };
    authorized.then_some(()).ok_or(Rejection::Authentication)
}

enum Route<'a> {
    Models,
    Chat,
    Responses,
    WebSocket,
    Gemini(&'a str),
    Images,
    Service(services::Service),
}

impl<'a> Route<'a> {
    fn recognize(provider: &Provider, path: &'a str, method: &Method) -> Result<Self, Rejection> {
        if let Some(service) = services::Service::recognize(provider, path, method) {
            return Ok(Self::Service(service));
        }
        let path = path
            .strip_prefix(provider.prefix())
            .and_then(|path| path.strip_prefix('/'))
            .ok_or(Rejection::UnknownRoute)?;
        match (method, path) {
            (&Method::GET, "models") if provider.discovery => Ok(Self::Models),
            (&Method::GET, "responses") if !provider.dialect.is_google() => Ok(Self::WebSocket),
            (&Method::POST, "responses") if !provider.dialect.is_google() => Ok(Self::Responses),
            (&Method::POST, "chat/completions") if !provider.dialect.is_google() => Ok(Self::Chat),
            (&Method::POST, "images/generations") if provider.dialect == Dialect::OpenAi => {
                Ok(Self::Images)
            }
            (&Method::POST, path) if provider.dialect.is_google() => {
                let model = path
                    .strip_prefix("models/")
                    .and_then(|value| value.strip_suffix(":streamGenerateContent"))
                    .filter(|model| !model.is_empty() && !model.contains('/'))
                    .ok_or(Rejection::UnknownRoute)?;
                Ok(Self::Gemini(model))
            }
            _ => Err(Rejection::UnknownRoute),
        }
    }

    fn operation(&self) -> Operation {
        match self {
            Self::Models => Operation::Models,
            Self::Chat => Operation::ChatCompletions,
            Self::Responses => Operation::ResponsesHttp,
            Self::WebSocket => Operation::ResponsesWebSocket,
            Self::Gemini(_) => Operation::Gemini,
            Self::Images => Operation::Images,
            Self::Service(service) => service.operation(),
        }
    }

    fn model(&self) -> Option<&'a str> {
        match self {
            Self::Gemini(model) => Some(model),
            _ => None,
        }
    }

    fn validate_query(&self, query: Option<&str>) -> Result<(), Rejection> {
        let valid = match self {
            Self::Gemini(_) => query == Some("alt=sse"),
            _ => query.is_none(),
        };
        valid.then_some(()).ok_or(Rejection::InvalidRequest)
    }
}
