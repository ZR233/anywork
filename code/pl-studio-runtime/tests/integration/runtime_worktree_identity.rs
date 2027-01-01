use crate::support;

use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, RealtimeToolCall, Reply, ReplyStage, Step};
use pl_studio_runtime::{
    ChatAtomKind, ChatScope, ObservedResourceKind, StudioErrorCode, StudioPromptInput,
    StudioRecoveryImpact, StudioRecoveryIssueAction, StudioRecoveryIssueCategory,
    StudioRecoveryIssueScope, StudioRecoveryWorktreeOwner, StudioWorktreeInspection,
    StudioWorktreeRecoveryPreview, SubmitPromptRequest, ThreadWorkspaceMode,
    history::{HistoryDemand, HistoryEventsQuery, decode_event_envelope},
};
use std::{path::Path, time::Duration};
use support::{Environment, completed_prompt, git, held_reply, prompt_step, reached};

fn return_control_now_events(call_id: &str) -> Vec<serde_json::Value> {
    let calls = [RealtimeToolCall {
        item_id: call_id,
        call_id,
        name: "return_control_now",
        arguments: "{}".into(),
    }];
    pl_provider_fixture::responses_tool_calls(call_id, support::MODEL, &calls)
}

/// Keep a child wake source active while the parent explicitly ends its Turn.
fn gated_return_control_now_reply(stage: &ReplyStage, call_id: &str) -> Reply {
    let mut events = return_control_now_events(call_id);
    let prefix = events.remove(0);
    stage.gated(vec![prefix], events)
}

fn return_control_now_reply(call_id: &str) -> Reply {
    Reply::Sse(return_control_now_events(call_id))
}

fn gated_text_reply(stage: &ReplyStage, text: &str, id: &str) -> Reply {
    let mut events = pl_provider_fixture::responses_text(text, id, support::MODEL);
    let prefix = events.remove(0);
    stage.gated(vec![prefix], events)
}

#[derive(Debug, PartialEq)]
struct PublicHistoryItem {
    event_id: String,
    kind: ChatAtomKind,
    turn_id: Option<String>,
    envelope: Option<serde_json::Value>,
    bodies: Vec<Vec<u8>>,
}

async fn public_history(
    runtime: &pl_studio_runtime::StudioRuntime,
    id: &str,
) -> Result<Vec<PublicHistoryItem>> {
    let demand = HistoryDemand {
        max_rows: 128,
        max_bytes: 64 * 1024,
    };
    let reader = runtime
        .sessions()
        .open_history_reader(id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
        .await?;
    let result = async {
        let page = reader
            .events_page(
                HistoryEventsQuery::Originals {
                    scope: ChatScope::conversation(None),
                },
                None,
                None,
                demand,
            )
            .await?;
        let identities: std::collections::HashSet<_> = page
            .entries
            .iter()
            .map(|event| event.event_id.as_str())
            .collect();
        ensure!(identities.len() == page.entries.len());
        let mut items = Vec::new();
        for event in page.entries {
            let original = event.original.clone();
            let envelope_typed = decode_event_envelope(&event)?;
            ensure!(envelope_typed.contract == pl_studio_runtime::history::EVENT_SCHEMA);
            let envelope = Some(serde_json::from_str(&event.payload_json)?);
            let mut bodies = Vec::new();
            for (key, field) in &envelope_typed.fields {
                if matches!(
                    key.as_str(),
                    "text" | "result" | "arguments" | "outputRef" | "stdoutRef" | "stderrRef"
                ) && let Some(bytes) = support::public_event_material(runtime, id, field).await?
                {
                    bodies.push(bytes);
                }
            }
            items.push(PublicHistoryItem {
                event_id: event.event_id,
                kind: original
                    .context("history original has no kind")?
                    .original_kind,
                turn_id: event.turn_id,
                envelope,
                bodies,
            });
        }
        Ok(items)
    }
    .await;
    reader.close().await;
    result
}

async fn preview(
    runtime: &pl_studio_runtime::StudioRuntime,
    id: &str,
    inspection: StudioWorktreeInspection,
) -> Result<StudioWorktreeRecoveryPreview> {
    // Subscribe before requesting the scan so the publication cannot be missed.
    // This task owns the receiver; the runtime still owns the Recovery scan.
    let observation = runtime.open_recovery_state_observation(Default::default());
    let previous_revision = runtime.read_recovery_state().state.revision();
    runtime.retry_recovery().await?;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let state = observation
                .next()
                .await?
                .context("Recovery observation closed")?
                .value
                .state;
            ensure!(
                state.kind() != ObservedResourceKind::Failed,
                "recovery scan failed: {state:?}"
            );
            if state.kind() == ObservedResourceKind::Ready && state.revision() > previous_revision {
                if let Some(preview) = state
                    .value()
                    .into_iter()
                    .flatten()
                    .filter_map(|issue| issue.worktree.as_ref())
                    .find(|preview| {
                        preview.owner_thread_id == id && preview.inspection == inspection
                    })
                {
                    return Ok::<_, anyhow::Error>(preview.clone());
                }
                // A startup scan can have observed the owner before this explicit directory
                // command. Recheck only after that scan publishes its completed result.
                runtime.retry_recovery().await?;
            } else if state.kind() == ObservedResourceKind::Ready
                && state.revision() <= previous_revision
            {
                runtime.retry_recovery().await?;
            }
        }
    })
    .await
    .context("expected explicit Recovery observation was not published")?
}

async fn recovery_ready(runtime: &pl_studio_runtime::StudioRuntime) -> Result<()> {
    let observation = runtime.open_recovery_state_observation(Default::default());
    // Finish an older scan before requesting a fresh observation of current facts.
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let state = observation
                .next()
                .await?
                .context("Recovery observation closed")?
                .value
                .state;
            ensure!(state.kind() != ObservedResourceKind::Failed, "{state:?}");
            if state.kind() == ObservedResourceKind::Ready {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .context("previous Recovery scan did not complete")??;
    let before = runtime.read_recovery_state().state.revision();
    runtime.retry_recovery().await?;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let state = observation
                .next()
                .await?
                .context("Recovery observation closed")?
                .value
                .state;
            ensure!(state.kind() != ObservedResourceKind::Failed, "{state:?}");
            if state.kind() == ObservedResourceKind::Ready && state.revision() > before {
                return Ok(());
            }
            if state.kind() == ObservedResourceKind::Ready {
                runtime.retry_recovery().await?;
            }
        }
    })
    .await
    .context("Recovery Retry did not complete")?
}

async fn lease_fact(home: &Path, id: &str, preserve: bool) -> Result<serde_json::Value> {
    use sea_orm::{ConnectionTrait, Database, DbBackend, Statement};
    let path = home.join("data/studio.sqlite");
    let db = Database::connect(format!("sqlite://{}?mode=rw", path.display())).await?;
    let row = db.query_one_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "SELECT payload_json FROM studio_objects WHERE owner_kind='agent' AND owner_id=? AND object_kind='worktreeLease'",
        [id.into()],
    )).await?.context("durable worktree lease")?;
    let mut fact: serde_json::Value =
        serde_json::from_str(&row.try_get::<String>("", "payload_json")?)?;
    if preserve {
        // Isolated historical fact, installed only while this test's host is stopped.
        fact["state"] = "preserved".into();
        let revision = fact["revision"].as_u64().context("lease revision")? + 1;
        fact["revision"] = revision.into();
        let payload = serde_json::to_string(&fact)?;
        let result = db.execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE studio_objects SET revision=?,payload_json=?,payload_hash=? WHERE owner_kind='agent' AND owner_id=? AND object_kind='worktreeLease'",
            [revision.into(), payload.clone().into(), any_agent::context::content_hash(payload.as_bytes()).into(), id.into()],
        )).await?;
        ensure!(result.rows_affected() == 1);
    }
    db.close().await?;
    Ok(fact)
}

#[tokio::test]
async fn failed_root_preparation_preserves_original_resources_and_reports_cause() -> Result<()> {
    let mut env = Environment::new(vec![], vec![]).await?;
    let result = async {
        // Conflict only after the original lease is durable. Git must adjudicate the
        // occupied path, and the failed preparation must preserve its unknown content.
        let conflict = std::sync::Arc::new(std::sync::Mutex::new(None));
        let recorded = conflict.clone();
        let failure = env
            .runtime
            .create_thread_command(
                env.project.id.clone(),
                pl_studio_runtime::CreateThreadRequest {
                    title: Some("Conflicting root worktree".into()),
                    input: StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: "input-conflicting-worktree".into(),
                        text: "must not reach a model".into(),
                        attachments: Vec::new(),
                    },
                    mode: pl_studio_runtime::mode::ThreadModeId::auto().to_string(),
                    route: pl_studio_runtime::NewThreadModelRoute {
                        account_id: "root-fixture".into(),
                        model_id: support::MODEL.into(),
                        effort: None,
                    },
                    service_tier: None,
                    delegation_mode: Some(pl_studio_runtime::DelegationMode::Profile),
                    delegation_preference: None,
                    workspace_mode: ThreadWorkspaceMode::Worktree,
                },
                Some(std::sync::Arc::new(move |event| {
                    if event.stage == pl_studio_runtime::ThreadPreparationStage::CreatingWorktree {
                        let path = event.workspace_path.expect("worktree creation path");
                        std::fs::create_dir_all(&path).unwrap();
                        std::fs::write(
                            Path::new(&path).join("original.txt"),
                            "keep original content",
                        )
                        .unwrap();
                        *recorded.lock().unwrap() = Some(path);
                    }
                })),
            )
            .await
            .err()
            .context("occupied worktree path unexpectedly accepted")?;
        ensure!(
            failure.chain().any(|cause| matches!(
                cause.downcast_ref::<pl_studio_runtime::agent::worktree::WorktreeError>(),
                Some(pl_studio_runtime::agent::worktree::WorktreeError::Embedded(
                    _
                ))
            )),
            "creation lost its typed Git failure: {failure:#}"
        );
        let path = conflict
            .lock()
            .unwrap()
            .clone()
            .context("worktree creation was not reached")?;
        let mapped = pl_studio_runtime::studio_error_from_anyhow(failure);
        ensure!(
            mapped.code == StudioErrorCode::Unavailable && mapped.retryable,
            "{mapped:?}"
        );
        ensure!(mapped.message.contains("occupied target"));
        ensure!(mapped.message.len() <= 2048 && !mapped.message.contains(&path));
        ensure!(
            std::fs::read_to_string(Path::new(&path).join("original.txt"))?
                == "keep original content"
        );
        let retained = env
            .runtime
            .recovery_issues()
            .into_iter()
            .filter_map(|issue| issue.worktree)
            .find(|preview| preview.path == path)
            .context("failed creation lost its preserved ownership")?;
        ensure!(retained.state == "preserved");
        ensure!(
            lease_fact(&env.home, &retained.owner_thread_id, false).await?["state"] == "preserved"
        );
        ensure!(
            env.runtime
                .sessions()
                .read_thread(&retained.owner_thread_id)
                .await
                .is_err()
        );

        // A missing caller-owned attachment fails at first input admission, after
        // directory publication. The same formal session retains its workspace.
        let source = env.home.join("failed-initial-attachment.txt");
        std::fs::write(&source, "retain the original worktree")?;
        let route = pl_studio_runtime::NewThreadModelRoute {
            account_id: "root-fixture".into(),
            model_id: support::MODEL.into(),
            effort: None,
        };
        std::fs::remove_file(&source)?;
        let progress = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = progress.clone();
        let failure = env
            .runtime
            .create_thread_command(
                env.project.id.clone(),
                pl_studio_runtime::CreateThreadRequest {
                    title: Some("Rejected initial input".into()),
                    input: StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: "input-rejected-initial".into(),
                        text: "must not reach a model".into(),
                        attachments: vec![pl_studio_runtime::ComposerAttachmentSource::LocalFile {
                            path: source,
                            security_bookmark: None,
                        }],
                    },
                    mode: pl_studio_runtime::mode::ThreadModeId::auto().to_string(),
                    route,
                    service_tier: None,
                    delegation_mode: Some(pl_studio_runtime::DelegationMode::Profile),
                    delegation_preference: None,
                    workspace_mode: ThreadWorkspaceMode::Worktree,
                },
                Some(std::sync::Arc::new(move |event| {
                    recorded.lock().unwrap().push(event);
                })),
            )
            .await
            .err()
            .context("missing attachment bytes unexpectedly accepted")?;
        ensure!(
            failure.chain().any(|cause| cause
                .downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound)),
            "{failure:#}"
        );
        let submitted_path = progress
            .lock()
            .unwrap()
            .iter()
            .find(|event| {
                event.stage == pl_studio_runtime::ThreadPreparationStage::SubmittingPrompt
            })
            .and_then(|event| event.workspace_path.clone())
            .context("failure occurred before the confirmed root reached initial input")?;
        let directory = env
            .runtime
            .sessions()
            .query_threads(&Default::default(), None, 16)
            .await?;
        let thread = directory
            .state
            .value()
            .context("thread directory")?
            .rows
            .iter()
            .find(|row| row.workspace_path == submitted_path)
            .context("first input rejection lost the already published session")?;
        ensure!(!thread.archived && thread.last_user_message_at.is_none());
        let retained = lease_fact(&env.home, &thread.thread_id, false).await?;
        ensure!(
            retained["state"] == "active",
            "unexpected lease: {retained}"
        );
        let id = pl_studio_runtime::ThreadId::new(&thread.thread_id)?;
        let input = env
            .runtime
            .sessions()
            .read_session_retry_input(id.clone())
            .await?
            .context("the rejected input was not retained")?;
        ensure!(input.content.text == "must not reach a model");
        ensure!(
            input
                .active_start
                .as_ref()
                .is_some_and(|start| start.operation_id == "input-rejected-initial")
        );
        ensure!(Path::new(&submitted_path).is_dir());
        ensure!(
            std::fs::read_to_string(Path::new(&submitted_path).join("tracked.txt"))?
                == "preserve project content\n"
        );
        ensure!(
            git(Path::new(&submitted_path), &["rev-parse", "HEAD"])?
                == git(&env.repo, &["rev-parse", "HEAD"])?
        );
        env.restart().await?;
        recovery_ready(&env.runtime).await?;
        ensure!(lease_fact(&env.home, &thread.thread_id, false).await? == retained);
        ensure!(
            env.runtime
                .sessions()
                .read_thread(&thread.thread_id)
                .await?
                .workspace_path
                == submitted_path
        );
        ensure!(env.runtime.sessions().read_session_retry_input(id).await? == Some(input));
        ensure!(
            env.root_provider.recorded().is_empty() && env.child_provider.recorded().is_empty()
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn parent_send_confirms_cold_clean_dirty_and_legacy_child_bindings() -> Result<()> {
    for (dirty, legacy) in [(false, false), (true, true)] {
        let spawned = ReplyStage::new();
        let child_initial = ReplyStage::new();
        let child_resumed = ReplyStage::new();
        let parent_resumed = ReplyStage::new();
        let mut env = Environment::new(
            vec![
                prompt_step(
                    "cold-spawn",
                    0,
                    support::spawn_reply("cold-spawn", "cold-child"),
                ),
                Step::tool_output(
                    Protocol::ResponsesHttp,
                    "cold-spawn",
                    "agentId",
                    1,
                    gated_return_control_now_reply(&spawned, "cold-end-turn"),
                ),
            ],
            vec![
                prompt_step("cold-child", 0, held_reply(&child_initial, "cold-child")),
                prompt_step(
                    "cold-resume-child",
                    1,
                    held_reply(&child_resumed, "cold-child-resumed"),
                ),
            ],
        )
        .await?;
        let result = async {
            let root = env
                .start(ThreadWorkspaceMode::Worktree, "cold-spawn")
                .await?;
            reached(&spawned).await?;
            reached(&child_initial).await?;
            let receipt = support::receipt(&env.root_provider, "cold-spawn")?;
            let id = support::child_id(&receipt)?.to_owned();
            let path = support::child_path(&receipt)?.to_owned();
            if dirty {
                std::fs::write(path.join("tracked.txt"), "keep modified\n")?;
                std::fs::write(path.join("untracked.txt"), "keep untracked\n")?;
                std::fs::write(path.join("ignored.txt"), "keep ignored\n")?;
            }
            let head = git(&path, &["rev-parse", "HEAD"])?;
            let status = git(&path, &["status", "--porcelain", "--ignored"])?;
            ensure!(
                !child_initial.is_released(),
                "child's initial SSE tail must remain gated while ending the parent Turn"
            );
            spawned.release();
            support::completed(&env, &root.thread.id, "cold-spawn").await?;
            only_completed_parent_turn(&env.runtime, &root.thread.id, "input-cold-spawn").await?;
            env.runtime.shutdown_runtime().await?;
            let original = lease_fact(&env.home, &id, false).await?;
            ensure!(
                original["state"] == "active",
                "ordinary shutdown downgraded a healthy child"
            );
            let expected = lease_fact(&env.home, &id, legacy).await?;

            // Keep the provider identity stable across the cold restart. The next
            // reply needs the actual child ID to exercise factory confirmation
            // through the parent's send_message tool.
            env.root_provider.extend_script(vec![
                prompt_step(
                    "cold-resume-parent",
                    2,
                    support::program_reply(
                        "send_message",
                        "cold-send",
                        serde_json::json!({"target":id,"message":"cold-resume-child"}),
                    ),
                ),
                Step::tool_output(
                    Protocol::ResponsesHttp,
                    "cold-send",
                    "sequence",
                    3,
                    held_reply(&parent_resumed, "cold-parent-resumed"),
                ),
            ]);
            env.restart().await?;
            recovery_ready(&env.runtime).await?;
            ensure!(
                env.root_provider.live_status().total == 2
                    && env.child_provider.live_status().total == 1,
                "restart or Recovery Retry resumed model execution"
            );
            ensure!(
                !env.runtime
                    .recovery_issues()
                    .iter()
                    .any(|issue| { issue.thread_id.as_deref() == Some(&root.thread.id) }),
                "healthy cold root binding produced a Recovery issue"
            );
            let before = lease_fact(&env.home, &id, false).await?;
            ensure!(before == expected, "read-only Recovery changed a binding");
            if legacy {
                ensure!(
                    env.runtime.recovery_issues().iter().any(|issue| {
                        issue.id == format!("worktree-lease-{id}")
                            && issue
                                .worktree
                                .as_ref()
                                .is_some_and(|preview| preview.state == "preserved")
                    }),
                    "old preserved facts disappeared before real activation"
                );
            } else {
                ensure!(
                    !env.runtime
                        .recovery_issues()
                        .iter()
                        .any(|issue| { issue.thread_id.as_deref() == Some(&id) }),
                    "healthy cold binding produced a Recovery issue"
                );
            }
            let parent = env.runtime.thread_snapshot(&root.thread.id).await?;
            env.runtime
                .sessions()
                .submit_prompt_command(
                    root.thread.id.clone(),
                    SubmitPromptRequest {
                        input: StudioPromptInput {
                            session_references: Vec::new(),
                            input_id: "input-cold-resume-parent".into(),
                            text: "cold-resume-parent".into(),
                            attachments: vec![],
                        },
                        expected_model_route_revision: parent
                            .model_route
                            .as_ref()
                            .context("saved parent model route")?
                            .revision,
                    },
                )
                .await?;
            reached(&child_resumed)
                .await
                .context("child did not resume after the parent's send_message")?;
            reached(&parent_resumed)
                .await
                .context("parent did not receive the send_message result")?;
            let send = support::receipt(&env.root_provider, "cold-send")?;
            ensure!(send["target"] == id && send["sequence"].as_u64().is_some());
            let confirmed = lease_fact(&env.home, &id, false).await?;
            let mut expected_active = expected.clone();
            expected_active["state"] = "active".into();
            expected_active["revision"] =
                (expected["revision"].as_u64().context("original revision")? + u64::from(legacy))
                    .into();
            ensure!(
                confirmed == expected_active,
                "confirmation changed the original binding"
            );
            recovery_ready(&env.runtime).await?;
            ensure!(
                !env.runtime
                    .recovery_issues()
                    .iter()
                    .any(|issue| { issue.thread_id.as_deref() == Some(&id) }),
                "confirmed child retained a stale Recovery issue"
            );
            ensure!(git(&path, &["rev-parse", "HEAD"])? == head);
            let restored_status = git(&path, &["status", "--porcelain", "--ignored"])?;
            ensure!(
                restored_status == status,
                "binding changed local content status: before={status:?}, after={restored_status:?}"
            );
            if dirty {
                ensure!(std::fs::read_to_string(path.join("tracked.txt"))? == "keep modified\n");
                ensure!(std::fs::read_to_string(path.join("untracked.txt"))? == "keep untracked\n");
                ensure!(std::fs::read_to_string(path.join("ignored.txt"))? == "keep ignored\n");
            }
            ensure!(env.child_provider.recorded().len() == 2);
            env.runtime.shutdown_runtime().await?;
            ensure!(
                lease_fact(&env.home, &id, false).await? == confirmed,
                "second ordinary shutdown changed the confirmed binding"
            );
            Ok(())
        }
        .await;
        spawned.release();
        child_initial.release();
        child_resumed.release();
        parent_resumed.release();
        env.finish(result)
            .await
            .with_context(|| format!("dirty={dirty}, legacy={legacy}"))?;
    }
    Ok(())
}

#[tokio::test]
async fn changed_root_is_rebound_in_place_and_restart_keeps_the_observed_branch() -> Result<()> {
    let mut env = Environment::new(
        vec![prompt_step(
            "root-identity",
            0,
            support::text_reply("saved root history", "root-identity"),
        )],
        vec![],
    )
    .await?;
    let result = async {
        let root = env
            .start(ThreadWorkspaceMode::Worktree, "root-identity")
            .await?;
        completed_prompt(&env.runtime, &root.thread.id, "root-identity").await?;
        let path = Path::new(&root.thread.workspace_path);
        ensure!(
            git(path, &["rev-parse", "--abbrev-ref", "HEAD"])? == "HEAD",
            "new root was not detached"
        );
        git(path, &["switch", "-c", "business"])?;
        std::fs::write(path.join("tracked.txt"), "advanced root\n")?;
        git(path, &["commit", "-am", "advance root"])?;
        git(path, &["branch", "-m", "renamed-business"])?;
        git(&env.repo, &["branch", "pure-session-legacy"])?;
        std::fs::write(path.join("untracked.txt"), "keep untracked\n")?;
        std::fs::write(path.join("ignored.txt"), "keep ignored\n")?;
        let head = git(path, &["rev-parse", "HEAD"])?;
        let branches = git(
            &env.repo,
            &[
                "for-each-ref",
                "refs/heads",
                "--format=%(refname):%(objectname)",
            ],
        )?;
        env.restart().await?;
        let before = support::saved(&env.home, &root.thread.id).await?;
        recovery_ready(&env.runtime).await?;
        ensure!(
            !env.runtime
                .recovery_issues()
                .iter()
                .any(|issue| { issue.thread_id.as_deref() == Some(&root.thread.id) }),
            "normal restart reported its healthy retained workspace as a recovery problem"
        );
        let restarted = env.runtime.thread_snapshot(&root.thread.id).await?;
        ensure!(restarted.thread.workspace_path == root.thread.workspace_path);
        let lease = lease_fact(&env.home, &root.thread.id, false).await?;
        ensure!(
            env.runtime
                .cleanup_preserved_worktree(
                    StudioRecoveryWorktreeOwner::Session,
                    &root.thread.id,
                    lease["revision"]
                        .as_u64()
                        .context("confirmed lease revision")?,
                )
                .await
                .is_err(),
            "safe Recovery treated a retained owner as deletion permission"
        );
        let observed_branch = git(path, &["branch", "--show-current"])?;
        let observed_head = git(path, &["rev-parse", "HEAD"])?;
        ensure!(
            observed_branch == "renamed-business" && observed_head == head,
            "restart lost the observed branch or HEAD"
        );
        let observed_status = git(
            path,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignored=matching",
            ],
        )?;
        ensure!(
            !observed_status.is_empty(),
            "restart lost the dirty workspace state"
        );
        ensure!(
            observed_status
                .lines()
                .any(|line| line == "?? untracked.txt")
        );
        ensure!(!observed_status.lines().any(|line| line == "?? ignored.txt"));
        ensure!(observed_status.lines().any(|line| line == "!! ignored.txt"));
        let subscription = env
            .runtime
            .open_conversation_feed(&root.thread.id, 64)
            .await?;
        let snapshot = env.runtime.thread_snapshot(&root.thread.id).await?;
        ensure!(
            snapshot.thread.id == root.thread.id
                && snapshot.thread.workspace_path == root.thread.workspace_path,
            "cold feed binding changed Thread identity"
        );
        subscription.close().await;
        ensure!(
            git(path, &["rev-parse", "HEAD"])? == head
                && git(path, &["branch", "--show-current"])? == "renamed-business",
            "cold binding changed Git state"
        );
        ensure!(
            std::fs::read_to_string(path.join("untracked.txt"))? == "keep untracked\n"
                && std::fs::read_to_string(path.join("ignored.txt"))? == "keep ignored\n"
        );
        ensure!(
            git(
                &env.repo,
                &[
                    "for-each-ref",
                    "refs/heads",
                    "--format=%(refname):%(objectname)"
                ]
            )? == branches,
            "restart or cold binding changed a branch"
        );
        let after = support::saved(&env.home, &root.thread.id).await?;
        ensure!(
            before.path == after.path
                && serde_json::to_value(&after.current.state)?
                    == serde_json::to_value(&before.current.state)?,
            "cold binding changed saved history ownership or content"
        );
        ensure!(
            !after
                .current
                .state
                .extensions
                .contains_key("studio.agent-close")
        );
        ensure!(
            env.root_provider.recorded().len() == 1,
            "identity recovery executed a model request"
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn existing_hot_spawn_and_cold_child_binding_do_not_depend_on_creation_branch() -> Result<()>
{
    let begin = ReplyStage::new();
    let spawned = ReplyStage::new();
    let child_running = ReplyStage::new();
    let pl_provider_fixture::Reply::Sse(mut events) =
        support::spawn_reply("identity-spawn", "identity-child")
    else {
        anyhow::bail!("tool fixture must be SSE");
    };
    let first = events.remove(0);
    let mut env = Environment::new(
        vec![
            prompt_step("identity-spawn", 0, begin.gated(vec![first], events)),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "identity-spawn",
                "agentId",
                1,
                gated_return_control_now_reply(&spawned, "identity-end-turn"),
            ),
        ],
        vec![prompt_step(
            "identity-child",
            0,
            held_reply(&child_running, "identity-child"),
        )],
    )
    .await?;
    let result = async {
        let root = env
            .start(ThreadWorkspaceMode::Worktree, "identity-spawn")
            .await?;
        reached(&begin).await?;
        let root_path = Path::new(&root.thread.workspace_path);
        git(root_path, &["switch", "-c", "root-business"])?;
        git(root_path, &["branch", "-m", "renamed-root"])?;
        begin.release();
        reached(&spawned).await.with_context(|| {
            format!(
                "spawn result was not accepted: {:?}",
                support::tool_output(&env.root_provider, "identity-spawn")
            )
        })?;
        reached(&child_running)
            .await
            .context("spawned child did not start its model request")?;
        let receipt = support::receipt(&env.root_provider, "identity-spawn")?;
        let id = support::child_id(&receipt)?;
        let child_path = support::child_path(&receipt)?;
        ensure!(
            git(child_path, &["rev-parse", "--abbrev-ref", "HEAD"])? == "HEAD",
            "new child was not detached"
        );
        git(child_path, &["switch", "-c", "child-business"])?;
        git(child_path, &["branch", "-m", "renamed-child"])?;
        git(child_path, &["switch", "--detach"])?;
        git(child_path, &["branch", "-D", "renamed-child"])?;
        std::fs::write(child_path.join("tracked.txt"), "detached child advance\n")?;
        git(child_path, &["commit", "-am", "child advance"])?;
        std::fs::write(child_path.join("untracked.txt"), "keep child content\n")?;
        let head = git(child_path, &["rev-parse", "HEAD"])?;
        ensure!(
            !child_running.is_released(),
            "child response tail must remain gated while ending the parent Turn"
        );
        spawned.release();
        support::completed(&env, &root.thread.id, "identity-spawn").await?;
        let sole_parent_turn =
            only_completed_parent_turn(&env.runtime, &root.thread.id, "input-identity-spawn")
                .await?;
        ensure!(matches!(
            sole_parent_turn.state,
            pl_studio_runtime::TurnState::Completed(_)
        ));
        env.restart().await?;
        child_running.release();
        let before = support::saved(&env.home, id).await?;
        let workspace = &before.current.state.extensions["studio.workspace"].payload;
        ensure!(
            workspace.version() == 3,
            "new child did not freeze the current receipt format"
        );
        let saved: pl_studio_runtime::AgentWorkspaceAssignmentSnapshot =
            serde_json::from_str(workspace.content())?;
        ensure!(
            saved.worktree.context("owned child receipt")?.path
                == child_path.to_str().context("child path")?
        );
        let root_subscription = env
            .runtime
            .open_conversation_feed(&root.thread.id, 64)
            .await?;
        let child_subscription = env.runtime.open_conversation_feed(id, 64).await?;
        root_subscription.close().await;
        child_subscription.close().await;
        ensure!(
            git(child_path, &["rev-parse", "HEAD"])? == head
                && git(child_path, &["branch", "--show-current"])?.is_empty(),
            "cold child binding reset or rebuilt the original site"
        );
        ensure!(
            std::fs::read_to_string(child_path.join("untracked.txt"))? == "keep child content\n"
        );
        ensure!(git(root_path, &["branch", "--show-current"])? == "renamed-root");
        ensure!(
            env.root_provider.recorded().len() == 2 && env.child_provider.recorded().len() == 1,
            "cold binding executed additional model work"
        );
        // Shutdown before releasing any remaining model stages, avoiding a synthetic completion
        // report being mistaken for an additional user request in the strict fixture.
        env.runtime.shutdown_runtime().await?;
        Ok(())
    }
    .await;
    begin.release();
    spawned.release();
    child_running.release();
    env.finish(result).await
}

#[tokio::test]
async fn factory_missing_error_stays_typed_and_recovery_never_calls_missing_detached() -> Result<()>
{
    let mut env = Environment::new(
        vec![prompt_step(
            "missing-identity",
            0,
            support::text_reply("saved missing-site history", "missing-identity"),
        )],
        vec![],
    )
    .await?;
    let result = async {
        let root = env
            .start(ThreadWorkspaceMode::Worktree, "missing-identity")
            .await?;
        completed_prompt(&env.runtime, &root.thread.id, "missing-identity").await?;
        env.runtime.shutdown_runtime().await?;
        let retained = lease_fact(&env.home, &root.thread.id, true).await?;
        env.restart().await?;
        let history = support::saved(&env.home, &root.thread.id).await?;
        let original_snapshot = env.runtime.thread_snapshot(&root.thread.id).await?;
        let original_page = public_history(&env.runtime, &root.thread.id).await?;
        ensure!(
            original_page.iter().any(|entry| {
                entry.kind == ChatAtomKind::Text
                    && entry
                        .bodies
                        .iter()
                        .any(|bytes| bytes == b"saved missing-site history")
            }),
            "original complete history did not contain the saved reply"
        );
        // The fault injection must not race a startup Git process holding this checkout
        // open on Windows. Observe the completed scan before removing the test resource.
        recovery_ready(&env.runtime).await?;
        std::fs::remove_dir_all(&root.thread.workspace_path)?;
        let subscription = env
            .runtime
            .open_conversation_feed(&root.thread.id, 64)
            .await?;
        let snapshot = env.runtime.thread_snapshot(&root.thread.id).await?;
        ensure!(
            snapshot == original_snapshot,
            "missing-worktree feed changed the complete saved snapshot"
        );
        ensure!(
            snapshot.schema_version == pl_studio_runtime::THREAD_SCHEMA_VERSION
                && snapshot.thread.id == root.thread.id
                && snapshot.thread.workspace_id == env.project.id
                && snapshot.thread.root_thread_id == root.thread.root_thread_id
                && snapshot.thread.workspace_mode == ThreadWorkspaceMode::Worktree
                && snapshot.thread.workspace_path == root.thread.workspace_path,
            "ConversationFeed lost the original Thread/workspace identity"
        );
        let subscribed_page = public_history(&env.runtime, &root.thread.id).await?;
        ensure!(
            subscribed_page == original_page,
            "missing-worktree subscription lost original history content: \
             before={original_page:?}; after={subscribed_page:?}"
        );
        ensure!(
            snapshot.active_turn.is_none()
                && snapshot.activity.is_none()
                && snapshot.storage.is_none()
                && snapshot.runtime.as_ref().is_some_and(|runtime| {
                    runtime.thread_id == root.thread.id
                        && runtime.execution.is_none()
                        && runtime.live_usage.is_none()
                })
                && !env
                    .runtime
                    .persistence_queue_snapshot()
                    .threads
                    .iter()
                    .any(|thread| thread.thread_id == root.thread.id)
                && env.root_provider.recorded().len() == 1,
            "read-only feed activated execution or a persistence writer"
        );
        subscription.close().await;

        let failure = env
            .runtime
            .sessions()
            .submit_prompt_command(
                root.thread.id.clone(),
                SubmitPromptRequest {
                    input: StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: "input-missing-identity-rejected".into(),
                        text: "must not execute in the missing workspace".into(),
                        attachments: vec![],
                    },
                    expected_model_route_revision: original_snapshot
                        .model_route
                        .as_ref()
                        .context("original saved model route is missing")?
                        .revision,
                },
            )
            .await
            .err()
            .context("new input unexpectedly activated the missing checkout")?;
        // Public submission canonicalizes the execution root before reaching Git's typed Missing
        // check. Its retained IO NotFound source therefore maps to Storage, not Unavailable.
        let source = failure
            .chain()
            .find_map(|cause| cause.downcast_ref::<std::io::Error>())
            .context("missing workspace rejection lost its typed IO source")?;
        ensure!(
            source.kind() == std::io::ErrorKind::NotFound,
            "input was refused for an unrelated IO failure: {failure:#}"
        );
        let execution_issue = env
            .runtime
            .recovery_issues()
            .into_iter()
            .find(|issue| issue.id == format!("execution-workspace:{}", root.thread.id))
            .context("execution rejection did not publish this Thread's Recovery issue")?;
        recovery_ready(&env.runtime).await?;
        ensure!(
            lease_fact(&env.home, &root.thread.id, false).await? == retained,
            "failed cold verification or Retry washed out the original preserved fact"
        );
        ensure!(
            execution_issue.scope == StudioRecoveryIssueScope::Thread
                && execution_issue.category == StudioRecoveryIssueCategory::Repository
                && execution_issue.impact == StudioRecoveryImpact::ExecutionBlocked
                && execution_issue.action == StudioRecoveryIssueAction::Retry
                && execution_issue.thread_id.as_deref() == Some(root.thread.id.as_str())
                && execution_issue.workspace_id.as_deref() == Some(env.project.id.as_str())
                && execution_issue.message.contains(&source.to_string()),
            "execution rejection has the wrong Recovery owner, impact or cause: {execution_issue:?}"
        );
        let error = pl_studio_runtime::studio_error_from_anyhow(failure);
        ensure!(
            error.code == StudioErrorCode::Storage && error.retryable,
            "public execution rejection lost the formal NotFound mapping: {:?}: {}",
            error.code,
            error.message
        );
        let missing = preview(
            &env.runtime,
            &root.thread.id,
            StudioWorktreeInspection::Missing,
        )
        .await?;
        ensure!(
            missing.branch.is_none()
                && missing.head_commit.is_none()
                && missing.dirty.is_none()
                && missing.changed_files.is_none()
                && missing.ignored_files.is_none(),
            "missing inspection invented mutable Git state"
        );
        let missing_issue = env
            .runtime
            .recovery_issues()
            .into_iter()
            .find(|issue| issue.worktree.as_ref() == Some(&missing))
            .context("typed Missing worktree diagnostic disappeared")?;
        ensure!(
            missing.owner_kind == StudioRecoveryWorktreeOwner::Session
                && missing.owner_thread_id == root.thread.id
                && missing.path == root.thread.workspace_path
                && missing_issue.scope == StudioRecoveryIssueScope::Thread
                && missing_issue.category == StudioRecoveryIssueCategory::Repository
                && missing_issue.impact == StudioRecoveryImpact::ExecutionBlocked
                && missing_issue.action == StudioRecoveryIssueAction::Retry
                && missing_issue.thread_id.as_deref() == Some(root.thread.id.as_str())
                && missing_issue.workspace_id.as_deref() == Some(env.project.id.as_str())
                && missing_issue.message.contains("stat")
                && missing_issue.message.contains("not found"),
            "Recovery lost the original typed Missing owner or safe cause: {missing_issue:?}"
        );
        ensure!(
            env.runtime.thread_snapshot(&root.thread.id).await? == original_snapshot
                && public_history(&env.runtime, &root.thread.id).await? == original_page
                && env
                    .runtime
                    .runtime_snapshot()
                    .await?
                    .active_turns
                    .is_empty()
                && !env
                    .runtime
                    .persistence_queue_snapshot()
                    .threads
                    .iter()
                    .any(|thread| thread.thread_id == root.thread.id),
            "rejected input changed original history or activated execution"
        );
        let after_rejected_input = support::saved(&env.home, &root.thread.id).await?;
        ensure!(
            serde_json::to_vec(&after_rejected_input.current)?
                == serde_json::to_vec(&history.current)?,
            "rejected input changed the saved Current"
        );
        // Existing archive remains available for a missing worktree. Visibility restoration keeps
        // the original managed path and rebuilds the checkout there from the repository commit; no
        // archive snapshot exists, so no local work returns.
        env.runtime
            .archive_thread("archive-missing-identity".into(), root.thread.id.clone())
            .await?
            .context("archive missing site")?;
        let restored = env.runtime.restore_thread(root.thread.id.clone()).await?;
        ensure!(
            restored.workspace_path == root.thread.workspace_path
                && Path::new(&restored.workspace_path).exists(),
            "restoration changed the original managed path or left it unbuilt"
        );
        ensure!(
            public_history(&env.runtime, &root.thread.id).await? == original_page,
            "archive/restore changed immutable history"
        );
        ensure!(
            env.root_provider.recorded().len() == 1,
            "failed identity recovery executed a model request"
        );
        Ok(())
    }
    .await;
    env.finish(result).await
}

#[tokio::test]
async fn safe_recovery_preserves_authorization_and_explicit_archive_reports_git_lock() -> Result<()>
{
    let mut env = Environment::new(
        vec![prompt_step(
            "locked-identity",
            0,
            support::text_reply("saved locked-site history", "locked-identity"),
        )],
        vec![],
    )
    .await?;
    let mut locked = None;
    let result = async {
        let root = env
            .start(ThreadWorkspaceMode::Worktree, "locked-identity")
            .await?;
        completed_prompt(&env.runtime, &root.thread.id, "locked-identity").await?;
        env.restart().await?;
        recovery_ready(&env.runtime).await?;
        ensure!(
            !env.runtime
                .recovery_issues()
                .iter()
                .any(|issue| { issue.thread_id.as_deref() == Some(&root.thread.id) }),
            "normal restart produced a recovery reminder for ignored session files"
        );
        let lease = lease_fact(&env.home, &root.thread.id, false).await?;
        let session_files = Path::new(&root.thread.workspace_path).join(".anywork");
        ensure!(
            session_files.exists(),
            "fixture lacks its real ignored session files"
        );
        ensure!(
            env.runtime
                .cleanup_preserved_worktree(
                    StudioRecoveryWorktreeOwner::Session,
                    &root.thread.id,
                    lease["revision"]
                        .as_u64()
                        .context("confirmed lease revision")?
                )
                .await
                .is_err(),
            "safe Recovery treated a retained owner as deletion permission"
        );
        ensure!(
            session_files.exists(),
            "safe Recovery deleted ignored session files"
        );
        let root_path = Path::new(&root.thread.workspace_path);
        let protected = git(
            root_path,
            &[
                "status",
                "--porcelain=v1",
                "--untracked-files=all",
                "--ignored=matching",
            ],
        )?;
        ensure!(
            protected.lines().any(|line| line == "!! .anywork/"),
            "ignored session files were not observed in the retained checkout"
        );
        // The original runtime resources are already closed. Remove only this fixture's own
        // ignored session files to isolate Git-lock refusal from content-preservation refusal.
        std::fs::remove_dir_all(session_files)?;
        let initial_revision = lease_fact(&env.home, &root.thread.id, false).await?["revision"]
            .as_u64()
            .context("initial lease revision")?;
        ensure!(
            git(root_path, &["branch", "--show-current"])?.is_empty()
                && git(
                    root_path,
                    &[
                        "status",
                        "--porcelain=v1",
                        "--untracked-files=all",
                        "--ignored=matching",
                    ],
                )?
                .is_empty(),
            "available detached checkout lost its observed clean state"
        );
        git(
            &env.repo,
            &["worktree", "lock", &root.thread.workspace_path],
        )?;
        locked = Some(root.thread.workspace_path.clone());
        let failure = env
            .runtime
            .archive_thread("locked-identity-archive".into(), root.thread.id.clone())
            .await
            .err()
            .context("explicit archive ignored a Git lock")?;
        let error = pl_studio_runtime::studio_error_from_anyhow(failure);
        ensure!(
            error.code == pl_studio_runtime::StudioErrorCode::Unavailable
                && error.message.contains("locked")
                && error.message.chars().count() <= 2048,
            "Git lock lost bounded typed diagnostics: {:?}: {}",
            error.code,
            error.message
        );
        ensure!(root_path.exists(), "failed cleanup removed the checkout");
        let worktrees = git(&env.repo, &["worktree", "list", "--porcelain", "-z"])?;
        ensure!(
            worktrees
                .split('\0')
                .filter_map(|record| record.strip_prefix("worktree "))
                .any(|path| Path::new(path) == root_path),
            "failed cleanup removed the worktree registration"
        );
        git(
            &env.repo,
            &["worktree", "unlock", &root.thread.workspace_path],
        )?;
        locked = None;
        let retry_revision = lease_fact(&env.home, &root.thread.id, false).await?["revision"]
            .as_u64()
            .context("retry lease revision")?;
        ensure!(
            retry_revision > initial_revision,
            "failed cleanup did not publish its retry revision"
        );
        env.runtime
            .archive_thread("discard-locked-identity".into(), root.thread.id.clone())
            .await?
            .context("explicit archive retry")?;
        ensure!(!Path::new(&root.thread.workspace_path).exists());
        ensure!(git(&env.repo, &["branch", "--format=%(refname:short)"])? == "main");
        Ok(())
    }
    .await;
    if let Some(path) = locked {
        let _ = git(&env.repo, &["worktree", "unlock", &path]);
    }
    env.finish(result).await
}

async fn completed_turns(
    runtime: &pl_studio_runtime::StudioRuntime,
    id: &str,
    min_count: usize,
) -> Result<Vec<pl_studio_runtime::Turn>> {
    use pl_studio_runtime::history::{HistoryBusinessRowHead, HistoryTurnState};

    let reader = runtime
        .sessions()
        .open_history_reader(id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
        .await?;
    let demand = HistoryDemand {
        max_rows: 128,
        max_bytes: 256 * 1024,
    };
    let observed = tokio::time::timeout(support::integration_test_deadline()?, async {
        let mut cut = reader.capture().await?;
        loop {
            let mut cursor = None;
            let mut completed = Vec::new();
            loop {
                let page = reader
                    .turns_page(Some(cut.clone()), cursor.clone(), demand)
                    .await?;
                for entry in page.entries {
                    let HistoryBusinessRowHead::Turn(head) = entry.head else {
                        continue;
                    };
                    if matches!(head.state, HistoryTurnState::Completed) {
                        let turn = runtime.sessions().read_history_turn(id, head).await?;
                        completed.push((entry.anchor_seq, turn));
                    }
                }
                let Some(next) = page.next else { break };
                ensure!(
                    cursor.as_ref() != Some(&next),
                    "Turn cursor did not advance"
                );
                cursor = Some(next);
            }
            if completed.len() >= min_count {
                completed.sort_by_key(|(anchor_seq, _)| *anchor_seq);
                return Ok::<_, anyhow::Error>(
                    completed.into_iter().map(|(_, turn)| turn).collect(),
                );
            }
            cut = reader.wait_changed(cut).await?;
        }
    })
    .await
    .context("expected completed History Turns not observed");
    reader.close().await;
    observed?
}

async fn only_completed_parent_turn(
    runtime: &pl_studio_runtime::StudioRuntime,
    id: &str,
    input_id: &str,
) -> Result<pl_studio_runtime::Turn> {
    let mut turns = completed_turns(runtime, id, 1).await?;
    ensure!(
        turns.len() == 1,
        "expected the initial user input to be the only completed parent Turn, got {turns:?}"
    );
    let turn = turns.pop().context("initial completed parent Turn")?;
    ensure!(
        turn.input_id.as_deref() == Some(input_id),
        "completed parent Turn belongs to {:?}, expected {input_id}",
        turn.input_id
    );
    Ok(turn)
}

async fn submit_prompt_without_wait(
    runtime: &pl_studio_runtime::StudioRuntime,
    id: &str,
    prompt: &str,
) -> Result<()> {
    let revision = runtime
        .thread_snapshot(id)
        .await?
        .model_route
        .context("frozen model route")?
        .revision;
    runtime
        .sessions()
        .submit_prompt_command(
            id.to_owned(),
            SubmitPromptRequest {
                input: StudioPromptInput {
                    session_references: Vec::new(),
                    input_id: format!("input-{prompt}"),
                    text: prompt.to_owned(),
                    attachments: vec![],
                },
                expected_model_route_revision: revision,
            },
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn worktree_child_can_be_evaluated_after_shorter_followup_turn() -> Result<()> {
    let spawned = ReplyStage::new();
    let child_round1_done = ReplyStage::new();
    let send2_done = ReplyStage::new();
    let evaluated_done = ReplyStage::new();
    let mut env = Environment::new(
        vec![
            prompt_step(
                "eval-parent-1",
                0,
                support::spawn_reply("eval-spawn", "eval-child-round-1"),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "eval-spawn",
                "agentId",
                1,
                gated_return_control_now_reply(&spawned, "eval-parent-end-turn"),
            ),
        ],
        vec![
            prompt_step(
                "eval-child-round-1",
                0,
                support::tool_reply("api", "child-disc-1", serde_json::json!({"query": "exec"})),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "child-disc-1",
                "exec",
                1,
                support::tool_reply(
                    "api",
                    "child-disc-2",
                    serde_json::json!({"full":true,"ids": ["apply_patch"]}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "child-disc-2",
                "apply_patch",
                2,
                held_reply(&child_round1_done, "eval-child-r1-done"),
            ),
            prompt_step(
                "eval-child-round-2",
                3,
                support::text_reply("short-followup-complete", "eval-child-r2-done"),
            ),
        ],
    )
    .await?;

    let result = async {
        let root = env
            .start(ThreadWorkspaceMode::Worktree, "eval-parent-1")
            .await?;
        reached(&spawned).await?;
        let receipt = support::receipt(&env.root_provider, "eval-spawn")?;
        let child_id = support::child_id(&receipt)?.to_owned();

        reached(&child_round1_done).await?;
        ensure!(
            !child_round1_done.is_released(),
            "child Round 1 report must remain gated during parent Turn completion and controls discovery"
        );
        spawned.release();
        support::completed(&env, &root.thread.id, "eval-parent-1").await?;
        only_completed_parent_turn(&env.runtime, &root.thread.id, "input-eval-parent-1").await?;

        // Child publication triggers asynchronous replacement of the parent's tool bundle.
        // Keep the first child report gated until real discovery sees both follow-up tools.
        tokio::time::timeout(support::integration_test_deadline()?, async {
            loop {
                let step = env.root_provider.live_status().expected_steps;
                let prompt = format!("eval-discover-controls-{step}");
                let call = format!("eval-discovery-{step}");
                let return_control_now = format!("eval-discovery-end-turn-{step}");
                env.root_provider.extend_script(vec![
                    prompt_step(
                        &prompt,
                        step,
                        support::tool_reply(
                            "api",
                            &call,
                            serde_json::json!({
                                "full":true,
                                "ids": ["send_message", "evaluate_agent"],
                            }),
                        ),
                    ),
                    Step::tool_output(
                        Protocol::ResponsesHttp,
                        &call,
                        "\"unavailableIds\"",
                        step + 1,
                        return_control_now_reply(&return_control_now),
                    ),
                ]);
                support::submit(&env, &root.thread.id, &prompt).await?;
                let result = support::receipt(&env.root_provider, &call)?;
                let tools = result["tools"].as_array().context("discovered controls")?;
                if ["send_message", "evaluate_agent"]
                    .into_iter()
                    .all(|id| tools.iter().any(|tool| tool["id"] == id))
                {
                    return Ok::<_, anyhow::Error>(());
                }
            }
        })
        .await
        .context("parent did not discover the new child's controls")??;

        let step = env.root_provider.live_status().expected_steps;
        env.root_provider.extend_script(vec![
            prompt_step(
                "eval-send-child-followup",
                step,
                support::program_reply(
                    "send_message",
                    "eval-send-2",
                    serde_json::json!({
                        "target": child_id,
                        "message": "eval-child-round-2",
                    }),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "eval-send-2",
                "sequence",
                step + 1,
                held_reply(&send2_done, "eval-parent-send2-done"),
            ),
        ]);
        let root_requests_before_child_completion = env.root_provider.recorded().len();
        child_round1_done.release();
        let first_child_turn = completed_turns(&env.runtime, &child_id, 1).await?;
        ensure!(
            first_child_turn.len() == 1,
            "child Round 1 did not complete as one scripted Turn: {first_child_turn:?}"
        );
        // The child's History can commit before its terminal report reaches the parent.
        // Admit the next user input only after the exact report is already in the inbox;
        // otherwise it can arrive between the send command and its tool output.
        let persistence = env
            .runtime
            .open_persistence_queue_observation(Default::default());
        let report_source = format!("studio.child:{child_id}");
        let first_turn_id = first_child_turn[0].id.as_str();
        let report_saved = tokio::time::timeout(support::integration_test_deadline()?, async {
            loop {
                if let Some(saved) = support::find_saved(&env.home, &root.thread.id).await?
                    && saved.current.state.inbox.iter().any(|row| {
                    row.sequence > saved.current.state.consumed_messages
                        && row.message.source_id == report_source
                        && serde_json::from_str::<serde_json::Value>(row.message.payload.content())
                            .is_ok_and(|report| report["turnId"] == first_turn_id)
                }) {
                    return Ok::<_, anyhow::Error>(());
                }
                ensure!(persistence.next().await?.is_some(), "persistence observation ended");
            }
        })
        .await;
        persistence.close().await?;
        report_saved.context("first child report did not reach the saved parent inbox")??;
        ensure!(
            env.root_provider.recorded().len() == root_requests_before_child_completion,
            "child report restarted the ended parent before a user follow-up"
        );
        let parent = env.runtime.thread_snapshot(&root.thread.id).await?;
        env.runtime
            .sessions()
            .submit_prompt_command(
                root.thread.id.clone(),
                SubmitPromptRequest {
                    input: StudioPromptInput {
                        session_references: Vec::new(),
                        input_id: "input-eval-send-child-followup".into(),
                        text: "eval-send-child-followup".into(),
                        attachments: vec![],
                    },
                    expected_model_route_revision: parent
                        .model_route
                        .as_ref()
                        .context("saved parent model route")?
                        .revision,
                },
            )
            .await?;
        reached(&send2_done).await?;
        let send = support::receipt(&env.root_provider, "eval-send-2")?;
        ensure!(send["target"] == child_id);
        ensure!(
            send["sequence"]
                .as_u64()
                .is_some_and(|sequence| sequence > 0)
        );

        let child_turns = completed_turns(&env.runtime, &child_id, 2).await?;
        let turn1 = &child_turns[0];
        let turn2 = &child_turns[1];
        ensure!(
            turn2.id != turn1.id,
            "expected two distinct completed Turns, got duplicate {}",
            turn1.id
        );
        ensure!(
            turn2.revision > turn1.revision,
            "shorter follow-up Turn revision {} did not advance past Turn 1 revision {}",
            turn2.revision,
            turn1.revision
        );

        env.root_provider.extend_script(vec![
            Step::agent_report_identity(
                Protocol::ResponsesHttp,
                child_id.as_str(),
                turn2.id.as_str(),
                step + 2,
                support::program_reply(
                    "evaluate_agent",
                    "eval-call-4",
                    serde_json::json!({
                        "target": child_id,
                        "evaluation": {
                        "expectedTurnId": turn2.id,
                        "expectedRevision": 0,
                        "taskCategory": "coding",
                        "outcome": "passed",
                        "quality": 5,
                        "instructionFollowing": 5,
                        "comment": "Shorter follow-up turn completed cleanly."
                        }
                    }),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "eval-call-4",
                "created",
                step + 3,
                held_reply(&evaluated_done, "eval-parent-done"),
            ),
        ]);
        send2_done.release();
        reached(&evaluated_done).await.with_context(|| {
            format!(
                "evaluate_agent call did not reach created receipt: {:?}",
                support::tool_output(&env.root_provider, "eval-call-4")
            )
        })?;
        let eval_receipt = support::receipt(&env.root_provider, "eval-call-4")?;
        ensure!(eval_receipt["write"] == "created");
        ensure!(eval_receipt["evaluation"]["turnId"] == turn2.id);
        let feed = env
            .runtime
            .open_conversation_feed(&root.thread.id, 64)
            .await?;
        env.runtime
            .synchronize_thread_observation(&root.thread.id)
            .await?;
        let evaluating = feed
            .session_meta_snapshot()
            .active_turn
            .context("parent Turn consuming evaluation")?;
        evaluated_done.release();
        tokio::time::timeout(support::integration_test_deadline()?, async {
            loop {
                if let Some(last) = feed.session_meta_snapshot().last_turn
                    && last.id == evaluating.id
                {
                    ensure!(
                        matches!(last.state, pl_studio_runtime::TurnState::Completed(_)),
                        "parent evaluation Turn did not complete: {last:?}"
                    );
                    break;
                }
                ensure!(
                    feed.next_event().await.is_some(),
                    "feed closed before the parent evaluation Turn finished"
                );
            }
            Ok::<_, anyhow::Error>(())
        })
        .await
        .context("parent evaluation Turn did not settle")??;
        feed.close().await;
        Ok(())
    }
    .await;

    spawned.release();
    child_round1_done.release();
    send2_done.release();
    evaluated_done.release();
    env.finish(result).await
}

#[tokio::test]
async fn dirty_close_is_refused_then_clean_unmerged_detached_worktree_with_gitlink_closes()
-> Result<()> {
    let spawned = ReplyStage::new();
    let child_done = ReplyStage::new();
    let report_followup = ReplyStage::new();
    let mut env = Environment::new(
        vec![
            prompt_step(
                "dirty-close-root-1",
                0,
                support::spawn_reply("dirty-spawn", "dirty-child-init"),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "dirty-spawn",
                "agentId",
                1,
                gated_return_control_now_reply(&spawned, "dirty-root-end-turn"),
            ),
            prompt_step(
                "dirty-child-report-followup",
                2,
                support::tool_reply(
                    "api",
                    "dirty-discovery",
                    serde_json::json!({"full":true, "ids": ["close_agent"]}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "dirty-discovery",
                "\"unavailableIds\"",
                3,
                held_reply(&report_followup, "dirty-discovery-held"),
            ),
        ],
        vec![prompt_step(
            "dirty-child-init",
            0,
            gated_text_reply(&child_done, "dirty-child-done", "dirty-child-done"),
        )],
    )
    .await?;

    let result = async {
        let root = env
            .start(ThreadWorkspaceMode::Worktree, "dirty-close-root-1")
            .await?;
        reached(&spawned).await?;
        reached(&child_done).await?;
        let receipt = support::receipt(&env.root_provider, "dirty-spawn")?;
        let child_id = support::child_id(&receipt)?.to_owned();
        let child_path = support::child_path(&receipt)?.to_owned();
        ensure!(!child_done.is_released(), "child report SSE tail must remain gated");
        spawned.release();
        support::completed(&env, &root.thread.id, "dirty-close-root-1").await?;
        only_completed_parent_turn(
            &env.runtime,
            &root.thread.id,
            "input-dirty-close-root-1",
        )
        .await?;
        ensure!(
            env.root_provider.recorded().len() == 2,
            "ended parent made an extra request before child completion"
        );
        submit_prompt_without_wait(
            &env.runtime,
            &root.thread.id,
            "dirty-child-report-followup",
        )
        .await?;
        reached(&report_followup).await?;
        child_done.release();
        let turns = completed_turns(&env.runtime, &child_id, 1).await?;
        ensure!(turns.len() == 1, "child terminal Turn was not completed: {turns:?}");
        env.root_provider.extend_script(vec![Step::agent_report_identity(
            Protocol::ResponsesHttp,
            child_id.clone(),
            turns[0].id.clone(),
            4,
            support::text_reply("dirty-report-consumed", "dirty-report-consumed"),
        )]);
        report_followup.release();
        support::completed(&env, &root.thread.id, "dirty-child-report-followup").await?;
        let parent_turns = completed_turns(&env.runtime, &root.thread.id, 2).await?;
        ensure!(
            parent_turns.len() == 2
                && parent_turns[0].input_id.as_deref() == Some("input-dirty-close-root-1")
                && parent_turns[1].input_id.as_deref()
                    == Some("input-dirty-child-report-followup"),
            "child report did not complete the explicit parent follow-up Turn: {parent_turns:?}"
        );
        ensure!(
            env.root_provider.recorded().len() == 5,
            "expected the two initial requests, follow-up tool cycle, and child report"
        );
        let evaluation = serde_json::json!({
            "expectedTurnId": turns.last().context("child terminal Turn")?.id,
            "expectedRevision": 0,
            "taskCategory": "coding",
            "outcome": "passed",
            "quality": 4,
            "instructionFollowing": 5,
            "comment": "The child completed the expected work."
        });
        let root_checkout = Path::new(&root.thread.workspace_path);
        let root_head = git(root_checkout, &["rev-parse", "HEAD"])?;
        let project_head = git(&env.repo, &["rev-parse", "HEAD"])?;
        let base = git(&child_path, &["rev-parse", "HEAD"])?;
        ensure!(git(&child_path, &["branch", "--show-current"])?.is_empty());
        std::fs::write(
            child_path.join(".gitmodules"),
            "[submodule \"dep\"]\n\tpath = dep\n\turl = ./not-fetched\n",
        )?;
        git(&child_path, &["add", ".gitmodules"])?;
        git(
            &child_path,
            &["update-index", "--add", "--cacheinfo", &format!("160000,{base},dep")],
        )?;
        git(&child_path, &["commit", "-m", "child-only gitlink"])?;
        let child_head = git(&child_path, &["rev-parse", "HEAD"])?;
        ensure!(child_head != root_head && child_head != project_head);
        ensure!(git(&child_path, &["ls-tree", "HEAD", "dep"])? == format!("160000 commit {base}\tdep"));
        let submodule_dir = child_path.join("dep");
        std::fs::create_dir_all(&submodule_dir)?;
        ensure!(std::fs::read_dir(&submodule_dir)?.next().is_none());
        ensure!(git(&child_path, &["status", "--porcelain"])?.is_empty());

        let untracked = child_path.join("untracked.txt");
        std::fs::write(&untracked, "preserve this during the first close\n")?;
        let close_step = env.root_provider.live_status().expected_steps;
        env.root_provider.extend_script(vec![
            prompt_step(
                "close-non-force",
                close_step,
                blocked_close_reply("close-call-1", &child_id, Some(&evaluation)),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "close-call-1",
                &child_id,
                close_step + 1,
                support::text_reply("non-force-done", "non-force-done"),
            ),
        ]);
        support::submit(&env, &root.thread.id, "close-non-force").await?;
        let parent_turns = completed_turns(&env.runtime, &root.thread.id, 3).await?;
        ensure!(
            parent_turns.len() == 3
                && parent_turns[0].input_id.as_deref() == Some("input-dirty-close-root-1")
                && parent_turns[1].input_id.as_deref()
                    == Some("input-dirty-child-report-followup")
                && parent_turns[2].input_id.as_deref() == Some("input-close-non-force"),
            "dirty close follow-up did not complete the expected parent Turn sequence: {parent_turns:?}"
        );

        ensure!(
            env.runtime.sessions().read_thread(&child_id).await?.status == pl_studio_runtime::ThreadStatus::Idle,
            "admission refusal must leave the child idle, with no close intent"
        );
        ensure!(
            !env.runtime.recovery_issues().iter()
                .any(|issue| issue.id == format!("agent-close:{child_id}")),
            "admission refusal created a close recovery issue"
        );
        ensure!(std::fs::read_to_string(&untracked)? == "preserve this during the first close\n");

        std::fs::remove_file(&untracked)?;
        ensure!(git(&child_path, &["status", "--porcelain"])?.is_empty());
        ensure!(git(&child_path, &["rev-parse", "HEAD"])? == child_head);
        env.root_provider.extend_script(vec![
            prompt_step(
                "close-clean-unmerged",
                close_step + 2,
                support::tool_reply(
                    "run_code",
                    "close-call-2",
                    serde_json::json!({"input": format!(
                        r#"local closed = tools.close_agent{{target={}, evaluation=json.decode({})}}
assert(closed.evaluation.write == "created" and closed.evaluation.evaluation.revision == 1)
assert(#closed.agents == 1 and closed.agents[1].executionClosed
  and closed.agents[1].worktreeCleanup.kind == "removed", json.encode(closed))
return closed"#,
                        pl_provider_fixture::lua_string(&child_id),
                        pl_provider_fixture::lua_string(&evaluation.to_string()),
                    )}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "close-call-2",
                &child_id,
                close_step + 3,
                support::text_reply("clean-close-done", "clean-close-done"),
            ),
        ]);
        support::submit(&env, &root.thread.id, "close-clean-unmerged").await?;

        let closed_thread = env.runtime.sessions().read_thread(&child_id).await?;
        ensure!(
            closed_thread.status == pl_studio_runtime::ThreadStatus::Closed,
            "expected Closed without integrating child HEAD, got {:?}",
            closed_thread.status
        );
        let observation = env.runtime.open_agent_directory_observation(Default::default());
        let dir_after_close = observation
            .next()
            .await?
            .context("agent directory baseline")?
            .value
            .state
            .value()
            .cloned()
            .context("agent directory value")?;
        observation.close().await?;
        let child_dir_closed = dir_after_close
            .agents
            .iter()
            .find(|entry| entry.agent_id == child_id)
            .context("closed child entry in directory")?;
        ensure!(
            matches!(
                &child_dir_closed.activity,
                pl_studio_runtime::StudioAgentActivity::Native {
                    state: pl_studio_runtime::AgentState::Closed(_),
                    execution: None,
                    can_stop: false,
                    ..
                }
            ),
            "unexpected Closed directory entry: {:?}",
            child_dir_closed.activity
        );
        ensure!(
            !env.runtime
                .recovery_issues()
                .iter()
                .any(|issue| issue.id == format!("agent-close:{child_id}")),
            "Closed must clear live agent-close recovery issue"
        );
        ensure!(!child_path.exists(), "worktree directory must be removed");
        ensure!(git(root_checkout, &["rev-parse", "HEAD"])? == root_head);
        ensure!(git(&env.repo, &["rev-parse", "HEAD"])? == project_head);
        ensure!(
            !git(&env.repo, &["worktree", "list", "--porcelain"])?.contains(&child_id),
            "git worktree registration must be removed"
        );
        ensure!(
            !public_history(&env.runtime, &child_id).await?.is_empty(),
            "read-only child history must remain accessible after Closed"
        );
        Ok(())
    }
    .await;

    spawned.release();
    child_done.release();
    report_followup.release();
    env.finish(result).await
}

#[tokio::test]
async fn cold_startup_resumes_unfinished_agent_close_without_resident_session() -> Result<()> {
    let spawned = ReplyStage::new();
    let child_done = ReplyStage::new();
    let report_followup = ReplyStage::new();
    let mut env = Environment::new(
        vec![
            prompt_step(
                "cold-close-root-1",
                0,
                support::spawn_reply("cold-close-spawn", "cold-close-child-init"),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "cold-close-spawn",
                "agentId",
                1,
                gated_return_control_now_reply(&spawned, "cold-close-end-turn"),
            ),
            prompt_step(
                "cold-close-child-report-followup",
                2,
                support::tool_reply(
                    "api",
                    "cold-close-discovery",
                    serde_json::json!({"full":true, "ids": ["close_agent"]}),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "cold-close-discovery",
                "\"unavailableIds\"",
                3,
                held_reply(&report_followup, "cold-close-discovery-held"),
            ),
        ],
        vec![prompt_step(
            "cold-close-child-init",
            0,
            gated_text_reply(
                &child_done,
                "cold-close-child-done",
                "cold-close-child-done",
            ),
        )],
    )
    .await?;

    let result = async {
        let root = env
            .start(ThreadWorkspaceMode::Worktree, "cold-close-root-1")
            .await?;
        reached(&spawned).await?;
        reached(&child_done).await?;
        let receipt = support::receipt(&env.root_provider, "cold-close-spawn")?;
        let child_id = support::child_id(&receipt)?.to_owned();
        let child_path = support::child_path(&receipt)?.to_owned();
        ensure!(
            !child_done.is_released(),
            "child report SSE tail must remain gated"
        );
        spawned.release();
        support::completed(&env, &root.thread.id, "cold-close-root-1").await?;
        only_completed_parent_turn(&env.runtime, &root.thread.id, "input-cold-close-root-1")
            .await?;
        ensure!(env.root_provider.recorded().len() == 2);
        submit_prompt_without_wait(
            &env.runtime,
            &root.thread.id,
            "cold-close-child-report-followup",
        )
        .await?;
        reached(&report_followup).await?;
        child_done.release();
        let child_turns = completed_turns(&env.runtime, &child_id, 1).await?;
        ensure!(child_turns.len() == 1);
        env.root_provider.extend_script(vec![Step::agent_report_identity(
            Protocol::ResponsesHttp,
            child_id.clone(),
            child_turns[0].id.clone(),
            4,
            support::text_reply("cold-report-consumed", "cold-report-consumed"),
        )]);
        report_followup.release();
        support::completed(&env, &root.thread.id, "cold-close-child-report-followup").await?;
        let parent_turns = completed_turns(&env.runtime, &root.thread.id, 2).await?;
        ensure!(
            parent_turns.len() == 2
                && parent_turns[0].input_id.as_deref() == Some("input-cold-close-root-1")
                && parent_turns[1].input_id.as_deref()
                    == Some("input-cold-close-child-report-followup"),
            "child report did not complete the explicit parent follow-up Turn"
        );
        ensure!(
            env.root_provider.recorded().len() == 5,
            "expected the two initial requests, follow-up tool cycle, and child report"
        );
        let root_checkout = Path::new(&root.thread.workspace_path);
        let root_head = git(root_checkout, &["rev-parse", "HEAD"])?;
        git(&child_path, &["commit", "--allow-empty", "-m", "unmerged before close recovery"])?;
        ensure!(git(&child_path, &["rev-parse", "HEAD"])? != root_head);
        ensure!(git(&child_path, &["status", "--porcelain"])?.is_empty());
        git(&env.repo, &["worktree", "lock", child_path.to_str().context("checkout path")?])?;
        let close_step = env.root_provider.live_status().expected_steps;
        env.root_provider.extend_script(vec![
            prompt_step(
                "cold-close-attempt",
                close_step,
                blocked_close_reply("cold-close-call-1", &child_id, None),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "cold-close-call-1",
                &child_id,
                close_step + 1,
                support::text_reply("cold-close-attempt-done", "cold-close-attempt-done"),
            ),
        ]);
        support::submit(&env, &root.thread.id, "cold-close-attempt").await?;
        let parent_turns = completed_turns(&env.runtime, &root.thread.id, 3).await?;
        ensure!(
            parent_turns.len() == 3
                && parent_turns[0].input_id.as_deref() == Some("input-cold-close-root-1")
                && parent_turns[1].input_id.as_deref()
                    == Some("input-cold-close-child-report-followup")
                && parent_turns[2].input_id.as_deref() == Some("input-cold-close-attempt"),
            "cold close follow-up did not complete the expected parent Turn sequence: {parent_turns:?}"
        );
        ensure!(
            env.runtime.sessions().read_thread(&child_id).await?.status
                == pl_studio_runtime::ThreadStatus::CloseFailed
        );
        ensure!(child_path.exists());

        env.runtime.shutdown_runtime().await?;
        git(&env.repo, &["worktree", "unlock", child_path.to_str().context("checkout path")?])?;
        env.runtime = Box::pin(pl_studio_runtime::StudioRuntime::initialize(
            Environment::options(&env.home),
        ))
        .await?;
        recovery_ready(&env.runtime).await?;

        ensure!(
            env.runtime.sessions().read_thread(&child_id).await?.status
                == pl_studio_runtime::ThreadStatus::Closed,
            "cold startup must materialize session and finish pending child close"
        );
        ensure!(
            !env.runtime
                .recovery_issues()
                .iter()
                .any(|issue| issue.id == format!("agent-close:{child_id}"))
        );
        ensure!(!child_path.exists());
        ensure!(git(root_checkout, &["rev-parse", "HEAD"])? == root_head);
        ensure!(
            !git(&env.repo, &["worktree", "list", "--porcelain"])?.contains(&child_id),
            "cold retry must remove the exact Git registration"
        );
        ensure!(!public_history(&env.runtime, &child_id).await?.is_empty());
        ensure!(
            env.root_provider.recorded().len() == close_step + 2,
            "cold recovery resumed model execution after restarting the runtime"
        );
        Ok(())
    }
    .await;

    spawned.release();
    child_done.release();
    report_followup.release();
    env.finish(result).await
}

fn blocked_close_reply(
    call: &str,
    child_id: &str,
    evaluation: Option<&serde_json::Value>,
) -> pl_provider_fixture::Reply {
    let (payload, probe, assert_failure) = match evaluation {
        Some(evaluation) => (
            serde_json::json!({"target": child_id, "evaluation": evaluation}),
            r#"local old_ok = pcall(tools.close_agent, {target=args.target, skipEvaluation=true})
assert(not old_ok, "legacy skipEvaluation input must be rejected")"#,
            r#"assert(not err.output and string.find(err.message, "uncommitted or untracked changes", 1, true), json.encode(err))"#,
        ),
        None => (
            serde_json::json!({"target": child_id}),
            "",
            r#"assert(err.output and err.output.agents[1].executionClosed, json.encode(err))"#,
        ),
    };
    support::tool_reply(
        "run_code",
        call,
        serde_json::json!({"input": format!(
            r#"--! wake_ms=-1
local args = json.decode({})
{probe}
local ok, err = pcall(tools.close_agent, args)
assert(not ok, "close unexpectedly succeeded")
{assert_failure}
return args.target"#,
            pl_provider_fixture::lua_string(&payload.to_string()),
        )}),
    )
}

#[tokio::test]
async fn idle_child_and_host_shutdown_preserve_worktree_and_never_publish_close() -> Result<()> {
    let spawned = ReplyStage::new();
    let child_done = ReplyStage::new();
    let report_followup = ReplyStage::new();
    let mut env = Environment::new(
        vec![
            prompt_step(
                "idle-preserve-root-1",
                0,
                support::spawn_reply("idle-spawn", "idle-child-init"),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "idle-spawn",
                "agentId",
                1,
                gated_return_control_now_reply(&spawned, "idle-end-turn"),
            ),
            prompt_step(
                "idle-child-report-followup",
                2,
                support::tool_reply(
                    "api",
                    "idle-discovery",
                    serde_json::json!({
                        "full":true,
                        "ids": ["send_message", "close_agent"],
                    }),
                ),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "idle-discovery",
                "\"unavailableIds\"",
                3,
                held_reply(&report_followup, "idle-discovery-held"),
            ),
        ],
        vec![prompt_step(
            "idle-child-init",
            0,
            gated_text_reply(&child_done, "idle-child-done", "idle-child-done"),
        )],
    )
    .await?;

    let result = async {
        let root = env
            .start(ThreadWorkspaceMode::Worktree, "idle-preserve-root-1")
            .await?;
        reached(&spawned).await?;
        reached(&child_done).await?;
        let receipt = support::receipt(&env.root_provider, "idle-spawn")?;
        let child_id = support::child_id(&receipt)?.to_owned();
        let child_path = support::child_path(&receipt)?.to_owned();
        ensure!(
            !child_done.is_released(),
            "child report SSE tail must remain gated"
        );
        spawned.release();
        support::completed(&env, &root.thread.id, "idle-preserve-root-1").await?;
        only_completed_parent_turn(&env.runtime, &root.thread.id, "input-idle-preserve-root-1")
            .await?;
        ensure!(env.root_provider.recorded().len() == 2);
        submit_prompt_without_wait(&env.runtime, &root.thread.id, "idle-child-report-followup")
            .await?;
        reached(&report_followup).await?;
        child_done.release();
        let child_turns = completed_turns(&env.runtime, &child_id, 1).await?;
        ensure!(child_turns.len() == 1);
        env.root_provider
            .extend_script(vec![Step::agent_report_identity(
                Protocol::ResponsesHttp,
                child_id.clone(),
                child_turns[0].id.clone(),
                4,
                support::text_reply("idle-report-consumed", "idle-report-consumed"),
            )]);
        report_followup.release();
        support::completed(&env, &root.thread.id, "idle-child-report-followup").await?;
        let parent_turns = completed_turns(&env.runtime, &root.thread.id, 2).await?;
        ensure!(
            parent_turns.len() == 2
                && parent_turns[0].input_id.as_deref() == Some("input-idle-preserve-root-1")
                && parent_turns[1].input_id.as_deref() == Some("input-idle-child-report-followup"),
            "explicit follow-up did not consume the idle child report"
        );

        ensure!(
            env.runtime.sessions().read_thread(&child_id).await?.status
                == pl_studio_runtime::ThreadStatus::Idle
        );
        ensure!(child_path.exists());

        env.restart().await?;
        recovery_ready(&env.runtime).await?;

        ensure!(
            env.runtime.sessions().read_thread(&child_id).await?.status
                == pl_studio_runtime::ThreadStatus::Idle,
            "host shutdown Preserve + restart must never transition an Idle child to Closing/Closed"
        );
        ensure!(child_path.exists(), "Idle child worktree must be preserved");
        ensure!(
            !env.runtime
                .recovery_issues()
                .iter()
                .any(|issue| issue.id == format!("agent-close:{child_id}"))
        );
        ensure!(
            env.root_provider.recorded().len() == 5,
            "idle-child recovery resumed model execution"
        );
        ensure!(!public_history(&env.runtime, &child_id).await?.is_empty());
        Ok(())
    }
    .await;

    spawned.release();
    child_done.release();
    report_followup.release();
    env.finish(result).await
}

#[tokio::test]
async fn automatic_dispatch_can_join_the_report_or_continue_independent_work() -> Result<()> {
    use pl_studio_runtime::DelegationMode;
    for parallel in [false, true] {
        let child = ReplyStage::new();
        let parent = ReplyStage::new();
        let mut args = serde_json::json!({
            "profileId":support::EXECUTOR,
            "modelSelection":{"accountId":"child-fixture","modelId":support::MODEL},
            "taskSummary":"Verify the handoff", "message":"held-child"
        });
        if parallel {
            args["parallel"] = true.into();
        }
        let env = Environment::new(
            vec![
                prompt_step(
                    "handoff",
                    0,
                    support::program_reply("spawn_agent", "dispatch", args),
                ),
                Step::tool_output(
                    Protocol::ResponsesHttp,
                    "dispatch",
                    "runRef",
                    1,
                    if parallel {
                        gated_return_control_now_reply(&parent, "end")
                    } else {
                        support::text_reply("accepted", "end")
                    },
                ),
            ],
            vec![prompt_step(
                "held-child",
                0,
                gated_text_reply(&child, "worker-handoff-proof", "child-response"),
            )],
        )
        .await?;
        let result = async {
            let root = env
                .start_with_delegation(
                    ThreadWorkspaceMode::Local,
                    "handoff",
                    DelegationMode::Automatic,
                )
                .await?;
            reached(&child).await?;
            if parallel {
                reached(&parent).await?;
                parent.release();
            } else {
                // Release only after the receipt has reached the durable Inbox. A request
                // for the receipt alone must not be able to consume the second fixture step.
                tokio::time::timeout(support::integration_test_deadline()?, async {
                    loop {
                        ensure!(
                            env.root_provider.recorded().len() == 1,
                            "parent requested a receipt-only step"
                        );
                        if support::find_saved(&env.home, &root.thread.id)
                            .await?
                            .is_some_and(|s| {
                                s.current.state.inbox.iter().any(|r| r.is_task_completion())
                            })
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Ok::<_, anyhow::Error>(())
                })
                .await??;
                child.release();
            }
            completed_prompt(&env.runtime, &root.thread.id, "handoff").await?;
            let requests = env.root_provider.recorded();
            ensure!(requests.len() == 2);
            ensure!(
                requests[1]
                    .body
                    .to_string()
                    .contains("worker-handoff-proof")
                    != parallel
            );
            Ok(())
        }
        .await;
        child.release();
        parent.release();
        env.finish(result).await?;
    }
    Ok(())
}

#[tokio::test]
async fn rejected_model_pair_and_fork_leave_no_member_before_retry() -> Result<()> {
    let args = serde_json::json!({
        "profileId":"executor",
        "modelSelection":{"accountId":"child-fixture","modelId":support::MODEL},
        "taskSummary":"Test handoff", "message":"isolated child"
    });
    let mut mismatch = args.clone();
    mismatch["modelSelection"]["modelId"] = "other-account-only".into();
    let mut fork = args.clone();
    fork["handoff"] = serde_json::json!({"context":"fork"});
    let env = Environment::new(
        vec![
            prompt_step(
                "isolated handoff",
                0,
                support::program_error_reply("spawn_agent", "mismatch", mismatch),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "mismatch",
                "accountId and a nested modelId from the same list_delegation_models account",
                1,
                support::program_error_reply("spawn_agent", "incompatible", fork),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "incompatible",
                "omit handoff.context",
                2,
                support::program_reply("spawn_agent", "corrected", args),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "corrected",
                "runRef",
                3,
                support::program_reply("list_agents", "after-retry", serde_json::json!({})),
            ),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "after-retry",
                "id",
                4,
                support::text_reply("done", "end"),
            ),
        ],
        vec![prompt_step(
            "isolated child",
            0,
            support::text_reply("child done", "child"),
        )],
    )
    .await?;
    let result = async {
        let root = env
            .start_with_delegation(
                ThreadWorkspaceMode::Local,
                "isolated handoff",
                pl_studio_runtime::DelegationMode::Automatic,
            )
            .await?;
        completed_prompt(&env.runtime, &root.thread.id, "isolated handoff").await?;
        let agents = support::receipt(&env.root_provider, "after-retry")?;
        ensure!(
            agents.as_array().is_some_and(|members| members.len() == 2),
            "{agents}"
        );
        ensure!(env.child_provider.recorded().len() == 1);
        Ok(())
    }
    .await;
    env.finish(result).await
}
