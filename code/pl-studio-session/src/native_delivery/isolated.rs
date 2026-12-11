//! The projection owner for an isolated native session with no desktop observation.

use crate::history::HistoryStore;
use crate::thread_projection::{LiveProjection, ProjectionSubject};
use any_agent::thread::{AgentHost, current::RuntimeEpoch};
use anyhow::Result;
use pl_studio_storage::{
    resource_store::FileResourceStore,
    thread_writer::{AdmissionObserver, ThreadStorageSink},
};
use std::sync::{Arc, atomic::AtomicU64};

use pl_studio_storage::thread_writer::{
    HistoryChannel, PendingProjectionRetention, ProjectionRetention,
};

fn bind(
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

pub struct FileDisplayFact {
    pub call_id: String,
    pub receipt: pl_tool::file_display::FileDisplayReceipt,
}

async fn run(
    id: String,
    channel: Arc<HistoryChannel>,
    mut projection: LiveProjection,
    files: Option<tokio::sync::mpsc::UnboundedSender<FileDisplayFact>>,
) {
    let mut changes = channel.subscribe();
    let subject = ProjectionSubject {
        id: &id,
        parent_thread_id: None,
    };
    loop {
        let committed = changes.borrow_and_update().committed_sequence;
        projection.confirm_sources(committed);
        if channel.is_stopping() {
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
                if let Some(files) = &files {
                    for delivery in write.effect.deliveries.iter() {
                        if delivery.tool_id == pl_tool::file_display::TOOL_SHOW_FILES
                            && matches!(delivery.outcome, any_agent::thread::ToolOutcome::Succeeded)
                        {
                            match pl_tool::file_display::saved_file_display_receipt(
                                delivery.output.details(),
                            ) {
                                Ok(Some(receipt)) => {
                                    let _ = files.send(FileDisplayFact {
                                        call_id: delivery.call_id.clone(),
                                        receipt,
                                    });
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    tracing::warn!(%error, "invalid committed file display")
                                }
                            }
                        }
                    }
                }
                channel.accept_prepared(&write, prepared.history.clone())
            })();
            if let Err(error) = result {
                channel.fail_isolated_projection(write.effect.sequence, error.to_string());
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
            () = channel.stopping() => break,
        }
    }
    channel.release_projection_retention();
}

pub async fn attach_isolated_projection(
    history: HistoryStore,
    resources: FileResourceStore,
    thread: &AgentHost,
    budget: Arc<AtomicU64>,
    files: Option<tokio::sync::mpsc::UnboundedSender<FileDisplayFact>>,
    retain_inbox_originals: bool,
    admission_observer: Option<AdmissionObserver>,
) -> Result<Arc<HistoryChannel>> {
    let channel = Arc::new(HistoryChannel::new(budget));
    let projection = bind(&history, &channel, thread.runtime_epoch())?;
    let projection = run(
        history.thread_id().to_owned(),
        channel.clone(),
        projection,
        files,
    );
    ThreadStorageSink::attach_isolated(
        history,
        channel.clone(),
        resources,
        thread,
        Box::pin(projection),
        retain_inbox_originals,
        admission_observer,
    )
    .await?;
    Ok(channel)
}
