use crate::{CommandEffectPoint, ResourceStamp, SettingsCommandReply, StudioCommandReceipt};
use anyhow::Result;

use super::StudioRuntime;

pub(super) use pl_studio_session::command_receipts::{
    command_receipt, resource_stamp, validate_operation_id,
};

impl StudioRuntime {
    /// An owner incarnation; clones of this runtime share it, restarts do not.
    pub fn owner_epoch(&self) -> &str {
        &self.session_commands.owner_epoch
    }

    pub(super) fn validate_operation_id(operation_id: &str) -> Result<()> {
        validate_operation_id(operation_id)
    }

    pub(super) fn resource_stamp(&self, key: impl Into<String>, revision: u64) -> ResourceStamp {
        resource_stamp(&self.session_commands.owner_epoch, key, revision)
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
