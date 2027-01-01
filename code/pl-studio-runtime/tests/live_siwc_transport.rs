//! Opt-in transport checks. Run with `--ignored --test-threads=1` and either
//! `--skip openai_api::` (subscription) or `openai_api::` (official API key).
//! Only synthetic inputs and one local, side-effect-free function are exposed to the model.
//! The subscriber collects counts and byte sizes, never headers, request bodies or answers.

#[path = "support/live_siwc.rs"]
mod live_siwc;

use std::{
    num::NonZeroU32,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use pl_model::{
    completion::{
        CompletionRequest, CompletionResponse, Message, MessageContent, MessageRole,
        ReasoningConfig, ReasoningSummary, ToolCall, ToolCallKind, ToolCallerMode,
        ToolResultRecord, ToolSpec, stream::event::ModelStreamEvent,
    },
    config::{
        AccountConfig, AccountId, AccountTemplateId, AgentModelConfig, AgentRoleId,
        ModelRouteConfig, ReasoningEffort, ResolvedModelRoute,
    },
    protocol::ConnectionMode,
    runtime::{
        ModelInvocationContext, ModelRuntime, ModelSession, PromptCacheScope, RunBudget, from_route,
    },
};
use pl_protocol::{
    ProviderFailure, ProviderFailureKind, ProviderFailureStage, ProviderRecovery, RetryDisposition,
};
use tokio_util::sync::CancellationToken;
use tracing::{
    Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{Layer, prelude::*};

const MODEL: &str = "gpt-6-luna";

#[tokio::test]
#[ignore = "uses the selected ChatGPT subscription"]
async fn text_continuation_and_history_replacement() -> Result<()> {
    let live = Live::start(ConnectionMode::WebSocket, 4).await?;
    let mut request = prompt(
        "This is a synthetic memory check. Keep the marker PLUM72 for the following two questions. \
         Do not include the marker in this first answer. Reply only OK.",
    );
    live.answer(&mut request, "full", "OK").await?;
    request
        .input
        .push(user("Reply only with the marker.").into());
    live.answer(&mut request, "incremental", "PLUM72").await?;
    request
        .input
        .push(user("Repeat the marker, nothing else.").into());
    live.answer(&mut request, "incremental", "PLUM72").await?;
    live.answer(&mut prompt("Reply only MINT83."), "full", "MINT83")
        .await?;
    live.close().await
}

#[tokio::test]
#[ignore = "uses the selected ChatGPT subscription"]
async fn tool_output_continues_on_the_same_socket() -> Result<()> {
    let live = Live::start(ConnectionMode::WebSocket, 2).await?;
    let mut request = prompt("Call read_sample once. Then reply with only the string returned.");
    request.tools = vec![sample_tool()];
    let first = live.complete(&mut request, "full", false).await?;
    ensure!(first.tool_calls.len() == 1, "expected one function call");
    let call = &first.tool_calls[0];
    ensure!(call.name == "read_sample", "unexpected function");
    request
        .input
        .push(sample_tool_result(call, "LIME49").into());
    live.answer(&mut request, "incremental", "LIME49").await?;
    live.close().await
}

#[tokio::test]
#[ignore = "uses the selected ChatGPT subscription"]
async fn stop_after_output_then_resume_from_committed_history() -> Result<()> {
    let live = Live::start(ConnectionMode::WebSocket, 3).await?;
    let mut request = prompt("Remember marker PEAR52. Reply only OK.");
    live.answer(&mut request, "full", "OK").await?;
    let mut interrupted = request.clone();
    interrupted
        .input
        .push(user("List the numbers from 1 to 300, one per line.").into());
    let stop = CancellationToken::new();
    let context = live
        .context()
        .with_cancellation(Some(stop.clone()))
        .with_stream_observer(move |_, event| {
            if matches!(event, ModelStreamEvent::BlockDelta { delta, .. } if !delta.is_empty()) {
                stop.cancel();
            }
        });
    let failed = live
        .runtime
        .complete(interrupted, context)
        .await
        .err()
        .context("expected cancellation")?;
    ensure!(
        failed.is_cancelled(),
        "interruption did not cancel the request"
    );
    live.frames.check("incremental")?;
    request
        .input
        .push(user("Reply only with the marker.").into());
    live.answer(&mut request, "full", "PEAR52").await?;
    live.close().await
}

#[tokio::test]
#[ignore = "interrupts a real subscription stream and its single replay"]
async fn sent_request_times_out_after_replay_budget() -> Result<()> {
    let live = Live::start(ConnectionMode::WebSocket, 4).await?;
    let mut request = prompt("Remember marker APPLE79. Reply only OK.");
    live.answer(&mut request, "full", "OK").await?;

    // Leave time for the local pump to submit the frame. The short deadline
    // also bounds sending, so prove both failures were in the response stream.
    let mut route = live.route.clone();
    route.response_idle_timeout = Some(Duration::from_millis(25));
    let impatient = from_route(&route)?.with_run_budget(live.budget.clone());
    let mut interrupted = request.clone();
    interrupted.input.push(user("Reply only READY.").into());
    let failed = impatient
        .complete(interrupted, live.context())
        .await
        .err()
        .context("expected stream interruption")?;
    let failure = failed
        .source
        .provider_failure_ref()
        .context("expected provider timeout")?;
    ensure!(
        !failed.is_cancelled()
            && failure.kind == ProviderFailureKind::Transport
            && failure.context.stage == ProviderFailureStage::Stream
            && failure
                .sources()
                .any(|source| source.is::<tokio::time::error::Elapsed>()),
        "expected a post-send stream deadline, got {:?} {:?}, settlements={}",
        failure.kind,
        failure.context.stage,
        failed.settlements.len()
    );
    live.frames.check_retry()?;
    let [initial, replay] = failed.settlements.as_slice() else {
        anyhow::bail!("expected the initial send and one full-context replay");
    };
    let initial = pl_model::runtime::model_saved_sub_attempt_receipt(initial)?;
    let replay = pl_model::runtime::model_saved_sub_attempt_receipt(replay)?;
    ensure!(
        initial.logical_request_id == replay.logical_request_id
            && (initial.generation, replay.generation) == (0, 1)
            && [initial, replay].iter().all(|receipt| {
                receipt.provider_failure.as_ref().is_some_and(|f| {
                    f.kind == ProviderFailureKind::Transport
                        && f.context.stage == ProviderFailureStage::Stream
                })
            }),
        "expected two ordered stream failures for one request"
    );
    request
        .input
        .push(user("Reply only with the marker.").into());
    live.answer(&mut request, "full", "APPLE79").await?;
    live.close().await
}

#[tokio::test]
#[ignore = "uses the selected ChatGPT subscription"]
async fn explicit_http_keeps_the_full_history() -> Result<()> {
    let live = Live::start(ConnectionMode::Http, 2).await?;
    let mut request = prompt("Remember marker BERRY31. Reply only OK.");
    live.answer(&mut request, "http_full", "OK").await?;
    request
        .input
        .push(user("Reply only with the marker.").into());
    live.answer(&mut request, "http_full", "BERRY31").await?;
    live.close().await
}

#[tokio::test]
#[ignore = "injects one pre-connect failure; all generations use the selected ChatGPT subscription"]
async fn pre_connect_failure_uses_http_during_session_cooldown() -> Result<()> {
    let mut live = Live::start(ConnectionMode::WebSocket, 4).await?;
    // The first check admits preparation; the next guards the WS dial. Nothing has
    // been sent. Inject only there, leaving the real HTTPS fallback untouched.
    let checks = AtomicUsize::new(0);
    live.runtime = live.runtime.with_request_admission(Arc::new(move || {
        if checks.fetch_add(1, Ordering::Relaxed) == 1 {
            let mut failure = ProviderFailure::new(
                ProviderFailureKind::Transport,
                "controlled unavailable upgrade",
                RetryDisposition::Permanent,
            );
            failure.context.stage = ProviderFailureStage::Handshake;
            failure.context.recovery = ProviderRecovery::HttpFallback;
            return Err(failure.into());
        }
        Ok(())
    }));
    let mut request = prompt("Remember marker FIG67. Reply only OK.");
    let response = live.complete(&mut request, "http_full", true).await?;
    check_answer(&response, "OK")?;
    request
        .input
        .push(user("Reply only with the marker.").into());
    live.answer(&mut request, "http_full", "FIG67").await?;
    live.session.close().await.context("close HTTP session")?;
    live.session = ModelSession::default();
    request
        .input
        .push(user("Repeat the marker, nothing else.").into());
    live.answer(&mut request, "full", "FIG67").await?;
    live.close().await
}

#[tokio::test]
#[ignore = "uses the selected ChatGPT subscription for a turn and native compaction"]
async fn native_compaction_uses_only_the_incremental_trigger() -> Result<()> {
    let live = Live::start(ConnectionMode::WebSocket, 2).await?;
    let mut request = prompt("Remember the synthetic project title Lilac. Reply only OK.");
    live.answer(&mut request, "full", "OK").await?;
    let checkpoint = live
        .runtime
        .compaction()
        .context("expected native compaction")?
        .checkpoint(request, live.context())
        .await
        .map_err(|failure| {
            anyhow::anyhow!(
                "native checkpoint failed after {} submissions",
                failure.settlements.len()
            )
        })?;
    live.frames.check("incremental")?;
    ensure!(checkpoint.item.is_compaction(), "missing native checkpoint");
    live.close().await
}

mod openai_api {
    use super::*;

    #[tokio::test]
    #[ignore = "requires explicit OpenAI API Key authorization and paid API calls"]
    async fn websocket_continues_tool_output_and_text() -> Result<()> {
        let live = Live::start_openai_api(ConnectionMode::WebSocket, 3)?;
        let mut request = with_low_effort(prompt(
            "Remember the synthetic marker ORBIT64. Call read_sample once, then reply with only the returned value.",
        ));
        request.tools = vec![sample_tool()];
        let first = live.complete(&mut request, "full", false).await?;
        ensure!(first.tool_calls.len() == 1, "expected one function call");
        let call = &first.tool_calls[0];
        ensure!(call.name == "read_sample", "unexpected function");
        request
            .input
            .push(sample_tool_result(call, "SAGE28").into());
        live.answer(&mut request, "incremental", "SAGE28").await?;
        request
            .input
            .push(user("Reply only with the remembered marker.").into());
        live.answer(&mut request, "incremental", "ORBIT64").await?;

        live.close().await
    }

    #[tokio::test]
    #[ignore = "requires explicit OpenAI API Key authorization and paid API calls"]
    async fn http_sends_complete_history() -> Result<()> {
        let http_live = Live::start_openai_api(ConnectionMode::Http, 2)?;
        let mut http = with_low_effort(prompt(
            "Remember the synthetic marker CLOUD41. Reply only OK.",
        ));
        http_live.answer(&mut http, "http_full", "OK").await?;
        http.input
            .push(user("Reply only with the remembered marker.").into());
        http_live.answer(&mut http, "http_full", "CLOUD41").await?;
        http_live.close().await
    }
}

struct Live {
    route: ResolvedModelRoute,
    budget: RunBudget,
    scope: PromptCacheScope,
    runtime: ModelRuntime,
    session: ModelSession,
    frames: Frames,
    _trace: tracing::subscriber::DefaultGuard,
}

impl Live {
    async fn start(mode: ConnectionMode, limit: u32) -> Result<Self> {
        ensure!(
            std::env::var("ANYWORK_LIVE_SIWC").as_deref() == Ok("1"),
            "SIWC live observation not authorized"
        );
        ensure!(
            std::env::var("ANYWORK_LIVE_LUNA_MODEL_ID").as_deref() == Ok(MODEL),
            "select gpt-6-luna"
        );
        let id = AccountId::new(std::env::var("ANYWORK_LIVE_LUNA_ACCOUNT_ID")?)
            .ok()
            .context("invalid selected account")?;
        let mut account = live_siwc::installed_account(&id)?;
        ensure!(
            account.uses_chatgpt_subscription(),
            "requires a ChatGPT subscription"
        );
        live_siwc::prepare_account(&mut account).await?;
        account
            .commit_chatgpt_catalog_overlay()
            .ok()
            .context("publish selected inventory")?;
        // Change only the transient copy. Remove the override to test the actual default.
        if let Some(entry) = account.catalog.models.get_mut(MODEL) {
            entry.connection = None;
        }
        if mode == ConnectionMode::Http {
            account
                .set_model_connection_mode(MODEL, mode)
                .ok()
                .context("select HTTP")?;
        }
        Self::bind(id, account, mode, limit, None)
    }

    fn start_openai_api(mode: ConnectionMode, limit: u32) -> Result<Self> {
        ensure!(
            std::env::var("ANYWORK_LIVE_OPENAI_API").as_deref() == Ok("1"),
            "OpenAI API live observation not authorized"
        );
        ensure!(
            std::env::var_os("OPENAI_API_KEY").is_some(),
            "OPENAI_API_KEY is required"
        );
        let catalog =
            pl_model::config::builtin_account_catalog().context("load official account catalog")?;
        let official_template_id =
            AccountTemplateId::new("openai").context("invalid official template id")?;
        let template = catalog
            .templates
            .into_iter()
            .find(|template| template.id == official_template_id)
            .context("missing official OpenAI account template")?;
        let mut account = template.account;
        account.bearer_token = None;
        account.bearer_token_env = Some("OPENAI_API_KEY".into());
        if mode == ConnectionMode::Http {
            account
                .set_model_connection_mode(MODEL, mode)
                .ok()
                .context("select official HTTP transport")?;
        }
        let id = AccountId::new("live-openai-api")?;
        let live = Self::bind(id, account, mode, limit, Some(ReasoningEffort::new("low")))?;
        ensure!(
            live.route.endpoint.base_url == "https://api.openai.com/v1"
                && live.route.endpoint.chatgpt_subscription().is_none(),
            "resolved route is not the official OpenAI API endpoint"
        );
        ensure!(
            live.route
                .effort
                .as_ref()
                .is_some_and(|effort| effort.as_str() == "low"),
            "expected low reasoning effort"
        );
        Ok(live)
    }

    fn bind(
        id: AccountId,
        account: AccountConfig,
        mode: ConnectionMode,
        limit: u32,
        effort: Option<ReasoningEffort>,
    ) -> Result<Self> {
        let config = AgentModelConfig {
            accounts: [(id.clone(), account)].into(),
            routes: Default::default(),
        };
        let route = config
            .resolve_route(
                AgentRoleId::new("main")?,
                &ModelRouteConfig {
                    account_id: id,
                    model_id: MODEL.into(),
                    effort,
                },
            )
            .ok()
            .context("resolve live model")?;
        ensure!(
            route.model.spec.binding.default_connection_mode == mode,
            "wrong effective transport"
        );
        let budget = RunBudget::new(NonZeroU32::new(limit), None);
        let runtime = from_route(&route)
            .ok()
            .context("bind live runtime")?
            .with_run_budget(budget.clone());
        let frames = Frames::default();
        let trace =
            tracing::subscriber::set_default(tracing_subscriber::registry().with(frames.clone()));
        Ok(Self {
            route,
            budget,
            scope: PromptCacheScope::auxiliary(&uuid::Uuid::now_v7().to_string(), "live-siwc"),
            runtime,
            session: ModelSession::default(),
            frames,
            _trace: trace,
        })
    }

    async fn answer(&self, request: &mut CompletionRequest, mode: &str, text: &str) -> Result<()> {
        let response = self.complete(request, mode, false).await?;
        check_answer(&response, text)
    }

    async fn complete(
        &self,
        request: &mut CompletionRequest,
        mode: &str,
        fallback: bool,
    ) -> Result<CompletionResponse> {
        if self.route.endpoint.chatgpt_subscription().is_none() {
            ensure!(
                request
                    .reasoning
                    .as_ref()
                    .and_then(|reasoning| reasoning.effort.as_deref())
                    == Some("low"),
                "API CompletionRequest must explicitly set reasoning.effort=low"
            );
        }
        let response = tokio::time::timeout(
            Duration::from_secs(90),
            self.runtime.complete(request.clone(), self.context()),
        )
        .await
        .context("live inference deadline")?
        .map_err(|failure| {
            let detail = failure
                .source
                .provider_failure_ref()
                .map(|f| (f.kind, f.context.stage, f.http_status));
            let stage = match failure.source.as_ref() {
                pl_protocol::PureError::ConfigError(_) => "configuration",
                pl_protocol::PureError::Protocol(_) => "protocol",
                pl_protocol::PureError::Provider(_) => "provider",
                _ if failure.is_cancelled() => "cancelled",
                _ => "local",
            };
            anyhow::anyhow!(
                "live inference failed: {stage} {detail:?}, settlements={}",
                failure.settlements.len()
            )
        })?;
        self.frames.check(mode)?;
        let stats = &response.orchestration;
        let observation = response
            .model_observation
            .as_ref()
            .context("missing model receipt")?;
        ensure!(
            observation.sent_model == MODEL
                && observation
                    .reported_model
                    .as_deref()
                    .is_some_and(|actual| actual == MODEL || actual.starts_with("gpt-6-luna-")),
            "unexpected model receipt"
        );
        eprintln!(
            "model={} attempts={} continued={} fallbacks={}",
            observation.reported_model.as_deref().unwrap_or_default(),
            stats.transport_attempts,
            stats.continuation_used,
            stats.http_fallbacks
        );
        ensure!(
            stats.continuation_used == u64::from(mode == "incremental"),
            "unexpected continuation receipt"
        );
        ensure!(
            stats.http_fallbacks == u64::from(fallback),
            "unexpected fallback count"
        );
        ensure!(stats.transport_attempts == 1, "unexpected retry count");
        let isolation = pl_model::runtime::binding_cache_namespace(
            self.runtime.account_id(),
            self.runtime.endpoint(),
        );
        request
            .append_response_from(&response, Some(&isolation))
            .ok()
            .context("append completed response")?;
        Ok(response)
    }

    fn context(&self) -> ModelInvocationContext {
        ModelInvocationContext::new(self.session.clone())
            .with_prompt_cache_scope(self.scope.clone())
    }

    async fn close(self) -> Result<()> {
        self.session
            .close()
            .await
            .context("close live model session")
    }
}

fn check_answer(response: &CompletionResponse, expected: &str) -> Result<()> {
    ensure!(
        response.content.as_deref().map(str::trim) == Some(expected),
        "unexpected answer"
    );
    Ok(())
}

fn prompt(text: &str) -> CompletionRequest {
    CompletionRequest::builder()
        .messages(vec![user(text)])
        .build()
}

fn sample_tool() -> ToolSpec {
    ToolSpec::Function {
        name: "read_sample".into(),
        description: "Return a fixed sample string.".into(),
        input_schema: serde_json::json!({"type":"object","properties":{},"additionalProperties":false}),
        allowed_callers: vec![ToolCallerMode::Direct],
        output_schema: None,
    }
}

fn sample_tool_result(call: &ToolCall, text: &str) -> Message {
    Message {
        role: MessageRole::Tool,
        tool_result: Some(ToolResultRecord {
            item_id: call.id.clone(),
            call_id: call.call_id.clone(),
            name: call.name.clone(),
            kind: ToolCallKind::Function,
            data: None,
        }),
        ..user(text)
    }
}

fn with_low_effort(mut request: CompletionRequest) -> CompletionRequest {
    request.reasoning = Some(ReasoningConfig {
        effort: Some("low".into()),
        summary: Some(ReasoningSummary::Enabled),
    });
    request
}

fn user(text: &str) -> Message {
    Message {
        role: MessageRole::User,
        content: MessageContent::text(text),
        presentation: Default::default(),
        reasoning_content: None,
        tool_calls: None,
        tool_result: None,
        metadata: Default::default(),
    }
}

#[derive(Clone, Default)]
struct Frames(Arc<Mutex<Vec<Frame>>>);

#[derive(Default)]
struct Frame {
    mode: String,
    bytes: u64,
    items: u64,
    context_items: u64,
}

impl Frames {
    fn check(&self, expected: &str) -> Result<()> {
        let frames = std::mem::take(&mut *self.0.lock().unwrap());
        ensure!(
            frames.len() == 1,
            "expected a single payload, saw {}",
            frames.len()
        );
        let frame = &frames[0];
        eprintln!(
            "transport={} bytes={} items={}/{}",
            frame.mode, frame.bytes, frame.items, frame.context_items
        );
        ensure!(
            frame.mode == expected && frame.bytes > 0,
            "expected {expected}"
        );
        if expected == "incremental" {
            ensure!(
                frame.items == 1 && frame.items < frame.context_items,
                "history was retransmitted"
            );
        } else if expected == "full" || expected == "http_full" {
            ensure!(
                frame.items > 0 && frame.items == frame.context_items,
                "missing history"
            );
        }
        Ok(())
    }

    fn check_retry(&self) -> Result<()> {
        let frames = std::mem::take(&mut *self.0.lock().unwrap());
        let [initial, replay] = frames.as_slice() else {
            anyhow::bail!("expected initial send and one replay, saw {}", frames.len());
        };
        eprintln!(
            "timeout: initial={} {}/{}, replay={} {}/{}",
            initial.mode,
            initial.items,
            initial.context_items,
            replay.mode,
            replay.items,
            replay.context_items
        );
        ensure!(
            initial.mode == "incremental"
                && initial.bytes > 0
                && initial.items == 1
                && initial.items < initial.context_items,
            "initial retry attempt did not send only the incremental item"
        );
        ensure!(
            replay.mode == "full"
                && replay.bytes > 0
                && replay.context_items == initial.context_items
                && replay.items == replay.context_items,
            "retry did not send the complete current input"
        );
        Ok(())
    }
}

impl<S: Subscriber> Layer<S> for Frames {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        if event.metadata().fields().field("request_mode").is_some() {
            let mut frame = Frame::default();
            event.record(&mut frame);
            self.0.lock().unwrap().push(frame);
        }
    }
}

impl Visit for Frame {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "request_mode" {
            self.mode = value.into();
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        match field.name() {
            "request_bytes" => self.bytes = value,
            "wire_input_items" => self.items = value,
            "input_items" => self.context_items = value,
            _ => {}
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}
