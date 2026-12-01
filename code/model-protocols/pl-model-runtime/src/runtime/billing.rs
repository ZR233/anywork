//! 从已提交的模型 attempt 事实构造稳定的计费记录。
//!
//! 模型回执的解释由模型层统一处理，执行器在边界提供冻结的请求和已提交的结果。

use crate::completion::{InferenceAttemptOutcome, InferenceBillingRecord};
use pl_model_types::context::OpaquePayload;
use pl_model_types::model::{ApiCallEvent, ModelError, ModelFailureKind, ModelStepOutput};
use serde::{Deserialize, Serialize};

const SETTLEMENT_FORMAT: &str = "pl.model.sub-attempt-settlement";
const SETTLEMENT_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelRecoveryStopReason {
    BudgetExhausted,
    SideEffects,
    SaveFailed,
    RepairFailed,
    WaitUnrepresentable,
    ContextCompactionRequired,
    PermanentFailure,
    Cancelled,
}

impl ModelRecoveryStopReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BudgetExhausted => "budgetExhausted",
            Self::SideEffects => "sideEffects",
            Self::SaveFailed => "saveFailed",
            Self::RepairFailed => "repairFailed",
            Self::WaitUnrepresentable => "waitUnrepresentable",
            Self::ContextCompactionRequired => "contextCompactionRequired",
            Self::PermanentFailure => "permanentFailure",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRecoveryDecision {
    pub failure_kind: pl_protocol::ProviderFailureKind,
    pub recovery: pl_protocol::ProviderRecovery,
    pub retry: u32,
    pub max_retries: u32,
    pub effective_wait_millis: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_failure: Option<pl_protocol::ProviderFailure>,
}

impl ModelRecoveryDecision {
    pub(super) fn encode(&self) -> Result<OpaquePayload, serde_json::Error> {
        Ok(OpaquePayload::new(
            "pl.model.recovery-decision",
            1,
            serde_json::to_string(self)?,
        )
        .expect("constant recovery decision format and version"))
    }
}

pub fn model_recovery_decision(
    payload: &OpaquePayload,
) -> Result<ModelRecoveryDecision, ModelError> {
    decode(payload, "pl.model.recovery-decision", 1)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSubAttemptReceipt {
    pub turn_id: Option<String>,
    pub attempt_id: String,
    pub logical_request_id: String,
    pub generation: u32,
    pub retry: u32,
    pub provider_failure: Option<pl_protocol::ProviderFailure>,
    pub message: Option<String>,
    pub billing: InferenceBillingRecord,
}

impl ModelSubAttemptReceipt {
    pub(super) fn encode(&self) -> Result<OpaquePayload, serde_json::Error> {
        Ok(OpaquePayload::new(
            SETTLEMENT_FORMAT,
            SETTLEMENT_VERSION,
            serde_json::to_string(self)?,
        )
        .expect("constant settlement format and version"))
    }
}

/// Validates an original owner's settlement envelope and returns its frozen receipt.
pub fn model_sub_attempt_receipt(
    settlement: &ApiCallEvent,
) -> Result<ModelSubAttemptReceipt, ModelError> {
    let receipt: ModelSubAttemptReceipt =
        decode_sub_attempt(&settlement.payload, SETTLEMENT_VERSION)?;
    if receipt.attempt_id != settlement.attempt_id
        || receipt.turn_id != settlement.turn_id
        || receipt.generation != settlement.generation
    {
        return Err(invalid(std::io::Error::other(
            "settlement receipt identity mismatch",
        )));
    }
    Ok(receipt)
}

/// Opens a saved original at the History or Current read boundary. Legacy v1 records retain
/// their as-recorded source and frozen accounting. They never enter current admission.
pub fn model_saved_sub_attempt_receipt(
    payload: &OpaquePayload,
) -> Result<ModelSubAttemptReceipt, ModelError> {
    let version = match payload.version() {
        1 => 1,
        _ => SETTLEMENT_VERSION,
    };
    decode_sub_attempt(payload, version)
}

fn decode_sub_attempt(
    payload: &OpaquePayload,
    version: u32,
) -> Result<ModelSubAttemptReceipt, ModelError> {
    let receipt: ModelSubAttemptReceipt = decode(payload, SETTLEMENT_FORMAT, version)?;
    let matches_billing_identity = receipt.billing.attempt.as_ref().is_some_and(|attempt| {
        attempt.core_attempt_id == receipt.attempt_id
            && attempt.generation == receipt.generation
            && attempt.logical_request_id == receipt.logical_request_id
    });
    if receipt.attempt_id.is_empty()
        || receipt.turn_id.as_ref().is_some_and(String::is_empty)
        || (version == 1 && receipt.turn_id.is_none())
        || receipt.logical_request_id.is_empty()
        || !matches_billing_identity
        || receipt.billing.inference_id
            != model_sub_attempt_id(&receipt.attempt_id, receipt.generation)
    {
        return Err(invalid(std::io::Error::other(
            "settlement receipt identity mismatch",
        )));
    }
    Ok(receipt)
}

/// Stable recorded inference identity for one physical attempt generation.
pub fn model_sub_attempt_id(attempt: &str, generation: u32) -> String {
    format!("sub-attempt:{}:{attempt}:{generation}", attempt.len())
}

/// Frozen facts from an invocation whose response the execution owner committed.
#[derive(Debug, Clone, Copy)]
pub struct CommittedModelBillingInput<'a> {
    pub turn_id: &'a str,
    pub attempt_id: &'a str,
    pub request_metadata: Option<&'a OpaquePayload>,
    pub output: &'a ModelStepOutput,
}

/// Original model material to read for one main attempt.
#[derive(Debug, Clone, Copy)]
pub enum ModelAttemptBillingInput<'a> {
    Committed(CommittedModelBillingInput<'a>),
    /// The owner did not commit the model output. A provider may still have succeeded and billed it.
    Uncommitted {
        turn_id: &'a str,
        attempt_id: &'a str,
        result: Result<&'a ModelStepOutput, &'a ModelError>,
    },
}

/// Reads the already counted settlement of a committed result for context and throughput.
pub fn model_committed_sub_attempt_billing(
    attempt: CommittedModelBillingInput<'_>,
) -> Result<Option<InferenceBillingRecord>, ModelError> {
    model_attempt_billing(ModelAttemptBillingInput::Committed(attempt))
        .map(|mut records| records.pop())
}

/// Reads the original settlements in generation order without repricing or filling missing usage.
///
/// A committed response with settlements must agree with its frozen request and final settlement.
/// An uncommitted result retains each provider's recorded outcome and observed usage.
pub fn model_attempt_billing(
    attempt: ModelAttemptBillingInput<'_>,
) -> Result<Vec<InferenceBillingRecord>, ModelError> {
    match attempt {
        ModelAttemptBillingInput::Committed(input) => {
            let Some(frame) = super::thread_model::model_response_receipt(input.output)? else {
                return Ok(Vec::new());
            };
            let records = decode_billing_records(
                input.turn_id,
                input.attempt_id,
                &frame.response.settlements,
            )?;
            validate_committed_billing(input, &frame, &records)?;
            Ok(records)
        }
        ModelAttemptBillingInput::Uncommitted {
            turn_id,
            attempt_id,
            result,
        } => {
            let settlements = match result {
                Ok(output) => super::thread_model::model_response_receipt(output)?
                    .map(|frame| frame.response.settlements),
                Err(error)
                    if error
                        .details
                        .as_ref()
                        .is_some_and(|details| details.format() == "pl.model.failure") =>
                {
                    super::thread_model::model_failure_receipt(error)?
                        .map(|frame| frame.settlements)
                }
                Err(_) => None,
            };
            decode_billing_records(
                turn_id,
                attempt_id,
                settlements.as_deref().unwrap_or_default(),
            )
        }
    }
}

fn decode_billing_records(
    turn_id: &str,
    attempt_id: &str,
    settlements: &[OpaquePayload],
) -> Result<Vec<InferenceBillingRecord>, ModelError> {
    settlements
        .iter()
        .enumerate()
        .map(|(generation, payload)| {
            model_sub_attempt_receipt(&ApiCallEvent {
                turn_id: Some(turn_id.to_owned()),
                attempt_id: attempt_id.to_owned(),
                generation: u32::try_from(generation).map_err(invalid)?,
                payload: payload.clone(),
            })
            .map(|receipt| receipt.billing)
        })
        .collect()
}

fn validate_committed_billing(
    input: CommittedModelBillingInput<'_>,
    frame: &super::thread_model::ModelResponseReceipt,
    records: &[InferenceBillingRecord],
) -> Result<(), ModelError> {
    let Some((last, prior)) = records.split_last() else {
        return Ok(());
    };
    if input.output.attempt_id != input.attempt_id {
        return Err(invalid(std::io::Error::other(
            "committed response belongs to another attempt",
        )));
    }
    let metadata = input.request_metadata.ok_or_else(|| {
        invalid(std::io::Error::other(
            "committed response has no frozen request binding",
        ))
    })?;
    let request = super::thread_model::model_request_receipt(metadata)?;
    let binding = &request.binding;
    if *binding != frame.binding
        || records.iter().any(|record| {
            record.account_id != binding.account_id
                || record.model_id.as_deref() != Some(binding.model_id.as_str())
                || record.purpose.as_deref() != Some(binding.purpose.as_str())
                || record.context_window != binding.context_window
        })
        || last.requested_service_tier != request.requested_service_tier
        || last.effort != request.reasoning.and_then(|reasoning| reasoning.effort)
    {
        return Err(invalid(std::io::Error::other(
            "committed response differs from the frozen request binding",
        )));
    }
    let response = &frame.response;
    if last.accounting != response.accounting
        || input.output.usage != super::thread_model::usage(&response.accounting.usage)
        || last.attempt.as_ref().is_none_or(|metadata| {
            metadata.outcome != InferenceAttemptOutcome::Succeeded
                || metadata.usage_is_terminal != response.usage_is_terminal
                || prior.iter().any(|record| {
                    record.attempt.as_ref().is_none_or(|earlier| {
                        earlier.outcome == InferenceAttemptOutcome::Succeeded
                            || earlier.logical_request_id != metadata.logical_request_id
                    })
                })
        })
    {
        return Err(invalid(std::io::Error::other(
            "settlement does not describe the committed response",
        )));
    }
    Ok(())
}

fn invalid(source: impl std::error::Error + Send + Sync + 'static) -> ModelError {
    super::thread_model::failure(ModelFailureKind::UnsupportedContent, source)
}

fn decode<T: serde::de::DeserializeOwned>(
    payload: &OpaquePayload,
    format: &str,
    version: u32,
) -> Result<T, ModelError> {
    if payload.format() != format || payload.version() != version {
        return Err(invalid(std::io::Error::other(
            "unsupported model billing receipt",
        )));
    }
    serde_json::from_str(payload.content()).map_err(invalid)
}

#[cfg(test)]
mod tests {
    #[test]
    fn historical_orchestration_values_round_trip_without_changing_admission_bytes() {
        let encoded = concat!(
            r#"{"toolSchemaEstimatedTokens":0,"toolResultEstimatedTokens":0,"toolCalls":2,"#,
            r#""parallelCandidates":0,"actualParallelCalls":0,"toolBatchElapsedMillis":0,"#,
            r#""toolExecutionMillis":0,"toolCriticalPathMillis":0,"toolCacheHits":0,"#,
            r#""duplicateSuppressed":0,"programCount":0,"programToolCalls":0,"#,
            r#""transportAttempts":1,"continuationAttempts":0,"continuationUsed":0,"#,
            r#""continuationInvalid":0,"httpFallbacks":0}"#,
        );
        let historical: crate::completion::InferenceOrchestrationMetrics =
            serde_json::from_str(encoded).unwrap();
        assert_eq!(serde_json::to_string(&historical).unwrap(), encoded);
        let mut unknown = crate::completion::InferenceOrchestrationMetrics::default();
        assert_eq!(unknown.parallel_saved_millis(), None);
        unknown.merge(&historical);
        assert_eq!(unknown.actual_parallel_calls, None);
        assert_eq!(unknown.parallel_saved_millis(), None);
    }
}
