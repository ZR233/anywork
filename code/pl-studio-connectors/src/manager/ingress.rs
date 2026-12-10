//! Inbound admission: pairing facts, ingress generation and the host turn handoff.
use super::backend::ConnectorTurn;
use super::config::BotConfigFile;
use super::owner::ConnectorManager;
use crate::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use crate::types::{ChatKind, InboundDecision};
use std::sync::atomic::Ordering;

impl ConnectorManager {
    /// The published configuration of one bot.
    pub async fn connector_config(&self, bot: &str) -> Result<BotConfigFile, FeishuError> {
        Ok(self.managed(bot).await?.config.lock().await.clone())
    }

    pub(crate) async fn admit_connector_message(
        &self,
        bot_id: &str,
        generation: u64,
        decision: InboundDecision,
    ) -> Result<(), FeishuError> {
        if matches!(decision, InboundDecision::Ignore) {
            return Ok(());
        }
        let managed = self.managed(bot_id).await?;
        let _admission = managed.admission.lock().await;
        self.reject_closed_admission(&managed)?;
        if managed.generation.load(Ordering::Acquire) != generation {
            return Err(ingress_error("stale connector generation"));
        }
        let (chat_id, message_id, open_id, text, attachments, chat_kind, content_hash) =
            match decision {
                InboundDecision::Ignore => return Ok(()),
                InboundDecision::Pairing {
                    open_id,
                    chat_id,
                    display_name,
                    chat_kind,
                } => {
                    if chat_kind == ChatKind::Direct {
                        managed
                            .store
                            .runtime_state
                            .observe_direct(&chat_id, Some(&open_id), display_name.as_deref())
                            .await?;
                    }
                    managed
                        .store
                        .runtime_state
                        .record_pairing(
                            &crate::new_id("pair"),
                            &open_id,
                            display_name.as_deref(),
                        )
                        .await?;
                    self.request_publish();
                    return Ok(());
                }
                InboundDecision::Execute {
                    chat_id,
                    message_id,
                    open_id,
                    text,
                    attachments,
                    chat_kind,
                    content_hash,
                } => (
                    chat_id,
                    message_id,
                    open_id,
                    text,
                    attachments,
                    chat_kind,
                    content_hash,
                ),
            };
        let backend = self
            .turn_backend()
            .ok_or_else(|| ingress_error("connector host is closed"))?;
        backend
            .admit(ConnectorTurn {
                manager: self.clone(),
                bot: managed.clone(),
                bot_id: bot_id.to_owned(),
                chat_id,
                message_id,
                content_hash,
                open_id,
                text,
                attachments,
                chat_kind,
            })
            .await
    }
}

fn ingress_error(error: impl std::fmt::Display) -> FeishuError {
    FeishuError::new(FeishuErrorKind::Unavailable, error.to_string(), true, None)
}
