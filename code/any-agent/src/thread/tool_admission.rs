//! Local in-memory output ceiling registration for tool invocations.
use super::{
    Owner, ThreadError, ThreadLifecycle, cold::MAX_OPERATION_OUTPUT_BYTES, owner::PendingCall,
    tool_execution::tool_output_operation,
};
use crate::model::OutputBudget;
use std::sync::Arc;

impl Owner {
    pub(super) fn stage_top_level_call(
        &mut self,
        plan: &crate::tool::opaque::ToolPlan,
        call: crate::model::ModelToolCall,
        turn_id: String,
        context: crate::context::ContextSnapshot,
        model_projection: Option<crate::context::OpaquePayload>,
    ) -> Result<(), ThreadError> {
        let executor = plan.get(&call.tool_id).ok_or(ThreadError::MissingCall)?;
        self.pending.insert(
            call.call_id.clone(),
            PendingCall {
                context,
                model_projection,
                turn_id,
                call,
                executor: executor.clone(),
                parent_call_id: None,
                nested_plan: executor.may_call_nested().then(|| Arc::new(plan.clone())),
                discovery_plan: executor.may_discover().then(|| plan.discovery()).flatten(),
            },
        );
        Ok(())
    }

    pub(super) fn register_tool_output(&mut self, id: &str) -> Result<(), ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open {
            return Err(ThreadError::Closed);
        }
        if !self.pending.contains_key(id) {
            return Err(ThreadError::MissingCall);
        }
        let operation = tool_output_operation(id);
        let output = OutputBudget::new(&operation, MAX_OPERATION_OUTPUT_BYTES);
        self.operation_budgets.insert(operation, Arc::new(output));
        Ok(())
    }

    pub(super) fn release_tool_admission(&mut self, id: &str) {
        self.finish_operation_output(&tool_output_operation(id));
    }
}
