//! Invocation admission, cancellation and final observation handoff.
mod attempt;
mod connection;
mod http_failure;
mod prepare;
mod recovery;
mod timing;

#[cfg(test)]
mod cache_tests;
#[cfg(test)]
pub(in crate::runtime) mod chatgpt_tests;
#[cfg(test)]
mod chatgpt_wire_tests;
#[cfg(test)]
mod progress_tests;
pub(crate) use recovery::InvocationReport;

use super::{ModelInvocationContext, ModelRuntime};
use crate::completion::{CompletionFailure, CompletionRequest, CompletionResponse};
use crate::runtime::current::{CurrentInvocation, CurrentProducer};
use crate::stream::CompletionEventStream;
use pl_model_types::model::{ApiStatsObservation, ModelStreamSender, ModelTelemetry};
use pl_protocol::PureError;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::time::Instant;

type Outcome = std::result::Result<CompletionResponse, CompletionFailure>;

impl ModelRuntime {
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
        let progress = install_progress(&mut context);
        let link = context.current.clone();
        let mut current = claim_current(link.as_ref())?;
        let result = self
            .run_with_cancellation(request, context, current.as_mut(), report)
            .await;
        let result = handoff_current(link, current, result);
        finish_observation(progress, report, result)
    }
    async fn run_with_cancellation(
        &self,
        request: CompletionRequest,
        mut context: ModelInvocationContext,
        current: Option<&mut CurrentProducer>,
        report: &mut InvocationReport,
    ) -> Outcome {
        let owner_closing = context
            .call_port
            .as_ref()
            .and_then(|port| port.cancellation())
            .cloned();
        let caller_cancellation = context.cancellation.take().unwrap_or_default();
        let closing = context.session.closing_token();
        // Propagate caller cancellation synchronously, including when it happens inside an
        // invocation poll (for example while charging a member before sending it). Waiting for
        // the outer select to be polled again would let that same poll send after cancellation.
        // Session close may cancel this child without cancelling the caller's parent token.
        let cancellation = caller_cancellation.child_token();
        context.cancellation = Some(cancellation.clone());
        let invocation = self.run_admitted(request, context, current, report);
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
    }
}

fn install_progress(context: &mut ModelInvocationContext) -> ModelStreamSender {
    // A Thread-owned channel is initialized with its stable turn/attempt live marker. Do not
    // replace it with a default snapshot here: doing so would erase the identity before the
    // first provider event and make a reused invocation look like an unowned observation.
    context
        .stream
        .get_or_insert_with(|| {
            pl_model_types::model::ModelStreamSender::detached(
                crate::stream::MAX_COMPLETION_OUTPUT_BYTES as u64,
            )
        })
        .clone()
}
fn claim_current(
    link: Option<&CurrentInvocation>,
) -> Result<Option<CurrentProducer>, CompletionFailure> {
    link.map(|link| {
        link.take_producer().ok_or_else(|| {
            CompletionFailure::new(
                PureError::Protocol("current invocation endpoint was already consumed".into()),
                Box::default(),
            )
        })
    })
    .transpose()
}
fn handoff_current(
    current_link: Option<CurrentInvocation>,
    mut current: Option<CurrentProducer>,
    mut result: Outcome,
) -> Outcome {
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

    result
}
fn finish_observation(
    progress: ModelStreamSender,
    report: &mut InvocationReport,
    mut result: Outcome,
) -> Outcome {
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

struct OpenedCompletionStream {
    events: CompletionEventStream,
    sent_model: String,
}
fn trace_label(mode: crate::protocol::ConnectionMode) -> &'static str {
    match mode {
        crate::protocol::ConnectionMode::WebSocket => "ws",
        crate::protocol::ConnectionMode::Http => "http",
    }
}

impl std::fmt::Debug for ModelRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModelRuntime")
            .field("account", &self.account_id)
            .field("model", &self.model.spec.metadata.model_id)
            .field("transport", &self.model.spec.binding.transport())
            .field("billing_context", &self.billing_context)
            .finish_non_exhaustive()
    }
}

impl ModelRuntime {
    pub(super) fn resolve_base_url(&self) -> String {
        self.endpoint.base_url.trim_end_matches('/').to_owned()
    }
}

#[repr(u8)]
#[derive(Clone, Copy)]
enum DispatchStage {
    Unsent,
    Connecting,
    Submitted,
}

// The opening future can be dropped by cancellation. Keep the last actual transport boundary
// outside that future so cancellation and opening errors retain the same evidence.
pub(super) struct AttemptDispatch {
    pub(super) oversized: Vec<super::responses_websocket::ReplayIdentity>,
    pub(super) reasoning_included: AtomicBool,
    http: OnceLock<http_failure::HttpAttempt>,
    pub(super) submission: Arc<AttemptSubmission>,
    // The decoder can prove a pure first-frame refusal; recovery still checks
    // whether the provider rejected this specific operation before generation.
    pub(super) initial_rejection: Option<Arc<AtomicBool>>,
}

pub(super) struct AttemptSubmission {
    stage: AtomicU8,
    budget: Option<super::RunBudget>,
    stream: Option<pl_model_types::model::ModelStreamSender>,
    telemetry: Option<Arc<TransportTelemetry>>,
}

impl AttemptDispatch {
    pub(super) fn new(
        stream: Option<&pl_model_types::model::ModelStreamSender>,
        generation: u32,
        budget: Option<&super::RunBudget>,
        official_responses: bool,
    ) -> Self {
        Self {
            oversized: Vec::new(),
            reasoning_included: AtomicBool::new(false),
            http: OnceLock::new(),
            initial_rejection: official_responses.then(|| Arc::new(AtomicBool::new(false))),
            submission: Arc::new(AttemptSubmission {
                budget: budget.cloned(),
                stage: AtomicU8::new(DispatchStage::Unsent as u8),
                stream: stream.cloned(),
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
            }),
        }
    }
}

impl AttemptSubmission {
    pub(super) fn connecting(&self) {
        self.mark(DispatchStage::Connecting);
    }

    pub(super) fn submitting(&self) -> pl_protocol::Result<()> {
        // No charge for the handshake, validation, or a frame the pump could
        // not take ownership of. This runs before the first socket write.
        if let Some(budget) = &self.budget {
            budget
                .admit()
                .map_err(|reason| PureError::LlmError(reason.to_string()))?;
        }
        self.mark(DispatchStage::Submitted);
        Ok(())
    }

    fn started(&self) -> bool {
        self.stage.load(Ordering::Acquire) != DispatchStage::Unsent as u8
    }

    fn submitted(&self) -> bool {
        self.stage.load(Ordering::Acquire) == DispatchStage::Submitted as u8
    }

    fn mark(&self, stage: DispatchStage) {
        let previous = self.stage.swap(stage as u8, Ordering::AcqRel);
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
            && let Some(stream) = &self.stream
        {
            stream.start_recovery_send();
        }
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
