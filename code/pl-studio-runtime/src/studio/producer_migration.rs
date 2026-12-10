//! Pure producer normalization shared by recovery and active Current loading.
use crate::studio::session_data_error::SessionDataError;
use any_agent::thread::{extensions::ExtensionRecord, permissions::PermissionRecord};
use anyhow::Result;
use std::collections::BTreeMap;

#[cfg(all(test, feature = "current-migration"))]
mod model_current;

pub(crate) fn prepare_model_current(
    current: &mut any_agent::thread::current::ThreadCurrent,
) -> Result<()> {
    #[cfg(feature = "current-migration")]
    let result = {
        use pl_studio_migration::current::model_producer::{PlanMigration, prepare};
        prepare(
            current,
            &PlanMigration {
                extension: crate::plan_tool::PLAN_EXTENSION,
                payload_format: pl_studio_protocol::plan_types::PLAN_PAYLOAD_FORMAT,
                confirmation_format: crate::plan_tool::PLAN_CONFIRMATION_FORMAT,
                upgrade: crate::plan_tool::migrate_plan_payload,
            },
            |revision, source| SessionDataError::PreparedRequest { revision, source }.into(),
        )
    };
    #[cfg(not(feature = "current-migration"))]
    let result = validate_current_model(current);
    result.map_err(|source| SessionDataError::Model(source).into())
}

#[cfg(not(feature = "current-migration"))]
fn validate_current_model(current: &any_agent::thread::current::ThreadCurrent) -> Result<()> {
    use any_agent::context::ContextContent;
    use any_agent::thread::current::SavedModelPhase;
    use pl_model::runtime::migration::{
        validate_current_assistant_record, validate_current_checkpoint_payload,
    };
    for record in current.state.context.records.iter() {
        validate_current_assistant_record(record)?;
        for item in &record.content {
            if let ContextContent::Opaque { payload } = item
                && payload.format() == "pl.model.compaction"
            {
                validate_current_checkpoint_payload(payload)?;
            }
        }
    }
    if let Some(call) = &current.model_call {
        if let Some(payload) = &call.prepared_parameters {
            validate_current_checkpoint_payload(payload).map_err(|source| {
                SessionDataError::PreparedRequest {
                    revision: payload.version(),
                    source,
                }
            })?;
        }
        if let SavedModelPhase::Streaming { stream } = &call.phase {
            anyhow::ensure!(
                stream.format() == pl_model::completion::MODEL_STREAM_CURRENT_FORMAT,
                "unsupported saved model stream format: {}",
                stream.format(),
            );
            validate_current_checkpoint_payload(stream)?;
        }
    }
    current.validate(&current.thread_id)?;
    Ok(())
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
    #[cfg(feature = "current-migration")]
    {
        let migrated =
            crate::plan_tool::migrate_plan_payload(&record.payload).map_err(plan_error)?;
        crate::plan_tool::decode_plan_state(migrated.as_ref().unwrap_or(&record.payload))
            .map_err(|source| plan_error(source.into()))?;
        if let Some(current) = migrated {
            record.payload = current;
        }
    }
    #[cfg(not(feature = "current-migration"))]
    {
        if record.payload.format() == pl_studio_protocol::plan_types::PLAN_PAYLOAD_FORMAT
            && revision == 1
        {
            return Err(plan_error(anyhow::anyhow!(
                "retained Plan requires current-migration maintenance"
            ))
            .into());
        }
        crate::plan_tool::decode_plan_state(&record.payload)
            .map_err(|source| plan_error(source.into()))?;
    }
    Ok(())
}

pub(crate) fn permission_responses<'a>(
    permissions: impl IntoIterator<Item = &'a mut PermissionRecord>,
) -> Result<()> {
    #[cfg(feature = "current-migration")]
    return pl_studio_migration::current::approval::permission_responses(permissions);

    #[cfg(not(feature = "current-migration"))]
    {
        // Only the encoding marker is needed to reject the obsolete flat response. Its
        // decision, reason and other unrecognized producer content are not interpreted.
        for record in permissions {
            if let Some(payload) = record.response.as_ref()
                && payload.format() == pl_studio_protocol::APPROVAL_RESPONSE_FORMAT
                && payload.version() == 1
                && serde_json::from_str::<serde_json::Value>(payload.content())
                    .ok()
                    .and_then(|shape| shape.get("decision").map(serde_json::Value::is_string))
                    .unwrap_or(false)
            {
                anyhow::bail!("retained approval response requires current-migration maintenance");
            }
        }
        Ok(())
    }
}
