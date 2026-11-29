//! Task identity and lifecycle facts, independent of tool business payloads.
use super::*;

/// A scheduler state; failure details and complete output remain on the linked delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskStatus {
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
}

impl TaskStatus {
    pub(crate) fn from_outcome(outcome: &ToolOutcome) -> Self {
        match outcome {
            ToolOutcome::Succeeded => Self::Succeeded,
            ToolOutcome::Failed(_) => Self::Failed,
            ToolOutcome::Cancelled => Self::Cancelled,
            ToolOutcome::Interrupted => Self::Interrupted,
        }
    }
}

/// Task metadata in the model-visible status view, without the complete task's internal links.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskStatusView {
    pub task_id: String,
    pub tool_id: String,
    #[schemars(with = "String")]
    pub status: TaskStatus,
    pub cancel_requested: bool,
}

impl From<&TaskRecord> for TaskStatusView {
    fn from(task: &TaskRecord) -> Self {
        Self {
            task_id: task.id.clone(),
            tool_id: task.tool_id.clone(),
            status: task.status,
            cancel_requested: task.cancel_requested,
        }
    }
}

pub use crate::tool::task::TaskCancellationReceipt;

/// Identifies the exact context version containing the accepted task receipt.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskAcknowledgement {
    pub record_id: String,
    pub context_revision: u64,
}

/// An immutable task revision, linked to the original call and its eventual delivery.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecord {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invocation: Option<crate::model::ModelToolCall>,
    pub call_id: String,
    pub tool_id: String,
    pub turn_id: String,
    pub revision: u64,
    pub status: TaskStatus,
    #[serde(default)]
    pub cancel_requested: bool,
    #[serde(default)]
    pub acknowledgement: Option<TaskAcknowledgement>,
    /// Owner-assigned start order of this task.
    ///
    /// The commit sequence of the task's own start fact, so concurrently dispatched calls carry a
    /// strictly increasing order that no runtime has to guess from call ids, wall-clock seconds or
    /// the newest output. It is the stable fact a live projection names "the most recently started
    /// call" with. Records written before this field existed decode without it and fall back to the
    /// call ordering of their Turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_sequence: Option<u64>,
}

impl Owner {
    pub(super) fn start_task(&mut self, call: &PendingCall) -> Result<(), ThreadError> {
        if call.restored_wait.is_some() {
            let task_id = format!("task:{}", call.call.call_id);
            return if self.state.tasks.get(&task_id).is_some_and(|task| {
                task.status == TaskStatus::Running
                    && task.turn_id == call.turn_id
                    && task.invocation.as_ref() == Some(&call.call)
            }) {
                Ok(())
            } else {
                Err(ThreadError::InvalidIdentity)
            };
        }
        let started_order = self
            .current_task_start_ordinal
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        let record = TaskRecord {
            id: format!("task:{}", call.call.call_id),
            parent_call_id: call.parent_call_id.clone(),
            invocation: Some(call.call.clone()),
            call_id: call.call.call_id.clone(),
            tool_id: call.call.tool_id.clone(),
            turn_id: call.turn_id.clone(),
            revision: 1,
            status: TaskStatus::Running,
            cancel_requested: false,
            acknowledgement: None,
            started_sequence: Some(started_order),
        };
        if self.state.tasks.contains_key(&record.id) {
            return Err(ThreadError::InvalidIdentity);
        }
        self.current_task_start_ordinal = started_order;
        let id = record.id.clone();
        record_change(&mut self.state, record);
        // The task's own "running" row is part of what the call's reliable output ceiling funds, so
        // it names that reservation instead of needing headroom next to it.
        self.claim_output(id);
        self.publish()?;
        Ok(())
    }

    pub(super) fn cancel_task(&mut self, id: &str) -> Result<TaskCancellationReceipt, ThreadError> {
        let Some(mut record) = self.state.tasks.get(id).cloned() else {
            // A finished task left the resident set; its cancellation receipt is answered from the
            // bounded terminal fact instead of reviving the task or reporting it as unknown.
            return if self
                .state
                .terminal_tasks
                .iter()
                .any(|record| record.id == id)
            {
                Ok(TaskCancellationReceipt::AlreadyFinished)
            } else {
                Err(ThreadError::TaskNotFound { task_id: id.into() })
            };
        };
        if record.status != TaskStatus::Running {
            return Ok(TaskCancellationReceipt::AlreadyFinished);
        }
        if record.cancel_requested {
            return Ok(TaskCancellationReceipt::AlreadyRequested);
        }
        let token = self
            .executions
            .token(id)
            .ok_or(ThreadError::InvalidIdentity)?;
        record.revision = record
            .revision
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        record.cancel_requested = true;
        let operation = record.id.clone();
        record_change(&mut self.state, record);
        // The cancellation row belongs to the same in-flight call: its ceiling funds this fact too.
        self.claim_output(operation);
        self.publish()?;
        token.cancel();
        Ok(TaskCancellationReceipt::Requested)
    }

    pub(super) fn finish_task(
        &mut self,
        call_id: &str,
        outcome: &ToolOutcome,
    ) -> Result<(), ThreadError> {
        let mut record = self
            .state
            .tasks
            .get(&format!("task:{call_id}"))
            .cloned()
            .ok_or(ThreadError::InvalidIdentity)?;
        if record.status != TaskStatus::Running {
            return Err(ThreadError::InvalidIdentity);
        }
        record.status = TaskStatus::from_outcome(outcome);
        record.cancel_requested |= record.status == TaskStatus::Cancelled;
        record.revision = record
            .revision
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        record_change(&mut self.state, record);
        Ok(())
    }
}

pub(super) fn record_change(state: &mut ThreadSnapshot, record: TaskRecord) {
    state.tasks.insert(record.id.clone(), record.clone());
    let mut changes = state.task_changes.to_vec();
    changes.push(record);
    state.task_changes = changes.into();
}
