//! Connection incident lifetime spans retries until a successful open or a final stop.
use super::{
    ConnectionMode, Invocation, MODEL_MAX_RETRIES, PendingReconnect, classify_connection_reason,
    preserve_recovery_failure, trace_label,
};
use crate::completion::CompletionFailure;
use crate::runtime::billing::ModelRecoveryStopReason;
use pl_model_types::model::{ModelConnectionReasonKind, ModelRecoveryPhase};
use pl_protocol::{ProviderFailureKind, ProviderRecovery, PureError};

impl Invocation<'_> {
    pub(super) async fn stop_after_side_effect(
        &mut self,
        mut error: CompletionFailure,
        transport: ConnectionMode,
        preparation_failed: bool,
    ) -> CompletionFailure {
        let context = self.context;
        let retry = self.retry;
        self.report.stop = Some(ModelRecoveryStopReason::SideEffects);
        if !preparation_failed
            && error
                .source
                .provider_failure_ref()
                .is_some_and(|failure| failure.kind == ProviderFailureKind::Transport)
        {
            // Keep the durable boundary. The ordinary WS policy can opt into
            // next-turn fallback; an uncertain SIWC send must not change routes.
            let mut fallback_transport = None;
            if transport == ConnectionMode::WebSocket
                && self.runtime.endpoint.chatgpt_subscription().is_none()
                && self.runtime.supports_http_fallback()
            {
                let activate = context.session.activate_responses_http_fallback(
                    self.runtime.connection_fingerprint(),
                    false,
                    None,
                );
                let activated = activate.await;
                if activated {
                    fallback_transport = Some(trace_label(ConnectionMode::Http).to_owned());
                }
            }
            if self.pending_reconnect.is_none() {
                self.incident_seq = self.incident_seq.saturating_add(1);
                let fact = pl_model_types::model::ModelConnectionFact {
                    generation: context.current_generation(),
                    incident_id: self.incident_seq,
                    kind: pl_model_types::model::ModelConnectionEventKind::Disconnected,
                    transport: trace_label(transport).to_owned(),
                    fallback_transport,
                    retry,
                    max_retries: MODEL_MAX_RETRIES,
                    recoverable: false,
                    reason_kind: Some(classify_connection_reason(&error)),
                    reason: Some(error.to_string()),
                    duration_ms: None,
                };
                match context.admit_connection(fact).await {
                    Ok(()) | Err(pl_model_types::model::ModelMemberError::Closed) => {}
                    Err(pl_model_types::model::ModelMemberError::Cancelled) => {
                        error.cancelled = true;
                        self.report.stop = Some(ModelRecoveryStopReason::Cancelled);
                    }
                    Err(cause) => {
                        self.report.stop = Some(ModelRecoveryStopReason::SaveFailed);
                        error = error.with_recovery_error(PureError::LlmError(cause.to_string()));
                    }
                }
            }
        }

        preserve_recovery_failure(self.attachment_repair.take(), error)
    }

    pub(super) async fn stop_reconnecting(
        &mut self,
        mut error: CompletionFailure,
        exhausted: bool,
    ) -> CompletionFailure {
        let context = self.context;
        let retry = self.retry;
        if let Some(pending) = self.pending_reconnect.take() {
            let fact = pl_model_types::model::ModelConnectionFact {
                generation: context.current_generation(),
                incident_id: pending.incident_id,
                kind: pl_model_types::model::ModelConnectionEventKind::Disconnected,
                transport: pending.initial_transport,
                fallback_transport: pending.fallback_transport,
                retry,
                max_retries: if exhausted { retry } else { MODEL_MAX_RETRIES },
                recoverable: false,
                reason_kind: Some(classify_connection_reason(&error)),
                reason: Some(error.to_string()),
                duration_ms: Some(
                    u64::try_from(pending.disconnected_at.elapsed().as_millis())
                        .unwrap_or(u64::MAX),
                ),
            };
            if let Err(pl_model_types::model::ModelMemberError::Cancelled) =
                context.admit_connection(fact).await
            {
                error.cancelled = true;
                self.report.stop = Some(ModelRecoveryStopReason::Cancelled);
                return preserve_recovery_failure(self.attachment_repair.take(), error);
            }
        }

        if exhausted {
            self.report.stop = Some(ModelRecoveryStopReason::BudgetExhausted);
            if let Some(stream) = &context.stream {
                stream.finish_recovery(ModelRecoveryPhase::Exhausted);
            }
        } else {
            self.report.stop = Some(if self.attachment_repair.is_some() {
                ModelRecoveryStopReason::RepairFailed
            } else {
                ModelRecoveryStopReason::PermanentFailure
            });
        }
        preserve_recovery_failure(self.attachment_repair.take(), error)
    }

    pub(super) async fn record_disconnect(
        &mut self,
        mut error: CompletionFailure,
        transport: ConnectionMode,
        recovery: ProviderRecovery,
        conn_reason_kind: ModelConnectionReasonKind,
        now_unix_ms: i64,
    ) -> Result<CompletionFailure, CompletionFailure> {
        let context = self.context;
        let retry = self.retry;
        let fallback = (recovery == ProviderRecovery::HttpFallback)
            .then(|| trace_label(ConnectionMode::Http).to_owned());
        if let Some(pending) = self.pending_reconnect.as_mut() {
            pending.retry = retry;
            pending.reason_kind = conn_reason_kind;
            if fallback.is_some() {
                pending.fallback_transport = fallback;
            }
        } else {
            self.incident_seq = self.incident_seq.saturating_add(1);
            let incident_id = self.incident_seq;
            let fact = pl_model_types::model::ModelConnectionFact {
                generation: context.current_generation(),
                incident_id,
                kind: pl_model_types::model::ModelConnectionEventKind::Disconnected,
                transport: trace_label(transport).to_owned(),
                fallback_transport: fallback.clone(),
                retry,
                max_retries: MODEL_MAX_RETRIES,
                recoverable: true,
                reason_kind: Some(conn_reason_kind),
                reason: Some(error.to_string()),
                duration_ms: None,
            };
            match context.admit_connection(fact).await {
                Ok(()) => {
                    self.pending_reconnect = Some(PendingReconnect {
                        incident_id,
                        disconnected_at: std::time::Instant::now(),
                        disconnected_unix_ms: now_unix_ms,
                        initial_transport: trace_label(transport).to_owned(),
                        fallback_transport: fallback,
                        retry,
                        reason_kind: conn_reason_kind,
                    });
                }
                Err(pl_model_types::model::ModelMemberError::Cancelled) => {
                    error.cancelled = true;
                    self.report.stop = Some(ModelRecoveryStopReason::Cancelled);
                    return Err(error);
                }
                Err(pl_model_types::model::ModelMemberError::Closed) => {}
                Err(cause) => {
                    self.report.stop = Some(ModelRecoveryStopReason::SaveFailed);
                    return Err(error.with_recovery_error(PureError::LlmError(cause.to_string())));
                }
            }
        }

        Ok(error)
    }
}
