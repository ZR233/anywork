use super::storage_fault_tests::{register_test_thread, test_thread};
use super::*;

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
