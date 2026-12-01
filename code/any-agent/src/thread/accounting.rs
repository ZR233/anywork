//! Adapt terminal execution facts to the model layer's billing decoder.
use pl_model::completion::InferenceBillingRecord;
use pl_model::runtime::{CommittedModelBillingInput, ModelAttemptBillingInput};

use super::{AttemptOutcome, journal::AttemptUpdate};
use crate::model::ModelError;

/// Reads the original settlements for every generation of a main attempt.
pub(super) fn model_attempt_billing(
    attempt: &AttemptUpdate,
) -> Result<Vec<InferenceBillingRecord>, ModelError> {
    let uncommitted = |result| ModelAttemptBillingInput::Uncommitted {
        turn_id: &attempt.turn_id,
        attempt_id: &attempt.attempt_id,
        result,
    };
    let input = match &attempt.outcome {
        AttemptOutcome::Running | AttemptOutcome::Interrupted => return Ok(Vec::new()),
        AttemptOutcome::Committed(output) => {
            ModelAttemptBillingInput::Committed(CommittedModelBillingInput {
                turn_id: &attempt.turn_id,
                attempt_id: &attempt.attempt_id,
                request_metadata: attempt.request_metadata.as_ref(),
                output,
            })
        }
        AttemptOutcome::Rejected { output, .. } => uncommitted(Ok(output)),
        AttemptOutcome::Cancelled { result } => {
            uncommitted(result.as_ref().map_err(|error| error.as_ref()))
        }
        AttemptOutcome::Failed(error) => uncommitted(Err(error)),
    };
    pl_model::runtime::model_attempt_billing(input)
}

/// Reads the existing settlement for a committed model attempt.
pub fn model_committed_sub_attempt_billing(
    attempt: &AttemptUpdate,
) -> Result<Option<InferenceBillingRecord>, ModelError> {
    if !matches!(attempt.outcome, AttemptOutcome::Committed(_)) {
        return Ok(None);
    }
    model_attempt_billing(attempt).map(|mut records| records.pop())
}
