use super::*;
use futures::FutureExt;
use pl_studio_protocol::StudioAgentActivity;
use pl_studio_storage::agent_close::AgentCloseRecord;
use pl_tool::collaboration::control::AgentWorktreeCleanup;

#[tokio::test]
async fn cold_scheduling_checks_identity_and_cannot_overwrite_a_live_observer() -> Result<()> {
    let root = row("root", "p1", 1);
    let (_temp, events) = fixture(vec![root.clone()], vec![]).await?;
    let before = events.read_agent_directory().await;
    let snapshot = any_agent::thread::ThreadSnapshot {
        continuation: Some(any_agent::thread::ContinuationPoint {
            id: "point-1".into(),
            source_turn_id: None,
            reason: None,
            created_at: 1,
        }),
        ..Default::default()
    };
    events.publish_cold_agent_scheduling(
        "other-session",
        &root.agent_id,
        &root.thread_id,
        &snapshot,
    )?;
    events.publish_cold_agent_scheduling(
        &root.session_id,
        "other-agent",
        &root.thread_id,
        &snapshot,
    )?;
    assert_eq!(events.read_agent_directory().await, before);
    events.publish_cold_agent_scheduling(
        &root.session_id,
        &root.agent_id,
        &root.thread_id,
        &snapshot,
    )?;
    let awaiting = events.read_agent_directory().await;
    assert!(matches!(
        entries(&awaiting)[0].activity,
        StudioAgentActivity::Native {
            awaiting_scheduling: true,
            execution: None,
            can_stop: false,
            ..
        }
    ));
    assert_eq!(awaiting.state.revision(), before.state.revision() + 1);
    events.publish_cold_agent_scheduling(
        &root.session_id,
        &root.agent_id,
        &root.thread_id,
        &snapshot,
    )?;
    assert_eq!(events.read_agent_directory().await, awaiting);
    events.begin_native_observation(&root.thread_id).unwrap();
    let live = events.read_agent_directory().await;
    events.publish_cold_agent_scheduling(
        &root.session_id,
        &root.agent_id,
        &root.thread_id,
        &snapshot,
    )?;
    assert_eq!(events.read_agent_directory().await, live);
    events.writer.shutdown().await?;
    Ok(())
}

fn acp(mut row: SessionDirectoryRow) -> SessionDirectoryRow {
    row.mode = None;
    row.backend = pl_studio_protocol::AgentBackend::Acp {
        reference: pl_studio_protocol::AcpSessionReference {
            account_id: "account".into(),
            acp_session_id: format!("external-{}", row.agent_id),
            cwd: "/workspace/project".into(),
        },
    };
    row
}

fn entries(state: &StudioAgentDirectoryState) -> &[StudioAgentDirectoryEntry] {
    &state
        .state
        .value()
        .expect("published agent directory")
        .agents
}

#[tokio::test]
async fn native_observation_replacement_preserves_only_same_member_summary() -> Result<()> {
    let root = row("root", "p1", 1);
    let (_temp, events) = fixture(vec![root.clone()], vec![]).await?;
    let mut changes = events.subscribe_agent_directory();
    let old = events.begin_native_observation(&root.thread_id).unwrap();
    let mut old_snapshot = any_agent::thread::ThreadSnapshot {
        observation_revision: 10,
        execution: Some(any_agent::thread::ActiveExecution {
            id: "old-execution".into(),
            phase: any_agent::thread::ExecutionPhase::Preparing,
            turn_id: None,
        }),
        ..Default::default()
    };
    events.patch_thread_runtime(
        Some(&old),
        ThreadStatus::Idle,
        1,
        &old_snapshot,
        Some(Some("confirmed summary".into())),
    )?;
    let confirmed = events.read_agent_directory().await;
    assert_eq!(
        entries(&confirmed)[0].summary.as_deref(),
        Some("confirmed summary")
    );
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));

    let current = events.begin_native_observation(&root.thread_id).unwrap();
    let replaced = events.read_agent_directory().await;
    assert_ne!(old, current);
    assert_eq!(
        entries(&replaced)[0].summary.as_deref(),
        Some("confirmed summary"),
        "replacing an observer must retain the same member's confirmed summary"
    );
    assert!(
        matches!(
            entries(&replaced)[0].activity,
            StudioAgentActivity::Native {
                execution: None,
                can_stop: false,
                ..
            }
        ),
        "the prior execution must not become a new-generation fact"
    );
    assert_eq!(replaced.state.revision(), confirmed.state.revision() + 1);
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));

    old_snapshot.observation_revision = u64::MAX;
    assert!(
        events
            .patch_thread_runtime(
                Some(&old),
                ThreadStatus::Running,
                99,
                &old_snapshot,
                Some(Some("late old summary".into())),
            )?
            .is_none(),
        "a larger revision cannot restore the revoked token"
    );
    assert_eq!(events.read_agent_directory().await, replaced);
    assert!(changes.changed().now_or_never().is_none());

    let early = any_agent::thread::ThreadSnapshot {
        observation_revision: 1,
        ..Default::default()
    };
    assert!(
        events
            .patch_thread_runtime(Some(&current), ThreadStatus::Idle, 1, &early, None)?
            .is_some()
    );
    assert_eq!(
        events.read_agent_directory().await,
        replaced,
        "an early publication has no new summary and must preserve the confirmed value"
    );
    assert!(changes.changed().now_or_never().is_none());
    events.patch_thread_runtime(Some(&current), ThreadStatus::Idle, 1, &early, Some(None))?;
    let cleared = events.read_agent_directory().await;
    assert_eq!(entries(&cleared)[0].summary, None);
    assert_eq!(cleared.state.revision(), replaced.state.revision() + 1);
    assert_eq!(
        entries(&cleared)[0].activity,
        entries(&replaced)[0].activity
    );
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    events.patch_thread_runtime(
        Some(&current),
        ThreadStatus::Idle,
        1,
        &early,
        Some(Some("retained idle summary".into())),
    )?;
    let idle = events.read_agent_directory().await;
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    let next = events.begin_native_observation(&root.thread_id).unwrap();
    assert_ne!(current, next);
    assert_eq!(
        events.read_agent_directory().await,
        idle,
        "an observer-only change must not clear the idle summary or advance the directory revision"
    );
    assert!(changes.changed().now_or_never().is_none());
    events.writer.shutdown().await?;

    Ok(())
}

#[tokio::test]
async fn summary_is_invalidated_by_identity_backend_and_removal() -> Result<()> {
    let root = row("root", "p1", 1);
    let early = any_agent::thread::ThreadSnapshot {
        observation_revision: 1,
        ..Default::default()
    };
    for transition in ["identity", "backend", "removal"] {
        let (_temp, events) = fixture(vec![root.clone()], vec![]).await?;
        let old = events.begin_native_observation(&root.thread_id).unwrap();
        events.patch_thread_runtime(
            Some(&old),
            ThreadStatus::Idle,
            1,
            &early,
            Some(Some("previous member summary".into())),
        )?;
        assert_eq!(
            entries(&events.read_agent_directory().await)[0]
                .summary
                .as_deref(),
            Some("previous member summary"),
            "{transition} starts with a real summary"
        );
        let mut next = root.clone();
        match transition {
            "identity" => next.thread_id = "replacement-thread".into(),
            "backend" => {
                events
                    .apply_thread_delta(vec![acp(root.clone())], vec![])
                    .await?;
                let external = events.read_agent_directory().await;
                assert_eq!(entries(&external)[0].summary, None);
                assert!(events.begin_native_observation(&root.thread_id).is_none());
            }
            "removal" => {
                events
                    .apply_thread_delta(vec![], vec![root.thread_id.clone()])
                    .await?;
                assert!(entries(&events.read_agent_directory().await).is_empty());
            }
            _ => unreachable!(),
        }
        events
            .apply_thread_delta(vec![next.clone()], vec![])
            .await?;
        let current = events.begin_native_observation(&next.thread_id).unwrap();
        assert_ne!(old, current);
        let fresh = events.read_agent_directory().await;
        assert_eq!(
            entries(&fresh)[0].summary,
            None,
            "{transition} must not inherit a summary"
        );
        assert!(
            events
                .patch_thread_runtime(
                    Some(&old),
                    ThreadStatus::Running,
                    99,
                    &early,
                    Some(Some("late old summary".into()))
                )?
                .is_none()
        );
        assert_eq!(events.read_agent_directory().await, fresh);
        events.writer.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn cold_roots_and_children_preserve_backend_and_distinct_identities() -> Result<()> {
    let mut native = row("native-thread", "p1", 1);
    native.session_id = "native-session".into();
    native.agent_id = "native-agent".into();
    let mut external = acp(row("acp-thread", "p1", 2));
    external.session_id = "acp-session".into();
    external.agent_id = "acp-agent".into();
    let mut acp_child = acp(row("acp-child-thread", "p1", 3));
    acp_child.session_id = native.session_id.clone();
    acp_child.agent_id = "acp-child-agent".into();
    acp_child.parent_agent_id = Some(native.agent_id.clone());
    let mut native_child = row("native-child-thread", "p1", 4);
    native_child.session_id = external.session_id.clone();
    native_child.agent_id = "native-child-agent".into();
    native_child.parent_agent_id = Some(external.agent_id.clone());
    let rows = vec![native, external, acp_child, native_child];
    let (_temp, events) = fixture(rows.clone(), vec![]).await?;
    let baseline = events.read_agent_directory().await;
    assert_eq!(entries(&baseline).len(), rows.len());
    for expected in rows {
        let actual = entries(&baseline)
            .iter()
            .find(|agent| agent.agent_id == expected.agent_id)
            .unwrap();
        assert_eq!(actual.session_id, expected.session_id);
        assert_eq!(actual.thread_id, expected.thread_id);
        assert_eq!(actual.parent_agent_id, expected.parent_agent_id);
        assert_ne!(actual.agent_id, actual.session_id);
        assert_ne!(actual.agent_id, actual.thread_id);
        assert_ne!(actual.session_id, actual.thread_id);
        let json = serde_json::to_value(actual)?;
        match expected.backend {
            pl_studio_protocol::AgentBackend::Native { .. } => {
                assert!(matches!(
                    actual.activity,
                    StudioAgentActivity::Native {
                        state: pl_studio_protocol::AgentState::Idle(_),
                        execution: None,
                        can_stop: false,
                        awaiting_scheduling: false,
                    }
                ));
                assert_eq!(json["activity"]["kind"], "native");
            }
            pl_studio_protocol::AgentBackend::Acp { .. } => {
                assert_eq!(
                    actual.activity,
                    StudioAgentActivity::Acp {
                        explicitly_closed: false,
                        close_status: None,
                    }
                );
                assert_eq!(
                    json["activity"],
                    serde_json::json!({"kind":"acp", "explicitlyClosed":false})
                );
                assert!(events.begin_native_observation(&actual.thread_id).is_none());
            }
        }
        assert!(json.get("state").is_none());
        assert!(json.get("execution").is_none());
        assert_eq!(
            serde_json::from_value::<StudioAgentDirectoryEntry>(json)?,
            *actual
        );
    }
    events.writer.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn acp_only_directory_add_close_ack_and_delete_publish_actual_changes() -> Result<()> {
    let root = acp(row("root", "p1", 1));
    let (_temp, events) = fixture(vec![root.clone()], vec![]).await?;
    let mut changes = events.subscribe_agent_directory();
    let before = events.read_agent_directory().await;
    let mut child = acp(row("child-thread", "p1", 2));
    child.session_id = root.session_id.clone();
    child.agent_id = "child-agent".into();
    child.parent_agent_id = Some(root.agent_id.clone());
    events
        .commit_directory(DirectoryDelta {
            agent_upserts: vec![agent_from_row(&child)],
            ..Default::default()
        })
        .await?;
    let added = events.read_agent_directory().await;
    assert_eq!(added.state.revision(), before.state.revision() + 1);
    assert_eq!(entries(&added).len(), 2);
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    events
        .commit_directory(DirectoryDelta {
            agent_upserts: vec![agent_from_row(&child)],
            ..Default::default()
        })
        .await?;
    assert_eq!(events.read_agent_directory().await, added);
    assert!(changes.changed().now_or_never().is_none());
    let mut close = AgentCloseRecord {
        agent_id: child.thread_id.clone(),
        parent_id: root.thread_id.clone(),
        root_id: root.session_id.clone(),
        workspace_id: "p1".into(),
        revision: 1,
        force: false,
        worktree: None,
        git: None,
        execution_closed: false,
        worktree_cleanup: AgentWorktreeCleanup::Pending,
        error: None,
    };
    events
        .store
        .save_agent_close(&close, crate::directory_state::test_support::validate_lease)
        .await?;
    events.commit_explicit_close(&child.thread_id).await?;
    let intent = events.read_agent_directory().await;
    assert_eq!(intent.state.revision(), added.state.revision() + 1);
    assert_eq!(
        entries(&intent)
            .iter()
            .find(|entry| entry.agent_id == child.agent_id)
            .unwrap()
            .activity,
        StudioAgentActivity::Acp {
            explicitly_closed: true,
            close_status: Some(ThreadStatus::Closing),
        }
    );
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    // Completion ACK is a different close-owner fact; it does not change ACP directory intent.
    close.execution_closed = true;
    close.changed()?;
    events
        .store
        .save_agent_close(&close, crate::directory_state::test_support::validate_lease)
        .await?;
    events.commit_explicit_close(&child.thread_id).await?;
    assert_eq!(events.read_agent_directory().await, intent);
    assert!(changes.changed().now_or_never().is_none());
    close.worktree_cleanup = AgentWorktreeCleanup::NotApplicable;
    close.changed()?;
    events
        .store
        .save_agent_close(&close, crate::directory_state::test_support::validate_lease)
        .await?;
    events.commit_explicit_close(&child.thread_id).await?;
    let completed = events.read_agent_directory().await;
    assert_eq!(completed.state.revision(), intent.state.revision() + 1);
    let entry = entries(&completed)
        .iter()
        .find(|entry| entry.agent_id == child.agent_id)
        .unwrap();
    assert_eq!(
        serde_json::to_value(&entry.activity)?["closeStatus"],
        "closed"
    );
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    events.writer.flush().await?;
    events
        .commit_directory(DirectoryDelta::delete_threads(vec![
            child.thread_id.clone(),
        ]))
        .await?;
    let removed = events.read_agent_directory().await;
    assert_eq!(removed.state.revision(), completed.state.revision() + 1);
    assert_eq!(entries(&removed).len(), 1);
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    events.writer.flush().await?;
    events
        .commit_directory(DirectoryDelta::delete_threads(vec![root.thread_id]))
        .await?;
    let empty = events.read_agent_directory().await;
    assert_eq!(empty.state.revision(), removed.state.revision() + 1);
    assert!(entries(&empty).is_empty());
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    events.writer.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn native_hot_facts_keep_current_metadata_and_deduplicate_identical_projection() -> Result<()>
{
    let root = row("root", "p1", 1);
    let (_temp, events) = fixture(vec![root.clone()], vec![]).await?;
    let mut changes = events.subscribe_agent_directory();
    let initial = events.read_agent_directory().await;
    let observation = events.begin_native_observation(&root.thread_id).unwrap();
    let snapshot = running_snapshot();
    events.patch_thread_runtime(
        Some(&observation),
        ThreadStatus::Idle,
        10,
        &snapshot,
        Some(Some("summary".into())),
    )?;
    let active = events.read_agent_directory().await;
    assert_eq!(active.state.revision(), initial.state.revision() + 1);
    assert!(
        matches!(&entries(&active)[0].activity, StudioAgentActivity::Native { state: pl_studio_protocol::AgentState::Running(_), execution: Some(execution), can_stop: true, .. }
        if execution.id() == "execution:1" && execution.phase() == pl_studio_protocol::AgentExecutionPhase::Running)
    );
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    let (session, mut agent) = events.directory_facts(&root.thread_id).unwrap();
    let mut renamed = session.clone();
    renamed.title = "Renamed by current directory".into();
    renamed.delegation_preference = pl_studio_protocol::DelegationPreference::Fast;
    agent.role = "renamed-profile".into();
    let route = pl_studio_protocol::NewThreadModelRoute {
        account_id: "new-account".into(),
        model_id: "new-model".into(),
        effort: None,
    };
    let pl_studio_protocol::AgentBackend::Native { config, .. } = &mut agent.backend else {
        unreachable!()
    };
    config.route = Some(route.clone());
    events
        .commit_directory(DirectoryDelta {
            session_upserts: vec![renamed],
            agent_upserts: vec![agent],
            ..Default::default()
        })
        .await?;
    let renamed = events.read_agent_directory().await;
    assert_eq!(entries(&renamed)[0].task, "Renamed by current directory");
    assert_eq!(entries(&renamed)[0].role, "renamed-profile");
    assert_eq!(entries(&renamed)[0].frozen_model, Some(route));
    assert_eq!(
        entries(&renamed)[0].delegation_preference,
        pl_studio_protocol::DelegationPreference::Fast
    );
    assert_eq!(entries(&renamed)[0].activity, entries(&active)[0].activity);
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    events.patch_thread_runtime(
        Some(&observation),
        ThreadStatus::Idle,
        10,
        &snapshot,
        Some(Some("summary".into())),
    )?;
    events.patch_thread_runtime(Some(&observation), ThreadStatus::Idle, 10, &snapshot, None)?;
    assert_eq!(events.read_agent_directory().await, renamed);
    assert!(changes.changed().now_or_never().is_none());
    events.writer.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn newer_runtime_cut_and_observer_generation_reject_stale_facts() -> Result<()> {
    let root = row("root", "p1", 1);
    let (_temp, events) = fixture(vec![root.clone()], vec![]).await?;
    let mut changes = events.subscribe_agent_directory();
    let observation = events.begin_native_observation(&root.thread_id).unwrap();
    let mut snapshot = running_snapshot();
    events.patch_thread_runtime(
        Some(&observation),
        ThreadStatus::Idle,
        10,
        &snapshot,
        Some(Some("summary".into())),
    )?;
    let renamed = events.read_agent_directory().await;
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    let old = snapshot.clone();
    snapshot.observation_revision += 1;
    snapshot.execution = None;
    let before = events.writer.admitted_ticket();
    assert!(events.qualifies_native_terminal_cut(&observation, &snapshot)?);
    assert_eq!(events.writer.admitted_ticket(), before);
    assert_eq!(events.read_agent_directory().await, renamed);
    assert!(changes.changed().now_or_never().is_none());
    events.patch_thread_runtime(
        Some(&observation),
        ThreadStatus::Idle,
        10,
        &snapshot,
        Some(None),
    )?;
    let retired = events.read_agent_directory().await;
    assert_eq!(entries(&retired)[0].summary, None);
    assert_eq!(retired.state.revision(), renamed.state.revision() + 1);
    assert!(matches!(
        entries(&retired)[0].activity,
        StudioAgentActivity::Native {
            execution: None,
            can_stop: false,
            ..
        }
    ));
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    assert!(
        events
            .patch_thread_runtime(Some(&observation), ThreadStatus::Idle, 10, &old, None)?
            .is_none()
    );
    assert_eq!(events.read_agent_directory().await, retired);
    assert!(events.qualifies_native_terminal_cut(&observation, &old)?);
    let current = events.begin_native_observation(&root.thread_id).unwrap();
    let new_generation = events.read_agent_directory().await;
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    assert!(!events.qualifies_native_terminal_cut(&observation, &old)?);
    assert!(
        events
            .patch_thread_runtime(Some(&observation), ThreadStatus::Running, 99, &old, None)?
            .is_none()
    );
    let mut wrong_identity = current.clone();
    wrong_identity.session_id = "another-session".into();
    assert!(
        events
            .patch_thread_runtime(Some(&wrong_identity), ThreadStatus::Running, 99, &old, None)?
            .is_none()
    );
    assert_eq!(events.read_agent_directory().await, new_generation);
    events.writer.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn backend_replacement_and_deletion_revoke_native_coverage() -> Result<()> {
    let root = row("root", "p1", 1);
    let (_temp, events) = fixture(vec![root.clone()], vec![]).await?;
    let mut changes = events.subscribe_agent_directory();
    let current = events.begin_native_observation(&root.thread_id).unwrap();
    let old = running_snapshot();
    events.patch_thread_runtime(Some(&current), ThreadStatus::Running, 10, &old, None)?;
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    events
        .apply_thread_delta(vec![acp(root.clone())], vec![])
        .await?;
    let external = events.read_agent_directory().await;
    assert_eq!(
        entries(&external)[0].activity,
        StudioAgentActivity::Acp {
            explicitly_closed: false,
            close_status: None,
        }
    );
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    assert!(
        events
            .patch_thread_runtime(Some(&current), ThreadStatus::Running, 99, &old, None)?
            .is_none()
    );
    assert_eq!(events.read_agent_directory().await, external);
    assert!(!events.qualifies_native_terminal_cut(&current, &old)?);
    events
        .apply_thread_delta(vec![root.clone()], vec![])
        .await?;
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    assert!(
        events
            .patch_thread_runtime(Some(&current), ThreadStatus::Running, 99, &old, None)?
            .is_none()
    );
    let current = events.begin_native_observation(&root.thread_id).unwrap();
    events.writer.flush().await?;
    events
        .commit_directory(DirectoryDelta::delete_threads(vec![root.thread_id.clone()]))
        .await?;
    let deleted = events.read_agent_directory().await;
    assert!(entries(&deleted).is_empty());
    assert!(!events.qualifies_native_terminal_cut(&current, &old)?);
    assert!(matches!(changes.changed().now_or_never(), Some(Ok(()))));
    assert!(
        events
            .patch_thread_runtime(Some(&current), ThreadStatus::Running, 99, &old, None)?
            .is_none()
    );
    events.publish_thread_delta(vec![root], vec![], vec![]);
    assert_eq!(events.read_agent_directory().await, deleted);
    assert!(changes.changed().now_or_never().is_none());
    events.writer.shutdown().await?;
    Ok(())
}

fn running_snapshot() -> any_agent::thread::ThreadSnapshot {
    any_agent::thread::ThreadSnapshot {
        observation_revision: 5,
        execution: Some(any_agent::thread::ActiveExecution {
            id: "execution:1".into(),
            phase: any_agent::thread::ExecutionPhase::Running,
            turn_id: Some("turn-1".into()),
        }),
        turns: vec![any_agent::thread::TurnRecord {
            input_id: None,
            turn_id: "turn-1".into(),
            state: any_agent::thread::TurnState::Running,
            model_steps: 0,
            elapsed_ms: None,
        }]
        .into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn close_recovery_publishes_missing_members_without_replacing_current_common_metadata()
-> Result<()> {
    let (_temp, events) = fixture(vec![row("root", "p1", 1)], vec![]).await?;
    let mut child = agent_from_row(&row("child", "p1", 2));
    child.session_id = "root".into();
    child.parent_agent_id = Some("root".into());
    // Persistence may contain a member not yet in the published RAM slice.
    events
        .store
        .persist_directory_summaries(&DirectoryDelta {
            agent_upserts: vec![child],
            ..Default::default()
        })
        .await?;
    let mut values = events.subscribe_agent_directory();
    {
        let mut index = events.thread_index.lock().unwrap();
        let before = index.agent_directory_members(["root".into()]);
        let mut session = index.get_session("root").unwrap().clone();
        session.title = "Published RAM title".into();
        index.insert_session(session);
        events.publish_agent_directory_locked(&index, before);
    }
    values.changed().await?;
    let expected = events.read_agent_directory().await;
    assert_ne!(
        events.store.catalog().get_session("root").unwrap().title,
        "Published RAM title"
    );
    events
        .store
        .save_agent_close(
            &AgentCloseRecord {
                agent_id: "child".into(),
                parent_id: "root".into(),
                root_id: "root".into(),
                workspace_id: "p1".into(),
                revision: 1,
                force: false,
                worktree: None,
                git: None,
                execution_closed: false,
                worktree_cleanup: pl_tool::collaboration::control::AgentWorktreeCleanup::Pending,
                error: None,
            },
            crate::directory_state::test_support::validate_lease,
        )
        .await?;
    events.commit_explicit_close("child").await?;
    events.commit_explicit_close("child").await?;
    values.changed().await?;
    let restored = events.read_agent_directory().await;
    assert_eq!(restored.state.revision(), expected.state.revision() + 1);
    let agents = &restored.state.value().unwrap().agents;
    assert_eq!(agents.len(), 2);
    assert!(
        agents
            .iter()
            .all(|entry| entry.task == "Published RAM title")
    );
    assert!(agents.iter().any(|entry| entry.agent_id == "child"));
    assert!(
        values.changed().now_or_never().is_none(),
        "membership restoration publishes once even when close status was already persisted"
    );
    events.writer.shutdown().await?;
    Ok(())
}
