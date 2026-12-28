//! Bind a validated route table and own its shutdown, controls and observations.
mod listener;
mod routing;

use crate::{
    FixtureLiveStatus, FixtureReport, ModelCatalogControl, Protocol, RecordedRequest, Reply,
    RequestMatch, ScriptState, Step, StressProgress, StressReport, WebSearchOptions,
    agent_definitions, delegation, model_catalog, provider_usage, timeline_concept, web_search,
};
use anyhow::{Context, Result, bail, ensure};
pub(crate) use listener::LoopbackServer;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(crate) struct AppState {
    pub(crate) script: Arc<Mutex<ScriptState>>,
    pub(crate) request_body_limit: usize,
    pub(crate) stopping: CancellationToken,
    pub(crate) stress: Arc<Mutex<StressProgress>>,
    pub(crate) web_search: Arc<Mutex<web_search::WebSearchState>>,
    pub(crate) provider_usage: provider_usage::ProviderUsageGates,
    pub(crate) provider_usage_enabled: bool,
    pub(crate) model_catalog: Option<model_catalog::ModelCatalogRuntime>,
    pub(crate) model_catalog_hits: model_catalog::ModelCatalogHits,
    pub(crate) agent_definitions: Option<agent_definitions::AgentDefinitionControl>,
    pub(crate) delegation: delegation::Environment,
    pub(crate) timeline_concept: Option<timeline_concept::Control>,
}

/// Optional fixture behaviours layered on top of the strict step script.
#[derive(Debug, Clone, Default)]
pub struct FixtureOptions {
    /// Maximum buffered request bytes. `None` keeps the ordinary 1 MiB limit;
    /// large-history scenarios opt into an explicit nonzero bounded capacity.
    pub request_body_limit: Option<NonZeroUsize>,
    /// Record null in place of accepted strict-script bodies after matching. Useful for
    /// long HTTP runs that replay an ever-growing history on every request.
    pub omit_accepted_bodies: bool,
    /// Serve the native web-search / MCP acceptance endpoints. `None` keeps the
    /// listener limited to the classic conversation surfaces.
    pub web_search: Option<WebSearchOptions>,
    /// Serve quota, gated MCP and loopback control endpoints for `provider-usage`.
    pub provider_usage: bool,
    /// Startup-cached OpenAI-compatible `/models` inventories for catalog discovery.
    pub model_catalog: Option<ModelCatalogControl>,
    /// Bind the listener to this loopback port instead of an ephemeral one.
    pub bind_port: Option<u16>,
    /// Serve the dynamic wait/sleep/child observation endpoint instead of the
    /// strict ordinal script. Child Threads share this listener, so a cursor
    /// script cannot accept their requests.
    pub wait_events: bool,
    /// Finite Agent identity/Mode/dispatch-schema observation, never a generic fallback.
    pub agent_definitions: Option<agent_definitions::AgentDefinitionControl>,
    /// Dedicated scripted-provider journey; never changes product routing.
    pub delegation: Option<delegation::Scenario>,
    /// Explicit observation gates for the independent desktop scripts.
    pub timeline_concept: Option<timeline_concept::Control>,
}

/// A listening fixture. Drop aborts the listener; `finish` additionally verifies the script.
pub struct FixtureServer {
    listener: LoopbackServer,
    state: AppState,
}

impl FixtureServer {
    pub async fn start(steps: Vec<Step>) -> Result<Self> {
        Self::start_with_options(steps, FixtureOptions::default()).await
    }

    pub async fn start_with_options(steps: Vec<Step>, options: FixtureOptions) -> Result<Self> {
        validate(&steps, &options)?;
        let routes = routing::routes(&options);
        let port = options.bind_port;
        let state = AppState::new(steps, options);
        let listener = LoopbackServer::bind(
            routes.with_state(state.clone()),
            port,
            state.stopping.clone(),
        )
        .await?;
        Ok(Self { listener, state })
    }

    pub fn address(&self) -> SocketAddr {
        self.listener.address()
    }
    pub fn base_url(&self) -> String {
        format!("http://{}/v1", self.listener.address())
    }
    pub fn ws_url(&self) -> String {
        format!("ws://{}/v1", self.listener.address())
    }

    /// In-process control and observation handle when `FixtureOptions::provider_usage` is enabled.
    pub fn provider_usage(&self) -> Option<crate::ProviderUsageControl> {
        self.state
            .provider_usage_enabled
            .then(|| self.state.provider_usage.control())
    }

    /// Catalog GET evidence, independent of the strict conversation script.
    pub fn model_catalog_hits(&self) -> model_catalog::ModelCatalogRequestReport {
        self.state.model_catalog_hits.snapshot()
    }

    pub fn recorded(&self) -> Vec<RecordedRequest> {
        self.state
            .script
            .lock()
            .expect("fixture state poisoned")
            .requests
            .clone()
    }

    /// Adds steps that depend on observed runtime values, preserving the endpoint
    /// and request history. Explicit step indices still refer to the entire script.
    pub fn extend_script(&mut self, steps: Vec<Step>) {
        for step in &steps {
            step.validate().expect("invalid fixture extension");
        }
        let mut script = self.state.script.lock().expect("fixture state poisoned");
        script
            .unseen_optional_prompts
            .extend(optional_prompts(&steps));
        script.steps.extend(steps);
    }

    /// Read-only strict-script counters for a coordinator polling mid-run.
    ///
    /// The values are derived from the same script state the requests match
    /// against, so a sampled count can never disagree with the final report.
    pub fn live_status(&self) -> FixtureLiveStatus {
        let state = self.state.script.lock().expect("fixture state poisoned");
        FixtureLiveStatus::snapshot(
            &state.requests,
            state.cursor,
            state.steps.len(),
            state.steps[state.cursor..].iter().all(|step| step.optional),
        )
    }

    pub async fn finish(self) -> Result<Vec<RecordedRequest>> {
        let report = self.shutdown().await?;
        report.verify()?;
        Ok(report.requests)
    }

    /// Stops the listener and returns evidence even when some scripted steps were not reached.
    pub async fn shutdown(self) -> Result<FixtureReport> {
        self.listener.shutdown().await?;
        let catalog_hits = self.state.model_catalog_hits.snapshot();
        let mut state = self.state.script.lock().expect("fixture state poisoned");
        let stress = self
            .state
            .stress
            .lock()
            .expect("fixture stress state poisoned");
        Ok(FixtureReport {
            requests: std::mem::take(&mut state.requests),
            consumed_steps: state.cursor,
            expected_steps: state.steps.len(),
            remaining_optional: state.steps[state.cursor..].iter().all(|step| step.optional),
            catalog_hits,
            stress: stress.started.map(|started| StressReport {
                emitted_events: stress.emitted,
                emitted_bytes: stress.emitted_bytes,
                elapsed_millis: stress
                    .finished
                    .unwrap_or_else(std::time::Instant::now)
                    .duration_since(started)
                    .as_millis(),
                started_unix_millis: stress.started_unix_millis,
                finished_unix_millis: stress.finished_unix_millis,
            }),
            expected_stress_events: state.steps.iter().find_map(|step| match &step.reply {
                Reply::PacedSse { events, .. } | Reply::PacedBody { events, .. } => Some(*events),
                _ => None,
            }),
        })
    }
}

fn validate(steps: &[Step], options: &FixtureOptions) -> Result<()> {
    for (index, step) in steps.iter().enumerate() {
        step.validate()
            .with_context(|| format!("invalid fixture step {index}"))?;
    }
    if options.agent_definitions.is_some()
        && (options.web_search.is_some()
            || options.wait_events
            || options.provider_usage
            || options.delegation.is_some()
            || !steps.is_empty())
    {
        bail!(
            "Agent observation must own its dedicated fixture mode without other scripts/options"
        );
    }
    ensure!(
        !(options.provider_usage && steps.iter().any(|step| step.protocol == Protocol::Models)),
        "scripted and usage catalogs cannot share /v1/models"
    );
    Ok(())
}

impl AppState {
    fn new(steps: Vec<Step>, options: FixtureOptions) -> Self {
        let stopping = CancellationToken::new();
        Self {
            request_body_limit: options
                .request_body_limit
                .map_or(1024 * 1024, NonZeroUsize::get),
            script: Arc::new(Mutex::new(ScriptState {
                unseen_optional_prompts: optional_prompts(&steps).collect(),
                omit_accepted_bodies: options.omit_accepted_bodies,
                steps,
                ..Default::default()
            })),
            stopping: stopping.clone(),
            stress: Arc::new(Mutex::new(StressProgress::default())),
            web_search: Arc::new(Mutex::new(web_search::WebSearchState::new(
                options.web_search.unwrap_or_default(),
            ))),
            provider_usage: provider_usage::ProviderUsageGates::new(),
            provider_usage_enabled: options.provider_usage,
            model_catalog: options
                .model_catalog
                .map(|control| model_catalog::ModelCatalogRuntime::new(control, stopping.clone())),
            model_catalog_hits: model_catalog::ModelCatalogHits::default(),
            agent_definitions: options.agent_definitions,
            delegation: delegation::Environment::new(options.delegation),
            timeline_concept: options.timeline_concept,
        }
    }
}

fn optional_prompts(steps: &[Step]) -> impl Iterator<Item = String> + '_ {
    steps
        .iter()
        .filter(|step| step.optional)
        .filter_map(|step| match step.request.base() {
            RequestMatch::Prompt { text, .. } => Some(text.clone()),
            _ => None,
        })
}
