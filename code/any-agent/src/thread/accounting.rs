//! Adapt terminal execution facts to the model layer's billing decoder.
use pl_model::completion::{InferenceAttemptOutcome, InferenceBillingRecord};
use pl_model::model::usage::model_usage;
use pl_model::runtime::{
    CommittedModelBillingInput, ModelAttemptBillingInput, model_sub_attempt_receipt,
};

use super::{AttemptOutcome, ThreadEffectBatch, UsageSummary, journal::AttemptUpdate};
use crate::model::{ModelError, ModelUsage};
use crate::usage::{UsageOutcome, UsageSource};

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

/// Folds earlier generations and returns the last sample's original terminal flag.
pub(super) fn fold_model_generations(
    summary: &mut UsageSummary,
    effect: &ThreadEffectBatch,
    attempt: &AttemptUpdate,
    terminal_usage: &ModelUsage,
) -> Option<bool> {
    let mut records = match model_attempt_billing(attempt) {
        Ok(records) => records,
        Err(error) => {
            // Publication still owns an independent logical terminal observation.
            tracing::warn!(
                thread_id = %effect.thread_id,
                attempt_id = %attempt.attempt_id,
                %error,
                "could not fold original model settlements"
            );
            return None;
        }
    };
    let last = records.pop()?;
    if model_usage(&last.accounting.usage) != *terminal_usage {
        tracing::warn!(
            thread_id = %effect.thread_id,
            attempt_id = %attempt.attempt_id,
            inference_id = %last.inference_id,
            "terminal usage cannot be reconciled with the final model settlement"
        );
        return None;
    }
    summary.pricing.add_costs(&last.accounting.costs);
    for record in records {
        fold_settlement_usage(summary, effect, Some(attempt.turn_id.clone()), record);
    }
    last.attempt.map(|settlement| settlement.usage_is_terminal)
}

/// Folds only original auxiliary receipts delivered by this commit, including after restore.
pub(super) fn fold_auxiliary_model_usage(summary: &mut UsageSummary, effect: &ThreadEffectBatch) {
    for event in effect.auxiliary_settlements.iter() {
        match model_sub_attempt_receipt(event) {
            Ok(receipt) => {
                fold_settlement_usage(summary, effect, event.turn_id.clone(), receipt.billing)
            }
            Err(error) => tracing::warn!(
                thread_id = %effect.thread_id,
                attempt_id = %event.attempt_id,
                %error,
                "could not fold original auxiliary settlement"
            ),
        }
    }
}

fn fold_settlement_usage(
    summary: &mut UsageSummary,
    effect: &ThreadEffectBatch,
    turn_id: Option<String>,
    record: InferenceBillingRecord,
) {
    let settlement = record.attempt.expect("validated model settlement");
    let outcome = match settlement.outcome {
        InferenceAttemptOutcome::Succeeded => UsageOutcome::Succeeded,
        InferenceAttemptOutcome::Failed => UsageOutcome::Failed,
        InferenceAttemptOutcome::Cancelled => UsageOutcome::Cancelled,
    };
    summary.add_usage_sample(
        &model_usage(&record.accounting.usage),
        UsageSource {
            thread_id: effect.thread_id.clone(),
            call_id: record.inference_id,
            turn_id,
            effect_sequence: effect.sequence,
            observed_at: record.recorded_at,
            purpose: record.purpose,
            outcome,
        },
        false,
        None,
        Some(settlement.usage_is_terminal),
    );
    summary.pricing.add_costs(&record.accounting.costs);
}
