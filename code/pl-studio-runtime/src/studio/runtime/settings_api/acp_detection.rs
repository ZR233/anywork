//! Explicit local CLI probe commands. Reads never discover or start a process.

use crate::{
    AcpLocalDetectionCommandReply, AcpLocalDetectionSnapshot, CancelAcpLocalDetectionRequest,
    CommandEffectPoint, StartAcpLocalDetectionRequest,
};
use anyhow::Result;

use super::{StudioAccountsHandle, StudioRuntime};

impl StudioAccountsHandle<'_> {
    pub fn read_acp_local_detection_state(self) -> AcpLocalDetectionSnapshot {
        self.runtime.accounts.acp_detection.read_state()
    }

    pub fn start_acp_local_detection(
        self,
        request: StartAcpLocalDetectionRequest,
    ) -> Result<AcpLocalDetectionCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        let operation_id = request.operation_id.clone();
        let acceptance = self.runtime.accounts.acp_detection.start(request)?;
        Ok(self.runtime.acp_detection_reply(operation_id, acceptance))
    }

    pub fn cancel_acp_local_detection(
        self,
        request: CancelAcpLocalDetectionRequest,
    ) -> Result<AcpLocalDetectionCommandReply> {
        StudioRuntime::validate_operation_id(&request.operation_id)?;
        StudioRuntime::validate_operation_id(&request.target_operation_id)?;
        let operation_id = request.operation_id.clone();
        let acceptance = self.runtime.accounts.acp_detection.cancel(request)?;
        Ok(self.runtime.acp_detection_reply(operation_id, acceptance))
    }
}

impl StudioRuntime {
    fn acp_detection_reply(
        &self,
        operation_id: String,
        acceptance: pl_acp_install::acp_ops::TopicAcceptance<AcpLocalDetectionSnapshot>,
    ) -> AcpLocalDetectionCommandReply {
        AcpLocalDetectionCommandReply {
            receipt: self.command_receipt(
                operation_id,
                acceptance.changed,
                vec![self.resource_stamp("acp-local-detection", acceptance.snapshot.revision)],
                CommandEffectPoint::Immediate,
                false,
            ),
            snapshot: acceptance.snapshot,
        }
    }
}
