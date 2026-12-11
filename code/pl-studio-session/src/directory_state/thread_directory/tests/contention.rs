use super::*;
use futures::poll;
use pl_studio_storage::agent_close::AgentCloseRecord;
use pl_tool::collaboration::control::AgentWorktreeCleanup;

#[tokio::test]
async fn hot_patch_and_query_do_not_wait_for_the_catalog_write_lock() -> Result<()> {
    let (_temp, events) = fixture(
        vec![row("root", "p1", 1)],
        vec![project("p1", "Project", "/workspace/project")],
    )
    .await?;
    let catalog = events.store.catalog().clone();
    let (entered, acquired) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        catalog.test_with_document_locked(|| {
            entered.send(()).unwrap();
            released.recv().unwrap();
        });
    });
    acquired.recv()?;
    let worker_events = events.clone();
    let runtime = tokio::runtime::Handle::current();
    let (completed, result) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _runtime = runtime.enter();
        let value = (|| -> Result<ThreadMetadataFrame> {
            worker_events.patch_thread_runtime(
                worker_events.begin_native_observation("root").as_ref(),
                pl_studio_protocol::ThreadStatus::Running,
                2,
                &any_agent::thread::ThreadSnapshot::default(),
                None,
            )?;
            worker_events.read_thread_metadata("root", "contention-test")
        })();
        completed.send(value).unwrap();
    });
    // Release and join even on a regression, rather than leaking blocked workers.
    let result = result.recv_timeout(std::time::Duration::from_secs(2));
    release.send(())?;
    holder.join().unwrap();
    worker.join().unwrap();
    let frame = result.expect("metadata must not wait for the Catalog I/O lock")?;
    assert_eq!(
        frame.row.unwrap().native_status().unwrap(),
        pl_studio_protocol::ThreadStatus::Running
    );
    events.writer.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn update_uses_the_request_baseline_not_a_later_runtime_row() -> Result<()> {
    let baseline_row = row("root", "p1", 1);
    let (_temp, events) = fixture(
        vec![baseline_row.clone()],
        vec![project("p1", "Project", "/workspace/project")],
    )
    .await?;
    // The frozen baseline is read before the commit call, as can happen while canceling an
    // auto-title task.
    let (baseline_session, _) = events
        .directory_facts(&baseline_row.thread_id)
        .expect("facts");
    let mut requested = baseline_session.clone();
    requested.title = "Manual title".into();
    events.patch_thread_runtime(
        events.begin_native_observation("root").as_ref(),
        pl_studio_protocol::ThreadStatus::Running,
        2,
        &any_agent::thread::ThreadSnapshot::default(),
        None,
    )?;
    events
        .commit_session_update(baseline_session, requested)
        .await?;
    events
        .commit_observed_thread_mode(
            "root",
            pl_studio_protocol::ThreadModeId::new("mode.custom").unwrap(),
            3,
        )
        .await?;
    let row = events
        .read_thread_metadata("root", "request-base")?
        .row
        .unwrap();
    assert_eq!(row.title, "Manual title");
    assert_eq!(
        row.native_status().unwrap(),
        pl_studio_protocol::ThreadStatus::Running
    );
    assert_eq!(
        row.mode,
        Some(pl_studio_protocol::ThreadModeId::new("mode.custom").unwrap())
    );
    events.writer.flush().await?;
    let session = events.store.catalog().get_session("root").unwrap();
    let agent = events.store.catalog().get_agent("root").unwrap();
    assert_eq!(session.title, row.title);
    assert_eq!(agent.native_status(), row.native_status());
    assert_eq!(session.native_mode, row.mode);
    events.writer.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn child_metadata_resolves_the_root_by_session_and_agent_identity() -> Result<()> {
    let mut root = row("root-thread", "p1", 1);
    root.session_id = "session".into();
    root.agent_id = "root-agent".into();
    let mut child = row("child-thread", "p1", 2);
    child.session_id.clone_from(&root.session_id);
    child.agent_id = "child-agent".into();
    child.parent_agent_id = Some(root.agent_id.clone());
    let (_temp, events) = fixture(vec![root, child], vec![]).await?;

    let child = events.read_thread_metadata("child-thread", "test")?;
    assert_eq!(child.root_thread_id.as_deref(), Some("root-thread"));
    assert_eq!(child.row.unwrap().session_id, "session");
    let root = events.read_thread_metadata("root-thread", "test")?;
    assert_eq!(root.root_thread_id.as_deref(), Some("root-thread"));
    let missing = events.read_thread_metadata("missing", "test")?;
    assert!(missing.root_thread_id.is_none());
    assert!(missing.row.is_none());
    events.writer.shutdown().await?;
    Ok(())
}

async fn closing_child() -> Result<(tempfile::TempDir, StudioDirectoryState, AgentCloseRecord)> {
    let root = row("root", "p1", 1);
    let mut child = row("child", "p1", 2);
    child.agent_id = "child-agent".into();
    child.session_id = root.session_id.clone();
    child.parent_agent_id = Some(root.agent_id.clone());
    child.last_user_message_at = None;
    let (temp, events) = fixture(
        vec![root, child],
        vec![project("p1", "Project", "/workspace/project")],
    )
    .await?;
    let missing = events.commit_explicit_close("child").await.unwrap_err();
    assert!(format!("{missing:#}").contains("close progress requires its durable intent"));
    let close = AgentCloseRecord {
        agent_id: "child".into(),
        parent_id: "root".into(),
        root_id: "root".into(),
        workspace_id: "p1".into(),
        revision: 1,
        force: false,
        worktree: None,
        git: None,
        execution_closed: false,
        worktree_cleanup: AgentWorktreeCleanup::Pending,
        error: None,
    };
    // save_agent_close validates the real persisted domain fact and its owner.
    events
        .store
        .save_agent_close(&close, crate::directory_state::test_support::validate_lease)
        .await?;
    events.commit_explicit_close("child").await?;
    Ok((temp, events, close))
}

#[tokio::test]
async fn explicit_close_intent_survives_hot_mode_message_and_generic_closed_candidates()
-> Result<()> {
    let (_temp, events, _) = closing_child().await?;
    events.patch_thread_runtime(
        events.begin_native_observation("child").as_ref(),
        pl_studio_protocol::ThreadStatus::Running,
        3,
        &any_agent::thread::ThreadSnapshot::default(),
        None,
    )?;
    let (_, baseline_agent) = events.directory_facts("child").expect("facts");
    assert_eq!(
        baseline_agent.native_status().unwrap(),
        pl_studio_protocol::ThreadStatus::Closing
    );
    let mut closed_agent = baseline_agent.clone();
    closed_agent.set_native_status(pl_studio_protocol::ThreadStatus::Closed);
    let (saving, release_save, before_checkpoint) = checkpoint();
    let mut bases = DirectoryBaselines::default();
    bases
        .agents
        .insert(baseline_agent.agent_id.clone(), baseline_agent);
    let commit = commit_at_boundaries(
        &events,
        DirectoryDelta {
            agent_upserts: vec![closed_agent],
            ..Default::default()
        },
        bases,
        Some(before_checkpoint),
        None,
    );
    tokio::pin!(commit);
    assert!(poll!(commit.as_mut()).is_pending());
    saving.await?;
    events.record_user_message("child", 4);
    assert!(
        events
            .commit_observed_thread_mode(
                "child",
                pl_studio_protocol::ThreadModeId::new("mode.custom").unwrap(),
                5
            )
            .await
            .is_err()
    );
    events
        .commit_observed_thread_mode(
            "root",
            pl_studio_protocol::ThreadModeId::new("mode.custom").unwrap(),
            5,
        )
        .await?;
    release_save.send(()).unwrap();
    commit.await?;
    let projected = events
        .read_thread_metadata("child", "close-projection")?
        .row
        .unwrap();
    assert_eq!(
        projected.native_status().unwrap(),
        pl_studio_protocol::ThreadStatus::Closing,
        "a generic raw Closed candidate cannot acknowledge permanent execution closure"
    );
    assert_eq!(projected.updated_at, 3);
    assert_eq!(projected.mode, None);
    // 已受理用户消息的水位是会话级事实：成员行不携带，主成员行保留并发提交期间的值。
    let root_row = events
        .read_thread_metadata("root", "close-projection")?
        .row
        .unwrap();
    assert_eq!(root_row.last_user_message_at, Some(4));
    events.writer.shutdown().await?;
    let session = events.store.catalog().get_session("root").unwrap();
    assert_eq!(session.last_user_message_at, Some(4));
    assert_eq!(
        session.native_mode,
        Some(pl_studio_protocol::ThreadModeId::new("mode.custom").unwrap())
    );
    Ok(())
}

#[tokio::test]
async fn queued_close_restoration_reads_latest_durable_ack_and_never_regresses() -> Result<()> {
    let (_temp, events, mut close) = closing_child().await?;
    let stale = events
        .store
        .agent_close(
            "child",
            crate::directory_state::test_support::validate_lease,
        )
        .await?
        .unwrap();
    assert!(!stale.execution_closed);
    let directory_command = events.directory_commands.lock().await;
    let queued = events.commit_explicit_close("child");
    tokio::pin!(queued);
    assert!(
        poll!(queued.as_mut()).is_pending(),
        "the progress publication must wait for the original directory command lock"
    );
    close.execution_closed = true;
    close.worktree_cleanup = AgentWorktreeCleanup::NotApplicable;
    close.changed()?;
    events
        .store
        .save_agent_close(&close, crate::directory_state::test_support::validate_lease)
        .await?;
    assert_eq!(
        events
            .store
            .agent_close(
                "child",
                crate::directory_state::test_support::validate_lease
            )
            .await?,
        Some(close.clone())
    );
    drop(directory_command);
    queued.await?;
    let acknowledged = events
        .read_thread_metadata("child", "close-ack")?
        .row
        .unwrap();
    assert_eq!(
        acknowledged.native_status(),
        Some(pl_studio_protocol::ThreadStatus::Closed)
    );
    assert_eq!(acknowledged.updated_at, 2);
    assert_eq!(acknowledged.mode, None);
    assert_eq!(
        events
            .store
            .catalog()
            .get_agent("child-agent")
            .unwrap()
            .native_status(),
        Some(pl_studio_protocol::ThreadStatus::Closed),
        "the queued publication must read the new true ACK, not its old false observation"
    );
    events.commit_explicit_close("child").await?;
    assert_eq!(
        events
            .read_thread_metadata("child", "repeat-close-restore")?
            .row
            .unwrap()
            .native_status(),
        Some(pl_studio_protocol::ThreadStatus::Closed),
        "repeated close restoration must not regress the acknowledged stage"
    );
    events.patch_thread_runtime(
        events.begin_native_observation("child").as_ref(),
        pl_studio_protocol::ThreadStatus::Idle,
        6,
        &any_agent::thread::ThreadSnapshot::default(),
        None,
    )?;
    assert_eq!(
        events
            .read_thread_metadata("child", "close-test")?
            .row
            .unwrap()
            .native_status()
            .unwrap(),
        pl_studio_protocol::ThreadStatus::Closed
    );
    events.writer.shutdown().await?;
    let saved_agent = events.store.catalog().get_agent("child-agent").unwrap();
    assert!(saved_agent.explicitly_closed);
    assert_eq!(
        saved_agent.native_status().unwrap(),
        pl_studio_protocol::ThreadStatus::Closed
    );
    assert_eq!(saved_agent.updated_at, 6);
    Ok(())
}

#[tokio::test]
async fn acp_explicit_close_preserves_external_backend_and_distinct_member_identity() -> Result<()>
{
    let root = row("root-thread", "p1", 1);
    let mut child = row("acp-thread", "p1", 2);
    child.session_id = root.session_id.clone();
    child.agent_id = "acp-agent".into();
    child.parent_agent_id = Some(root.agent_id.clone());
    child.mode = None;
    child.last_user_message_at = None;
    child.backend = pl_studio_protocol::AgentBackend::Acp {
        reference: pl_studio_protocol::AcpSessionReference {
            account_id: "account".into(),
            acp_session_id: "external-session".into(),
            cwd: "/workspace/project".into(),
        },
    };
    let (_temp, events) = fixture(
        vec![root, child.clone()],
        vec![project("p1", "Project", "/workspace/project")],
    )
    .await?;
    let (_, stale_agent) = events.directory_facts("acp-thread").unwrap();
    let mut close = AgentCloseRecord {
        agent_id: child.thread_id.clone(),
        parent_id: "root-thread".into(),
        root_id: child.session_id.clone(),
        workspace_id: child.workspace_id.clone(),
        revision: 1,
        force: false,
        worktree: None,
        git: None,
        execution_closed: false,
        worktree_cleanup: AgentWorktreeCleanup::Pending,
        error: None,
    };
    for execution_closed in [false, true] {
        close.execution_closed = execution_closed;
        close.changed()?;
        events
            .store
            .save_agent_close(&close, crate::directory_state::test_support::validate_lease)
            .await?;
        events.commit_explicit_close(&child.thread_id).await?;
        let mut updated = stale_agent.clone();
        updated.title = Some(format!(
            "late title after execution_closed={execution_closed}"
        ));
        events
            .commit_agent_update(stale_agent.clone(), updated)
            .await?;
        let (_, agent) = events.directory_facts(&child.thread_id).unwrap();
        assert!(agent.explicitly_closed);
        assert_eq!(agent.backend, child.backend);
        let row = events
            .read_thread_metadata(&child.thread_id, "acp-close")?
            .row
            .unwrap();
        assert_eq!(row.native_status(), None);
        assert_eq!(row.mode, None);
        assert_eq!(row.backend, child.backend);
        let error = events.thread_snapshot(&child.thread_id).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<crate::ThreadAssemblyError>(),
            Some(crate::ThreadAssemblyError::UnsupportedBackend {
                backend: pl_studio_protocol::AgentBackendKind::Acp
            })
        ));
    }
    events.writer.shutdown().await?;
    let saved = events.store.catalog().get_agent("acp-agent").unwrap();
    assert!(saved.explicitly_closed);
    assert_eq!(saved.backend, child.backend);
    Ok(())
}
