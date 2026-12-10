//! Shared command provenance for wire replies, scoped to the owner incarnation.
use anyhow::Result;
use pl_studio_protocol::{
    CommandDisposition, CommandEffectPoint, ResourceStamp, StudioCommandReceipt,
};

/// Shared receipt construction for every command owner; the epoch names the owner incarnation.
pub fn validate_operation_id(operation_id: &str) -> Result<()> {
    if operation_id.trim().is_empty() {
        return Err(
            pl_studio_protocol::StudioError::invalid_argument("operationId is required").into(),
        );
    }
    Ok(())
}

pub fn resource_stamp(owner_epoch: &str, key: impl Into<String>, revision: u64) -> ResourceStamp {
    ResourceStamp {
        resource_key: key.into(),
        owner_epoch: owner_epoch.to_string(),
        revision,
    }
}

pub fn command_receipt(
    operation_id: String,
    changed: bool,
    targets: Vec<ResourceStamp>,
    effect: CommandEffectPoint,
    durable: bool,
) -> StudioCommandReceipt {
    StudioCommandReceipt {
        operation_id,
        disposition: if changed {
            CommandDisposition::Applied
        } else {
            CommandDisposition::NoChange
        },
        targets,
        effect,
        effective: effect == CommandEffectPoint::Immediate,
        durable,
        requires_identity_observation: false,
    }
}
