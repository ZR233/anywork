use crate::plan_tool::state::AgentSessionPlanOptions;
use crate::plan_tool::*;
use any_agent::{
    context::{ContextContent, OpaquePayload},
    model::{
        DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
        ModelTurnAction, PreparedModelCall,
    },
    thread::{
        AgentHost, ModelStepLimit, TurnInput, TurnState, extensions::ExtensionMutation,
        interactions::InteractionState, task::TaskStatus,
    },
};
use anyhow::Context;
use serde_json::json;
use std::{sync::Arc, time::Duration};

const TURN: &str = "planning-turn";
const PROGRESS: &str = "调查完成，接下来提交计划。";
const DOCUMENT: &str = "# 修复计划\n\n确认根因、实施修复并验证。";

struct PlanningModel {
    requests: usize,
}

impl ModelSession for PlanningModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.requests += 1;
        let step = self.requests;
        assert!(step <= 2, "plan submission must suspend for confirmation");
        let (call_id, tool_id, arguments) = if step == 1 {
            // A Native Turn needs work that can wake the next Step alongside the progress text.
            (
                "discover-plan",
                "discover_tools",
                json!({"ids":[TOOL_PLAN_TRANSITION]}),
            )
        } else {
            assert!(request.context.records.iter().any(|record| {
                record.content.contains(&ContextContent::Text {
                    text: Arc::from(PROGRESS),
                })
            }));
            (
                "transition-plan",
                "run_code",
                json!(format!(
                    "--! wake_ms=-1\nreturn tools.plan_transition{{targetState='awaitingConfirmation', expectedRevision=0, content={}}}",
                    pl_provider_fixture::lua_string(DOCUMENT)
                )),
            )
        };
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: ModelTurnAction::Continue,
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: if step == 1 {
                    vec![ContextContent::Text {
                        text: Arc::from(PROGRESS),
                    }]
                } else {
                    Vec::new()
                },
                tool_calls: vec![ModelToolCall {
                    call_id: call_id.into(),
                    tool_id: tool_id.into(),
                    arguments: if let Some(source) = arguments.as_str() {
                        OpaquePayload::text(source.to_owned())
                    } else {
                        OpaquePayload::new("application/json", 1, arguments.to_string()).unwrap()
                    },
                    presentation_contract: None,
                    rejection: None,
                }],
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn planning_progress_continues_to_real_plan_confirmation() -> anyhow::Result<()> {
    let thread = AgentHost::start(
        "planning-thread".into(),
        DynModelSession::new(PlanningModel { requests: 0 }),
    )?;
    let mut tools =
        plan_registrations(AgentSessionPlanOptions::default().with_confirmation_interaction(true))?;
    tools.extend([
        pl_tool::lua::LuaTool::new().registration()?,
        crate::agent_host::tools::discovery()?,
        pl_tool::task_control::register()?,
    ]);
    thread.register_tools(tools).await?;
    thread
        .mutate_extensions(vec![ExtensionMutation::Put {
            id: PLAN_EXTENSION.into(),
            expected_revision: None,
            payload: encode_plan_state(&Default::default())?,
        }])
        .await?;
    let mut updates = thread.subscribe();
    let snapshot = tokio::time::timeout(Duration::from_secs(5), async {
        let run = thread.run_turn(TurnInput {
            turn_id: TURN.into(),
            attempt_prefix: "planning-attempt".into(),
            content: vec![ContextContent::Text {
                text: Arc::from("修复并提 PR"),
            }],
            max_model_steps: ModelStepLimit::Limited(3.try_into().unwrap()),
            cancellation: Default::default(),
        });
        tokio::pin!(run);
        loop {
            tokio::select! {
                biased;
                result = &mut run => anyhow::bail!("Turn ended before Plan confirmation: {result:?}"),
                update = updates.next() => {
                    let snapshot = update.context("owner closed before Plan confirmation")?;
                    if !snapshot.interactions.is_empty() {
                        return Ok(snapshot);
                    }
                }
            }
        }
    })
    .await
    .context("waiting for Plan confirmation");
    let closed = thread.close().await;
    let snapshot = snapshot??;
    closed?;
    assert_eq!(
        snapshot
            .attempt_ids
            .values()
            .filter(|id| *id == TURN)
            .count(),
        2
    );
    assert_eq!(snapshot.turns[0].turn_id, TURN);
    assert_eq!(snapshot.turns[0].state, TurnState::Running);
    let program = &snapshot.tasks["task:transition-plan"];
    assert_eq!(program.status, TaskStatus::Running);
    assert_eq!(program.turn_id, TURN);
    let plan = decode_plan_state(&snapshot.extensions[PLAN_EXTENSION].payload)?;
    assert_eq!(plan.plan.state, PlanState::AwaitingConfirmation);
    assert_eq!(snapshot.interactions.len(), 1);
    let pending = &snapshot.interactions[plan.pending_interaction_id.as_ref().unwrap()];
    assert_eq!(pending.state, InteractionState::Pending);
    assert_eq!(pending.request.turn_id, TURN);
    let document = plan.plan.document.context("pending Plan document")?;
    assert_eq!(document.content, DOCUMENT);
    let identity = crate::thread_assembler::plan_confirmation_document_identity(pending)?;
    assert_eq!(
        identity.content_hash,
        any_agent::context::content_hash(DOCUMENT.as_bytes())
    );
    Ok(())
}
