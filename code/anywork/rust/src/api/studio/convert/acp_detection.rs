//! 本机检测结果的逐字段映射；读、命令、基线与事件使用同一转换。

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::studio::convert::event::{bridge_product_baseline, bridge_product_event};
    use pl_studio_runtime::{
        StudioProductBaseline, StudioProductBaselineState, StudioProductEventEnvelope,
        StudioProductEventKind, StudioProductTopic,
    };

    #[test]
    fn acp_local_detection_is_rejected_by_generic_product_topic_converters() {
        let snapshot = AcpLocalDetectionSnapshot {
            revision: 29,
            operation_id: Some("current-op".to_owned()),
            state: AcpLocalDetectionState::Idle,
        };
        assert!(
            bridge_product_baseline(StudioProductBaseline {
                topic: StudioProductTopic::AcpLocalDetection,
                revision: 29,
                state: StudioProductBaselineState::AcpLocalDetection(Box::new(snapshot.clone())),
            })
            .is_err()
        );
        assert!(
            bridge_product_event(StudioProductEventEnvelope {
                event_id: "event-id".into(),
                sequence: 9,
                created_at: 100,
                kind: StudioProductEventKind::AcpLocalDetectionStateChanged(Box::new(snapshot)),
            })
            .is_err()
        );
    }
}
