//! Explicit local CLI probe commands. Reads never discover or start a process.

use crate::{
    AcpLocalDetectionCommandReply, AcpLocalDetectionSnapshot, CancelAcpLocalDetectionRequest,
    CommandEffectPoint, StartAcpLocalDetectionRequest,
};
use anyhow::Result;

use super::StudioRuntime;

impl StudioRuntime {
    pub fn read_acp_local_detection_state(&self) -> AcpLocalDetectionSnapshot {
        self.accounts.acp_detection.read_state()
    }

    pub fn start_acp_local_detection(
        &self,
        request: StartAcpLocalDetectionRequest,
    ) -> Result<AcpLocalDetectionCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        let operation_id = request.operation_id.clone();
        let acceptance = self.accounts.acp_detection.start(request)?;
        Ok(AcpLocalDetectionCommandReply {
            receipt: self.command_receipt(
                operation_id,
                acceptance.changed,
                vec![self.resource_stamp("acp-local-detection", acceptance.snapshot.revision)],
                CommandEffectPoint::Immediate,
                false,
            ),
            snapshot: acceptance.snapshot,
        })
    }

    pub fn cancel_acp_local_detection(
        &self,
        request: CancelAcpLocalDetectionRequest,
    ) -> Result<AcpLocalDetectionCommandReply> {
        Self::validate_operation_id(&request.operation_id)?;
        Self::validate_operation_id(&request.target_operation_id)?;
        let operation_id = request.operation_id.clone();
        let acceptance = self.accounts.acp_detection.cancel(request)?;
        Ok(AcpLocalDetectionCommandReply {
            receipt: self.command_receipt(
                operation_id,
                acceptance.changed,
                vec![self.resource_stamp("acp-local-detection", acceptance.snapshot.revision)],
                CommandEffectPoint::Immediate,
                false,
            ),
            snapshot: acceptance.snapshot,
        })
    }
}
