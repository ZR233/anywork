//! Canonical 流式补全：收集编排与子状态机入口。
//!
//! [`decode_wire_stream`] 把 provider 原始流解码为 canonical 事件流，
//! [`collect_completion_event_stream_with_idle_timeout`] 驱动 [`StreamCompletionAccumulator`]
//! 累积出 `CompletionResponse`。生命周期合法性（`lifecycle`）、工具调用增量
//! （`tool_stream`）与标签式可见输出（`tagged_output`）按各自职责维护。

mod accumulator;
use pl_model_wire::completion::stream::chat_presentation;
pub(crate) use pl_model_wire::completion::stream::current;

pub(crate) mod decode;
pub(crate) use pl_model_wire::completion::stream::event;
mod lifecycle;
pub(crate) mod progress;
pub(crate) use pl_model_wire::completion::stream::replay;
use pl_model_wire::completion::stream::tagged_output;
mod tool_identity;
mod tool_stream;

use std::time::Duration;

use futures::StreamExt;
use tracing::Instrument;

use pl_protocol::PureError;

use crate::completion::CompletionTraceContext;

pub(crate) use accumulator::StreamCompletionAccumulator;
pub(crate) use decode::{CompletionEventStream, StreamErrorBinding, decode_wire_stream};
pub(crate) use tool_stream::ToolStream;

pub(crate) const MAX_COMPLETION_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, thiserror::Error)]
enum StreamAdmissionError {
    #[error(transparent)]
    Completion(#[from] PureError),
    #[error(transparent)]
    Member(#[from] pl_model_types::model::ModelMemberError),
}

/// 流收集期间的诊断身份、可靠成员端口与取消信号。
pub(crate) struct StreamCollectContext<'a> {
    pub(crate) trace: Option<CompletionTraceContext>,
    pub(crate) observer: Option<&'a crate::runtime::StreamObserver>,
    pub(crate) cancellation: Option<tokio_util::sync::CancellationToken>,
    pub(crate) model_observation: Option<crate::completion::InferenceModelObservation>,
    pub(crate) on_stream_end: &'a (dyn Fn() + Send + Sync),
    pub(crate) members: Option<pl_model_types::model::ModelStreamSender>,
    pub(crate) generation: u32,
    pub(crate) pending_reconnect: Option<(
        pl_model_types::model::ModelConnectionFact,
        std::time::Instant,
        &'a mut bool,
    )>,
}

#[tracing::instrument(
    skip_all,
    fields(
        thread_id = context.trace.as_ref().map(|trace| trace.session_id.as_str()),
        request_id = context.trace.as_ref().map(|trace| trace.inference_id.as_str()),
        generation = context.generation,
    )
)]
pub(crate) async fn collect_completion_event_stream_with_idle_timeout(
    mut stream: CompletionEventStream,
    context: StreamCollectContext<'_>,
    idle_timeout: Option<Duration>,
    accumulator: Option<StreamCompletionAccumulator>,
    mut current: Option<&mut crate::runtime::current::CurrentProducer>,
) -> std::result::Result<crate::completion::CompletionResponse, crate::completion::CompletionFailure>
{
    let StreamCollectContext {
        observer,
        trace: _,
        cancellation,
        model_observation,
        on_stream_end,
        members,
        generation,
        mut pending_reconnect,
    } = context;
    let shared = std::sync::Arc::new(std::sync::Mutex::new(
        accumulator.unwrap_or_else(|| StreamCompletionAccumulator::new(model_observation)),
    ));
    if let Some(current) = current.as_deref() {
        current.attach(shared.clone());
    }
    let lock = || {
        shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };

    // Publish the terminal view before draining presentation items. Neither a provider
    // read nor a reliable member admission holds the accumulator lock.
    let interrupt =
        |reason: Option<PureError>,
         current: Option<&mut crate::runtime::current::CurrentProducer>| {
            let cancelled = reason.is_none();
            let error =
                reason.unwrap_or_else(|| PureError::LlmError("model invocation cancelled".into()));
            if cancelled {
                lock().cancel_attempt("model invocation cancelled");
            } else {
                lock().fail_attempt(&error);
            }
            if let Some(current) = current {
                current.freeze_shared(&shared);
            }
            let mut accumulator = lock();
            crate::completion::CompletionFailure {
                recovery_error: None,
                settlements: Vec::new(),
                source: Box::new(error),
                accounting: Box::new(accumulator.accounting()),
                usage_is_terminal: accumulator.usage_is_terminal(),
                timing: None,
                model_observation: accumulator.model_observation().map(Box::new),
                presentation_items: accumulator.take_presentation_items(),
                partial_progress: None,
                cancelled,
            }
        };

    loop {
        let next_event = async {
            match idle_timeout {
                Some(timeout) => tokio::time::timeout(timeout, stream.next()).await,
                None => Ok(stream.next().await),
            }
        }
        .instrument(tracing::debug_span!(
            "model_wait",
            stage = "provider_read",
            stage_started_at = ?std::time::Instant::now(),
        ));
        let waiting = async {
            match cancellation.as_ref() {
                Some(token) => {
                    tokio::select! {
                        event = next_event => Ok(event),
                        _ = token.cancelled() => Err(()),
                    }
                }
                None => Ok(next_event.await),
            }
        };
        let event = match waiting.await {
            Ok(Ok(Some(Ok(event)))) => event,
            Ok(Ok(None)) => {
                on_stream_end();
                break;
            }
            outcome => {
                on_stream_end();
                let error = match outcome {
                    Err(()) => None,
                    Ok(Err(source)) => Some(
                        pl_model_wire::provider_error::transport_failure(
                            pl_protocol::ProviderFailureStage::Stream,
                            "stream error: idle timeout waiting for provider event",
                        )
                        .with_source(source)
                        .into(),
                    ),
                    Ok(Ok(Some(Err(error)))) => Some(error),
                    _ => unreachable!(),
                };
                return Err(interrupt(error, current));
            }
        };
        let admission = async {
            if let Some((mut fact, disconnected_at, reconnected)) = pending_reconnect.take() {
                *reconnected = true;
                if let Some(sender) = members.as_ref() {
                    fact.duration_ms = Some(
                        u64::try_from(disconnected_at.elapsed().as_millis()).unwrap_or(u64::MAX),
                    );
                    let admission = sender.connection(fact, cancellation.as_ref());
                    admission.await?;
                }
            }
            let events = lock().normalize(event)?;
            for event in events {
                if let Some(observer) = observer {
                    observer.observe(generation, &event);
                }
                let (started, available, completed) = {
                    let mut accumulator = lock();
                    accumulator.apply_normalized(event)?;
                    let started = accumulator.take_started_members();
                    let available = accumulator.take_content_available_members();
                    let completed = accumulator
                        .take_completed_member()
                        .filter(|_| members.is_some())
                        .map(|(item, state)| {
                            crate::runtime::ModelMemberReceipt::encode(item, state)
                                .map(|payload| (item.provider_item_id.clone(), payload))
                                .map_err(|error| PureError::LlmError(error.to_string()))
                        });
                    (started, available, completed)
                };
                for identity in started {
                    if let Some(sender) = members.as_ref() {
                        let admission = sender.start(generation, identity, cancellation.as_ref());
                        admission.await?;
                    }
                }
                for identity in available {
                    if let Some(sender) = members.as_ref() {
                        // Preserve the reliable first-content position before the next normalized
                        // event, even if progress coalesces or cancellation arrives while awaiting.
                        let admission =
                            sender.content_available(generation, identity, cancellation.as_ref());
                        admission.await?;
                    }
                }
                if let Some(completed) = completed
                    && let Some(sender) = members.as_ref()
                {
                    let (provider_item_id, payload) = completed?;
                    // No cancellation select here: a fact already sent belongs to this original call
                    // until the owner's explicit admission reply. Do not poll another provider event.
                    let admission =
                        sender.submit(generation, provider_item_id, payload, cancellation.as_ref());
                    admission.await?;
                }
            }
            Ok::<(), StreamAdmissionError>(())
        }
        .await;
        if let Err(error) = admission {
            on_stream_end();
            let cause = match error {
                StreamAdmissionError::Completion(error) => Some(error),
                StreamAdmissionError::Member(
                    pl_model_types::model::ModelMemberError::Cancelled,
                ) => None,
                StreamAdmissionError::Member(error) => Some(PureError::LlmError(error.to_string())),
            };
            return Err(interrupt(cause, current));
        }
    }

    let accumulator = lock();
    let accounting = accumulator.accounting();
    let usage_is_terminal = accumulator.usage_is_terminal();
    let model_observation = accumulator.model_observation();
    drop(accumulator);
    if let Some(current) = current.as_deref_mut() {
        current.freeze_shared(&shared);
    }
    let mut accumulator = lock();
    accumulator.finish().map_err(|source| {
        if let Some(current) = current.as_deref_mut() {
            current.fail_snapshot(source.to_string());
        }
        crate::completion::CompletionFailure {
            recovery_error: None,
            settlements: Vec::new(),
            source: Box::new(source),
            accounting: Box::new(accounting),
            usage_is_terminal,
            timing: None,
            model_observation: model_observation.map(Box::new),
            presentation_items: accumulator.take_presentation_items(),
            partial_progress: None,
            cancelled: false,
        }
    })
}

#[cfg(test)]
mod admission_tests {
    use super::*;
    use crate::completion::{
        CompletionPresentationItem, CompletionPresentationItemKind, CompletionPresentationPart,
        CompletionPresentationPartKind,
    };
    use crate::model::UsageReport;
    use crate::runtime::ModelMemberState;
    use pl_model_types::model::{
        CancellationToken, ModelMemberError, ModelMemberObservation, ModelMemberObserver,
        ModelStreamSender,
    };
    use std::sync::{Arc, Mutex};

    #[derive(Debug, Default, Clone)]
    struct CancelCompletion(Arc<Mutex<Vec<&'static str>>>);

    impl ModelMemberObserver for CancelCompletion {
        fn admit<'a>(
            &'a self,
            observation: ModelMemberObservation,
            cancellation: Option<&'a CancellationToken>,
        ) -> futures::future::BoxFuture<'a, Result<(), ModelMemberError>> {
            Box::pin(async move {
                let mut order = self.0.lock().unwrap();
                match observation {
                    ModelMemberObservation::Started { .. } => order.push("start"),
                    ModelMemberObservation::ContentAvailable { .. } => order.push("content"),
                    ModelMemberObservation::Completed { .. } => {
                        order.push("complete");
                        cancellation.unwrap().cancel();
                        return Err(ModelMemberError::Cancelled);
                    }
                    ModelMemberObservation::Connection(_) => panic!("unexpected connection"),
                }
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn cancelled_unsent_completed_item_returns_original_presentation_and_accounting() {
        let admission = CancelCompletion::default();
        let stream = futures::stream::iter([
            Ok(event::ModelStreamEvent::Usage {
                usage: UsageReport {
                    input_tokens: Some(7),
                    output_tokens: Some(3),
                    ..Default::default()
                },
                terminal: false,
            }),
            Ok(event::ModelStreamEvent::PresentationItem {
                item: CompletionPresentationItem {
                    provider_item_id: "complete-unsent".into(),
                    output_index: Some(0),
                    kind: CompletionPresentationItemKind::Reasoning,
                    parts: vec![CompletionPresentationPart {
                        content_index: 0,
                        provider_part_id: None,
                        kind: CompletionPresentationPartKind::ReasoningText,
                        text: "full authoritative reasoning".into(),
                    }],
                },
                state: Some(ModelMemberState::Completed),
            }),
        ])
        .boxed();
        let result = collect_completion_event_stream_with_idle_timeout(
            stream,
            StreamCollectContext {
                observer: None,
                trace: None,
                cancellation: Some(CancellationToken::new()),
                model_observation: None,
                on_stream_end: &|| {},
                members: Some(
                    ModelStreamSender::detached(MAX_COMPLETION_OUTPUT_BYTES as u64)
                        .with_member_observer(admission.clone(), None, None),
                ),
                generation: 0,
                pending_reconnect: None,
            },
            None,
            None,
            None,
        )
        .await;
        let failure = result.unwrap_err();
        assert!(failure.is_cancelled());
        assert_eq!(
            *admission.0.lock().unwrap(),
            ["start", "content", "complete"]
        );
        assert_eq!(failure.accounting.usage.input_tokens, Some(7));
        assert_eq!(failure.accounting.usage.output_tokens, Some(3));
        assert_eq!(failure.presentation_items.len(), 1);
        assert_eq!(
            failure.presentation_items[0].parts[0].text,
            "full authoritative reasoning"
        );
    }
}
