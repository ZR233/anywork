//! Canonical persistence projections shared by direct and compatibility reads.

use super::{ThreadPersistenceCoordinator, ThreadPersistenceProgress};
use crate::studio::runtime::latest_observation::EitherSignal;
use crate::studio::runtime::latest_observation::LatestObservation;
use pl_lifecycle::CancellationToken;
use pl_studio_storage::write_behind::ThreadWriteBehindWriter;

/// Clock-only changes do not alter queue material. Compare the admission
/// instant behind the displayed age, not the sampled age itself.
fn same_queue_material(
    a: &crate::StudioPersistenceQueueStateSnapshot,
    b: &crate::StudioPersistenceQueueStateSnapshot,
) -> bool {
    fn oldest_at(sampled_at: i64, age: Option<u64>) -> Option<i64> {
        age.map(|age| {
            sampled_at
                .saturating_mul(1000)
                .saturating_sub(i64::try_from(age).unwrap_or(i64::MAX))
        })
    }
    fn same_current(
        left: Option<&crate::CurrentPersistenceSnapshot>,
        right: Option<&crate::CurrentPersistenceSnapshot>,
    ) -> bool {
        match (left, right) {
            (Some(left), Some(right)) => {
                left.runtime_epoch == right.runtime_epoch
                    && left.dirty == right.dirty
                    && left.in_flight == right.in_flight
                    && left.saved_runtime_epoch == right.saved_runtime_epoch
                    && left.saved_revision == right.saved_revision
                    && left.last_successful_save_at == right.last_successful_save_at
                    && left.last_successful_capture_at == right.last_successful_capture_at
                    && left.last_error == right.last_error
            }
            (None, None) => true,
            _ => false,
        }
    }
    let timestamps_match =
        |left, right| oldest_at(a.updated_at, left) == oldest_at(b.updated_at, right);
    let (left, right) = (&a.queue, &b.queue);
    left.statistics_gap == right.statistics_gap
        && left.pending_operations == right.pending_operations
        && left.pending_bytes == right.pending_bytes
        && left.in_flight_bytes == right.in_flight_bytes
        && left.pressure_paused == right.pressure_paused
        && left.last_error == right.last_error
        && timestamps_match(
            left.oldest_pending_age_millis,
            right.oldest_pending_age_millis,
        )
        && left.threads.len() == right.threads.len()
        && left
            .threads
            .iter()
            .zip(&right.threads)
            .all(|(left, right)| {
                left.thread_id == right.thread_id
                    && left.fault_generation == right.fault_generation
                    && left.fault == right.fault
                    && same_current(left.current.as_ref(), right.current.as_ref())
                    && left.history_admitted_sequence == right.history_admitted_sequence
                    && left.history_durable_sequence == right.history_durable_sequence
                    && left.pending_operations == right.pending_operations
                    && left.pending_bytes == right.pending_bytes
                    && left.in_flight_bytes == right.in_flight_bytes
                    && left.last_error == right.last_error
                    && left.pressure_paused == right.pressure_paused
                    && timestamps_match(
                        left.oldest_pending_age_millis,
                        right.oldest_pending_age_millis,
                    )
            })
}

pub(in crate::studio) fn read_persistence_state(
    writer: &ThreadWriteBehindWriter,
    coordinator: &ThreadPersistenceCoordinator,
) -> crate::PersistenceStateSnapshot {
    writer.with_state_snapshot(|snapshot| {
        persistence_health(snapshot.clone(), coordinator.progress())
    })
}

pub(in crate::studio) fn persistence_health(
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

pub(in crate::studio) fn observe_persistence(
    coordinator: &ThreadPersistenceCoordinator,
    writer: ThreadWriteBehindWriter,
    owner_epoch: &str,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> LatestObservation<crate::PersistenceStateSnapshot> {
    let signal = EitherSignal(writer.subscribe_state(), coordinator.subscribe());
    let coordinator = coordinator.clone();
    LatestObservation::open(
        signal,
        owner_epoch,
        cancellation,
        runtime_cancellation,
        move |_| std::future::ready(Ok(Some(read_persistence_state(&writer, &coordinator)))),
        |value| value.revision,
    )
    .deduplicate(|a, b| {
        a.state == b.state
            && a.pressure_paused == b.pressure_paused
            && a.history_fault == b.history_fault
    })
}

pub(in crate::studio) fn observe_persistence_queue(
    coordinator: &ThreadPersistenceCoordinator,
    calls: pl_studio_statistics::ledger::calls::CallsStore,
    owner_epoch: &str,
    cancellation: CancellationToken,
    runtime_cancellation: CancellationToken,
) -> LatestObservation<crate::StudioPersistenceQueueStateSnapshot> {
    let signal = EitherSignal(calls.subscribe_queue(), coordinator.subscribe());
    let coordinator = coordinator.clone();
    LatestObservation::open(
        signal,
        owner_epoch,
        cancellation,
        runtime_cancellation,
        move |last| std::future::ready(Ok(queue_state_if_changed(&coordinator, &calls, last))),
        |value| value.revision,
    )
    .deduplicate(same_queue_material)
}

pub(in crate::studio) fn queue_state_if_changed(
    coordinator: &ThreadPersistenceCoordinator,
    calls: &pl_studio_statistics::ledger::calls::CallsStore,
    previous: Option<u64>,
) -> Option<crate::StudioPersistenceQueueStateSnapshot> {
    coordinator.queue_state_if_changed(
        || {
            let cut = calls.queue_progress();
            pl_studio_storage::coordinator::PersistenceQueuePeer {
                revision: cut.revision,
                updated_at: cut.updated_at,
                pending_operations: cut.pending_operations,
                pending_bytes: cut.pending_bytes,
                in_flight_bytes: cut.in_flight_bytes,
                oldest_pending_at: cut.oldest_pending_at,
                last_error: cut.last_error,
                statistics_gap: cut.statistics_gap,
            }
        },
        previous,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_queue_material_tracks_the_oldest_admission_instead_of_elapsed_time() {
        let mut state = crate::StudioPersistenceQueueStateSnapshot {
            revision: 5,
            updated_at: 20,
            queue: crate::PersistenceQueueSnapshot {
                pending_operations: 1,
                threads: vec![crate::ThreadPersistenceSnapshot {
                    thread_id: "thread".into(),
                    current: Some(crate::CurrentPersistenceSnapshot {
                        snapshot_age_millis: Some(5000),
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                oldest_pending_age_millis: Some(3000),
                ..Default::default()
            },
        };
        let original = state.clone();
        state.revision += 1;
        state.updated_at += 1;
        state.queue.oldest_pending_age_millis = Some(4000);
        state.queue.threads[0]
            .current
            .as_mut()
            .unwrap()
            .snapshot_age_millis = Some(6000);
        assert!(same_queue_material(&state, &original));
        state.queue.oldest_pending_age_millis = Some(1000);
        assert!(!same_queue_material(&state, &original));
        state.queue.oldest_pending_age_millis = Some(4000);
        state.queue.threads[0]
            .current
            .as_mut()
            .unwrap()
            .saved_revision = Some(2);
        assert!(!same_queue_material(&state, &original));
    }
}
