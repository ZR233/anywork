//! Pure producer normalization shared by named history migrations and TOML import.
use crate::context_preparation::CompactionReceipt;
use crate::studio::session_data_error::SessionDataError;
use crate::studio::storage::legacy_checkpoint::ThreadCheckpoint;
use crate::thread_assembler::{APPROVAL_RESPONSE_FORMAT, StoredApprovalDecision};
use any_agent::{
    context::{ContextContent, OpaquePayload},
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

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuxiliaryBillingReceipt {
    #[serde(rename = "billing")]
    _billing: crate::InferenceBillingRecord,
    #[serde(rename = "succeeded")]
    _succeeded: bool,
}

impl AuxiliaryBillingReceipt {
    const VERSION: u32 = 6;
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
fn put(object: &mut RawObject, key: &str, value: Box<RawValue>) -> Result<()> {
    if let Some(existing) = object.get(key) {
        ensure!(
            serde_json::from_str::<serde_json::Value>(existing.get())?
                == serde_json::from_str::<serde_json::Value>(value.get())?,
            "conflicting persisted field {key}"
        );
    }
    object.insert(key.into(), value);
    Ok(())
}
fn rename(object: &mut RawObject, old: &str, new: &str) -> Result<()> {
    if let Some(value) = object.remove(old) {
        put(object, new, value)?;
    }
    Ok(())
}
pub(crate) fn replace_payload(saved: &mut RawObject, payload: &OpaquePayload) -> Result<()> {
    saved.insert("format".into(), to_raw_value(payload.format())?);
    saved.insert("version".into(), to_raw_value(&payload.version())?);
    saved.insert("content".into(), to_raw_value(payload.content())?);
    Ok(())
}

pub(crate) fn normalize(payload: &OpaquePayload) -> Result<Option<OpaquePayload>> {
    if payload.format() == "pl.studio.plan" {
        return crate::plan_tool::migrate_plan_payload(payload);
    }
    if payload.format() == "pl.studio.auxiliary-billing" && payload.version() == 5 {
        let settlement: any_agent::model::ApiCallEvent = serde_json::from_str(payload.content())?;
        let original = pl_model::runtime::model_saved_sub_attempt_receipt(&settlement.payload)?;
        ensure!(
            original.turn_id == settlement.turn_id
                && original.attempt_id == settlement.attempt_id
                && original.generation == settlement.generation,
            "invalid historical settlement source"
        );
        return Ok(None);
    }
    let (content, current) = match payload.format() {
        "pl.studio.auxiliary-billing" => (
            migrate_auxiliary(payload.version(), payload.content())?,
            AuxiliaryBillingReceipt::VERSION,
        ),
        "pl.studio.compaction" => (
            migrate_compaction(payload.version(), payload.content())?,
            CompactionReceipt::VERSION,
        ),
        _ => return pl_model::runtime::migration::migrate_payload(payload).map_err(Into::into),
    };
    if payload.version() == current {
        return Ok(None);
    }
    Ok(Some(OpaquePayload::new(
        payload.format(),
        current,
        content,
    )?))
}

/// Source evidence must be decoded before the v1 receipt is upgraded.
pub(crate) fn compaction_receipt(version: u32, content: &str) -> Result<CompactionReceipt> {
    Ok(serde_json::from_str(&migrate_compaction(
        version, content,
    )?)?)
}

pub(crate) fn checkpoint(checkpoint: &mut ThreadCheckpoint) -> Result<()> {
    project_kind(checkpoint)?;
    crate::context_preparation::migrate_checkpoint_sources(checkpoint)?;
    permission_responses(checkpoint.state.permissions.values_mut())?;
    for record in checkpoint.state.extensions.values_mut() {
        if let Some(current) = normalize(&record.payload)? {
            record.payload = current;
        }
    }
    for record in std::sync::Arc::make_mut(&mut checkpoint.state.context.records) {
        for content in &mut record.content {
            if let ContextContent::Opaque { payload } | ContextContent::Media { payload } = content
                && let Some(current) = normalize(payload)?
            {
                *payload = current;
            }
        }
    }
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

/// The pre-kind Project binding is upgraded only during explicit checkpoint import/migration.
pub(crate) fn project_kind(checkpoint: &mut ThreadCheckpoint) -> Result<()> {
    let Some(record) = checkpoint.state.extensions.get_mut("studio.project") else {
        return Ok(());
    };
    ensure!(
        record.payload.format() == "pl.studio.project" && record.payload.version() == 1,
        "unsupported saved project binding"
    );
    let mut project: RawObject = serde_json::from_str(record.payload.content())?;
    if !project.contains_key("kind") {
        project.insert("kind".into(), to_raw_value("project")?);
        let content = serde_json::to_string(&project)?;
        let _: crate::studio::WorkspaceRecord = serde_json::from_str(&content)?;
        record.payload = OpaquePayload::new("pl.studio.project", 1, content)?;
    } else {
        let _: crate::studio::WorkspaceRecord = serde_json::from_str(record.payload.content())?;
    }
    Ok(())
}

/// Exact physical relocation after stable bot ownership has been proved by the layout operation.
pub(crate) fn relocate_bot_checkpoint(
    checkpoint: &mut ThreadCheckpoint,
    mapping: &crate::studio::startup::storage_layout::bot_roots::BotRootMove,
) -> Result<()> {
    mapping.require_convertible(&checkpoint.thread_id)?;
    ensure!(
        crate::studio::bot_owner::bot_owner(&checkpoint.state)?.as_deref()
            == Some(mapping.bot_id.as_str()),
        "saved bot owner conflicts with the layout operation"
    );
    project_kind(checkpoint)?;
    if let Some(record) = checkpoint.state.extensions.get_mut("studio.project") {
        let project: crate::studio::WorkspaceRecord =
            serde_json::from_str(record.payload.content())?;
        ensure!(
            project.id == mapping.workspace_id && project.ssh_alias.is_none(),
            "bot effective Workspace identity conflicts with the layout operation"
        );
        let mut path = project.path;
        mapping.exact_path(&mut path)?;
        let mut object: RawObject = serde_json::from_str(record.payload.content())?;
        object.insert("path".into(), to_raw_value(&path)?);
        record.payload = OpaquePayload::new(
            record.payload.format(),
            record.payload.version(),
            serde_json::to_string(&object)?,
        )?;
    }
    crate::studio::workspace_receipt::migration::relocate_bot_root(&mut checkpoint.state, mapping)
}

fn migrate_auxiliary(version: u32, content: &str) -> Result<String> {
    ensure!(
        (1..=AuxiliaryBillingReceipt::VERSION).contains(&version),
        "unsupported auxiliary billing version"
    );
    let mut object: RawObject = serde_json::from_str(content)?;
    if version == 1 {
        edit(&mut object, "billing", |billing| {
            rename(billing, "providerInstanceId", "accountId")?;
            rename(billing, "provider", "accountDisplayName")?;
            rename(billing, "reasoningEffort", "effort")?;
            // Old `model` may be a sent name; only the frozen observation proves catalog identity.
            billing.remove("model");
            if let Some(observation) = billing
                .get("modelObservation")
                .filter(|raw| raw.get() != "null")
            {
                let observation: RawObject = serde_json::from_str(observation.get())?;
                if let Some(configured) = observation.get("configuredModel") {
                    put(billing, "modelId", configured.clone())?;
                }
            }
            if billing
                .get("prefixChangedReason")
                .map(|raw| serde_json::from_str::<Option<String>>(raw.get()))
                .transpose()?
                .flatten()
                .as_deref()
                == Some("providerChanged")
            {
                billing.insert(
                    "prefixChangedReason".into(),
                    to_raw_value("accountChanged")?,
                );
            }
            Ok(())
        })?;
    }
    if version < 4 {
        edit(&mut object, "billing", migrate_timing)?;
    }
    edit(&mut object, "billing", |billing| {
        migrate_billing_accounting(version, billing)
    })?;
    let encoded = serde_json::to_string(&object)?;
    let _ = serde_json::from_str::<AuxiliaryBillingReceipt>(&encoded)?;
    Ok(encoded)
}

fn migrate_compaction(version: u32, content: &str) -> Result<String> {
    ensure!(
        (1..=CompactionReceipt::VERSION).contains(&version),
        "unsupported auxiliary accounting receipt"
    );
    let mut object: RawObject = serde_json::from_str(content)?;
    if version == 1 {
        let binding =
            pl_model::runtime::migration::migrate_call_binding(field(&object, "binding")?.get())?;
        object.insert("binding".into(), RawValue::from_string(binding)?);
    }
    if version < 4 {
        object.insert(
            "timing".into(),
            to_raw_value(&Option::<crate::InferenceTiming>::None)?,
        );
    }
    object.remove("settlementRelayed");
    migrate_billing_accounting(version, &mut object)?;
    let encoded = serde_json::to_string(&object)?;
    let _ = serde_json::from_str::<CompactionReceipt>(&encoded)?;
    Ok(encoded)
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

fn migrate_timing(object: &mut RawObject) -> Result<()> {
    if object
        .get("timing")
        .is_some_and(|timing| timing.get() != "null")
    {
        edit(object, "timing", |timing| {
            put(
                timing,
                "firstOutputSource",
                to_raw_value(&crate::FirstOutputSource::LegacyUnknown)?,
            )
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
