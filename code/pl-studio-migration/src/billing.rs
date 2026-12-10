//! Conversion of legacy model accounting without rewriting the source receipt.

use std::collections::BTreeMap;

use any_agent::context::{ContextContent, ContextRecord, OpaquePayload};
use anyhow::{Context, Result, ensure};
use pl_model::completion::legacy_billing::{
    LegacyInferenceAccountingV1, LegacyPricingOutcomeV1, LegacyUnpricedReasonV1,
};
use pl_model::model::{
    CostAssessment, CostEvidence, CostUnknownReason, CostValue, InferenceAccounting, UsageCosts,
    ZeroCostReason,
};
use serde_json::value::{RawValue, to_raw_value};

/// An old estimate did not label the tariff as standard or actual. Leave the
/// original amount in the immutable payload; absence of a label is not zero.
pub fn legacy_receipt_costs(pricing: &LegacyPricingOutcomeV1) -> UsageCosts {
    let reason = match pricing {
        LegacyPricingOutcomeV1::Estimated { .. } | LegacyPricingOutcomeV1::NoCharge => {
            CostUnknownReason::LegacyUnknown
        }
        LegacyPricingOutcomeV1::Disabled => CostUnknownReason::Disabled,
        LegacyPricingOutcomeV1::Unpriced { reason } => match reason {
            LegacyUnpricedReasonV1::MissingUsage => CostUnknownReason::MissingUsage,
            LegacyUnpricedReasonV1::InvalidUsage => CostUnknownReason::InvalidUsage,
            LegacyUnpricedReasonV1::MissingPrice => CostUnknownReason::MissingPrice,
            LegacyUnpricedReasonV1::MissingCacheUsage => CostUnknownReason::MissingCacheUsage,
            LegacyUnpricedReasonV1::UnsupportedServiceTier => {
                CostUnknownReason::UnsupportedServiceTier
            }
        },
    };
    let standard = CostAssessment::unknown(reason);
    let actual = if matches!(pricing, LegacyPricingOutcomeV1::NoCharge) {
        CostAssessment {
            value: CostValue::Zero {
                currency: None,
                reason: ZeroCostReason::NoCharge,
                evidence: CostEvidence::BillingPolicy,
            },
            tariff_snapshot: None,
            breakdown: None,
        }
    } else {
        standard.clone()
    };
    UsageCosts { standard, actual }
}

// Open producer envelopes retain unknown fields and exact numeric tokens. Serde owns JSON parsing;
// only schema-known object paths are edited, never recursive key/string discovery.
type RawObject = BTreeMap<String, Box<RawValue>>;
fn field<'a>(object: &'a RawObject, key: &str) -> Result<&'a RawValue> {
    object
        .get(key)
        .map(Box::as_ref)
        .with_context(|| format!("missing producer field {key}"))
}
fn edit(
    object: &mut RawObject,
    key: &str,
    change: impl FnOnce(&mut RawObject) -> Result<()>,
) -> Result<()> {
    let mut nested = serde_json::from_str(field(object, key)?.get())?;
    change(&mut nested)?;
    object.insert(key.into(), to_raw_value(&nested)?);
    Ok(())
}

/// Normalizes historical v5 assistant accounting before the model producer upgrades the record.
/// Preserves the original accounting payload and all unrelated fields.
pub fn normalize_v5_assistant_accounting(record: &mut ContextRecord) -> Result<()> {
    for content in &mut record.content {
        let ContextContent::Opaque { payload } = content else {
            continue;
        };
        if payload.format() != "pl.model.assistant" || payload.version() != 5 {
            continue;
        }
        let mut frame: RawObject = serde_json::from_str(payload.content())?;
        let mut migrated = false;
        edit(&mut frame, "receipt", |receipt| {
            edit(receipt, "response", |response| {
                let Some(raw) = response.get("accounting") else {
                    return Ok(());
                };
                let accounting: RawObject = serde_json::from_str(raw.get())?;
                if accounting.contains_key("pricing") {
                    migrate_billing_accounting(response)?;
                    migrated = true;
                }
                Ok(())
            })
        })?;
        if migrated {
            *payload = OpaquePayload::new(
                payload.format(),
                payload.version(),
                serde_json::to_string(&frame)?,
            )?;
        }
    }
    Ok(())
}

fn migrate_billing_accounting(owner: &mut RawObject) -> Result<()> {
    let content = field(owner, "accounting")?.get();
    if serde_json::from_str::<InferenceAccounting>(content).is_ok() {
        return Ok(());
    }
    let original: LegacyInferenceAccountingV1 = serde_json::from_str(content)?;
    let current = InferenceAccounting {
        usage: original.usage.clone(),
        costs: legacy_receipt_costs(&original.pricing),
        request_started_at: original.request_started_at,
    };
    ensure!(
        !owner.contains_key("legacyAccounting"),
        "conflicting persisted legacy accounting"
    );
    let raw = owner.remove("accounting").expect("read above");
    owner.insert("legacyAccounting".into(), raw);
    owner.insert("accounting".into(), to_raw_value(&current)?);
    Ok(())
}
