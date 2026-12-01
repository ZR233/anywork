//! Adapt terminal execution facts to the model layer's billing decoder.
use pl_model::completion::InferenceBillingRecord;
use pl_model::runtime::CommittedModelBillingInput;

use super::{AttemptOutcome, journal::AttemptUpdate};
use crate::model::ModelError;

/// Reads the existing settlement for a committed model attempt.
pub fn model_committed_sub_attempt_billing(
    attempt: &AttemptUpdate,
) -> Result<Option<InferenceBillingRecord>, ModelError> {
    let AttemptOutcome::Committed(output) = &attempt.outcome else {
        return Ok(None);
    };
    pl_model::runtime::model_committed_sub_attempt_billing(CommittedModelBillingInput {
        turn_id: &attempt.turn_id,
        attempt_id: &attempt.attempt_id,
        request_metadata: attempt.request_metadata.as_ref(),
        output,
    })
}
