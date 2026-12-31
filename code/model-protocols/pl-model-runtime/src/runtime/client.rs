//! Frozen model route, client construction and capability access.
use super::ModelInvocationContext;
use crate::completion::{
    CompletionFailure, CompletionRequest, ModelCompactionRequest, ModelCompactionResponse,
};
use crate::model::{BillingContext, BillingPolicy, CanonicalModelId};
use crate::model::{CatalogModel, ModelCapabilities};
use crate::protocol::{ProtocolEndpoint, WireApi};
use pl_model_wire::files::{
    LocationResolver, NativeFileIo, WirePart, attachment_delivery::BoundMethods,
};
use pl_model_wire::transport::HTTP_REQUEST_TIMEOUT;
use pl_model_wire::wire_codec::WireCodec;
use pl_protocol::PureError;
use pl_protocol::Result;
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};

/// A product-owned local check, called immediately before outbound model work.
/// It must be synchronous and must not perform I/O or revoke admitted sends.
pub type ModelRequestAdmission = Arc<dyn Fn() -> Result<()> + Send + Sync>;

/// Tracks one logical outbound model invocation across transport attempts.
///
/// Implementations observe provider outcomes without altering the returned error
/// or blocking admission for already-bound sessions.
pub trait ModelInvocationGuard: Send + Sync {
    fn record_failure<'a>(
        &'a self,
        failure: &'a pl_protocol::ProviderFailure,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;

    fn record_success(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

/// Product-owned observer invoked when a logical model request starts outbound work.
pub trait ModelRequestObserver: Send + Sync {
    fn begin(&self) -> Option<Box<dyn ModelInvocationGuard>>;
}

/// One frozen account/model route and its shared transport clients.
#[derive(Clone)]
pub struct ModelRuntime {
    pub(super) account_id: String,
    pub(super) endpoint: ProtocolEndpoint,
    pub(super) response_idle_timeout: Duration,
    pub(super) http_client: reqwest::Client,
    pub(super) subscription_upgrade_client: Option<reqwest::Client>,
    #[cfg(test)]
    pub(super) http_fixture_origin: Option<reqwest::Url>,
    #[cfg(test)]
    pub(super) subscription_upgrade_fixture_origin: Option<reqwest::Url>,
    pub(super) model: CatalogModel,
    pub(super) codec: &'static dyn WireCodec,
    pub(super) error_policy: &'static dyn pl_model_wire::provider_error::ProviderErrorPolicy,
    pub(super) clock: Arc<dyn super::InferenceClock>,
    pub(super) billing_context: BillingContext,
    pub(super) files: Arc<BoundMethods<NativeFileIo, WirePart>>,
    pub(super) location_resolver: Option<Arc<dyn LocationResolver>>,
    pub(super) run_budget: Option<super::RunBudget>,
    pub(super) request_admission: Option<ModelRequestAdmission>,
    pub(super) request_observer: Option<Arc<dyn ModelRequestObserver>>,
    context: crate::model::ModelContextResolution,
    pub(super) service_tier: Option<String>,
    pub(super) remote_compaction_policy: crate::config::RemoteCompactionPolicy,
    pub(super) compaction_mode: crate::config::ResolvedCompactionMode,
}

impl ModelRuntime {
    /// Constructs a registered route with the protocol's frozen attachment policy.
    pub fn bind_route_with_files(
        route: crate::config::ResolvedModelRoute,
        codec: &'static dyn WireCodec,
        error_policy: &'static dyn pl_model_wire::provider_error::ProviderErrorPolicy,
        files: &dyn pl_model_wire::files::ProtocolFiles,
    ) -> Result<Self> {
        pl_model_wire::service_tiers::validate(&route.model.spec, route.service_tier.as_deref())?;
        route.endpoint.validate_chatgpt_binding(&route.model.spec)?;
        let files = files.bind(&route.endpoint, &route.model)?;
        let runtime = Self::bind_inner(
            route.account_id.as_str(),
            route.endpoint,
            route.model,
            codec,
            error_policy,
            files,
            route.response_idle_timeout,
        )?
        .with_billing_context(route.billing_context);
        Ok(Self {
            context: route.context,
            service_tier: route.service_tier,
            remote_compaction_policy: route.remote_compaction_policy,
            compaction_mode: route.compaction_mode,
            ..runtime
        })
    }

    pub fn with_location_resolver(mut self, resolver: Arc<dyn LocationResolver>) -> Self {
        self.location_resolver = Some(resolver);
        self
    }

    /// Shares the host invocation's admission counters across independently bound routes.
    pub fn with_run_budget(mut self, budget: super::RunBudget) -> Self {
        self.run_budget = Some(budget);
        self
    }

    /// Re-checks the host's current policy for this frozen route on each transport attempt.
    pub fn with_request_admission(mut self, admission: ModelRequestAdmission) -> Self {
        self.request_admission = Some(admission);
        self
    }

    /// Observes logical outbound request outcomes without affecting route identity or admission.
    pub fn with_request_observer(mut self, observer: Arc<dyn ModelRequestObserver>) -> Self {
        self.request_observer = Some(observer);
        self
    }

    pub(super) fn admit_request(&self) -> Result<()> {
        self.request_admission
            .as_ref()
            .map_or(Ok(()), |admit| admit())
    }

    /// Binds an adapter's first-class file methods along with its codec and error policy.
    pub fn bind_with_files(
        account_id: impl Into<String>,
        endpoint: ProtocolEndpoint,
        model: CatalogModel,
        codec: &'static dyn WireCodec,
        error_policy: &'static dyn pl_model_wire::provider_error::ProviderErrorPolicy,
        files: &dyn pl_model_wire::files::ProtocolFiles,
    ) -> Result<Self> {
        endpoint.validate_chatgpt_binding(&model.spec)?;
        let files = files.bind(&endpoint, &model)?;
        Self::bind_inner(
            account_id,
            endpoint,
            model,
            codec,
            error_policy,
            files,
            HTTP_REQUEST_TIMEOUT,
        )
    }

    fn bind_inner(
        account_id: impl Into<String>,
        endpoint: ProtocolEndpoint,
        model: CatalogModel,
        codec: &'static dyn WireCodec,
        error_policy: &'static dyn pl_model_wire::provider_error::ProviderErrorPolicy,
        files: BoundMethods<NativeFileIo, WirePart>,
        response_idle_timeout: Duration,
    ) -> Result<Self> {
        model
            .validate()
            .map_err(|error| PureError::ConfigError(error.to_string()))?;
        if !codec.supports_wire_api(model.spec.binding.api()) {
            return Err(PureError::ConfigError(format!(
                "bound wire codec does not support wire API `{:?}`",
                model.spec.binding.api()
            )));
        }
        let account_id = account_id.into();
        if account_id.trim().is_empty() {
            return Err(PureError::ConfigError(
                "account id cannot be empty".to_string(),
            ));
        }
        let http_client = inference_http_client(response_idle_timeout)
            .build()
            .map_err(|e| PureError::HttpError(e.to_string()))?;
        let subscription_upgrade_client = endpoint
            .chatgpt_subscription()
            .map(|_| {
                inference_http_client(response_idle_timeout)
                    .http1_only()
                    .build()
                    .map_err(|e| PureError::HttpError(e.to_string()))
            })
            .transpose()?;

        let mut context =
            model.resolve_context(None, crate::model::AutoCompactDefaultPolicy::Bundled);
        context.auto_compact_limit = None;
        Ok(Self {
            context,
            service_tier: None,
            remote_compaction_policy: crate::config::RemoteCompactionPolicy::Auto,
            compaction_mode: crate::config::resolve_compaction_mode(
                crate::config::RemoteCompactionPolicy::Auto,
                model.spec.binding.api(),
                endpoint.service_capabilities.remote_compaction,
            ),
            account_id: account_id.clone(),
            endpoint,
            http_client,
            subscription_upgrade_client,
            response_idle_timeout,
            #[cfg(test)]
            http_fixture_origin: None,
            #[cfg(test)]
            subscription_upgrade_fixture_origin: None,
            files: Arc::new(files),
            location_resolver: None,
            run_budget: None,
            request_admission: None,
            request_observer: None,
            billing_context: BillingContext {
                account_id: crate::config::AccountId::new(account_id.clone())
                    .map_err(|error| PureError::ConfigError(error.to_string()))?,
                account_model_id: None,
                model_identity: model.rates.identity.clone().unwrap_or(
                    CanonicalModelId::new("unresolved", model.spec.metadata.model_id.clone())
                        .map_err(|error| PureError::ConfigError(error.to_string()))?,
                ),
                started_at: 0,
                service_tier: None,
                standard_tariffs: model.rates.standard_tariffs.clone(),
                billing_policy: BillingPolicy::Unknown,
            },
            model,
            codec,
            error_policy,
            clock: Arc::new(super::clock::SystemInferenceClock),
        })
    }

    pub fn model(&self) -> &CatalogModel {
        &self.model
    }
    pub fn endpoint(&self) -> &ProtocolEndpoint {
        &self.endpoint
    }
    pub fn account_id(&self) -> &str {
        &self.account_id
    }
    pub fn effective_model_capabilities(&self) -> ModelCapabilities {
        self.model
            .spec
            .capabilities
            .clone()
            .with_native_custom_tools(self.endpoint.uses_native_custom_tools())
    }
    pub fn connection_fingerprint(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};

        let model_info = &self.model;
        let mut hasher = DefaultHasher::new();
        self.account_id.hash(&mut hasher);
        self.endpoint.connection_fingerprint().hash(&mut hasher);
        model_info.spec.metadata.model_id.hash(&mut hasher);
        model_info.spec.binding.api().hash(&mut hasher);
        model_info
            .spec
            .binding
            .default_connection_mode
            .hash(&mut hasher);
        model_info
            .spec
            .binding
            .supported_connection_modes
            .hash(&mut hasher);
        let mut headers = model_info
            .spec
            .binding
            .request
            .headers
            .iter()
            .collect::<Vec<_>>();
        headers.sort_by(|left, right| left.0.cmp(right.0));
        for (name, value) in headers {
            name.hash(&mut hasher);
            value.hash(&mut hasher);
        }
        let fingerprint = hasher.finish();
        if fingerprint == 0 { 1 } else { fingerprint }
    }

    pub(super) fn attachment_fingerprint(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        self.account_id.hash(&mut hasher);
        self.endpoint.connection_fingerprint().hash(&mut hasher);
        // Upload services also receive the configured request headers.
        let headers: std::collections::BTreeMap<_, _> =
            self.model.spec.binding.request.headers.iter().collect();
        headers.hash(&mut hasher);
        hasher.finish()
    }

    pub fn context(&self) -> &crate::model::ModelContextResolution {
        &self.context
    }

    /// Freezes this account route's monetary accounting choice for subsequent invocations.
    pub fn with_billing_context(mut self, context: BillingContext) -> Self {
        self.billing_context = context;
        self
    }

    /// Explicitly selects actual billing; standard tariff remains independent.
    pub fn with_billing_policy(mut self, policy: BillingPolicy) -> Self {
        self.billing_context.billing_policy = policy;
        self
    }

    /// Uses an explicit clock for reproducible tariff selection and replay simulations.
    pub fn with_clock(mut self, clock: std::sync::Arc<dyn super::InferenceClock>) -> Self {
        self.clock = clock;
        self
    }

    /// Returns a real remote compaction capability only when the endpoint declares support.
    pub fn compaction(&self) -> Option<RemoteCompaction<'_>> {
        let runtime = self;
        (runtime.compaction_mode == crate::config::ResolvedCompactionMode::NativeRemoteV2
            && runtime.model().spec.binding.api() == WireApi::Responses
            && runtime
                .model()
                .spec
                .binding
                .supported_connection_modes
                .contains(&crate::protocol::ConnectionMode::Http))
        .then_some(RemoteCompaction { runtime })
    }
}

/// Native compaction capability exposed only by endpoints that declare support.
#[derive(Debug, Clone, Copy)]
pub struct RemoteCompaction<'a> {
    runtime: &'a ModelRuntime,
}

/// A validated native replacement and its observed service accounting.
#[derive(Debug)]
pub struct NativeCompactionCheckpoint {
    pub timing: Option<crate::completion::InferenceTiming>,
    pub item: crate::completion::ModelContextItem,
    pub accounting: crate::model::InferenceAccounting,
    pub model_observation: Option<crate::completion::InferenceModelObservation>,
}

impl RemoteCompaction<'_> {
    /// Executes the adapter's native compaction and validates the returned checkpoint.
    ///
    /// # Errors
    /// Rejects completion-only media/sampling options; preserves observed usage when
    /// transport or checkpoint validation fails.
    pub async fn checkpoint(
        &self,
        request: CompletionRequest,
        context: ModelInvocationContext,
    ) -> std::result::Result<NativeCompactionCheckpoint, CompletionFailure> {
        self.checkpoint_with_report(
            request,
            context,
            &mut super::invocation::InvocationReport::default(),
        )
        .await
    }

    pub(super) async fn checkpoint_with_report(
        &self,
        request: CompletionRequest,
        context: ModelInvocationContext,
        report: &mut super::invocation::InvocationReport,
    ) -> std::result::Result<NativeCompactionCheckpoint, CompletionFailure> {
        if !request.attachments.is_empty()
            || !request.wire_parts.is_empty()
            || request.temperature.is_some()
            || request.max_tokens.is_some()
            || request.tool_choice != "auto"
        {
            return Err(pl_protocol::PureError::ConfigError(
                "native compaction does not support completion-only media or sampling options"
                    .into(),
            )
            .into());
        }
        let response = super::compaction::compact_context(
            self.runtime,
            ModelCompactionRequest { prefix: request },
            context,
            report,
        )
        .await?;
        let item =
            crate::completion::remote_compaction_checkpoint(response.input).map_err(|source| {
                CompletionFailure {
                    recovery_error: None,
                    settlements: Vec::new(),
                    source: Box::new(source),
                    accounting: Box::new(response.accounting.clone()),
                    usage_is_terminal: report.usage_is_terminal,
                    timing: response.timing.map(Box::new),
                    model_observation: response.model_observation.clone().map(Box::new),
                    presentation_items: Vec::new(),
                    partial_progress: None,
                    cancelled: false,
                }
            })?;
        Ok(NativeCompactionCheckpoint {
            timing: response.timing,
            item,
            accounting: response.accounting,
            model_observation: response.model_observation,
        })
    }

    /// Compacts provider context using the declared native protocol.
    /// # Errors
    /// Returns transport or compaction protocol failures.
    pub async fn complete(
        &self,
        request: ModelCompactionRequest,
        context: ModelInvocationContext,
    ) -> std::result::Result<ModelCompactionResponse, CompletionFailure> {
        super::compaction::compact_context(
            self.runtime,
            request,
            context,
            &mut super::invocation::InvocationReport::default(),
        )
        .await
    }
}

pub(super) fn inference_http_client(
    response_idle_timeout: std::time::Duration,
) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(super::transport_policy::HTTP_CONNECT_TIMEOUT)
        .read_timeout(response_idle_timeout)
}

#[cfg(test)]
mod proxy_tests {
    use super::super::invocation::chatgpt_tests::fixture_for;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn both_auth_modes_follow_system_proxy() {
        const PROBE_ORIGIN: &str = "ANYWORK_TEST_MODEL_PROXY_PROBE_ORIGIN";
        if let Ok(url) = std::env::var(PROBE_ORIGIN) {
            for subscription in [false, true] {
                let (_temp, runtime) = fixture_for(subscription);
                // Exercise the actual clients retained by each binding, against a
                // loopback origin. No subscription credential or public request is used.
                for client in std::iter::once(&runtime.http_client)
                    .chain(runtime.subscription_upgrade_client.iter())
                {
                    let result = client
                        .get(&url)
                        .timeout(Duration::from_secs(5))
                        .send()
                        .await
                        .unwrap()
                        .text()
                        .await
                        .unwrap();
                    assert_eq!(result, "proxy", "subscription={subscription}");
                }
            }
            return;
        }

        let origin = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
        // Give only this subprocess the proxy environment; never mutate the parallel test runner.
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "runtime::client::proxy_tests::both_auth_modes_follow_system_proxy",
            ])
            .env(
                PROBE_ORIGIN,
                format!("http://{}", origin.local_addr().unwrap()),
            )
            .env_remove("REQUEST_METHOD")
            .env("NO_PROXY", "unrelated.invalid")
            .env("HTTP_PROXY", &proxy_url)
            .env("HTTPS_PROXY", &proxy_url)
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(20), async {
            // Fail immediately if either client bypasses the proxy.
            let mut child = std::pin::pin!(child.output());
            tokio::select! {
                output = &mut child => output,
                _ = origin.accept() => panic!("model client bypassed proxy"),
                () = async {
                    respond_once(&proxy).await;
                    respond_once(&proxy).await;
                    respond_once(&proxy).await;
                } => child.await,
            }
        })
        .await
        .expect("isolated proxy regression timed out")
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "isolated proxy regression failed: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr),
        );
    }

    async fn respond_once(listener: &TcpListener) {
        let body = "proxy";
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        loop {
            let mut line = String::new();
            assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        );
        socket
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
    }
}
