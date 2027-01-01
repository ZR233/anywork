//! Shared Native settlement fixtures. Storage, tickets, and reduction use production paths.
use super::*;
use crate::{InferenceAccounting, InferenceTiming, UsageReport};
use pl_model::completion::{InferenceAttemptMetadata, InferenceAttemptOutcome};

pub(crate) fn estimated_usd(amount: &str) -> crate::UsageCosts {
    crate::UsageCosts {
        standard: crate::CostAssessment {
            value: crate::CostValue::Known {
                amount: crate::Money {
                    currency: crate::Currency::new("USD").expect("fixture currency"),
                    amount: pl_model::model::parse_decimal(amount).expect("fixture amount"),
                },
                evidence: crate::CostEvidence::OfficialTariff,
            },
            tariff_snapshot: None,
            breakdown: None,
        },
        ..Default::default()
    }
}

/// Seed the actual ledger writer for a root Thread; `None` represents unpriced usage.
pub fn seed_root_usage(
    calls: &CallsStore,
    thread: &str,
    revision: u64,
    estimate: Option<LegacyCostAmount>,
) -> Result<()> {
    calls.seed_fixture_usage(SessionUsageProjection {
        root_thread_id: thread.into(),
        thread_id: thread.into(),
        revision,
        has_unpriced_usage: estimate.is_none(),
        has_incomplete_usage: false,
        purpose_costs: estimate
            .into_iter()
            .map(|value| PurposeUsageProjection {
                purpose: Some("turn".into()),
                estimated_costs: vec![value],
            })
            .collect(),
    })
}

pub(super) fn native_receipt(
    attempt: &str,
    output: u64,
    amount: f64,
) -> Result<pl_model::runtime::ModelSubAttemptReceipt> {
    Ok(pl_model::runtime::ModelSubAttemptReceipt {
        turn_id: None,
        attempt_id: attempt.into(),
        logical_request_id: attempt.into(),
        generation: 0,
        retry: 0,
        provider_failure: None,
        message: None,
        billing: InferenceBillingRecord {
            billing_context: None,
            legacy_accounting: None,
            attempt: Some(InferenceAttemptMetadata {
                logical_request_id: attempt.into(),
                core_attempt_id: attempt.into(),
                generation: 0,
                stage: pl_protocol::ProviderFailureStage::Stream,
                outcome: InferenceAttemptOutcome::Succeeded,
                usage_is_terminal: true,
            }),
            inference_id: pl_model::runtime::model_sub_attempt_id(attempt, 0),
            purpose: Some("turn".to_owned()),
            account_id: "account".to_owned(),
            account_display_name: Some("Account".to_owned()),
            model_id: Some("model".to_owned()),
            model_observation: None,
            effort: None,
            requested_service_tier: None,
            context_window: None,
            accounting: InferenceAccounting {
                usage: UsageReport {
                    input_tokens: Some(2),
                    output_tokens: Some(output),
                    cache_read_tokens: Some(0),
                    cache_write_tokens: Some(0),
                    reasoning_tokens: Some(0),
                    total_tokens: Some(output + 2),
                },
                costs: estimated_usd(&amount.to_string()),
                ..Default::default()
            },
            prompt_generation: None,
            prompt_cache_policy: None,
            prefix_changed_reason: None,
            orchestration: Default::default(),
            timing: Some(InferenceTiming {
                first_output_source: crate::FirstOutputSource::Incremental,
                ttft_millis: Some(200),
                decode_millis: Some(800),
                response_millis: 1_000,
            }),
            recorded_at: crate::unix_seconds(),
        },
    })
}

pub fn native_call_fixture(
    attempt: &str,
    output: u64,
    amount: f64,
) -> Result<any_agent::model::ApiCallEvent> {
    receipt_event(native_receipt(attempt, output, amount)?)
}

pub(super) fn receipt_event(
    receipt: pl_model::runtime::ModelSubAttemptReceipt,
) -> Result<any_agent::model::ApiCallEvent> {
    Ok(any_agent::model::ApiCallEvent {
        turn_id: None,
        attempt_id: receipt.attempt_id.clone(),
        generation: 0,
        payload: any_agent::context::OpaquePayload::new(
            "pl.model.sub-attempt-settlement",
            pl_model::runtime::SETTLEMENT_VERSION,
            serde_json::to_string(&receipt)?,
        )?,
    })
}

/// 还原旧版本已归档的 ACP 性能列。现行终态写入不再产生这些值。
#[cfg(test)]
pub(crate) async fn seed_legacy_acp_sample(store: &CallsStore, id: &str) -> Result<()> {
    let result = store
        .writer
        .db
        .execute_raw(statement(
            "UPDATE api_call_ledger SET perf_completed_at=recorded_at,
            perf_account_id=json_extract(observation_json, '$.accountId'),
            perf_model_id=json_extract(observation_json, '$.configuredModel'),
            perf_output_tokens=json_extract(observation_json, '$.usage.outputTokens'),
            perf_response_millis=json_extract(observation_json, '$.timing.responseMillis'),
            perf_purpose='acpTextEstimate', perf_usage_status='partial',
            perf_first_output_source='unobserved', perf_throughput_valid=1,
            perf_requested_service_tier='notApplicable', perf_source='acpTextEstimate',
            perf_evidence='estimated', perf_unit='acpPrompt'
         WHERE kind='acp' AND inference_id=?",
            vec![id.into()],
        ))
        .await?;
    assert_eq!(result.rows_affected(), 1);
    Ok(())
}
