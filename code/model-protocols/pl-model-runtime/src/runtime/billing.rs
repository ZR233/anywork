//! 从已提交的模型 attempt 事实构造稳定的计费记录。
//!
//! 模型回执的解释由模型层统一处理，执行器在边界提供冻结的请求和已提交的结果。

use crate::completion::{InferenceAttemptOutcome, InferenceBillingRecord};
use pl_model_types::context::OpaquePayload;
use pl_model_types::model::{ApiCallEvent, ModelError, ModelFailureKind, ModelStepOutput};
use serde::{Deserialize, Serialize};

const SETTLEMENT_FORMAT: &str = "pl.model.sub-attempt-settlement";
pub const SETTLEMENT_VERSION: u32 = 3;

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
    let receipt: ModelSubAttemptReceipt = decode_sub_attempt(&settlement.payload)?;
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

/// Opens an already-current saved original without repricing.
/// Old v1/v2 settlements must use `decode_legacy_sub_attempt_receipt` at the storage migration
/// boundary; they are never silently admitted as dual-dimensional receipts.
pub fn model_saved_sub_attempt_receipt(
    payload: &OpaquePayload,
) -> Result<ModelSubAttemptReceipt, ModelError> {
    decode_sub_attempt(payload)
}

fn decode_sub_attempt(payload: &OpaquePayload) -> Result<ModelSubAttemptReceipt, ModelError> {
    let receipt: ModelSubAttemptReceipt = decode(payload, SETTLEMENT_FORMAT, SETTLEMENT_VERSION)?;
    let matches_billing_identity = receipt.billing.attempt.as_ref().is_some_and(|attempt| {
        attempt.core_attempt_id == receipt.attempt_id
            && attempt.generation == receipt.generation
            && attempt.logical_request_id == receipt.logical_request_id
    });
    if receipt.attempt_id.is_empty()
        || receipt.turn_id.as_ref().is_some_and(String::is_empty)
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

/// An old financial receipt is never silently admitted as a current dual-dimensional record.
/// Its original opaque bytes and raw decimal number tokens remain available to the storage owner.
#[derive(Debug, Clone)]
pub struct LegacyModelReceipt {
    pub original: OpaquePayload,
    pub accounting: crate::completion::legacy_billing::LegacyInferenceAccountingV1,
}

/// Decodes only the explicitly enumerated old producer versions; future/current versions fail.
pub fn decode_legacy_model_receipt(
    payload: &OpaquePayload,
) -> Result<LegacyModelReceipt, ModelError> {
    use serde_json::value::RawValue;
    use std::collections::BTreeMap;
    type Object = BTreeMap<String, Box<RawValue>>;
    fn object(raw: &str) -> Result<Object, serde_json::Error> {
        serde_json::from_str(raw)
    }
    let mut value = object(payload.content()).map_err(invalid)?;
    let path: &[&str] = match (payload.format(), payload.version()) {
        ("pl.model.sub-attempt-settlement", 1..=2) => &["billing"],
        ("pl.model.failure", 1..=7) => &[],
        ("pl.model.assistant", 2..=7) => &["receipt", "response"],
        ("pl.model.compaction", 2..=4) => &[],
        _ => {
            return Err(invalid(std::io::Error::other(
                "unsupported legacy financial receipt version",
            )));
        }
    };
    for key in path {
        let raw = value
            .get(*key)
            .ok_or_else(|| invalid(std::io::Error::other("missing legacy receipt object")))?;
        value = object(raw.get()).map_err(invalid)?;
    }
    let raw = value
        .get("accounting")
        .ok_or_else(|| invalid(std::io::Error::other("missing legacy accounting")))?;
    let accounting: crate::completion::legacy_billing::LegacyInferenceAccountingV1 =
        serde_json::from_str(raw.get()).map_err(invalid)?;
    if matches!(payload.format(), "pl.model.failure" | "pl.model.assistant")
        && payload.version() < 4
        && matches!(
            accounting.pricing,
            crate::completion::legacy_billing::LegacyPricingOutcomeV1::NoCharge
        )
    {
        return Err(invalid(std::io::Error::other(
            "no-charge accounting requires legacy receipt version 4",
        )));
    }
    Ok(LegacyModelReceipt {
        original: payload.clone(),
        accounting,
    })
}

#[derive(Debug, Clone)]
pub struct LegacySubAttemptReceiptV1 {
    pub turn_id: Option<String>,
    pub attempt_id: String,
    pub logical_request_id: String,
    pub generation: u32,
    pub retry: u32,
    pub billing: crate::completion::legacy_billing::LegacyInferenceBillingRecordV1,
    pub metadata: std::collections::BTreeMap<String, Box<serde_json::value::RawValue>>,
}

/// Opens settlement v1/v2 without assigning its old amount to a new dimension.
pub fn decode_legacy_sub_attempt_receipt(
    payload: &OpaquePayload,
) -> Result<LegacySubAttemptReceiptV1, ModelError> {
    decode_legacy_model_receipt(payload)?;
    if payload.format() != SETTLEMENT_FORMAT || !matches!(payload.version(), 1..=2) {
        return Err(invalid(std::io::Error::other(
            "unsupported legacy settlement",
        )));
    }
    let receipt: LegacySubAttemptReceiptV1 =
        serde_json::from_str(payload.content()).map_err(invalid)?;
    let attempt: crate::completion::InferenceAttemptMetadata = serde_json::from_str(
        receipt
            .billing
            .metadata
            .get("attempt")
            .ok_or_else(|| invalid(std::io::Error::other("missing legacy attempt")))?
            .get(),
    )
    .map_err(invalid)?;
    if receipt.attempt_id.is_empty()
        || receipt.logical_request_id.is_empty()
        || (payload.version() == 1 && receipt.turn_id.is_none())
        || attempt.core_attempt_id != receipt.attempt_id
        || attempt.generation != receipt.generation
        || attempt.logical_request_id != receipt.logical_request_id
        || receipt.billing.inference_id
            != model_sub_attempt_id(&receipt.attempt_id, receipt.generation)
    {
        return Err(invalid(std::io::Error::other(
            "legacy settlement identity mismatch",
        )));
    }
    Ok(receipt)
}

#[cfg(test)]
mod dual_receipt_tests {
    use super::*;
    use crate::completion::legacy_billing::LegacyPricingOutcomeV1;
    #[test]
    fn old_receipts_retain_lexical_money_and_cannot_enter_current_admission() {
        for (outcome, label) in [
            (
                r#"{"kind":"estimated","cost":{"currency":"USD","amount":0.1234567890123456789012345678},"cacheSavings":{"currency":"USD","amount":1.2300e-9}}"#,
                "estimated",
            ),
            (r#"{"kind":"noCharge"}"#, "noCharge"),
            (r#"{"kind":"disabled"}"#, "disabled"),
            (
                r#"{"kind":"unpriced","reason":"missingCacheUsage"}"#,
                "unpriced",
            ),
        ] {
            let content = format!(
                r#"{{"turnId":"turn","attemptId":"attempt","logicalRequestId":"logical","generation":0,"retry":0,"billing":{{"inferenceId":"sub-attempt:7:attempt:0","attempt":{{"logicalRequestId":"logical","coreAttemptId":"attempt","generation":0,"stage":"stream","outcome":"failed","usageIsTerminal":false}},"accountId":"account","modelId":"sent","modelObservation":{{"configuredModel":"alias","sentModel":"sent","reportedModel":"reported"}},"recordedAt":12,"accounting":{{"usage":{{"inputTokens":10,"outputTokens":2,"cacheReadTokens":null,"cacheWriteTokens":null,"reasoningTokens":null,"totalTokens":12}},"pricing":{outcome},"priceSnapshot":{{"currency":"USD","inputPerMtok":0.0000001234567890123456789}},"requestStartedAt":11}}}}}}"#
            );
            for version in [1, 2] {
                let payload =
                    OpaquePayload::new(SETTLEMENT_FORMAT, version, content.clone()).unwrap();
                let decoded = decode_legacy_model_receipt(&payload).unwrap();
                assert_eq!(decoded.original, payload);
                let settlement = decode_legacy_sub_attempt_receipt(&payload).unwrap();
                assert_eq!(settlement.billing.inference_id, "sub-attempt:7:attempt:0");
                assert_eq!(
                    settlement.billing.metadata["accountId"].get(),
                    r#""account""#
                );
                assert!(
                    settlement.billing.metadata["modelObservation"]
                        .get()
                        .contains("reported")
                );
                assert_eq!(decoded.accounting.request_started_at, Some(11));
                assert_eq!(decoded.accounting.usage.total_tokens, Some(12));
                match (label, &decoded.accounting.pricing) {
                    (
                        "estimated",
                        LegacyPricingOutcomeV1::Estimated {
                            cost,
                            cache_savings,
                        },
                    ) => {
                        assert_eq!(cost.amount.get(), "0.1234567890123456789012345678");
                        assert_eq!(cache_savings.as_ref().unwrap().amount.get(), "1.2300e-9");
                    }
                    ("noCharge", LegacyPricingOutcomeV1::NoCharge)
                    | ("disabled", LegacyPricingOutcomeV1::Disabled)
                    | ("unpriced", LegacyPricingOutcomeV1::Unpriced { .. }) => {}
                    _ => panic!("changed historical outcome"),
                }
                assert!(model_saved_sub_attempt_receipt(&payload).is_err());
                assert!(
                    decoded
                        .accounting
                        .price_snapshot
                        .unwrap()
                        .get()
                        .contains("0.0000001234567890123456789")
                );
            }
        }
        assert!(OpaquePayload::new(SETTLEMENT_FORMAT, 0, "{}").is_err());
        for version in [SETTLEMENT_VERSION, SETTLEMENT_VERSION + 1] {
            let payload = OpaquePayload::new(SETTLEMENT_FORMAT, version, "{}").unwrap();
            assert!(decode_legacy_model_receipt(&payload).is_err());
        }
    }
}

impl<'de> serde::Deserialize<'de> for LegacySubAttemptReceiptV1 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut fields =
            std::collections::BTreeMap::<String, Box<serde_json::value::RawValue>>::deserialize(
                deserializer,
            )?;
        macro_rules! take {
            ($key:literal) => {
                serde_json::from_str(
                    fields
                        .remove($key)
                        .ok_or_else(|| serde::de::Error::missing_field($key))?
                        .get(),
                )
                .map_err(serde::de::Error::custom)?
            };
        }
        let turn_id = fields
            .remove("turnId")
            .map(|raw| serde_json::from_str(raw.get()).map_err(serde::de::Error::custom))
            .transpose()?
            .flatten();
        Ok(Self {
            turn_id,
            attempt_id: take!("attemptId"),
            logical_request_id: take!("logicalRequestId"),
            generation: take!("generation"),
            retry: take!("retry"),
            billing: take!("billing"),
            metadata: fields,
        })
    }
}
