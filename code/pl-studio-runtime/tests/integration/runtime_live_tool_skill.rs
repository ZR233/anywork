use crate::support;

use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, ReplyStage, Step};
use pl_studio_runtime::{
    ChatScope, StopThreadRequest, StudioRuntime, ThreadWorkspaceMode, TurnState,
    history::{HistoryDemand, HistoryEventsQuery},
    timeline::SessionMetaSnapshot,
};
use serde_json::Value;
use support::{Environment, held_reply, program_reply, prompt_step, reached};

const PROMPT: &str = "read a skill, then hold the next model response";
const CALL: &str = "live-skill-load-call";
const SKILL: &str = "visible-skill";
const SKILL_CONTENT: &str = "# Visible skill\n\nKeep this guidance in context.";

async fn visible_skill(
    runtime: &StudioRuntime,
    thread: &str,
    active_turn: bool,
) -> Result<SessionMetaSnapshot> {
    let feed = runtime.open_conversation_feed(thread, 64).await?;
    let result = async {
        tokio::time::timeout(support::integration_test_deadline()?, async {
            loop {
                let meta = feed.session_meta_snapshot();
                if meta.active_turn.is_some() == active_turn
                    && meta.runtime.as_ref().is_some_and(|runtime| {
                        runtime
                            .active_skills
                            .iter()
                            .any(|(name, source)| name == SKILL && source == "project")
                    })
                {
                    return Ok(meta);
                }
                ensure!(
                    feed.next_event().await.is_some(),
                    "ConversationFeed closed early"
                );
            }
        })
        .await
        .context("skill activation not observed through ConversationFeed")?
    }
    .await;
    feed.close().await;
    result
}

async fn public_tool(
    runtime: &pl_studio_runtime::StudioRuntime,
    thread: &str,
    turn: &str,
) -> Result<(String, Value, Vec<u8>)> {
    let demand = HistoryDemand {
        max_rows: 128,
        max_bytes: 256 * 1024,
    };
    let reader = runtime
        .sessions()
        .open_history_reader(thread, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
        .await?;
    let checked = tokio::time::timeout(support::integration_test_deadline()?, async {
        let mut cut = reader.capture().await?;
        loop {
            let mut cursor = None;
            loop {
                let originals = reader
                    .events_page(
                        HistoryEventsQuery::Originals {
                            scope: ChatScope::conversation(None),
                        },
                        Some(cut.clone()),
                        cursor.clone(),
                        demand,
                    )
                    .await?;
                for event in originals.entries {
                    if event.payload_schema != pl_studio_runtime::history::EVENT_SCHEMA {
                        continue;
                    }
                    let value: Value = serde_json::from_str(&event.payload_json)?;
                    if event.turn_id.as_deref() != Some(turn)
                        || value["type"] != "tool"
                        || value["data"]["invocation"]["name"] != "skill_view"
                    {
                        continue;
                    }
                    ensure!(event.turn_id.as_deref() == Some(turn));
                    let bytes = support::public_event_material(runtime, thread, &value["result"])
                        .await?
                        .context("original tool result")?;
                    return Ok((event.event_id.clone(), value, bytes));
                }
                let Some(next) = originals.next else { break };
                ensure!(
                    cursor.as_ref() != Some(&next),
                    "originals cursor did not advance"
                );
                cursor = Some(next);
            }
            cut = reader.wait_changed(cut).await?;
        }
    })
    .await
    .context("completed nested tool original not observed");
    reader.close().await;
    checked?
}

#[tokio::test]
async fn completed_tool_and_skill_activation_are_public_before_the_turn_is_cancelled() -> Result<()>
{
    let stage = ReplyStage::new();
    let env = Environment::new(
        vec![
            prompt_step(
                PROMPT,
                0,
                program_reply("skill_view", CALL, serde_json::json!({"name": SKILL})),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                CALL,
                "# Visible skill",
                1,
                held_reply(&stage, "held-after-skill"),
            ),
        ],
        vec![],
    )
    .await?;
    let result = async {
        let skill = env.repo.join(".agents/skills").join(SKILL);
        std::fs::create_dir_all(&skill)?;
        let document = format!(
            "---\nname: {SKILL}\ndescription: Isolated activation fixture\n---\n\n{SKILL_CONTENT}\n"
        );
        std::fs::write(skill.join("SKILL.md"), &document)?;
        let started = env.start(ThreadWorkspaceMode::Local, PROMPT).await?;
        let thread_id = &started.thread.id;
        reached(&stage).await?;
        // The provider gate proves request progress, not publication by the
        // independent observation observer. Wait on ConversationFeed itself.
        let current = visible_skill(&env.runtime, thread_id, true).await?;
        let turn = current
            .active_turn
            .as_ref()
            .context("original active Turn")?;
        ensure!(matches!(turn.state, TurnState::Running(_)));
        let turn_id = turn.id.clone();
        let runtime = current.runtime.as_ref().context("runtime projection")?;
        let execution_id = runtime
            .execution
            .as_ref()
            .context("original execution")?
            .id()
            .to_owned();
        let directory = dunce::canonicalize(&skill)?;
        let directory = directory.to_str().context("UTF-8 skill directory")?;
        let expected_output = format!("Skill: {SKILL}\nResource: SKILL.md\nSource: Directory {directory:?} on execution domain \"workspace\". Read support files through this skill view using `filePath` relative to the skill. Run bundled scripts in that domain using paths under this directory.\n\n{document}");
        let delivered = support::receipt(&env.root_provider, CALL)?;
        ensure!(
            delivered["success"] == true
                && delivered["filePath"] == "SKILL.md"
                && delivered["content"] == document,
            "Program did not return the complete skill document: {delivered}"
        );
        let (event_id, payload, output) = public_tool(&env.runtime, thread_id, &turn_id).await?;
        ensure!(payload["data"]["state"]["kind"] == "succeeded");
        ensure!(output == expected_output.as_bytes());

        env.runtime
            .sessions()
            .stop_thread(
                thread_id.clone(),
                StopThreadRequest {
                    operation_id: "stop-held-skill-execution".into(),
                    expected_execution_id: execution_id,
                },
            )
            .await?;
        let terminal = support::completed_prompt(&env.runtime, thread_id, PROMPT).await?;
        ensure!(terminal.id == turn_id && matches!(terminal.state, TurnState::Cancelled(_)));
        stage.release();

        let after = public_tool(&env.runtime, thread_id, &turn_id).await?;
        ensure!(
            after.0 == event_id,
            "cancellation rewrote the tool identity"
        );
        ensure!(
            after.1 == payload,
            "cancellation rewrote the canonical tool"
        );
        ensure!(after.2 == output, "cancellation rewrote the tool result");
        visible_skill(&env.runtime, thread_id, false).await?;
        Ok(())
    }
    .await;
    stage.release();
    env.finish(result).await
}
