//! Turns Runtime review-dispatch outcomes into immutable Session diagnostics.
use super::agent_review::{ReviewDeliverySource, ReviewForward, ReviewForwardReason};
pub(crate) use pl_studio_session::review_delivery::{
    DeliveryExceptionOutcome, DeliveryExceptionReason, WorkspaceFailure, WorkspaceFailureCertainty,
};
pub(crate) use pl_studio_session::review_delivery::{
    DeliveryObservation, LEGACY_MESSAGE_VERSION, MESSAGE_FORMAT, MESSAGE_VERSION,
    ReviewDeliveryException, ReviewDeliveryFact, ReviewDeliveryFactExt,
};

pub(crate) fn from_forward(
    reviewer: &str,
    turn: &str,
    input: Option<&str>,
    source_terminal: (u64, Option<&str>),
    target: &str,
    observation: ReviewDeliverySource,
    forward: &ReviewForward,
) -> Option<ReviewDeliveryException> {
    let (terminal_sequence, original_report_id) = source_terminal;
    let (message_id, outcome) = match forward {
        ReviewForward::Rejected { message_id, reason } => (
            message_id,
            DeliveryExceptionOutcome::Rejected {
                reason: reason.into(),
            },
        ),
        ReviewForward::Unconfirmed { message_id, reason } => (
            message_id,
            DeliveryExceptionOutcome::Unconfirmed {
                reason: reason.into(),
            },
        ),
        ReviewForward::NotRequested
        | ReviewForward::NotRequired
        | ReviewForward::Accepted { .. } => return None,
    };
    Some(ReviewDeliveryException {
        reviewer_id: reviewer.into(),
        turn_id: turn.into(),
        input_id: input.map(str::to_owned),
        terminal_sequence,
        target_agent_id: target.into(),
        feedback_message_id: message_id.clone(),
        original_report_id: original_report_id.map(str::to_owned),
        observation: match observation {
            ReviewDeliverySource::LiveTerminal => DeliveryObservation::LiveTerminal,
            ReviewDeliverySource::Reconciliation => DeliveryObservation::Reconciliation,
        },
        outcome,
    })
}

impl From<&ReviewForwardReason> for DeliveryExceptionReason {
    fn from(reason: &ReviewForwardReason) -> Self {
        match reason {
            ReviewForwardReason::RecoveryRequiresScheduling => Self::RecoveryRequiresScheduling,
            ReviewForwardReason::MissingFrozenBaseline => Self::MissingFrozenBaseline,
            ReviewForwardReason::TargetChanged => Self::TargetChanged,
            ReviewForwardReason::TargetUnavailable => Self::TargetUnavailable,
            ReviewForwardReason::AdmissionRejected(error) => {
                Self::AdmissionRejected(super::agent_review::error_chain(error.as_ref()))
            }
            ReviewForwardReason::IdentityConflict => Self::IdentityConflict,
            ReviewForwardReason::StorageUnavailable(error) => {
                Self::StorageUnavailable(super::agent_review::error_chain(error.as_ref()))
            }
            ReviewForwardReason::SendUnconfirmed(error) => {
                Self::SendUnconfirmed(super::agent_review::error_chain(error.as_ref()))
            }
            ReviewForwardReason::WorkspaceCheckRejected(error) => {
                Self::WorkspaceCheckRejected(WorkspaceFailure {
                    certainty: if error.is_unconfirmed() {
                        WorkspaceFailureCertainty::Unconfirmed
                    } else {
                        WorkspaceFailureCertainty::Invalid
                    },
                    source: super::agent_review::error_chain(error.as_ref()),
                })
            }
        }
    }
}
