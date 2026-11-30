//! Billing uses producer receipts and committed timestamps, never current pricing.
use crate::InferenceBillingRecord;
use anyhow::Result;
use pl_core::model::ApiCallEvent;
use pl_core::thread::ThreadEffectBatch;

#[derive(Debug, Clone)]
pub(crate) struct BillingFact {
    pub status: super::super::storage::calls::CallStatus,
    pub record: InferenceBillingRecord,
    pub auxiliary: bool,
    pub turn_id: Option<String>,
    pub settlement: pl_core::context::OpaquePayload,
}

fn sub_attempt_fact(settlement: &ApiCallEvent) -> Result<BillingFact> {
    use super::super::storage::calls::CallStatus;
    use pl_model::completion::InferenceAttemptOutcome;
    let receipt = pl_model::runtime::model_sub_attempt_receipt(settlement)?;
    let metadata = receipt
        .billing
        .attempt
        .as_ref()
        .expect("validated settlement metadata");
    Ok(BillingFact {
        status: match metadata.outcome {
            InferenceAttemptOutcome::Succeeded => CallStatus::Committed,
            InferenceAttemptOutcome::Failed => CallStatus::Failed,
            InferenceAttemptOutcome::Cancelled => CallStatus::Cancelled,
        },
        turn_id: settlement.turn_id.clone(),
        settlement: settlement.payload.clone(),
        auxiliary: matches!(
            receipt.billing.purpose.as_deref(),
            Some("title" | "review" | "compaction")
        ),
        record: receipt.billing,
    })
}

pub(crate) fn billing_facts(commit: &ThreadEffectBatch) -> Result<Vec<BillingFact>> {
    use pl_core::thread::AttemptOutcome;
    let Some(attempt) = &commit.attempt else {
        return Ok(Vec::new());
    };
    let outcome = match &attempt.outcome {
        AttemptOutcome::Committed(output) | AttemptOutcome::Rejected { output, .. } => Ok(output),
        AttemptOutcome::Cancelled { result } => result.as_ref(),
        AttemptOutcome::Failed(error) => Err(error),
        AttemptOutcome::Running | AttemptOutcome::Interrupted => return Ok(Vec::new()),
    };
    let receipts = match outcome {
        Ok(output) => pl_model::runtime::model_response_receipt(output)?
            .map(|receipt| receipt.response.settlements),
        Err(error)
            if error
                .details
                .as_ref()
                .is_some_and(|payload| payload.format() == "pl.model.failure") =>
        {
            pl_model::runtime::model_failure_receipt(error)?.map(|receipt| receipt.settlements)
        }
        Err(_) => None,
    };
    receipts
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(generation, payload)| {
            sub_attempt_fact(&ApiCallEvent {
                turn_id: Some(attempt.turn_id.clone()),
                attempt_id: attempt.attempt_id.clone(),
                generation: u32::try_from(generation)?,
                payload,
            })
        })
        .collect()
}
