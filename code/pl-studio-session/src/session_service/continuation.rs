//! Native continuation and its bounded, owner-epoch operation receipts.
use anyhow::Result;
use pl_studio_protocol::{
    CommandEffectPoint, ContinuationDisposition, ContinuationOperationState,
    ContinuationOperationView, ContinueThreadRequest, ContinueThreadResponse, ResourceStamp,
    StudioCommandReceipt, StudioError, StudioErrorCode, StudioErrorReason,
};

use super::{SessionGeneration, SessionService};
use crate::{
    command_receipts::{command_receipt, validate_operation_id},
    interaction_command::{UserThreadAction, ensure_thread_not_archived, ensure_user_root_target},
};

/// Fails closed when a caller's frozen identity is not the one the Thread currently publishes.
fn stale_identity(
    reason: StudioErrorReason,
    message: &'static str,
    extra: serde_json::Value,
) -> anyhow::Error {
    anyhow::Error::new(
        StudioError::new(StudioErrorCode::Conflict, message, false).with_reason(reason, extra),
    )
}

impl<G: SessionGeneration> SessionService<G> {
    /// Resume is accepted in RAM; repeated requests read the original bounded owner receipt.
    pub async fn continue_thread(
        &self,
        thread_id: String,
        request: ContinueThreadRequest,
    ) -> Result<ContinueThreadResponse> {
        validate_operation_id(&request.operation_id)?;
        let record = self
            .reads
            .canonical()
            .require_directory_thread(&thread_id)?;
        ensure_user_root_target(&record, UserThreadAction::Continue)?;
        let core_request = any_agent::thread::ResumeRequest {
            operation_id: request.operation_id.clone(),
            expected_continuation_token: request.expected_continuation_token.clone(),
            request_digest: Some(resume_request_digest(
                &thread_id,
                &request.expected_continuation_token,
                request.expected_model_route_revision,
            )),
        };
        let saved_epoch = if let Some(thread) = self
            .reads
            .resident_for_thread(&thread_id)
            .and_then(|session| session.native_thread(&thread_id))
        {
            if let any_agent::thread::ContinuationRead::Known(operation) = thread
                .read_resume(core_request.clone())
                .await
                .map_err(control_error)?
            {
                return Ok(self.continue_response(thread_id, operation));
            }
            None
        } else {
            self.reads
                .canonical()
                .require_member_read(&record.id, &record.workspace_id)?;
            // Strict Current only: the selected path is product-owned, the host supplies
            // its existing codec/normalization. No writer, History or activation is opened.
            let path = self
                .reads
                .storage
                .session_paths(&record.workspace_id, &record.id)?;
            let state = (self.current_store)(path.root().to_path_buf(), &record.id);
            let saved = Box::pin(state.load_current())
                .await?
                .filter(|saved| {
                    saved
                        .recovery_continuation()
                        .is_some_and(|point| point.id == request.expected_continuation_token)
                })
                .ok_or_else(|| control_error(any_agent::thread::ThreadError::StaleContinuation))?;
            check_route_revision(
                &saved.state.to_paused_snapshot(),
                request.expected_model_route_revision,
            )?;
            Some(saved.saved_runtime_epoch)
        };
        anyhow::ensure!(
            self.native.runtime_is_ready(),
            "Studio runtime is not ready"
        );
        let (record, thread, session, agent_operation) = self
            .prepare_prompt_admission(
                &thread_id,
                UserThreadAction::Continue,
                &request.operation_id,
            )
            .await?;
        ensure_thread_not_archived(&record, UserThreadAction::Continue)?;
        // Activation precedes the per-agent operation permit. Recheck after acquiring that permit.
        match thread.read_resume(core_request.clone()).await {
            Ok(any_agent::thread::ContinuationRead::Known(operation)) => {
                return Ok(self.continue_response(thread_id, operation));
            }
            Ok(any_agent::thread::ContinuationRead::NotAccepted) => {}
            // The owner validates this handoff atomically with admission below.
            Err(any_agent::thread::ThreadError::StaleContinuation) if saved_epoch.is_some() => {}
            Err(error) => return Err(control_error(error)),
        }
        check_route_revision(&thread.snapshot(), request.expected_model_route_revision)?;
        let config_revision = self.config.native_runtime_revision()?;
        tokio::select! {
            biased;
            () = self.shutdown.committed() => anyhow::bail!("Studio is shutting down"),
            prepared = self.native.prepare_input_model(&session, &thread_id, &thread) => prepared?,
        }
        self.validate_prompt_owner(&thread_id, &session, &thread)?;
        check_route_revision(&thread.snapshot(), request.expected_model_route_revision)?;
        anyhow::ensure!(
            config_revision == self.config.native_runtime_revision()?
                && !self.shutdown.is_committed(),
            "runtime configuration or lifecycle changed during continuation"
        );
        let options = any_agent::thread::input::InputDriverOptions {
            max_model_steps: any_agent::thread::ModelStepLimit::Unlimited,
        };
        let operation = match saved_epoch {
            Some(epoch) => {
                thread
                    .resume_from_checkpoint(core_request, options, epoch)
                    .await
            }
            None => thread.resume_execution(core_request, options).await,
        }
        .map_err(control_error)?;
        drop(agent_operation);
        self.residency.touch(&thread_id);
        Ok(self.continue_response(thread_id, operation))
    }

    fn continuation_receipt(
        &self,
        thread_id: &str,
        operation: &any_agent::thread::ContinuationOperation,
    ) -> StudioCommandReceipt {
        let mut receipt = command_receipt(
            operation.request.operation_id.clone(),
            true,
            vec![ResourceStamp {
                resource_key: format!("thread-execution:{thread_id}"),
                owner_epoch: operation.acceptance_epoch.to_string(),
                revision: operation.accepted_revision,
            }],
            CommandEffectPoint::Immediate,
            false,
        );
        receipt.effective = false;
        receipt.requires_identity_observation = true;
        receipt
    }

    fn continue_response(
        &self,
        thread_id: String,
        operation: any_agent::thread::ContinuationOperation,
    ) -> ContinueThreadResponse {
        let receipt = self.continuation_receipt(&thread_id, &operation);
        ContinueThreadResponse {
            thread_id,
            input_id: operation.request.operation_id,
            continuation_id: operation.request.expected_continuation_token,
            cursor: operation.accepted_revision,
            receipt,
        }
    }

    pub async fn read_continuation_operation(
        &self,
        thread_id: String,
        operation_id: String,
        expected_continuation_token: String,
    ) -> Result<ContinuationOperationView> {
        validate_operation_id(&operation_id)?;
        self.reads
            .canonical()
            .require_directory_thread(&thread_id)?;
        // Read-only lookup never activates a cold owner and never consults History for deduplication.
        let thread = self
            .reads
            .resident_for_thread(&thread_id)
            .and_then(|session| session.native_thread(&thread_id))
            .ok_or_else(|| control_error(any_agent::thread::ThreadError::StaleContinuation))?;
        let request = any_agent::thread::ResumeRequest {
            operation_id: operation_id.clone(),
            expected_continuation_token: expected_continuation_token.clone(),
            request_digest: None,
        };
        match thread.read_resume(request).await.map_err(control_error)? {
            any_agent::thread::ContinuationRead::NotAccepted => Ok(ContinuationOperationView {
                thread_id,
                operation_id,
                expected_continuation_token,
                state: ContinuationOperationState::NotAccepted,
                acceptance_epoch: None,
                execution_id: None,
                turn_id: None,
                accepted_revision: None,
                disposition: None,
                receipt: None,
            }),
            any_agent::thread::ContinuationRead::Known(operation) => {
                let receipt = self.continuation_receipt(&thread_id, &operation);
                let disposition = match operation.disposition {
                    any_agent::thread::ContinuationDisposition::Scheduled => {
                        ContinuationDisposition::Scheduled
                    }
                    any_agent::thread::ContinuationDisposition::Effective => {
                        ContinuationDisposition::Effective
                    }
                    any_agent::thread::ContinuationDisposition::NotExecuted(reason) => {
                        ContinuationDisposition::NotExecuted(format!("{reason:?}"))
                    }
                };
                Ok(ContinuationOperationView {
                    thread_id,
                    operation_id,
                    expected_continuation_token,
                    state: ContinuationOperationState::Known,
                    acceptance_epoch: Some(operation.acceptance_epoch.to_string()),
                    execution_id: Some(operation.execution_id),
                    turn_id: Some(operation.turn_id),
                    accepted_revision: Some(operation.accepted_revision),
                    disposition: Some(disposition),
                    receipt: Some(receipt),
                })
            }
        }
    }
}

/// Freeze the caller's route CAS in the bounded RAM receipt; no persisted identity is consulted.
fn resume_request_digest(thread_id: &str, token: &str, route_revision: u64) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(b"pl.studio.continuation-request\0");
    hasher.update(thread_id.as_bytes());
    hasher.update([0]);
    hasher.update(b"continuation");
    hasher.update([0]);
    hasher.update(token.as_bytes());
    hasher.update([0]);
    hasher.update(route_revision.to_le_bytes());
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

fn control_error(error: any_agent::thread::ThreadError) -> anyhow::Error {
    match error {
        any_agent::thread::ThreadError::StaleContinuation => stale_identity(
            StudioErrorReason::StaleContinuation,
            "The continuation token is no longer current",
            serde_json::json!({}),
        ),
        any_agent::thread::ThreadError::InvalidIdentity => anyhow::Error::new(StudioError::new(
            StudioErrorCode::Conflict,
            "Resume operation identity conflicts with its original request",
            false,
        )),
        error => anyhow::Error::new(error),
    }
}

/// Compares the caller's frozen route revision with the saved route extension.
fn check_route_revision(state: &any_agent::thread::ThreadSnapshot, expected: u64) -> Result<()> {
    let (record, _) = crate::model_route::route_record(state, false)?
        .ok_or_else(|| anyhow::anyhow!("Thread has no saved model route"))?;
    if record.revision != expected {
        return Err(pl_studio_config::ConfigRuntimeError::StaleRevision {
            expected,
            actual: record.revision,
        }
        .into());
    }
    Ok(())
}
