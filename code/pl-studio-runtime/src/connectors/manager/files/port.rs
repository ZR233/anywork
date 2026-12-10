use crate::channel_output::{
    ChannelDeliveryResult, ChannelOutputBinding, ChannelOutputPort, ChannelTarget, FileDelivery,
    PlatformMessageId,
};
use crate::connectors::manager::{SendAuthority, owner::ConnectorManager};
use crate::connectors::platforms::feishu::protocol::error::FeishuError;
use pl_studio_connectors::send_ledger::SendRecordStatus;
use tokio_util::sync::CancellationToken;

/// Source assembly for today's Feishu inbound owner. No credential access or HTTP
/// occurs here; another source chooses its own binding at this same boundary.
pub(in crate::connectors) fn feishu_reply_binding(
    runtime: ConnectorManager,
    bot_id: &str,
    chat_id: &str,
) -> ChannelOutputBinding {
    let target = ChannelTarget {
        adapter: "feishu".into(),
        account_id: bot_id.into(),
        conversation_id: chat_id.into(),
    };
    ChannelOutputBinding::new(target, FeishuOutputPort { runtime })
}

struct FeishuOutputPort {
    runtime: ConnectorManager,
}

impl FeishuOutputPort {
    async fn failed_send(
        &self,
        bot_id: &str,
        operation: &str,
        error: FeishuError,
    ) -> ChannelDeliveryResult {
        if !error.acceptance_unknown() {
            return preflight_error(error);
        }
        // Credential/token preparation can fail before a durable send intent.
        // Preserve its retryability without labelling a known unattempted send Unknown.
        // Once an intent exists (or cannot be read), do not claim non-acceptance.
        if let Ok(managed) = self.runtime.managed(bot_id).await
            && matches!(managed.store.send_exists(operation).await, Ok(false))
        {
            return preflight_error(error);
        }
        ChannelDeliveryResult::Unknown {
            diagnostic: error.to_string(),
        }
    }
}

fn preflight_error(error: FeishuError) -> ChannelDeliveryResult {
    ChannelDeliveryResult::Rejected {
        diagnostic: error.to_string(),
        retryable: error.retryable(),
    }
}

impl ChannelOutputPort for FeishuOutputPort {
    async fn send_caption(
        &self,
        target: &ChannelTarget,
        operation: &str,
        caption: &str,
        cancel: &CancellationToken,
    ) -> ChannelDeliveryResult {
        if cancel.is_cancelled() {
            return ChannelDeliveryResult::Rejected {
                diagnostic: "file output cancelled".into(),
                retryable: false,
            };
        }
        match self
            .runtime
            .send_message_as(
                operation.into(),
                target.account_id.clone(),
                target.conversation_id.clone(),
                caption.into(),
                "auto-reply",
                SendAuthority::AutoReply,
            )
            .await
        {
            Ok(result) => match result.status {
                crate::BotSendStatus::Succeeded => ChannelDeliveryResult::Confirmed {
                    message_ids: result
                        .segments
                        .into_iter()
                        .filter_map(|segment| segment.platform_message_id)
                        .map(PlatformMessageId)
                        .collect(),
                },
                crate::BotSendStatus::Unknown => ChannelDeliveryResult::Unknown {
                    diagnostic: "caption message acceptance is unknown".into(),
                },
                crate::BotSendStatus::Rejected | crate::BotSendStatus::Partial => {
                    ChannelDeliveryResult::Rejected {
                        diagnostic: "caption delivery was rejected or only partially confirmed"
                            .into(),
                        retryable: false,
                    }
                }
            },
            Err(error) => self.failed_send(&target.account_id, operation, error).await,
        }
    }

    async fn send_file(
        &self,
        target: &ChannelTarget,
        operation: &str,
        file: &FileDelivery,
        bytes: Vec<u8>,
        cancel: &CancellationToken,
    ) -> ChannelDeliveryResult {
        if cancel.is_cancelled() {
            return ChannelDeliveryResult::Rejected {
                diagnostic: "file output cancelled".into(),
                retryable: false,
            };
        }
        match self
            .runtime
            .send_file_as(
                operation.into(),
                target.clone(),
                file.clone(),
                bytes,
                cancel,
            )
            .await
        {
            Ok(record) => match record.status {
                SendRecordStatus::Succeeded => ChannelDeliveryResult::Confirmed {
                    message_ids: record
                        .platform_message_ids
                        .into_iter()
                        .map(PlatformMessageId)
                        .collect(),
                },
                SendRecordStatus::Unknown => ChannelDeliveryResult::Unknown {
                    diagnostic: "file upload or message acceptance is unknown".into(),
                },
                SendRecordStatus::Rejected | SendRecordStatus::Partial => {
                    ChannelDeliveryResult::Rejected {
                        diagnostic: "file delivery was rejected or only partially confirmed".into(),
                        retryable: false,
                    }
                }
            },
            Err(error) => self.failed_send(&target.account_id, operation, error).await,
        }
    }
}
