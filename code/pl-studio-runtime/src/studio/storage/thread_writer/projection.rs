//! The projection owner for an isolated native session with no desktop observation.

use crate::history::HistoryStore;
use crate::studio::thread_projection::{LiveProjection, ProjectionSubject};
use pl_core::thread::current::RuntimeEpoch;
use std::sync::Arc;

use super::{HistoryChannel, PendingProjectionRetention, ProjectionRetention};

pub(super) fn bind(
    history: &HistoryStore,
    channel: &HistoryChannel,
    epoch: RuntimeEpoch,
) -> anyhow::Result<LiveProjection> {
    let mut projection = LiveProjection::new();
    projection.bind_execution(
        channel.order_index(),
        epoch,
        history.database_id().to_owned(),
    )?;
    Ok(projection)
}

pub(super) async fn run(id: String, channel: Arc<HistoryChannel>, mut projection: LiveProjection) {
    let mut changes = channel.subscribe();
    let subject = ProjectionSubject {
        id: &id,
        parent_thread_id: None,
    };
    loop {
        let committed = changes.borrow_and_update().committed_sequence;
        projection.confirm_sources(committed);
        if channel.stopping.is_cancelled() {
            break;
        }
        if let Some(write) = channel.next_unprojected() {
            let result = (|| -> anyhow::Result<()> {
                let prepared =
                    projection.prepare_committed(subject, &write.effect, &write.state)?;
                channel.set_projection_retention(ProjectionRetention {
                    resident_bytes: projection.retained_bytes(),
                    pending: Some(PendingProjectionRetention {
                        sequence: prepared.sequence,
                        prepared_bytes: prepared.retained_bytes(),
                    }),
                })?;
                channel.accept_prepared(Some(&write), prepared)
            })();
            if let Err(error) = result {
                channel.fail_projection(write.effect.sequence, error.to_string());
                // The channel retains the failed admission, so closing cannot report a durable
                // prefix which skipped it.
                break;
            }
            tokio::task::yield_now().await;
            continue;
        }
        tokio::select! {
            changed = changes.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            () = channel.stopping.cancelled() => break,
        }
    }
    channel.release_projection_retention();
}
