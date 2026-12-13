//! Temporary, storage-only report reception shares the ordinary identity/Entry owner.
use super::{
    EntryPurpose, SessionRuntime, ThreadAssemblyError, owner::StudioSessionOwner,
    pending_delivery::PendingNativeDelivery,
};
use any_agent::thread::{AgentHost, inbox::ThreadMessage};
use anyhow::{Context, Result};
use pl_studio_session::{
    generation_storage::ReportRecipient,
    review_delivery::{ReviewCurrentWrite, ReviewFeedbackSettlement},
};
use std::sync::Arc;

enum StorageWrite {
    Pending(PendingNativeDelivery),
    PendingSource(PendingNativeDelivery),
    ClearPendingSource(PendingNativeDelivery),
    Review(ReviewCurrentWrite),
}

#[derive(Debug, thiserror::Error)]
#[error("Native delivery failed: {delivery:#}; temporary receiver cleanup failed: {cleanup:#}")]
struct ReportReceiverFailure {
    #[source]
    delivery: anyhow::Error,
    cleanup: anyhow::Error,
}

impl SessionRuntime {
    /// A saved receipt does not discharge a cancelled/failed receiver cleanup. Both ACK recovery
    /// and normal activation retry this responsibility; neither may return the receiver as ready.
    pub(crate) async fn finish_report_receiver(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let incarnation = self.0.report_receiver_incarnation(id);
        if let Some(incarnation) = incarnation {
            let _operation = self.agent_operation(id).await;
            self.release_report_receiver(id, &incarnation).await?;
        }
        Ok(())
    }

    /// Called with the parent's operation permit. This is NOT a final close: do not seal the
    /// identity, traverse children, stop tool bindings, or join the recovery job delivering here.
    pub(crate) async fn release_report_receiver(
        &self,
        id: &str,
        incarnation: &Arc<()>,
    ) -> Result<(), ThreadAssemblyError> {
        if !self.0.report_receiver_is_current(id, incarnation) {
            return Ok(());
        }
        // Initialization/attachment stays retained across cancellation. Closing a core before
        // attachment succeeded would strand the pending sink on an unattachable, closed core.
        self.close_storage_core(id).await?;
        self.drain_observation(id).await?;
        // The recipient's accepted marker and its cleanup live in Current. Joining History alone
        // neither saves that cleanup nor releases the original Current writer and capture owner.
        self.join_close_storage(id).await?;
        self.0.retire_joined_report_receiver(id, incarnation);
        Ok(())
    }
}

impl StudioSessionOwner {
    /// Deliver only the original ID/body and wait for the marker + Current inbox ACK. A normal
    /// or close-storage owner is borrowed; a cold recipient gets a separately identified temporary
    /// purpose in that same Entry registry, never an executable owner or a new permanent seal.
    #[cfg(test)]
    pub(crate) async fn redeliver_parent_report(
        &self,
        owner: &SessionRuntime,
        parent: &str,
        message: ThreadMessage,
    ) -> Result<()> {
        self.deliver_parent_report(owner, parent, message, false)
            .await
    }

    /// Deliver a child report to a Native parent inbox, waking it only when `wake` is true.
    pub(crate) async fn deliver_parent_report(
        &self,
        owner: &SessionRuntime,
        parent: &str,
        message: ThreadMessage,
        wake: bool,
    ) -> Result<()> {
        anyhow::ensure!(
            !self
                .events
                .agent_execution_identity(parent)
                .is_some_and(|(_, binding, _)| matches!(binding, crate::AgentBinding::Acp(_)))
                && !owner
                    .0
                    .state()
                    .session
                    .members
                    .entries
                    .get(parent)
                    .is_some_and(|entry| {
                        matches!(entry.runtime, crate::session::AgentRuntime::Acp(_))
                    }),
            "Native report inbox requires a Native recipient"
        );
        self.deliver_pending_native(
            owner,
            parent,
            PendingNativeDelivery::from_terminal_message(message, wake)?,
        )
        .await
    }

    pub(crate) async fn deliver_pending_native(
        &self,
        owner: &SessionRuntime,
        parent: &str,
        pending: PendingNativeDelivery,
    ) -> Result<()> {
        self.write_storage_message(owner, parent, StorageWrite::Pending(pending))
            .await
    }

    pub(crate) async fn persist_review_delivery(
        &self,
        owner: &SessionRuntime,
        source: &str,
        fact: super::review_delivery::ReviewDeliveryFact,
    ) -> Result<super::review_delivery::ReviewDeliveryFact> {
        let saved = fact.clone();
        self.write_storage_message(
            owner,
            source,
            StorageWrite::Review(ReviewCurrentWrite::RecordDelivery(fact)),
        )
        .await?;
        Ok(saved)
    }

    pub(crate) async fn persist_pending_native_source(
        &self,
        owner: &SessionRuntime,
        source: &str,
        pending: PendingNativeDelivery,
    ) -> Result<()> {
        self.write_storage_message(owner, source, StorageWrite::PendingSource(pending))
            .await
    }

    pub(crate) async fn clear_pending_native_source(
        &self,
        owner: &SessionRuntime,
        source: &str,
        pending: PendingNativeDelivery,
    ) -> Result<()> {
        self.write_storage_message(owner, source, StorageWrite::ClearPendingSource(pending))
            .await
    }

    pub(crate) async fn persist_review_feedback_settlement(
        &self,
        owner: &SessionRuntime,
        source: &str,
        settlement: ReviewFeedbackSettlement,
    ) -> Result<()> {
        self.write_storage_message(
            owner,
            source,
            StorageWrite::Review(ReviewCurrentWrite::SaveSettlement(settlement)),
        )
        .await
    }

    pub(crate) async fn clear_review_feedback_settlement(
        &self,
        owner: &SessionRuntime,
        source: &str,
        settlement: ReviewFeedbackSettlement,
    ) -> Result<()> {
        self.write_storage_message(
            owner,
            source,
            StorageWrite::Review(ReviewCurrentWrite::ClearSettlement(settlement)),
        )
        .await
    }

    pub(crate) async fn clear_review_feedback_receipt(
        &self,
        owner: &SessionRuntime,
        target: &str,
        message: ThreadMessage,
        sequence: u64,
    ) -> Result<()> {
        self.write_storage_message(
            owner,
            target,
            StorageWrite::Review(ReviewCurrentWrite::ClearReceipt { message, sequence }),
        )
        .await
    }

    /// All operations use the same installation, attachment and cleanup owner. Recipient and
    /// source-owned markers commit through Current; the review receipt carrier remains source-owned.
    /// The caller must not hold the source/recipient identity gate while joining this.
    async fn apply_storage_write(
        &self,
        owner: &SessionRuntime,
        parent: &str,
        thread: &AgentHost,
        write: &StorageWrite,
        allow_wake: bool,
    ) -> Result<()> {
        owner.attach_close_storage(parent).await?;
        match write {
            StorageWrite::Pending(pending) => {
                super::pending_delivery::complete_pending_native_delivery(
                    self,
                    owner,
                    parent,
                    thread,
                    pending.clone(),
                    allow_wake,
                )
                .await?;
            }
            StorageWrite::PendingSource(pending) => {
                super::pending_delivery::persist_pending_marker(thread, pending).await?;
            }
            StorageWrite::ClearPendingSource(pending) => {
                super::pending_delivery::clear_pending_marker(thread, pending).await?;
            }
            StorageWrite::Review(write) => write.apply(thread).await?,
        }
        if !matches!(write, StorageWrite::Pending(_)) {
            self.store
                .conversation_store(parent)
                .await?
                .flush_current(thread.runtime_epoch())
                .await?;
        }
        Ok::<_, anyhow::Error>(())
    }

    async fn write_storage_message(
        &self,
        owner: &SessionRuntime,
        parent: &str,
        write: StorageWrite,
    ) -> Result<()> {
        loop {
            let changed = owner.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let operation = owner.agent_operation(parent).await;
            let recipient = owner
                .0
                .select_report_recipient(parent, !matches!(write, StorageWrite::Pending(_)))?;
            let (thread, temporary, allow_wake) = match recipient {
                ReportRecipient::Preparing => {
                    // reserve() precedes the activation worker's identity permit. Waiting with
                    // that permit held would prevent the worker from ever publishing its result.
                    drop(operation);
                    changed.await;
                    continue;
                }
                ReportRecipient::Release(incarnation) => {
                    owner.release_report_receiver(parent, &incarnation).await?;
                    continue;
                }
                ReportRecipient::Borrowed { thread, wake } => (thread, None, wake),
                ReportRecipient::Temporary(thread, incarnation) => {
                    (thread, Some(incarnation), false)
                }
                ReportRecipient::Cold(purpose) => {
                    if purpose == EntryPurpose::CloseStorage {
                        // Replacing an ended final-close core must first join its retained binding.
                        // A cancelled replacement leaves that same binding available for retry.
                        if owner.close_storage_binding(parent)?.is_some() {
                            owner.close_storage_core(parent).await?;
                        }
                        owner.drain_observation(parent).await?;
                        owner.join_close_storage(parent).await?;
                    }
                    let record = self.product.record(parent)?;
                    let current =
                        crate::studio::thread_factory::recovery::load_current_for_recovery(
                            &self.store,
                            &record,
                        )
                        .await?
                        .context("report recipient has no saved current")?;
                    let installed =
                        match owner.install_storage_only_member(&record, current, purpose) {
                            Ok(thread) => thread,
                            Err(ThreadAssemblyError::Preparing(_)) => {
                                drop(operation);
                                changed.await;
                                continue;
                            }
                            Err(error) => return Err(error.into()),
                        };
                    (installed.thread, installed.report_receiver, false)
                }
            };
            let delivery = self
                .apply_storage_write(owner, parent, &thread, &write, allow_wake)
                .await;
            let cleanup = match temporary {
                Some(incarnation) => owner
                    .release_report_receiver(parent, &incarnation)
                    .await
                    .map_err(anyhow::Error::from),
                None => Ok(()),
            };
            return match (delivery, cleanup) {
                (Ok(()), Ok(())) => Ok(()),
                (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
                (Err(delivery), Err(cleanup)) => {
                    Err(ReportReceiverFailure { delivery, cleanup }.into())
                }
            };
        }
    }
}

#[cfg(test)]
#[path = "report_receiver/storage_report_tests.rs"]
mod storage_report_tests;
