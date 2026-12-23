//! Dispatch one call at a time. An inline receipt advances its own cursor;
//! background programs already have a receipt when they enter the task set.
use super::*;
use crate::tool::opaque::ExecutionMode;

#[derive(Default)]
pub(super) struct DispatchSummary {
    pub(super) immediate_wake: bool,
    pub(super) end_turn: bool,
}

pub(in crate::thread) struct ToolBatch {
    output: Box<ModelStepOutput>,
    receipt_operation: String,
    next_index: usize,
    summary: DispatchSummary,
}

impl ToolBatch {
    pub(super) fn new(output: Box<ModelStepOutput>) -> Self {
        Self {
            receipt_operation: format!("batch-receipts:{}", output.attempt_id),
            output,
            next_index: 0,
            summary: DispatchSummary::default(),
        }
    }
}

impl Owner {
    pub(super) fn execute_tools(
        &mut self,
        mut batch: ToolBatch,
    ) -> Result<RunAdvance, ThreadError> {
        let Some(call) = batch.output.tool_calls.get(batch.next_index) else {
            self.complete_step(batch.output, batch.summary);
            return Ok(RunAdvance::Continue);
        };
        self.check_turn_terminal()?;
        if !self.storage_admission_ready() {
            self.set_phase(RunPhase::ExecuteTools(batch));
            return Ok(RunAdvance::Wait);
        }
        let run = self.active.as_ref().expect("dispatch owns a run");
        let turn_id = run.input.turn_id.clone();
        let cancellation = run.turn_cancel.clone();
        self.enter_running_execution(&turn_id);
        match self.start_dispatch_call(call, cancellation) {
            Ok((ExecutionMode::Inline, execution)) => {
                self.primary = Some(PrimaryWork::new(false, async move {
                    PrimaryCompletion::InlineTool(batch, execution.await)
                }));
                return Ok(RunAdvance::Wait);
            }
            Ok((_, execution)) => self.background.push(execution),
            Err(error) => {
                self.reject_control_call(call, &turn_id, error, &batch.receipt_operation)?;
                batch.summary.immediate_wake = true;
            }
        }
        batch.next_index += 1;
        let should_yield = batch.next_index.is_multiple_of(8);
        self.set_phase(RunPhase::ExecuteTools(batch));
        Ok(if should_yield {
            RunAdvance::Yield
        } else {
            RunAdvance::Continue
        })
    }

    pub(super) fn complete_inline_tool(
        &mut self,
        mut batch: ToolBatch,
        done: tool_execution::ToolExecutionCompletion,
    ) {
        match self.commit_inline_receipt(done) {
            Ok(outcome) => {
                batch.summary.immediate_wake |= outcome.wake == WakePolicy::Wake;
                batch.summary.end_turn |= outcome.end_turn;
                batch.next_index += 1;
                self.set_phase(RunPhase::ExecuteTools(batch));
            }
            Err(error) => self.begin_run_settlement(Err(error)),
        }
    }

    fn start_dispatch_call(
        &mut self,
        call: &crate::model::ModelToolCall,
        cancellation: CancellationToken,
    ) -> Result<(ExecutionMode, tool_execution::ToolExecutionFuture), crate::tool::opaque::ToolError>
    {
        use crate::model::ModelToolCallRejection;
        use crate::tool::opaque::ToolError;
        match &call.rejection {
            Some(ModelToolCallRejection::UnknownTool { .. }) => {
                return Err(ToolError::new(ThreadError::ToolPermissionRevoked));
            }
            Some(rejection) => {
                return Err(ToolError::new(ThreadError::ModelOutput(
                    ModelOutputViolation::ToolCallRejected {
                        call_id: call.call_id.clone(),
                        rejection: rejection.clone(),
                    },
                )));
            }
            None => (),
        }
        self.begin_tool_execution(call.call_id.clone(), cancellation)
            .map_err(ToolError::new)
    }
}
