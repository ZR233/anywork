//! Provider-backed implementation of the protocol-independent Thread model ports.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use pl_model_types::{
    context::OpaquePayload,
    model::{
        DynModelSession, Model, ModelError, ModelFailureKind, ModelRequest,
        ModelSession as CoreModelSession, ModelUsage, PreparedModelCall,
    },
};

use super::{ModelInvocationContext, ModelRuntime, ModelSession};
use crate::completion::{ReasoningConfig, ToolSpec};

mod compaction;
pub use compaction::{
    ThreadCompaction, ThreadCompactionDecision, ThreadCompactionOptions, ThreadCompactionStrategy,
    migrate_legacy_compaction,
};
mod codec;
mod estimate;
mod history;
mod media;
pub(crate) mod member;
pub use member::{ModelMemberReceipt, ModelMemberState, model_member_receipt};
pub mod migration;
pub(crate) mod progress;
mod receipt;
pub use media::{
    LocationAttachment, ToolAttachment, attachment_content, decode_attachment, decode_location,
    location_attachment_content,
};
pub(super) use receipt::requested_service_tier;
pub use receipt::{
    ModelCallBinding, ModelFailureReceipt, ModelRequestReceipt, ModelResponseReceipt,
    model_failure_receipt, model_request_receipt, model_response_receipt,
};

/// Model factory sharing clients while creating a private physical session for each Thread.
#[derive(Debug, Clone)]
pub struct ThreadModel {
    runtime: ModelRuntime,
    reasoning: Option<ReasoningConfig>,
    purpose: String,
    hosted_tools: Arc<[super::HostedTool]>,
    sessions: SharedSessions,
}

// The context preparer and the session share a factory. A marker can only
// borrow the connection that produced it, and never prolongs its lifetime.
type SharedSessions = Arc<Mutex<BTreeMap<(String, String), std::sync::Weak<ModelSession>>>>;
struct EncodedRequest {
    bounds: estimate::Bounds,
    completion: crate::completion::CompletionRequest,
    tool_bindings: BTreeMap<String, codec::ToolBinding>,
}

impl ThreadModel {
    /// Freezes model parameters before the Thread session is opened.
    pub fn new(runtime: ModelRuntime, reasoning: Option<ReasoningConfig>) -> Self {
        Self {
            runtime,
            reasoning,
            purpose: "turn".into(),
            hosted_tools: Vec::new().into(),
            sessions: Default::default(),
        }
    }
    /// Selects receipt delivery in memory for an independent session or compaction call.
    ///
    pub fn route_identity(&self) -> String {
        receipt::ModelCallBinding::capture(&self.runtime, &self.purpose).route_identity()
    }

    /// Configures provider-executed capabilities; these never create local tool executors.
    pub fn with_hosted_tools(mut self, tools: Vec<super::HostedTool>) -> Self {
        self.hosted_tools = tools.into();
        self
    }

    /// Sets a diagnostic purpose for this independent session factory; it grants no execution permissions.
    pub fn with_purpose(mut self, purpose: impl Into<String>) -> Self {
        self.purpose = purpose.into();
        self
    }
    /// One encoding path for execution, previews and reduction, including every tool and media.
    fn encode_request(
        &self,
        request: &ModelRequest,
        frames: Option<&mut codec::FrameCache>,
    ) -> Result<EncodedRequest, ModelError> {
        self.validate_context_origin(&request.context)?;
        let mut bounds = estimate::Bounds::default();
        let mut encoded = codec::request(request, &self.runtime, frames, &mut bounds)?;
        encoded.reasoning = self.reasoning.clone();
        encoded.service_tier = self.runtime.service_tier.clone();
        if self.runtime.endpoint().authorization.is_none() {
            encoded.max_tokens = self.runtime.model().spec.max_output_tokens;
        }
        encoded.parallel_tool_calls = request.tool_call_mode
            == pl_model_types::model::ToolCallMode::Parallel
            && self
                .runtime
                .model()
                .spec
                .metadata
                .supports_parallel_tool_calls
                .unwrap_or_default();
        self.runtime
            .validate_context(&encoded.input)
            .map_err(|error| failure(ModelFailureKind::IncompatibleContext, error))?;
        let mut tool_bindings = BTreeMap::new();
        for (tool, mut declaration) in codec::declarations(&request.tools)? {
            if request.solo_tool_ids.contains(&tool.tool_id) {
                match &mut declaration {
                    ToolSpec::Function { description, .. }
                    | ToolSpec::Custom { description, .. } => {
                        description.push_str(" This tool must be the only tool call in its model response; never batch it with queries or other tools.");
                    }
                    ToolSpec::ProgrammaticToolCalling | ToolSpec::WebSearch { .. } => {}
                }
            }
            tool_bindings.insert(
                declaration.name().to_owned(),
                codec::ToolBinding::new(
                    tool.tool_id.clone(),
                    &declaration,
                    tool.presentation_contract.clone(),
                ),
            );
            encoded.tools.push(declaration);
        }
        for tool in self.hosted_tools.iter() {
            let declaration = tool.declaration();
            if encoded
                .tools
                .iter()
                .any(|existing| existing.name() == declaration.name())
            {
                return Err(failure(
                    ModelFailureKind::UnsupportedContent,
                    AdapterError::Content(
                        "hosted and local tool declarations have conflicting identities",
                    ),
                ));
            }
            encoded.tools.push(declaration);
        }
        encoded = self
            .runtime
            .prepare_request(encoded)
            .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
        Ok(EncodedRequest {
            bounds,
            completion: encoded,
            tool_bindings,
        })
    }
}

impl Model for ThreadModel {
    fn open_session(
        &self,
    ) -> impl std::future::Future<Output = Result<DynModelSession, ModelError>> + Send {
        let session = ThreadModelSession {
            runtime: self.runtime.clone(),
            reasoning: self.reasoning.clone(),
            purpose: self.purpose.clone(),
            hosted_tools: self.hosted_tools.clone(),
            sessions: self.sessions.clone(),
            physical: Arc::default(),
            observed: Arc::new(Mutex::new(None)),
            prompt: super::ThreadPromptMetadata::default(),
            last_compaction_id: None,
            frames: Default::default(),
        };
        async move { Ok(DynModelSession::new(session)) }
    }
}

struct ThreadModelSession {
    runtime: ModelRuntime,
    reasoning: Option<ReasoningConfig>,
    purpose: String,
    hosted_tools: Arc<[super::HostedTool]>,
    sessions: SharedSessions,
    physical: Arc<ModelSession>,
    observed: Arc<Mutex<Option<OpaquePayload>>>,
    prompt: super::ThreadPromptMetadata,
    last_compaction_id: Option<String>,
    frames: codec::FrameCache,
}

impl CoreModelSession for ThreadModelSession {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let configuration = ThreadModel {
            runtime: self.runtime.clone(),
            reasoning: self.reasoning.clone(),
            purpose: self.purpose.clone(),
            hosted_tools: self.hosted_tools.clone(),
            sessions: self.sessions.clone(),
        };
        let compaction_id = request.context.records.iter().rev().find_map(|record| {
            matches!(&record.source, pl_model_types::context::ContextSource::Runtime { source_id } if source_id == "model.compaction")
                .then(|| record.id.clone())
        });
        let mut frames = std::mem::take(&mut self.frames);
        if compaction_id != self.last_compaction_id {
            frames = Default::default();
        }
        let EncodedRequest {
            completion: encoded,
            tool_bindings: names,
            ..
        } = configuration.encode_request(&request, Some(&mut frames))?;
        let observed = self
            .observed
            .lock()
            .map_err(|_| failure(ModelFailureKind::Unavailable, AdapterError::Poisoned))?
            .clone();
        if observed != request.committed_private_context {
            self.physical
                .reset_transport()
                .await
                .map_err(|error| failure(ModelFailureKind::Unavailable, error))?;
            *self
                .observed
                .lock()
                .map_err(|_| failure(ModelFailureKind::Unavailable, AdapterError::Poisoned))? =
                None;
        }
        let estimate = estimate::measure(&encoded, 0, None, &[]);
        if estimate
            .zip(self.runtime.context().context_window)
            .is_some_and(|(estimate, window)| estimate.tokens >= window)
        {
            return Err(failure(
                ModelFailureKind::ContextLimit,
                AdapterError::Content("prepared input exceeds the bound model context window"),
            ));
        }
        let tool_projection = media::tool_projection(self.runtime.model())?;
        let runtime = self.runtime.clone();
        let binding = receipt::ModelCallBinding::capture(&runtime, &self.purpose);
        let replay_material = encoded
            .replay_spans
            .iter()
            .map(|span| (span.start, &span.output))
            .collect::<Vec<_>>();
        let context_bytes = serde_json::to_vec(&(&encoded.input, replay_material))
            .map_err(|source| failure(ModelFailureKind::UnsupportedContent, source))?;
        let context_hash = pl_model_types::context::content_hash(&context_bytes);
        let prefix_hash = pl_model_types::context::content_hash(
            encoded
                .system_prompt
                .as_ref()
                .map(|prompt| prompt.content())
                .unwrap_or_default()
                .as_bytes(),
        );
        let instruction_text = encoded
            .system_prompt
            .as_ref()
            .map(|prompt| prompt.content())
            .unwrap_or_default();
        let prompt = super::prompt_diagnostics(
            &self.prompt,
            super::PromptCacheInput {
                scope: &self.purpose,
                account_id: runtime.account_id(),
                account: runtime.endpoint(),
                model: &runtime.model().spec.metadata.model_id,
                instructions: instruction_text,
                prelude_messages: &[],
                context_hash: &context_hash,
                fixed_prefix_section_hashes: BTreeMap::from([("instructions".into(), prefix_hash)]),
                tools: &encoded.tools,
                tool_choice: &encoded.tool_choice,
                parallel_tool_calls: encoded.parallel_tool_calls,
                reasoning: encoded.reasoning.as_ref(),
                output_schema: None,
                service_tier: encoded.service_tier.as_deref(),
                compacted: compaction_id.is_some() && self.last_compaction_id != compaction_id,
                prompt_cache_policy: runtime
                    .endpoint()
                    .effective_prompt_cache_policy(runtime.model()),
                updated_at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
                    .min(i64::MAX as u64) as i64,
            },
        )
        .map_err(|source| failure(ModelFailureKind::UnsupportedContent, source))?
        .or_else(|| self.prompt.slots.get(&self.purpose).cloned());
        let request_metadata =
            receipt::request_metadata(&runtime, &binding, &encoded, prompt.as_ref())?;
        if let Some(prompt) = &prompt {
            self.prompt.active_scope = self.purpose.clone();
            self.prompt
                .slots
                .insert(self.purpose.clone(), prompt.clone());
        }
        self.last_compaction_id = compaction_id;
        let usage_binding = pl_model_types::model::ModelUsageBinding {
            route_identity: Some(binding.route_identity()),
            model: binding.model_id.clone(),
            context_window: binding.context_window,
            max_context_window: binding.max_context_window,
            auto_compact_limit: binding.auto_compact_limit,
        };
        let terminal_progress = request.stream.clone();
        let observed = self.observed.clone();
        let marker = OpaquePayload::new("pl.model.continuation", 1, request.attempt_id.clone())
            .map_err(|error| failure(ModelFailureKind::InvalidResponse, error))?;
        let owner = Arc::downgrade(&self.physical);
        let key = (request.thread_id.clone(), request.attempt_id.clone());
        let sessions = self.sessions.clone();
        let invocation = ModelInvocationContext::new((*self.physical).clone())
            .with_trace_metadata(crate::completion::CompletionTraceContext {
                session_id: request.thread_id.clone(),
                turn_id: request.turn_id.clone(),
                inference_id: request.attempt_id.clone(),
            })
            .with_cancellation(Some(request.cancellation.clone()))
            .with_stream(request.stream.clone())
            .with_billing_purpose(binding.purpose.clone())
            .with_billing_prompt(prompt)
            .with_prompt_cache_scope(super::PromptCacheScope::conversation(
                request.cache_scope_id.clone(),
            ));
        let invocation = invocation.bind_call_port();
        let (capture, current) = super::current::CurrentInvocation::channel(&request.attempt_id);
        let invocation = invocation.with_current(current.clone());
        let work = async move {
            {
                let mut sessions = sessions
                    .lock()
                    .map_err(|_| failure(ModelFailureKind::Unavailable, AdapterError::Poisoned))?;
                sessions.retain(|_, session| session.strong_count() > 0 && !session.ptr_eq(&owner));
                sessions.insert(key, owner);
            }
            *observed
                .lock()
                .map_err(|_| failure(ModelFailureKind::Unavailable, AdapterError::Poisoned))? =
                Some(marker.clone());
            let mut invocation_report = super::invocation::InvocationReport::default();
            let response = runtime
                .complete_with_report(encoded, invocation, &mut invocation_report)
                .await
                .map_err(|error| {
                    receipt::failure_error_with_report(
                        binding.clone(),
                        error,
                        terminal_progress.as_ref().map(|sender| sender.latest()),
                        std::mem::take(&mut invocation_report),
                    )
                })?;
            let output = codec::response(
                codec::ResponseContext {
                    request: &request,
                    names: &names,
                    marker: marker.clone(),
                    binding,
                    compatibility_family: runtime
                        .model()
                        .spec
                        .capabilities
                        .native_context_family
                        .clone(),
                },
                response,
            )?;
            Ok(output)
        };
        let call = PreparedModelCall::new_with_current(async move {
            let result = work.await;
            let current = current.take_final();
            pl_model_types::model::ModelCallExit { result, current }
        })
        .with_draft(capture);
        let call = call
            .with_tool_projection(tool_projection)
            .with_request_metadata(request_metadata)
            .with_usage_binding(usage_binding);
        self.frames = frames;
        Ok(match estimate {
            Some(estimate) => call.with_input_estimate(estimate),
            None => call,
        })
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        self.frames = Default::default();
        self.physical
            .close()
            .await
            .map_err(|error| failure(ModelFailureKind::Unavailable, error))
    }
}

#[derive(Debug, thiserror::Error)]
enum AdapterError {
    #[error("model session observation state is poisoned")]
    Poisoned,
    #[error("unsupported or invalid model history: {0}")]
    Content(&'static str),
}

pub(super) fn failure(
    kind: ModelFailureKind,
    source: impl std::error::Error + Send + Sync + 'static,
) -> ModelError {
    ModelError {
        context_recovery: None,
        details: None,
        kind,
        usage: Box::default(),
        source: Some(Box::new(source)),
    }
}

pub(super) fn usage(report: &crate::model::UsageReport) -> ModelUsage {
    crate::model::usage::model_usage(report)
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[tokio::test]
    async fn service_tiers_route_selection_is_frozen_for_each_thread_scope() {
        use crate::config::{AccountId, AgentRoleId, ResolvedModelRoute};
        use crate::runtime::invocation::chatgpt_tests::{catalog, fixture_for};
        let (_temp, mut runtime) = fixture_for(true);
        runtime.model = catalog(
            serde_json::json!({
                "slug":"fixture-model", "service_tiers":[{"id":"priority"},{"id":"ultrafast"}],
                "default_service_tier":"ultrafast"
            }),
            None,
        )
        .remove(0);
        let mut route = ResolvedModelRoute {
            billing_context: runtime.billing_context.clone(),
            account_id: AccountId::new("wire").unwrap(),
            role: AgentRoleId::new("main").unwrap(),
            endpoint: runtime.endpoint.clone(),
            model: runtime.model.clone(),
            context: runtime.context().clone(),
            effort: None,
            service_tier: None,
            response_idle_timeout: None,
            remote_compaction_policy: crate::config::RemoteCompactionPolicy::Auto,
            compaction_mode: crate::config::ResolvedCompactionMode::TextSummary,
        };
        assert!(matches!(
            route.clone().with_service_tier(Some("invalid")),
            Err(pl_protocol::PureError::ConfigError(_))
        ));
        let selected = route.clone().with_service_tier(Some("priority")).unwrap();
        let frozen = ThreadModel::new(
            ModelRuntime::bind_route_with_files(
                selected,
                &pl_model_openai_wire::OPENAI_WIRE_CODEC,
                pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
                &pl_model_openai_wire::files::OpenAiFiles::new(),
            )
            .unwrap(),
            None,
        );
        // A later UI/catalog selection changes another binding, not the already-bound Thread.
        route = route.with_service_tier(Some("ultrafast")).unwrap();
        let newer = ThreadModel::new(
            ModelRuntime::bind_route_with_files(
                route.clone(),
                &pl_model_openai_wire::OPENAI_WIRE_CODEC,
                pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
                &pl_model_openai_wire::files::OpenAiFiles::new(),
            )
            .unwrap(),
            None,
        );
        let standard = ThreadModel::new(
            ModelRuntime::bind_route_with_files(
                route.with_service_tier(None).unwrap(),
                &pl_model_openai_wire::OPENAI_WIRE_CODEC,
                pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
                &pl_model_openai_wire::files::OpenAiFiles::new(),
            )
            .unwrap(),
            None,
        );
        let request = || ModelRequest {
            cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("tier-thread"),
            thread_id: "tier-thread".into(),
            turn_id: "tier-turn".into(),
            attempt_id: "tier-attempt".into(),
            context: pl_model_types::context::ContextSnapshot {
                revision: 0,
                records: Default::default(),
            },
            tools: Arc::from([]),
            tool_call_mode: pl_model_types::model::ToolCallMode::Parallel,
            solo_tool_ids: Arc::from([]),
            committed_private_context: None,
            resources: None,
            cancellation: pl_model_types::model::CancellationToken::new(),
            stream: None,
        };
        let (_temp, legacy) = fixture_for(false);
        let unsupported = ResolvedModelRoute {
            billing_context: legacy.billing_context.clone(),
            account_id: AccountId::new("wire").unwrap(),
            role: AgentRoleId::new("main").unwrap(),
            endpoint: legacy.endpoint.clone(),
            model: legacy.model.clone(),
            context: legacy.context().clone(),
            effort: None,
            service_tier: None,
            response_idle_timeout: None,
            remote_compaction_policy: crate::config::RemoteCompactionPolicy::Auto,
            compaction_mode: crate::config::ResolvedCompactionMode::TextSummary,
        };
        assert!(unsupported.clone().with_service_tier(None).is_ok());
        assert!(matches!(
            unsupported.clone().with_service_tier(Some("priority")),
            Err(pl_protocol::PureError::ConfigError(_))
        ));
        let unsupported = ThreadModel::new(
            ModelRuntime::bind_route_with_files(
                unsupported,
                &pl_model_openai_wire::OPENAI_WIRE_CODEC,
                pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
                &pl_model_openai_wire::files::OpenAiFiles::new(),
            )
            .unwrap(),
            None,
        );
        for (model, sent, recorded) in [
            (&frozen, Some("priority"), "tier:priority"),
            (&newer, Some("ultrafast"), "tier:ultrafast"),
            (&standard, None, "standard"),
            (&unsupported, None, "notApplicable"),
        ] {
            let encoded = model.encode_request(&request(), None).unwrap();
            assert_eq!(encoded.completion.service_tier.as_deref(), sent);
            let call = model
                .open_session()
                .await
                .unwrap()
                .prepare(request())
                .await
                .unwrap();
            let receipt = receipt::model_request_receipt(call.request_metadata().unwrap()).unwrap();
            assert_eq!(receipt.requested_service_tier.as_deref(), Some(recorded));
        }
    }

    #[tokio::test]
    async fn ordinary_thread_model_exposes_the_current_producer_endpoint() {
        use pl_model_types::context::{ContextContent, ContextRecord, ContextSnapshot};

        let runtime = ModelRuntime::bind_with_files(
            "fixture",
            pl_model_openai::endpoint::compatible_endpoint("fixture", "http://127.0.0.1:1/v1"),
            crate::model::CatalogModel::compatible("contract-model"),
            &pl_model_openai_wire::OPENAI_WIRE_CODEC,
            pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
            &pl_model_openai_wire::files::OpenAiFiles::new(),
        )
        .expect("isolated model runtime");
        let mut session = ThreadModel::new(runtime, None)
            .open_session()
            .await
            .expect("open isolated model session");
        let prepared = session
            .prepare(ModelRequest {
                cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("contract-thread"),
                thread_id: "contract-thread".into(),
                turn_id: "contract-turn".into(),
                attempt_id: "contract-attempt".into(),
                context: ContextSnapshot {
                    revision: 0,
                    records: vec![ContextRecord {
                        tool_data: Default::default(),
                        id: "input".into(),
                        turn_id: Some("contract-turn".into()),
                        source: pl_model_types::context::ContextSource::User,
                        content: vec![ContextContent::Text {
                            text: "current producer".into(),
                        }],
                        tool_calls: Vec::new(),
                    }]
                    .into(),
                },
                tools: Arc::from([]),
                tool_call_mode: pl_model_types::model::ToolCallMode::Parallel,
                solo_tool_ids: Arc::from([]),
                committed_private_context: None,
                resources: None,
                cancellation: pl_model_types::model::CancellationToken::new(),
                stream: None,
            })
            .await
            .expect("prepare isolated model request");
        assert!(prepared.draft().is_some());
    }
}
