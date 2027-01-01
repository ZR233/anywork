//! Shared retry budget, replay safety, fallback and terminal accounting.
mod incidents;
mod settlement;

use super::Outcome;
use super::attempt::{is_connection_limit_rejection, subscription_generation_replay};
use super::timing::InferenceTimer;
use super::trace_label;
use crate::completion::{CompletionFailure, CompletionRequest, CompletionTraceContext};
use crate::protocol::ConnectionMode;
use crate::runtime::billing::ModelRecoveryStopReason;
use crate::runtime::current::CurrentProducer;
use crate::runtime::responses_websocket::error::is_frame_fault;
use crate::runtime::transport_policy::{
    MODEL_MAX_RETRIES, RESPONSES_WEBSOCKET_MAX_RETRIES, model_request_retry_delay,
};
use crate::runtime::{ModelInvocationContext, ModelRuntime};
use pl_model_types::model::{ModelContextRecovery, ModelRecoveryPhase, ModelRecoveryRetryState};
use pl_model_wire::provider_error::is_timeout_failure;
use pl_protocol::{
    ProviderFailureKind, ProviderFailureStage, ProviderRecovery, PureError, RetryDisposition,
};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(crate) struct InvocationReport {
    pub(crate) stop: Option<ModelRecoveryStopReason>,
    pub(crate) recovery: Option<ModelContextRecovery>,
    pub(crate) settlements: Vec<pl_model_types::context::OpaquePayload>,
    pub(crate) retry: Option<u32>,
    pub(crate) usage_is_terminal: bool,
}

impl InvocationReport {
    pub(crate) fn retry_limit(&self) -> Option<u32> {
        // A timeout or uncertain delivery can exhaust its allowance before
        // reaching the shared ceiling. Report the effective cap at that point.
        self.retry.map(|retry| {
            if self.stop == Some(ModelRecoveryStopReason::BudgetExhausted) {
                retry
            } else {
                MODEL_MAX_RETRIES
            }
        })
    }
}

struct PendingReconnect {
    incident_id: u32,
    disconnected_at: std::time::Instant,
    disconnected_unix_ms: i64,
    initial_transport: String,
    fallback_transport: Option<String>,
    retry: u32,
    reason_kind: pl_model_types::model::ModelConnectionReasonKind,
}

// Owned by one logical invocation, across all of its transport attempts.
struct Invocation<'a> {
    runtime: &'a ModelRuntime,
    context: &'a ModelInvocationContext,
    current: Option<&'a mut CurrentProducer>,
    report: &'a mut InvocationReport,
    request: CompletionRequest,
    identity: &'a CompletionTraceContext,
    logical_id: &'a str,
    input_bytes: usize,
    cancellation: &'a CancellationToken,
    started_metrics: crate::runtime::session::TransportOrchestrationSnapshot,
    retry: u32,
    sent: u32,
    websocket_failures: u32,
    response_timeout_retried: bool,
    uncertain_replay_used: bool,
    http_fallbacks: u64,
    attachments_prepared: bool,
    refreshed_attachments: bool,
    previous: Option<CompletionFailure>,
    attachment_repair: Option<CompletionFailure>,
    incident_seq: u32,
    pending_reconnect: Option<PendingReconnect>,
    observation_started: bool,
    observation_guard: Option<Box<dyn crate::runtime::ModelInvocationGuard>>,
}

impl ModelRuntime {
    pub(super) async fn run_admitted(
        &self,
        request: CompletionRequest,
        context: ModelInvocationContext,
        current: Option<&mut crate::runtime::current::CurrentProducer>,
        report: &mut InvocationReport,
    ) -> Outcome {
        self.validate_context(&request.input)?;
        let cancellation = context
            .cancellation
            .as_ref()
            .expect("complete installs cancellation");
        let admission = async {
            tokio::select! {
                biased;
                () = cancellation.cancelled() => Err(cancelled()),
                lease = context.session.admit() => lease.map_err(CompletionFailure::from),
            }
        };
        let _session_lease = admission.await?;
        let outcome = self
            .run_session_invocation(request, &context, current, report, cancellation)
            .await;
        if cancellation.is_cancelled() && self.endpoint.chatgpt_subscription().is_some() {
            let _ = context.session.discard_responses_websocket().await;
        }
        outcome
    }

    async fn run_session_invocation(
        &self,
        request: CompletionRequest,
        context: &ModelInvocationContext,
        current: Option<&mut crate::runtime::current::CurrentProducer>,
        report: &mut InvocationReport,
        cancellation: &CancellationToken,
    ) -> Outcome {
        let request = crate::runtime::context::project_request(
            &self.endpoint,
            &self.model,
            &self.account_id,
            self.codec,
            request,
        )?;
        self.preflight_media_input(&request)?;
        let original_trace = context.trace.as_ref();

        let detached;
        let identity = match original_trace {
            Some(trace) => trace,
            None => {
                detached = detached_trace();
                &detached
            }
        };
        let invocation = Invocation::prepare(
            self,
            context,
            request,
            identity,
            current,
            report,
            cancellation,
        )
        .await?;
        invocation.run().await
    }
}

impl<'a> Invocation<'a> {
    async fn prepare(
        runtime: &'a ModelRuntime,
        context: &'a ModelInvocationContext,
        request: CompletionRequest,
        identity: &'a CompletionTraceContext,
        current: Option<&'a mut CurrentProducer>,
        report: &'a mut InvocationReport,
        cancellation: &'a CancellationToken,
    ) -> Result<Self, CompletionFailure> {
        let input_bytes = serde_json::to_vec(&request.input)
            .map_err(PureError::from)?
            .len();
        let original_id = identity.inference_id.as_str();
        let (logical_id, retry_state, earliest_send) = match context
            .stream
            .as_ref()
            .and_then(|stream| stream.context_recovery())
        {
            Some(grant) => {
                let trace = context
                    .trace
                    .as_ref()
                    .expect("thread recovery has an owner identity");
                grant
                    .consume(
                        &trace.session_id,
                        &trace.turn_id,
                        input_bytes,
                        runtime.connection_fingerprint(),
                    )
                    .filter(|(_, state, _)| state.retry <= MODEL_MAX_RETRIES)
                    .ok_or_else(|| {
                        PureError::Protocol(
                            "context recovery input did not shrink or the grant is no longer available".into()
                        )
                    })?
            }
            None => (original_id, ModelRecoveryRetryState::default(), None),
        };
        if let Some(deadline) = earliest_send {
            let wait = wait_for_retry(Instant::from_std(deadline), cancellation);
            wait.await;
        }

        Ok(Self {
            runtime,
            context,
            current,
            report,
            request,
            identity,
            logical_id,
            input_bytes,
            cancellation,
            started_metrics: context.session.orchestration_snapshot(),
            retry: retry_state.retry,
            sent: 0,
            websocket_failures: 0,
            response_timeout_retried: retry_state.response_timeout_retried,
            uncertain_replay_used: retry_state.uncertain_replay_used,
            http_fallbacks: 0,
            attachments_prepared: false,
            refreshed_attachments: false,
            previous: None,
            attachment_repair: None,
            incident_seq: 0,
            pending_reconnect: None,
            observation_started: false,
            observation_guard: None,
        })
    }

    async fn run(mut self) -> Outcome {
        loop {
            self.check_admission()?;
            let prepared = self.prepare_inputs().await;
            let transport = self
                .runtime
                .active_transport(&self.context.session, &self.context.purpose);
            let preparation_failed = prepared.is_err();
            let (error, replay_safe) = match prepared {
                Err((error, safe)) => self.preparation_failure(error, safe)?,
                Ok(()) => {
                    self.attachments_prepared = true;
                    if self.cancellation.is_cancelled() {
                        continue;
                    }
                    let (outcome, safe) = self.send_and_settle(transport).await?;
                    match outcome {
                        Ok(response) => return Ok(response),
                        Err(error) => (error, safe),
                    }
                }
            };
            self.recover(error, transport, preparation_failed, replay_safe)
                .await?;
        }
    }

    fn check_admission(&mut self) -> Result<(), CompletionFailure> {
        if self.cancellation.is_cancelled() {
            self.report.stop = Some(ModelRecoveryStopReason::Cancelled);
            let mut error = match self.previous.take() {
                Some(error) => preserve_recovery_failure(self.attachment_repair.take(), error),
                None => self.attachment_repair.take().unwrap_or_else(cancelled),
            };
            error.cancelled = true;
            return Err(error);
        }
        // Check before attachment preparation as well as at the transport boundary.
        if let Err(error) = self.runtime.admit_request() {
            self.report.stop = Some(ModelRecoveryStopReason::RepairFailed);
            return Err(preserve_recovery_failure(
                self.attachment_repair
                    .take()
                    .or_else(|| self.previous.take()),
                error.into(),
            ));
        }

        Ok(())
    }
    async fn prepare_inputs(&mut self) -> Result<(), (CompletionFailure, bool)> {
        let context = self.context;
        if !self.attachments_prepared && !self.request.attachments.is_empty() {
            if (self.previous.is_some() || self.attachment_repair.is_some())
                && let Some(stream) = &context.stream
            {
                stream.finish_recovery(ModelRecoveryPhase::Repairing);
            }
            let preparation = self.runtime.prepare_attachments(&mut self.request, context);
            preparation.await
        } else {
            Ok(())
        }
    }

    fn preparation_failure(
        &mut self,
        error: CompletionFailure,
        replay_safe: bool,
    ) -> Result<(CompletionFailure, bool), CompletionFailure> {
        if error.is_cancelled() || (replay_safe && error.source.provider_failure_ref().is_none()) {
            self.report.stop = Some(if error.is_cancelled() {
                ModelRecoveryStopReason::Cancelled
            } else {
                ModelRecoveryStopReason::RepairFailed
            });
            return Err(preserve_recovery_failure(
                self.attachment_repair
                    .take()
                    .or_else(|| self.previous.take()),
                error,
            ));
        }
        // Preparation has no inference output or usage to settle. The typed failure
        // still consumes the same retry budget and follows the same deadline policy.
        self.report.retry = Some(self.retry);

        Ok((error, replay_safe))
    }

    async fn send_and_settle(
        &mut self,
        transport: ConnectionMode,
    ) -> Result<(Outcome, bool), CompletionFailure> {
        let context = self.context;
        let request = &self.request;
        let retry = self.retry;
        let logical_id = self.logical_id;
        let mut trace = context.trace.clone();
        if retry > 0
            && let Some(trace) = trace.as_mut()
        {
            trace.inference_id = format!("{logical_id}-{}-retry-{retry}", trace_label(transport));
        }
        let request_started_at = match self.runtime.clock.unix_seconds() {
            Ok(at) => at,
            Err(local) => {
                self.report.stop = Some(ModelRecoveryStopReason::RepairFailed);
                return Err(preserve_recovery_failure(
                    self.attachment_repair
                        .take()
                        .or_else(|| self.previous.take()),
                    local.into(),
                ));
            }
        };
        let inference_timer = InferenceTimer::start();
        if !self.observation_started {
            self.observation_started = true;
            self.observation_guard = self
                .runtime
                .request_observer
                .as_ref()
                .and_then(|observer| observer.begin());
        }
        let generation = self.sent;
        let mut reconnected_emitted = false;
        let reconnect_arg = self.pending_reconnect.as_ref().map(|pending| {
            (
                pl_model_types::model::ModelConnectionFact {
                    generation,
                    incident_id: pending.incident_id,
                    kind: pl_model_types::model::ModelConnectionEventKind::Reconnected,
                    transport: pending.initial_transport.clone(),
                    fallback_transport: pending.fallback_transport.clone(),
                    retry: pending.retry,
                    max_retries: MODEL_MAX_RETRIES,
                    recoverable: true,
                    reason_kind: Some(pending.reason_kind),
                    reason: None,
                    duration_ms: None,
                },
                pending.disconnected_at,
                &mut reconnected_emitted,
            )
        });
        let super::attempt::StreamAttempt {
            result,
            replay_safe,
            started,
        } = self
            .runtime
            .run_stream_attempt(
                request.clone(),
                context,
                super::attempt::StreamAttemptExecution {
                    transport,
                    logical_id,
                    retry,
                    trace,
                    inference_timer: &inference_timer,
                    current: self.current.as_deref_mut(),
                    generation,
                    pending_reconnect: reconnect_arg,
                },
            )
            .await;
        if reconnected_emitted {
            self.pending_reconnect = None;
        }
        if !started {
            let local = result.expect_err("a transport attempt did not start");
            if replay_safe
                && transport == ConnectionMode::WebSocket
                && self.runtime.endpoint.chatgpt_subscription().is_some()
                && local
                    .source
                    .provider_failure_ref()
                    .is_some_and(|failure| failure.kind == ProviderFailureKind::Transport)
            {
                // A retained socket can die before the pump owns a frame.
                // Recover without inventing a submitted inference or settlement.
                return Ok((Err(local), true));
            }
            self.report.stop = Some(if local.is_cancelled() {
                ModelRecoveryStopReason::Cancelled
            } else {
                ModelRecoveryStopReason::RepairFailed
            });
            return Err(preserve_recovery_failure(
                self.attachment_repair
                    .take()
                    .or_else(|| self.previous.take()),
                local,
            ));
        }
        self.attachment_repair = None;
        self.sent += 1;
        self.observe_attempt_outcome(&result).await;

        self.settle(
            result,
            generation,
            request_started_at,
            inference_timer.finish(),
        )
        .map(|result| (result, replay_safe))
    }

    async fn observe_attempt_outcome(&mut self, result: &Outcome) {
        match result {
            Ok(_) => {
                if let Some(guard) = self.observation_guard.take() {
                    guard.record_success().await;
                }
            }
            Err(error) if !error.is_cancelled() => {
                if let Some(failure) = error
                    .source
                    .provider_failure_ref()
                    .filter(|failure| failure.kind == ProviderFailureKind::Quota)
                    && let Some(guard) = self.observation_guard.take()
                {
                    guard.record_failure(failure).await;
                }
            }
            Err(_) => {}
        }
    }

    async fn recover(
        &mut self,
        mut error: CompletionFailure,
        transport: ConnectionMode,
        preparation_failed: bool,
        replay_safe: bool,
    ) -> Result<(), CompletionFailure> {
        let context = self.context;
        let cancellation = self.cancellation;
        let retry = self.retry;
        if error.is_cancelled() || cancellation.is_cancelled() {
            error.cancelled = true;
            self.report.stop = Some(ModelRecoveryStopReason::Cancelled);
            return Err(preserve_recovery_failure(
                self.attachment_repair.take(),
                error,
            ));
        }

        if !replay_safe {
            if self.runtime.endpoint.chatgpt_subscription().is_some()
                && error.source.provider_failure_ref().is_some_and(|failure| {
                    matches!(
                        failure.kind,
                        ProviderFailureKind::Authentication
                            | ProviderFailureKind::Authorization
                            | ProviderFailureKind::Quota
                            | ProviderFailureKind::InvalidRequest
                    )
                })
            {
                return Err(self.stop_reconnecting(error, false).await);
            }
            return Err(self
                .stop_after_side_effect(error, transport, preparation_failed)
                .await);
        }
        let Some(failure) = error.source.provider_failure_ref() else {
            return Err(error);
        };
        if failure.retry == RetryDisposition::WaitUnrepresentable
            || (failure.retry.retry_after_ms().is_some() && failure.retry_deadline().is_none())
        {
            self.report.stop = Some(ModelRecoveryStopReason::WaitUnrepresentable);
            return Err(preserve_recovery_failure(
                self.attachment_repair.take(),
                error,
            ));
        }
        if !preparation_failed && failure.kind == ProviderFailureKind::ContextLimit {
            if retry < MODEL_MAX_RETRIES
                && let Some(trace) = context.trace.as_ref()
                && context
                    .stream
                    .as_ref()
                    .is_some_and(|stream| stream.has_member_observer())
            {
                self.report.recovery = Some(ModelContextRecovery::new(
                    trace.session_id.clone(),
                    trace.turn_id.clone(),
                    trace.inference_id.clone(),
                    ModelRecoveryRetryState {
                        retry: retry + 1,
                        response_timeout_retried: self.response_timeout_retried,
                        uncertain_replay_used: self.uncertain_replay_used,
                    },
                    self.input_bytes,
                    self.runtime.connection_fingerprint(),
                    failure.retry_deadline(),
                ));
                self.report.stop = Some(ModelRecoveryStopReason::ContextCompactionRequired);
            } else if retry >= MODEL_MAX_RETRIES {
                self.report.stop = Some(ModelRecoveryStopReason::BudgetExhausted);
            }
            return Err(error);
        }
        let recovery = failure.context.recovery;
        let can_fallback = !preparation_failed
            && transport == ConnectionMode::WebSocket
            && self.runtime.supports_http_fallback();
        let retryable = match recovery {
            ProviderRecovery::HttpFallback => can_fallback,
            ProviderRecovery::RefreshAttachments => !self.refreshed_attachments,
            ProviderRecovery::FullContext => transport == ConnectionMode::WebSocket,
            ProviderRecovery::None => failure.retry.is_retryable(),
        };
        let response_timeout = !preparation_failed
            && (transport == ConnectionMode::Http
                || failure.context.stage == ProviderFailureStage::Stream)
            && is_timeout_failure(failure);
        let uncertain_replay = !preparation_failed
            && self.runtime.endpoint.chatgpt_subscription().is_some()
            && subscription_generation_replay(failure, transport, &context.purpose);
        let replay_limit_reached = (response_timeout && self.response_timeout_retried)
            || (uncertain_replay && self.uncertain_replay_used);

        if !retryable || retry >= MODEL_MAX_RETRIES || replay_limit_reached {
            return Err(self.stop_reconnecting(error, retryable).await);
        }
        self.retry += 1;
        self.response_timeout_retried |= response_timeout;
        self.uncertain_replay_used |= uncertain_replay;
        let plan = self.plan_retry(&error, transport, response_timeout, can_fallback);
        self.retry_after(error, transport, preparation_failed, plan)
            .await
    }

    fn plan_retry(
        &mut self,
        error: &CompletionFailure,
        transport: ConnectionMode,
        response_timeout: bool,
        can_fallback: bool,
    ) -> RetryPlan {
        let failure = error
            .source
            .provider_failure_ref()
            .expect("retryable provider failure");
        let recovery = failure.context.recovery;
        let retry = self.retry;
        let logical_id = self.logical_id;
        let now = Instant::now();
        let frame_fallback = can_fallback && is_frame_fault(failure);
        let deadline = failure
            .retry_deadline()
            .map(Instant::from_std)
            .unwrap_or_else(|| {
                if frame_fallback {
                    now
                } else {
                    now + model_request_retry_delay(retry, logical_id, response_timeout)
                }
            });
        let is_connection_failure = failure.kind == ProviderFailureKind::Transport;
        // A documented connection-lifetime refusal means rotate the socket,
        // not that WebSocket itself is unavailable. It never arms sticky HTTP.
        let connection_limit = is_connection_limit_rejection(failure);
        if can_fallback && is_connection_failure && !connection_limit {
            self.websocket_failures += 1;
        }
        let recovery = if frame_fallback
            || (can_fallback
                && recovery == ProviderRecovery::None
                && is_connection_failure
                && !connection_limit
                && self.websocket_failures > RESPONSES_WEBSOCKET_MAX_RETRIES)
        {
            ProviderRecovery::HttpFallback
        } else {
            recovery
        };
        let phase = if matches!(
            recovery,
            ProviderRecovery::HttpFallback | ProviderRecovery::RefreshAttachments
        ) {
            ModelRecoveryPhase::Repairing
        } else {
            ModelRecoveryPhase::Waiting
        };
        let effective_wait_millis =
            u64::try_from(deadline.saturating_duration_since(now).as_millis()).unwrap_or(u64::MAX);
        let reason_kind = is_connection_failure.then(|| classify_connection_reason(error));
        let now_unix_ms = self
            .runtime
            .clock
            .unix_seconds()
            .map_or(0, |secs| secs.saturating_mul(1000));
        let started_at_ms = self
            .pending_reconnect
            .as_ref()
            .map_or(now_unix_ms, |pending| pending.disconnected_unix_ms);
        let recovery_meta = pl_model_types::model::ModelRecoveryMeta {
            transport: Some(self.pending_reconnect.as_ref().map_or_else(
                || trace_label(transport).to_owned(),
                |pending| pending.initial_transport.clone(),
            )),
            fallback_transport: (recovery == ProviderRecovery::HttpFallback)
                .then(|| trace_label(ConnectionMode::Http).to_owned())
                .or_else(|| {
                    self.pending_reconnect
                        .as_ref()
                        .and_then(|pending| pending.fallback_transport.clone())
                }),
            reason_kind,
            started_at_ms: Some(started_at_ms),
            retry_after_ms: (effective_wait_millis > 0).then_some(effective_wait_millis),
        };
        let decision = crate::runtime::ModelRecoveryDecision {
            failure_kind: failure.kind,
            provider_failure: Some(failure.clone()),
            recovery,
            retry,
            max_retries: MODEL_MAX_RETRIES,
            effective_wait_millis,
        };

        RetryPlan {
            deadline,
            decision,
            phase,
            recovery_meta,
            now_unix_ms,
            reason_kind,
        }
    }

    async fn retry_after(
        &mut self,
        mut error: CompletionFailure,
        transport: ConnectionMode,
        preparation_failed: bool,
        plan: RetryPlan,
    ) -> Result<(), CompletionFailure> {
        let context = self.context;
        let RetryPlan {
            deadline,
            decision,
            phase,
            recovery_meta,
            now_unix_ms,
            reason_kind,
        } = plan;
        let recovery = decision.recovery;
        if let Err(local) = context.begin_retry(
            &mut error,
            decision,
            phase,
            preparation_failed,
            recovery_meta,
        ) {
            self.report.stop = Some(ModelRecoveryStopReason::RepairFailed);
            return Err(preserve_recovery_failure(
                self.attachment_repair.take(),
                error.with_recovery_error(local),
            ));
        }
        match recovery {
            ProviderRecovery::RefreshAttachments => {
                let refresh = self
                    .runtime
                    .expire_rejected_attachment(&self.request, context);
                let refreshed = refresh.await;
                if !refreshed {
                    self.report.stop = Some(ModelRecoveryStopReason::RepairFailed);
                    return Err(error);
                }
                self.attachments_prepared = false;
                self.refreshed_attachments = true;
            }
            ProviderRecovery::HttpFallback => {
                let activate = context
                    .session
                    .activate_responses_http_fallback(self.runtime.connection_fingerprint());
                let activated = activate.await;
                self.http_fallbacks += u64::from(activated);
            }
            ProviderRecovery::FullContext | ProviderRecovery::None => {}
        }

        if !preparation_failed && let Some(kind) = reason_kind {
            error = self
                .record_disconnect(error, transport, recovery, kind, now_unix_ms)
                .await?;
        }
        if let Some(stream) = &context.stream {
            stream.finish_recovery(ModelRecoveryPhase::Waiting);
        }
        let backoff = wait_for_retry(deadline, self.cancellation);
        backoff.await;
        if recovery == ProviderRecovery::RefreshAttachments {
            self.attachment_repair = Some(error);
            self.previous = None;
        } else {
            self.previous = Some(error);
        }

        Ok(())
    }
}

struct RetryPlan {
    deadline: Instant,
    decision: crate::runtime::ModelRecoveryDecision,
    phase: ModelRecoveryPhase,
    recovery_meta: pl_model_types::model::ModelRecoveryMeta,
    now_unix_ms: i64,
    reason_kind: Option<pl_model_types::model::ModelConnectionReasonKind>,
}

impl ModelRuntime {
    async fn expire_rejected_attachment(
        &self,
        request: &CompletionRequest,
        context: &ModelInvocationContext,
    ) -> bool {
        let mut ids = request
            .wire_parts
            .values()
            .filter_map(|part| part.provider_file_id());
        let Some(id) = ids.next() else {
            return false;
        };
        if ids.any(|other| other != id) {
            return false;
        }
        context
            .session
            .uploaded_files
            .expire(self.attachment_fingerprint(), id)
    }
}

fn cancelled() -> CompletionFailure {
    CompletionFailure::cancelled(
        PureError::LlmError("model invocation cancelled".into()),
        Box::default(),
    )
}

fn preserve_recovery_failure(
    primary: Option<CompletionFailure>,
    error: CompletionFailure,
) -> CompletionFailure {
    let Some(mut primary) = primary else {
        return error;
    };
    primary.cancelled = error.is_cancelled();
    primary.recovery_error = error.recovery_error.or(Some(error.source));
    primary
}

async fn wait_for_retry(deadline: Instant, cancellation: &tokio_util::sync::CancellationToken) {
    tokio::select! {
        biased;
        () = cancellation.cancelled() => (),
        () = tokio::time::sleep_until(deadline) => (),
    }
}

fn classify_connection_reason(
    error: &CompletionFailure,
) -> pl_model_types::model::ModelConnectionReasonKind {
    use pl_model_types::model::ModelConnectionReasonKind as Kind;

    if let Some(failure) = error.source.provider_failure_ref() {
        if let Some(code) = failure.code.as_deref() {
            if code.eq_ignore_ascii_case("websocket_connection_limit_reached") {
                return Kind::ConnectionLimitReached;
            }
            let lower = code.to_ascii_lowercase();
            if matches!(lower.as_str(), "request_timeout" | "timeout") {
                return Kind::Timeout;
            }
            if matches!(
                lower.as_str(),
                "server_error"
                    | "service_unavailable"
                    | "overloaded"
                    | "rate_limit_exceeded"
                    | "too_many_requests"
            ) {
                return Kind::ServiceUnavailable;
            }
        }
        if matches!(
            failure.kind,
            ProviderFailureKind::RateLimit | ProviderFailureKind::ServiceBusy
        ) || matches!(failure.http_status, Some(429) | Some(500..=599))
        {
            if matches!(failure.http_status, Some(504)) {
                return Kind::Timeout;
            }
            return Kind::ServiceUnavailable;
        }
        if matches!(failure.http_status, Some(408))
            || failure.sources().any(|source| {
                source.is::<tokio::time::error::Elapsed>()
                    || source
                        .downcast_ref::<reqwest::Error>()
                        .is_some_and(reqwest::Error::is_timeout)
            })
        {
            return Kind::Timeout;
        }
        if failure.context.stage == ProviderFailureStage::Stream {
            return Kind::ConnectionReset;
        }
    }
    Kind::TransportError
}

fn detached_trace() -> CompletionTraceContext {
    static DETACHED_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    let id = format!(
        "detached:{}:{}",
        std::process::id(),
        DETACHED_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    );
    CompletionTraceContext {
        session_id: String::new(),
        turn_id: id.clone(),
        inference_id: id,
    }
}
