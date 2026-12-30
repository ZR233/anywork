//! Production ACP commands. Only the runtime owns business resources and SDK controls.
pub mod feed;
pub use feed::BridgeAcpSessionObservation;

use crate::api::studio::bridge_runtime::active_bridge;
use crate::api::studio::convert::acp_business as convert;
use crate::api::studio::types::*;

pub async fn open_acp_session(
    request: BridgeOpenAcpSessionRequest,
) -> Result<BridgeAcpSessionObservation, BridgeAcpBusinessError> {
    let runtime_request = convert::open_request(request)?;
    let bridge = active_bridge().await?;
    let opened = bridge
        .studio
        .acp()
        .open_session(runtime_request)
        .await
        .map_err(convert::runtime_error)?;
    BridgeAcpSessionObservation::open_scoped(
        &bridge.observation_factory.scope,
        opened,
        bridge.shutdown.child_token(),
    )
    .await
}

pub async fn prompt_acp_session(
    request: BridgeAcpPromptRequest,
) -> Result<BridgeAcpRunId, BridgeAcpBusinessError> {
    let content = request
        .content
        .into_iter()
        .map(convert::protocol_content)
        .collect::<Result<Vec<_>, _>>()?;
    let bridge = active_bridge().await?;
    bridge
        .studio
        .acp()
        .prompt_session(request.target.into(), content)
        .await
        .map(Into::into)
        .map_err(convert::business_error)
}
pub async fn read_acp_composer_receipt(
    target: BridgeAcpSessionTarget,
    operation_id: String,
) -> Result<Option<BridgeAcpComposerReceipt>, BridgeAcpBusinessError> {
    let bridge = active_bridge().await?;
    bridge
        .studio
        .acp()
        .read_composer_receipt(&target.into(), &operation_id)
        .map(|receipt| receipt.map(composer_receipt))
        .map_err(convert::business_error)
}

/// Reserves the exact operation before either sending or cancelling through the handle.
pub async fn prepare_acp_composer(
    target: BridgeAcpSessionTarget,
    operation_id: String,
) -> Result<BridgeAcpPreparedComposer, BridgeAcpBusinessError> {
    let bridge = active_bridge().await?;
    let prepared = bridge
        .studio
        .acp()
        .prepare_composer(target.into(), operation_id)
        .map_err(convert::business_error)?;
    Ok(BridgeAcpPreparedComposer { prepared })
}

#[flutter_rust_bridge::frb(opaque)]
pub struct BridgeAcpPreparedComposer {
    prepared: pl_studio_runtime::PreparedAcpComposer,
}

impl BridgeAcpPreparedComposer {
    pub async fn accepted_receipt(
        &self,
    ) -> Result<Option<BridgeAcpComposerReceipt>, BridgeAcpBusinessError> {
        self.prepared
            .accepted_receipt()
            .map(|receipt| receipt.map(composer_receipt))
            .map_err(convert::business_error)
    }

    pub async fn submit(
        &self,
        text: String,
        attachments: Vec<BridgeComposerAttachmentSource>,
    ) -> Result<BridgeAcpComposerReceipt, BridgeAcpBusinessError> {
        let receipt = self
            .prepared
            .submit(text, attachments.into_iter().map(Into::into).collect())
            .await
            .map_err(convert::business_error)?;
        Ok(composer_receipt(receipt))
    }

    pub async fn cancel(&self) -> bool {
        self.prepared.cancel()
    }

    pub async fn submit_with_expected_run(
        &self,
        text: String,
        attachments: Vec<BridgeComposerAttachmentSource>,
        session_references: Vec<BridgeSessionReference>,
        expected_active_run: Option<BridgeAcpRunId>,
    ) -> Result<BridgeAcpComposerReceipt, BridgeAcpBusinessError> {
        let receipt = self
            .prepared
            .submit_with_expected_run(
                text,
                attachments.into_iter().map(Into::into).collect(),
                session_references.into_iter().map(Into::into).collect(),
                expected_active_run.map(Into::into),
            )
            .await
            .map_err(convert::business_error)?;
        Ok(composer_receipt(receipt))
    }
}

pub(crate) fn composer_receipt(
    receipt: pl_studio_runtime::AcpComposerReceipt,
) -> BridgeAcpComposerReceipt {
    use pl_studio_runtime::{AcpAttachmentDelivery, AcpAttachmentFallbackReason};
    BridgeAcpComposerReceipt {
        operation_id: receipt.operation_id,
        target_instance: receipt.target_instance,
        run: receipt.run.into(),
        submitted_presentation: receipt
            .submitted_presentation
            .into_iter()
            .map(|part| BridgeAcpSubmittedAttachment {
                slot: part.slot as u32,
                filename: part.filename,
                media_type: part.media_type,
                delivery: match part.delivery {
                    AcpAttachmentDelivery::Direct => BridgeAcpAttachmentDelivery::Direct,
                    AcpAttachmentDelivery::LocationLink => {
                        BridgeAcpAttachmentDelivery::LocationLink
                    }
                    AcpAttachmentDelivery::LocationText => {
                        BridgeAcpAttachmentDelivery::LocationText
                    }
                },
                fallback_reason: part.fallback_reason.map(|reason| match reason {
                    AcpAttachmentFallbackReason::Unsupported => {
                        BridgeAcpAttachmentFallbackReason::Unsupported
                    }
                    AcpAttachmentFallbackReason::UnsafeInlineSource => {
                        BridgeAcpAttachmentFallbackReason::UnsafeInlineSource
                    }
                    AcpAttachmentFallbackReason::Budget => {
                        BridgeAcpAttachmentFallbackReason::Budget
                    }
                }),
                preview_attachment_id: part.preview_attachment_id,
                domain: part.domain.map(Into::into),
                location: part.location,
            })
            .collect(),
    }
}

pub async fn replace_acp_session(
    request: BridgeAcpReplaceRequest,
) -> Result<BridgeAcpRunId, BridgeAcpBusinessError> {
    let content = request
        .content
        .into_iter()
        .map(convert::protocol_content)
        .collect::<Result<Vec<_>, _>>()?;
    let bridge = active_bridge().await?;
    bridge
        .studio
        .acp()
        .replace_session(request.target.into(), request.run.into(), content)
        .await
        .map(Into::into)
        .map_err(convert::business_error)
}
pub async fn interrupt_acp_session(
    request: BridgeAcpInterruptRequest,
) -> Result<(), BridgeAcpBusinessError> {
    let bridge = active_bridge().await?;
    bridge
        .studio
        .acp()
        .interrupt_session(request.target.into(), request.run.into())
        .await
        .map_err(convert::business_error)
}
pub async fn configure_acp_session(
    request: BridgeAcpConfigureRequest,
) -> Result<(), BridgeAcpBusinessError> {
    let bridge = active_bridge().await?;
    bridge
        .studio
        .acp()
        .configure_session(
            request.target.into(),
            request.config_id.value.into(),
            convert::protocol_config_value(request.value),
        )
        .await
        .map_err(convert::business_error)
}
pub async fn set_acp_session_mode(
    request: BridgeAcpSetModeRequest,
) -> Result<(), BridgeAcpBusinessError> {
    let bridge = active_bridge().await?;
    bridge
        .studio
        .acp()
        .set_session_mode(request.target.into(), request.mode_id.value.into())
        .await
        .map_err(convert::business_error)
}
pub async fn set_acp_thread_mode(
    request: BridgeAcpSetThreadModeRequest,
) -> Result<BridgeAcpWorkflowStateSnapshot, BridgeAcpBusinessError> {
    let mode_id = pl_studio_runtime::mode::ThreadModeId::new(request.mode_id)
        .map_err(|error| BridgeAcpBusinessError::from(BridgeError::from(anyhow::anyhow!(error))))?;
    let bridge = active_bridge().await?;
    bridge
        .studio
        .acp()
        .set_thread_mode(request.target.into(), mode_id)
        .await
        .map(convert::workflow_state)
        .map_err(convert::business_error)
}
pub async fn answer_acp_permission(
    request: BridgeAcpPermissionAnswerRequest,
) -> Result<(), BridgeAcpBusinessError> {
    let bridge = active_bridge().await?;
    bridge
        .studio
        .acp()
        .answer_permission(
            request.target.into(),
            request.permission_id.into(),
            request.option_id.map(|id| id.value.into()),
            request.remember_for_session,
        )
        .await
        .map_err(convert::business_error)
}
pub async fn answer_acp_host_interaction(
    request: BridgeAcpHostInteractionAnswerRequest,
) -> Result<(), BridgeAcpBusinessError> {
    let bridge = active_bridge().await?;
    bridge
        .studio
        .acp()
        .answer_host_interaction(
            request.target.into(),
            request.interaction_id,
            convert::protocol_host_interaction_answer(request.answer),
        )
        .await
        .map_err(convert::business_error)
}
pub async fn list_acp_sessions(
    request: BridgeAcpListRequest,
) -> Result<BridgeAcpListResponse, BridgeAcpBusinessError> {
    let (target, request) = convert::protocol_list(request)?;
    let bridge = active_bridge().await?;
    convert::list(
        bridge
            .studio
            .acp()
            .list_sessions(target, request)
            .await
            .map_err(convert::business_error)?,
    )
}
pub async fn acp_session_snapshot(
    target: BridgeAcpSessionTarget,
) -> Result<BridgeAcpBusinessSnapshot, BridgeAcpBusinessError> {
    let bridge = active_bridge().await?;
    convert::snapshot(
        bridge
            .studio
            .acp()
            .session_snapshot(target.into())
            .await
            .map_err(convert::business_error)?,
    )
}
/// Closes the original business owner. Observation close is a separate, local operation.
pub async fn close_acp_session(
    target: BridgeAcpSessionTarget,
) -> Result<BridgeAcpBusinessClose, BridgeAcpBusinessError> {
    let bridge = active_bridge().await?;
    convert::close(
        bridge
            .studio
            .acp()
            .close_session(target.into())
            .await
            .map_err(convert::runtime_error)?,
    )
}
