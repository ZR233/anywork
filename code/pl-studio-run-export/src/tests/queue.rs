use tokio_util::sync::CancellationToken;

use super::super::queue::{BoundedExportQueue, ExportCommand};
use super::super::types::MAX_QUEUED_BATCHES;
use pl_studio_protocol::run_capture::{RunMembership, RunSettlement};

fn command() -> ExportCommand {
    ExportCommand::SkillsDiscovered {
        thread_id: "t-root".into(),
        report: pl_tool::skill::SkillDiscoveryReport {
            source_fingerprint: "fingerprint".into(),
            sources: Vec::new(),
            winners: Vec::new(),
            warnings: Vec::new(),
            complete: true,
        },
    }
}

async fn fill(queue: &BoundedExportQueue) {
    for _ in 0..MAX_QUEUED_BATCHES {
        queue.admit(command(), 64).await.unwrap();
    }
}

#[tokio::test]
async fn freeing_a_queue_slot_unblocks_a_waiting_producer() {
    let cancellation = CancellationToken::new();
    let queue = BoundedExportQueue::new(cancellation.clone());
    fill(&queue).await;
    let mut waiting = Box::pin(queue.admit(command(), 64));
    assert!(futures::poll!(&mut waiting).is_pending());
    assert!(matches!(
        queue.pop().await,
        Some(ExportCommand::SkillsDiscovered { .. })
    ));
    assert!(matches!(
        futures::poll!(&mut waiting),
        std::task::Poll::Ready(Ok(()))
    ));
    assert!(!cancellation.is_cancelled());
}

#[tokio::test]
async fn finalize_seals_admission_without_cancelling_run_or_reordering_accepted_batches() {
    let cancellation = CancellationToken::new();
    let queue = BoundedExportQueue::new(cancellation.clone());
    fill(&queue).await;
    let mut waiting = Box::pin(queue.admit(command(), 64));
    assert!(futures::poll!(&mut waiting).is_pending());
    let reply = queue
        .enqueue_finalize(
            RunSettlement {
                run_id: "run-1".into(),
                membership: RunMembership::Frozen,
                unsettled_members: Vec::new(),
            },
            std::sync::Arc::new(super::FixtureLedger::default()),
        )
        .unwrap();
    drop(reply);
    let std::task::Poll::Ready(Err(error)) = futures::poll!(&mut waiting) else {
        panic!("sealing admission must wake and reject blocked producers");
    };
    assert_eq!(error.code, "exportAdmissionClosed");
    for _ in 0..MAX_QUEUED_BATCHES {
        assert!(matches!(
            queue.pop().await,
            Some(ExportCommand::SkillsDiscovered { .. })
        ));
    }
    assert!(matches!(
        queue.pop().await,
        Some(ExportCommand::Finalize { .. })
    ));
    assert!(!cancellation.is_cancelled());
}
