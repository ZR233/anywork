//! Pure producer normalization shared by recovery and active Current loading.
use crate::studio::session_data_error::SessionDataError;
use crate::thread_assembler::{APPROVAL_RESPONSE_FORMAT, StoredApprovalDecision};
use any_agent::{
    context::OpaquePayload,
    thread::{extensions::ExtensionRecord, permissions::PermissionRecord},
};
use anyhow::Result;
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
