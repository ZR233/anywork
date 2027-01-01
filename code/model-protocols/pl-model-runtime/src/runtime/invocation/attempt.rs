//! One transport attempt, progress observation and canonical event collection.
use super::AttemptDispatch;
use super::timing::InferenceTimer;
use crate::completion::{
    CompletionFailure, CompletionRequest, CompletionResponse, CompletionTraceContext,
};
use crate::runtime::invocation_context::InvocationPurpose;
use crate::runtime::{ModelInvocationContext, ModelRuntime};
use crate::stream::{CompletionEventStream, StreamCollectContext};
use futures::StreamExt;
use pl_model_types::model::{ApiAttemptOutcome, ApiFirstOutput, ApiStatsObservation};
use pl_model_wire::provider_error::is_timeout_failure;
use pl_protocol::PureError;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct StreamAttempt {
    pub(super) result: std::result::Result<CompletionResponse, CompletionFailure>,
    pub(super) replay_safe: bool,
    pub(super) started: bool,
}

impl StreamAttempt {
    fn unsent(error: CompletionFailure) -> Self {
        Self {
            result: Err(error),
            replay_safe: false,
            started: false,
        }
    }
}

pub(super) struct StreamAttemptExecution<'a> {
    pub transport: crate::protocol::ConnectionMode,
    pub logical_id: &'a str,
    pub retry: u32,
    pub trace: Option<CompletionTraceContext>,
    pub inference_timer: &'a InferenceTimer,
    pub current: Option<&'a mut crate::runtime::current::CurrentProducer>,
    pub generation: u32,
    pub pending_reconnect: Option<(
        pl_model_types::model::ModelConnectionFact,
        std::time::Instant,
        &'a mut bool,
    )>,
}

impl ModelRuntime {
    pub(super) async fn run_stream_attempt(
        &self,
        request: CompletionRequest,
        context: &ModelInvocationContext,
        execution: StreamAttemptExecution<'_>,
    ) -> StreamAttempt {
        if context
            .cancellation
            .as_ref()
            .is_some_and(|token| token.is_cancelled())
        {
            return StreamAttempt::unsent(CompletionFailure::cancelled(
                PureError::LlmError("model invocation cancelled before sending".into()),
                Box::default(),
            ));
        }
        let has_hosted_tools = request.tools.iter().any(|tool| match tool {
            crate::completion::ToolSpec::Function { .. }
            | crate::completion::ToolSpec::Custom { .. } => false,
            crate::completion::ToolSpec::ProgrammaticToolCalling
            | crate::completion::ToolSpec::WebSearch { .. } => true,
        });
        let oversized = if execution.transport == crate::protocol::ConnectionMode::WebSocket {
            super::super::responses_websocket::replay_identities(&request)
        } else {
            Vec::new()
        };
        let (body, model_observation) = match self
            .prompt_cache_key(context)
            .and_then(|key| self.prepare_request_body(request, key.as_deref(), &context.purpose))
        {
            Ok(prepared) => prepared,
            Err(error) => return StreamAttempt::unsent(error.into()),
        };
        let mut dispatch = AttemptDispatch::new(
            context.stream.as_ref(),
            execution.generation,
            self.run_budget.as_ref(),
            self.endpoint.chatgpt_subscription().is_some(),
        );

        dispatch.oversized = oversized;
        let (logical_id, generation, retry) =
            (execution.logical_id, execution.generation, execution.retry);
        let opened = execution.open(self, body, context, &dispatch).await;
        let mut attempt = execution
            .collect(
                opened,
                context,
                &dispatch,
                model_observation,
                has_hosted_tools,
            )
            .await;
        if let Ok(response) = &mut attempt.result {
            response.orchestration.reasoning_included =
                dispatch.reasoning_included.load(Ordering::Relaxed)
                    || dispatch
                        .http
                        .get()
                        .is_some_and(|attempt| attempt.exchange.reasoning_included());
        }
        // An HTTP 413 on the inference POST rejects this upload before generation.
        // Keep file-upload and authentication failures outside context recovery.
        if dispatch.http.get().is_some()
            && self.model.spec.binding.api() == crate::protocol::WireApi::Responses
            && let Err(error) = &mut attempt.result
            && let PureError::Provider(failure) = error.source.as_mut()
            && failure.http_status == Some(413)
            && failure.context.stage == pl_protocol::ProviderFailureStage::Request
            && matches!(
                failure.kind,
                pl_protocol::ProviderFailureKind::InvalidRequest
                    | pl_protocol::ProviderFailureKind::Unknown
            )
        {
            failure.kind = pl_protocol::ProviderFailureKind::ContextLimit;
            attempt.replay_safe = true;
        }
        finish_attempt(&attempt, &dispatch);
        if let Err(failure) = &mut attempt.result
            && !failure.is_cancelled()
            && let Some(http) = dispatch.http.into_inner()
        {
            http.failed(
                failure,
                context,
                logical_id,
                generation,
                retry,
                attempt.replay_safe,
            );
        }
        attempt
    }
}

impl StreamAttemptExecution<'_> {
    async fn open(
        &self,
        runtime: &ModelRuntime,
        body: pl_model_wire::wire_codec::PreparedAttempt,
        context: &ModelInvocationContext,
        dispatch: &AttemptDispatch,
    ) -> pl_protocol::Result<super::OpenedCompletionStream> {
        let token = context
            .cancellation
            .as_ref()
            .expect("complete installs cancellation");
        let outcome = {
            let opening =
                runtime.stream_events(body, context, self.transport, self.trace.clone(), dispatch);
            tokio::select! {
                biased;
                _ = token.cancelled() => Err(PureError::LlmError("model invocation cancelled".into())),
                result = opening => result,
            }
        };
        if outcome.is_err()
            && token.is_cancelled()
            && runtime.endpoint.chatgpt_subscription().is_some()
        {
            // The dropped opening future may have retired a pump in the middle of
            // submission. Join it before reading the attempt's submission facts.
            // A successful opening still owns the guard; collection owns its cancellation.
            let _ = context.session.discard_responses_websocket().await;
        }
        outcome
    }

    async fn collect(
        self,
        opened: pl_protocol::Result<super::OpenedCompletionStream>,
        context: &ModelInvocationContext,
        dispatch: &AttemptDispatch,
        mut model_observation: crate::completion::InferenceModelObservation,
        has_hosted_tools: bool,
    ) -> StreamAttempt {
        let Self {
            trace,
            inference_timer,
            mut current,
            generation,
            pending_reconnect,
            transport,
            ..
        } = self;
        let mut accumulator =
            crate::stream::StreamCompletionAccumulator::new(Some(model_observation.clone()));
        let started = dispatch.submission.started();
        if started && let Some(current) = current.as_deref_mut() {
            current.begin_generation(generation);
        }
        match opened {
            Ok(opened) => {
                let is_compaction = matches!(&context.purpose, InvocationPurpose::RemoteCompaction);
                model_observation.sent_model = opened.sent_model;
                accumulator.set_model_observation(model_observation.clone());
                let replay_unsafe = Arc::new(AtomicBool::new(has_hosted_tools));
                let tracked_stream = track_events(
                    opened.events,
                    context,
                    inference_timer,
                    dispatch,
                    Arc::clone(&replay_unsafe),
                    is_compaction,
                );
                let on_stream_end = || inference_timer.mark_terminal();
                let result = crate::stream::collect_completion_event_stream(
                    tracked_stream,
                    StreamCollectContext {
                        observer: context.observer.as_ref(),
                        trace,
                        cancellation: context.cancellation.clone(),
                        model_observation: Some(model_observation),
                        on_stream_end: &on_stream_end,
                        members: (context.billing_purpose != "compaction")
                            .then(|| {
                                context
                                    .stream
                                    .as_ref()
                                    .filter(|stream| stream.has_member_observer())
                                    .cloned()
                            })
                            .flatten(),
                        pending_reconnect,
                        generation: context
                            .stream
                            .as_ref()
                            .map_or(0, |p| p.latest().observation().generation),
                    },
                    Some(accumulator),
                    current.as_deref_mut(),
                )
                .await;
                let replay_safe = if let Some(rejected) = &dispatch.subscription_rejection {
                    result.as_ref().err().is_some_and(|error| {
                        error.source.provider_failure_ref().is_some_and(|failure| {
                            failure.code.as_deref() == Some("websocket_message_too_large")
                                && failure.context.recovery
                                    == pl_protocol::ProviderRecovery::HttpFallback
                        })
                    }) || (rejected.load(Ordering::Acquire)
                        && subscription_stream_rejected(transport, &result, &context.purpose))
                        || (!replay_unsafe.load(Ordering::Acquire)
                            && result.as_ref().err().is_some_and(|error| {
                                error.source.provider_failure_ref().is_some_and(|failure| {
                                    subscription_generation_replay(
                                        failure,
                                        transport,
                                        &context.purpose,
                                    )
                                })
                            }))
                } else {
                    !replay_unsafe.load(Ordering::Acquire)
                };
                StreamAttempt {
                    result,
                    replay_safe,
                    started,
                }
            }
            Err(error) => {
                inference_timer.mark_terminal();
                accumulator.fail_attempt(&error);
                if started && let Some(current) = current {
                    current.freeze(&accumulator);
                }
                let cancelled = context
                    .cancellation
                    .as_ref()
                    .is_some_and(|token| token.is_cancelled());
                let replay_safe = !cancelled
                    && (!dispatch.submission.submitted()
                        || (!has_hosted_tools
                            && (dispatch.subscription_rejection.is_none()
                                || (transport == crate::protocol::ConnectionMode::Http
                                    && subscription_http_rejected(&error))
                                || error.provider_failure_ref().is_some_and(|failure| {
                                    subscription_generation_replay(
                                        failure,
                                        transport,
                                        &context.purpose,
                                    )
                                }))));
                let failure = if cancelled {
                    CompletionFailure::cancelled(error, Box::default())
                } else {
                    error.into()
                };
                StreamAttempt {
                    result: Err(failure.with_model_observation(model_observation)),
                    replay_safe,
                    started,
                }
            }
        }
    }
}

fn track_events(
    events: CompletionEventStream,
    context: &ModelInvocationContext,
    inference_timer: &InferenceTimer,
    dispatch: &AttemptDispatch,
    replay_unsafe: Arc<AtomicBool>,
    is_compaction: bool,
) -> CompletionEventStream {
    events
        .map({
            let inference_timer = inference_timer.clone();
            let telemetry = dispatch.submission.telemetry.clone();
            let http = dispatch.http.get().map(|http| http.exchange.clone());
            let mut first_output_observed = false;
            let mut progress = crate::runtime::thread_model::progress::ProgressProjection::new(
                context.stream.clone(),
            );
            move |event| {
                if let Ok(event) = &event
                    && ((is_compaction
                        && matches!(
                            event,
                            crate::stream::event::ModelStreamEvent::NativeContext { .. }
                        ))
                        || matches!(
                            event,
                            crate::stream::event::ModelStreamEvent::Completed { .. }
                        ))
                {
                    replay_unsafe.store(true, Ordering::Release);
                }
                if let Ok(event) = &event {
                    inference_timer.observe(event);
                    if let Some(http) = &http
                        && !matches!(event, crate::stream::event::ModelStreamEvent::Failed { .. })
                    {
                        http.event(event.first_output_source().is_some());
                    }
                    if let Some(telemetry) = &telemetry {
                        if !first_output_observed {
                            let source = match event.first_output_source() {
                                Some(pl_protocol::FirstOutputSource::Incremental) => {
                                    Some(ApiFirstOutput::Incremental)
                                }
                                Some(pl_protocol::FirstOutputSource::CompletedToolInput) => {
                                    Some(ApiFirstOutput::CompletedToolInput)
                                }
                                _ => None,
                            };
                            if let Some(source) = source {
                                first_output_observed = true;
                                telemetry.publish(ApiStatsObservation::FirstOutput(source));
                            }
                        }
                        if let crate::stream::event::ModelStreamEvent::Usage { usage, terminal } =
                            event
                        {
                            telemetry.publish(ApiStatsObservation::Usage {
                                totals: crate::runtime::thread_model::usage(usage),
                                terminal: *terminal,
                            });
                        }
                    }
                    // 终态事件先撤销 live 用量，再考虑发布耗时：失败尝试绝不能
                    // 先发布一个「失败前的词元 + 失败时钟」的完整 pair。
                    progress.observe(event)?;
                    progress.observe_response_millis(inference_timer.response_millis());
                } else {
                    // 传输层直接以错误结束这次流，没有经过 Failed 事件。
                    inference_timer.mark_terminal();
                    progress.close_live_usage();
                }
                event
            }
        })
        .boxed()
}

fn subscription_stream_rejected(
    transport: crate::protocol::ConnectionMode,
    result: &super::Outcome,
    purpose: &InvocationPurpose,
) -> bool {
    use crate::protocol::ConnectionMode;
    use pl_protocol::{ProviderFailureKind, ProviderRecovery};

    let Some(failure) = result
        .as_ref()
        .err()
        .and_then(|error| error.source.provider_failure_ref())
    else {
        return false;
    };
    match transport {
        // The decoder proves this was the very first wire frame and contained
        // no usage/output. Either rejection confirms no generation was accepted.
        ConnectionMode::WebSocket => {
            failure.context.recovery == ProviderRecovery::FullContext
                || is_connection_limit_rejection(failure)
                || (failure.kind == ProviderFailureKind::ContextLimit
                    && matches!(purpose, InvocationPurpose::Completion))
        }
        ConnectionMode::Http => {
            failure.kind == ProviderFailureKind::ContextLimit
                && matches!(purpose, InvocationPurpose::Completion)
        }
    }
}

pub(super) fn is_connection_limit_rejection(failure: &pl_protocol::ProviderFailure) -> bool {
    failure.kind == pl_protocol::ProviderFailureKind::Transport
        && failure.code.as_deref() == Some("websocket_connection_limit_reached")
}

pub(super) fn subscription_generation_replay(
    failure: &pl_protocol::ProviderFailure,
    transport: crate::protocol::ConnectionMode,
    purpose: &InvocationPurpose,
) -> bool {
    matches!(purpose, InvocationPurpose::Completion)
        && ((is_timeout_failure(failure)
            && (transport == crate::protocol::ConnectionMode::Http
                || failure.context.stage == pl_protocol::ProviderFailureStage::Stream))
            || (transport == crate::protocol::ConnectionMode::WebSocket
                && failure.context.stage == pl_protocol::ProviderFailureStage::Stream
                && failure.kind == pl_protocol::ProviderFailureKind::Transport
                && failure.code.is_none()))
}

fn subscription_http_rejected(error: &PureError) -> bool {
    error.provider_failure_ref().is_some_and(|failure| {
        if failure.context.stage != pl_protocol::ProviderFailureStage::Request {
            return false;
        }
        match failure.http_status {
            Some(400..=407 | 409..=498) => true,
            // A bare 503 (or a generic server error) can be returned after
            // accepting a POST. Only these documented SIWC admission refusals
            // confirm that no inference started.
            Some(503) => {
                failure.kind == pl_protocol::ProviderFailureKind::ServiceBusy
                    && matches!(
                        failure.code.as_deref(),
                        Some(
                            "subscription_sharing_usage_unavailable"
                                | "subscription_sharing_user_unavailable"
                        )
                    )
            }
            None => failure
                .sources()
                .filter_map(|source| source.downcast_ref::<reqwest::Error>())
                .any(reqwest::Error::is_connect),
            // A timeout, proxy-abandoned POST, or generic 5xx is not a rejection proof.
            _ => false,
        }
    })
}

fn finish_attempt(attempt: &StreamAttempt, dispatch: &AttemptDispatch) {
    if let Some(budget) = &dispatch.submission.budget
        && dispatch.submission.submitted()
    {
        let usage = match &attempt.result {
            Ok(response) => &response.accounting.usage,
            Err(error) => &error.accounting.usage,
        };
        let output = usage
            .output_tokens
            .or_else(|| usage.total_tokens?.checked_sub(usage.input_tokens?));
        if output.is_some() || attempt.result.is_ok() {
            budget.settle_output(output);
        }
    }
    if let Some(telemetry) = &dispatch.submission.telemetry {
        let outcome = match &attempt.result {
            Ok(_) => ApiAttemptOutcome::Succeeded,
            Err(error) if error.is_cancelled() => ApiAttemptOutcome::Cancelled,
            Err(_) => ApiAttemptOutcome::Failed,
        };
        telemetry.publish(ApiStatsObservation::Finished(outcome));
    }
}
