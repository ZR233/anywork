// Original cross-owner tests retained from runtime/owner_observation_tests.rs for the consolidated test rebase.
use std::collections::HashMap;
use std::sync::Arc;

use crate::{MessagePresentation, UserInputAnswer, UserInputResolution, UserQuestion};
use any_agent::context::OpaquePayload;
use any_agent::thread::interactions::{
    InteractionRecord, InteractionRequest, InteractionResponse, InteractionState,
};
use any_agent::thread::permissions::{PermissionRecord, PermissionState};
use any_agent::thread::{ThreadLifecycle, ThreadSnapshot};
use anyhow::{Context, Result};
use tokio::sync::Barrier;

use super::StudioRuntime;
use crate::studio::store::directory::DirectoryDelta;
use crate::{StudioHostKind, StudioRuntimeOptions};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn persistence_pulls_owner_fault_and_queue_without_starting_a_relay() -> Result<()> {
    use super::bot_archive_test_host::BotArchiveTestHost;
    use crate::studio::PersistenceState;
    use crate::studio::storage::coordinator::{
        PendingSequenceRange, ThreadPersistenceMetrics, ThreadPersistenceReport,
    };

    let temp = tempfile::tempdir()?;
    let host = BotArchiveTestHost::new(temp.path()).await?;
    let runtime = &host.runtime;
    let events = &runtime.agent_facility.directory_state;
    let coordinator = runtime.store.thread_persistence();
    let writer = events.persistence_writer();
    let counts = || {
        (
            writer.state_subscriber_count_for_test(),
            coordinator.state_subscriber_count_for_test(),
        )
    };
    assert_eq!(counts(), (0, 0));
    assert_eq!(coordinator.queue_queries_for_test(), 0);
    runtime.read_bootstrap_state().await?;
    assert_eq!(coordinator.queue_queries_for_test(), 0);

    let owner = coordinator.claim("diagnostic-thread", 1)?;
    let report = || ThreadPersistenceReport {
        pending: Some(PendingSequenceRange { first: 7, last: 7 }),
        error: Some("History failed".into()),
        metrics: ThreadPersistenceMetrics {
            history_admitted_sequence: 7,
            history_durable_sequence: 6,
            pending_bytes: 48,
            in_flight_bytes: 16,
            pressure_paused: true,
            fault: Some(crate::HistoryFault::WriteFailed),
            ..Default::default()
        },
    };
    coordinator.report("diagnostic-thread", 1, report());
    let health = runtime.read_persistence_state();
    assert!(health.pressure_paused);
    assert!(health.history_fault);
    let PersistenceState::Blocked(blocked) = &health.state else {
        anyhow::bail!("expected real History failure");
    };
    assert_eq!(blocked.pending_commits, 1);
    assert_eq!(blocked.oldest_pending_revision, Some(7));
    assert_eq!(blocked.error.message, "History failed");
    assert_eq!(counts(), (0, 0));
    assert_eq!(coordinator.queue_queries_for_test(), 0);

    let cancellation = CancellationToken::new();
    let queue = runtime.open_persistence_queue_observation(cancellation.clone());
    assert_eq!(counts(), (0, 1));
    let baseline = queue.next().await?.context("queue baseline")?.value;
    assert_eq!(baseline.queue.pending_operations, 1);
    assert_eq!(baseline.queue.pending_bytes, 48);
    assert_eq!(baseline.queue.in_flight_bytes, 16);
    assert!(baseline.queue.pressure_paused);
    assert_eq!(coordinator.queue_queries_for_test(), 1);

    coordinator.report("diagnostic-thread", 1, report());
    assert_eq!(runtime.read_persistence_state(), health);
    assert!(futures::poll!(Box::pin(queue.next())).is_pending());
    assert_eq!(coordinator.queue_queries_for_test(), 1);

    coordinator.report(
        "diagnostic-thread",
        1,
        ThreadPersistenceReport {
            pending: None,
            error: None,
            metrics: ThreadPersistenceMetrics {
                history_admitted_sequence: 7,
                history_durable_sequence: 7,
                ..Default::default()
            },
        },
    );
    let saved = queue.next().await?.context("durable queue update")?.value;
    assert!(saved.revision > baseline.revision);
    assert_eq!(saved.queue.pending_operations, 0);
    assert_eq!(saved.queue.threads[0].history_durable_sequence, Some(7));
    assert!(saved.queue.last_error.is_none());
    assert_eq!(coordinator.queue_queries_for_test(), 2);

    cancellation.cancel();
    assert!(queue.next().await?.is_none());
    drop(queue);
    assert_eq!(counts(), (0, 0));
    drop(owner);
    runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queue_queries_use_the_committed_history_and_current_cuts_before_notification() -> Result<()>
{
    use super::bot_archive_test_host::BotArchiveTestHost;
    use crate::agent_host::current_writer::CurrentSource;
    use crate::studio::storage::coordinator::{
        PendingSequenceRange, ThreadPersistenceMetrics, ThreadPersistenceReport,
    };
    use any_agent::thread::current::{RuntimeEpoch, ThreadCurrent};

    let temp = tempfile::tempdir()?;
    let host = BotArchiveTestHost::new(temp.path()).await?;
    let runtime = &host.runtime;
    let coordinator = runtime.store.thread_persistence();
    let history = coordinator.claim("history", 1)?;
    let writer = coordinator
        .current_writer("current", temp.path().join("current"))
        .await?;
    let queue = runtime.open_persistence_queue_observation(Default::default());
    assert!(queue.next().await?.is_some());
    let health = runtime.open_persistence_observation(Default::default());
    assert!(health.next().await?.is_some());
    let ready = runtime.read_persistence_state();
    let before = runtime.read_persistence_queue_state();
    let (entered, release) = coordinator.pause_next_refresh();
    let report = tokio::task::spawn_blocking({
        let coordinator = coordinator.clone();
        move || {
            coordinator.report(
                "history",
                1,
                ThreadPersistenceReport {
                    pending: Some(PendingSequenceRange { first: 1, last: 1 }),
                    error: Some("fixture History write failed".into()),
                    metrics: ThreadPersistenceMetrics {
                        pending_bytes: 23,
                        fault: Some(crate::HistoryFault::WriteFailed),
                        pressure_paused: true,
                        ..Default::default()
                    },
                },
            )
        }
    });
    entered.await?;
    let written = runtime.read_persistence_queue_state();
    assert!(written.revision > before.revision);
    assert_eq!(written.queue.pending_operations, 1);
    assert_eq!(written.queue.pending_bytes, 23);
    assert_eq!(runtime.read_persistence_queue_state(), written);
    let queue_queries = coordinator.queue_queries_for_test();
    let blocked = runtime.read_persistence_state();
    assert_eq!(coordinator.queue_queries_for_test(), queue_queries);
    assert!(blocked.revision > ready.revision);
    assert!(blocked.pressure_paused);
    assert!(blocked.history_fault);
    assert_eq!(blocked.state.pending_commits(), 1);
    assert_error_matches_queue(&blocked, &written);
    assert!(futures::poll!(Box::pin(health.next())).is_pending());
    assert!(futures::poll!(Box::pin(queue.next())).is_pending());
    release.send(())?;
    report.await?;
    assert_eq!(
        queue.next().await?.context("History update missing")?.value,
        written.clone()
    );

    assert_eq!(
        health
            .next()
            .await?
            .context("History health update missing")?
            .value,
        blocked
    );

    let capture_entered = Arc::new(tokio::sync::Notify::new());
    let release_capture = Arc::new(tokio::sync::Notify::new());
    let (entered, release) = coordinator.pause_next_refresh();
    let epoch = RuntimeEpoch::new();
    let activation = tokio::spawn({
        let writer = writer.clone();
        let capture_entered = capture_entered.clone();
        let release_capture = release_capture.clone();
        async move {
            writer
                .activate(
                    None,
                    epoch,
                    CurrentSource::new(
                        move |_, _| {
                            let capture_entered = capture_entered.clone();
                            let release_capture = release_capture.clone();
                            Box::pin(async move {
                                capture_entered.notify_one();
                                release_capture.notified().await;
                                Err(anyhow::anyhow!("fixture Current save failed"))
                            })
                        },
                        |epoch| {
                            Box::pin(async move { Ok(ThreadCurrent::new("current".into(), epoch)) })
                        },
                    ),
                )
                .await
        }
    });
    entered.await?;
    let activated = runtime.read_persistence_queue_state();
    assert!(activated.revision > written.revision);
    let current = activated
        .queue
        .threads
        .iter()
        .find(|thread| thread.thread_id == "current")
        .and_then(|thread| thread.current.as_ref())
        .context("Current writer row")?;
    assert_eq!(
        current.runtime_epoch.as_deref(),
        Some(epoch.to_string().as_str())
    );
    assert!(current.dirty);
    assert_eq!(runtime.read_persistence_queue_state(), activated);
    assert!(futures::poll!(Box::pin(queue.next())).is_pending());
    release.send(())?;
    activation.await??;
    assert_eq!(
        queue.next().await?.context("Current update missing")?.value,
        activated.clone()
    );

    coordinator.report(
        "history",
        1,
        ThreadPersistenceReport {
            pending: None,
            error: None,
            metrics: ThreadPersistenceMetrics::default(),
        },
    );
    let settled = runtime.read_persistence_state();
    assert_eq!(
        health
            .next()
            .await?
            .context("History recovery update missing")?
            .value,
        settled.clone()
    );
    let save = tokio::spawn({
        let writer = writer.clone();
        async move { writer.flush(epoch).await }
    });
    capture_entered.notified().await;
    // Consume the already published in-flight signal before delaying the failure signal.
    assert!(futures::poll!(Box::pin(health.next())).is_pending());
    let in_flight = runtime.read_persistence_queue_state();
    assert_eq!(
        queue
            .next()
            .await?
            .context("Current in-flight update missing")?
            .value,
        in_flight
    );
    let (entered, release) = coordinator.pause_next_refresh();
    release_capture.notify_one();
    entered.await?;
    let failed = runtime.read_persistence_state();
    let failed_queue = runtime.read_persistence_queue_state();
    assert!(failed.revision > settled.revision);
    assert!(!failed.history_fault);
    assert!(!failed.pressure_paused);
    assert_eq!(failed.state.pending_commits(), 0);
    assert_eq!(
        failed_queue.queue.last_error.as_deref(),
        Some("fixture Current save failed")
    );
    assert_error_matches_queue(&failed, &failed_queue);
    assert!(coordinator.wait_for_drain().await.is_err());
    assert!(futures::poll!(Box::pin(health.next())).is_pending());
    release.send(())?;
    assert!(save.await?.is_err());
    assert_eq!(
        health
            .next()
            .await?
            .context("Current health update missing")?
            .value,
        failed
    );
    assert_eq!(
        queue
            .next()
            .await?
            .context("Current queue update missing")?
            .value,
        failed_queue
    );
    drop(health);
    drop(queue);
    writer
        .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
        .await?;
    coordinator.release_current_writer("current", &writer);
    let removed = runtime.read_persistence_queue_state();
    assert!(removed.revision > activated.revision);
    assert!(
        !removed
            .queue
            .threads
            .iter()
            .any(|thread| thread.thread_id == "current")
    );
    drop(history);
    coordinator.wait_for_drain().await?;
    runtime.shutdown_runtime().await?;
    Ok(())
}

fn assert_error_matches_queue(
    health: &crate::PersistenceStateSnapshot,
    queue: &crate::StudioPersistenceQueueStateSnapshot,
) {
    let crate::studio::PersistenceState::Blocked(blocked) = &health.state else {
        panic!("expected blocked persistence health");
    };
    assert_eq!(
        Some(&blocked.error.message),
        queue.queue.last_error.as_ref()
    );
    assert_eq!(health.pressure_paused, queue.queue.pressure_paused);
}
