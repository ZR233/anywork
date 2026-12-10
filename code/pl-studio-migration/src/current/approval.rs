//! Retained flat version-1 approval responses in saved Current.
use any_agent::{context::OpaquePayload, thread::permissions::PermissionRecord};
use anyhow::Result;
use pl_studio_protocol::{
    APPROVAL_RESPONSE_FORMAT, StoredApprovalDecision, ToolApprovalResolutionPayload,
};

pub fn permission_responses<'a>(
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
            serde_json::from_str::<ToolApprovalResolutionPayload>(payload.content())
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
