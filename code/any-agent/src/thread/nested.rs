//! Nested calls retain ordinary task, authorization, output and persistence ownership.
use super::*;

impl Owner {
    pub(super) fn begin_nested(
        &mut self,
        caller: String,
        authority: crate::tool::opaque::ExecutionAuthority,
        tool_id: String,
        arguments: OpaquePayload,
        cancellation: CancellationToken,
    ) -> Result<String, ThreadError> {
        if !authority.may_call_nested() || !authority.remains_authorized(&self.tools) {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        let parent = self
            .state
            .tasks
            .get(&caller)
            .filter(|task| task.status == task::TaskStatus::Running)
            .ok_or(ThreadError::TaskAccessExpired)?
            .clone();
        let scope = self
            .nested_plans
            .get(&caller)
            .ok_or(ThreadError::TaskAccessExpired)?;
        let executor = scope
            .plan
            .nested_get(&tool_id)
            .ok_or(ThreadError::ToolPermissionRevoked)?
            .clone();
        let context = scope.context.clone();
        let model_projection = scope.model_projection.clone();
        let invocations = scope.invocations.clone();
        if cancellation.is_cancelled() {
            return Err(ThreadError::ToolPermissionRevoked);
        }
        self.nested_sequence = self
            .nested_sequence
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        let id = format!("{}:nested:{}", parent.call_id, self.nested_sequence);
        if !self.storage_admission_ready() {
            return Err(ThreadError::StoragePressure);
        }
        self.pending.insert(
            id.clone(),
            PendingCall {
                restored_wait: None,
                rebound_after_restart: false,
                context,
                model_projection,
                turn_id: parent.turn_id,
                call: crate::model::ModelToolCall {
                    call_id: id.clone(),
                    tool_id,
                    arguments,
                    presentation_contract: executor.declaration().presentation_contract.clone(),
                    rejection: None,
                },
                executor,
                parent_call_id: Some(parent.call_id),
                nested_plan: None,
                discovery_plan: None,
            },
        );
        let execution = (|| {
            self.reserve_tool_output(&id)
                .map_err(super::tool_admission::ToolStartError::into_thread_error)?;
            if !authority.remains_authorized(&self.tools)
                || cancellation.is_cancelled()
                || !self
                    .state
                    .tasks
                    .get(&caller)
                    .is_some_and(|task| task.status == task::TaskStatus::Running)
            {
                self.release_tool_admission(&id);
                return Err(ThreadError::ToolPermissionRevoked);
            }
            self.start_admitted_tool(id.clone(), cancellation, false)
        })();
        match execution {
            Ok(execution) => {
                invocations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(id.clone());
                self.background.push(execution);
                Ok(id)
            }
            Err(error) => {
                self.pending.remove(&id);
                Err(error)
            }
        }
    }
}
