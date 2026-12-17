use crate::api::studio::types::{
    BridgeCommandDisposition, BridgeCommandEffectPoint, BridgeResourceStamp,
    BridgeSettingsCommandReply, BridgeStudioCommandReceipt,
};
use pl_studio_runtime::{
    CommandDisposition, CommandEffectPoint, SettingsCommandReply, StudioCommandReceipt,
};

pub(crate) fn command_receipt(value: StudioCommandReceipt) -> BridgeStudioCommandReceipt {
    BridgeStudioCommandReceipt {
        operation_id: value.operation_id,
        disposition: match value.disposition {
            CommandDisposition::Applied => BridgeCommandDisposition::Applied,
            CommandDisposition::NoChange => BridgeCommandDisposition::NoChange,
        },
        targets: value
            .targets
            .into_iter()
            .map(|target| BridgeResourceStamp {
                resource_key: target.resource_key,
                owner_epoch: target.owner_epoch,
                revision: target.revision,
            })
            .collect(),
        effect: match value.effect {
            CommandEffectPoint::Immediate => BridgeCommandEffectPoint::Immediate,
            CommandEffectPoint::NextModelRequest => BridgeCommandEffectPoint::NextModelRequest,
            CommandEffectPoint::NextTurn => BridgeCommandEffectPoint::NextTurn,
            CommandEffectPoint::FutureSession => BridgeCommandEffectPoint::FutureSession,
        },
        effective: value.effective,
        durable: value.durable,
        requires_identity_observation: value.requires_identity_observation,
    }
}

pub(crate) fn settings_command_reply(value: SettingsCommandReply) -> BridgeSettingsCommandReply {
    BridgeSettingsCommandReply {
        snapshot: super::settings::bridge_settings_snapshot(value.snapshot),
        receipt: command_receipt(value.receipt),
    }
}

pub(crate) fn rename_thread_command_reply(
    thread: pl_studio_runtime::SessionDirectoryRow,
    receipt: StudioCommandReceipt,
) -> crate::api::studio::types::BridgeRenameThreadCommandReply {
    crate::api::studio::types::BridgeRenameThreadCommandReply {
        thread: super::thread_stream::bridge_session_row(thread),
        receipt: command_receipt(receipt),
    }
}

pub(crate) fn archive_thread_command_reply(
    archived_root_id: String,
    removed_thread_ids: Vec<String>,
    next_root: Option<pl_studio_runtime::SessionDirectoryRow>,
    receipt: StudioCommandReceipt,
) -> crate::api::studio::types::BridgeArchiveThreadCommandReply {
    crate::api::studio::types::BridgeArchiveThreadCommandReply {
        result: crate::api::studio::types::ArchiveThreadResult {
            archived_root_id,
            removed_thread_ids,
            next_root: next_root.map(super::thread_stream::bridge_session_row),
        },
        receipt: command_receipt(receipt),
    }
}

pub(crate) fn delete_thread_command_reply(
    deleted_root_id: String,
    deleted_thread_ids: Vec<String>,
    next_root: Option<pl_studio_runtime::SessionDirectoryRow>,
    receipt: StudioCommandReceipt,
) -> crate::api::studio::types::BridgeDeleteThreadCommandReply {
    crate::api::studio::types::BridgeDeleteThreadCommandReply {
        result: crate::api::studio::types::DeleteThreadResult {
            deleted_root_id,
            deleted_thread_ids,
            next_root: next_root.map(super::thread_stream::bridge_session_row),
        },
        receipt: command_receipt(receipt),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_receipt_preserves_next_model_request_effect() {
        let receipt = StudioCommandReceipt {
            operation_id: "route-change".into(),
            disposition: CommandDisposition::Applied,
            targets: Vec::new(),
            effect: CommandEffectPoint::NextModelRequest,
            effective: false,
            durable: true,
            requires_identity_observation: false,
        };

        assert_eq!(
            command_receipt(receipt).effect,
            BridgeCommandEffectPoint::NextModelRequest,
        );
    }
}
