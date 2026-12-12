use tokio_util::sync::CancellationToken;

use super::super::queue::{BoundedExportQueue, ExportCommand, LiveHandoff};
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
        std::task::Poll::Ready(Ok(true))
    ));
    assert!(!cancellation.is_cancelled());
}

#[tokio::test]
async fn only_accepted_effects_suppress_replay_and_conflicting_revisions_cancel_capture() {
    let cancellation = CancellationToken::new();
    let queue = BoundedExportQueue::new(cancellation.clone());
    let source = super::FixtureHistory::new("t-root");
    let live = |revision| {
        let (_, fingerprint) =
            super::super::types::measure_handoff(&[], "owner", revision).unwrap();
        ExportCommand::LiveHandoff(Box::new(LiveHandoff {
            thread_id: "t-root".into(),
            effect_seq: 1,
            lifecycle: Vec::new(),
            fingerprint,
            history: source.issue_window(),
            current_owner_id: "owner".into(),
            current_revision: revision,
        }))
    };
    fill(&queue).await;
    let mut cancelled = Box::pin(queue.admit(live(1), 64));
    assert!(futures::poll!(&mut cancelled).is_pending());
    drop(cancelled);
    let mut retry = Box::pin(queue.admit(live(2), 64));
    assert!(futures::poll!(&mut retry).is_pending());
    assert!(matches!(
        queue.pop().await,
        Some(ExportCommand::SkillsDiscovered { .. })
    ));
    assert!(queue.admit(live(2), 64).await.unwrap());
    // The other producer secured the last slot. This replay must finish even at capacity.
    assert!(matches!(
        futures::poll!(&mut retry),
        std::task::Poll::Ready(Ok(false))
    ));
    assert!(!cancellation.is_cancelled());
    let error = queue.admit(live(3), 64).await.unwrap_err();
    assert_eq!(error.code, "effectRedeliveryConflict");
    assert!(cancellation.is_cancelled());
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
