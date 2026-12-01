//! Ordered model-plan barriers and their tool-supplied input and output codec.

use super::{TaskAccess, TaskWaitSnapshot, ThreadError};
use crate::{
    context::OpaquePayload,
    tool::{ToolOutput, opaque::ToolError},
};
use serde::{Deserialize, Serialize};
use std::{fmt, time::Duration};
use tokio_util::sync::CancellationToken;

/// The condition the Thread observes without consuming inbox messages or task results.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum BarrierCondition {
    Delay,
    Inbox {
        after_cursor: u64,
        source_id: Option<String>,
    },
    Tasks {
        ids: Vec<String>,
        mode: TaskWaitMode,
    },
}

/// Wake policy for a barrier observing tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskWaitMode {
    AnyOrMessage,
    Any,
    All,
}

/// The condition and its maximum relative wait, fixed at registration.
#[derive(Debug, Clone)]
pub struct BarrierPlan {
    pub condition: BarrierCondition,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarrierSignal {
    Interrupted,
    DelayElapsed,
    Event(u64),
    EventSourceGap,
    TimedOut,
}

#[derive(Debug, Clone)]
pub enum BarrierOutcome {
    Tasks(TaskWaitSnapshot),
    Signal(BarrierSignal),
}

/// Read-only resolution facts for the barrier's own model batch.
pub struct BarrierResolveContext<'a> {
    pub(super) inbox_cursor: u64,
    pub(super) preceding_task: &'a dyn Fn(usize) -> Option<String>,
}

impl BarrierResolveContext<'_> {
    pub fn inbox_cursor(&self) -> u64 {
        self.inbox_cursor
    }

    /// Resolves a zero-based call index only if it precedes this call in the same batch.
    pub fn preceding_task(&self, call_index: usize) -> Option<String> {
        (self.preceding_task)(call_index)
    }
}

/// Translates the tool's wire contract while the Thread owns execution and waiting.
/// Both methods are synchronous and must be free of side effects. The Thread can format
/// interruption at registration for replay after a restart without the original binding.
pub trait PlanBarrierCodec: fmt::Debug + Send + Sync + 'static {
    fn decode_barrier(
        &self,
        arguments: &OpaquePayload,
        ctx: &BarrierResolveContext<'_>,
    ) -> Result<BarrierPlan, ToolError>;

    fn format_outcome(&self, outcome: BarrierOutcome) -> Result<ToolOutput, ToolError>;
}

/// Logical barrier state. Live observation uses a monotonic timer derived from the saved deadline.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreparedBarrier {
    pub(super) call_id: String,
    #[serde(default)]
    pub(super) guarded_tail: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) tool_projection: Option<OpaquePayload>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) base_context_revision: Option<u64>,
    until_ms: i64,
    condition: BarrierCondition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) interrupted_output: Option<ToolOutput>,
}

#[derive(Debug, thiserror::Error)]
#[error("the plan already has an active barrier")]
pub(super) struct BarrierAlreadyActive;

impl PreparedBarrier {
    pub(super) fn has_deadline(&self) -> bool {
        self.until_ms > 0
    }

    pub(super) fn register(
        call_id: String,
        codec: &dyn PlanBarrierCodec,
        arguments: &OpaquePayload,
        guarded_tail: bool,
        ctx: &BarrierResolveContext<'_>,
    ) -> Result<Self, ToolError> {
        crate::error_record::catch_sync_boundary("plan barrier preparation", || {
            let plan = codec.decode_barrier(arguments, ctx)?;
            let duration_ms = i64::try_from(plan.duration_ms)
                .map_err(|_| ToolError::new(ThreadError::InvalidWaitTimeout))?;
            let until_ms = super::current::wall_clock_ms()
                .map_err(ToolError::new)?
                .checked_add(duration_ms)
                .ok_or_else(|| ToolError::new(ThreadError::InvalidWaitTimeout))?;
            let interrupted_output =
                codec.format_outcome(BarrierOutcome::Signal(BarrierSignal::Interrupted))?;
            Ok(Self {
                call_id,
                guarded_tail,
                tool_projection: None,
                base_context_revision: None,
                until_ms,
                condition: plan.condition,
                interrupted_output: Some(interrupted_output),
            })
        })
        .map_err(ToolError::new)?
    }

    fn deadline(&self, now_ms: i64) -> Result<tokio::time::Instant, ToolError> {
        let remaining_ms = self.until_ms.saturating_sub(now_ms).max(0).unsigned_abs();
        tokio::time::Instant::now()
            .checked_add(Duration::from_millis(remaining_ms))
            .ok_or_else(|| ToolError::new(ThreadError::InvalidWaitTimeout))
    }

    pub(crate) async fn observe(
        &self,
        access: &TaskAccess,
        cancellation: CancellationToken,
    ) -> Result<BarrierOutcome, ToolError> {
        let deadline = self.deadline(super::current::wall_clock_ms().map_err(ToolError::new)?)?;
        match &self.condition {
            BarrierCondition::Delay => access
                .wait_for_barrier_signal(None, deadline, cancellation)
                .await
                .map(BarrierOutcome::Signal),
            BarrierCondition::Inbox {
                after_cursor,
                source_id,
            } => access
                .wait_for_barrier_signal(
                    Some((*after_cursor, source_id.as_deref())),
                    deadline,
                    cancellation,
                )
                .await
                .map(BarrierOutcome::Signal),
            BarrierCondition::Tasks { ids, mode } => access
                .wait_for_task_deadline(ids, *mode, deadline, cancellation)
                .await
                .map(BarrierOutcome::Tasks),
        }
        .map_err(ToolError::new)
    }
}

#[cfg(test)]
mod tests;
