//! Inbound admission: pairing facts, ingress generation and the manager's lane handoff.
use super::backend::ConnectorLaneTurn;
use super::config::BotConfigFile;
use super::feishu_turn::FeishuConversation;
use super::owner::ConnectorManager;
use crate::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use crate::port::PlatformConversation;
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
        let runtime = self.clone();
        let id = bot_id.to_owned();
        let managed = managed.clone();
        let history_budget = self.inner.lanes.history_budget();
        let lane_chat = chat_id.clone();
        self.inner
            .lanes
            .admit(
                bot_id,
                &chat_id,
                message_id.clone(),
                content_hash,
                move |lane, cancel| {
                    Box::pin(async move {
                        let platform = FeishuConversation {
                            manager: &runtime,
                            bot: &id,
                            chat: &lane_chat,
                        };
                        // The host backend is resolved per admitted turn: an absent backend
                        // must not reject admission, it fails this turn with its own reply.
                        let outcome = match runtime.turn_backend() {
                            Some(backend) => {
                                if !lane.is_installed() {
                                    lane.install(backend.open_lane());
                                }
                                match lane.host_mut() {
                                    Some(host) => {
                                        host.run(ConnectorLaneTurn {
                                            manager: &runtime,
                                            bot: &managed,
                                            bot_id: &id,
                                            chat_id: &lane_chat,
                                            message_id: &message_id,
                                            open_id: &open_id,
                                            text: &text,
                                            attachments: &attachments,
                                            chat_kind,
                                            platform: &platform,
                                            cancel: &cancel,
                                            history_budget,
                                        })
                                        .await
                                    }
                                    None => Err(anyhow::anyhow!(
                                        "connector lane host was not installed"
                                    )),
                                }
                            }
                            None => Err(anyhow::anyhow!("connector host is closed")),
                        };
                        if let Err(error) = outcome {
                            tracing::warn!(bot_id = id, %error, "connector turn failed");
                            if !cancel.is_cancelled() {
                                let _ = platform
                                    .send_text(
                                        connector_operation(&id, &message_id, "failure"),
                                        "会话执行失败，请稍后重试。",
                                    )
                                    .await;
                            }
                        }
                    })
                },
            )
            .map_err(ingress_error)
    }
}

/// The stable operation identity of one inbound Bot message phase.
pub fn connector_operation(bot: &str, message: &str, phase: &str) -> String {
    use sha2::{Digest, Sha256};
    let key = Sha256::digest(format!("{bot}:{message}"));
    format!("connector:{phase}:{}", hex::encode(key))
}

fn ingress_error(error: impl std::fmt::Display) -> FeishuError {
    FeishuError::new(FeishuErrorKind::Unavailable, error.to_string(), true, None)
}
