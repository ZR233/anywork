//! MCP projection of existing prompt-bound workflow receipts.
use super::*;
use std::time::SystemTime;

#[derive(Clone, Copy)]
pub(super) enum Disposition {
    Direct,
    PromptBound { may_interact: bool },
    ProgramControl,
}

pub(super) struct InteractionCalls {
    pub(super) workflow: Option<Arc<super::super::acp_business::AcpWorkflowPlanOwner>>,
    opened_at: String,
}

impl Default for InteractionCalls {
    fn default() -> Self {
        Self {
            workflow: None,
            opened_at: pl_studio_protocol::time::format_utc_rfc3339(SystemTime::now()),
        }
    }
}

impl InteractionCalls {
    pub(super) fn reply(
        &self,
        id: String,
        status: InteractionStatus,
        mut receipt: HostResult,
        first_acceptance: bool,
    ) -> Result<HostCallOutcome, HostError> {
        if first_acceptance && matches!(status, InteractionStatus::Pending) {
            receipt.interaction_id = Some(id.clone());
        }
        Ok(HostCallOutcome::Accepted(self.call(id, status, receipt)?))
    }

    pub(super) async fn get(
        &self,
        task: &str,
        observer: CancellationToken,
    ) -> Result<HostCall, HostError> {
        let id = task
            .strip_prefix("task:")
            .ok_or(HostError::CallUnavailable)?;
        let owner = self.workflow.as_ref().ok_or(HostError::CallUnavailable)?;
        let reply = owner
            .query_interaction_receipt(id, &observer)
            .await
            .map_err(|_| HostError::ResultUnavailable)?
            .ok_or(HostError::CallUnavailable)?;
        let status = reply.status();
        let (value, _) = reply
            .into_parts()
            .map_err(|_| HostError::ResultUnavailable)?;
        self.call(id.to_owned(), status, HostResult::json(value, false))
    }

    pub(super) async fn cancel(&self, task: &str) -> Result<(), HostError> {
        let id = task
            .strip_prefix("task:")
            .ok_or(HostError::CallUnavailable)?;
        let owner = self.workflow.as_ref().ok_or(HostError::CallUnavailable)?;
        let receipt = owner
            .list_interaction_receipts()
            .await
            .map_err(|_| HostError::ResultUnavailable)?
            .into_iter()
            .find(|receipt| receipt.interaction_id == id)
            .ok_or(HostError::CallUnavailable)?;
        // An admitted question or confirmation is decided through its Studio card.
        if matches!(receipt.status, InteractionStatus::Pending) {
            return Err(HostError::InvalidRequest);
        }
        Ok(())
    }

    fn call(
        &self,
        id: String,
        status: InteractionStatus,
        receipt: HostResult,
    ) -> Result<HostCall, HostError> {
        let state = match status {
            InteractionStatus::Pending => HostCallState::AwaitingInteraction(receipt),
            InteractionStatus::Resolved => HostCallState::Complete(receipt),
            InteractionStatus::Cancelled => HostCallState::Cancelled {
                partial_result: Some(receipt),
            },
            InteractionStatus::NotFound => return Err(HostError::CallUnavailable),
        };
        Ok(HostCall {
            call_id: format!("task:{id}"),
            created_at: self.opened_at.clone(),
            updated_at: self.opened_at.clone(),
            ttl_ms: None,
            poll_interval_ms: None,
            state,
        })
    }
}
