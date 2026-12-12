//! Thread Mode 状态图的轻量持久状态生命周期。

pub const MAX_WORKFLOW_HISTORY: usize = 64;

pub const MAX_ARCHIVED_WORKFLOW_RUNS: usize = 16;

pub const MAX_WORKFLOW_OPERATION_RECEIPTS: usize = 32;

use crate::PureError;
use crate::thread_mode_id::ThreadModeId;
use crate::workflow_tool::{
    WorkflowOperationReceipt, WorkflowRun, WorkflowRunArchive, WorkflowRunLifecycle,
    WorkflowSessionState, WorkflowStateKind,
};

/// The revision identifies one snapshot across transitions, restarts and mode changes.
/// Never reuse a revision, including at the integer limit.
pub(super) fn next_revision(state: &WorkflowSessionState) -> Result<u64, PureError> {
    state
        .revision
        .checked_add(1)
        .ok_or_else(|| PureError::ConfigError("workflow revision exhausted".into()))
}

/// Archives an incompatible run when an idle root Thread changes Mode.
///
/// This operation deliberately does not create the new Mode's initial run. The next root Turn
/// creates it immediately before the first provider request.
pub fn archive_workflow_for_mode_change(
    existing: Option<WorkflowSessionState>,
    next_mode_id: &ThreadModeId,
    now: i64,
) -> Result<Option<WorkflowSessionState>, PureError> {
    let Some(mut state) = existing else {
        return Ok(None);
    };
    let mode_changed = state
        .current_run
        .as_ref()
        .is_some_and(|run| &run.mode_id != next_mode_id);
    if mode_changed {
        let run = state
            .current_run
            .take()
            .expect("mode change was derived from a current run");
        archive_run(
            &mut state,
            run,
            "modeChanged",
            "Thread Mode changed while idle",
            now,
        )?;
        state.revision = next_revision(&state)?;
    }
    validate_session_state_size(&state)?;
    Ok(Some(state))
}

/// Archives a completed or replaced run, maintaining the bounded archive digest.
///
/// # Errors
/// Returns serialization errors while updating archived history.
pub fn archive_run(
    state: &mut WorkflowSessionState,
    run: WorkflowRun,
    outcome: &str,
    summary: &str,
    now: i64,
) -> Result<(), PureError> {
    state.archived_runs.push(WorkflowRunArchive {
        lineage_id: run.lineage_id,
        run_id: run.run_id,
        mode_id: run.mode_id,
        graph_revision: run.graph_revision,
        graph_hash: run.graph_hash,
        final_state_id: run.current_state_id,
        outcome: outcome.to_string(),
        summary: summary.to_string(),
        archived_at: now,
    });
    let excess = state
        .archived_runs
        .len()
        .saturating_sub(MAX_ARCHIVED_WORKFLOW_RUNS);
    for archived in state.archived_runs.drain(..excess) {
        append_archive_digest(
            &mut state.archived_run_digest,
            &mut state.archived_run_count,
            &archived,
        )?;
    }
    Ok(())
}

/// Moves excess transition records into the archive digest.
///
/// # Errors
/// Returns serialization errors while updating archived history.
pub fn trim_history(run: &mut WorkflowRun) -> Result<(), PureError> {
    let drain = run.history_tail.len().saturating_sub(MAX_WORKFLOW_HISTORY);
    for record in run.history_tail.drain(..drain) {
        append_archive_digest(
            &mut run.archived_transition_digest,
            &mut run.archived_transition_count,
            &record,
        )?;
    }
    Ok(())
}

fn append_archive_digest(
    digest: &mut String,
    count: &mut u64,
    record: &impl serde::Serialize,
) -> serde_json::Result<()> {
    let encoded = serde_json::to_vec(record)?;
    *digest = crate::canonical_content_hash(&[digest.as_bytes(), &encoded].concat());
    *count = count.saturating_add(1);
    Ok(())
}

/// Records the accepted operation revision and bounds the idempotency receipt history.
pub fn commit_operation_receipt(
    state: &mut WorkflowSessionState,
    operation_id: String,
    argument_hash: String,
    revision: u64,
) {
    state.revision = revision;
    state.operation_receipts.push(WorkflowOperationReceipt {
        operation_id,
        argument_hash,
        operation_revision: revision,
    });
    let drain = state
        .operation_receipts
        .len()
        .saturating_sub(MAX_WORKFLOW_OPERATION_RECEIPTS);
    state.operation_receipts.drain(..drain);
}

/// Finds an existing receipt by its stable operation identity.
pub fn operation_receipt<'a>(
    state: &'a WorkflowSessionState,
    operation_id: &str,
) -> Option<&'a WorkflowOperationReceipt> {
    state
        .operation_receipts
        .iter()
        .find(|receipt| receipt.operation_id == operation_id)
}

/// Projects a graph state kind into the corresponding run lifecycle.
pub fn lifecycle_for_state(kind: WorkflowStateKind) -> WorkflowRunLifecycle {
    match kind {
        WorkflowStateKind::Atomic => WorkflowRunLifecycle::Active,
        WorkflowStateKind::Final => WorkflowRunLifecycle::Terminal,
    }
}

pub use pl_studio_session::workflow_projection::validate_session_state_size;
