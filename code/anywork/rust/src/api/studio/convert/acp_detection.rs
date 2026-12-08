//! 本机检测结果的逐字段映射；命令与观察使用同一转换。

use pl_studio_runtime::{
    AcpLocalDetectionCommandReply, AcpLocalDetectionFailureKind, AcpLocalDetectionSnapshot,
    AcpLocalDetectionState,
};

use crate::api::studio::types::{
    BridgeAcpLocalDetectionCommandReply, BridgeAcpLocalDetectionFailure,
    BridgeAcpLocalDetectionFailureKind, BridgeAcpLocalDetectionSnapshot,
    BridgeAcpLocalDetectionState,
};

pub(crate) fn bridge_acp_local_detection_snapshot(
    snapshot: AcpLocalDetectionSnapshot,
) -> BridgeAcpLocalDetectionSnapshot {
    BridgeAcpLocalDetectionSnapshot {
        revision: snapshot.revision,
        operation_id: snapshot.operation_id,
        state: match snapshot.state {
            AcpLocalDetectionState::Idle => BridgeAcpLocalDetectionState::Idle,
            AcpLocalDetectionState::Checking => BridgeAcpLocalDetectionState::Checking,
            AcpLocalDetectionState::Available { program, version } => {
                BridgeAcpLocalDetectionState::Available { program, version }
            }
            AcpLocalDetectionState::Missing => BridgeAcpLocalDetectionState::Missing,
            AcpLocalDetectionState::Unsupported => BridgeAcpLocalDetectionState::Unsupported,
            AcpLocalDetectionState::Failed { failure } => BridgeAcpLocalDetectionState::Failed {
                failure: BridgeAcpLocalDetectionFailure {
                    kind: match failure.kind {
                        AcpLocalDetectionFailureKind::Timeout => {
                            BridgeAcpLocalDetectionFailureKind::Timeout
                        }
                        AcpLocalDetectionFailureKind::OutputLimit => {
                            BridgeAcpLocalDetectionFailureKind::OutputLimit
                        }
                        AcpLocalDetectionFailureKind::Execution => {
                            BridgeAcpLocalDetectionFailureKind::Execution
                        }
                        AcpLocalDetectionFailureKind::Cleanup => {
                            BridgeAcpLocalDetectionFailureKind::Cleanup
                        }
                    },
                    message: failure.message,
                },
            },
            AcpLocalDetectionState::Cancelling => BridgeAcpLocalDetectionState::Cancelling,
            AcpLocalDetectionState::Cancelled => BridgeAcpLocalDetectionState::Cancelled,
        },
    }
}

pub(crate) fn bridge_acp_local_detection_reply(
    reply: AcpLocalDetectionCommandReply,
) -> BridgeAcpLocalDetectionCommandReply {
    BridgeAcpLocalDetectionCommandReply {
        receipt: super::commands::command_receipt(reply.receipt),
        snapshot: bridge_acp_local_detection_snapshot(reply.snapshot),
    }
}
