// Legacy bot binding resolution for pending historical operations.
use super::InboundWorkOutcome;
use super::owner::BotRuntime;
use super::reply::{binding_failure, recoverable};
use super::storage::FrozenInbound;
use crate::studio::StudioRuntime;
use std::sync::Arc;

impl BotRuntime {
    /// 沿冻结绑定解析目标 Thread；归档、缺失与跨项目保持 NeedsAttention 语义。
    pub(super) async fn resolve_bound_thread(
        &self,
        managed: &Arc<crate::bots::owner::ManagedBot>,
        runtime: &StudioRuntime,
        inbound: &FrozenInbound,
        binding_revision: u64,
    ) -> Result<String, InboundWorkOutcome> {
        let FrozenInbound {
            bot_id,
            chat_id,
            workspace_id,
            creation_id,
            ..
        } = inbound;
        let config = managed.config.lock().await.clone();
        let claim = managed
            .store
            .claim_thread_binding(chat_id, creation_id, workspace_id)
            .await
            .map_err(|error| binding_failure("thread binding claim failed", error))?;
        let thread_id = match claim {
            crate::bots::storage::ThreadBindingClaim::Bound { thread_id, .. } => thread_id,
            crate::bots::storage::ThreadBindingClaim::Creating { creation_id, .. } => {
                let created = runtime
                    .create_thread_with_id(
                        creation_id.clone(),
                        workspace_id,
                        &format!("{} / {chat_id}", config.name),
                    )
                    .await
                    .map_err(|error| {
                        recoverable(format!("failed to create bot Thread: {error:#}"))
                    })?;
                managed
                    .store
                    .bind_thread(chat_id, &created.id, &creation_id, workspace_id)
                    .await
                    .map_err(|error| binding_failure("thread binding persist failed", error))?
            }
            crate::bots::storage::ThreadBindingClaim::NeedsAttention { diagnostic } => {
                return Err(InboundWorkOutcome::NeedsAttention { diagnostic });
            }
        };
        let projection = managed
            .store
            .binding_for_chat(chat_id, bot_id, workspace_id)
            .await
            .map_err(|error| binding_failure("thread binding read failed", error))?;
        if binding_revision != 0
            && projection.revision != 0
            && projection.revision != binding_revision
        {
            return Err(InboundWorkOutcome::NeedsAttention {
                diagnostic: "inbound was admitted against a previous conversation binding"
                    .to_string(),
            });
        }
        match runtime.find_owned_thread(&thread_id) {
            Ok(Some(existing)) if existing.workspace_id != config.workspace_id => {
                managed
                    .store
                    .mark_binding_attention(chat_id, "bound Thread belongs to another project")
                    .await
                    .map_err(|error| binding_failure("binding attention failed", error))?;
                Err(InboundWorkOutcome::NeedsAttention {
                    diagnostic: "bound Thread belongs to another project".to_string(),
                })
            }
            Ok(Some(existing))
                if existing.visibility != crate::studio::ThreadVisibility::Active =>
            {
                managed
                    .store
                    .mark_binding_attention(chat_id, "bound Thread is archived")
                    .await
                    .map_err(|error| binding_failure("binding attention failed", error))?;
                Err(InboundWorkOutcome::NeedsAttention {
                    diagnostic: "archived Thread cannot accept bot traffic".to_string(),
                })
            }
            Ok(None) => {
                managed
                    .store
                    .mark_binding_attention(chat_id, "bound Thread is missing")
                    .await
                    .map_err(|error| binding_failure("binding attention failed", error))?;
                Err(InboundWorkOutcome::NeedsAttention {
                    diagnostic: "bound Thread is missing".to_string(),
                })
            }
            Err(error) => Err(recoverable(format!(
                "failed to read bound Thread: {error:#}"
            ))),
            Ok(Some(_)) => Ok(thread_id),
        }
    }
}
