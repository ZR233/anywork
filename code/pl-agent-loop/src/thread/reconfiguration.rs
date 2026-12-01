//! Idle qualification and staging for host-owned application changes.
use super::*;

enum QueuedInput {
    RequireEmpty,
    Preserve,
}

impl Owner {
    pub(super) fn ensure_idle(&self) -> Result<(), ThreadError> {
        self.ensure_idle_with_queue(QueuedInput::RequireEmpty)
    }

    pub(super) fn ensure_held_runtime_idle(&self) -> Result<(), ThreadError> {
        self.ensure_idle_with_queue(QueuedInput::Preserve)
    }

    fn has_live_execution_resources(&self) -> bool {
        self.current_model_running
            || self.primary.is_some()
            || self.active.is_some()
            || self.state.execution.is_some()
            || self.suspending_wait.is_some()
            || !self.auxiliary_model_calls.is_empty()
            || self.parked_tool_batch.is_some()
            || !self.pending.is_empty()
            || !self.executing_authorities.is_empty()
            || !self.nested_plans.is_empty()
            || !self.background.is_empty()
            || self.state.tasks.values().any(|task| {
                task.status == task::TaskStatus::Running
                    && self.executions.token(&task.id).is_some()
            })
    }

    fn ensure_idle_with_queue(&self, queued: QueuedInput) -> Result<(), ThreadError> {
        if self.has_live_execution_resources() {
            return Err(ThreadError::InputRequiresIdle);
        }
        // A newly loaded current has pending logical work but owns no executing resources. The
        // host can bind its fresh services while user-authorized resume remains separately gated.
        if self.current_saved_lifecycle.is_some() && !self.interrupt.is_closing() {
            return Ok(());
        }
        if self
            .state
            .turns
            .iter()
            .any(|turn| turn.state == TurnState::Running)
            || (matches!(queued, QueuedInput::RequireEmpty)
                && self
                    .state
                    .inputs
                    .iter()
                    .any(|input| input.state == input::InputState::Pending))
            || self
                .state
                .tasks
                .values()
                .any(|task| task.status == task::TaskStatus::Running)
        {
            return Err(ThreadError::InputRequiresIdle);
        }
        let pending_interaction = matches!(queued, QueuedInput::RequireEmpty)
            && self
                .state
                .interactions
                .values()
                .any(|record| record.state == interactions::InteractionState::Pending);
        if pending_interaction
            || self
                .state
                .permissions
                .values()
                .any(|record| matches!(record.state, permissions::PermissionState::Pending))
        {
            return Err(ThreadError::PendingInteraction);
        }
        Ok(())
    }

    pub(super) fn stage_reconfiguration(
        &self,
        candidate: &mut ThreadSnapshot,
        update: extensions::ApplicationUpdate,
        context: Option<ReplaceContext>,
        binding: Option<extensions::InstructionRevisionBinding>,
        fact_changes: Vec<RuntimeFact>,
    ) -> Result<(), ThreadError> {
        extensions::stage_extensions(candidate, update.mutations)?;
        if !update.facts.is_empty() {
            facts::stage_fact_changes(candidate, update.facts)?;
        }
        if !fact_changes.is_empty() {
            facts::stage_fact_changes(candidate, fact_changes)?;
        }
        if let Some(mut replacement) = context {
            if let Some(binding) = binding {
                binding.resolve(&mut replacement, candidate)?;
            }
            candidate.context = self.state.context.clone();
            replacement::stage_replacement(candidate, replacement)?;
        }
        Ok(())
    }
}
