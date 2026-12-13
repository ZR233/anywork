//! Task identity and lifecycle facts, independent of tool business payloads.
use super::*;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// A scheduler state; failure details and complete output remain on the linked delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum TaskStatus {
    Queued,
    Running,
    Cancelling,
    Succeeded,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
}

impl TaskStatus {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Queued | Self::Running | Self::Cancelling)
    }

    pub(crate) fn from_outcome(outcome: &ToolOutcome) -> Self {
        match outcome {
            ToolOutcome::Succeeded => Self::Succeeded,
            ToolOutcome::Failed(_) => Self::Failed,
            ToolOutcome::Cancelled => Self::Cancelled,
            ToolOutcome::TimedOut => Self::TimedOut,
            ToolOutcome::Interrupted => Self::Interrupted,
        }
    }
}

pub use crate::tool::task::TaskCancellationReceipt;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskKind {
    Program,
    Process,
    #[default]
    Tool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", content = "id")]
pub enum LifetimeOwner {
    #[default]
    Thread,
    Program(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskReceipt {
    pub id: String,
    pub status: TaskStatus,
}

impl From<&TaskRecord> for TaskReceipt {
    fn from(task: &TaskRecord) -> Self {
        Self {
            id: task.id.clone(),
            status: task.status,
        }
    }
}

/// Identifies the exact context version containing the accepted task receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskAcknowledgement {
    pub record_id: String,
    pub context_revision: u64,
}

/// An immutable task revision, linked to the original call and its eventual delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRecord {
    pub id: String,
    #[serde(default)]
    pub kind: TaskKind,
    #[serde(default)]
    pub lifetime_owner: LifetimeOwner,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_program_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_interval: Option<Duration>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<u64>,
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
    /// Live External owner incarnation that admitted this task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_epoch: Option<super::current::RuntimeEpoch>,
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

impl TaskRecord {
    pub fn elapsed_ms(&self) -> u64 {
        self.started_at_ms.map_or(0, |started| {
            self.finished_at_ms
                .unwrap_or_else(now_ms)
                .saturating_sub(started)
        })
    }
}

pub(super) fn now_ms() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

#[derive(Clone, Default)]
pub(super) struct TaskAdmission {
    pub(super) kind: TaskKind,
    pub(super) lifetime_owner: LifetimeOwner,
    pub(super) origin_program_id: Option<String>,
    pub(super) process_domain: Option<String>,
    pub(super) wake: crate::control::ProgramWake,
    pub(super) timeout: Option<Duration>,
}

impl Owner {
    pub(super) fn start_task(
        &mut self,
        call: &PendingCall,
        admission: &TaskAdmission,
    ) -> Result<(), ThreadError> {
        let started_order = self
            .current_task_start_ordinal
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        let record = TaskRecord {
            id: format!("task:{}", call.call.call_id),
            kind: admission.kind,
            lifetime_owner: admission.lifetime_owner.clone(),
            origin_program_id: admission.origin_program_id.clone(),
            process_domain: admission.process_domain.clone(),
            wake_interval: admission.wake.interval(),
            started_at_ms: Some(now_ms()),
            finished_at_ms: None,
            parent_call_id: call.parent_call_id.clone(),
            invocation: Some(call.call.clone()),
            call_id: call.call.call_id.clone(),
            tool_id: call.call.tool_id.clone(),
            turn_id: call.turn_id.clone(),
            revision: 1,
            status: TaskStatus::Running,
            cancel_requested: false,
            acknowledgement: None,
            external_epoch: self.driver_mode.is_external().then_some(self.runtime_epoch),
            started_sequence: Some(started_order),
        };
        if self.state.tasks.contains_key(&record.id) {
            return Err(ThreadError::InvalidIdentity);
        }
        self.current_task_start_ordinal = started_order;
        let id = record.id.clone();
        if let Some(clock) = admission
            .origin_program_id
            .as_ref()
            .and_then(|id| self.program_clocks.get_mut(id))
        {
            clock.activity();
        }
        record_change(&mut self.state, record);
        if admission.kind == TaskKind::Program && !self.driver_mode.is_external() {
            self.acknowledge_task(&call.call.call_id)?;
        }
        // The task's own "running" row is part of what the call's reliable output ceiling funds, so
        // it names that reservation instead of needing headroom next to it.
        self.claim_output(id);
        self.publish_primary()?;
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
        if record.status.is_terminal() {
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
        record.status = TaskStatus::Cancelling;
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
        if record.status.is_terminal() {
            return Err(ThreadError::InvalidIdentity);
        }
        if let Some(clock) = record
            .origin_program_id
            .as_ref()
            .and_then(|id| self.program_clocks.get_mut(id))
        {
            clock.activity();
        }
        record.status = TaskStatus::from_outcome(outcome);
        record.finished_at_ms = Some(now_ms());
        record.cancel_requested |=
            matches!(record.status, TaskStatus::Cancelled | TaskStatus::TimedOut);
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
