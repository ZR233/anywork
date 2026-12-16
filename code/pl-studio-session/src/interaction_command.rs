//! Native decisions for desktop and connector callers. This service owns the command order;
//! per-generation admission and the durable notification effects remain with their real owners.

use crate::command_receipts::{command_receipt, resource_stamp, validate_operation_id};
use crate::{
    records::{ThreadRecord, ThreadVisibility},
    session_reads::SessionReads,
};
use anyhow::Result;
use pl_studio_protocol::{
    CommandEffectPoint, InteractionPurpose, InteractionRequest, InteractionResolution,
    InteractionStatus, StudioError, StudioErrorCode, StudioErrorReason,
    StudioResolveInteractionResponse,
};
use std::future::Future;

/// A verified target in the caller's current Session generation.
pub struct InteractionTarget {
    pub id: String,
    pub is_child: bool,
}

pub trait NativeInteractionEffects: Sync {
    fn activate_owner(&self, interaction_id: &str) -> impl Future<Output = Result<()>> + Send;
    fn current_interaction(&self, interaction_id: &str) -> Result<Option<InteractionRequest>>;
    fn authorize(
        &self,
        hosting: &str,
        interaction: &InteractionRequest,
    ) -> impl Future<Output = Result<InteractionTarget>> + Send;
    fn commit(
        &self,
        target: &str,
        interaction_id: &str,
        expected_revision: u64,
        operation_id: &str,
        resolution: InteractionResolution,
    ) -> impl Future<Output = Result<InteractionRequest>> + Send;
    fn record_answer(&self, target: &str);
    fn notify_host(
        &self,
        interaction: &InteractionRequest,
    ) -> impl Future<Output = Result<()>> + Send;
}

impl<G: crate::SessionGeneration> crate::SessionService<G> {
    /// Apply exactly one pending decision; operation IDs only correlate, not replay retired authority.
    pub async fn resolve_native_interaction(
        &self,
        host: &impl NativeInteractionEffects,
        interaction_id: String,
        request: pl_studio_protocol::ResolveInteractionRequest,
        cancellation: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<StudioResolveInteractionResponse> {
        let pl_studio_protocol::ResolveInteractionRequest {
            operation_id,
            host_thread_id,
            expected_revision,
            resolution,
        } = request;
        validate_operation_id(&operation_id)?;
        // Cancellation only withdraws a queued decision. Never abandon a commit in progress.
        let lifecycle_guard = if let Some(cancel) = cancellation {
            tokio::select! {
                biased;
                () = cancel.cancelled() => anyhow::bail!("session tool cancelled before resolution"),
                guard = self.thread_lifecycle_admission() => guard?,
            }
        } else {
            self.thread_lifecycle_admission().await?
        };
        // Materialization restores Current once. All admission below uses that owner only.
        host.activate_owner(&interaction_id).await?;
        let interaction = host
            .current_interaction(&interaction_id)?
            .ok_or_else(|| StudioError::not_found("interaction"))?;
        let owner = host.authorize(&host_thread_id, &interaction).await?;
        if owner.is_child
            && matches!(
                interaction.scope.purpose,
                InteractionPurpose::AgentSessionPlanConfirmation(_)
            )
        {
            return Err(child_plan_not_decidable());
        }
        if interaction.status() != InteractionStatus::Pending
            || interaction.revision != expected_revision
        {
            return Err(StudioError::new(StudioErrorCode::StaleRevision,
                "The interaction is no longer pending at the observed revision", false)
                .with_reason(StudioErrorReason::StaleInteraction,
                    serde_json::json!({"interactionId": interaction_id,
                        "expectedRevision": expected_revision, "currentRevision": interaction.revision}))
                .into());
        }
        let user_answered = matches!(resolution, InteractionResolution::UserInput(_));
        let interaction = host
            .commit(
                &owner.id,
                &interaction_id,
                expected_revision,
                &operation_id,
                resolution,
            )
            .await?;
        if user_answered {
            host.record_answer(&owner.id);
        }
        drop(lifecycle_guard);
        host.notify_host(&interaction).await?;
        let mut receipt = command_receipt(
            operation_id,
            true,
            vec![resource_stamp(
                self.owner_epoch(),
                format!("interaction:{}", interaction.interaction_id),
                interaction.revision,
            )],
            CommandEffectPoint::Immediate,
            false,
        );
        receipt.requires_identity_observation = true;
        Ok(StudioResolveInteractionResponse {
            thread_id: owner.id,
            interaction,
            receipt,
        })
    }
}

pub fn child_plan_not_decidable() -> anyhow::Error {
    StudioError::new(
        StudioErrorCode::PermissionDenied,
        "A child Plan confirmation stays a diagnostic and is not decidable",
        false,
    )
    .with_reason(
        StudioErrorReason::InteractionNotHosted,
        serde_json::json!({}),
    )
    .into()
}

/// 用户公开入口允许的操作种类，只用于错误文案与原因标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserThreadAction {
    /// 提交新内容。
    Submit,
    /// 无内容继续。
    Continue,
    /// 精确停止。
    Stop,
    /// 处理该会话的交互决议。
    Respond,
}

impl UserThreadAction {
    const fn label(self) -> &'static str {
        match self {
            Self::Submit => "send input to",
            Self::Continue => "continue",
            Self::Stop => "stop",
            Self::Respond => "answer",
        }
    }
}

/// Rejects a child Thread reached through a user-facing entry.
///
/// The child's execution belongs to its parent agent: the user may stop it from the agent list, but
/// sending, continuing or answering its questions is the parent's scheduling decision. The check
/// reads the trusted directory association, so hiding a button or spoofing a caller field cannot
/// pass it, and it runs before the owner is activated or Composer sources are resolved.
pub fn ensure_user_root_target(record: &ThreadRecord, action: UserThreadAction) -> Result<()> {
    if record.parent_thread_id.is_some() {
        // `anyhow::Error::new` keeps the concrete `StudioError` type, which is what the transport
        // mapping downcasts; wrapping it in a `Box` would hide that type from the adapter.
        return Err(anyhow::Error::new(
            StudioError::new(
                StudioErrorCode::PermissionDenied,
                "A child agent is continued and instructed by the main session, not by the user",
                false,
            )
            .with_reason(
                StudioErrorReason::ChildThreadRequiresParentScheduling,
                serde_json::json!({
                    "threadId": record.id,
                    "action": action.label(),
                    "parentThreadId": record.parent_thread_id,
                }),
            ),
        ));
    }
    ensure_thread_not_archived(record, action)
}

/// Rejects an archived Thread for every product entry that would decide, run or stop work in it.
///
/// Archiving is a product state, so the refusal is a typed `Conflict` with its own reason instead of
/// a free-form internal failure: a client can tell "this session is archived" apart from a bug and
/// offer to restore it.
pub fn ensure_thread_not_archived(record: &ThreadRecord, action: UserThreadAction) -> Result<()> {
    if record.visibility == ThreadVisibility::Active {
        return Ok(());
    }
    Err(anyhow::Error::new(
        StudioError::new(
            StudioErrorCode::Conflict,
            "An archived session is read-only; restore it before running or deciding work in it",
            false,
        )
        .with_reason(
            StudioErrorReason::ThreadArchived,
            serde_json::json!({
                "threadId": record.id,
                "action": action.label(),
            }),
        ),
    ))
}

impl SessionReads<'_> {
    /// Lists and decisions use the same canonical main-session host rule.
    pub fn require_interaction_root(&self, host_thread_id: &str) -> Result<ThreadRecord> {
        if host_thread_id.trim().is_empty() {
            return Err(anyhow::Error::new(StudioError::invalid_argument(
                "hostThreadId is required",
            )));
        }
        let host = self.require_directory_thread(host_thread_id)?;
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
    pub fn require_interaction_owner(
        &self,
        host_thread_id: &str,
        interaction: &InteractionRequest,
    ) -> Result<ThreadRecord> {
        let host = self.require_interaction_root(host_thread_id)?;
        let owner = self.require_directory_thread(&interaction.scope.thread_id)?;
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
}
