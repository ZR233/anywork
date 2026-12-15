//! 当前 Mode 和轻量 run 的模型上下文投影。

use crate::workflow_tool::{WorkflowRunLifecycle, WorkflowSessionState};
use crate::{ContextSectionId, ModelContextSectionSnapshot};
use serde::Serialize;

use super::WorkflowBinding;
use any_agent::context::content_hash as canonical_content_hash;

/// Stable identity of the workflow projection delivered to models.
const WORKFLOW_CONTEXT_SECTION_ID: &str = "pl.workflow";

pub(crate) fn workflow_model_context_section(
    state: &WorkflowSessionState,
    binding: Option<WorkflowBinding>,
) -> serde_json::Result<Option<ModelContextSectionSnapshot>> {
    let (Some(run), Some(binding)) = (state.current_run.as_ref(), binding) else {
        return Ok(None);
    };
    let graph = &binding.graph;
    if run.mode_id != binding.mode_id || run.graph_hash != graph.graph_hash() {
        return Ok(None);
    }
    let Some(current) = graph.state(&run.current_state_id) else {
        return Ok(None);
    };
    let outgoing = graph
        .outgoing(&run.current_state_id)
        .into_iter()
        .map(|transition| WorkflowTransitionProjection {
            target_state_id: &transition.target_state_id,
            guard: &transition.guard,
        })
        .collect();
    let projection = WorkflowContextProjection {
        run_id: &run.run_id,
        revision: state.revision,
        mode_id: run.mode_id.as_str(),
        graph_revision: run.graph_revision,
        graph_hash: &run.graph_hash,
        lifecycle: run.lifecycle,
        current_state: current,
        allowed_transitions: outgoing,
        latest_completion_summary: run
            .history_tail
            .last()
            .map(|record| record.summary.as_str()),
        constraint: match run.lifecycle {
            WorkflowRunLifecycle::Active => {
                "When criteria hold, use run_code alone: return tools.workflow_transition{revision=REV, targetStateId='TARGET', completion={reason='...', summary='...'}}. Substitute this revision and an allowed target."
            }
            WorkflowRunLifecycle::Terminal => {
                "The workflow is terminal. For a new attempt call workflow_restart with this revision and reason."
            }
        },
    };
    let content = serde_json::to_string(&projection)?;
    Ok(Some(ModelContextSectionSnapshot {
        id: ContextSectionId::new(WORKFLOW_CONTEXT_SECTION_ID)
            .expect("built-in workflow context id must be valid"),
        title: "Thread Mode Workflow".to_string(),
        content_hash: canonical_content_hash(content.as_bytes()),
        content,
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkflowContextProjection<'a> {
    run_id: &'a str,
    revision: u64,
    mode_id: &'a str,
    graph_revision: u64,
    graph_hash: &'a str,
    lifecycle: WorkflowRunLifecycle,
    current_state: &'a crate::workflow_tool::WorkflowState,
    allowed_transitions: Vec<WorkflowTransitionProjection<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    latest_completion_summary: Option<&'a str>,
    constraint: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkflowTransitionProjection<'a> {
    target_state_id: &'a str,
    guard: &'a str,
}
