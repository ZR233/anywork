//! Real lifecycle deletion, independent of UI/FRB and without external model requests.
use super::super::StudioRuntime;
use super::test_support::{configure, git_fixture, options};
use anyhow::{Context, Result, ensure};
use std::path::Path;

mod publication_recovery;
use crate::studio::{
    store::thread_preparation::PreparationIdentity,
    worktree::worktree_lease::{WorkspaceEndpoint, WorkspaceIdentity},
};
use crate::test_support::storage::{ThreadStorageSink, spawn_live_projection_for_thread};
use any_agent::thread::AgentHost;
use pl_studio_storage::{studio_store::directory::DirectoryDelta, thread_delete::DeletePhase};
use pl_tool::workspace::SessionFiles;
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};

#[tokio::test]
async fn host_execution_journal_preserves_artifacts_and_fences_delete_after_restart() -> Result<()>
{
    use crate::studio::store::thread_archive::{ArchivePhase, ArchiveScope, HostExecutionCleanup};

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let root = runtime
        .create_thread_with_id("host-journal-root", &project.id, "root")
        .await?;
    runtime.ensure_thread_owner(&root.id).await?.flush().await?;
    runtime
        .archive_thread("archive-host-journal".into(), root.id.clone())
        .await?
        .context("archive fixture")?;

    // Allocate through the real preparation owner; a computed path is no deletion grant.
    let identity = PreparationIdentity {
        thread_id: root.id.clone(),
        workspace_id: project.id.clone(),
        parent_id: None,
        root_id: root.id.clone(),
    };
    runtime
        .store
        .begin_thread_preparation(identity.clone())
        .await?;
    let host = runtime
        .store
        .prepare_host_execution_workspace(&identity, &tokio_util::sync::CancellationToken::new())
        .await?;
    let allocation = runtime
        .store
        .host_execution_allocation(&root.id)
        .await?
        .unwrap();
    tokio::fs::create_dir_all(host.join("temp/commands")).await?;
    tokio::fs::create_dir_all(host.join("artifacts")).await?;
    tokio::fs::write(host.join("temp/commands/log"), b"disposable").await?;
    tokio::fs::write(
        host.join("artifacts/delivery"),
        b"retain until permanent deletion",
    )
    .await?;
    let scope = ArchiveScope::Thread(root.id.clone());
    let mut archive = runtime
        .store
        .thread_archive(&scope)
        .await?
        .context("archive journal")?;
    archive.members[0].host_execution = Some(HostExecutionCleanup::from_allocation(&allocation));
    archive.phase = ArchivePhase::Saved;
    archive.changed()?;
    runtime.store.save_thread_archive(&archive).await?;
    runtime.clean_archive_temps(&mut archive).await?;
    let saved = runtime.store.thread_archive(&scope).await?.unwrap();
    assert!(saved.members[0].host_execution.as_ref().unwrap().cleaned);
    assert!(saved.members[0].host_cleaned);
    assert!(!host.join("temp").exists());
    assert_eq!(
        tokio::fs::read(host.join("artifacts/delivery")).await?,
        b"retain until permanent deletion"
    );
    runtime.shutdown_runtime().await?;

    let runtime = StudioRuntime::initialize(options(&home)).await?;
    runtime.thread_snapshot(&root.id).await?;
    assert!(
        !host.join("temp").exists(),
        "cold read recreated execution temp"
    );
    runtime
        .store
        .database()
        .execute_unprepared(
            "CREATE TRIGGER reject_host_domain_ack BEFORE UPDATE ON studio_objects
         WHEN NEW.object_kind='threadDelete'
          AND json_extract(NEW.payload_json,'$.phase')='removing'
          AND json_extract(NEW.payload_json,'$.members[0].hostExecution.cleaned')=1
         BEGIN SELECT RAISE(ABORT,'host domain ACK failure'); END",
        )
        .await?;
    assert!(
        runtime
            .delete_thread("delete-host-journal".into(), root.id.clone())
            .await
            .is_err()
    );
    assert!(
        !host.exists(),
        "host domain removal did not reach its durable ACK boundary"
    );
    let pending = runtime
        .store
        .product()
        .thread_delete(&root.id)
        .await?
        .unwrap();
    let cleanup = pending.members[0]
        .host_execution
        .as_ref()
        .context("independent delete duty")?;
    assert!(cleanup.removal_started && !cleanup.cleaned);
    runtime
        .store
        .database()
        .execute_unprepared("DROP TRIGGER reject_host_domain_ack")
        .await?;
    runtime.shutdown_runtime().await?;

    tokio::fs::create_dir_all(&host).await?;
    tokio::fs::write(host.join("replacement"), b"preserve unknown replacement").await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    assert!(
        runtime
            .delete_thread("delete-host-replacement".into(), root.id.clone())
            .await
            .is_err()
    );
    assert_eq!(
        tokio::fs::read(host.join("replacement")).await?,
        b"preserve unknown replacement"
    );
    tokio::fs::remove_dir_all(&host).await?;
    runtime
        .delete_thread("delete-host-absent".into(), root.id.clone())
        .await?
        .context("reconcile original removal")?;
    assert!(runtime.store.read_thread(&root.id).await?.is_none());
    assert!(
        !host.exists(),
        "absence reconciliation recreated host domain"
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

/// 永久删除经真实入口撤销该 Agent 的统计租约：删除后目录不再认识该 Agent、订阅以
/// `Deleted` 结束、删除前绑定的租约与删除后的新绑定都拒绝输入，迟到写入不复活数据。
#[tokio::test]
async fn permanent_delete_revokes_agent_statistics_before_removing_the_ledger() -> Result<()> {
    use pl_protocol::{AgentId, SessionId, ThreadId};
    use pl_studio_statistics::{
        AgentExecutionKey, AgentKey, Evidence, LiveObservation, StatisticsAdmissionError,
        StatisticsInput, StatisticsPhase, UsageReportStatus,
    };

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let root = runtime
        .create_thread_with_id("statistics-delete-root", &project.id, "root")
        .await?;
    runtime.ensure_thread_owner(&root.id).await?.flush().await?;
    // 目录首版：成员 id 复用其 thread id 字节，会话 id 复用 root thread id 字节。
    let agent = AgentKey {
        session_id: SessionId::new(root.id.clone())?,
        agent_id: AgentId::new(root.id.clone())?,
    };
    let thread_id = ThreadId::new(root.id.clone())?;
    let execution = |instance: &str| AgentExecutionKey {
        agent: agent.clone(),
        thread_id: thread_id.clone(),
        instance_id: instance.into(),
    };
    let live = |instance: &str| {
        StatisticsInput::Live(LiveObservation {
            instance_id: instance.into(),
            run_id: "run-live".into(),
            turn_id: None,
            purpose: None,
            transport_attempt: 1,
            source_sequence: 1,
            elapsed_ms: 1,
            output_tokens: Some(1),
            context_used_tokens: None,
            context_size_tokens: None,
            phase: StatisticsPhase::Running,
            usage_status: UsageReportStatus::Partial,
            evidence: Evidence::Estimated,
        })
    };
    let before = runtime.statistics().query_agent(agent.clone()).await?;
    assert_eq!(before.agent, agent, "the member resolves before deletion");
    let lease = runtime.statistics_service().bind(execution("instance-1"));
    lease.try_submit(live("instance-1"))?;
    let feed = runtime
        .statistics()
        .observe_agent_statistics(agent.clone(), pl_lifecycle::CancellationToken::new())
        .await?;
    assert!(matches!(
        feed.next().await?,
        Some(crate::AgentStatisticsFrame::Snapshot { .. })
    ));

    use crate::studio::paths::{SqliteFileMode, sqlite_file_options};
    use pl_studio_statistics::ledger::calls::test_support::seed_root_usage;
    let calls = runtime.statistics_service().calls();
    seed_root_usage(calls, &root.id, 1, None)?;
    let ticket = calls.admitted_ticket();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        calls
            .subscribe_processed_ticket()
            .wait_for(|done| *done >= ticket),
    )
    .await??;
    let calls_db = sea_orm::Database::connect(
        sqlite_file_options(
            &runtime.store.product().paths().calls_database(),
            SqliteFileMode::ReadWrite,
            |options| options,
        )
        .await?,
    )
    .await?;
    calls_db
        .execute_unprepared(
            "CREATE TRIGGER reject_cost_deletion BEFORE UPDATE OF revision ON call_session_revisions
         WHEN NOT EXISTS (SELECT 1 FROM api_call_ledger WHERE COALESCE(session_id,root_thread_id)=NEW.session_id)
         BEGIN SELECT RAISE(ABORT, 'ledger cost deletion rejected'); END",
        )
        .await?;
    let failed = runtime
        .delete_thread("delete-statistics-root".into(), root.id.clone())
        .await
        .expect_err("the ledger write failure must remain visible");
    assert!(format!("{failed:#}").contains("ledger cost deletion rejected"));
    assert_eq!(
        runtime
            .store
            .product()
            .thread_delete(&root.id)
            .await?
            .context("durable deletion attempt")?
            .phase,
        DeletePhase::Removing,
    );
    calls_db
        .execute_unprepared("DROP TRIGGER reject_cost_deletion")
        .await?;
    calls_db.close().await?;
    runtime
        .delete_thread("delete-statistics-root".into(), root.id.clone())
        .await?
        .context("retry must finish the original ledger deletion")?;

    let revoked = runtime
        .statistics()
        .query_agent(agent.clone())
        .await
        .err()
        .context("the deleted agent still resolves to statistics")?;
    assert_eq!(revoked.code, crate::StudioErrorCode::NotFound);
    assert!(
        matches!(
            feed.next().await?,
            Some(crate::AgentStatisticsFrame::Deleted { .. })
        ),
        "the subscriber learns about the permanent deletion"
    );
    assert!(feed.next().await?.is_none());
    assert_eq!(
        lease.try_submit(live("instance-1")),
        Err(StatisticsAdmissionError::Closed),
        "a lease bound before the deletion rejects late input"
    );
    assert_eq!(
        runtime
            .statistics_service()
            .bind(execution("instance-2"))
            .try_submit(live("instance-2")),
        Err(StatisticsAdmissionError::Closed),
        "a late rebind cannot revive the deleted agent"
    );
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_inherits_unacknowledged_archive_temp_and_preserves_replacement()
-> Result<()> {
    use crate::studio::store::thread_archive::{ArchivePhase, ArchiveScope, HostExecutionCleanup};
    for lose_journal in [false, true] {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime
            .create_thread_with_id("archive-host-intent", &project.id, "root")
            .await?;
        runtime.ensure_thread_owner(&root.id).await?.flush().await?;
        runtime
            .archive_thread("initial-host-archive".into(), root.id.clone())
            .await?;
        let identity = PreparationIdentity {
            thread_id: root.id.clone(),
            workspace_id: project.id.clone(),
            parent_id: None,
            root_id: root.id.clone(),
        };
        runtime
            .store
            .begin_thread_preparation(identity.clone())
            .await?;
        let host = runtime
            .store
            .prepare_host_execution_workspace(
                &identity,
                &tokio_util::sync::CancellationToken::new(),
            )
            .await?;
        tokio::fs::create_dir_all(host.join("temp")).await?;
        tokio::fs::create_dir_all(host.join("artifacts")).await?;
        tokio::fs::write(host.join("temp/sentinel"), b"original temporary").await?;
        tokio::fs::write(
            host.join("artifacts/delivery"),
            b"keep until settled deletion",
        )
        .await?;
        let allocation = runtime
            .store
            .host_execution_allocation(&root.id)
            .await?
            .unwrap();
        let scope = ArchiveScope::Thread(root.id.clone());
        let mut archive = runtime.store.thread_archive(&scope).await?.unwrap();
        archive.members[0].host_execution =
            Some(HostExecutionCleanup::from_allocation(&allocation));
        archive.phase = ArchivePhase::Saved;
        archive.changed()?;
        runtime.store.save_thread_archive(&archive).await?;
        runtime.clean_archive_temps(&mut archive).await?;
        let old_operation_id = archive.members[0]
            .host_execution
            .as_ref()
            .unwrap()
            .temp_operation_id
            .clone()
            .unwrap();
        let mut old_workspace_archive = archive.clone();
        old_workspace_archive.scope = ArchiveScope::Workspace(project.id.clone());
        old_workspace_archive.revision = 1;
        old_workspace_archive.phase = ArchivePhase::Published;
        runtime
            .store
            .save_thread_archive(&old_workspace_archive)
            .await?;
        tokio::fs::create_dir(host.join("temp")).await?;
        tokio::fs::write(host.join("temp/sentinel"), b"new archive round").await?;
        let latest_owner = runtime
            .store
            .host_execution_allocation(&root.id)
            .await?
            .unwrap();
        archive.members[0].host_execution =
            Some(HostExecutionCleanup::from_allocation(&latest_owner));
        archive.phase = ArchivePhase::Saved;
        archive.changed()?;
        runtime.store.save_thread_archive(&archive).await?;

        runtime
            .store
            .database()
            .execute_unprepared(
                "CREATE TRIGGER reject_host_temp_ack BEFORE UPDATE ON studio_objects
         WHEN NEW.object_kind='threadArchive'
          AND json_extract(NEW.payload_json,'$.members[0].hostExecution.cleaned')=1
         BEGIN SELECT RAISE(ABORT,'archive temp ACK failure'); END",
            )
            .await?;
        assert!(runtime.clean_archive_temps(&mut archive).await.is_err());
        assert!(!host.join("temp").exists());
        let current_operation_id = archive.members[0]
            .host_execution
            .as_ref()
            .unwrap()
            .temp_operation_id
            .clone()
            .unwrap();
        runtime
            .store
            .finish_host_temp_removal(&root.id, &allocation.allocation_id, &old_operation_id)
            .await?;
        assert_eq!(
            runtime
                .store
                .host_temp_removals(&root.id, &allocation.allocation_id)
                .await?
                .get(&current_operation_id),
            Some(&crate::studio::store::host_execution::HostTempRemovalState::Pending)
        );

        runtime
            .store
            .database()
            .execute_unprepared("DROP TRIGGER reject_host_temp_ack")
            .await?;
        tokio::fs::create_dir(host.join("temp")).await?;
        tokio::fs::write(host.join("temp/sentinel"), b"same-name replacement").await?;
        if lose_journal {
            runtime.store.database().execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "DELETE FROM studio_objects WHERE owner_kind='archive' AND object_kind='threadArchive' AND owner_id=?",
            [scope.key().into()],
        )).await?;
            assert!(runtime.store.thread_archive(&scope).await?.is_none());
        }

        assert!(
            runtime
                .delete_thread("delete-after-host-archive-fault".into(), root.id.clone())
                .await
                .is_err()
        );
        let pending = runtime
            .store
            .product()
            .thread_delete(&root.id)
            .await?
            .unwrap();
        let entry = pending.members[0].host_execution.as_ref().unwrap();
        assert!(
            !entry.removal_started,
            "root removal began before the old temp intent settled"
        );
        let intent = entry
            .archive_temp_intent
            .as_ref()
            .context("inherited archive temp intent")?;
        assert!(intent.removal_started && !intent.cleaned);
        assert_eq!(
            tokio::fs::read(host.join("temp/sentinel")).await?,
            b"same-name replacement"
        );
        runtime.shutdown_runtime().await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        assert!(
            runtime
                .delete_thread("retry-host-archive-intent".into(), root.id.clone())
                .await
                .is_err()
        );
        assert_eq!(
            tokio::fs::read(host.join("temp/sentinel")).await?,
            b"same-name replacement"
        );
        assert_eq!(
            tokio::fs::read(host.join("artifacts/delivery")).await?,
            b"keep until settled deletion"
        );
        tokio::fs::remove_dir_all(host.join("temp")).await?;
        runtime
            .delete_thread("settle-host-archive-absence".into(), root.id.clone())
            .await?
            .context("deletion after original temp absence")?;
        assert!(!host.exists());
        runtime.shutdown_runtime().await?;
    }
    Ok(())
}

#[tokio::test]
async fn cancelled_unpublished_preparation_settles_both_allocations_before_retirement() -> Result<()>
{
    use crate::studio::store::thread_preparation::PreparationDisposition;
    for (fail_host, object_kind, cleaned_path) in [
        (true, "hostExecutionAllocation", "$.removed"),
        (false, "threadPreparation", "$.workspaceCleanup.cleaned"),
    ] {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let workspace = dunce::canonicalize(workspace)?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&workspace).await?;
        let identity = PreparationIdentity {
            thread_id: "cancelled-host-preparation".into(),
            workspace_id: project.id.clone(),
            parent_id: None,
            root_id: "cancelled-host-preparation".into(),
        };
        runtime
            .store
            .record_thread_preparation(identity.clone(), false)
            .await?;
        let physical = WorkspaceIdentity::canonical(
            WorkspaceEndpoint::Local,
            workspace.to_string_lossy().into(),
        )?;
        runtime
            .store
            .bind_thread_preparation(&identity.thread_id, &physical)
            .await?;
        runtime
            .store
            .bind_workspace_identity(&identity.thread_id, &physical)
            .await?;
        let cancellation = tokio_util::sync::CancellationToken::new();
        let host = runtime
            .store
            .prepare_host_execution_workspace(&identity, &cancellation)
            .await?;
        let execution = workspace.join(SessionFiles::new(&identity.thread_id).root());
        tokio::fs::create_dir_all(&execution).await?;
        tokio::fs::write(execution.join("sentinel"), b"workspace allocation").await?;
        tokio::fs::write(host.join("sentinel"), b"host allocation").await?;
        cancellation.cancel();
        assert!(
            runtime
                .store
                .prepare_host_execution_workspace(&identity, &cancellation)
                .await
                .is_err()
        );
        runtime
            .store
            .set_preparation_disposition(&identity.thread_id, PreparationDisposition::Remove)
            .await?;
        runtime
            .store
            .confirm_preparation_stop(&identity.thread_id)
            .await?;
        let stopped = runtime
            .store
            .thread_preparation(&identity.thread_id)
            .await?
            .unwrap();
        runtime.store.database().execute_unprepared(&format!(
            "CREATE TRIGGER reject_retirement_ack BEFORE UPDATE ON studio_objects
             WHEN NEW.object_kind='{object_kind}' AND json_extract(NEW.payload_json,'{cleaned_path}')=1
             BEGIN SELECT RAISE(ABORT,'allocation removal ACK failure'); END"
        )).await?;
        assert!(
            runtime
                .session_commands
                .thread_factory
                .retire_failed_preparation(&stopped, None)
                .await
                .is_err()
        );
        assert!(!execution.exists() && !host.exists());
        assert!(
            runtime
                .store
                .confirm_preparation_retirement(&identity.thread_id)
                .await
                .is_err()
        );
        assert!(
            !runtime
                .store
                .thread_preparation(&identity.thread_id)
                .await?
                .unwrap()
                .retired
        );
        runtime
            .store
            .database()
            .execute_unprepared("DROP TRIGGER reject_retirement_ack")
            .await?;
        for (root, text) in [
            (&execution, b"replacement workspace".as_slice()),
            (&host, b"replacement host".as_slice()),
        ] {
            tokio::fs::create_dir_all(root).await?;
            tokio::fs::write(root.join("sentinel"), text).await?;
        }
        assert!(
            runtime
                .session_commands
                .thread_factory
                .retire_failed_preparation(&stopped, None)
                .await
                .is_err()
        );
        assert_eq!(
            tokio::fs::read(execution.join("sentinel")).await?,
            b"replacement workspace"
        );
        assert_eq!(
            tokio::fs::read(host.join("sentinel")).await?,
            b"replacement host"
        );
        let (pending, completed) = if fail_host {
            (&host, &execution)
        } else {
            (&execution, &host)
        };
        tokio::fs::remove_dir_all(pending).await?;
        runtime
            .session_commands
            .thread_factory
            .retire_failed_preparation(&stopped, None)
            .await?;
        assert!(!pending.exists());
        assert_eq!(
            tokio::fs::read(completed.join("sentinel")).await?,
            if fail_host {
                b"replacement workspace".as_slice()
            } else {
                b"replacement host".as_slice()
            }
        );
        assert!(
            runtime
                .store
                .thread_preparation(&identity.thread_id)
                .await?
                .unwrap()
                .retired
        );
        runtime.shutdown_runtime().await?;
    }
    Ok(())
}

#[tokio::test]
async fn permanent_delete_preflight_failure_retries_without_repairing_history() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let root = runtime
        .create_thread_with_id("preflight-root", &project.id, "root")
        .await?;
    runtime
        .archive_thread("prepare-path-fault".into(), root.id.clone())
        .await?
        .context("archive before replacing the disposable path")?;
    let files = SessionFiles::new(&root.id);
    let path = workspace.join(files.root());
    if path.exists() {
        tokio::fs::remove_dir_all(&path).await?;
    }
    tokio::fs::create_dir_all(path.parent().unwrap()).await?;
    tokio::fs::write(&path, b"unexpected file").await?;
    let error = runtime
        .delete_thread("preflight-fail".into(), root.id.clone())
        .await
        .expect_err("wrong target kind must be preserved");
    let public = crate::error_mapping::studio_error_from_anyhow_ref(&error);
    assert!(public.message.contains("删除执行端目录"), "{public}");
    let operation = runtime
        .store
        .product()
        .thread_delete(&root.id)
        .await?
        .unwrap();
    assert!(
        operation
            .members
            .iter()
            .find(|member| member.identity.thread_id == root.id)
            .unwrap()
            .host_deleted,
        "an independent host directory must finish after execution preflight fails"
    );
    assert!(
        !operation
            .members
            .iter()
            .find(|member| member.identity.thread_id == root.id)
            .unwrap()
            .execution_removal_started
    );
    assert_eq!(tokio::fs::read(&path).await?, b"unexpected file");
    tokio::fs::remove_file(&path).await?;
    tokio::fs::create_dir(&path).await?;
    tokio::fs::write(path.join("retry"), b"disposable").await?;
    runtime
        .delete_thread("preflight-retry".into(), root.id.clone())
        .await?
        .context("retry must complete")?;
    assert!(!path.exists());
    assert!(runtime.store.read_thread(&root.id).await?.is_none());
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_takes_pending_project_archive_atomically_and_preserves_neighbor()
-> Result<()> {
    use crate::studio::store::thread_archive::{ArchivePhase, ArchiveScope};
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let root = runtime
        .create_thread_with_id("transfer-root", &project.id, "root")
        .await?;
    let neighbor = runtime
        .create_thread_with_id("transfer-neighbor", &project.id, "neighbor")
        .await?;
    let source_scope = ArchiveScope::Workspace(project.id.clone());
    runtime
        .store
        .database()
        .execute_unprepared(
            "CREATE TRIGGER reject_project_cleanup BEFORE UPDATE ON studio_objects
     WHEN NEW.object_kind='threadArchive'
     AND json_extract(NEW.payload_json,'$.scope.kind')='workspace'
     AND json_extract(NEW.payload_json,'$.phase')='cleaned'
     BEGIN SELECT RAISE(ABORT,'project cleanup ACK failure'); END",
        )
        .await?;
    let error = runtime
        .archive_project(&project.id)
        .await
        .expect_err("project archive must leave its original cleanup responsibility");
    assert!(
        format!("{error:#}").contains("project cleanup ACK failure"),
        "{error:#}"
    );
    let source = runtime.store.thread_archive(&source_scope).await?;
    let source = source.context("pending project archive")?;
    assert_eq!(source.phase, ArchivePhase::Saved);
    assert!(
        source
            .members
            .iter()
            .all(|member| member.host_cleaned && member.execution_cleaned)
    );
    let original_neighbor = source
        .members
        .iter()
        .find(|member| member.thread_id == neighbor.id)
        .context("neighbor cleanup responsibility")?;
    runtime
        .store
        .database()
        .execute_unprepared(
            "CREATE TRIGGER reject_delete_transfer BEFORE INSERT ON studio_objects
     WHEN NEW.object_kind='threadDelete' BEGIN SELECT RAISE(ABORT,'transfer rollback'); END",
        )
        .await?;
    assert!(
        runtime
            .delete_thread("transfer-fail".into(), root.id.clone())
            .await
            .is_err()
    );
    let unchanged = runtime.store.thread_archive(&source_scope).await?.unwrap();
    assert_eq!(unchanged.revision, source.revision);
    assert_eq!(unchanged.thread_ids(), source.thread_ids());
    assert!(
        runtime
            .store
            .thread_archive(&ArchiveScope::Thread(root.id.clone()))
            .await?
            .is_none()
    );
    assert!(
        runtime
            .store
            .product()
            .thread_delete(&root.id)
            .await?
            .is_none()
    );
    runtime
        .store
        .database()
        .execute_unprepared("DROP TRIGGER reject_delete_transfer")
        .await?;
    runtime
        .delete_thread("transfer-success".into(), root.id.clone())
        .await?
        .context("delete without finishing preservation")?;
    let remaining = runtime.store.thread_archive(&source_scope).await?.unwrap();
    assert_eq!(remaining.phase, ArchivePhase::Saved);
    assert_eq!(remaining.thread_ids(), vec![neighbor.id.clone()]);
    assert_eq!(
        serde_json::to_value(&remaining.members[0])?,
        serde_json::to_value(original_neighbor)?,
        "the neighbor's original binding and completed cleanup must survive unchanged"
    );
    assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
    assert!(runtime.store.read_thread(&root.id).await?.is_none());
    runtime.shutdown_runtime().await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let resumed = runtime.store.thread_archive(&source_scope).await?.unwrap();
    assert_eq!(resumed.phase, ArchivePhase::Saved);
    assert_eq!(resumed.thread_ids(), vec![neighbor.id.clone()]);
    assert_eq!(
        serde_json::to_value(&resumed.members[0])?,
        serde_json::to_value(original_neighbor)?
    );
    runtime
        .store
        .database()
        .execute_unprepared("DROP TRIGGER reject_project_cleanup")
        .await?;
    runtime
        .archive_project(&project.id)
        .await?
        .context("remaining project archive can continue")?;
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_resumes_removing_with_a_previously_published_project_archive()
-> Result<()> {
    use crate::studio::store::thread_archive::ArchiveScope;
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let root = runtime
        .create_thread_with_id("resume-root", &project.id, "root")
        .await?;
    let neighbor = runtime
        .create_thread_with_id("resume-neighbor", &project.id, "neighbor")
        .await?;
    runtime
        .archive_project(&project.id)
        .await?
        .context("archive project")?;
    let scope = ArchiveScope::Workspace(project.id.clone());
    let mut original = runtime.store.thread_archive(&scope).await?.unwrap();
    runtime
        .store
        .database()
        .execute_unprepared(
            "CREATE TRIGGER pause_before_removing BEFORE UPDATE ON studio_objects
     WHEN NEW.object_kind='threadDelete' AND json_extract(NEW.payload_json,'$.phase')='removing'
     BEGIN SELECT RAISE(ABORT,'pause before removing'); END",
        )
        .await?;
    let error = runtime
        .delete_thread("resume-pause".into(), root.id.clone())
        .await
        .expect_err("pause after producers released");
    assert!(
        format!("{error:#}").contains("pause before removing"),
        "{error:#}"
    );
    runtime
        .store
        .database()
        .execute_unprepared("DROP TRIGGER pause_before_removing")
        .await?;
    // Prior producers could persist Removing while the published project still
    // retained its members. Recreate that durable cut using the original record.
    let mut deletion = runtime
        .store
        .product()
        .thread_delete(&root.id)
        .await?
        .unwrap();
    deletion.phase = DeletePhase::Removing;
    deletion.changed()?;
    runtime
        .store
        .product()
        .save_thread_delete(&deletion)
        .await?;
    original.revision = runtime
        .store
        .thread_archive(&scope)
        .await?
        .unwrap()
        .revision
        + 1;
    runtime.store.save_thread_archive(&original).await?;
    runtime.shutdown_runtime().await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    runtime
        .delete_thread("resume-complete".into(), root.id.clone())
        .await?
        .context("resumed deletion")?;
    assert_eq!(
        runtime
            .store
            .thread_archive(&scope)
            .await?
            .unwrap()
            .thread_ids(),
        vec![neighbor.id.clone()]
    );
    assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
    assert!(runtime.store.read_thread(&root.id).await?.is_none());
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_releases_live_failed_save_and_failed_terminal_without_repair()
-> Result<()> {
    use crate::session::{
        agent_review::ReviewDeliverySource,
        review_dispatch::{TerminalAuthority, TerminalDelivery},
    };
    use any_agent::{context::OpaquePayload, thread::extensions::ExtensionMutation};
    use pl_studio_storage::thread_writer::TerminalMaterialRetention;
    use std::sync::{Arc, atomic::AtomicU64};
    use tokio_util::sync::CancellationToken;

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let root = runtime
        .create_thread_with_id("delete-live-fault", &project.id, "root")
        .await?;
    let owner = runtime.ensure_thread_owner(&root.id).await?;
    owner.flush().await?;
    runtime.synchronize_thread_observation(&root.id).await?;
    let child = cold_child(&runtime, &root.clone().into(), "delete-cold-child").await?;
    let producer_released = CancellationToken::new();
    let released = producer_released.clone();
    runtime
        .require_session(&child.id)?
        .start_terminal_delivery(Arc::new(TerminalDelivery {
            thread: child.clone(),
            sequence: 1,
            authority: Arc::new(TerminalAuthority::capture(&owner.snapshot())?),
            original: Arc::new(any_agent::thread::inbox::ThreadMessage {
                kind: any_agent::context::AgentMessageKind::Report,
                id: "invalid-terminal-identity".into(),
                source_id: format!("studio.child:{}", child.id),
                payload: OpaquePayload::new("pl.studio.turn-report", 3, "{}")?,
                context: Vec::new(),
            }),
            finish: None,
            source: ReviewDeliverySource::Reconciliation,
            revocation: Arc::new(AtomicU64::new(0)),
            channel: None,
            wake: false,
            settlement: crate::session::wake_leases::NativeTerminalSettlement::none(),
            _material: Some(Arc::new(TerminalMaterialRetention::new(move || {
                released.cancel()
            }))),
        }))
        .await?;
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        runtime
            .require_session(&child.id)?
            .join_review_delivery(&child.id),
    )
    .await?
    .expect_err("invalid terminal must block the actual producer");
    assert!(
        !producer_released.is_cancelled(),
        "failed producer must remain retained before deletion"
    );

    let host = runtime
        .store
        .product()
        .session_paths(&project.id, &root.id)?;
    let conversation = runtime.store.conversation_store(&root.id).await?;
    conversation.flush_current(owner.runtime_epoch()).await?;
    let current_writer = runtime
        .store
        .product()
        .thread_persistence()
        .current_writer(&root.id, host.root().to_path_buf())
        .await?;
    // The live writer can recreate context.sqlite between rename and mkdir.
    // Reject checkpoint publication in place, keeping the last durable state readable.
    let db = sea_orm::Database::connect(
        crate::studio::paths::sqlite_file_options(
            &host.context_database(),
            crate::studio::paths::SqliteFileMode::ReadWrite,
            |options| options,
        )
        .await?,
    )
    .await?;
    db.execute_unprepared(
        "CREATE TRIGGER reject_current_save BEFORE INSERT ON checkpoint
         BEGIN SELECT RAISE(ABORT, 'reject live checkpoint before deletion'); END",
    )
    .await?;
    db.close().await?;
    owner
        .mutate_extensions(vec![ExtensionMutation::Put {
            id: "delete-fault".into(),
            expected_revision: None,
            payload: OpaquePayload::text("unsaved content"),
        }])
        .await?;
    let save_error = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        conversation.flush_current(owner.runtime_epoch()),
    )
    .await?
    .expect_err("the live Current writer must expose its real save failure");
    ensure!(
        format!("{save_error:#}").contains("reject live checkpoint before deletion"),
        "{save_error:#}"
    );
    let failed_current = current_writer
        .snapshot()
        .error
        .map(|error| error.to_string())
        .context("blocked Current save failure")?;
    let channel = runtime
        .store
        .product()
        .thread_persistence()
        .history_channel(&root.id);
    let unsaved_sequence = owner.snapshot().commit_sequence;
    assert!(
        runtime
            .thread_observations
            .presentation_source(&root.id)
            .is_some()
    );

    tokio::time::timeout(
        std::time::Duration::from_secs(15),
        runtime.delete_thread("delete-live-fault".into(), root.id.clone()),
    )
    .await??
    .context("deletion reply")?;
    assert!(
        producer_released.is_cancelled(),
        "the failed producer's retained task must actually exit"
    );
    assert!(
        channel.deletion_joined_for_test(),
        "writer must actually join"
    );
    assert_eq!(
        current_writer
            .snapshot()
            .error
            .map(|error| error.to_string()),
        Some(failed_current),
        "deletion must not retry or replace the original Current failure"
    );
    assert_eq!(
        owner.snapshot().commit_sequence,
        unsaved_sequence,
        "deletion adds no preservation facts"
    );
    assert_eq!(
        owner.snapshot().lifecycle,
        any_agent::thread::ThreadLifecycle::Closed
    );
    assert!(
        runtime
            .session_of(&root.id)
            .and_then(|session| session.observed_thread(&root.id))
            .is_none()
    );
    assert!(
        runtime
            .thread_observations
            .presentation_source(&root.id)
            .is_none()
    );
    assert!(
        runtime
            .store
            .product()
            .thread_persistence()
            .shared_history(&root.id)
            .is_none()
    );
    assert!(!host.root().exists());
    runtime.shutdown_runtime().await?;
    Ok(())
}

async fn cold_child(
    runtime: &StudioRuntime,
    parent: &crate::Thread,
    id: &str,
) -> Result<crate::Thread> {
    let mut child = crate::Thread::placeholder(id);
    child.agent_path = format!("{}/{}", parent.agent_path, child.id);
    child.workspace_id = parent.workspace_id.clone();
    child.workspace_path = parent.workspace_path.clone();
    child.root_thread_id = parent.root_thread_id.clone();
    child.parent_thread_id = Some(parent.id.clone());
    let (_, agent) = crate::studio::records::directory_facts_from_thread(&child);
    runtime
        .workspaces
        .directory_state
        .commit_directory(DirectoryDelta {
            agent_upserts: vec![agent],
            ..Default::default()
        })
        .await?;
    // This cold member needs an independent Current and an empty History store. A
    // Current-only extension has no historical original and owes no History checkpoint.
    runtime.store.history(&child.id).await?;
    let owner = AgentHost::start_current(child.id.clone(), None)?;
    let epoch = owner.runtime_epoch();
    let mut current = runtime.store.state_for(&child.workspace_id, &child.id)?;
    current
        .attach_current(
            runtime.store.product().thread_persistence().clone(),
            None,
            epoch,
            crate::agent_host::current_writer::CurrentSource::from_thread(owner.clone()),
        )
        .await?;
    owner
        .mutate_extensions(vec![
            any_agent::thread::extensions::ExtensionMutation::Put {
                id: "fixture.cold-child".into(),
                expected_revision: None,
                payload: any_agent::context::OpaquePayload::text("durable cold Current"),
            },
        ])
        .await?;
    current
        .close_current(epoch, crate::session::ClosePurpose::Preserve)
        .await?;
    // S1 archive belongs to the Session, not independently to a child. The caller exercises
    // both active and archived Session trees while this child stays cold in either case.
    Ok(child)
}

#[tokio::test]
async fn permanent_delete_cold_missing_or_unreadable_history_skips_storage_and_temp_cleanup()
-> Result<()> {
    for unreadable_history in [false, true] {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&workspace).await?;
        let (delta, session, agent) = DirectoryDelta::register_session(
            pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
                session_id: "delete-cold".into(),
                workspace_id: &project.id,
                title: "cold",
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Local,
                workspace_path: dunce::canonicalize(&workspace)?
                    .to_string_lossy()
                    .into_owned(),
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            },
        );
        runtime
            .workspaces
            .directory_state
            .commit_directory(delta)
            .await?;
        let root = crate::studio::ThreadRecord::from_directory_thread(
            crate::studio::records::thread_projection(&session, &agent, |id| {
                runtime
                    .store
                    .product()
                    .catalog()
                    .get_agent(id)
                    .map(|agent| agent.thread_id)
            })?,
        );
        let neighbor = runtime
            .create_thread_with_id("keep-cold", &project.id, "neighbor")
            .await?;
        let host = runtime
            .store
            .product()
            .session_paths(&project.id, &root.id)?;
        runtime
            .store
            .record_thread_preparation(
                PreparationIdentity {
                    thread_id: root.id.clone(),
                    workspace_id: project.id.clone(),
                    parent_id: None,
                    root_id: root.id.clone(),
                },
                true,
            )
            .await?;
        assert!(
            runtime
                .session_of(&root.id)
                .and_then(|session| session.observed_thread(&root.id))
                .is_none()
        );
        assert!(!host.history_database().exists());
        if unreadable_history {
            tokio::fs::create_dir_all(host.root()).await?;
            tokio::fs::write(host.history_database(), b"not a SQLite database").await?;
        }
        let files = SessionFiles::new(&root.id);
        tokio::fs::create_dir_all(workspace.join(files.root())).await?;
        // A stale temp file must not need to satisfy archive temp-directory validation:
        // permanent deletion removes the dedicated session root in one operation.
        tokio::fs::write(workspace.join(files.temp()), b"disposable temp file").await?;
        runtime
            .store
            .database()
            .execute_unprepared(
                "CREATE TRIGGER pause_cold_delete BEFORE UPDATE ON studio_objects
         WHEN NEW.object_kind='threadDelete' AND json_extract(NEW.payload_json,'$.phase')='removing'
         BEGIN SELECT RAISE(ABORT,'pause before physical deletion'); END",
            )
            .await?;
        let error = runtime
            .delete_thread("pause-cold".into(), root.id.clone())
            .await
            .expect_err("the phase commit must reach the injected barrier");
        assert!(
            format!("{error:#}").contains("pause before physical deletion"),
            "{error:#}"
        );
        assert!(
            runtime
                .store
                .product()
                .thread_persistence()
                .shared_history(&root.id)
                .is_none(),
            "cold deletion must not open a history pool"
        );
        assert_eq!(
            tokio::fs::read(workspace.join(files.temp())).await?,
            b"disposable temp file"
        );
        if unreadable_history {
            assert_eq!(
                tokio::fs::read(host.history_database()).await?,
                b"not a SQLite database"
            );
        } else {
            assert!(!host.history_database().exists());
        }
        runtime
            .store
            .database()
            .execute_unprepared("DROP TRIGGER pause_cold_delete")
            .await?;
        runtime
            .delete_thread("finish-cold".into(), root.id.clone())
            .await?
            .context("cold deletion reply")?;
        assert!(!host.root().exists());
        assert!(!workspace.join(files.root()).exists());
        assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
        assert!(
            runtime
                .delete_thread("repeat-cold".into(), root.id.clone())
                .await?
                .is_none()
        );
        runtime.shutdown_runtime().await?;
    }
    Ok(())
}

#[tokio::test]
async fn permanent_delete_removes_active_or_archived_tree_private_files_and_revokes_readers()
-> Result<()> {
    for archived in [false, true] {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime
            .create_thread_with_id("delete-root", &project.id, "root")
            .await?;
        let neighbor = runtime
            .create_thread_with_id("delete-neighbor", &project.id, "neighbor")
            .await?;
        runtime.ensure_thread_owner(&root.id).await?.flush().await?;
        runtime
            .ensure_thread_owner(&neighbor.id)
            .await?
            .flush()
            .await?;
        let child = cold_child(&runtime, &root.clone().into(), "delete-cold-child").await?;
        let grandchild = cold_child(&runtime, &child, "delete-cold-grandchild").await?;
        for (agent, parent) in [(&child.id, &root.id), (&neighbor.id, &neighbor.id)] {
            runtime.store.database().execute_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
            "INSERT INTO agent_evaluations
             (agent_id,parent_agent_id,account_id,model_id,profile_id,mode,preference,turn_id,
              revision,task_category,outcome,comment,created_at,updated_at,evaluation_scope,evaluation_model_id)
             VALUES (?,?,'fixture','model','profile','profile','balanced','final',1,'coding','notRated','original evaluation',1,1,'legacy:fixture','model')",
            [agent.clone().into(), parent.clone().into()])).await?;
        }
        let unrelated_evicted = format!("{}-evicted-child", neighbor.id);
        runtime.store.database().execute_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
            "INSERT INTO agent_evaluation_watermarks(agent_id,parent_agent_id,turn_id,revision,created_at)
             VALUES (?,?,'evicted-turn',3,1),(?,?,'evicted-turn',2,1)",
            [grandchild.id.clone().into(), child.id.clone().into(),
             unrelated_evicted.clone().into(), neighbor.id.clone().into()])).await?;
        let config = runtime.config_runtime.read()?;
        runtime.config_runtime.update(config.revision, |desired| {
            let mut next = desired.clone();
            next.ui.pinned_thread_ids = vec![root.id.clone(), neighbor.id.clone()];
            Ok(next)
        })?;
        let private = PreparationIdentity {
            thread_id: "delete-unpublished".into(),
            workspace_id: project.id.clone(),
            parent_id: Some(root.id.clone()),
            root_id: root.id.clone(),
        };
        runtime
            .store
            .begin_thread_preparation(private.clone())
            .await?;
        let binding = WorkspaceIdentity::canonical(
            WorkspaceEndpoint::Local,
            dunce::canonicalize(&workspace)?
                .to_string_lossy()
                .into_owned(),
        )?;
        runtime
            .store
            .bind_thread_preparation(&private.thread_id, &binding)
            .await?;
        runtime
            .store
            .confirm_preparation_stop(&private.thread_id)
            .await?;
        runtime
            .store
            .set_preparation_disposition(
                &private.thread_id,
                crate::studio::store::thread_preparation::PreparationDisposition::ArchivePreserve,
            )
            .await?;
        runtime
            .store
            .confirm_preparation_retirement(&private.thread_id)
            .await?;
        let ids = [&root.id, &child.id, &grandchild.id, &private.thread_id];
        for id in ids {
            let host = runtime.store.product().session_paths(&project.id, id)?;
            for name in ["notes", "plan", "reports", "resources", "attachments"] {
                tokio::fs::create_dir_all(host.root().join(name)).await?;
                tokio::fs::write(host.root().join(name).join("private"), b"delete this body")
                    .await?;
            }
            let files = SessionFiles::new(id);
            for path in [files.temp(), files.artifacts()] {
                tokio::fs::create_dir_all(workspace.join(&path)).await?;
                tokio::fs::write(
                    workspace.join(path).join("private"),
                    b"delete execution data",
                )
                .await?;
            }
        }
        let neighbor_files = SessionFiles::new(&neighbor.id);
        tokio::fs::write(
            workspace.join(neighbor_files.artifacts()).join("keep"),
            b"neighbor artifact",
        )
        .await?;
        tokio::fs::write(workspace.join("business"), b"ordinary project content").await?;
        if archived {
            runtime
                .archive_thread("archive-delete".into(), root.id.clone())
                .await?
                .context("archive reply")?;
        }
        let old_feed = runtime.open_conversation_feed(&root.id, 16).await?;
        let root_host = runtime
            .store
            .product()
            .session_paths(&project.id, &root.id)?;
        let child_host = runtime
            .store
            .product()
            .session_paths(&project.id, &child.id)?;
        let grandchild_host = runtime
            .store
            .product()
            .session_paths(&project.id, &grandchild.id)?;
        let private_host = runtime
            .store
            .product()
            .session_paths(&project.id, &private.thread_id)?;
        assert!(
            runtime
                .delete_thread("reject-child".into(), child.id.clone())
                .await
                .is_err()
        );
        let result = runtime
            .delete_thread("permanent-delete".into(), root.id.clone())
            .await?
            .context("delete reply")?;
        assert_eq!(result.result.deleted_thread_ids.len(), ids.len());
        for id in ids {
            assert!(result.result.deleted_thread_ids.contains(id));
        }
        assert_eq!(
            result
                .result
                .next_root
                .as_ref()
                .map(|root| root.thread_id.as_str()),
            Some(neighbor.id.as_str())
        );
        assert!(
            old_feed.reset_to_latest(16).await.is_err(),
            "an old ConversationFeed must lose its read qualification"
        );
        for host in [root_host, child_host, grandchild_host, private_host] {
            assert!(!host.root().exists());
        }
        for id in ids {
            assert!(runtime.store.read_thread(id).await?.is_none());
            assert!(!workspace.join(SessionFiles::new(id).root()).exists());
            assert!(runtime.store.thread_preparation(id).await?.is_none());
            let owned = runtime.store.database().query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Sqlite,
            "SELECT 1 FROM studio_objects WHERE owner_id=? AND owner_kind IN ('thread','agent')",
            [id.clone().into()])).await?;
            assert!(owned.is_none(), "private/lease/close records must be gone");
        }
        for id in [&child.id, &grandchild.id] {
            assert!(
                sea_orm::ConnectionTrait::query_one_raw(
                    runtime.store.database(),
                    sea_orm::Statement::from_sql_and_values(
                        sea_orm::DatabaseBackend::Sqlite,
                        "SELECT agent_id FROM agent_evaluations WHERE agent_id=?",
                        [id.clone().into()]
                    )
                )
                .await?
                .is_none()
            );
        }
        assert!(
            runtime
                .store
                .database()
                .query_one_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    "SELECT 1 FROM agent_evaluations WHERE agent_id=?",
                    [neighbor.id.clone().into()]
                ))
                .await?
                .is_some()
        );
        let watermarks = runtime
            .store
            .database()
            .query_all_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT agent_id FROM agent_evaluation_watermarks",
            ))
            .await?;
        assert_eq!(watermarks.len(), 1);
        assert_eq!(
            watermarks[0].try_get::<String>("", "agent_id")?,
            unrelated_evicted
        );
        assert_eq!(
            runtime.config_runtime.read()?.config.ui.pinned_thread_ids,
            vec![neighbor.id.clone()]
        );
        let (session, agent) =
            crate::studio::records::directory_facts_from_thread(&crate::Thread::from(root.clone()));
        let mut delayed =
            crate::studio::records::row_projection(&session.expect("root session"), &agent);
        delayed.title = "late metadata must not restore deletion".into();
        runtime
            .workspaces
            .directory_state
            .apply_thread_delta(vec![delayed], vec![])
            .await?;
        assert!(
            runtime
                .workspaces
                .directory_state
                .thread_snapshot(&root.id)?
                .is_none()
        );
        assert_eq!(
            tokio::fs::read(workspace.join("business")).await?,
            b"ordinary project content"
        );
        assert_eq!(
            tokio::fs::read(workspace.join(neighbor_files.artifacts()).join("keep")).await?,
            b"neighbor artifact"
        );
        assert!(
            !runtime
                .store
                .open_history_reader(&neighbor.id)
                .await?
                .database_id()
                .is_empty()
        );
        assert!(runtime.restore_thread(root.id.clone()).await.is_err());
        assert!(
            runtime
                .delete_thread("duplicate-delete".into(), root.id.clone())
                .await?
                .is_none()
        );
        let operation = runtime
            .store
            .product()
            .thread_delete(&root.id)
            .await?
            .unwrap();
        assert_eq!(operation.phase, DeletePhase::Published);
        assert!(operation.members.is_empty());
        runtime.shutdown_runtime().await?;
        let restarted = StudioRuntime::initialize(options(&home)).await?;
        assert!(restarted.store.read_thread(&root.id).await?.is_none());
        assert!(restarted.store.read_thread(&neighbor.id).await?.is_some());
        restarted.shutdown_runtime().await?;
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn permanent_delete_failure_is_durable_retries_original_binding_and_preserves_neighbor()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let root = runtime
        .create_thread_with_id("retry-delete", &project.id, "root")
        .await?;
    let neighbor = runtime
        .create_thread_with_id("retry-neighbor", &project.id, "neighbor")
        .await?;
    runtime.ensure_thread_owner(&root.id).await?.flush().await?;
    runtime
        .ensure_thread_owner(&neighbor.id)
        .await?
        .flush()
        .await?;
    let files = SessionFiles::new(&root.id);
    let outside = temp.path().join("outside");
    tokio::fs::create_dir(&outside).await?;
    tokio::fs::write(outside.join("keep"), b"outside").await?;
    runtime
        .store
        .database()
        .execute_unprepared(
            "CREATE TRIGGER reject_deleted_phase BEFORE UPDATE ON studio_objects
     WHEN NEW.object_kind='threadDelete' AND json_extract(NEW.payload_json,'$.phase')='dataDeleted'
     BEGIN SELECT RAISE(ABORT,'injected deletion commit failure'); END",
        )
        .await?;
    assert!(
        runtime
            .delete_thread("fail-delete".into(), root.id.clone())
            .await
            .is_err()
    );
    assert_eq!(
        runtime
            .store
            .product()
            .thread_delete(&root.id)
            .await?
            .unwrap()
            .phase,
        DeletePhase::Removing
    );
    assert!(runtime.store.history(&root.id).await.is_err());
    runtime
        .store
        .database()
        .execute_unprepared("DROP TRIGGER reject_deleted_phase")
        .await?;
    runtime.shutdown_runtime().await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    // Retrying a durable host-deleted member must not re-delete a same-path replacement.
    let host = runtime
        .store
        .product()
        .session_paths(&project.id, &root.id)?;
    tokio::fs::create_dir_all(host.root()).await?;
    tokio::fs::write(host.root().join("replacement"), b"preserve replacement").await?;
    let result = runtime
        .delete_thread("retry-delete".into(), root.id.clone())
        .await?
        .context("retry reply")?;
    assert_eq!(result.result.deleted_root_id, root.id);
    assert_eq!(
        tokio::fs::read(host.root().join("replacement")).await?,
        b"preserve replacement"
    );
    assert!(!workspace.join(files.root()).exists());
    assert_eq!(tokio::fs::read(outside.join("keep")).await?, b"outside");
    assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn permanent_delete_effect_before_ack_preserves_host_and_execution_replacements() -> Result<()>
{
    for host_target in [false, true] {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime
            .create_thread_with_id("unknown-delete", &project.id, "root")
            .await?;
        let neighbor = runtime
            .create_thread_with_id("unknown-neighbor", &project.id, "neighbor")
            .await?;
        runtime.ensure_thread_owner(&root.id).await?.flush().await?;
        runtime
            .ensure_thread_owner(&neighbor.id)
            .await?
            .flush()
            .await?;
        let host = runtime
            .store
            .product()
            .session_paths(&project.id, &root.id)?;
        let target = if host_target {
            host.root().to_owned()
        } else {
            workspace.join(SessionFiles::new(&root.id).root())
        };
        let field = if host_target {
            "hostDeleted"
        } else {
            "executionDeleted"
        };
        let started = if host_target {
            "hostRemovalStarted"
        } else {
            "executionRemovalStarted"
        };
        runtime
            .store
            .database()
            .execute_unprepared(&format!(
                "CREATE TRIGGER reject_session_removal_start BEFORE UPDATE ON studio_objects
         WHEN NEW.object_kind='threadDelete'
          AND json_extract(NEW.payload_json,'$.phase')='removing'
          AND json_extract(NEW.payload_json,'$.members[0].{started}')=1
         BEGIN SELECT RAISE(ABORT,'injected started fence failure'); END"
            ))
            .await?;
        assert!(
            runtime
                .delete_thread("unknown-start-failure".into(), root.id.clone())
                .await
                .is_err()
        );
        assert!(
            target.is_dir(),
            "removal cannot outrun its durable started fence"
        );
        runtime
            .store
            .database()
            .execute_unprepared("DROP TRIGGER reject_session_removal_start")
            .await?;
        runtime
            .store
            .database()
            .execute_unprepared(&format!(
                "CREATE TRIGGER reject_session_removal_ack BEFORE UPDATE ON studio_objects
         WHEN NEW.object_kind='threadDelete'
          AND json_extract(NEW.payload_json,'$.phase')='removing'
          AND json_extract(NEW.payload_json,'$.members[0].{field}')=1
         BEGIN SELECT RAISE(ABORT,'injected effect-before-ACK failure'); END"
            ))
            .await?;
        assert!(
            runtime
                .delete_thread("unknown-first".into(), root.id.clone())
                .await
                .is_err()
        );
        assert!(
            !target.exists(),
            "physical removal must precede the injected ACK failure"
        );
        let pending = runtime
            .store
            .product()
            .thread_delete(&root.id)
            .await?
            .context("retained removal")?;
        let member = &pending.members[0];
        assert!(if host_target {
            member.host_removal_started && !member.host_deleted
        } else {
            member.execution_removal_started && !member.execution_deleted
        });
        let mut old_payload = serde_json::to_value(&pending)?;
        let old_member = old_payload["members"][0].as_object_mut().unwrap();
        old_member.remove("hostRemovalStarted");
        old_member.remove("executionRemovalStarted");
        let old: pl_studio_storage::thread_delete::ThreadDeleteOperation =
            serde_json::from_value(old_payload)?;
        assert!(
            old.members[0].host_removal_started && old.members[0].execution_removal_started,
            "old Removing records cannot prove the physical effect was unstarted"
        );
        runtime
            .store
            .database()
            .execute_unprepared("DROP TRIGGER reject_session_removal_ack")
            .await?;
        runtime.shutdown_runtime().await?;
        tokio::fs::create_dir_all(&target).await?;
        tokio::fs::write(target.join("replacement"), b"preserve unknown replacement").await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        assert!(
            runtime
                .delete_thread("unknown-retry".into(), root.id.clone())
                .await
                .is_err(),
            "an unacknowledged removal must never delete a same-path replacement"
        );
        assert_eq!(
            tokio::fs::read(target.join("replacement")).await?,
            b"preserve unknown replacement"
        );
        assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
        // Only this fixture owns the replacement. Once it is absent, retry may reconcile the
        // original removal without issuing another destructive call against an existing object.
        tokio::fs::remove_dir_all(&target).await?;
        runtime
            .delete_thread("unknown-absent".into(), root.id.clone())
            .await?
            .context("absence reconciliation")?;
        assert!(!host.root().exists());
        assert!(!workspace.join(SessionFiles::new(&root.id).root()).exists());
        assert!(
            !runtime
                .store
                .open_history_reader(&neighbor.id)
                .await?
                .database_id()
                .is_empty()
        );
        runtime.shutdown_runtime().await?;
    }
    Ok(())
}

#[tokio::test]
async fn permanent_delete_releases_unregistered_worktree_without_touching_leftovers() -> Result<()>
{
    use crate::{
        agent::worktree::{
            ExecutorWorktreeBackend, WorktreeCreateSpec, WorktreeManager, WorktreeOwnership,
        },
        studio::{
            store::thread_archive::ArchiveScope,
            worktree::worktree_lease::{WorktreeLease, WorktreeLeaseOwnerKind, WorktreeLeaseState},
        },
    };
    for root_owned in [true, false] {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let repository = temp.path().join("repository");
        tokio::fs::create_dir(&repository).await?;
        git_fixture(&repository, &["init", "--quiet"]).await?;
        git_fixture(
            &repository,
            &[
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "fixture",
            ],
        )
        .await?;
        let repository = dunce::canonicalize(repository)?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&repository).await?;
        let manager = WorktreeManager::new(
            home.join("worktrees"),
            repository.clone(),
            std::sync::Arc::new(ExecutorWorktreeBackend::new(
                pl_remote_helper::Executor::local()?,
            )),
        );
        let head = manager.resolve_head(&repository).await?;
        let owner_id = if root_owned {
            "owned-root"
        } else {
            "owned-private-child"
        };
        let ownership = if root_owned {
            WorktreeOwnership::Session {
                thread_id: "owned-root".into(),
            }
        } else {
            WorktreeOwnership::Child {
                child_id: owner_id.into(),
            }
        };
        let handle = manager
            .create(WorktreeCreateSpec {
                repo_root: repository.clone(),
                root_thread_id: "owned-root".into(),
                ownership,
                base_commit: head.clone(),
            })
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let identity = WorkspaceIdentity::canonical(
            WorkspaceEndpoint::Local,
            handle.path.to_string_lossy().into_owned(),
        )?;
        let mut lease = WorktreeLease {
            base_ref: None,
            head_commit: None,
            branch_name: None,
            snapshot_ref: None,
            snapshot_commit: None,
            migration_state: pl_studio_storage::worktree_lease::WorktreeMigrationState::None,
            legacy_path: None,
            git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::Bound,
            revision: 1,
            state: WorktreeLeaseState::Prepared,
            owner_kind: if root_owned {
                WorktreeLeaseOwnerKind::Session
            } else {
                WorktreeLeaseOwnerKind::Child
            },
            owner_thread_id: owner_id.into(),
            root_thread_id: "owned-root".into(),
            workspace_id: project.id.clone(),
            ssh_alias: None,
            repository_root: repository.to_string_lossy().into_owned(),
            path: identity.root.clone(),
            base_commit: head,
        };
        runtime
            .store
            .bind_workspace_identity(owner_id, &identity)
            .await?;
        runtime
            .workspaces
            .worktrees
            .record_durable(lease.clone())
            .await?;
        lease.transition(WorktreeLeaseState::Active);
        runtime.workspaces.worktrees.record_durable(lease).await?;
        let root = if root_owned {
            let (delta, session, agent) = DirectoryDelta::register_session(
                pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
                    session_id: "owned-root".into(),
                    workspace_id: &project.id,
                    title: "owned",
                    mode: crate::mode::ThreadModeId::auto(),
                    workspace_mode: crate::ThreadWorkspaceMode::Worktree,
                    workspace_path: identity.root.clone(),
                    role: crate::config::ROOT_AGENT_ROUTE_KEY,
                },
            );
            runtime
                .workspaces
                .directory_state
                .commit_directory(delta)
                .await?;
            let root = crate::studio::ThreadRecord::from_directory_thread(
                crate::studio::records::thread_projection(&session, &agent, |id| {
                    runtime
                        .store
                        .product()
                        .catalog()
                        .get_agent(id)
                        .map(|agent| agent.thread_id)
                })?,
            );
            runtime.ensure_thread_owner(&root.id).await?;
            root
        } else {
            let root = runtime
                .create_thread_with_id("owned-root", &project.id, "local root")
                .await?;
            let preparation = PreparationIdentity {
                thread_id: owner_id.into(),
                workspace_id: project.id.clone(),
                parent_id: Some(root.id.clone()),
                root_id: root.id.clone(),
            };
            runtime.store.begin_thread_preparation(preparation).await?;
            runtime
                .store
                .bind_thread_preparation(owner_id, &identity)
                .await?;
            runtime.store.confirm_preparation_stop(owner_id).await?;
            runtime
                .store
                .confirm_preparation_retirement(owner_id)
                .await?;
            root
        };

        let neighbor = runtime
            .create_thread_with_id("neighbor", &project.id, "neighbor")
            .await?;
        runtime.shutdown_runtime().await?;
        git_fixture(
            &repository,
            &[
                "worktree",
                "remove",
                "--force",
                handle.path.to_str().unwrap(),
            ],
        )
        .await?;
        tokio::fs::create_dir_all(&handle.path).await?;
        let leftover = handle.path.join("keep.txt");
        tokio::fs::write(&leftover, b"unowned content").await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        assert!(
            runtime
                .archive_thread("archive-orphan".into(), root.id.clone())
                .await
                .is_err()
        );
        runtime
            .delete_thread("delete-orphan".into(), root.id.clone())
            .await?
            .context("delete must complete")?;
        assert_eq!(tokio::fs::read(&leftover).await?, b"unowned content");
        assert!(runtime.store.read_thread(&root.id).await?.is_none());
        assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
        assert!(
            runtime
                .store
                .thread_archive(&ArchiveScope::Thread(root.id.clone()))
                .await?
                .is_none()
        );
        runtime.shutdown_runtime().await?;
        let reopened = StudioRuntime::initialize(options(&home)).await?;
        assert!(reopened.store.read_thread(&root.id).await?.is_none());
        assert!(reopened.store.read_thread(&neighbor.id).await?.is_some());
        assert_eq!(tokio::fs::read(&leftover).await?, b"unowned content");
        reopened.shutdown_runtime().await?;
    }
    Ok(())
}

mod required {
    //! The original private owner may stop for deletion without a successful preservation receipt.
    use super::*;
    use crate::studio::ThreadRecord;

    #[tokio::test]
    async fn permanent_delete_sealed_missing_public_member_retries_frozen_scope() -> Result<()> {
        use crate::studio::store::thread_archive::ArchiveScope;
        for missing_root in [false, true] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _endpoint = configure(&home).await?;
            let workspace = temp.path().join("workspace");
            tokio::fs::create_dir_all(&workspace).await?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&workspace).await?;
            let root = runtime
                .create_thread_with_id("missing-public-root", &project.id, "root")
                .await?;
            let middle =
                cold_child(&runtime, &root.clone().into(), "missing-public-middle").await?;
            let leaf = cold_child(&runtime, &middle, "missing-public-leaf").await?;
            let neighbor = runtime
                .create_thread_with_id("missing-public-neighbor", &project.id, "keep")
                .await?;
            let binding = WorkspaceIdentity::canonical(
                WorkspaceEndpoint::Local,
                dunce::canonicalize(&workspace)?
                    .to_string_lossy()
                    .into_owned(),
            )?;
            for id in [&root.id, &middle.id, &leaf.id, &neighbor.id] {
                runtime.store.bind_workspace_identity(id, &binding).await?;
                let execution = workspace.join(SessionFiles::new(id).root());
                tokio::fs::create_dir_all(&execution).await?;
                tokio::fs::write(execution.join("marker"), id).await?;
            }
            runtime
                .store
                .database()
                .execute_unprepared(
                    "CREATE TRIGGER pause_missing_public BEFORE UPDATE ON studio_objects
         WHEN NEW.object_kind='threadDelete' AND json_extract(NEW.payload_json,'$.phase')='removing'
         BEGIN SELECT RAISE(ABORT,'pause sealed public deletion'); END",
                )
                .await?;
            let error = runtime
                .delete_thread("freeze-missing-public".into(), root.id.clone())
                .await
                .expect_err("retain a sealed deletion before physical cleanup");
            assert!(
                format!("{error:#}").contains("pause sealed public deletion"),
                "{error:#}"
            );
            let deletion = runtime
                .store
                .product()
                .thread_delete(&root.id)
                .await?
                .unwrap();
            assert_eq!(deletion.phase, DeletePhase::Sealed);
            let scope = ArchiveScope::Thread(root.id.clone());
            let frozen = runtime.store.thread_archive(&scope).await?.unwrap();
            assert_eq!(frozen.members.len(), 3);
            let tree = runtime.store.read_directory_tree(&root.id).await?;
            let mut extra = tree.clone();
            let mut unadmitted = tree[0].clone();
            unadmitted.agent.thread_id = "outside-sealed-scope".into();
            extra.push(unadmitted);
            assert!(
                runtime
                    .freeze_thread_removal(scope.clone(), &extra, &[])
                    .await
                    .is_err()
            );
            assert!(
                runtime
                    .store
                    .thread_preparation("outside-sealed-scope")
                    .await?
                    .is_none()
            );
            for field in ["workspace", "root", "parent", "binding"] {
                let mut changed = tree.clone();
                let member = changed
                    .iter_mut()
                    .find(|thread| thread.agent.thread_id == middle.id)
                    .unwrap();
                match field {
                    "workspace" => member.session.workspace_id = "different-workspace".into(),
                    "root" => member.root_thread_id = neighbor.id.clone(),
                    "parent" => member.parent_thread_id = Some(neighbor.id.clone()),
                    // Change the frozen original, rather than asking a mutable path to override it.
                    "binding" => {}
                    _ => unreachable!(),
                }
                if field == "binding" {
                    let mut conflicting = frozen.clone();
                    conflicting
                        .members
                        .iter_mut()
                        .find(|member| member.thread_id == middle.id)
                        .unwrap()
                        .execution
                        .root
                        .push_str("-replacement");
                    conflicting.changed()?;
                    runtime.store.save_thread_archive(&conflicting).await?;
                    assert!(
                        runtime
                            .freeze_thread_removal(scope.clone(), &tree, &[])
                            .await
                            .is_err()
                    );
                    let mut restored = frozen.clone();
                    restored.revision = conflicting.revision;
                    restored.changed()?;
                    runtime.store.save_thread_archive(&restored).await?;
                } else {
                    assert!(
                        runtime
                            .freeze_thread_removal(scope.clone(), &changed, &[])
                            .await
                            .is_err(),
                        "{field}"
                    );
                }
            }
            runtime
                .workspaces
                .directory_state
                .drain_directory_writes()
                .await?;
            let missing = if missing_root { &root.id } else { &leaf.id };
            let catalog = runtime.store.product().catalog();
            // Remove the canonical row while keeping the originally frozen operation.
            catalog
                .apply_delta(
                    pl_studio_storage::catalog::CatalogDelta {
                        thread_deletions: vec![missing.clone()],
                        ..Default::default()
                    },
                    pl_studio_session::unix_seconds(),
                )
                .await?;
            assert!(runtime.store.read_thread(missing).await?.is_none());
            let remaining = runtime.store.read_directory_tree(&root.id).await?;
            let retried = runtime
                .freeze_thread_removal(scope.clone(), &remaining, &[])
                .await?;
            assert_eq!(retried.members.len(), frozen.members.len());
            for original in &frozen.members {
                let member = retried
                    .members
                    .iter()
                    .find(|member| member.thread_id == original.thread_id)
                    .unwrap();
                assert_eq!(member.execution, original.execution);
                assert_eq!(member.host_session, original.host_session);
            }
            runtime
                .store
                .database()
                .execute_unprepared("DROP TRIGGER pause_missing_public")
                .await?;
            let reply = runtime
                .delete_thread("retry-missing-public".into(), root.id.clone())
                .await?
                .unwrap();
            assert_eq!(reply.result.deleted_thread_ids, deletion.thread_ids);
            for original in &frozen.members {
                assert!(!original.host_session.exists());
                assert!(
                    !workspace
                        .join(SessionFiles::new(&original.thread_id).root())
                        .exists()
                );
            }
            assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
            assert_eq!(
                tokio::fs::read(
                    workspace
                        .join(SessionFiles::new(&neighbor.id).root())
                        .join("marker")
                )
                .await?,
                neighbor.id.as_bytes()
            );
            runtime.shutdown_runtime().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn permanent_delete_cold_private_remove_progress_preserves_replacements_after_restart()
    -> Result<()> {
        use crate::studio::store::{
            thread_archive::ArchiveScope,
            thread_preparation::{PreparationBinding, PreparationDisposition},
        };
        for (cleaned, missing_progress) in [(true, false), (false, false), (false, true)] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _endpoint = configure(&home).await?;
            let workspace = temp.path().join("workspace");
            tokio::fs::create_dir_all(&workspace).await?;
            let workspace = dunce::canonicalize(workspace)?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&workspace).await?;
            let root = runtime
                .create_thread_with_id("retired-private-root", &project.id, "root")
                .await?;
            let id = "retired-private-child";
            let identity = PreparationIdentity {
                thread_id: id.into(),
                workspace_id: project.id.clone(),
                parent_id: Some(root.id.clone()),
                root_id: root.id.clone(),
            };
            runtime
                .store
                .record_thread_preparation(identity.clone(), false)
                .await?;
            let binding = WorkspaceIdentity::canonical(
                WorkspaceEndpoint::Local,
                workspace.to_string_lossy().into_owned(),
            )?;
            runtime.store.bind_thread_preparation(id, &binding).await?;
            runtime.store.bind_workspace_identity(id, &binding).await?;
            runtime
                .store
                .prepare_host_execution_workspace(
                    &identity,
                    &tokio_util::sync::CancellationToken::new(),
                )
                .await?;
            let execution = workspace.join(SessionFiles::new(id).root());
            tokio::fs::create_dir_all(&execution).await?;
            tokio::fs::write(execution.join("sentinel"), b"original private allocation").await?;
            runtime.store.confirm_preparation_stop(id).await?;
            let stopped = runtime.store.thread_preparation(id).await?.unwrap();
            if !cleaned {
                runtime.store.database().execute_unprepared(
                    "CREATE TRIGGER reject_private_workspace_ack BEFORE UPDATE ON studio_objects
                     WHEN NEW.object_kind='threadPreparation'
                      AND json_extract(NEW.payload_json,'$.workspaceCleanup.cleaned')=1
                     BEGIN SELECT RAISE(ABORT,'private workspace ACK failure'); END",
                ).await?;
            }
            let retirement = runtime
                .session_commands
                .thread_factory
                .retire_failed_preparation(&stopped, None)
                .await;
            if cleaned {
                retirement?;
            } else {
                assert!(retirement.is_err());
                runtime
                    .store
                    .database()
                    .execute_unprepared("DROP TRIGGER reject_private_workspace_ack")
                    .await?;
                // Reproduce an older persisted retirement cut. The current factory correctly
                // refuses this ACK while cleanup is pending; deletion must still read that cut.
                let mut legacy = runtime.store.thread_preparation(id).await?.unwrap();
                legacy.retired = true;
                if missing_progress {
                    legacy.workspace_cleanup = None;
                }
                pl_studio_storage::studio_objects::checked_bump_revision(
                    &mut legacy.revision,
                    "legacy private retirement fixture",
                )?;
                pl_studio_storage::studio_objects::put_object(
                    runtime.store.database(),
                    id,
                    &legacy,
                    crate::studio::unix_seconds(),
                )
                .await?;
            }
            let record = runtime.store.thread_preparation(id).await?.unwrap();
            assert!(record.retired && !record.published);
            assert_eq!(record.disposition, PreparationDisposition::Remove);
            if missing_progress {
                assert!(record.workspace_cleanup.is_none());
            } else {
                let progress = record.workspace_cleanup.unwrap();
                assert!(progress.removal_started);
                assert_eq!(progress.cleaned, cleaned);
            }
            assert!(!execution.exists());
            tokio::fs::create_dir_all(&execution).await?;
            tokio::fs::write(
                execution.join("sentinel"),
                b"replacement private allocation",
            )
            .await?;
            runtime.shutdown_runtime().await?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            runtime.store.database().execute_unprepared(
                "CREATE TRIGGER inspect_private_takeover BEFORE UPDATE ON studio_objects
                 WHEN NEW.object_kind='threadDelete' AND json_extract(NEW.payload_json,'$.phase')='removing'
                 BEGIN SELECT RAISE(ABORT,'inspect private takeover'); END",
            ).await?;
            let error = runtime
                .delete_thread("freeze-retired-private".into(), root.id.clone())
                .await
                .unwrap_err();
            assert!(
                format!("{error:#}").contains("inspect private takeover"),
                "{error:#}"
            );
            let deletion = runtime
                .store
                .product()
                .thread_delete(&root.id)
                .await?
                .unwrap();
            assert_eq!(deletion.phase, DeletePhase::Sealed);
            let child = deletion
                .members
                .iter()
                .find(|member| member.identity.thread_id == id)
                .unwrap();
            assert_eq!(
                child.execution,
                PreparationBinding::Bound {
                    identity: binding.clone()
                }
            );
            assert!(child.execution_removal_started);
            assert_eq!(child.execution_deleted, cleaned);
            let archive = runtime
                .store
                .thread_archive(&ArchiveScope::Thread(root.id.clone()))
                .await?
                .unwrap();
            let child = archive
                .private_members
                .iter()
                .find(|member| member.identity.thread_id == id)
                .unwrap();
            assert_eq!(
                child.binding,
                PreparationBinding::Bound { identity: binding }
            );
            let frozen = child.workspace_cleanup.unwrap();
            assert!(frozen.removal_started);
            assert_eq!(frozen.cleaned, cleaned);
            // After takeover, frozen journals must retain both binding and progress even if
            // the auxiliary preparation disappears before a Sealed re-freeze.
            runtime.store.database().execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "DELETE FROM studio_objects WHERE owner_kind='thread' AND object_kind='threadPreparation' AND owner_id=?",
                [id.into()],
            )).await?;
            runtime
                .store
                .database()
                .execute_unprepared("DROP TRIGGER inspect_private_takeover")
                .await?;
            runtime.shutdown_runtime().await?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let result = runtime
                .delete_thread("resume-retired-private".into(), root.id.clone())
                .await;
            if cleaned {
                result?.context("completed private cleanup must not be replayed")?;
            } else {
                let error =
                    result.expect_err("pending private cleanup must preserve its replacement");
                assert!(
                    format!("{error:#}").contains("避免误删替换对象"),
                    "{error:#}"
                );
                let deletion = runtime
                    .store
                    .product()
                    .thread_delete(&root.id)
                    .await?
                    .unwrap();
                assert_eq!(deletion.phase, DeletePhase::Removing);
                let child = deletion
                    .members
                    .iter()
                    .find(|member| member.identity.thread_id == id)
                    .unwrap();
                assert!(child.execution_removal_started && !child.execution_deleted);
            }
            assert_eq!(
                tokio::fs::read(execution.join("sentinel")).await?,
                b"replacement private allocation"
            );
            if !cleaned {
                runtime.shutdown_runtime().await?;
                let runtime = StudioRuntime::initialize(options(&home)).await?;
                assert!(
                    runtime
                        .delete_thread("retry-private-pending".into(), root.id.clone())
                        .await
                        .is_err()
                );
                assert_eq!(
                    tokio::fs::read(execution.join("sentinel")).await?,
                    b"replacement private allocation"
                );
                tokio::fs::remove_dir_all(&execution).await?;
                runtime
                    .delete_thread("reconcile-private-absence".into(), root.id.clone())
                    .await?
                    .context("original private removal settled by absence")?;
                runtime.shutdown_runtime().await?;
            } else {
                runtime.shutdown_runtime().await?;
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn permanent_delete_cold_private_preparations_join_and_retire_after_restart() -> Result<()>
    {
        use crate::studio::store::thread_preparation::{PreparationBinding, PreparationSave};
        for restart in [false, true] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _endpoint = configure(&home).await?;
            let workspace = temp.path().join("workspace");
            tokio::fs::create_dir_all(&workspace).await?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&workspace).await?;
            let root = runtime
                .create_thread_with_id("cold-private-root", &project.id, "root")
                .await?;
            let neighbor = runtime
                .create_thread_with_id("cold-private-neighbor", &project.id, "keep")
                .await?;
            let id = "cold-private-child";
            runtime
                .store
                .record_thread_preparation(
                    PreparationIdentity {
                        thread_id: id.into(),
                        workspace_id: project.id.clone(),
                        parent_id: Some(root.id.clone()),
                        root_id: root.id.clone(),
                    },
                    false,
                )
                .await?;
            let binding = WorkspaceIdentity::canonical(
                WorkspaceEndpoint::Local,
                dunce::canonicalize(&workspace)?
                    .to_string_lossy()
                    .into_owned(),
            )?;
            runtime.store.bind_thread_preparation(id, &binding).await?;
            // A durable obligation from a previous owner must not require loading its cold store.
            runtime
                .store
                .require_preparation_save(id, "departed-incarnation", 7)
                .await?;
            let host = runtime.store.product().session_paths(&project.id, id)?;
            tokio::fs::create_dir_all(host.root()).await?;
            tokio::fs::write(host.history_database(), b"unreadable private content").await?;
            let execution = workspace.join(SessionFiles::new(id).root());
            tokio::fs::create_dir_all(&execution).await?;
            tokio::fs::write(execution.join("artifact"), b"private").await?;
            let runtime = if restart {
                runtime.shutdown_runtime().await?;
                StudioRuntime::initialize(options(&home)).await?
            } else {
                runtime
            };
            runtime
                .store
                .database()
                .execute_unprepared(
                    "CREATE TRIGGER inspect_cold_private BEFORE UPDATE ON studio_objects
         WHEN NEW.object_kind='threadDelete' AND json_extract(NEW.payload_json,'$.phase')='removing'
         BEGIN SELECT RAISE(ABORT,'inspect cold private stop'); END",
                )
                .await?;
            let error = runtime
                .delete_thread("inspect-cold-private".into(), root.id.clone())
                .await
                .expect_err("inspect ACK before physical deletion");
            assert!(
                format!("{error:#}").contains("inspect cold private stop"),
                "{error:#}"
            );
            let record = runtime.store.thread_preparation(id).await?.unwrap();
            assert!(record.stopped && record.deletion_stopped && record.retired);
            assert_eq!(record.save, PreparationSave::Required);
            assert_eq!(
                record.binding,
                PreparationBinding::Bound { identity: binding }
            );
            assert!(record.storage.unwrap().closed_receipt.is_none());
            assert!(
                runtime
                    .store
                    .product()
                    .thread_persistence()
                    .shared_history(id)
                    .is_none()
            );
            assert_eq!(
                tokio::fs::read(host.history_database()).await?,
                b"unreadable private content"
            );
            runtime
                .store
                .database()
                .execute_unprepared("DROP TRIGGER inspect_cold_private")
                .await?;
            runtime
                .delete_thread("finish-cold-private".into(), root.id.clone())
                .await?
                .unwrap();
            assert!(!host.root().exists());
            assert!(!execution.exists());
            assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
            runtime.shutdown_runtime().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn permanent_delete_missing_frozen_private_and_failed_member_continue_independent_items()
    -> Result<()> {
        use crate::studio::store::thread_archive::ArchiveScope;
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime
            .create_thread_with_id("continue-root", &project.id, "root")
            .await?;
        let neighbor = runtime
            .create_thread_with_id("continue-neighbor", &project.id, "keep")
            .await?;
        let id = "continue-private";
        let identity = PreparationIdentity {
            thread_id: id.into(),
            workspace_id: project.id.clone(),
            parent_id: Some(root.id.clone()),
            root_id: root.id.clone(),
        };
        runtime
            .store
            .record_thread_preparation(identity, false)
            .await?;
        runtime
            .store
            .bind_thread_preparation(
                id,
                &WorkspaceIdentity::canonical(
                    WorkspaceEndpoint::Local,
                    dunce::canonicalize(&workspace)?
                        .to_string_lossy()
                        .into_owned(),
                )?,
            )
            .await?;
        let host = runtime.store.product().session_paths(&project.id, id)?;
        tokio::fs::create_dir_all(host.root()).await?;
        let execution = workspace.join(SessionFiles::new(id).root());
        tokio::fs::create_dir_all(&execution).await?;
        let tree = runtime.store.read_directory_tree(&root.id).await?;
        let archive = runtime
            .freeze_thread_removal(ArchiveScope::Thread(root.id.clone()), &tree, &[])
            .await?;
        runtime.store.save_thread_archive(&archive).await?;
        runtime
            .store
            .database()
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "DELETE FROM studio_objects WHERE owner_id=? AND object_kind='threadPreparation'",
                [id.into()],
            ))
            .await?;
        let failed = workspace.join(SessionFiles::new(&root.id).root());
        if failed.exists() {
            tokio::fs::remove_dir_all(&failed).await?;
        }
        tokio::fs::create_dir_all(failed.parent().unwrap()).await?;
        tokio::fs::write(&failed, b"preserve wrong target kind").await?;
        runtime
            .delete_thread("continue-delete".into(), root.id.clone())
            .await
            .expect_err("one unsafe target");
        let operation = runtime
            .store
            .product()
            .thread_delete(&root.id)
            .await?
            .unwrap();
        assert_eq!(operation.phase, DeletePhase::Removing);
        let private = operation
            .members
            .iter()
            .find(|member| member.identity.thread_id == id)
            .unwrap();
        assert!(private.execution_deleted && private.host_deleted);
        assert!(!execution.exists() && !host.root().exists());
        assert_eq!(
            tokio::fs::read(&failed).await?,
            b"preserve wrong target kind"
        );
        assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
        // Completed siblings must not be re-deleted when a retry encounters a replacement.
        tokio::fs::create_dir_all(&execution).await?;
        tokio::fs::write(execution.join("replacement"), b"keep").await?;
        tokio::fs::remove_file(&failed).await?;
        runtime
            .delete_thread("continue-retry".into(), root.id)
            .await?
            .unwrap();
        assert_eq!(
            tokio::fs::read(execution.join("replacement")).await?,
            b"keep"
        );
        runtime.shutdown_runtime().await?;
        Ok(())
    }
    use crate::studio::store::thread_preparation::{PreparationBinding, PreparationSave};
    #[tokio::test]
    async fn permanent_delete_private_required_save_records_real_stop_without_save_ack()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime
            .create_thread_with_id("delete-private-root", &project.id, "root")
            .await?;
        runtime.ensure_thread_owner(&root.id).await?.flush().await?;
        let id = "delete-private-required";
        let mut private = crate::Thread::placeholder(id);
        private.role = "fixture".into();
        private.workspace_id = project.id.clone();
        private.workspace_path = workspace.to_string_lossy().into_owned();
        private.root_thread_id = root.id.clone();
        private.parent_thread_id = Some(root.id.clone());
        let (_, agent) = crate::studio::records::directory_facts_from_thread(&private);
        runtime
            .workspaces
            .directory_state
            .commit_directory(DirectoryDelta {
                agent_upserts: vec![agent],
                ..Default::default()
            })
            .await?;
        runtime
            .store
            .begin_thread_preparation(PreparationIdentity {
                thread_id: id.into(),
                workspace_id: project.id.clone(),
                parent_id: Some(root.id.clone()),
                root_id: root.id.clone(),
            })
            .await?;
        let binding = WorkspaceIdentity::canonical(
            WorkspaceEndpoint::Local,
            dunce::canonicalize(&workspace)?
                .to_string_lossy()
                .into_owned(),
        )?;
        runtime.store.bind_thread_preparation(id, &binding).await?;
        let sink = ThreadStorageSink::new(runtime.store.clone(), private).await?;
        let current_file = runtime
            .store
            .product()
            .registered_session_paths(id)?
            .context_database();
        tokio::fs::create_dir_all(&current_file).await?;
        let projection = spawn_live_projection_for_thread(runtime.store.clone(), id);
        let mut spec =
            crate::test_support::archive_test_spec(id.into(), Some(root.id.clone()), &workspace);
        spec.history_sink = Some(sink.binding());
        spec.initial_extensions.insert(
            "fixture.private-required".into(),
            any_agent::context::OpaquePayload::text("valid initialization"),
        );
        let thread = runtime
            .session_for_roots(std::slice::from_ref(&root.id))?
            .assemble(spec)
            .await?;
        // This fixture targets deletion of a failed save, not observer initialization failure.
        let ready = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            runtime.thread_session_meta(id),
        )
        .await??;
        assert_eq!(ready.owner_epoch, thread.runtime_epoch().to_string());
        let conversation = runtime.store.conversation_store(id).await?;
        let current_writer = runtime
            .store
            .product()
            .thread_persistence()
            .current_writer(
                id,
                runtime
                    .store
                    .product()
                    .registered_session_paths(id)?
                    .root()
                    .to_path_buf(),
            )
            .await?;
        let save_error = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            conversation.flush_current(thread.runtime_epoch()),
        )
        .await?
        .expect_err("the private owner must retain its real Current failure");
        ensure!(
            format!("{save_error:#}").contains("context.sqlite"),
            "{save_error:#}"
        );
        let record = runtime
            .store
            .thread_preparation(id)
            .await?
            .context("retained private owner")?;
        assert_eq!(record.save, PreparationSave::Required);
        assert!(!record.stopped);
        let before = current_writer
            .snapshot()
            .error
            .map(|error| error.to_string())
            .context("blocked private current save failure")?;
        assert!(
            runtime
                .session_of(id)
                .and_then(|session| session.observed_thread(id))
                .is_some()
        );
        assert!(
            !workspace.join(SessionFiles::new(id).root()).exists(),
            "the first execution removal must also handle an absent bound session"
        );
        runtime
            .store
            .database()
            .execute_unprepared(
                "CREATE TRIGGER inspect_private_stop BEFORE UPDATE ON studio_objects
     WHEN NEW.object_kind='threadDelete' AND json_extract(NEW.payload_json,'$.phase')='removing'
     BEGIN SELECT RAISE(ABORT,'inspect deletion stop without save'); END",
            )
            .await?;
        let error = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            runtime.delete_thread("inspect-private".into(), root.id.clone()),
        )
        .await?
        .expect_err("inspect the retained stop ACK before physical deletion");
        ensure!(
            format!("{error:#}").contains("inspect deletion stop without save"),
            "{error:#}"
        );
        projection.await?;
        let stopped = runtime
            .store
            .thread_preparation(id)
            .await?
            .context("private stop ACK")?;
        assert!(stopped.stopped && stopped.retired && stopped.deletion_stopped);
        assert_eq!(stopped.save, PreparationSave::Required);
        assert!(stopped.storage.as_ref().unwrap().closed_receipt.is_none());
        assert_eq!(
            stopped.binding,
            PreparationBinding::Bound { identity: binding }
        );
        assert_eq!(
            current_writer
                .snapshot()
                .error
                .map(|error| error.to_string()),
            Some(before),
            "deletion must not retry or replace the original Current failure"
        );
        assert!(
            runtime
                .session_of(id)
                .and_then(|session| session.observed_thread(id))
                .is_none()
        );
        runtime
            .store
            .database()
            .execute_unprepared("DROP TRIGGER inspect_private_stop")
            .await?;
        runtime
            .delete_thread("finish-private".into(), root.id)
            .await?
            .context("private deletion reply")?;
        assert!(runtime.store.thread_preparation(id).await?.is_none());
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test]
    async fn permanent_delete_unpublished_bound_root_retries_after_restart() -> Result<()> {
        use crate::studio::store::thread_archive::ArchiveScope;
        for (restart, remote) in [(false, false), (true, false), (false, true), (true, true)] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _endpoint = configure(&home).await?;
            let workspace = temp.path().join("workspace");
            tokio::fs::create_dir_all(&workspace).await?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&workspace).await?;
            // Publish only directory identity: the original preparation never attached storage.
            let (delta, session, agent) = DirectoryDelta::register_session(
                pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
                    session_id: "private-root".into(),
                    workspace_id: &project.id,
                    title: "root",
                    mode: crate::mode::ThreadModeId::auto(),
                    workspace_mode: crate::ThreadWorkspaceMode::Local,
                    workspace_path: workspace.to_string_lossy().into_owned(),
                    role: crate::config::ROOT_AGENT_ROUTE_KEY,
                },
            );
            runtime
                .workspaces
                .directory_state
                .commit_directory(delta)
                .await?;
            let root = ThreadRecord::from_directory_thread(
                crate::studio::records::thread_projection(&session, &agent, |id| {
                    runtime
                        .store
                        .product()
                        .catalog()
                        .get_agent(id)
                        .map(|agent| agent.thread_id)
                })?,
            );
            let neighbor = runtime
                .create_thread_with_id("private-root-neighbor", &project.id, "keep")
                .await?;
            runtime
                .store
                .record_thread_preparation(
                    PreparationIdentity {
                        thread_id: root.id.clone(),
                        workspace_id: project.id.clone(),
                        parent_id: None,
                        root_id: root.id.clone(),
                    },
                    false,
                )
                .await?;
            let binding = if remote {
                WorkspaceIdentity::canonical(
                    WorkspaceEndpoint::Ssh {
                        host: "fixture.invalid".into(),
                        port: 22,
                        username: "fixture".into(),
                    },
                    "/isolated/workspace".into(),
                )?
            } else {
                WorkspaceIdentity::canonical(
                    WorkspaceEndpoint::Local,
                    dunce::canonicalize(&workspace)?
                        .to_string_lossy()
                        .into_owned(),
                )?
            };
            runtime
                .store
                .bind_thread_preparation(&root.id, &binding)
                .await?;
            let execution = workspace.join(SessionFiles::new(&root.id).root());
            tokio::fs::create_dir_all(&execution).await?;
            tokio::fs::write(execution.join("marker"), b"remove").await?;
            let host = runtime
                .store
                .product()
                .session_paths(&project.id, &root.id)?;
            tokio::fs::create_dir_all(host.root()).await?;
            tokio::fs::write(host.root().join("marker"), b"host").await?;
            runtime
                .workspaces
                .directory_state
                .drain_directory_writes()
                .await?;
            // Retirement must release resources without writing a child-failure projection.
            // The directory becomes writable again before actual deletion publication.
            let catalog = runtime.store.product().paths().catalog_file();
            let catalog_bytes = tokio::fs::read(&catalog).await?;
            tokio::fs::remove_file(&catalog).await?;
            tokio::fs::create_dir(&catalog).await?;
            runtime
                .store
                .database()
                .execute_unprepared(
                    "CREATE TRIGGER pause_private_root BEFORE UPDATE ON studio_objects
         WHEN NEW.object_kind='threadDelete' AND json_extract(NEW.payload_json,'$.phase')='removing'
         BEGIN SELECT RAISE(ABORT,'pause private root deletion'); END",
                )
                .await?;
            let error = runtime
                .delete_thread("pause-private-root".into(), root.id.clone())
                .await
                .expect_err("pause before removal");
            ensure!(
                format!("{error:#}").contains("pause private root deletion"),
                "{error:#}"
            );
            let archive = runtime
                .store
                .thread_archive(&ArchiveScope::Thread(root.id.clone()))
                .await?
                .unwrap();
            assert!(archive.members.is_empty());
            assert_eq!(archive.private_members.len(), 1);
            let preparation = runtime.store.thread_preparation(&root.id).await?.unwrap();
            assert!(preparation.stopped && preparation.retired && preparation.deletion_stopped);
            assert!(!preparation.published && preparation.storage.is_none());
            assert!(execution.exists());
            assert_eq!(
                runtime
                    .store
                    .product()
                    .catalog()
                    .get_agent(&root.id)
                    .unwrap()
                    .native_status(),
                agent.native_status()
            );
            tokio::fs::remove_dir(&catalog).await?;
            tokio::fs::write(&catalog, catalog_bytes).await?;
            runtime
                .store
                .database()
                .execute_unprepared("DROP TRIGGER pause_private_root")
                .await?;
            let runtime = if restart {
                runtime.shutdown_runtime().await?;
                StudioRuntime::initialize(options(&home)).await?
            } else {
                runtime
            };
            let result = runtime
                .delete_thread("finish-private-root".into(), root.id.clone())
                .await;
            if remote {
                // No real SSH service is contacted. Retirement must finish even when its original
                // endpoint is unavailable; independent host removal still proceeds, with remote
                // cleanup retained as a real failure rather than silently falling back to local.
                let error = result.expect_err("unconfigured original endpoint must remain pending");
                ensure!(
                    format!("{error:#}")
                        .contains("delete frozen SSH endpoint is no longer configured"),
                    "{error:#}"
                );
                let operation = runtime
                    .store
                    .product()
                    .thread_delete(&root.id)
                    .await?
                    .unwrap();
                assert_eq!(operation.phase, DeletePhase::Removing);
                assert!(operation.members[0].host_deleted);
                assert!(!operation.members[0].execution_deleted);
                assert!(execution.exists());
                assert!(runtime.store.read_thread(&root.id).await?.is_some());
            } else {
                result?.context("root deletion must finish")?;
                assert!(!execution.exists());
                assert!(runtime.store.read_thread(&root.id).await?.is_none());
            }
            assert!(!host.root().exists());
            assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
            runtime.shutdown_runtime().await?;
        }
        Ok(())
    }
}

mod auxiliary {
    //! Deletion isolates undecodable auxiliary rows while ordinary reads remain strict.
    use super::*;
    use std::sync::{Arc, Mutex};
    use tracing::{Subscriber, field::Visit, span};

    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<String>>>);

    impl Visit for Captured {
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.0
                .lock()
                .unwrap()
                .push(format!("{}={value}", field.name()));
        }
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0
                .lock()
                .unwrap()
                .push(format!("{}={value:?}", field.name()));
        }
    }

    impl Subscriber for Captured {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            metadata.target().starts_with("pl_studio_runtime")
                || metadata.target() == "pl_studio_storage::studio_objects"
                || metadata.target() == "pl_studio_session::session_service::delete_command"
        }
        fn new_span(&self, attributes: &span::Attributes<'_>) -> span::Id {
            attributes.record(&mut self.clone());
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            span::Id::from_u64(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
        }
        fn record(&self, _: &span::Id, values: &span::Record<'_>) {
            values.record(&mut self.clone());
        }
        fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            event.record(&mut self.clone());
        }
        fn enter(&self, _: &span::Id) {}
        fn exit(&self, _: &span::Id) {}
    }

    async fn damaged_aux(
        runtime: &StudioRuntime,
        kind: &str,
        owner: &str,
        object: &str,
        schema: i64,
        payload: &str,
    ) -> Result<()> {
        runtime
            .store
            .database()
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT OR REPLACE INTO studio_objects
     (owner_kind,owner_id,object_kind,revision,schema_version,payload_json,payload_hash,updated_at)
     VALUES (?,?,?,1,?,?,?,0)",
                [
                    kind.into(),
                    owner.into(),
                    object.into(),
                    schema.into(),
                    payload.into(),
                    any_agent::context::content_hash(payload.as_bytes()).into(),
                ],
            ))
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn permanent_delete_skips_bad_aux_preserves_unknown_rows_and_logs_safe_reasons()
    -> Result<()> {
        use crate::studio::store::thread_archive::ArchiveScope;
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let workspace = temp.path().join("workspace");
        tokio::fs::create_dir_all(&workspace).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime
            .create_thread_with_id("bad-aux-root", &project.id, "root")
            .await?;
        let neighbor = runtime
            .create_thread_with_id("bad-aux-neighbor", &project.id, "keep")
            .await?;
        let secret = "SYNTHETIC-SECRET-USER-CONTENT";
        let broken = format!(r#"{{"rootId":"{secret}""#);
        let project_scope = ArchiveScope::Workspace(project.id.clone()).key();
        let neighbor_scope = ArchiveScope::Thread(neighbor.id.clone()).key();
        let root_scope = ArchiveScope::Thread(root.id.clone()).key();
        for scope in [&project_scope, &neighbor_scope, &root_scope] {
            damaged_aux(&runtime, "archive", scope, "threadArchive", 2, &broken).await?;
        }
        damaged_aux(
            &runtime,
            "thread",
            "unknown-private",
            "threadPreparation",
            2,
            &broken,
        )
        .await?;
        let invalid = serde_json::json!({
            "identity": { "threadId": "invalid-stop", "workspaceId": project.id,
                "parentId": neighbor.id, "rootId": neighbor.id },
            "revision": 1, "binding": { "state": "unbound" },
            "save": "required", "storage": null, "disposition": "pending",
            "stopped": true, "retired": false, "published": false
        });
        // Use the actual binding representation so this reaches validation, rather than JSON shape.
        let mut invalid = invalid;
        invalid["binding"] = serde_json::to_value(
            crate::studio::store::thread_preparation::PreparationBinding::Unbound,
        )?;
        damaged_aux(
            &runtime,
            "thread",
            "invalid-stop",
            "threadPreparation",
            2,
            &invalid.to_string(),
        )
        .await?;
        assert!(runtime.store.thread_preparations().await.is_err());
        assert!(runtime.store.thread_archives().await.is_err());
        let captured = Captured::default();
        let dispatch = tracing::Dispatch::new(captured.clone());
        let _capture = tracing::dispatcher::set_default(&dispatch);
        let failed = workspace.join(SessionFiles::new(&root.id).root());
        if failed.exists() {
            tokio::fs::remove_dir_all(&failed).await?;
        }
        tokio::fs::create_dir_all(failed.parent().unwrap()).await?;
        tokio::fs::write(&failed, secret).await?;
        runtime
            .delete_thread("safe-aux-failed-correlation".into(), root.id.clone())
            .await
            .expect_err("preserve the wrong target while logging safe failure metadata");
        tokio::fs::remove_file(&failed).await?;
        runtime
            .delete_thread("safe-aux-correlation".into(), root.id.clone())
            .await?
            .unwrap();
        let records = captured.0.lock().unwrap().join("\n");
        for expected in [
            "deletion_id=safe-aux-correlation",
            "stage=",
            "member=",
            "reason=aux_json",
            "reason=preparation_save_ack",
            "decision=preserve_unknown_skip",
            "outcome=skipped",
            "elapsed_ms=",
            "line=",
            "column=",
            "outcome=incomplete",
            "decision=continue_independent",
        ] {
            assert!(
                records.contains(expected),
                "missing {expected} in {records}"
            );
        }
        assert!(
            !records.contains(secret),
            "raw auxiliary body leaked into diagnostics"
        );
        assert!(runtime.store.read_thread(&root.id).await?.is_none());
        assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
        // Shared objects whose scope cannot be decoded retain exactly their original bytes.
        let rows = runtime
            .store
            .database()
            .query_all_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT payload_json FROM studio_objects WHERE
     (owner_kind='archive' AND owner_id IN (?,?))
     OR (owner_id='unknown-private' AND object_kind='threadPreparation')",
                [project_scope.into(), neighbor_scope.into()],
            ))
            .await?;
        assert_eq!(rows.len(), 3);
        for row in rows {
            assert_eq!(row.try_get::<String>("", "payload_json")?, broken);
        }
        assert!(runtime.store.thread_preparations().await.is_err());
        runtime.shutdown_runtime().await?;
        Ok(())
    }
}

mod recovery {
    //! Durable intent failures must not contaminate independently committed deletion progress.
    use super::*;
    use crate::studio::store::thread_archive::{ArchiveScope, ThreadArchiveOperation};
    use std::sync::Arc;

    async fn reject_intent(
        runtime: &StudioRuntime,
        owner: &str,
        object: &str,
        target: &str,
        collection: &str,
        identity: &str,
        flag: &str,
    ) -> Result<()> {
        // The first intent fails at revision N+1. A buggy caller's later independent save at
        // N+2 succeeds, exposing any unsaved in-memory flag that leaked into that commit.
        let sql = format!(
            "CREATE TRIGGER reject_first_intent BEFORE UPDATE ON studio_objects
     WHEN NEW.owner_id='{owner}' AND NEW.object_kind='{object}'
      AND NEW.revision=OLD.revision+1
      AND EXISTS (SELECT 1 FROM json_each(NEW.payload_json,'$.{collection}')
        WHERE json_extract(value,'$.{identity}')='{target}' AND json_extract(value,'$.{flag}')=1)
      AND NOT EXISTS (SELECT 1 FROM json_each(OLD.payload_json,'$.{collection}')
        WHERE json_extract(value,'$.{identity}')='{target}' AND json_extract(value,'$.{flag}')=1)
     BEGIN SELECT RAISE(ABORT,'one intent persistence failure'); END"
        );
        runtime.store.database().execute_unprepared(&sql).await?;
        Ok(())
    }

    #[tokio::test]
    async fn permanent_delete_progress_failure_keeps_session_targets_retryable() -> Result<()> {
        for flag in [
            "executionRemovalStarted",
            "hostRemovalStarted",
            "executionDeleted",
            "hostDeleted",
        ] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _endpoint = configure(&home).await?;
            let workspace = temp.path().join("workspace");
            tokio::fs::create_dir_all(&workspace).await?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&workspace).await?;
            let root = runtime
                .create_thread_with_id("intent-root", &project.id, "root")
                .await?;
            let child = cold_child(&runtime, &root.clone().into(), "intent-child").await?;
            for id in [&root.id, &child.id] {
                let host = runtime.store.product().session_paths(&project.id, id)?;
                tokio::fs::create_dir_all(host.root()).await?;
                tokio::fs::write(host.root().join("marker"), id).await?;
                let execution = workspace.join(SessionFiles::new(id).root());
                tokio::fs::create_dir_all(&execution).await?;
                tokio::fs::write(execution.join("marker"), id).await?;
            }
            reject_intent(
                &runtime,
                &root.id,
                "threadDelete",
                &root.id,
                "members",
                "identity.threadId",
                flag,
            )
            .await?;
            let error = runtime
                .delete_thread("reject-session-intent".into(), root.id.clone())
                .await
                .expect_err("the failed item remains pending while independent members finish");
            assert!(
                format!("{error:#}").contains("one intent persistence failure"),
                "{error:#}"
            );
            let operation = runtime
                .store
                .product()
                .thread_delete(&root.id)
                .await?
                .unwrap();
            assert_eq!(operation.phase, DeletePhase::Removing);
            let member = operation
                .members
                .iter()
                .find(|member| member.identity.thread_id == root.id)
                .unwrap();
            let completion = flag.ends_with("Deleted");
            let failed_path = if flag.starts_with("execution") {
                assert_eq!(member.execution_removal_started, completion);
                assert!(!member.execution_deleted && member.host_deleted);
                workspace.join(SessionFiles::new(&root.id).root())
            } else {
                assert_eq!(member.host_removal_started, completion);
                assert!(!member.host_deleted && member.execution_deleted);
                member.host_session.clone()
            };
            if completion {
                assert!(
                    !failed_path.exists(),
                    "physical removal precedes the failed completion ACK"
                );
            } else {
                assert!(
                    failed_path.join("marker").is_file(),
                    "failed intent must not perform removal"
                );
            }
            let independent = operation
                .members
                .iter()
                .find(|member| member.identity.thread_id == child.id)
                .unwrap();
            assert!(independent.host_deleted && independent.execution_deleted);
            runtime
                .store
                .database()
                .execute_unprepared("DROP TRIGGER reject_first_intent")
                .await?;
            runtime
                .delete_thread("retry-session-intent".into(), root.id)
                .await?
                .unwrap();
            assert!(!failed_path.exists());
            runtime.shutdown_runtime().await?;
        }
        Ok(())
    }

    async fn private_worktrees(
        runtime: &StudioRuntime,
        repository: &Path,
        workspace_id: &str,
        root: &str,
        ids: &[&str],
    ) -> Result<Vec<std::path::PathBuf>> {
        use crate::{
            agent::worktree::{
                ExecutorWorktreeBackend, WorktreeCreateSpec, WorktreeManager, WorktreeOwnership,
            },
            studio::worktree::worktree_lease::{
                WorktreeLease, WorktreeLeaseOwnerKind, WorktreeLeaseState,
            },
        };
        let manager = WorktreeManager::new(
            runtime.store.product().paths().worktrees_dir(),
            repository.to_owned(),
            Arc::new(ExecutorWorktreeBackend::new(
                pl_remote_helper::Executor::local()?,
            )),
        );
        let head = manager.resolve_head(repository).await?;
        let mut paths = Vec::new();
        for id in ids {
            let handle = manager
                .create(WorktreeCreateSpec {
                    repo_root: repository.to_owned(),
                    root_thread_id: root.into(),
                    ownership: WorktreeOwnership::Child {
                        child_id: (*id).into(),
                    },
                    base_commit: head.clone(),
                })
                .await?;
            let identity = WorkspaceIdentity::canonical(
                WorkspaceEndpoint::Local,
                handle.path.to_string_lossy().into_owned(),
            )?;
            runtime
                .store
                .record_thread_preparation(
                    PreparationIdentity {
                        thread_id: (*id).into(),
                        workspace_id: workspace_id.into(),
                        root_id: root.into(),
                        parent_id: Some(root.into()),
                    },
                    false,
                )
                .await?;
            runtime.store.bind_thread_preparation(id, &identity).await?;
            runtime.store.bind_workspace_identity(id, &identity).await?;
            let mut lease = WorktreeLease {
                base_ref: None,
                head_commit: None,
                branch_name: None,
                snapshot_ref: None,
                snapshot_commit: None,
                migration_state: pl_studio_storage::worktree_lease::WorktreeMigrationState::None,
                legacy_path: None,
                git_phase: pl_studio_storage::worktree_lease::LeaseGitPhase::Bound,
                revision: 1,
                state: WorktreeLeaseState::Prepared,
                owner_kind: WorktreeLeaseOwnerKind::Child,
                owner_thread_id: (*id).into(),
                root_thread_id: root.into(),
                workspace_id: workspace_id.into(),
                ssh_alias: None,
                repository_root: repository.to_string_lossy().into_owned(),
                path: identity.root.clone(),
                base_commit: head.clone(),
            };
            runtime
                .workspaces
                .worktrees
                .record_durable(lease.clone())
                .await?;
            lease.transition(WorktreeLeaseState::Active);
            runtime.workspaces.worktrees.record_durable(lease).await?;
            tokio::fs::write(handle.path.join("marker"), b"original worktree").await?;
            paths.push(handle.path);
        }
        Ok(paths)
    }

    async fn repository_fixture(path: &Path) -> Result<()> {
        tokio::fs::create_dir_all(path).await?;
        git_fixture(path, &["init", "--quiet"]).await?;
        git_fixture(
            path,
            &[
                "-c",
                "user.name=fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "fixture",
            ],
        )
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn permanent_delete_preserves_locked_worktrees_and_refs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _endpoint = configure(&home).await?;
        let repository = temp.path().join("repository");
        repository_fixture(&repository).await?;
        let repository = dunce::canonicalize(repository)?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let project = runtime.open_project(&repository).await?;
        let root = runtime
            .create_thread_with_id("locked-root", &project.id, "root")
            .await?;

        let neighbor = temp.path().join("neighbor");
        let neighbor_path = neighbor.to_str().context("neighbor fixture path")?;
        git_fixture(
            &repository,
            &["worktree", "add", "-b", "unrelated", neighbor_path],
        )
        .await?;
        git_fixture(&repository, &["worktree", "lock", neighbor_path]).await?;
        tokio::fs::write(neighbor.join("keep"), b"unrelated worktree").await?;
        let list_args = ["worktree", "list", "--porcelain"];
        let ref_args = ["for-each-ref", "--format=%(refname):%(objectname)"];
        let outside_registrations = git_fixture(&repository, &list_args).await?;

        let paths = private_worktrees(
            &runtime,
            &repository,
            &project.id,
            &root.id,
            &["locked-without-reason", "locked-with-reason"],
        )
        .await?;
        git_fixture(
            &repository,
            &["worktree", "lock", paths[0].to_str().unwrap()],
        )
        .await?;
        git_fixture(
            &repository,
            &[
                "worktree",
                "lock",
                "--reason",
                "fixture",
                paths[1].to_str().unwrap(),
            ],
        )
        .await?;
        let original_refs = git_fixture(&repository, &ref_args).await?;

        let locked_registrations = git_fixture(&repository, &list_args).await?;
        assert_ne!(locked_registrations, outside_registrations);
        assert!(
            runtime
                .delete_thread("delete-locked-worktrees".into(), root.id.clone())
                .await
                .is_err()
        );
        for path in paths {
            assert!(path.exists(), "locked checkout removed: {path:?}");
        }
        assert_eq!(
            git_fixture(&repository, &list_args).await?,
            locked_registrations
        );
        assert_eq!(git_fixture(&repository, &ref_args).await?, original_refs);
        assert_eq!(
            tokio::fs::read(neighbor.join("keep")).await?,
            b"unrelated worktree"
        );
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    #[tokio::test]
    async fn permanent_delete_progress_failure_keeps_multiple_worktrees_retryable() -> Result<()> {
        for flag in ["removalStarted", "cleaned"] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _endpoint = configure(&home).await?;
            let repository = temp.path().join("repository");
            repository_fixture(&repository).await?;
            let repository = dunce::canonicalize(repository)?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&repository).await?;
            let root = runtime
                .create_thread_with_id("worktree-intent-root", &project.id, "root")
                .await?;
            let paths = private_worktrees(
                &runtime,
                &repository,
                &project.id,
                &root.id,
                &["worktree-intent-a", "worktree-intent-b"],
            )
            .await?;
            let scope = ArchiveScope::Thread(root.id.clone());
            reject_intent(
                &runtime,
                &scope.key(),
                "threadArchive",
                "worktree-intent-a",
                "worktrees",
                "lease.ownerThreadId",
                flag,
            )
            .await?;
            let error = runtime
                .delete_thread("reject-worktree-intent".into(), root.id.clone())
                .await
                .expect_err("first worktree intent fails, second worktree still completes");
            assert!(
                format!("{error:#}").contains("one intent persistence failure"),
                "{error:#}"
            );
            let archive = runtime.store.thread_archive(&scope).await?.unwrap();
            let first = archive
                .worktrees
                .iter()
                .find(|entry| entry.lease.owner_thread_id == "worktree-intent-a")
                .unwrap();
            assert!(!first.cleaned);
            if flag == "removalStarted" {
                assert!(!first.removal_started && first.common_dir.is_none());
                assert!(paths[0].join("marker").is_file());
            } else {
                assert!(first.removal_started && first.common_dir.is_some());
                assert!(
                    !paths[0].exists(),
                    "physical removal finished before its ACK failed"
                );
            }
            let second = archive
                .worktrees
                .iter()
                .find(|entry| entry.lease.owner_thread_id == "worktree-intent-b")
                .unwrap();
            assert!(second.removal_started && second.cleaned);
            assert!(!paths[1].exists());
            let operation = runtime
                .store
                .product()
                .thread_delete(&root.id)
                .await?
                .unwrap();
            assert!(operation.members.iter().all(|member| member.host_deleted));
            let member = operation
                .members
                .iter()
                .find(|member| member.identity.thread_id == "worktree-intent-a")
                .unwrap();
            assert!(
                !member.execution_deleted,
                "uncommitted progress cannot acknowledge execution deletion"
            );
            let public = crate::error_mapping::studio_error_from_anyhow_ref(
                &runtime
                    .store
                    .history(&root.id)
                    .await
                    .err()
                    .context("reads must be revoked")?,
            );
            assert_eq!(public.code, crate::StudioErrorCode::Conflict);
            assert!(public.message.contains("重试删除"));
            runtime
                .store
                .database()
                .execute_unprepared("DROP TRIGGER reject_first_intent")
                .await?;
            runtime
                .delete_thread("retry-worktree-intent".into(), root.id)
                .await?
                .unwrap();
            assert!(paths.iter().all(|path| !path.exists()));
            assert!(repository.join(".git").is_dir());
            runtime.shutdown_runtime().await?;
        }
        Ok(())
    }

    async fn pause_sealed(runtime: &StudioRuntime) -> Result<()> {
        runtime
            .store
            .database()
            .execute_unprepared(
                "CREATE TRIGGER pause_recovery BEFORE UPDATE ON studio_objects
     WHEN NEW.object_kind='threadDelete' AND json_extract(NEW.payload_json,'$.phase')='removing'
     BEGIN SELECT RAISE(ABORT,'inspect frozen recovery'); END",
            )
            .await?;
        Ok(())
    }

    async fn lose_archive(
        runtime: &StudioRuntime,
        scope: &ArchiveScope,
        corrupt: bool,
    ) -> Result<()> {
        let sql = if corrupt {
            "UPDATE studio_objects SET payload_json='broken archive',payload_hash='invalid'
     WHERE owner_kind='archive' AND owner_id=? AND object_kind='threadArchive'"
        } else {
            "DELETE FROM studio_objects WHERE owner_kind='archive' AND owner_id=? AND object_kind='threadArchive'"
        };
        runtime
            .store
            .database()
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                sql,
                [scope.key().into()],
            ))
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn permanent_delete_recovers_frozen_members_without_canonical_or_archive_aux()
    -> Result<()> {
        for corrupt in [false, true] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _endpoint = configure(&home).await?;
            let workspace = temp.path().join("workspace");
            tokio::fs::create_dir_all(&workspace).await?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&workspace).await?;
            let root = runtime
                .create_thread_with_id("aux-recovery-root", &project.id, "root")
                .await?;
            let child = cold_child(&runtime, &root.clone().into(), "aux-recovery-child").await?;
            let neighbor = runtime
                .create_thread_with_id("aux-recovery-neighbor", &project.id, "keep")
                .await?;
            assert!(runtime.store.thread_preparation(&child.id).await?.is_none());
            let execution = workspace.join(SessionFiles::new(&child.id).root());
            tokio::fs::create_dir_all(&execution).await?;
            tokio::fs::write(execution.join("marker"), b"frozen child").await?;
            pause_sealed(&runtime).await?;
            let first = runtime
                .delete_thread("seal-aux-recovery".into(), root.id.clone())
                .await
                .unwrap_err();
            assert!(
                format!("{first:#}").contains("inspect frozen recovery"),
                "{first:#}"
            );
            let frozen = runtime
                .store
                .product()
                .thread_delete(&root.id)
                .await?
                .unwrap();
            let scope = ArchiveScope::Thread(root.id.clone());
            runtime
                .workspaces
                .directory_state
                .drain_directory_writes()
                .await?;
            let catalog = runtime.store.product().catalog();
            catalog
                .apply_delta(
                    pl_studio_storage::catalog::CatalogDelta {
                        thread_deletions: vec![child.id.clone()],
                        ..Default::default()
                    },
                    pl_studio_session::unix_seconds(),
                )
                .await?;
            lose_archive(&runtime, &scope, corrupt).await?;
            runtime
        .store
        .database()
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "DELETE FROM studio_objects WHERE owner_id=? AND object_kind='threadPreparation'",
            [root.id.clone().into()],
        ))
        .await?;
            let error = runtime
                .delete_thread("inspect-aux-recovery".into(), root.id.clone())
                .await
                .unwrap_err();
            assert!(
                format!("{error:#}").contains("inspect frozen recovery"),
                "{error:#}"
            );
            let restored = runtime
                .store
                .product()
                .thread_delete(&root.id)
                .await?
                .unwrap();
            assert!(
                runtime.store.thread_preparation(&root.id).await?.is_none(),
                "durable deletion must not recreate an absent preparation as unbound"
            );
            assert_eq!(restored.thread_ids, frozen.thread_ids);
            for member in &frozen.members {
                let current = restored
                    .members
                    .iter()
                    .find(|current| current.identity == member.identity)
                    .unwrap();
                assert_eq!(current.host_session, member.host_session);
                assert_eq!(current.execution, member.execution);
            }
            if corrupt {
                let raw = runtime.store.database().query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT payload_json FROM studio_objects WHERE owner_kind='archive' AND owner_id=? AND object_kind='threadArchive'",
            [scope.key().into()],
        )).await?.unwrap();
                assert_eq!(raw.try_get::<String>("", "payload_json")?, "broken archive");
            }
            runtime
                .store
                .database()
                .execute_unprepared("DROP TRIGGER pause_recovery")
                .await?;
            runtime
                .delete_thread("finish-aux-recovery".into(), root.id)
                .await?
                .unwrap();
            assert!(!execution.exists());
            assert!(runtime.store.read_thread(&neighbor.id).await?.is_some());
            runtime.shutdown_runtime().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn permanent_delete_keeps_unavailable_worktree_progress_blocked() -> Result<()> {
        for corrupt in [false, true] {
            let temp = tempfile::tempdir()?;
            let home = temp.path().join("home");
            let _endpoint = configure(&home).await?;
            let repository = temp.path().join("repository");
            repository_fixture(&repository).await?;
            let repository = dunce::canonicalize(repository)?;
            let runtime = StudioRuntime::initialize(options(&home)).await?;
            let project = runtime.open_project(&repository).await?;
            let root = runtime
                .create_thread_with_id("unknown-git-root", &project.id, "root")
                .await?;
            let paths = private_worktrees(
                &runtime,
                &repository,
                &project.id,
                &root.id,
                &["unknown-git-child"],
            )
            .await?;
            pause_sealed(&runtime).await?;
            assert!(
                runtime
                    .delete_thread("seal-unknown-git".into(), root.id.clone())
                    .await
                    .is_err()
            );
            let scope = ArchiveScope::Thread(root.id.clone());
            let original: ThreadArchiveOperation =
                runtime.store.thread_archive(&scope).await?.unwrap();
            runtime
                .store
                .database()
                .execute_unprepared("DROP TRIGGER pause_recovery")
                .await?;
            lose_archive(&runtime, &scope, corrupt).await?;
            let error = runtime
                .delete_thread("block-unknown-git".into(), root.id.clone())
                .await
                .unwrap_err();
            assert!(
                format!("{error:#}").contains("no readable original owner"),
                "{error:#}"
            );
            assert!(paths[0].join("marker").is_file());
            assert_eq!(
                runtime
                    .store
                    .product()
                    .thread_delete(&root.id)
                    .await?
                    .unwrap()
                    .phase,
                DeletePhase::Sealed
            );
            // Restore the exact original owner only to release this fixture's managed resources.
            lose_archive(&runtime, &scope, false).await?;
            runtime.store.save_thread_archive(&original).await?;
            runtime
                .delete_thread("finish-known-git".into(), root.id)
                .await?
                .unwrap();
            runtime.shutdown_runtime().await?;
        }
        Ok(())
    }
}

#[tokio::test]
async fn session_cost_observation_reads_only_its_root_and_survives_failed_read() -> Result<()> {
    use crate::observation::SessionCostsFrame;
    use crate::studio::paths::{SqliteFileMode, sqlite_file_options};
    use crate::{InferenceAccounting, InferenceBillingRecord};
    use any_agent::thread::ApiCallEventSink;
    use pl_model::completion::{InferenceAttemptMetadata, InferenceAttemptOutcome};
    use pl_model::model::{
        CostAssessment, CostEvidence, CostValue, Currency, Money, UsageCosts, parse_decimal,
    };
    use pl_model::runtime::{ModelSubAttemptReceipt, SETTLEMENT_VERSION, model_sub_attempt_id};
    use pl_studio_statistics::ledger::calls::{CallAgentKey, CallIdentity};
    use sea_orm::TransactionTrait;

    let temp = tempfile::tempdir()?;
    let home = temp.path().join("home");
    let _endpoint = configure(&home).await?;
    let workspace = temp.path().join("workspace");
    tokio::fs::create_dir_all(&workspace).await?;
    let runtime = StudioRuntime::initialize(options(&home)).await?;
    let project = runtime.open_project(&workspace).await?;
    let calls = runtime.statistics_service().calls();
    let usd = Currency::new("USD")?;
    let known = |amount, evidence| -> Result<CostAssessment> {
        Ok(CostAssessment {
            value: CostValue::Known {
                amount: Money {
                    currency: usd.clone(),
                    amount: parse_decimal(amount)?,
                },
                evidence,
            },
            tariff_snapshot: None,
            breakdown: None,
        })
    };
    let costs = UsageCosts {
        standard: known("0.25", CostEvidence::OfficialTariff)?,
        actual: known("0.10", CostEvidence::ProviderConfirmed)?,
    };
    let submit = |session_id: &str, root_id: &str, agent_id: &str, id: &str| -> Result<u64> {
        let billing: InferenceBillingRecord = serde_json::from_value(serde_json::json!({
            "inferenceId": model_sub_attempt_id(id, 0),
            "purpose": "turn",
            "accountId": "fixture",
            "modelId": "fixture",
            "attempt": InferenceAttemptMetadata {
                logical_request_id: id.into(),
                core_attempt_id: id.into(),
                generation: 0,
                stage: pl_protocol::ProviderFailureStage::Stream,
                outcome: InferenceAttemptOutcome::Succeeded,
                usage_is_terminal: true,
            },
            "accounting": InferenceAccounting {
                usage: crate::UsageReport { output_tokens: Some(10), ..Default::default() },
                costs: costs.clone(),
                ..Default::default()
            },
            "timing": crate::InferenceTiming { response_millis: 100, ..Default::default() },
            "recordedAt": crate::studio::unix_seconds(),
        }))?;
        let receipt = ModelSubAttemptReceipt {
            turn_id: None,
            attempt_id: id.into(),
            logical_request_id: id.into(),
            generation: 0,
            retry: 0,
            provider_failure: None,
            message: None,
            billing,
        };
        let admission = calls.admitted_ticket();
        calls
            .native_call_sink_for_agent(
                root_id,
                root_id,
                None,
                Some(CallIdentity::new(
                    CallAgentKey::new(session_id, agent_id)?,
                    "archive-fixture",
                )?),
            )
            .try_admit_receipt(any_agent::model::ApiCallEvent {
                turn_id: None,
                attempt_id: id.into(),
                generation: 0,
                payload: any_agent::context::OpaquePayload::new(
                    "pl.model.sub-attempt-settlement",
                    SETTLEMENT_VERSION,
                    serde_json::to_string(&receipt)?,
                )?,
            })?;
        let ticket = calls.admitted_ticket();
        assert!(
            ticket > admission,
            "settlement must reach the real call writer"
        );
        Ok(ticket)
    };
    let root = runtime
        .create_thread_with_id("cost-root-a", &project.id, "A")
        .await?;
    runtime.ensure_thread_owner(&root.id).await?.flush().await?;
    let child = cold_child(&runtime, &root.clone().into(), "cost-child").await?;
    cold_child(&runtime, &child, "cost-grandchild").await?;
    let other = crate::AgentThreadIdentity {
        session_id: pl_protocol::SessionId::new("cost-session-b")?,
        agent_id: pl_protocol::AgentId::new("cost-agent-b")?,
        parent_agent_id: None,
        thread_id: pl_protocol::ThreadId::new("cost-root-b")?,
    };
    let (delta, _, _) = DirectoryDelta::register_session_with_identity(
        pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
            session_id: other.session_id.to_string(),
            workspace_id: &project.id,
            title: "B",
            mode: crate::mode::ThreadModeId::auto(),
            workspace_mode: crate::ThreadWorkspaceMode::Local,
            workspace_path: workspace.to_string_lossy().into_owned(),
            role: crate::config::ROOT_AGENT_ROUTE_KEY,
        },
        other.clone(),
        crate::studio::unix_seconds(),
    )?;
    runtime
        .workspaces
        .directory_state
        .commit_directory(delta)
        .await?;
    runtime
        .ensure_thread_owner(other.thread_id.as_str())
        .await?
        .flush()
        .await?;
    let mut processed = calls.subscribe_processed_ticket();
    for ticket in [
        submit(&root.id, &root.id, &root.id, "first-cost")?,
        submit(
            other.session_id.as_str(),
            other.thread_id.as_str(),
            other.agent_id.as_str(),
            "other-cost",
        )?,
    ] {
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            processed.wait_for(|done| *done >= ticket),
        )
        .await??;
    }
    let unknown = runtime.statistics().observe_session_costs(
        pl_protocol::SessionId::new(other.thread_id.as_str())?,
        Default::default(),
    );
    assert_eq!(
        unknown.next().await.unwrap_err().code,
        crate::StudioErrorCode::NotFound
    );
    unknown.close().await?;
    runtime
        .statistics_service()
        .global()
        .initialize_projection()
        .await;
    let first_id = pl_protocol::SessionId::new(root.id.as_str())?;
    let first = runtime
        .statistics()
        .observe_session_costs(first_id.clone(), Default::default());
    let Some(SessionCostsFrame::Snapshot {
        owner_epoch,
        revision: prior_revision,
        value,
    }) = first.next().await?
    else {
        anyhow::bail!("first costs observation must start with a baseline");
    };
    let prior_ledger = value.ledger_revision;
    let prior = value.cost.context("first root must have committed costs")?;
    assert_eq!(
        prior.costs.standard.amounts[0].known_amount,
        parse_decimal("0.25")?
    );
    assert_eq!(
        prior.costs.actual.amounts[0].known_amount,
        parse_decimal("0.10")?
    );

    // Keep the first read waiting while successive commits change only the second root.
    // Test both deliveries and real SQLite reads through the same product topic.
    #[cfg(feature = "benchmarks")]
    let before_unrelated = calls.observation().snapshot();
    {
        let mut next = Box::pin(first.next());
        assert!(futures::poll!(next.as_mut()).is_pending());
        for attempt in ["cost-root-b-later", "cost-root-b-latest"] {
            let ticket = submit(
                other.session_id.as_str(),
                other.thread_id.as_str(),
                other.agent_id.as_str(),
                attempt,
            )?;
            let mut processed = calls.subscribe_processed_ticket();
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                processed.wait_for(|done| *done >= ticket),
            )
            .await??;
        }
        assert!(futures::poll!(next.as_mut()).is_pending());
    }
    #[cfg(feature = "benchmarks")]
    assert_eq!(
        calls
            .observation()
            .snapshot()
            .since(&before_unrelated)
            .counters["sql_summary_read"],
        0,
    );

    let ticket = submit(
        other.session_id.as_str(),
        other.thread_id.as_str(),
        other.agent_id.as_str(),
        "cost-root-b-in-flight",
    )?;
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        calls
            .subscribe_processed_ticket()
            .wait_for(|done| *done >= ticket),
    )
    .await??;

    // Archive wakes the established observer. Delete while that same observation
    // is paused after its SQL read and require a clear frame on its original lease.
    let removed = runtime
        .create_thread(&project.id, "Delete during cost read")
        .await?;
    let removed_session = pl_protocol::SessionId::new(removed.id.as_str())?;
    let removal = runtime
        .statistics()
        .observe_session_costs(removed_session.clone(), Default::default());
    assert!(matches!(
        removal.next().await?,
        Some(SessionCostsFrame::Snapshot { .. })
    ));
    let cost_lease_present = calls.has_session_cost_subscribers(&removed_session);
    let directory = &runtime.workspaces.directory_state;
    let directory_lease_present =
        directory.has_session_cost_directory_subscribers(&removed_session);
    runtime
        .archive_thread("wake-cost-read".into(), removed.id.clone())
        .await?
        .context("archive should wake the costs observer")?;
    let pause = runtime.statistics_service().pause_after_session_cost_sql();
    let remove_during_read = async {
        pause.wait().await;
        let result = runtime
            .delete_thread("delete-during-cost-read".into(), removed.id)
            .await;
        pause.wait().await;
        result
    };
    let (event, removed) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(removal.next(), remove_during_read)
    })
    .await?;
    removed?.context("permanent deletion should commit")?;
    assert_eq!(
        calls.has_session_cost_subscribers(&removed_session),
        cost_lease_present
    );
    assert_eq!(
        directory.has_session_cost_directory_subscribers(&removed_session),
        directory_lease_present
    );
    assert!(
        matches!(event?, Some(SessionCostsFrame::Deleted { session_id, .. }) if session_id == removed_session)
    );
    assert!(removal.next().await?.is_none());
    drop(removal);

    let calls_db = sea_orm::Database::connect(
        sqlite_file_options(
            &runtime.store.product().paths().calls_database(),
            SqliteFileMode::ReadWrite,
            |it| it,
        )
        .await?,
    )
    .await?;
    let pending = runtime
        .statistics()
        .observe_session_costs(other.session_id.clone(), Default::default());
    assert!(matches!(
        pending.next().await?,
        Some(SessionCostsFrame::Snapshot { .. })
    ));
    runtime
        .archive_thread(
            "archive-for-pending-cut".into(),
            other.thread_id.to_string(),
        )
        .await?
        .context("archive should wake the pending observer")?;
    // A write reservation keeps admission pending while the reader takes its next cut.
    let reservation = calls_db
        .begin_with_options(sea_orm::TransactionOptions {
            sqlite_transaction_mode: Some(sea_orm::SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    let pause = runtime.statistics_service().pause_after_session_cost_sql();
    let admit_during_read = async {
        pause.wait().await;
        let ticket = submit(
            other.session_id.as_str(),
            other.thread_id.as_str(),
            other.agent_id.as_str(),
            "cost-root-b-pending-cut",
        );
        pause.wait().await;
        ticket
    };
    let (next, ticket) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(pending.next(), admit_during_read)
    })
    .await?;
    assert_eq!(
        next.expect_err("a competing write must invalidate the in-flight cut")
            .code,
        crate::StudioErrorCode::StaleRevision
    );
    let Some(SessionCostsFrame::Snapshot { value: state, .. }) =
        tokio::time::timeout(std::time::Duration::from_secs(5), pending.next()).await??
    else {
        anyhow::bail!("the competing write admission must stay on the same observation");
    };
    assert!(state.statistics_pending);
    assert!(state.archived);
    let ticket = ticket?;
    reservation.rollback().await?;
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        calls
            .subscribe_processed_ticket()
            .wait_for(|done| *done >= ticket),
    )
    .await??;
    let Some(SessionCostsFrame::Snapshot { value: state, .. }) =
        tokio::time::timeout(std::time::Duration::from_secs(5), pending.next()).await??
    else {
        anyhow::bail!("expected committed costs on the original lease");
    };
    assert!(!state.statistics_pending);
    assert_eq!(
        state
            .cost
            .context("settled session costs")?
            .costs
            .standard
            .amounts[0]
            .known_amount,
        parse_decimal("1.25")?
    );
    drop(pending);
    runtime.restore_thread(other.thread_id.to_string()).await?;

    let versions = calls.material_versions_for_test();
    let original = calls_db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT c.amount_decimal FROM cost_assessments c
             JOIN api_call_ledger l ON l.kind=c.ledger_kind AND l.inference_id=c.inference_id
             WHERE l.root_thread_id=? AND c.cost_kind='standard' AND c.value_status='known'
             ORDER BY l.inference_id LIMIT 1",
            [root.id.as_str().into()],
        ))
        .await?
        .context("original root cost material")?
        .try_get::<String>("", "amount_decimal")?;
    let replace_assessment = |value: String| {
        Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "UPDATE cost_assessments SET amount_decimal=?
             WHERE ledger_kind='native' AND cost_kind='standard' AND value_status='known' AND inference_id=(
                 SELECT l.inference_id FROM api_call_ledger l JOIN cost_assessments c
                 ON c.ledger_kind=l.kind AND c.inference_id=l.inference_id
                 WHERE l.kind='native' AND l.root_thread_id=? AND c.cost_kind='standard'
                   AND c.value_status='known' ORDER BY l.inference_id LIMIT 1
             )",
            [value.into(), root.id.as_str().into()],
        )
    };
    calls_db.execute_raw(replace_assessment("{".into())).await?;

    #[cfg(feature = "benchmarks")]
    let before_bootstrap = calls.observation().snapshot();
    runtime.read_bootstrap_state().await?;
    #[cfg(feature = "benchmarks")]
    assert_eq!(
        calls
            .observation()
            .snapshot()
            .since(&before_bootstrap)
            .counters["sql_summary_read"],
        0
    );

    #[cfg(feature = "benchmarks")]
    let before_other = calls.observation().snapshot();
    let other_observation = runtime
        .statistics()
        .observe_session_costs(other.session_id.clone(), Default::default());
    let Some(SessionCostsFrame::Snapshot { value, .. }) = other_observation.next().await? else {
        anyhow::bail!("second root baseline missing");
    };
    let other_costs = value.cost.context("second root is readable")?;
    other_observation.close().await?;
    assert_eq!(
        other_costs.costs.standard.amounts[0].known_amount,
        parse_decimal("1.25")?
    );
    assert_eq!(
        other_costs.costs.actual.amounts[0].known_amount,
        parse_decimal("0.50")?
    );
    #[cfg(feature = "benchmarks")]
    assert_eq!(
        calls.observation().snapshot().since(&before_other).counters["sql_summary_read"],
        1
    );

    #[cfg(feature = "benchmarks")]
    let before_archive = calls.observation().snapshot();
    runtime
        .archive_project(&project.id)
        .await?
        .context("archive changed the project directory")?;
    let archive = runtime
        .store
        .thread_archive(
            &crate::studio::store::thread_archive::ArchiveScope::Workspace(project.id.clone()),
        )
        .await?
        .context("published project archive")?;
    assert_eq!(archive.thread_ids().len(), 4);
    runtime.open_project(&workspace).await?;
    runtime.restore_thread(other.thread_id.to_string()).await?;
    #[cfg(feature = "benchmarks")]
    assert_eq!(
        calls
            .observation()
            .snapshot()
            .since(&before_archive)
            .counters["sql_summary_read"],
        0
    );
    assert!(
        runtime
            .store
            .database()
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT 1 FROM studio_objects WHERE object_kind='modelPerformance'",
            ))
            .await?
            .is_none()
    );

    let failure = tokio::time::timeout(std::time::Duration::from_secs(5), first.next())
        .await?
        .expect_err("the target costs read must report temporary SQLite failure");
    assert_eq!(failure.code, crate::StudioErrorCode::Storage);
    calls_db.execute_raw(replace_assessment(original)).await?;
    calls_db.close().await?;
    let recovered = tokio::time::timeout(std::time::Duration::from_secs(5), first.next()).await??;
    let Some(SessionCostsFrame::Snapshot {
        owner_epoch: recovered_epoch,
        revision,
        value: archived,
    }) = recovered
    else {
        anyhow::bail!("expected recovered costs frame");
    };
    assert_eq!(archived.cost.as_ref(), Some(&prior));
    assert!(archived.archived);
    assert_eq!(recovered_epoch, owner_epoch);
    assert_eq!(archived.ledger_revision, prior_ledger);
    assert!(revision > prior_revision);
    let archived_detail = runtime
        .statistics()
        .observe_session_costs(first_id.clone(), Default::default());
    let Some(SessionCostsFrame::Snapshot { value, .. }) = archived_detail.next().await? else {
        anyhow::bail!("archived root baseline missing");
    };
    assert!(value.archived);
    assert_eq!(value.cost.as_ref(), Some(&prior));
    archived_detail.close().await?;
    assert_eq!(calls.material_versions_for_test(), versions);
    let directory = &runtime.workspaces.directory_state;
    drop(first);
    assert!(!calls.has_session_cost_subscribers(&first_id));
    assert!(!directory.has_session_cost_directory_subscribers(&first_id));
    for _ in 0..100 {
        let lease = runtime
            .statistics()
            .observe_session_costs(other.session_id.clone(), Default::default());
        assert!(calls.has_session_cost_subscribers(&other.session_id));
        assert!(directory.has_session_cost_directory_subscribers(&other.session_id));
        drop(lease);
        assert!(!calls.has_session_cost_subscribers(&other.session_id));
        assert!(!directory.has_session_cost_directory_subscribers(&other.session_id));
    }
    runtime.shutdown_runtime().await?;
    let reopened = StudioRuntime::initialize(options(&home)).await?;
    let observation = reopened
        .statistics()
        .observe_session_costs(other.session_id.clone(), Default::default());
    let Some(SessionCostsFrame::Snapshot { value, .. }) = observation.next().await? else {
        anyhow::bail!("reopened root baseline missing");
    };
    assert_eq!(value.session_id, other.session_id);
    assert_eq!(value.root_thread_id, other.thread_id.as_str());
    assert_eq!(value.cost, Some(other_costs));
    observation.close().await?;
    assert!(reopened.session_of(other.thread_id.as_str()).is_none());
    reopened.shutdown_runtime().await?;
    Ok(())
}
