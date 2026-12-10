//! Native decisions for desktop and connector callers. This service owns the command order;
//! per-generation admission and the durable notification effects remain with their real owners.

use crate::command_receipts::{command_receipt, resource_stamp, validate_operation_id};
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
    fn lifecycle_lock(&self) -> &tokio::sync::Mutex<()>;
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

/// Apply exactly one pending decision; operation IDs only correlate, not replay retired authority.
pub async fn resolve_native_interaction(
    host: &impl NativeInteractionEffects,
    owner_epoch: &str,
    operation_id: String,
    host_thread_id: String,
    expected_revision: u64,
    interaction_id: String,
    resolution: InteractionResolution,
) -> Result<StudioResolveInteractionResponse> {
    validate_operation_id(&operation_id)?;
    let lifecycle_guard = host.lifecycle_lock().lock().await;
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
            owner_epoch,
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
