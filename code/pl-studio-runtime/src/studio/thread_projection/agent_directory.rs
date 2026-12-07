//! Native member activity derived from the original Thread snapshot.
use crate::AgentState;
use any_agent::thread::{ThreadLifecycle, ThreadSnapshot, TurnState};
use anyhow::Result;

/// Whether this member has an unconsumed Resume token (stopped or interrupted, waiting for the
/// main agent).
///
/// One predicate serves the hot directory row and the cold reconciliation, so the two can never
/// drift apart.
pub(in crate::studio) fn awaiting_scheduling(snapshot: &ThreadSnapshot) -> Result<bool> {
    Ok(snapshot.continuation.is_some()
        && snapshot.lifecycle == ThreadLifecycle::Open
        && !crate::studio::agent_close::is_explicitly_closed(snapshot)?)
}

pub(in crate::studio) fn native_activity(
    snapshot: &ThreadSnapshot,
) -> Result<crate::StudioAgentActivity> {
    let execution = project_execution(snapshot);
    let can_stop = execution.is_some()
        && snapshot.lifecycle == ThreadLifecycle::Open
        && !crate::studio::agent_close::is_explicitly_closed(snapshot)?;
    Ok(crate::StudioAgentActivity::Native {
        state: agent_state(snapshot)?,
        execution,
        can_stop,
        awaiting_scheduling: awaiting_scheduling(snapshot)?,
    })
}

/// The current execution of this Thread, in the product's typed vocabulary.
///
/// Preparation, storage and admission phases are part of the identity, so a member that has not
/// created a Turn yet still publishes what a stop would target.
pub(super) fn project_execution(snapshot: &ThreadSnapshot) -> Option<crate::AgentExecution> {
    snapshot.execution.as_ref().map(|execution| {
        crate::AgentExecution::new(
            execution.id.clone(),
            match execution.phase {
                any_agent::thread::ExecutionPhase::Preparing => {
                    crate::AgentExecutionPhase::Preparing
                }
                any_agent::thread::ExecutionPhase::AwaitingStorage => {
                    crate::AgentExecutionPhase::AwaitingStorage
                }
                any_agent::thread::ExecutionPhase::AwaitingAdmission => {
                    crate::AgentExecutionPhase::AwaitingAdmission
                }
                // Directory execution remains stoppable while the same Turn
                // parks at WAIT; the detailed activity carries Waiting.
                any_agent::thread::ExecutionPhase::Running
                | any_agent::thread::ExecutionPhase::Waiting => crate::AgentExecutionPhase::Running,
                any_agent::thread::ExecutionPhase::Stopping => crate::AgentExecutionPhase::Stopping,
            },
            execution.turn_id.clone(),
        )
        .with_followup_pending(snapshot.execution_followup_pending)
    })
}

fn agent_state(snapshot: &ThreadSnapshot) -> Result<AgentState> {
    if crate::studio::agent_close::is_explicitly_closed(snapshot)?
        && snapshot.lifecycle == ThreadLifecycle::Open
    {
        return Ok(AgentState::Closing(crate::ClosingAgentState::new()));
    }
    match snapshot.lifecycle {
        ThreadLifecycle::Closed => {
            return Ok(AgentState::Closed(crate::ClosedAgentState::new()));
        }
        ThreadLifecycle::Closing => {
            return Ok(AgentState::Closing(crate::ClosingAgentState::new()));
        }
        ThreadLifecycle::Open => {}
    }
    if let Some(interaction) = snapshot.interactions.values().find(|interaction| {
        interaction.state == any_agent::thread::interactions::InteractionState::Pending
    }) {
        return Ok(AgentState::WaitingInteraction(
            crate::WaitingInteractionAgentState::new(
                crate::TurnId::new(interaction.request.turn_id.clone())?,
                interaction.request.id.clone(),
            ),
        ));
    }
    if let Some(permission) = snapshot.permissions.values().find(|permission| {
        permission.state == any_agent::thread::permissions::PermissionState::Pending
    }) {
        return Ok(AgentState::WaitingInteraction(
            crate::WaitingInteractionAgentState::new(
                crate::TurnId::new(permission.turn_id.clone())?,
                permission.id.clone(),
            ),
        ));
    }
    if let Some(turn) = snapshot
        .turns
        .iter()
        .rev()
        .find(|turn| turn.state == TurnState::Running)
    {
        return Ok(AgentState::Running(crate::RunningAgentState::new(
            crate::TurnId::new(turn.turn_id.clone())?,
        )));
    }
    // Accepted inputs have no Turn identity until execution starts; do not fabricate a queued Turn.
    Ok(AgentState::idle())
}
