//! Native／ACP 输入与跨会话交互的命令所有者。
//!
//! 交互决议只需要目录、存储、会话表、激活工厂、驻留、恢复与生命周期闩锁；它们都是
//! Runtime 已经组合的同一批 owner 的句柄。本类型不持有 `StudioRuntime`，也不复制任何
//! 交互状态：桌面入口与 Bot 的跨会话工具经由同一个实例决议交互，Runtime 只保留组合与
//! 关闭顺序。

use std::sync::Arc;

use anyhow::{Context, Result};

use super::SessionReadOwner;
use super::prompt_runner::{UserThreadAction, ensure_thread_not_archived};
use crate::studio::thread_factory::is_workspace_preparation_failure;
use crate::studio::{
    StudioDirectoryState, StudioStore, ThreadKind, ThreadRecord, ThreadVisibility,
};
use crate::thread_assembler::{ThreadActivation, ThreadAssemblyError};
use crate::{InteractionRequest, InteractionResolution, InteractionStatus};

/// Holds the existing admission, staging and storage owners shared by GUI and Bot.
#[derive(Clone)]
pub(crate) struct SessionCommandOwner {
    pub(in crate::studio::runtime) owner_epoch: String,
    pub(in crate::studio::runtime) sessions: crate::session::SessionTable,
    pub(in crate::studio::runtime) reads: Arc<SessionReadOwner>,
    pub(in crate::studio::runtime) directory: StudioDirectoryState,
    pub(in crate::studio::runtime) store: StudioStore,
    pub(in crate::studio::runtime) recovery: crate::studio::StudioRecoveryRegistry,
    pub(in crate::studio::runtime) thread_factory:
        crate::studio::thread_factory::StudioThreadFactory,
    pub(in crate::studio::runtime) residency: super::residency::ThreadResidency,
    pub(in crate::studio::runtime) workspace_recovery: Arc<super::lifecycle::WorkspaceRecovery>,
    pub(in crate::studio::runtime) thread_observations:
        crate::studio::session_runtime::native_delivery::ThreadObservations,
    pub(in crate::studio::runtime) worktrees:
        crate::studio::worktree::worktree_lease::WorktreeLeaseOwner,
    pub(in crate::studio::runtime) acp_business: super::acp_business::AcpBusinessOwner,
    pub(in crate::studio::runtime) runtime_state: crate::studio::StudioRuntimeState,
    pub(in crate::studio::runtime) shutdown_latch: super::lifecycle::shutdown::ShutdownLatch,
    pub(in crate::studio::runtime) composer_staging: super::composer::AttachmentStaging,
    pub(in crate::studio::runtime) draft_start: super::session_draft::RunningStarts,
    pub(in crate::studio::runtime) lifecycle_lock: Arc<tokio::sync::Mutex<()>>,
}

impl SessionCommandOwner {
    /// 已驻留的会话代次；冷会话不会被物化。
    pub(in crate::studio::runtime) fn session_of(
        &self,
        thread_id: &str,
    ) -> Option<crate::session::SessionRuntime> {
        self.reads.session_of(thread_id)
    }

    pub(in crate::studio::runtime) fn require_session(
        &self,
        thread_id: &str,
    ) -> Result<crate::session::SessionRuntime, ThreadAssemblyError> {
        self.session_of(thread_id)
            .ok_or_else(|| ThreadAssemblyError::Identity(thread_id.to_owned()))
    }

    pub(in crate::studio::runtime) fn check_thread_read_access(
        &self,
        thread: &crate::Thread,
    ) -> Result<()> {
        self.recovery.ensure_thread_read_access(thread)
    }

    pub(in crate::studio::runtime) fn check_thread_execution_access(
        &self,
        thread: &crate::Thread,
    ) -> Result<()> {
        self.recovery.ensure_thread_execution_access(thread)
    }

    pub(in crate::studio::runtime) async fn read_owned_thread(
        &self,
        thread_id: &str,
    ) -> Result<ThreadRecord> {
        match self.find_owned_thread(thread_id)? {
            Some(record) => Ok(record),
            // An unknown Thread is an API-visible rejection, not an internal failure: the transports
            // must be able to answer 404 with a typed reason.
            None => Err(anyhow::Error::new(crate::StudioError::not_found("session"))),
        }
    }

    pub(in crate::studio::runtime) fn find_owned_thread(
        &self,
        thread_id: &str,
    ) -> Result<Option<ThreadRecord>> {
        let Some(thread) = self.directory.thread_snapshot(thread_id)? else {
            return Ok(None);
        };
        Ok(Some(ThreadRecord {
            id: thread.id,
            workspace_id: thread.workspace_id,
            title: thread.title,
            mode: thread.mode,
            workspace_mode: thread.workspace_mode,
            delegation_mode: thread.delegation_mode,
            delegation_preference: thread.delegation_preference,
            frozen_model: thread.frozen_model,
            workspace_path: thread.workspace_path,
            created_at: thread.created_at,
            updated_at: thread.updated_at,
            last_user_message_at: thread.last_user_message_at,
            visibility: if thread.archived {
                ThreadVisibility::Archived
            } else {
                ThreadVisibility::Active
            },
            thread_kind: if thread.parent_thread_id.is_some() {
                ThreadKind::Agent
            } else {
                ThreadKind::Root
            },
            parent_thread_id: thread.parent_thread_id,
            root_thread_id: thread.root_thread_id,
            agent_path: thread.agent_path,
            role: thread.role,
            status: thread.status,
            summary: None,
            error: None,
            runtime_updated_at: None,
        }))
    }

    /// 淘汰超出 LRU 容量且已保存的空闲驻留 actor；未保存时保留内存。
    pub(in crate::studio::runtime) async fn enforce_residency_limit(&self) {
        let candidates = self.residency.over_capacity();
        if candidates.is_empty() {
            return;
        }
        for thread_id in candidates {
            if self.residency.is_pinned(&thread_id)
                || self.worktrees.get(&thread_id).is_some_and(|lease| {
                    lease.state
                        != crate::studio::worktree::worktree_lease::WorktreeLeaseState::Cleaned
                })
            {
                continue;
            }
            // Eviction retains the full resource/storage close state. Keep that state out of
            // activation's ancestry future without detaching this caller's cancellation or join.
            let Some(session) = self.session_of(&thread_id) else {
                continue;
            };
            match Box::pin(session.evict_idle(&thread_id)).await {
                Ok(true) => {
                    self.residency.remove(&thread_id);
                }
                Ok(false) => self.residency.touch(&thread_id),
                Err(error) => {
                    tracing::warn!(%thread_id, %error, "idle Thread eviction failed; owner retained")
                }
            }
        }
    }

    /// Product activation follows saved ancestry and shares the single Thread assembler.
    #[tracing::instrument(target = "thread_preparation", level = "debug", skip_all, fields(thread_id = id))]
    pub(in crate::studio::runtime) async fn ensure_thread_owner(
        &self,
        id: &str,
    ) -> Result<any_agent::thread::AgentHost> {
        tracing::debug!(
            target: "conversation_work",
            thread_id = id,
            execution_activation = 1,
            "execution owner requested"
        );
        if let Some(session) = self.session_of(id)
            && let Some(thread) = session.thread(id)
        {
            self.check_thread_execution_access(&self.read_owned_thread(id).await?.into())?;
            session.ensure_agent_admission_open(id)?;
            self.residency.touch(id);
            return Ok(thread);
        }
        let requested_activation = self.thread_factory.activation(id)?;
        // This operation already borrows the owner. Retain only the residency owner, not
        // another full owner clone, across activation/recovery awaits.
        let _activation_pin = self.residency.pin_many([id.to_owned()]);
        let mut ancestry: Vec<(ThreadActivation, ThreadRecord)> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut cursor = id.to_owned();
        loop {
            anyhow::ensure!(seen.insert(cursor.clone()), "cyclic Thread ancestry");
            let member = self
                .directory
                .directory_member(&cursor)?
                .or(self.store.directory_member(&cursor)?)
                .context("activation directory member is missing")?;
            if !member.is_native() {
                // Parentage requires its real product identity, not a Native handle,
                // model route, history or a newly opened ACP connection.
                let identity = crate::AgentThreadIdentity {
                    session_id: crate::SessionId::new(member.session.session_id)?,
                    agent_id: crate::AgentId::new(member.agent.agent_id)?,
                    parent_agent_id: member
                        .agent
                        .parent_agent_id
                        .map(crate::AgentId::new)
                        .transpose()?,
                    thread_id: crate::ThreadId::new(member.agent.thread_id)?,
                };
                self.sessions
                    .materialize(&identity.session_id)?
                    .retain_directory_identity(&identity)?;
                if let Some(parent) = member.parent_thread_id {
                    cursor = parent;
                    continue;
                }
                break;
            }
            if self
                .session_of(&cursor)
                .and_then(|session| session.thread(&cursor))
                .is_some()
            {
                break;
            }
            let record = self.read_owned_thread(&cursor).await?;
            // Denied targets must stop before their ancestry is materialized. Each cold
            // member's workspace and execution access are then checked by its preparation.
            if cursor == id {
                self.check_thread_read_access(&crate::Thread::from(record.clone()))?;
            }
            anyhow::ensure!(
                record.visibility == ThreadVisibility::Active,
                "archived Thread cannot be activated for execution"
            );
            let parent = record.parent_thread_id.clone();
            let activation = if record.id == id {
                requested_activation.clone()
            } else {
                self.thread_factory.activation(&record.id)?
            };
            ancestry.push((activation, record));
            let Some(parent) = parent else {
                break;
            };
            cursor = parent;
        }
        for (identity, record) in ancestry.into_iter().rev() {
            let activated_id = identity.id().to_owned();
            let session = self.sessions.materialize(&identity.agent.session_id)?;
            // The assembler owns/coalesces preparation. Its waiter need not inline that
            // state alongside the ancestry records and residency protection.
            let assembler_started = std::time::Instant::now();
            tracing::debug!(target: "thread_preparation", thread_id = %activated_id, stage = "assembler", "starting");
            if let Err(error) =
                Box::pin(session.activate(identity, self.thread_factory.clone())).await
            {
                let failure = anyhow::Error::from(error);
                if record.workspace_mode == crate::ThreadWorkspaceMode::Worktree
                    && is_workspace_preparation_failure(&failure)
                {
                    self.workspace_recovery
                        .publish_session_workspace_issue(&crate::Thread::from(record), &failure)
                        .await;
                }
                return Err(failure);
            }
            tracing::debug!(target: "thread_preparation", thread_id = %activated_id, stage = "assembler", elapsed_ms = assembler_started.elapsed().as_millis() as u64, "completed");
            self.residency.touch(&activated_id);
        }
        // 主会话载入/恢复时就地核对它自己的子成员：中断事实与待决摘要只在各自保存的检查点里
        // 读取并投影到目录，不激活成员、不重建工作区、不发模型请求（design/17）。
        let restored_root = self.read_owned_thread(id).await?;
        if restored_root.parent_thread_id.is_none() {
            self.thread_observations.reconcile_children(id).await?;
        }
        self.residency.touch(id);
        self.enforce_residency_limit().await;
        let session = self.require_session(id)?;
        let thread = session
            .thread(id)
            .context("Thread activation did not publish its owner")?;
        self.check_thread_execution_access(&self.read_owned_thread(id).await?.into())?;
        session.ensure_agent_admission_open(id)?;
        Ok(thread)
    }

    /// Decide the interaction currently held by its owner. A consumed decision is no longer
    /// actionable; operation IDs correlate commands and do not promise permanent replay.
    pub(in crate::studio::runtime) async fn resolve_interaction(
        &self,
        operation_id: String,
        host_thread_id: String,
        expected_revision: u64,
        interaction_id: String,
        resolution: InteractionResolution,
    ) -> Result<super::StudioResolveInteractionResponse> {
        super::command_receipts::validate_operation_id(&operation_id)?;
        let lifecycle_guard = self.lifecycle_lock.lock().await;
        // Materialization restores Current once. All admission below uses that owner only.
        let (thread_id, _) = crate::thread_assembler::decode_interaction_key(&interaction_id)?;
        Box::pin(self.ensure_thread_owner(thread_id)).await?;
        let interaction = self
            .current_interaction(&interaction_id)?
            .ok_or_else(|| crate::StudioError::not_found("interaction"))?;
        let owner = self
            .ensure_interaction_host(&host_thread_id, &interaction)
            .await?;
        ensure_thread_not_archived(&owner, UserThreadAction::Respond)?;
        if owner.parent_thread_id.is_some()
            && matches!(
                interaction.scope.purpose,
                crate::InteractionPurpose::AgentSessionPlanConfirmation(_)
            )
        {
            return Err(interaction_error(
                crate::thread_assembler::StudioInteractionError::Plan(
                    crate::thread_assembler::PlanInteractionError::NotRoot,
                ),
            ));
        }
        if interaction.status() != InteractionStatus::Pending
            || interaction.revision != expected_revision
        {
            return Err(crate::StudioError::new(crate::StudioErrorCode::StaleRevision,
                "The interaction is no longer pending at the observed revision", false)
                .with_reason(crate::StudioErrorReason::StaleInteraction,
                    serde_json::json!({"interactionId": interaction_id,
                        "expectedRevision": expected_revision, "currentRevision": interaction.revision}))
                .into());
        }
        let user_answered = matches!(resolution, InteractionResolution::UserInput(_));
        let interaction = self
            .require_session(&owner.id)?
            .resolve_product_interaction(
                &interaction_id,
                expected_revision,
                &operation_id,
                resolution,
            )
            .await
            .map_err(interaction_error)?;
        if user_answered {
            self.directory
                .record_user_message(&owner.id, crate::studio::unix_seconds());
        }
        drop(lifecycle_guard);
        self.notify_host_interaction_decided(&interaction).await?;
        let mut receipt = super::command_receipts::command_receipt(
            operation_id,
            true,
            vec![super::command_receipts::resource_stamp(
                &self.owner_epoch,
                format!("interaction:{}", interaction.interaction_id),
                interaction.revision,
            )],
            crate::CommandEffectPoint::Immediate,
            false,
        );
        receipt.requires_identity_observation = true;
        Ok(super::StudioResolveInteractionResponse {
            thread_id: owner.id,
            interaction,
            receipt,
        })
    }

    pub(in crate::studio::runtime) fn current_interaction(
        &self,
        interaction_id: &str,
    ) -> Result<Option<InteractionRequest>> {
        let (thread_id, _) = crate::thread_assembler::decode_interaction_key(interaction_id)?;
        self.session_of(thread_id)
            .map(|session| {
                session
                    .read_product_interaction(interaction_id)
                    .map_err(anyhow::Error::from)
            })
            .transpose()
            .map(Option::flatten)
    }

    /// Requires `host_thread_id` to be a main session the user may access.
    ///
    /// The child interaction projection and the decision entry share this single check, so a child id
    /// can neither decide nor list interactions of its own subtree.
    pub(in crate::studio::runtime) async fn ensure_root_host(
        &self,
        host_thread_id: &str,
    ) -> Result<ThreadRecord> {
        use crate::{StudioError, StudioErrorCode, StudioErrorReason};
        if host_thread_id.trim().is_empty() {
            return Err(anyhow::Error::new(StudioError::invalid_argument(
                "hostThreadId is required",
            )));
        }
        let host = self.read_owned_thread(host_thread_id).await?;
        if host.parent_thread_id.is_some() {
            return Err(anyhow::Error::new(
                StudioError::new(
                    StudioErrorCode::PermissionDenied,
                    "A child session cannot host interaction decisions",
                    false,
                )
                .with_reason(
                    StudioErrorReason::InteractionNotHosted,
                    serde_json::json!({ "hostThreadId": host.id, "hostIsChild": true }),
                ),
            ));
        }
        Ok(host)
    }

    /// Verifies that `host_thread_id` may act for the interaction's owning session.
    /// Returns the owning Thread's record, which the caller also needs for its own checks.
    async fn ensure_interaction_host(
        &self,
        host_thread_id: &str,
        interaction: &InteractionRequest,
    ) -> Result<ThreadRecord> {
        use crate::{StudioError, StudioErrorCode, StudioErrorReason};
        let host = self.ensure_root_host(host_thread_id).await?;
        let owner = self.read_owned_thread(&interaction.scope.thread_id).await?;
        if owner.id != host.id && owner.parent_thread_id.as_deref() != Some(host.id.as_str()) {
            return Err(anyhow::Error::new(
                StudioError::new(
                    StudioErrorCode::PermissionDenied,
                    "The interaction does not belong to this session or its direct children",
                    false,
                )
                .with_reason(
                    StudioErrorReason::InteractionNotHosted,
                    serde_json::json!({
                        "hostThreadId": host.id,
                        "interactionThreadId": owner.id,
                    }),
                ),
            ));
        }
        Ok(owner)
    }

    /// The session authorized to decide the interactions of `thread_id`.
    ///
    /// A main session decides its own questions; a child's questions are decided through its direct
    /// parent. Callers use this to name the hosting session instead of guessing it from a chat body.
    pub(in crate::studio::runtime) async fn interaction_host_thread(
        &self,
        thread_id: &str,
    ) -> Result<String> {
        let record = self.read_owned_thread(thread_id).await?;
        Ok(record.parent_thread_id.unwrap_or(record.id))
    }

    /// Tells the main session that a child interaction reached a decision.
    ///
    /// The decision itself stays the child's only decision fact; this is a durable message under an
    /// identity derived from the child, the interaction and the decision revision. Delivery never
    /// wakes a paused main session: the notice is a fact consumed by the next explicit turn.
    async fn notify_host_interaction_decided(
        &self,
        interaction: &InteractionRequest,
    ) -> anyhow::Result<()> {
        if interaction.status() == InteractionStatus::Pending {
            return Ok(());
        }
        let owner = self.read_owned_thread(&interaction.scope.thread_id).await?;
        let Some(parent) = owner.parent_thread_id.clone() else {
            // A main session answers its own question in place; nothing is handed over.
            return Ok(());
        };
        if matches!(
            interaction.scope.purpose,
            crate::InteractionPurpose::AgentSessionPlanConfirmation(_)
        ) {
            return Ok(());
        }
        self.deliver_child_interaction_notice(&owner.id, &parent, interaction)
            .await
    }

    async fn deliver_child_interaction_notice(
        &self,
        child_thread_id: &str,
        host_thread_id: &str,
        interaction: &InteractionRequest,
    ) -> Result<()> {
        let (status, decision) = interaction_outcome(interaction)?;
        let body = serde_json::json!({
            "childThreadId": child_thread_id,
            "interactionId": interaction.interaction_id,
            "kind": interaction.kind().as_str(),
            "revision": interaction.revision,
            "status": status,
            "decision": decision,
        });
        let message_id = format!(
            "studio.child.interaction.{}:{}:{}:{}",
            child_thread_id.len(),
            child_thread_id,
            interaction.interaction_id,
            interaction.revision
        );
        let content = serde_json::to_string(&body)?;
        let session = self.require_session(host_thread_id)?;
        session.break_parent_wake_gate(host_thread_id);
        session
            .notify_parent(
                host_thread_id,
                any_agent::thread::inbox::ThreadMessage {
                    kind: any_agent::context::AgentMessageKind::Report,
                    id: message_id,
                    source_id: format!("studio.child-interaction:{child_thread_id}"),
                    payload: any_agent::context::OpaquePayload::new(
                        "pl.studio.child-interaction-decision",
                        1,
                        content.clone(),
                    )?,
                    context: vec![any_agent::context::ContextContent::Text {
                        text: notice_text(child_thread_id, interaction, status, &content).into(),
                    }],
                },
                // Wake an active/parked main Turn, while a paused main session consumes on next turn.
                crate::studio::session_runtime::observation_delivery::ParentNotificationWake::ActiveTurnOnly,
            )
            .await?;
        // Answering an interaction is not a child settlement: its own Turn stays alive and its
        // wake lease is settled by the terminal delivery of that very Turn. Releasing it here
        // would end the child's parked Turn (and any newer one) without the report it is waiting for.
        Ok(())
    }
}

/// Maps a product interaction failure onto the typed Studio error the transports expose.
///
/// Every rejection a caller can provoke becomes a 4xx-worthy typed reason instead of a redacted
/// internal failure: a missing owner, a stale record, a wrong kind and a child Plan record are
/// distinct, actionable outcomes.
fn interaction_error(error: crate::thread_assembler::StudioInteractionError) -> anyhow::Error {
    use crate::thread_assembler::StudioInteractionError as Source;
    use crate::{StudioError, StudioErrorCode, StudioErrorReason};
    match error {
        Source::Identity => anyhow::Error::new(
            StudioError::new(
                StudioErrorCode::Conflict,
                "The interaction identity, revision or kind does not match its record",
                false,
            )
            .with_reason(StudioErrorReason::StaleInteraction, serde_json::json!({})),
        ),
        Source::Plan(crate::thread_assembler::PlanInteractionError::NotRoot) => anyhow::Error::new(
            StudioError::new(
                StudioErrorCode::PermissionDenied,
                "A child Plan confirmation stays a diagnostic and is not decidable",
                false,
            )
            .with_reason(
                StudioErrorReason::InteractionNotHosted,
                serde_json::json!({}),
            ),
        ),
        other => anyhow::Error::new(other),
    }
}

/// The main-session-facing decision derived from the original interaction.
fn interaction_outcome(
    interaction: &InteractionRequest,
) -> Result<(&'static str, serde_json::Value)> {
    Ok(match (interaction.status(), interaction.resolution()) {
        // A cancelled or expired request produced no user decision at all; the notice must not imply
        // that the child has an answer or a permission it never received.
        (crate::InteractionStatus::Cancelled, _) => ("cancelled", serde_json::Value::Null),
        (crate::InteractionStatus::Expired, _) => ("expired", serde_json::Value::Null),
        (crate::InteractionStatus::Pending, _) => ("pending", serde_json::Value::Null),
        (
            crate::InteractionStatus::Resolved,
            Some(InteractionResolution::UserInput(resolution)),
        ) => {
            let questions = match &interaction.content {
                crate::InteractionContent::UserInput(value) => value.questions(),
                crate::InteractionContent::ToolApproval(_) => &[],
            };
            let answers = crate::studio::thread_projection::project_question_answers(
                questions,
                &resolution.answers,
            )?;
            (
                "resolved",
                serde_json::json!({
                    "answers": answers,
                    "answered": !answers.is_empty(),
                }),
            )
        }
        // A permission decision carries no user content of its own; the decision itself is the fact
        // the main session needs, never the tool arguments.
        (
            crate::InteractionStatus::Resolved,
            Some(InteractionResolution::ToolApproval(resolution)),
        ) => (
            "resolved",
            serde_json::json!({
                "decision": match resolution.decision {
                    crate::ToolApprovalResolution::Approved => "approved",
                    crate::ToolApprovalResolution::Denied => "denied",
                },
            }),
        ),
        // A terminal record without a stored resolution cannot claim any decision.
        (_, None) => ("unrecorded", serde_json::Value::Null),
    })
}

/// Wording that matches what the decision actually means for the child.
fn notice_text(
    child_thread_id: &str,
    interaction: &InteractionRequest,
    status: &str,
    content: &str,
) -> String {
    let id = &interaction.interaction_id;
    let revision = interaction.revision;
    match (status, interaction.kind()) {
        // A cancelled or expired request never produced a user decision; saying "answered" would
        // let the main session believe a question or a permission was settled.
        ("cancelled", _) => format!(
            "The child session {child_thread_id} had its pending request cancelled \
             (interaction {id}, revision {revision}); no user decision was recorded. Decide whether \
             and how to schedule that member again.\n{content}"
        ),
        ("expired", _) => format!(
            "The pending request of the child session {child_thread_id} expired without a user \
             decision (interaction {id}, revision {revision}). Decide whether and how to schedule \
             that member again.\n{content}"
        ),
        (_, crate::InteractionKind::ToolApproval) => format!(
            "The child session {child_thread_id} recorded the user's permission decision for its \
             pending call (interaction {id}, revision {revision}). The decision only releases that \
             exact call while it is still live; an approval never revives a call that was stopped, \
             cancelled, revoked or lost with an earlier process.\n{content}"
        ),
        _ => format!(
            "The child session {child_thread_id} answered its pending question \
             (interaction {id}, revision {revision}). Its own execution did not resume: decide \
             whether and how to schedule that member again.\n{content}"
        ),
    }
}
