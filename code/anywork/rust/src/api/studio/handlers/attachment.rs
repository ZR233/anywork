use crate::api::studio::bridge_runtime::active_bridge;
use crate::api::studio::types::{
    BridgeAttachmentRecord, BridgeError, BridgeThreadAttachmentLocation,
};

pub async fn thread_attachment_location(
    thread_id: String,
    attachment_id: String,
) -> Result<Option<BridgeThreadAttachmentLocation>, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge
        .studio
        .thread_attachment_location(thread_id, attachment_id)
        .await?
        .map(Into::into))
}

pub async fn cancel_composer_operation(operation_id: String) -> Result<bool, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge.studio.cancel_composer_operation(&operation_id))
}

pub async fn list_thread_attachment_records(
    thread_id: String,
) -> Result<Vec<BridgeAttachmentRecord>, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge
        .studio
        .list_thread_attachment_records(thread_id)
        .await?
        .into_iter()
        .map(Into::into)
        .collect())
}

/// Reads a retained snapshot using its owning Thread and attachment identity.
pub async fn read_thread_attachment(
    thread_id: String,
    attachment_id: String,
) -> Result<Vec<u8>, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge
        .studio
        .read_thread_attachment(thread_id, attachment_id)
        .await?)
}

/// Reads an authoritative host-persisted ACP file display receipt as JSON.
pub async fn read_acp_file_display(
    thread_id: String,
    display_id: String,
) -> Result<Option<String>, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge
        .studio
        .files()
        .read_acp_display(thread_id, display_id)
        .await?)
}
