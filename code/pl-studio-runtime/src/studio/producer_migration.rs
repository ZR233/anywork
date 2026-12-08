//! Pure producer normalization shared by recovery and active Current loading.
use crate::studio::session_data_error::SessionDataError;
use crate::thread_assembler::{APPROVAL_RESPONSE_FORMAT, StoredApprovalDecision};
use any_agent::{
    context::OpaquePayload,
    thread::{extensions::ExtensionRecord, permissions::PermissionRecord},
};
use anyhow::{Context, Result, ensure};
use serde_json::value::{RawValue, to_raw_value};
use std::collections::BTreeMap;

mod model_current;

pub(crate) fn prepare_model_current(
    current: &mut any_agent::thread::current::ThreadCurrent,
) -> Result<()> {
    model_current::prepare(current).map_err(|source| SessionDataError::Model(source).into())
}

/// Prepare the Plan extension in the caller's in-memory view of a saved Current.
pub(crate) fn prepare_plan_current(
    extensions: &mut BTreeMap<String, ExtensionRecord>,
) -> Result<()> {
    let Some(record) = extensions.get_mut(crate::plan_tool::PLAN_EXTENSION) else {
        return Ok(());
    };
    let revision = record.payload.version();
    let plan_error = |source| SessionDataError::Plan { revision, source };
    let migrated = crate::plan_tool::migrate_plan_payload(&record.payload).map_err(plan_error)?;
    crate::plan_tool::decode_plan_state(migrated.as_ref().unwrap_or(&record.payload))
        .map_err(|source| plan_error(source.into()))?;
    if let Some(current) = migrated {
        record.payload = current;
    }
    Ok(())
}

// Open producer envelopes retain unknown fields and exact numeric tokens. Serde owns JSON parsing;
// only schema-known object paths are edited, never recursive key/string discovery.
pub(crate) type RawObject = std::collections::BTreeMap<String, Box<RawValue>>;
pub(crate) fn field<'a>(object: &'a RawObject, key: &str) -> Result<&'a RawValue> {
    object
        .get(key)
        .map(Box::as_ref)
        .with_context(|| format!("missing producer field {key}"))
}
pub(crate) fn edit(
    object: &mut RawObject,
    key: &str,
    change: impl FnOnce(&mut RawObject) -> Result<()>,
) -> Result<()> {
    let mut nested = serde_json::from_str(field(object, key)?.get())?;
    change(&mut nested)?;
    object.insert(key.into(), to_raw_value(&nested)?);
    Ok(())
}

pub(crate) fn permission_responses<'a>(
    permissions: impl IntoIterator<Item = &'a mut PermissionRecord>,
) -> Result<()> {
    for record in permissions {
        let Some(payload) = record.response.as_mut() else {
            continue;
        };
        if payload.format() != APPROVAL_RESPONSE_FORMAT || payload.version() != 1 {
            continue;
        }
        // Only the retired flat shape decodes as the protocol decision alone. The canonical
        // nested shape stays byte-for-byte intact. The projection reports malformed payloads.
        if let Ok(decision) =
            serde_json::from_str::<crate::ToolApprovalResolutionPayload>(payload.content())
        {
            let current = StoredApprovalDecision {
                decision,
                operation_id: None,
            };
            *payload = OpaquePayload::new(
                APPROVAL_RESPONSE_FORMAT,
                1,
                serde_json::to_string(&current)?,
            )?;
        }
    }
    Ok(())
}

fn migrate_billing_accounting(version: u32, owner: &mut RawObject) -> Result<()> {
    use pl_model::completion::legacy_billing::{
        LegacyInferenceAccountingV1, LegacyPricingOutcomeV1,
    };
    let content = field(owner, "accounting")?.get();
    if serde_json::from_str::<crate::InferenceAccounting>(content).is_ok() {
        return Ok(());
    }
    let original: LegacyInferenceAccountingV1 = serde_json::from_str(content)?;
    ensure!(
        version >= 3 || !matches!(original.pricing, LegacyPricingOutcomeV1::NoCharge),
        "no-charge accounting requires historical receipt version 3",
    );
    let current = crate::InferenceAccounting {
        usage: original.usage.clone(),
        costs: crate::studio::thread_projection::legacy_receipt_costs(&original.pricing),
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
