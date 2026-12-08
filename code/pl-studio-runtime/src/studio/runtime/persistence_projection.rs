//! Canonical persistence projections shared by direct and compatibility reads.

use crate::studio::storage::coordinator::{
    ThreadPersistenceCoordinator, ThreadPersistenceProgress,
};
use crate::studio::storage::write_behind::ThreadWriteBehindWriter;

/// Keep only a digest per reader. Compare the queued time behind each displayed age,
/// so changes to the sampled clock alone do not create another frame.
pub(super) fn queue_shape(snapshot: &crate::StudioPersistenceQueueStateSnapshot) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let queue = &snapshot.queue;
    let oldest_at = |age: Option<u64>| {
        age.map(|value| {
            snapshot
                .updated_at
                .saturating_mul(1000)
                .saturating_sub(i64::try_from(value).unwrap_or(i64::MAX))
        })
    };
    struct DigestWriter(Sha256);
    impl std::io::Write for DigestWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut digest = DigestWriter(Sha256::new());
    serde_json::to_writer(
        &mut digest,
        &(
            queue.statistics_gap,
            queue.pending_operations,
            queue.pending_bytes,
            queue.in_flight_bytes,
            queue.pressure_paused,
            oldest_at(queue.oldest_pending_age_millis),
            &queue.last_error,
        ),
    )
    .expect("queue material only has infallible JSON fields");
    for thread in &queue.threads {
        serde_json::to_writer(
            &mut digest,
            &(
                &thread.thread_id,
                thread.fault_generation,
                thread.fault,
                thread.history_admitted_sequence,
                thread.history_durable_sequence,
                thread.pending_operations,
                thread.pending_bytes,
                thread.in_flight_bytes,
                &thread.last_error,
                thread.pressure_paused,
                oldest_at(thread.oldest_pending_age_millis),
                thread.current.as_ref().map(|view| {
                    (
                        &view.runtime_epoch,
                        view.dirty,
                        view.in_flight,
                        &view.saved_runtime_epoch,
                        view.saved_revision,
                        view.last_successful_save_at,
                        view.last_successful_capture_at,
                        &view.last_error,
                    )
                }),
            ),
        )
        .expect("Thread queue material only has infallible JSON fields");
    }
    digest.0.finalize().into()
}

pub(super) fn read_persistence_state(
    writer: &ThreadWriteBehindWriter,
    coordinator: &ThreadPersistenceCoordinator,
) -> crate::PersistenceStateSnapshot {
    writer.with_state_snapshot(|snapshot| {
        persistence_health(snapshot.clone(), coordinator.progress())
    })
}

pub(super) fn persistence_health(
    mut snapshot: crate::PersistenceStateSnapshot,
    thread: ThreadPersistenceProgress,
) -> crate::PersistenceStateSnapshot {
    use crate::studio::{BlockedPersistence, FlushingPersistence, PersistenceState};
    snapshot.revision = snapshot.revision.saturating_add(thread.health_revision);
    snapshot.pressure_paused = thread.pressure_paused;
    snapshot.history_fault = thread.history_fault;
    let pending = snapshot
        .state
        .pending_commits()
        .saturating_add(thread.pending_commits);
    if let Some(error) = thread.error {
        let first_failed_at = thread
            .first_failed_at
            .expect("failed coordinator records the first failure");
        snapshot.state = PersistenceState::Blocked(BlockedPersistence {
            pending_commits: pending,
            oldest_pending_revision: thread.oldest_pending_revision,
            first_failed_at: match snapshot.state {
                PersistenceState::Blocked(state) => first_failed_at.min(state.first_failed_at),
                PersistenceState::Degraded(state) => first_failed_at.min(state.first_failed_at),
                PersistenceState::Recovering(state) => first_failed_at.min(state.first_failed_at),
                _ => first_failed_at,
            },
            error: crate::StateError {
                code: "threadPersistenceFailed".into(),
                message: error,
                retryable: true,
            },
        });
    } else {
        match &mut snapshot.state {
            PersistenceState::Ready(_) if pending > 0 => {
                snapshot.state = PersistenceState::Flushing(FlushingPersistence {
                    pending_commits: pending,
                    oldest_pending_revision: thread.oldest_pending_revision,
                });
            }
            PersistenceState::Ready(value) => value.pending_commits = pending,
            PersistenceState::Flushing(value) => value.pending_commits = pending,
            PersistenceState::Degraded(value) => value.pending_commits = pending,
            PersistenceState::Recovering(value) => value.pending_commits = pending,
            PersistenceState::Blocked(value) => value.pending_commits = pending,
        }
    }
    snapshot
}
