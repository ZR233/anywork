use std::{collections::BTreeMap, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use serde_json::json;

use crate::acp_transport_fixture::AcpTransportFixture;
use crate::studio::runtime::acp_business::workflow_plan::AcpWorkflowPlanOwner;
use crate::{AcpEntryChange, AcpSessionActivity, AcpSessionEvent, acp_schema};

#[path = "../../../../../../tests/support/acp_interaction_echo.rs"]
mod acp_interaction_echo;
use acp_interaction_echo::{
    SECRET, check_structured_task_echo, opaque_question_echo, structured_task_echo,
};

fn hold_interaction_lock(
    owner: Arc<AcpWorkflowPlanOwner>,
) -> (
    tokio::sync::oneshot::Receiver<()>,
    std::sync::mpsc::Sender<()>,
    tokio::task::JoinHandle<Result<()>>,
) {
    let (locked_tx, locked_rx) = tokio::sync::oneshot::channel();
    let (unlock_tx, unlock_rx) = std::sync::mpsc::channel();
    let locker = tokio::task::spawn_blocking(move || {
        let mut released = Ok(());
        owner.with_interaction_observation_lock(|| {
            let _ = locked_tx.send(());
            // An async timeout cannot interrupt a poll stuck in Mutex::lock.
            // Release on this independent thread so a regression fails, not hangs.
            released = unlock_rx
                .recv_timeout(Duration::from_secs(10))
                .context("activity observation did not finish while the owner lock was held");
        });
        released
    });
    (locked_rx, unlock_tx, locker)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn activity_read_and_observation_do_not_wait_for_the_interaction_owner() -> Result<()> {
    use crate::SessionId;

    let fixture = AcpTransportFixture::new("prompt-hold").await?;
    let release = fixture.home.path().join("release");
    let runtime = &fixture.runtime;
    let result = async {
        let mut open = fixture.open().await?;
        AcpTransportFixture::ready(&mut open).await?;
        let target = open.target;
        let session = runtime
            .session_commands
            .domain
            .table()
            .get(&SessionId::new(target.session_id.clone())?)
            .context("ACP session owner")?;
        let resources = session
            .resident_acp(&target.thread_id)?
            .context("ACP resources")?;
        let owner = resources.workflow_plan.get().context("workflow owner")?;
        runtime
            .acp()
            .prompt_session(
                target.clone(),
                vec![acp_schema::ContentBlock::Text(
                    acp_schema::TextContent::new("Hold this prompt"),
                )],
            )
            .await?;
        let observer = open.observation.as_mut().context("original observer")?;
        let (locked, unlock, locker) = hold_interaction_lock(owner.clone());
        let busy_read = tokio::time::timeout(Duration::from_secs(3), async {
            locked.await?;
            let activity = resources.read_activity();
            ensure!(
                matches!(activity, AcpSessionActivity::Running { .. }),
                "{activity:?}"
            );
            loop {
                if let AcpSessionEvent::ActivityUpdated { activity: updated } =
                    observer.recv().await.context("ACP observation ended")?
                    && matches!(updated, AcpSessionActivity::Running { .. })
                {
                    ensure!(updated == activity);
                    return Ok::<_, anyhow::Error>(());
                }
            }
        })
        .await;
        let _ = unlock.send(());
        locker.await??;
        busy_read??;

        std::fs::write(&release, "release original prompt")?;
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let AcpSessionEvent::ActivityUpdated {
                    activity: AcpSessionActivity::Completed { .. },
                } = observer.recv().await.context("ACP observation ended")?
                {
                    return Ok::<_, anyhow::Error>(());
                }
            }
        })
        .await??;
        ensure!(runtime.acp().close_session(target).await?.local_complete);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    std::fs::write(release, "release original prompt")?;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_query_echo_cannot_expose_an_answer_when_the_owner_lock_is_busy() -> Result<()> {
    use crate::studio::runtime::acp_business::session_tests::enter_acp_planning;
    use crate::{AcpHostInteractionAnswer, SessionId, UserInputAnswer, UserQuestion};
    use tokio_util::sync::CancellationToken;

    let fixture = AcpTransportFixture::new("prompt-hold").await?;
    let release = fixture.home.path().join("release");
    let runtime = &fixture.runtime;
    let result = async {
        let mut open = fixture.open().await?;
        AcpTransportFixture::ready(&mut open).await?;
        let target = open.target.clone();
        let session = runtime
            .session_commands
            .domain
            .table()
            .get(&SessionId::new(target.session_id.clone())?)
            .context("ACP session owner")?;
        let resources = session
            .resident_acp(&target.thread_id)?
            .context("ACP resources")?;
        let owner = resources
            .workflow_plan
            .get()
            .context("workflow owner")?
            .clone();
        runtime
            .acp()
            .prompt_session(
                target.clone(),
                vec![acp_schema::ContentBlock::Text(
                    acp_schema::TextContent::new("Hold this prompt"),
                )],
            )
            .await?;
        enter_acp_planning(&owner).await?;
        let id = "acp-call-live-lock-fixture";
        let cancel = CancellationToken::new();
        let (pending, _) = owner
            .ask_user(
                id.into(),
                vec![UserQuestion {
                    id: "private".into(),
                    header: "Private".into(),
                    question: "Which confidential value?".into(),
                    options: None,
                }],
                super::ASK.into(),
                "private-question-fixture".into(),
                &cancel,
            )
            .await?
            .into_parts()?;
        ensure!(pending["status"] == "pending");
        runtime
            .acp()
            .answer_host_interaction(
                target.clone(),
                id.into(),
                AcpHostInteractionAnswer::Question {
                    answers: [(
                        "private".into(),
                        UserInputAnswer {
                            answers: vec![SECRET.into()],
                        },
                    )]
                    .into(),
                },
            )
            .await?;
        let (model, _) = owner
            .query_interaction_receipt(id, &cancel)
            .await?
            .context("model-readable original receipt")?
            .into_parts()?;
        ensure!(model["answers"]["private"]["answers"][0] == SECRET);
        let opaque = opaque_question_echo(&format!("task:{id}"));
        let mut updates = opaque.as_array().unwrap().clone();
        updates.extend(structured_task_echo(id));
        std::fs::write(
            fixture.home.path().join("interaction-echo.json"),
            serde_json::to_vec(&updates)?,
        )?;

        let (locked_rx, unlock_tx, locker) = hold_interaction_lock(owner.clone());
        let observed = tokio::time::timeout(Duration::from_secs(5), async {
            locked_rx.await?;
            ensure!(
                owner.observed_question_receipt(id).is_none(),
                "owner lock must be busy"
            );
            std::fs::write(&release, "release original prompt")?;
            let observer = open.observation.as_mut().context("original observer")?;
            let mut echoes = BTreeMap::new();
            loop {
                match observer.recv().await.context("ACP observation ended")? {
                    AcpSessionEvent::EntryPage { changes } => {
                        ensure!(!serde_json::to_string(&changes)?.contains(SECRET));
                        for change in changes {
                            if let AcpEntryChange::Tool { call, .. } = change {
                                echoes.insert(
                                    call.tool_call_id.to_string(),
                                    serde_json::to_value(call)?,
                                );
                            }
                        }
                    }
                    AcpSessionEvent::Completed { .. } => break,
                    AcpSessionEvent::Failed { .. } | AcpSessionEvent::Gap { .. } => {
                        anyhow::bail!("ACP tool echo was not delivered");
                    }
                    _ => {}
                }
            }
            Ok::<_, anyhow::Error>(echoes)
        })
        .await;
        let _ = unlock_tx.send(());
        locker.await??;
        let echoes = observed??;
        ensure!(echoes.len() == 4, "{echoes:?}");
        let echo = echoes.get("opaque-query").context("redacted query entry")?;
        ensure!(echo["rawOutput"] == super::REDACTED);
        ensure!(echo["status"] == "completed");
        check_structured_task_echo(|id| echoes.get(id))?;
        ensure!(runtime.acp().close_session(target).await?.local_complete);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    std::fs::write(release, "release original prompt")?;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[test]
fn old_unidentified_partial_cannot_expose_an_evicted_receipt() {
    use pl_acp::session::{ObservedToolCall, RunId};

    let mut project = super::project_tool_calls(None, |_| false);
    let first = Some(RunId {
        instance: 1,
        sequence: 1,
    });
    let next = Some(RunId {
        instance: 1,
        sequence: 2,
    });
    let old_id = "long-private-id".repeat(1000);
    for id in
        std::iter::once(old_id.clone()).chain((0..super::MAX_CALLS).map(|i| format!("call-{i}")))
    {
        let mut call = acp_schema::ToolCall::new(id, "Question").name(super::ASK);
        assert!(project(first, ObservedToolCall::Call(&mut call)));
    }
    let mut late = acp_schema::ToolCallUpdate::new(
        old_id,
        acp_schema::ToolCallUpdateFields::new().raw_output(json!({"answer": SECRET})),
    );
    project(next, ObservedToolCall::Update(&mut late));
    assert_eq!(late.fields.raw_output, Some(json!(super::REDACTED)));

    let mut ordinary = acp_schema::ToolCallUpdate::new(
        "shell",
        acp_schema::ToolCallUpdateFields::new()
            .name("mcp__anywork__anywork_exec_command")
            .raw_output(json!("shell output")),
    );
    assert!(!project(next, ObservedToolCall::Update(&mut ordinary)));
    assert_eq!(ordinary.fields.raw_output, Some(json!("shell output")));
    ordinary.fields.name = None;
    ordinary.fields.raw_output = Some(json!("later shell output"));
    assert!(!project(next, ObservedToolCall::Update(&mut ordinary)));
    assert_eq!(
        ordinary.fields.raw_output,
        Some(json!("later shell output"))
    );
}

#[test]
fn query_details_require_a_live_ordinary_origin_on_each_observation() {
    use pl_acp::session::ObservedToolCall;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let available = Arc::new(AtomicBool::new(true));
    let lookup = available.clone();
    let mut project = super::project_tool_calls(None, move |id| {
        id == "task:ordinary" && lookup.load(Ordering::Relaxed)
    });
    let page = |id: &str| {
        json!({
            "task":{"taskId":id,"toolId":"anywork_exec_command","status":"succeeded","cancelRequested":false},
            "result":{"content":"command output"}
        })
    };
    let mut call = acp_schema::ToolCall::new("ordinary-query", "Task result")
        .name(super::QUERY)
        .raw_input(json!({"taskId":"task:ordinary","resultCursor":0}))
        .raw_output(page("task:ordinary"));
    assert!(!project(None, ObservedToolCall::Call(&mut call)));
    assert_eq!(call.raw_output, Some(page("task:ordinary")));
    let mut delta = acp_schema::ToolCallUpdate::new(
        "ordinary-query",
        acp_schema::ToolCallUpdateFields::new().raw_output(json!("more command output")),
    );
    assert!(!project(None, ObservedToolCall::Update(&mut delta)));
    assert_eq!(delta.fields.raw_output, Some(json!("more command output")));

    available.store(false, Ordering::Relaxed);
    assert!(project(None, ObservedToolCall::Update(&mut delta)));
    assert_eq!(delta.fields.raw_output, Some(json!(super::REDACTED)));

    available.store(true, Ordering::Relaxed);
    let mut forged = acp_schema::ToolCall::new("forged-query", "Task result")
        .name(super::QUERY)
        .raw_input(json!({"taskId":"task:unknown-ask","resultCursor":0}))
        .raw_output(page("task:ordinary"));
    assert!(project(None, ObservedToolCall::Call(&mut forged)));
    assert!(forged.raw_output.is_none());
}
