//! The compact Native fact is reversible for export. Only the fields not
//! represented by ledger columns or frozen cost assessments live in the supplement.

use anyhow::{Context, Result, ensure};
use pl_model::runtime::ModelSubAttemptReceipt;
use sea_orm::ConnectionTrait;

use crate::ledger::statement;
use crate::{CostKind, UsageCosts};

pub(super) async fn write(
    db: &impl ConnectionTrait,
    receipt: &ModelSubAttemptReceipt,
    costs: &UsageCosts,
) -> Result<()> {
    let billing = &receipt.billing;
    let attempt = billing.attempt.as_ref().context("missing Native attempt")?;
    let mut supplement = serde_json::to_value(receipt)?;
    let fields = supplement["billing"]
        .as_object_mut()
        .context("invalid Native billing object")?;
    for key in [
        "inferenceId",
        "purpose",
        "accountId",
        "accountDisplayName",
        "modelId",
        "effort",
        "requestedServiceTier",
        "accounting",
        "timing",
        "recordedAt",
    ] {
        fields.remove(key);
    }
    if let Some(model) = fields
        .get_mut("modelObservation")
        .and_then(serde_json::Value::as_object_mut)
    {
        model.remove("sentModel");
        model.remove("reportedModel");
    }
    let attempt_fields = fields
        .get_mut("attempt")
        .and_then(serde_json::Value::as_object_mut)
        .context("invalid Native billing attempt object")?;
    for key in [
        "outcome",
        "usageIsTerminal",
        "coreAttemptId",
        "logicalRequestId",
        "generation",
    ] {
        attempt_fields.remove(key);
    }
    // An unresolved model can intentionally have a different projected Standard
    // status from the original export. Keep only the dimension that differs.
    for (kind, key) in [
        (CostKind::Standard, "originalStandard"),
        (CostKind::Actual, "originalActual"),
    ] {
        let original = billing.accounting.costs.get(kind);
        if original != costs.get(kind) {
            supplement[key] = serde_json::to_value(original)?;
        }
    }
    let wire = |value: serde_json::Value| -> Result<String> {
        Ok(value
            .as_str()
            .context("expected a string field")?
            .to_owned())
    };
    // TEXT stores the full u64 domain; SQLite INTEGER is signed, and REAL
    // would silently round wide counters. Normalized aggregates stay integral.
    let exact = |value: Option<u64>| value.map(|value| value.to_string());
    let usage = &billing.accounting.usage;
    let timing = billing.timing;
    let model = billing.model_observation.as_ref();
    let result = db
        .execute_raw(statement(
            "UPDATE api_call_ledger SET native_supplement_json=?,call_purpose=?,call_account_id=?,
            call_account_name=?,call_model_id=?,call_sent_model=?,call_reported_model=?,
            call_effort=?,call_requested_tier=?,call_started_at=?,call_outcome=?,usage_terminal=?,
            usage_input=?,usage_output=?,usage_cache_read=?,usage_cache_write=?,usage_reasoning=?,
            usage_total=?,call_first_output_source=?,call_ttft=?,call_decode=?,call_response=?,
            call_completed_at=?
         WHERE kind='native' AND inference_id=?",
            vec![
                serde_json::to_string(&supplement)?.into(),
                billing.purpose.clone().into(),
                billing.account_id.clone().into(),
                billing.account_display_name.clone().into(),
                billing.model_id.clone().into(),
                model.map(|model| model.sent_model.clone()).into(),
                model.and_then(|model| model.reported_model.clone()).into(),
                billing.effort.clone().into(),
                billing.requested_service_tier.clone().into(),
                billing.accounting.request_started_at.into(),
                wire(serde_json::to_value(attempt.outcome)?)?.into(),
                attempt.usage_is_terminal.into(),
                exact(usage.input_tokens).into(),
                exact(usage.output_tokens).into(),
                exact(usage.cache_read_tokens).into(),
                exact(usage.cache_write_tokens).into(),
                exact(usage.reasoning_tokens).into(),
                exact(usage.total_tokens).into(),
                timing
                    .map(|timing| wire(serde_json::to_value(timing.first_output_source)?))
                    .transpose()?
                    .into(),
                exact(timing.and_then(|timing| timing.ttft_millis)).into(),
                exact(timing.and_then(|timing| timing.decode_millis)).into(),
                exact(timing.map(|timing| timing.response_millis)).into(),
                billing.recorded_at.into(),
                billing.inference_id.clone().into(),
            ],
        ))
        .await?;
    ensure!(
        result.rows_affected() == 1,
        "Native receipt has no matching call fact"
    );
    Ok(())
}
