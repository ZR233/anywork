// Remaining Runtime fixtures use private writer budget/failure injection. The first four
// portable order-index cases moved to pl-studio-storage/src/thread_writer/order_index_tests.rs.
use super::storage_fault_tests::{register_test_thread, test_thread, ticket, visible_input_ticket};
use super::*;
use any_agent::thread::history_sink::HistorySink;
use any_agent::{
    context::{ContextRecord, ContextSource},
    thread::{
        journal::ContextChange,
        task::{LifetimeOwner, TaskAcknowledgement, TaskKind, TaskRecord, TaskStatus},
    },
};

#[tokio::test]
async fn operation_output_reservation_returns_to_baseline_across_rounds() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let id = "operation-budget";
    register_test_thread(&store, &test_thread(id)).await?;
    let sink = ThreadStorageSink::new(store, test_thread(id)).await?;
    let channel = &sink.0.channel;
    let baseline = channel.process_bytes.load(Ordering::Acquire);
    for index in 0..32 {
        assert_eq!(
            channel.reserve_operation_output(&format!("idle-{index}"), 16 * 1024 * 1024,),
            Some(16 * 1024 * 1024)
        );
    }
    assert_eq!(channel.process_bytes.load(Ordering::Acquire), baseline);
    for index in 0..32 {
        channel.release_operation_output(&format!("idle-{index}"));
    }
    for round in 0..4_u64 {
        let operation = format!("task:call-{round}");
        assert_eq!(
            channel.reserve_operation_output(&operation, 4096),
            Some(4096)
        );
        assert_eq!(channel.process_bytes.load(Ordering::Acquire), baseline);
        channel.charge_operation_output(&operation, 1024)?;
        channel.charge_operation_output(&operation, 2048)?;
        assert!(channel.charge_operation_output(&operation, 4097).is_err());
        assert_eq!(
            channel.process_bytes.load(Ordering::Acquire),
            baseline + 2048
        );
        channel.release_operation_output(&operation);
        channel.release_operation_output(&operation);
        assert_eq!(
            channel.process_bytes.load(Ordering::Acquire),
            baseline,
            "a finished call releases all accepted bytes exactly once"
        );
    }
    channel.stop_and_join().await?;
    Ok(())
}

#[tokio::test]
async fn rejected_terminal_transfer_retains_the_source_without_partial_charge() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let id = "terminal-transfer-budget";
    register_test_thread(&store, &test_thread(id)).await?;
    let sink = ThreadStorageSink::new(store, test_thread(id)).await?;
    let channel = &sink.0.channel;
    let lease = channel.step_lock.lock().await;
    sink.admit(id, visible_input_ticket(id, 1, "input")?)?;
    let source = PendingProjectionRetention {
        sequence: 1,
        prepared_bytes: 200,
    };
    channel.set_projection_retention(ProjectionRetention {
        resident_bytes: 100,
        pending: Some(source),
    })?;
    let transfer = ProjectionTransfer {
        source,
        after: ProjectionRetention {
            resident_bytes: 100,
            pending: Some(PendingProjectionRetention {
                sequence: 1,
                prepared_bytes: 120,
            }),
        },
    };
    let pressure_before = sink.pressure(id);
    let process_before = channel.process_bytes.load(Ordering::Acquire);
    channel
        .process_bytes
        .store(MAX_HISTORY_PROCESS_BYTES, Ordering::Release);
    assert!(channel.retain_terminal_bytes(1, transfer).is_err());
    assert_eq!(lock_progress(&sink.0).projection_pending, Some(source));
    assert_eq!(channel.retained_delivery_bytes(), 0);
    assert_eq!(sink.pressure(id).thread_bytes, pressure_before.thread_bytes);
    assert_eq!(
        channel.process_bytes.load(Ordering::Acquire),
        MAX_HISTORY_PROCESS_BYTES
    );
    channel
        .process_bytes
        .store(process_before, Ordering::Release);
    channel.release_projection_retention();
    drop(lease);
    channel.stop_and_join_for_deletion().await?;
    Ok(())
}

#[tokio::test]
async fn full_process_budget_rejects_the_continuous_ticket_without_appending_it() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let id = "admission-backpressure";
    register_test_thread(&store, &test_thread(id)).await?;
    let sink = ThreadStorageSink::new(store, test_thread(id)).await?;
    let channel = &sink.0.channel;
    let lease = channel.step_lock.lock().await;
    channel
        .process_bytes
        .store(MAX_HISTORY_PROCESS_BYTES, Ordering::Release);
    let error = sink
        .admit(id, ticket(id, 1))
        .expect_err("full reliable budget is admission backpressure");
    assert!(
        error
            .source
            .is::<any_agent::thread::cold::StorageAdmissionBackpressure>()
    );
    let status = channel.subscribe().borrow().clone();
    assert_eq!(status.admitted_sequence, 0);
    assert_eq!(status.queued_records, 0);
    assert!(status.fault.is_none() && status.error.is_none());
    assert!(channel.next_unprojected().is_none());
    channel.process_bytes.store(0, Ordering::Release);
    drop(lease);
    channel.stop_and_join().await?;
    Ok(())
}

#[tokio::test]
async fn fault_generation_rejects_a_retry_for_the_previous_failure() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let id = "fault-generation";
    register_test_thread(&store, &test_thread(id)).await?;
    let sink = ThreadStorageSink::new(store, test_thread(id)).await?;
    let channel = &sink.0.channel;
    record_error(
        &sink.0,
        crate::HistoryFault::WriteFailed,
        FaultTarget::NextWrite,
        "first failure".into(),
        &["redacted_error"],
    );
    let first = channel.subscribe().borrow().fault_generation;
    record_error(
        &sink.0,
        crate::HistoryFault::WriteFailed,
        FaultTarget::NextWrite,
        "newer failure".into(),
        &["redacted_error"],
    );
    let second = channel.subscribe().borrow().fault_generation;
    assert!(second > first);
    assert!(channel.retry(first).is_err());
    assert_eq!(
        channel.subscribe().borrow().fault_generation,
        second,
        "a stale acknowledgement cannot resume the newer failure"
    );
    channel.stop_and_join_for_deletion().await?;
    Ok(())
}
