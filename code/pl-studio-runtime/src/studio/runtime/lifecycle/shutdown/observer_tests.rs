use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use pl_lifecycle::CloseError;
use tokio::sync::oneshot;

use super::orchestrator::SERVICE_STAGE_LIMIT;
use super::stages::{
    ShutdownBudget, StageOutcome, StageReport, StageStatus, run_observer_stage, stage_order,
};
use crate::studio::StudioRuntime;
use crate::studio::runtime::bot_archive_test_host::BotArchiveTestHost;
use crate::studio::runtime::observation_lifecycle::{
    ObservationCloseError, ObserverTask, RuntimeObservationOwner,
};
use pl_studio_storage::studio_store::directory::{DirectoryDelta, ProjectDirectoryRecord};

struct PausedProjection {
    _temp: tempfile::TempDir,
    runtime: StudioRuntime,
    observer: Arc<pl_lifecycle::Managed<ObserverTask>>,
    closing: oneshot::Receiver<()>,
    resume: oneshot::Sender<()>,
}

impl PausedProjection {
    async fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let runtime = runtime_with_fresh_observer(temp.path()).await?;
        let (closing, notified) = oneshot::channel();
        let (resume, released) = oneshot::channel();
        let observer = runtime
            .lifecycle
            .observations
            .start(|cancel| async move {
                let closing_token = cancel.clone();
                let task = tokio::spawn(async move {
                    closing_token.cancelled().await;
                    closing.send(()).unwrap();
                    released.await.unwrap();
                });
                Ok(ObserverTask::new(cancel, task))
            })
            .await
            .unwrap();
        Ok(Self {
            _temp: temp,
            runtime,
            observer,
            closing: notified,
            resume,
        })
    }
}

async fn runtime_with_fresh_observer(root: &std::path::Path) -> Result<StudioRuntime> {
    let host = BotArchiveTestHost::new(root).await?;
    let mut runtime = host.runtime.as_ref().clone();
    runtime.lifecycle.observations.request_close();
    assert!(runtime.lifecycle.observations.close(None).await.is_clean());
    runtime.lifecycle.observations = Arc::new(RuntimeObservationOwner::new());
    Ok(runtime)
}

async fn assert_original_refresh_finished(
    runtime: &StudioRuntime,
    original: &Arc<pl_lifecycle::Managed<ObserverTask>>,
) {
    let cached = runtime
        .lifecycle
        .observations
        .start(|_| async { panic!("shutdown must not replace the original watcher") })
        .await
        .unwrap();
    assert!(Arc::ptr_eq(original, &cached));
    assert!(runtime.lifecycle.observations.close(None).await.is_clean());
}

async fn assert_no_service_started(runtime: &StudioRuntime) {
    assert!(runtime.lifecycle.service_stops.lsp.lock().await.is_none());
    assert!(runtime.lifecycle.service_stops.ssh.lock().await.is_none());
}

fn stage<'a>(report: &'a StageReport, name: &str) -> &'a StageOutcome {
    report
        .outcomes
        .iter()
        .find(|outcome| outcome.stage == name)
        .expect("original stage ID")
}

async fn finish_empty_session(runtime: &StudioRuntime) -> Result<()> {
    runtime.finish_thread_lifecycle().await?;
    let settled = runtime.settle_session_execution().await;
    ensure!(
        settled.production_stopped
            && settled.membership == pl_studio_session::shutdown::RegistrationBoundary::Frozen
            && settled.members.is_empty()
            && settled.resources.is_empty(),
        "fixture Session must reach a frozen, empty settled report: {settled:?}"
    );
    runtime.finish_thread_delivery().await?;
    Ok(())
}

#[tokio::test]
async fn shutdown_signals_observers_before_waiting_for_lifecycle() -> Result<()> {
    let fixture = PausedProjection::new().await?;
    let runtime = &fixture.runtime;
    let guard = runtime.sessions().wait_for_lifecycle().await;
    let mut shutdown = Box::pin(runtime.shutdown_runtime());
    tokio::select! {
        result = &mut shutdown => anyhow::bail!("shutdown bypassed lifecycle: {result:?}"),
        closing = tokio::time::timeout(Duration::from_secs(3), fixture.closing) => closing??,
    }
    fixture.resume.send(()).unwrap();
    drop(guard);
    shutdown.await?;
    Ok(())
}

#[tokio::test]
async fn paused_refresh_blocks_lsp_and_ssh_until_same_projection_ack() -> Result<()> {
    let mut fixture = PausedProjection::new().await?;
    fixture.runtime.broadcast_cancel().await;
    finish_empty_session(&fixture.runtime).await?;
    let mut shutdown = Box::pin(fixture.runtime.shutdown_runtime());
    tokio::select! {
        result = &mut shutdown => { let _ = result; anyhow::bail!("shutdown completed before projection ACK"); },
        result = &mut fixture.closing => result?,
    }
    assert!(futures::poll!(&mut shutdown).is_pending());
    assert_no_service_started(&fixture.runtime).await;
    fixture.resume.send(()).unwrap();
    let stopped = shutdown.await?;
    assert!(stopped.state.is_stopped());
    assert_original_refresh_finished(&fixture.runtime, &fixture.observer).await;
    // 整体关闭已经完成；重复 join 原 retained job，不从 Ready 的夹具重复执行 Stop 命令。
    for slot in [
        &fixture.runtime.lifecycle.service_stops.lsp,
        &fixture.runtime.lifecycle.service_stops.ssh,
    ] {
        let job = slot
            .lock()
            .await
            .clone()
            .context("original retained stop job")?;
        assert!(job.join().await.is_ok());
        assert!(job.join().await.is_ok());
    }
    Ok(())
}

#[tokio::test]
async fn projection_timeout_keeps_services_and_original_resource_for_strict_retry() -> Result<()> {
    let fixture = PausedProjection::new().await?;
    fixture.runtime.broadcast_cancel().await;
    finish_empty_session(&fixture.runtime).await?;
    let deadline = Instant::now() + Duration::from_millis(20);
    let budget = ShutdownBudget::at_deadline(deadline);
    let report = fixture
        .runtime
        .run_shutdown_stages(budget.clone(), None)
        .await;
    assert_eq!(budget.deadline(), Some(deadline));
    assert!(
        !report
            .outcomes
            .iter()
            .any(|outcome| outcome.stage == "agentFramework"),
        "empty, successfully settled Session has no fabricated stage report"
    );
    assert!(matches!(
        stage(&report, "lspState").status,
        StageStatus::TimedOut
    ));
    assert!(!stage(&report, "lspStop").is_done());
    assert!(!stage(&report, "ssh").is_done());
    assert_no_service_started(&fixture.runtime).await;
    let pending = fixture
        .runtime
        .lifecycle
        .observations
        .close(Some(tokio::time::Instant::from_std(deadline)))
        .await;
    assert_eq!(pending.pending.len(), 1);
    assert_eq!(pending.pending[0].resource.label, "lspState");
    fixture.resume.send(()).unwrap();
    let retry = fixture.runtime.shutdown_runtime().await?;
    assert!(retry.state.is_stopped());
    assert_original_refresh_finished(&fixture.runtime, &fixture.observer).await;
    Ok(())
}

#[tokio::test]
async fn startup_dispose_waits_for_projection_before_stopping_services() -> Result<()> {
    let mut fixture = PausedProjection::new().await?;
    let mut dispose = Box::pin(fixture.runtime.dispose_startup());
    tokio::select! {
        result = &mut dispose => { let _ = result; anyhow::bail!("startup dispose bypassed projection ACK"); },
        result = &mut fixture.closing => result?,
    }
    assert_no_service_started(&fixture.runtime).await;
    fixture.resume.send(()).unwrap();
    dispose.await?;
    assert_original_refresh_finished(&fixture.runtime, &fixture.observer).await;
    for slot in [
        &fixture.runtime.lifecycle.service_stops.lsp,
        &fixture.runtime.lifecycle.service_stops.ssh,
    ] {
        let job = slot.lock().await.clone().context("retained stop job")?;
        assert!(job.join().await.is_ok());
    }
    assert!(fixture.runtime.lifecycle.persistence.lock().await.is_none());
    Ok(())
}

#[tokio::test]
async fn failed_projection_is_reported_once_and_never_acks_service_stop_or_startup_dispose()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let runtime = runtime_with_fresh_observer(temp.path()).await?;
    let original = runtime
        .lifecycle
        .observations
        .start(|cancel| async move {
            Ok(ObserverTask::new(
                cancel,
                tokio::spawn(async { panic!("retained LSP projection panic") }),
            ))
        })
        .await
        .unwrap();
    runtime.broadcast_cancel().await;
    let report = runtime
        .run_shutdown_stages(ShutdownBudget::unbounded(), None)
        .await;
    let StageStatus::Failed(error) = &stage(&report, "lspState").status else {
        anyhow::bail!("panic was hidden")
    };
    let failure = error
        .downcast_ref::<ObservationCloseError>()
        .context("typed observer report")?;
    assert_eq!(failure.0.failures.len(), 1);
    assert!(
        failure
            .to_string()
            .contains("retained LSP projection panic")
    );
    assert_eq!(
        report
            .outcomes
            .iter()
            .filter(|outcome| outcome.stage == "lspState")
            .count(),
        1
    );
    assert!(!stage(&report, "lspStop").is_done());
    assert!(!stage(&report, "ssh").is_done());
    assert_no_service_started(&runtime).await;
    let cleanup = runtime.dispose_startup().await.unwrap_err();
    assert_eq!(cleanup.step, "stop_services");
    assert_eq!(cleanup.kind, crate::StudioStartupErrorKind::Internal);
    let source = std::error::Error::source(&cleanup).context("startup retains cleanup report")?;
    let same = source
        .downcast_ref::<ObservationCloseError>()
        .context("original typed source")?;
    assert_eq!(same.0.scope_id, failure.0.scope_id);
    assert_eq!(same.0.failures[0].resource, failure.0.failures[0].resource);
    let (CloseError::Resource(a), CloseError::Resource(b)) =
        (&same.0.failures[0].error, &failure.0.failures[0].error)
    else {
        anyhow::bail!("lost original task error")
    };
    assert!(Arc::ptr_eq(a, b));
    let cached = runtime
        .lifecycle
        .observations
        .start(|_| async { panic!("must not restart") })
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&original, &cached));
    assert_no_service_started(&runtime).await;
    // Explicit test teardown is not a successful production dependency ACK.
    runtime.tools.lsp.shutdown().await?;
    runtime.workspaces.ssh_manager.shutdown().await?;
    runtime
        .session_commands
        .thread_factory
        .local_executor()
        .close()
        .await?;
    Ok(())
}

#[tokio::test]
async fn released_lifecycle_join_error_preserves_diagnostic_and_allows_independent_writes()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let runtime = runtime_with_fresh_observer(temp.path()).await?;
    assert!(
        runtime.lifecycle.persistence.lock().await.is_some(),
        "fixture must own the real write-behind persistence writer"
    );
    let writer = runtime.workspaces.directory_state.persistence_writer();
    writer.flush().await?;
    // Hold SQLite's real writer lock, so the 42 accepted, distinct directory
    // mutations cannot become durable before the shutdown fixture observes them.
    let database_path = runtime.store.product().paths().database();
    let blocking_connection =
        sea_orm::Database::connect(format!("sqlite://{}?mode=rw", database_path.display())).await?;
    let transaction = blocking_connection
        .get_sqlite_connection_pool()
        .begin_with("BEGIN IMMEDIATE")
        .await?;
    let initial_ticket = writer.admitted_ticket();
    for number in 0..42 {
        let target = writer.record_directory_target(DirectoryDelta::upsert_project(
            ProjectDirectoryRecord {
                id: format!("shutdown-prefix-project-{number}"),
                kind: crate::WorkspaceKind::Project,
                name: format!("Shutdown Prefix {number}"),
                path: temp
                    .path()
                    .join(format!("project-{number}"))
                    .to_string_lossy()
                    .into_owned(),
                ssh_alias: None,
                created_at: 1,
                updated_at: 1,
                last_opened_at: None,
                closed: false,
            },
        ));
        assert!(
            target.is_some(),
            "non-empty mutation has a real writer target"
        );
    }
    let ticket = initial_ticket + 42;
    assert_eq!(writer.admitted_ticket(), ticket);
    // A fixed target after each mutation prevents coalescing across it.
    assert_eq!(ticket - writer.saved_watermark(), 42);

    // Inject a completed, failed lifecycle owner through the production framework stage.
    let task = tokio::spawn(async { panic!("injected framework producer failure") });
    *runtime.session_commands.thread_lifecycle_task.lock().await =
        Some(crate::studio::runtime::background_task::BackgroundTask::new(task));
    assert!(
        crate::studio::runtime::background_task::finish(
            &runtime.session_commands.thread_lifecycle_task
        )
        .await
        .is_err(),
        "the producer failure must be settled before shutdown starts"
    );

    runtime.broadcast_cancel().await;
    let shutdown = runtime.run_shutdown_stages(ShutdownBudget::unbounded(), Some(42));
    tokio::pin!(shutdown);
    assert!(futures::poll!(&mut shutdown).is_pending());
    assert!(writer.saved_watermark() < ticket);
    transaction.rollback().await?;
    blocking_connection.close().await?;
    let report = shutdown.await;

    assert!(
        matches!(
            &stage(&report, "threadLifecycle").status,
            StageStatus::ReleasedWithIssue(error)
                if error
                    .downcast_ref::<Arc<tokio::task::JoinError>>()
                    .is_some_and(|join| join.is_panic())
        ),
        "a completed lifecycle panic must retain its JoinError diagnostic while confirming release"
    );
    assert!(
        !report
            .outcomes
            .iter()
            .any(|outcome| outcome.stage == "agentFramework"),
        "a successful empty Session is a domain fact, not a fabricated stage outcome"
    );
    assert!(
        report
            .domains
            .iter()
            .all(|resource| { resource.resource.domain != crate::ShutdownResourceDomain::Session })
    );
    assert!(
        stage(&report, "directoryPrefix").is_done(),
        "the independent accepted directory prefix must flush despite the lifecycle issue"
    );
    assert!(stage(&report, "threadDelivery").is_done());
    assert!(stage(&report, "persistence").is_done());
    assert!(
        writer.saved_watermark() >= ticket,
        "real writer must durably commit the submitted directory prefix"
    );
    assert!(
        matches!(report.persistence, crate::StudioPendingPersistence::Drained),
        "real persistence facts must report drained after both write stages complete"
    );
    assert!(runtime.lifecycle.persistence.lock().await.is_none());

    // Keep the lifecycle diagnostic in its stage outcome while cleaning temporary fixture owners.
    runtime.flush_persistence().await?;
    runtime.statistics.calls().close().await?;
    runtime.store.product().close().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn strict_observer_wait_has_no_service_cap_and_bounded_wait_uses_first_deadline() {
    let observations = Arc::new(RuntimeObservationOwner::new());
    let (release, released) = oneshot::channel();
    let original = observations
        .start(|cancel| async move {
            let task_cancel = cancel.clone();
            let task = tokio::spawn(async move {
                task_cancel.cancelled().await;
                released.await.unwrap();
            });
            Ok(ObserverTask::new(cancel, task))
        })
        .await
        .unwrap();
    let mut strict = Box::pin(run_observer_stage(
        observations.clone(),
        ShutdownBudget::unbounded(),
        stage_order::LSP_STATE,
    ));
    assert!(futures::poll!(&mut strict).is_pending());
    tokio::time::advance(SERVICE_STAGE_LIMIT + Duration::from_secs(1)).await;
    assert!(
        futures::poll!(&mut strict).is_pending(),
        "observer is not an external service with a five-second cap"
    );
    // 虚拟时钟已推进：用 remaining duration 重新起算会错误地延长这一共同绝对期限。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    let bounded = ShutdownBudget::at_deadline(deadline.into_std());
    let mut first = Box::pin(run_observer_stage(
        observations.clone(),
        bounded.clone(),
        stage_order::LSP_STATE,
    ));
    assert!(futures::poll!(&mut first).is_pending());
    tokio::time::advance(Duration::from_secs(2)).await;
    let std::task::Poll::Ready(first) = futures::poll!(&mut first) else {
        panic!("observer extended the first absolute deadline")
    };
    assert!(matches!(first.status, StageStatus::TimedOut));
    let again = run_observer_stage(observations.clone(), bounded, stage_order::LSP_STATE).await;
    assert!(matches!(again.status, StageStatus::TimedOut));
    let cached = observations
        .start(|_| async { panic!("no replacement on timeout") })
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&original, &cached));
    release.send(()).unwrap();
    assert!(strict.await.is_done());
}

#[tokio::test]
async fn outer_shutdown_stage_reuses_late_completion_and_keeps_other_stages_independent()
-> Result<()> {
    use super::stages::{ServiceStopFailure, run_stage_owned};

    let path = tempfile::tempdir()?;
    let runtime = runtime_with_fresh_observer(path.path()).await?;
    for outcome in ["success", "business error", "panic"] {
        let order = match outcome {
            "success" => 100,
            "business error" => 101,
            _ => 102,
        };
        let (release, held) = oneshot::channel();
        let timed_out = run_stage_owned(
            runtime.clone(),
            ShutdownBudget::unbounded(),
            order,
            "held",
            Some(Duration::ZERO),
            |_| async move {
                held.await?;
                match outcome {
                    "success" => Ok(()),
                    "business error" => Err(crate::StudioError::new(
                        crate::StudioErrorCode::Busy,
                        "writer still occupied",
                        true,
                    )
                    .into()),
                    _ => panic!("original shutdown stage panic"),
                }
            },
        )
        .await;
        assert!(matches!(timed_out.status, StageStatus::TimedOut));
        let independent = run_stage_owned(
            runtime.clone(),
            ShutdownBudget::unbounded(),
            103,
            "independent",
            None,
            |_| async { Ok(()) },
        )
        .await;
        assert!(independent.is_done());

        release.send(()).unwrap();
        let confirmed = run_stage_owned(
            runtime.clone(),
            ShutdownBudget::unbounded(),
            order,
            "held",
            None,
            |_| async { panic!("the original stage must be joined") },
        )
        .await;
        match (outcome, confirmed.status) {
            ("success", StageStatus::Done) => (),
            ("business error", StageStatus::ServiceFailure(failure)) => {
                let ServiceStopFailure::Failed(error) = failure.as_ref() else {
                    panic!("expected original business error");
                };
                assert!(error.downcast_ref::<crate::StudioError>().is_some());
                assert!(
                    run_stage_owned(
                        runtime.clone(),
                        ShutdownBudget::unbounded(),
                        order,
                        "held",
                        None,
                        |_| async { Ok(()) },
                    )
                    .await
                    .is_done()
                );
            }
            ("panic", StageStatus::ServiceFailure(failure)) => {
                assert!(
                    matches!(failure.as_ref(), ServiceStopFailure::Panicked(join) if join.is_panic())
                );
            }
            _ => panic!("wrong outcome for {outcome}"),
        }
    }
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn exit_retains_the_instance_lock_until_the_original_writer_confirms() -> Result<()> {
    use super::stages::run_stage_owned;
    use crate::studio::runtime_lock::RuntimeLock;
    use crate::{StudioHostKind, StudioShutdownOutcome};

    let path = tempfile::tempdir()?;
    let runtime = runtime_with_fresh_observer(path.path()).await?;
    let lock_path = runtime.store.product().paths().runtime_lock();
    let (release, held) = oneshot::channel();
    let waiting = run_stage_owned(
        runtime.clone(),
        ShutdownBudget::unbounded(),
        stage_order::PERSISTENCE,
        "persistence",
        Some(Duration::ZERO),
        |runtime| async move {
            held.await?;
            runtime.flush_persistence().await
        },
    )
    .await;
    assert!(matches!(waiting.status, StageStatus::TimedOut));

    let report = runtime.shutdown_runtime_for_exit(100, Vec::new()).await;
    assert_eq!(report.outcome, StudioShutdownOutcome::Degraded);
    assert!(RuntimeLock::acquire(&lock_path, StudioHostKind::Test).is_err());
    // Exit waiting can time out just before the owned attempt posts its
    // report. A strict retry is admitted after that original attempt ends.
    let attempt = runtime
        .lifecycle
        .shutdown_run
        .current_attempt()
        .context("original shutdown attempt")?;
    let completed = tokio::time::timeout(Duration::from_secs(15), attempt.join()).await??;
    assert_eq!(completed.outcome, StudioShutdownOutcome::Degraded);
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(15), runtime.shutdown_runtime()).await??;
    let _new_owner = RuntimeLock::acquire(&lock_path, StudioHostKind::Test)?;
    Ok(())
}
