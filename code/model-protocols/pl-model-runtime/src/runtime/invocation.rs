//! Invocation admission, cancellation and final observation handoff.
mod attempt;
mod connection;
mod prepare;
mod recovery;
mod timing;
pub(crate) use recovery::InvocationReport;

use super::{ModelInvocationContext, ModelRuntime};
use crate::completion::{CompletionFailure, CompletionRequest, CompletionResponse};
use crate::stream::CompletionEventStream;
use pl_model_types::model::{ApiStatsObservation, ModelTelemetry};
use pl_protocol::PureError;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::time::Instant;

#[repr(u8)]
#[derive(Clone, Copy)]
enum DispatchStage {
    Unsent,
    Connecting,
    Submitted,
}

// The opening future can be dropped by cancellation. Keep the last actual transport boundary
// outside that future so cancellation and opening errors retain the same evidence.
pub(super) struct AttemptDispatch<'a> {
    stage: AtomicU8,
    budget: Option<&'a super::RunBudget>,
    stream: Option<&'a pl_model_types::model::ModelStreamSender>,
    telemetry: Option<Arc<TransportTelemetry>>,
}

impl<'a> AttemptDispatch<'a> {
    fn new(
        stream: Option<&'a pl_model_types::model::ModelStreamSender>,
        generation: u32,
        budget: Option<&'a super::RunBudget>,
    ) -> Self {
        Self {
            budget,
            stage: AtomicU8::new(DispatchStage::Unsent as u8),
            stream,
            telemetry: stream
                .and_then(pl_model_types::model::ModelStreamSender::api_telemetry)
                .map(|sink| {
                    Arc::new(TransportTelemetry {
                        sink: sink.clone(),
                        generation,
                        connecting: OnceLock::new(),
                        submitted: OnceLock::new(),
                    })
                }),
        }
    }

    fn mark(&self, stage: DispatchStage) {
        let previous = self.stage.swap(stage as u8, Ordering::Relaxed);
        if let Some(telemetry) = &self.telemetry
            && previous != stage as u8
        {
            match stage {
                DispatchStage::Connecting => {
                    telemetry.connecting.get_or_init(Instant::now);
                    telemetry.publish(ApiStatsObservation::Connecting);
                }
                DispatchStage::Submitted => {
                    telemetry.submitted.get_or_init(Instant::now);
                    telemetry.publish(ApiStatsObservation::Submitted);
                }
                DispatchStage::Unsent => {}
            }
        }
        if previous == DispatchStage::Unsent as u8
            && let Some(stream) = self.stream
        {
            stream.start_recovery_send();
        }
    }

    pub(super) fn connecting(&self) {
        self.mark(DispatchStage::Connecting);
    }
    pub(super) fn submitting(&self) -> pl_protocol::Result<()> {
        // Charge here only. A WebSocket handshake and repeated route validation
        // are not additional model requests.
        if let Some(budget) = self.budget {
            budget
                .admit()
                .map_err(|reason| PureError::LlmError(reason.to_string()))?;
        }
        self.mark(DispatchStage::Submitted);
        Ok(())
    }

    fn started(&self) -> bool {
        self.stage.load(Ordering::Relaxed) != DispatchStage::Unsent as u8
    }

    fn submitted(&self) -> bool {
        self.stage.load(Ordering::Relaxed) == DispatchStage::Submitted as u8
    }
}

struct TransportTelemetry {
    sink: Arc<dyn ModelTelemetry>,
    generation: u32,
    connecting: OnceLock<Instant>,
    submitted: OnceLock<Instant>,
}

impl TransportTelemetry {
    fn publish(&self, observation: ApiStatsObservation) {
        let Some(start) = self.submitted.get().or_else(|| self.connecting.get()) else {
            return;
        };
        let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.sink.publish(self.generation, elapsed_ms, observation);
    }
}

struct OpenedCompletionStream {
    events: CompletionEventStream,
    sent_model: String,
    idle_timeout: Option<Duration>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenAiTransport {
    ResponsesWebSocket,
    Http,
}

impl OpenAiTransport {
    fn trace_label(self) -> &'static str {
        match self {
            Self::ResponsesWebSocket => "ws",
            Self::Http => "http",
        }
    }
}

impl std::fmt::Debug for ModelRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModelRuntime")
            .field("account", &self.account_id)
            .field("model", &self.model.base.slug)
            .field("transport", &self.model.extra.binding.transport)
            .field("billing_context", &self.billing_context)
            .finish_non_exhaustive()
    }
}

impl ModelRuntime {
    pub(super) fn resolve_base_url(&self) -> String {
        self.endpoint.base_url.trim_end_matches('/').to_owned()
    }

    /// Executes a canonical request with session admission, bounded recovery and final accounting.
    ///
    /// # Errors
    /// Returns a typed failure retaining accepted output, usage and cancellation facts.
    pub async fn complete(
        &self,
        request: CompletionRequest,
        context: ModelInvocationContext,
    ) -> std::result::Result<CompletionResponse, CompletionFailure> {
        self.complete_with_report(request, context, &mut InvocationReport::default())
            .await
    }

    pub(super) async fn complete_with_report(
        &self,
        request: CompletionRequest,
        mut context: ModelInvocationContext,
        report: &mut InvocationReport,
    ) -> std::result::Result<CompletionResponse, CompletionFailure> {
        let owner_closing = context
            .call_port
            .as_ref()
            .and_then(|port| port.cancellation())
            .cloned();
        let progress = context
            .stream
            .get_or_insert_with(|| {
                pl_model_types::model::ModelStreamSender::detached(
                    crate::stream::MAX_COMPLETION_OUTPUT_BYTES as u64,
                )
            })
            .clone();
        // A Thread-owned channel is initialized with its stable turn/attempt live marker. Do not
        // replace it with a default snapshot here: doing so would erase the identity before the
        // first provider event and make a reused invocation look like an unowned observation.
        let caller_cancellation = context.cancellation.take().unwrap_or_default();
        let closing = context.session.closing_token();
        // Propagate caller cancellation synchronously, including when it happens inside an
        // invocation poll (for example while charging a member before sending it). Waiting for
        // the outer select to be polled again would let that same poll send after cancellation.
        // Session close may cancel this child without cancelling the caller's parent token.
        let cancellation = caller_cancellation.child_token();
        context.cancellation = Some(cancellation.clone());
        let current_link = context.current.clone();
        let mut current = current_link.as_ref().and_then(|link| link.take_producer());
        if current_link.is_some() && current.is_none() {
            return Err(CompletionFailure::new(
                PureError::Protocol("current invocation endpoint was already consumed".into()),
                Box::default(),
            ));
        }
        let mut result = {
            let invocation = self.complete_inner(request, context, current.as_mut(), report);
            tokio::pin!(invocation);
            // Cancellation is cooperative: await the same invocation so its partial
            // accounting and transport guards finish before releasing admission.
            tokio::select! {
                biased;
                _ = async {
                    match &owner_closing {
                        Some(token) => tokio::select! { _ = token.cancelled() => (), _ = closing.cancelled() => () },
                        None => closing.cancelled().await,
                    }
                } => {
                    cancellation.cancel();
                    invocation.await
                }
                result = &mut invocation => result,
            }
        };
        if let Some(current) = current.as_mut() {
            match current.finish(result.as_ref().err().map(ToString::to_string)) {
                Ok(payload) => current_link
                    .as_ref()
                    .expect("current invocation")
                    .handoff(payload),
                Err(error) if result.is_ok() => {
                    let response = result.as_ref().expect("successful result");
                    let mut failure = CompletionFailure::new(
                        PureError::Protocol(error.to_string()),
                        Box::new(response.accounting.clone()),
                    );
                    failure.usage_is_terminal = response.usage_is_terminal;
                    result = Err(failure);
                }
                Err(_) => {} // Core rejects an exit without a complete final current payload.
            }
        }
        match &mut result {
            Ok(response) => {
                progress.finish_recovery(pl_model_types::model::ModelRecoveryPhase::Recovered);
                response.observation = progress.latest().observation().clone();
                response.settlements = std::mem::take(&mut report.settlements);
            }
            Err(error) => {
                let phase = if error.is_cancelled() {
                    pl_model_types::model::ModelRecoveryPhase::Cancelled
                } else if progress
                    .latest()
                    .observation()
                    .recovery
                    .as_ref()
                    .is_some_and(|status| {
                        status.phase == pl_model_types::model::ModelRecoveryPhase::Exhausted
                    })
                {
                    pl_model_types::model::ModelRecoveryPhase::Exhausted
                } else {
                    pl_model_types::model::ModelRecoveryPhase::Failed
                };
                progress.finish_recovery(phase);
                let latest = progress.latest();
                error.partial_progress = (!latest.is_empty()).then_some(Box::new(latest));
                error.settlements = std::mem::take(&mut report.settlements);
            }
        }
        result
    }
}

#[cfg(test)]
mod cache_tests {
    use super::*;
    use crate::model::ModelDefinition;
    use crate::model::{ModelParameter, ModelTransportProfile, ParameterWire, WireAssignment};
    use crate::protocol::PromptCacheDialect;

    use crate::runtime::invocation_context::InvocationPurpose;
    use serde_json::json;

    fn runner(enabled: bool) -> ModelRuntime {
        let mut endpoint =
            pl_model_openai::endpoint::compatible_endpoint("cache", "http://127.0.0.1:1");
        if !enabled {
            endpoint.service_capabilities.prompt_cache.dialect = PromptCacheDialect::None;
        }
        let mut model = ModelDefinition::compatible("cache-model");
        model
            .extra
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        ModelRuntime::bind_with_files(
            "cache-account",
            endpoint,
            model,
            &pl_model_openai_wire::OPENAI_WIRE_CODEC,
            pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
            &pl_model_openai_wire::files::OpenAiFiles::new(),
        )
        .unwrap()
    }

    #[test]
    fn cache_policy_applies_at_request_preparation() {
        let (prepared, _) = runner(false)
            .prepare_request_body(
                CompletionRequest::builder().build(),
                Some("caller-key"),
                &InvocationPurpose::Completion,
            )
            .unwrap();
        assert!(
            serde_json::Value::Object(prepared.body)
                .get("prompt_cache_key")
                .is_none()
        );
    }

    #[test]
    fn cache_key_overrides_are_rejected_before_io() {
        for expected in [None, Some("thread-key")] {
            for value in [json!("shared-key"), json!(null)] {
                let mut fixed = runner(true);
                fixed
                    .model
                    .extra
                    .binding
                    .request
                    .body
                    .insert("prompt_cache_key".into(), value.clone());
                assert!(
                    fixed
                        .prepare_request_body(
                            CompletionRequest::builder().build(),
                            expected,
                            &InvocationPurpose::Completion
                        )
                        .is_err(),
                    "fixed body: {value}"
                );

                let mut parameter = runner(true);
                parameter.model.set_parameters(vec![ModelParameter {
                    candidate_display_names: Default::default(),
                    name: "effort".into(),
                    label: None,
                    default: None,
                    candidates: vec!["low".into()],
                    wire: std::collections::BTreeMap::from([(
                        "low".into(),
                        ParameterWire {
                            set: vec![WireAssignment {
                                path: "prompt_cache_key".into(),
                                value,
                            }],
                            remove: vec![],
                        },
                    )]),
                }]);
                let request = CompletionRequest::builder()
                    .reasoning(Some(crate::completion::ReasoningConfig {
                        effort: Some("low".into()),
                        summary: None,
                    }))
                    .build();
                assert!(
                    parameter
                        .prepare_request_body(request, expected, &InvocationPurpose::Completion)
                        .is_err(),
                    "parameter wire"
                );
            }
        }
        let mut removed = runner(true);
        removed.model.set_parameters(vec![ModelParameter {
            candidate_display_names: Default::default(),
            name: "effort".into(),
            label: None,
            default: None,
            candidates: vec!["low".into()],
            wire: std::collections::BTreeMap::from([(
                "low".into(),
                ParameterWire {
                    set: vec![],
                    remove: vec!["prompt_cache_key".into()],
                },
            )]),
        }]);
        let request = CompletionRequest::builder()
            .reasoning(Some(crate::completion::ReasoningConfig {
                effort: Some("low".into()),
                summary: None,
            }))
            .build();
        assert!(
            removed
                .prepare_request_body(request, Some("thread-key"), &InvocationPurpose::Completion)
                .is_err()
        );
    }
}

#[cfg(test)]
pub(in crate::runtime) mod chatgpt_tests {
    use super::*;
    use crate::completion::{Message, MessageContent, MessageRole, ToolCallKind};
    use crate::completion::{SystemPrompt, ToolSpec};

    use crate::runtime::invocation_context::InvocationPurpose;
    use pl_model_auth::chatgpt::{
        ChatGptAuthError, ChatGptCredentialRecord, ChatGptCredentialStorage, ChatGptSession,
    };
    use serde_json::json;
    use std::sync::Arc;

    struct NoCredentialIo;
    impl ChatGptCredentialStorage for NoCredentialIo {
        fn load(&self) -> std::result::Result<ChatGptCredentialRecord, ChatGptAuthError> {
            panic!("wire preparation must not read credentials")
        }
        fn persist(
            &self,
            _: &str,
            _: &ChatGptCredentialRecord,
        ) -> std::result::Result<(), ChatGptAuthError> {
            panic!("wire preparation must not write credentials")
        }
    }

    fn fixture() -> (tempfile::TempDir, ModelRuntime) {
        fixture_for(false)
    }

    pub(in crate::runtime) fn fixture_for(codex: bool) -> (tempfile::TempDir, ModelRuntime) {
        let temp = tempfile::tempdir().unwrap();
        let record = ChatGptCredentialRecord {
            schema_version: 1,
            registration_id: "wire-registration".into(),
            account: pl_model_auth::chatgpt::ChatGptAccountInfo {
                issuer: "https://auth.openai.com".into(),
                subject: "wire-subject".into(),
                client_id: if codex {
                    pl_model_auth::chatgpt::CODEX_CLIENT_ID
                } else {
                    "issued-wire-client"
                }
                .into(),
                email: None,
                plan_usage_enabled: true,
                codex: codex.then(|| pl_model_auth::chatgpt::CodexAccountInfo {
                    account_id: "selected-workspace".into(),
                    plan_type: None,
                }),
            },
            ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            access_token: "synthetic-access".into(),
            refresh_token: "synthetic-refresh".into(),
            id_token: "synthetic-id".into(),
            scopes: vec!["chatgpt.tokens.use.direct".into()],
            expires_at: i64::MAX,
            earliest_refresh_at: None,
            refresh_in_flight: false,
        };
        let mut endpoint = pl_model_openai::endpoint::endpoint(None);
        endpoint.authorization = Some(pl_model_wire::authorization::EndpointAuthorization::new(
            ChatGptSession::new(
                &record,
                Arc::new(NoCredentialIo),
                temp.path().join("must-not-lock"),
            )
            .unwrap(),
        ));
        let mut info = crate::model::ModelDefinition::compatible("fixture-model");
        info.extra.binding.transport = crate::model::ModelTransportProfile::responses_http();
        info.extra.binding.request = crate::model::ModelRequestProfile::responses();
        info.extra.capabilities.tools.function_calling = true;
        info.extra.capabilities.tools.custom_tools = true;
        info.extra.capabilities.tools.freeform_tools = true;
        info.extra.capabilities.reasoning = true;
        (
            temp,
            ModelRuntime::bind_with_files(
                "wire",
                endpoint,
                info,
                &pl_model_openai_wire::OPENAI_WIRE_CODEC,
                pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
                &pl_model_openai_wire::files::OpenAiFiles::new(),
            )
            .unwrap(),
        )
    }

    fn message(role: MessageRole, text: &str) -> Message {
        Message {
            role,
            content: MessageContent::text(text),
            presentation: Default::default(),
            reasoning_content: None,
            tool_calls: None,
            tool_result: None,
            metadata: Default::default(),
        }
    }

    pub(in crate::runtime) fn catalog(
        entry: serde_json::Value,
        previous: Option<&[crate::model::ModelDefinition]>,
    ) -> Vec<crate::model::ModelDefinition> {
        let records = pl_model_wire::generic_catalog::openai_records(
            &serde_json::to_vec(&json!({"models":[entry]})).unwrap(),
        )
        .unwrap();
        pl_model_wire::discovery::models(
            records,
            &crate::config::ModelCatalogDiscovery {
                transport: crate::model::ModelTransportProfile::responses_http(),
            },
            pl_model_openai::adapter::CATALOG,
            previous,
            &[],
        )
        .unwrap()
    }

    #[test]
    fn codex_service_tiers_catalog_presence_names_and_defaults() {
        for (tiers, default, candidates, names, expected_default) in [
            (
                json!([{"id":"priority","name":"Fast","description":{"ignored":true},"wire":{"set":[{"path":"model","value":"must-not-apply"}]}}, {"id":"ultrafast","name":"Ultrafast"}]),
                "ultrafast",
                vec!["priority", "ultrafast"],
                vec![("priority", "Fast"), ("ultrafast", "Ultrafast")],
                Some("ultrafast"),
            ),
            (
                json!([{"id":"ultrafast"}]),
                "priority",
                vec!["ultrafast"],
                vec![],
                None,
            ),
            (
                json!([{"id":"priority","name":"  "}]),
                "priority",
                vec!["priority"],
                vec![],
                Some("priority"),
            ),
            (
                json!([{"id":"priority","name":" Fast "}]),
                "priority",
                vec!["priority"],
                vec![("priority", " Fast ")],
                Some("priority"),
            ),
            (
                json!([{"id":" priority ","name":"Fast"}]),
                " priority ",
                vec![" priority "],
                vec![(" priority ", "Fast")],
                Some(" priority "),
            ),
            (json!([]), "priority", vec![], vec![], None),
        ] {
            let models = catalog(
                json!({"slug":"fixture-model","service_tiers":tiers,"default_service_tier":default}),
                None,
            );
            let tier = models[0]
                .extra
                .parameters
                .iter()
                .find(|p| p.name == "service_tier");
            if candidates.is_empty() {
                assert!(tier.is_none());
                continue;
            }
            let tier = tier.unwrap();
            assert_eq!(tier.candidates, candidates);
            assert_eq!(tier.default.as_deref(), expected_default);
            assert_eq!(
                tier.candidate_display_names,
                names
                    .into_iter()
                    .map(|(id, name)| (id.into(), name.into()))
                    .collect()
            );
            for id in &tier.candidates {
                assert_eq!(
                    tier.wire[id].set,
                    vec![crate::model::WireAssignment {
                        path: "service_tier".into(),
                        value: json!(id)
                    }]
                );
            }
        }
        let missing = catalog(
            json!({"slug":"fixture-model","additional_speed_tiers":["priority"]}),
            None,
        );
        assert!(
            missing[0]
                .extra
                .parameters
                .iter()
                .all(|p| p.name != "service_tier")
        );
    }

    #[test]
    fn codex_service_tiers_are_independent_from_reasoning_and_withdraw_explicitly() {
        let initial = catalog(
            json!({"slug":"fixture-model","service_tiers":[{"id":"priority"}],"default_service_tier":"priority","supported_reasoning_levels":[{"effort":"high"}]}),
            None,
        );
        let reasoning = catalog(
            json!({"slug":"fixture-model","parameters":[{"name":"effort","candidates":["low"],"wire":{"low":{"set":[{"path":"reasoning.effort","value":"low"}]}}}]}),
            Some(&initial),
        );
        assert_eq!(reasoning[0].supported_efforts(), ["low"]);
        assert!(
            reasoning[0]
                .extra
                .parameters
                .iter()
                .any(|p| p.name == "service_tier")
        );
        let default_cleared = catalog(
            json!({"slug":"fixture-model","default_service_tier":null}),
            Some(&reasoning),
        );
        let tier = default_cleared[0]
            .extra
            .parameters
            .iter()
            .find(|p| p.name == "service_tier")
            .unwrap();
        assert_eq!(tier.candidates, ["priority"]);
        assert_eq!(tier.default, None);
        let cleared = catalog(
            json!({"slug":"fixture-model","service_tiers":[]}),
            Some(&reasoning),
        );
        assert_eq!(cleared[0].supported_efforts(), ["low"]);
        assert!(
            cleared[0]
                .extra
                .parameters
                .iter()
                .all(|p| p.name != "service_tier")
        );
        let mut merged = initial[0].clone();
        let mut reasoning_only = reasoning[0].clone();
        reasoning_only
            .extra
            .parameters
            .retain(|p| p.name == "effort");
        crate::model::observation::apply_field(
            &mut merged,
            &reasoning_only,
            crate::model::ModelMetadataField::Parameters,
        );
        assert!(
            merged
                .extra
                .parameters
                .iter()
                .any(|p| p.name == "service_tier")
        );
        crate::model::observation::apply_field(
            &mut merged,
            &cleared[0],
            crate::model::ModelMetadataField::ServiceTiers,
        );
        assert_eq!(merged.supported_efforts(), ["low"]);
        assert!(
            merged
                .extra
                .parameters
                .iter()
                .all(|p| p.name != "service_tier")
        );
    }

    #[test]
    fn service_tier_request_is_exact_optional_and_validated_before_io() {
        let (_temp, mut runner) = fixture_for(true);
        runner.model = catalog(json!({"slug":"fixture-model","service_tiers":[{"id":"priority"},{"id":"ultrafast"},{"id":"custom-tier"}],"default_service_tier":"ultrafast","supported_reasoning_levels":[{"effort":"high"}]}), None).remove(0);
        assert!(body(&runner, request()).get("service_tier").is_none());
        for tier in ["priority", "ultrafast", "custom-tier"] {
            let mut request = request();
            request.service_tier = Some(tier.into());
            request.reasoning = Some(crate::completion::ReasoningConfig {
                effort: Some("high".into()),
                summary: None,
            });
            let body = body(&runner, request);
            assert_eq!(body["service_tier"], tier);
            assert_eq!(body["reasoning"]["effort"], "high");
        }
        for tier in ["", "standard", "auto", "Priority", " priority"] {
            let mut request = request();
            request.service_tier = Some(tier.into());
            assert!(matches!(
                runner.prepare_request_body(request, None, &InvocationPurpose::Completion),
                Err(PureError::ConfigError(_))
            ));
        }
        let mut selected = request();
        selected.service_tier = Some("priority".into());
        assert!(matches!(
            runner.prepare_request_body(
                selected,
                None,
                &InvocationPurpose::RemoteCompaction {
                    headers: Default::default(),
                    body: Default::default(),
                }
            ),
            Err(PureError::ConfigError(_))
        ));
        let mut selected = request();
        selected.service_tier = Some("priority".into());
        let summary = crate::completion::summary_request("summarize", selected, "keep facts", None);
        assert!(body(&runner, summary).get("service_tier").is_none());
        runner
            .model
            .extra
            .binding
            .request
            .body
            .insert("service_tier".into(), json!("explicit-raw"));
        assert_eq!(body(&runner, request())["service_tier"], "explicit-raw");
        let mut forged = runner.clone();
        let tier = forged
            .model
            .extra
            .parameters
            .iter_mut()
            .find(|p| p.name == "service_tier")
            .unwrap();
        tier.wire.get_mut("priority").unwrap().set[0].path = "model".into();
        let mut selected = request();
        selected.service_tier = Some("priority".into());
        assert!(matches!(
            forged.prepare_request(selected),
            Err(PureError::ConfigError(_))
        ));
    }
    fn request() -> CompletionRequest {
        CompletionRequest::builder()
            .system_prompt(SystemPrompt::new("trusted"))
            .messages(vec![message(MessageRole::User, "task")])
            .build()
    }
    fn body(runner: &ModelRuntime, request: CompletionRequest) -> serde_json::Value {
        serde_json::Value::Object(
            runner
                .prepare_request_body(request, None, &InvocationPurpose::Completion)
                .unwrap()
                .0
                .body,
        )
    }

    #[test]
    fn siwc_tools_keep_sorted_declarations_and_match_history_results() {
        let (_temp, runner) = fixture();
        let mut request = request();
        let schema = json!({"type":"object","properties":{"q":{"type":"string"}},"required":["q"],"additionalProperties":false});
        request.tools = vec![
            crate::completion::tool_definition_to_spec(
                &pl_agent_tool::ToolDefinition::json("lookup", "lookup", schema).unwrap(),
                crate::completion::ToolCallPolicy::DirectOnly,
            ),
            crate::completion::tool_definition_to_spec(
                &pl_agent_tool::ToolDefinition::grammar("edit", "edit", "lark", "start: WORD")
                    .unwrap(),
                crate::completion::ToolCallPolicy::DirectOnly,
            ),
        ];
        let mut assistant = message(MessageRole::Assistant, "");
        assistant.tool_calls = Some(vec![crate::completion::ToolCallRecord {
            item_id: "item-edit".into(),
            call_id: "call-edit".into(),
            name: "edit".into(),
            kind: ToolCallKind::Custom,
            arguments: json!("payload"),
            caller: None,
        }]);
        assistant
            .tool_calls
            .as_mut()
            .unwrap()
            .push(crate::completion::ToolCallRecord {
                item_id: "item-lookup".into(),
                call_id: "call-lookup".into(),
                name: "lookup".into(),
                kind: ToolCallKind::Function,
                arguments: json!({"q":"task"}),
                caller: None,
            });
        let mut output = message(MessageRole::Tool, "edited");
        output.tool_result = Some(crate::completion::ToolResultRecord {
            data: None,
            item_id: "item-edit".into(),
            call_id: "call-edit".into(),
            name: "edit".into(),
            kind: ToolCallKind::Custom,
        });
        let mut function_output = message(MessageRole::Tool, "found");
        function_output.tool_result = Some(crate::completion::ToolResultRecord {
            data: None,
            item_id: "item-lookup".into(),
            call_id: "call-lookup".into(),
            name: "lookup".into(),
            kind: ToolCallKind::Function,
        });
        request
            .input
            .extend([assistant.into(), output.into(), function_output.into()]);
        let encoded = body(&runner, request);
        assert!(encoded.get("tools").is_none());
        let declarations = &encoded["input"][1];
        // Retain the existing canonical tool-schema ordering, not a new SIWC registry.
        assert_eq!(declarations["tools"][1]["name"], "lookup");
        assert_eq!(declarations["tools"][0]["name"], "edit");

        assert_eq!(encoded["input"][3]["call_id"], "call-edit");
        assert_eq!(encoded["input"][4]["call_id"], "call-lookup");
        assert_eq!(encoded["input"][5]["call_id"], "call-edit");
        assert_eq!(
            encoded["input"][5]["output"],
            json!([{"type":"input_text", "text":"edited"}])
        );
        assert_eq!(encoded["input"][6]["call_id"], "call-lookup");
        assert_eq!(
            encoded["input"][6]["output"],
            json!([{"type":"input_text", "text":"found"}])
        );
        assert!(
            body(
                &runner,
                CompletionRequest::builder()
                    .messages(vec![message(MessageRole::User, "task")])
                    .build()
            )["input"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["type"] != "additional_tools")
        );
    }

    #[test]
    fn siwc_rejects_explicit_parameters_and_all_override_sources_before_io() {
        let (_temp, runner) = fixture();
        let mut temperature = request();
        temperature.temperature = Some(0.1);
        let mut limit = request();
        limit.max_tokens = Some(10);
        for request in [temperature, limit] {
            assert!(
                runner
                    .prepare_request_body(request, None, &InvocationPurpose::Completion)
                    .is_err()
            );
        }
        let mut overrides = vec![
            json!({"store":true}),
            json!({"stream":false}),
            json!({"input":"not-array"}),
            json!({"input":[]}),
            json!({"tools":[{"type":"tool_search"}]}),
            json!({"instructions":"secret-value"}),
        ];
        for field in [
            "background",
            "conversation",
            "max_output_tokens",
            "max_tool_calls",
            "metadata",
            "moderation",
            "multi_agent",
            "prompt",
            "prompt_cache_retention",
            "safety_identifier",
            "temperature",
            "top_logprobs",
            "top_p",
            "truncation",
            "user",
            "previous_response_id",
        ] {
            overrides.push(json!({field:null}));
        }
        for value in overrides {
            let overlay = value.as_object().unwrap().clone();
            let mut fixed = runner.clone();
            fixed.model.extra.binding.request.body = overlay.clone();
            assert!(
                fixed
                    .prepare_request_body(request(), None, &InvocationPurpose::Completion)
                    .is_err(),
                "{value}"
            );
            let mut parameter = runner.clone();
            let wire = crate::model::ParameterWire {
                set: overlay
                    .into_iter()
                    .map(|(path, value)| crate::model::WireAssignment { path, value })
                    .collect(),
                remove: vec![],
            };
            parameter
                .model
                .set_parameters(vec![crate::model::ModelParameter {
                    candidate_display_names: Default::default(),
                    name: "effort".into(),
                    label: None,
                    default: Some("low".into()),
                    candidates: vec!["low".into()],
                    wire: std::collections::BTreeMap::from([("low".into(), wire)]),
                }]);
            let mut selected = request();
            selected.reasoning = Some(crate::completion::ReasoningConfig {
                effort: Some("low".into()),
                summary: None,
            });
            assert!(
                parameter
                    .prepare_request_body(selected, None, &InvocationPurpose::Completion)
                    .is_err(),
                "{value}"
            );
        }
        let mut supported = runner.clone();
        supported
            .model
            .set_parameters(vec![crate::model::ModelParameter {
                candidate_display_names: Default::default(),
                name: "effort".into(),
                label: None,
                default: Some("low".into()),
                candidates: vec!["low".into()],
                wire: std::collections::BTreeMap::from([(
                    "low".into(),
                    crate::model::ParameterWire {
                        set: vec![
                            crate::model::WireAssignment {
                                path: "reasoning.effort".into(),
                                value: json!("low"),
                            },
                            crate::model::WireAssignment {
                                path: "store".into(),
                                value: json!(false),
                            },
                            crate::model::WireAssignment {
                                path: "stream".into(),
                                value: json!(true),
                            },
                        ],
                        remove: vec![],
                    },
                )]),
            }]);
        let mut selected = request();
        selected.reasoning = Some(crate::completion::ReasoningConfig {
            effort: Some("low".into()),
            summary: None,
        });
        assert_eq!(body(&supported, selected)["reasoning"]["effort"], "low");
    }

    #[test]
    fn siwc_rejects_unsupported_tools_without_downgrading_callers_or_native_history() {
        let (_temp, runner) = fixture();
        let mut unsupported_custom = runner.clone();
        unsupported_custom
            .model
            .extra
            .capabilities
            .tools
            .custom_tools = false;
        unsupported_custom
            .model
            .extra
            .capabilities
            .tools
            .freeform_tools = false;
        let mut selected = request();
        selected.tools = vec![crate::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::grammar("edit", "edit", "lark", "start: WORD").unwrap(),
            crate::completion::ToolCallPolicy::DirectOnly,
        )];
        assert!(
            unsupported_custom
                .prepare_request_body(selected, None, &InvocationPurpose::Completion)
                .is_err()
        );
        let mut search_request = request();
        search_request.tools = vec![ToolSpec::WebSearch {
            options: crate::completion::HostedWebSearchOptions::OpenAi {
                external_web_access: false,
                indexed_web_access: None,
                filters: None,
                user_location: None,
                search_context_size: None,
                search_content_types: None,
            },
        }];
        let mut search = runner.clone();
        search.model.extra.capabilities.web_search = true;
        search
            .endpoint
            .service_capabilities
            .web_search
            .hosted_responses = true;
        assert_eq!(
            body(&search, search_request.clone())["tools"][0]["type"],
            "web_search"
        );
        search
            .endpoint
            .service_capabilities
            .web_search
            .hosted_responses = false;
        assert!(
            search
                .prepare_request_body(search_request, None, &InvocationPurpose::Completion)
                .is_err()
        );
        let mut function_patch = request();
        function_patch.tools = vec![crate::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::json("apply_patch", "frozen", json!({"type":"object"}))
                .unwrap(),
            crate::completion::ToolCallPolicy::DirectOnly,
        )];
        let encoded = body(&runner, function_patch);
        assert_eq!(encoded["input"][1]["tools"][0]["type"], "function");
        assert_eq!(
            encoded["input"][1]["tools"][0]["parameters"],
            json!({"type":"object"})
        );
        let mut only_programmatic = crate::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::json("p", "p", json!({"type":"object"})).unwrap(),
            crate::completion::ToolCallPolicy::DirectOnly,
        );
        if let ToolSpec::Function {
            allowed_callers, ..
        } = &mut only_programmatic
        {
            *allowed_callers = vec![crate::completion::ToolCallerMode::Programmatic];
        }
        for tool in [ToolSpec::ProgrammaticToolCalling, only_programmatic] {
            let mut selected = request();
            selected.tools = vec![tool];
            assert!(
                runner
                    .prepare_request_body(selected, None, &InvocationPurpose::Completion)
                    .is_err()
            );
        }
        let mut mixed = crate::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::json("mixed", "mixed", json!({"type":"object"}))
                .unwrap()
                .with_output_schema(json!({"type":"string"}))
                .unwrap(),
            crate::completion::ToolCallPolicy::DirectOnly,
        );
        if let ToolSpec::Function {
            allowed_callers, ..
        } = &mut mixed
        {
            *allowed_callers = vec![
                crate::completion::ToolCallerMode::Direct,
                crate::completion::ToolCallerMode::Programmatic,
            ];
        }
        let mut selected = request();
        selected.tools = vec![mixed];
        assert_eq!(
            body(&runner, selected)["input"][1]["tools"][0]["allowed_callers"],
            json!(["direct", "programmatic"])
        );
        for value in [
            json!({"type":"program","id":"p"}),
            json!({"type":"tool_search_call","id":"s"}),
            json!({"type":"message","role":"system","content":[]}),
            json!({"type":"additional_tools","role":"developer","tools":[]}),
        ] {
            let mut selected = request();
            // Test the opaque input path without introducing a second codec or network bypass.
            selected.input.push(
                crate::completion::ResponsesContextItem {
                    kind: crate::completion::ResponsesContextItemKind::Unknown,
                    value,
                }
                .into(),
            );
            assert!(
                runner
                    .prepare_request_body(selected, None, &InvocationPurpose::Completion)
                    .is_err()
            );
        }
        let mut selected = request();
        let reasoning =
            json!({"type":"reasoning","id":"r","encrypted_content":"opaque","status":"completed"});
        selected.input.push(
            crate::completion::ResponsesContextItem {
                kind: crate::completion::ResponsesContextItemKind::Reasoning,
                value: reasoning.clone(),
            }
            .into(),
        );
        let search = json!({"type":"web_search_call","id":"search","status":"completed",
            "action":{"type":"search","query":"rust","sources":[{"url":"https://example.com"}]},
            "results":[{"text":"search result"}]});
        selected.input.push(
            crate::completion::ResponsesContextItem::from_wire(search)
                .unwrap()
                .into(),
        );
        let encoded = body(&runner, selected);
        assert_eq!(encoded["input"][2], reasoning);
        assert_eq!(
            encoded["input"][3],
            json!({"type":"web_search_call","id":"search",
            "status":"completed","action":{"type":"search","query":"rust"}})
        );
    }

    #[tokio::test]
    async fn siwc_thread_keeps_capacity_metadata_but_does_not_invent_an_output_limit() {
        use pl_model_types::{
            context::{ContextContent, ContextRecord, ContextSnapshot, ContextSource},
            model::{Model, ModelRequest, ToolCallMode},
        };
        let (_temp, mut runner) = fixture();
        runner.model.extra.max_output_tokens = Some(4096);
        if let crate::model::ModelProtocolOptions::Responses(options) =
            &mut runner.model.extra.binding.request.protocol
        {
            options.max_tokens_field = crate::model::ResponsesMaxTokensField::MaxOutputTokens;
        }
        let runtime = crate::runtime::ModelRuntime::bind_with_files(
            "wire",
            runner.endpoint.clone(),
            runner.model.clone(),
            &pl_model_openai_wire::OPENAI_WIRE_CODEC,
            pl_model_openai::adapter::COMPATIBLE_ADAPTER.error_policy,
            &pl_model_openai_wire::files::OpenAiFiles::new(),
        )
        .unwrap();
        assert_eq!(runtime.model().extra.max_output_tokens, Some(4096));
        let model = crate::runtime::ThreadModel::new(runtime, None);
        let mut session = model.open_session().await.unwrap();
        let prepared = session
            .prepare(ModelRequest {
                cache_scope_id: pl_model_types::model::CacheScopeId::for_thread("t"),
                thread_id: "t".into(),
                turn_id: "turn".into(),
                attempt_id: "a".into(),
                context: ContextSnapshot {
                    revision: 1,
                    records: vec![ContextRecord {
                        tool_data: Default::default(),
                        id: "u".into(),
                        turn_id: None,
                        source: ContextSource::User,
                        content: vec![ContextContent::Text {
                            text: "task".into(),
                        }],
                        tool_calls: vec![],
                    }]
                    .into(),
                },
                tools: vec![].into(),
                tool_call_mode: ToolCallMode::Parallel,
                solo_tool_ids: Default::default(),
                committed_private_context: None,
                resources: None,
                cancellation: Default::default(),
                stream: None,
            })
            .await
            .unwrap();
        let metadata: serde_json::Value =
            serde_json::from_str(prepared.request_metadata().unwrap().content()).unwrap();
        assert_eq!(metadata["maxTokens"], serde_json::Value::Null);
        // Preparing must not poll the operation or access the protected storage.
        drop(prepared);
        session.close().await.unwrap();
    }

    #[test]
    fn codex_responses_lite_wire_headers_include_verbosity_and_tool_ids() {
        let (_temp, mut runner) = fixture();
        runner.model = pl_model_openai::bundled_definition()
            .unwrap()
            .models
            .into_iter()
            .find(|model| model.base.slug == "gpt-6.3-astra")
            .expect("bundled gpt-6.3-astra");
        let mut req = request();
        req.parallel_tool_calls = true;
        req.reasoning = Some(crate::completion::ReasoningConfig {
            effort: Some("medium".into()),
            summary: Some(crate::completion::ReasoningSummary::Auto),
        });
        req.tools = vec![crate::completion::tool_definition_to_spec(
            &pl_agent_tool::ToolDefinition::json(
                "lookup",
                "lookup",
                json!({"type":"object","properties":{"q":{"type":"string"}},"additionalProperties":false}),
            )
            .unwrap(),
            crate::completion::ToolCallPolicy::DirectOnly,
        )];

        let (prepared_first, _) = runner
            .prepare_request_body(
                req.clone(),
                Some("thread-cache-key"),
                &InvocationPurpose::Completion,
            )
            .unwrap();
        let (prepared_second, _) = runner
            .prepare_request_body(
                req.clone(),
                Some("thread-cache-key"),
                &InvocationPurpose::Completion,
            )
            .unwrap();
        let (prepared_other_thread, _) = runner
            .prepare_request_body(
                req.clone(),
                Some("other-thread-cache-key"),
                &InvocationPurpose::Completion,
            )
            .unwrap();
        let (prepared_ephemeral_first, _) = runner
            .prepare_request_body(req.clone(), None, &InvocationPurpose::Completion)
            .unwrap();
        let (prepared_ephemeral_second, _) = runner
            .prepare_request_body(req.clone(), None, &InvocationPurpose::Completion)
            .unwrap();

        assert!(
            prepared_first.extra_headers.iter().any(|(name, value)| {
                name == "x-openai-internal-codex-responses-lite" && value == "true"
            }),
            "expected responses-lite header on ChatGPT gpt-6.3-astra"
        );
        let body = serde_json::Value::Object(prepared_first.body.clone());
        let body_second = serde_json::Value::Object(prepared_second.body);
        let body_other_thread = serde_json::Value::Object(prepared_other_thread.body);
        let body_ephemeral_first = serde_json::Value::Object(prepared_ephemeral_first.body);
        let body_ephemeral_second = serde_json::Value::Object(prepared_ephemeral_second.body);
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert_eq!(body["parallel_tool_calls"], json!(false));
        assert_eq!(body["reasoning"]["context"], json!("all_turns"));
        assert!(
            body["reasoning"].get("summary").is_none(),
            "default_reasoning_summary=none should omit default Auto summary"
        );
        assert_eq!(body["text"]["verbosity"], json!("low"));
        let at_id = body["input"][1]["id"]
            .as_str()
            .expect("additional_tools id in responses-lite");
        assert!(at_id.starts_with("at_"), "unexpected id: {at_id}");
        assert_eq!(
            body["input"][1]["id"], body_second["input"][1]["id"],
            "additional_tools id must be deterministic for the same prompt_cache_key"
        );
        assert_ne!(
            body["input"][1]["id"], body_other_thread["input"][1]["id"],
            "additional_tools id must stay distinct across threads"
        );
        assert_ne!(
            body_ephemeral_first["input"][1]["id"], body_ephemeral_second["input"][1]["id"],
            "additional_tools id without prompt_cache_key must not collide across requests"
        );

        // Standard OpenAI API (non-ChatGPT) with the exact same bundled gpt-6.3-astra model
        // must NOT leak Codex Responses Lite defaults (`verbosity: low`, `summary: none`,
        // `parallel_tool_calls: false`, `reasoning.context`, `additional_tools`, or lite header).
        let (_temp_std, mut standard_api) = fixture_for(false);
        standard_api.endpoint.authorization = None;
        standard_api.model = pl_model_openai::bundled_definition()
            .unwrap()
            .models
            .into_iter()
            .find(|model| model.base.slug == "gpt-6.3-astra")
            .expect("bundled gpt-6.3-astra");
        let (std_prepared, _) = standard_api
            .prepare_request_body(req.clone(), None, &InvocationPurpose::Completion)
            .unwrap();
        assert!(
            std_prepared.extra_headers.is_empty(),
            "standard OpenAI API must not send Codex Responses Lite headers: {:?}",
            std_prepared.extra_headers
        );
        let std_body = serde_json::Value::Object(std_prepared.body);
        assert_eq!(std_body["parallel_tool_calls"], json!(true));
        assert!(
            std_body.get("text").is_none(),
            "standard OpenAI API must not force text.verbosity=low: {std_body}"
        );
        assert!(
            std_body["reasoning"].get("context").is_none(),
            "standard OpenAI API must not emit reasoning.context: {std_body}"
        );
        assert_eq!(
            std_body["reasoning"]["summary"],
            json!("auto"),
            "standard OpenAI API must retain standard Auto reasoning summary"
        );
        assert!(
            std_body["input"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item.get("type").and_then(serde_json::Value::as_str)
                    != Some("additional_tools")),
            "standard OpenAI API must not wrap tools into additional_tools"
        );

        // Non-ChatGPT reasoning model with include_encrypted_reasoning=false must not send
        // `include` or the Codex Responses Lite header.
        let (_temp2, mut compat) = fixture_for(false);
        compat.endpoint.authorization = None;
        compat.model.extra.capabilities.reasoning = true;
        compat.model.base.use_responses_lite = None;
        if let crate::model::ModelProtocolOptions::Responses(options) =
            &mut compat.model.extra.binding.request.protocol
        {
            options.include_encrypted_reasoning = false;
        }
        let (compat_prepared, _) = compat
            .prepare_request_body(request(), None, &InvocationPurpose::Completion)
            .unwrap();
        assert!(compat_prepared.extra_headers.is_empty());
        assert!(compat_prepared.body.get("include").is_none());
    }

    #[test]
    fn responses_incomplete_interrupted_completes_and_max_output_tokens_maps_to_output_limit() {
        use pl_model_wire::completion::stream::event::ModelStreamEvent;
        use pl_model_wire::provider_error::{
            ErrorObservedAt, ObservedRetry, ProviderErrorContext, ProviderErrorEntry,
            StreamFrameContext,
        };
        use pl_model_wire::wire_codec::WireCodec;
        use pl_protocol::{ProviderFailureKind, ProviderFailureStage};

        let empty_body = serde_json::Map::new();
        let make_context = || StreamFrameContext {
            policy: pl_model_openai::adapter::ADAPTER.error_policy,
            entry: ProviderErrorEntry::Sse,
            event_name: Some("response.incomplete"),
            wire_api: crate::protocol::WireApi::Responses,
            endpoint: None,
            failure: ProviderErrorContext {
                stage: ProviderFailureStage::Stream,
                request_id: Some("req_test"),
                http_status: None,
                observed_at: ErrorObservedAt::now(),
                header_retry: ObservedRetry::Absent,
                redact: &str::to_owned,
            },
        };

        // 1. interrupted -> normal completion (Codex parity)
        let mut decoder = pl_model_openai_wire::OPENAI_WIRE_CODEC
            .new_stream_decoder(crate::protocol::WireApi::Responses, &empty_body);
        let interrupted = serde_json::to_string(&json!({
            "type": "response.incomplete",
            "response": {
                "id": "resp_int",
                "status": "incomplete",
                "incomplete_details": { "reason": "interrupted" },
                "output": [
                    {
                        "type": "message",
                        "id": "msg_1",
                        "status": "completed",
                        "role": "assistant",
                        "content": [{ "type": "output_text", "text": "partial ok" }]
                    }
                ],
                "usage": { "input_tokens": 10, "output_tokens": 5, "total_tokens": 15 }
            }
        }))
        .unwrap();
        let frame = decoder.decode_frame(&interrupted, &make_context()).unwrap();
        assert!(frame.reached_terminal);
        assert!(
            frame
                .events
                .iter()
                .any(|event| matches!(event, ModelStreamEvent::Completed { .. })),
            "interrupted incomplete must emit Completed: {:?}",
            frame.events
        );
        assert!(
            !frame
                .events
                .iter()
                .any(|event| matches!(event, ModelStreamEvent::Failed { .. }))
        );

        // 2. max_output_tokens -> ProviderFailureKind::OutputLimit
        let mut decoder = pl_model_openai_wire::OPENAI_WIRE_CODEC
            .new_stream_decoder(crate::protocol::WireApi::Responses, &empty_body);
        let max_out = serde_json::to_string(&json!({
            "type": "response.incomplete",
            "response": {
                "id": "resp_max",
                "status": "incomplete",
                "incomplete_details": { "reason": "max_output_tokens" }
            }
        }))
        .unwrap();
        let frame = decoder.decode_frame(&max_out, &make_context()).unwrap();
        assert!(frame.reached_terminal);
        let failure = frame
            .events
            .iter()
            .find_map(|event| match event {
                ModelStreamEvent::Failed { failure } => Some(failure),
                _ => None,
            })
            .expect("max_output_tokens must emit Failed");
        assert_eq!(failure.kind, ProviderFailureKind::OutputLimit);
        assert!(!failure.retry.is_retryable());
    }

    #[test]
    fn responses_incomplete_interrupted_commits_only_completed_items_and_discards_partial_tools() {
        use crate::stream::StreamCompletionAccumulator;
        use pl_model_wire::completion::stream::replay::ReplayUpdate;
        use pl_model_wire::provider_error::{
            ErrorObservedAt, ObservedRetry, ProviderErrorContext, ProviderErrorEntry,
            StreamFrameContext,
        };
        use pl_model_wire::wire_codec::WireCodec;
        use pl_protocol::ProviderFailureStage;

        let empty_body = serde_json::Map::new();
        let make_context = |event_name| StreamFrameContext {
            policy: pl_model_openai::adapter::ADAPTER.error_policy,
            entry: ProviderErrorEntry::Sse,
            event_name: Some(event_name),
            wire_api: crate::protocol::WireApi::Responses,
            endpoint: None,
            failure: ProviderErrorContext {
                stage: ProviderFailureStage::Stream,
                request_id: Some("req_mixed_int"),
                http_status: None,
                observed_at: ErrorObservedAt::now(),
                header_retry: ObservedRetry::Absent,
                redact: &str::to_owned,
            },
        };

        let mut decoder = pl_model_openai_wire::OPENAI_WIRE_CODEC
            .new_stream_decoder(crate::protocol::WireApi::Responses, &empty_body);
        let mut accumulator = StreamCompletionAccumulator::new(None);

        let frames = [
            (
                "response.output_item.added",
                json!({
                    "type": "response.output_item.added",
                    "output_index": 2,
                    "item": {
                        "type": "function_call",
                        "id": "fc_partial",
                        "call_id": "call_partial",
                        "name": "exec_command",
                        "status": "in_progress",
                        "arguments": ""
                    }
                }),
            ),
            (
                "response.function_call_arguments.delta",
                json!({
                    "type": "response.function_call_arguments.delta",
                    "output_index": 2,
                    "item_id": "fc_partial",
                    "call_id": "call_partial",
                    "delta": "{\"cmd\":\"ls"
                }),
            ),
            (
                "response.incomplete",
                json!({
                    "type": "response.incomplete",
                    "response": {
                        "id": "resp_mixed_int",
                        "status": "incomplete",
                        "incomplete_details": { "reason": "interrupted" },
                        "output": [
                            {
                                "type": "message",
                                "id": "msg_done",
                                "status": "completed",
                                "role": "assistant",
                                "content": [{ "type": "output_text", "text": "completed text" }]
                            },
                            {
                                "type": "function_call",
                                "id": "fc_done",
                                "call_id": "call_done",
                                "name": "read_file",
                                "status": "completed",
                                "arguments": "{\"path\":\"README.md\"}"
                            },
                            {
                                "type": "function_call",
                                "id": "fc_partial",
                                "call_id": "call_partial",
                                "name": "exec_command",
                                "status": "incomplete",
                                "arguments": "{\"cmd\":\"ls"
                            },
                            {
                                "type": "message",
                                "id": "msg_in_progress",
                                "status": "in_progress",
                                "role": "assistant",
                                "content": [{ "type": "output_text", "text": "halfway..." }]
                            }
                        ],
                        "usage": { "input_tokens": 12, "output_tokens": 8, "total_tokens": 20 }
                    }
                }),
            ),
        ];

        let mut replay_output_ids = Vec::new();
        for (event_name, payload) in frames {
            let raw = serde_json::to_string(&payload).unwrap();
            let decoded = decoder
                .decode_frame(&raw, &make_context(event_name))
                .unwrap();
            for event in decoded.events {
                if let pl_model_wire::completion::stream::event::ModelStreamEvent::Replay(
                    ReplayUpdate::Output { ref items },
                ) = event
                {
                    replay_output_ids.extend(
                        items
                            .iter()
                            .filter_map(|item| item.get("id").and_then(serde_json::Value::as_str))
                            .map(str::to_owned),
                    );
                }
                for normalized in accumulator.normalize(event).unwrap() {
                    accumulator.apply_normalized(normalized).unwrap();
                }
            }
        }

        let response = accumulator.finish().unwrap();
        assert_eq!(response.content.as_deref(), Some("completed text"));
        assert_eq!(
            response.tool_calls.len(),
            1,
            "only completed tool calls may become executable: {:?}",
            response.tool_calls
        );
        assert_eq!(response.tool_calls[0].call_id, "call_done");
        assert_eq!(replay_output_ids, vec!["msg_done", "fc_done"]);
    }

    #[test]
    fn host_call_omits_max_tokens_on_chatgpt_subscription_routes() {
        let (_temp_cgpt, mut cgpt_runner) = fixture_for(true);
        cgpt_runner.model.extra.max_output_tokens = Some(16_384);
        let cgpt_route = crate::config::ResolvedModelRoute {
            billing_context: cgpt_runner.billing_context.clone(),
            role: crate::config::AgentRoleId::new("main").unwrap(),
            account_id: crate::config::AccountId::new("cgpt").unwrap(),
            endpoint: cgpt_runner.endpoint.clone(),
            model: cgpt_runner.model.clone(),
            context: cgpt_runner.context().clone(),
            effort: None,
            service_tier: None,
            remote_compaction_policy: crate::config::RemoteCompactionPolicy::Auto,
            compaction_mode: crate::config::ResolvedCompactionMode::TextSummary,
        };
        assert_eq!(
            crate::runtime::ModelTurnRequest::from_route(&cgpt_route).max_tokens(),
            None
        );

        let (_temp_api, mut api_runner) = fixture_for(false);
        api_runner.endpoint.authorization = None;
        api_runner.model.extra.max_output_tokens = Some(16_384);
        let api_route = crate::config::ResolvedModelRoute {
            billing_context: api_runner.billing_context.clone(),
            role: crate::config::AgentRoleId::new("main").unwrap(),
            account_id: crate::config::AccountId::new("api").unwrap(),
            endpoint: api_runner.endpoint.clone(),
            model: api_runner.model.clone(),
            context: api_runner.context().clone(),
            effort: None,
            service_tier: None,
            remote_compaction_policy: crate::config::RemoteCompactionPolicy::Auto,
            compaction_mode: crate::config::ResolvedCompactionMode::TextSummary,
        };
        assert_eq!(
            crate::runtime::ModelTurnRequest::from_route(&api_route).max_tokens(),
            Some(16_384)
        );
    }
}
