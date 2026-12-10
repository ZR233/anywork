use crate::{
    CommandDisposition, CommandEffectPoint, ResourceStamp, SettingsCommandReply,
    StudioCommandReceipt,
};
use anyhow::Result;

use super::StudioRuntime;

/// Shared receipt construction for every command owner; the epoch names the owner incarnation.
pub(super) fn validate_operation_id(operation_id: &str) -> Result<()> {
    if operation_id.trim().is_empty() {
        return Err(crate::StudioError::invalid_argument("operationId is required").into());
    }
    Ok(())
}

pub(super) fn resource_stamp(
    owner_epoch: &str,
    key: impl Into<String>,
    revision: u64,
) -> ResourceStamp {
    ResourceStamp {
        resource_key: key.into(),
        owner_epoch: owner_epoch.to_string(),
        revision,
    }
}

pub(super) fn command_receipt(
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

impl StudioRuntime {
    /// An owner incarnation; clones of this runtime share it, restarts do not.
    pub fn owner_epoch(&self) -> &str {
        &self.owner_epoch
    }

    pub(super) fn validate_operation_id(operation_id: &str) -> Result<()> {
        validate_operation_id(operation_id)
    }

    pub(super) fn resource_stamp(&self, key: impl Into<String>, revision: u64) -> ResourceStamp {
        resource_stamp(&self.owner_epoch, key, revision)
    }

    pub(super) fn command_receipt(
        &self,
        operation_id: String,
        changed: bool,
        targets: Vec<ResourceStamp>,
        effect: CommandEffectPoint,
        durable: bool,
    ) -> StudioCommandReceipt {
        command_receipt(operation_id, changed, targets, effect, durable)
    }

    pub(super) fn settings_command_reply(
        &self,
        operation_id: String,
        state: &crate::ConfigRuntimeSnapshot,
        changed: bool,
        effect: CommandEffectPoint,
    ) -> Result<SettingsCommandReply> {
        Ok(SettingsCommandReply {
            snapshot: self.read_settings()?,
            // ConfigStore::save has completed its file/credential transaction;
            // this does not claim that existing Threads adopted the settings.
            receipt: self.command_receipt(
                operation_id,
                changed,
                vec![self.resource_stamp("settings", state.revision)],
                effect,
                true,
            ),
        })
    }

    pub(super) fn thread_directory_stamp(&self, revision: u64) -> ResourceStamp {
        self.resource_stamp("thread-directory", revision)
    }
}
