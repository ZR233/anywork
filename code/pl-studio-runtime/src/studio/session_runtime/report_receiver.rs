//! Temporary, storage-only report reception shares the ordinary identity/Entry owner.
use super::review_delivery::ReviewDeliveryFactExt;
use super::{
    EntryPurpose, SessionRuntime, ThreadAssemblyError,
    agent_review::{ReviewFeedbackSettlement, review_feedback_receipt_extension_id},
    owner::StudioSessionOwner,
    pending_delivery::PendingNativeDelivery,
};
use any_agent::thread::{AgentHost, ThreadLifecycle, inbox::ThreadMessage};
use anyhow::{Context, Result};
use std::sync::Arc;

enum Recipient {
    Preparing,
    Cold(EntryPurpose),
    Borrowed { thread: AgentHost, wake: bool },
    Temporary(AgentHost, Arc<()>),
    Release(Arc<()>),
}

enum StorageWrite {
    Pending(PendingNativeDelivery),
    PendingSource(PendingNativeDelivery),
    ClearPendingSource(PendingNativeDelivery),
    ReviewSettlement(ReviewFeedbackSettlement),
    ClearReviewSettlement(ReviewFeedbackSettlement),
    ClearReviewReceipt {
        message: ThreadMessage,
        sequence: u64,
    },
    ReviewDelivery(super::review_delivery::ReviewDeliveryFact),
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
        let incarnation = self
            .0
            .state()
            .session
            .members
            .entries
            .get(id)
            .and_then(|entry| {
                (entry.native().ok()?.purpose == EntryPurpose::ReportReceiver)
                    .then_some(entry.native().ok()?.incarnation.clone())
            });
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
        let retained = self
            .0
            .state()
            .session
            .members
            .entries
            .get(id)
            .is_some_and(|entry| {
                entry.native().is_ok_and(|native| {
                    native.purpose == EntryPurpose::ReportReceiver
                        && Arc::ptr_eq(&native.incarnation, incarnation)
                })
            });
        if !retained {
            return Ok(());
        }
        // Initialization/attachment stays retained across cancellation. Closing a core before
        // attachment succeeded would strand the pending sink on an unattachable, closed core.
        self.close_storage_core(id).await?;
        self.drain_observation(id).await?;
        // The recipient's accepted marker and its cleanup live in Current. Joining History alone
        // neither saves that cleanup nor releases the original Current writer and capture owner.
        self.join_close_storage(id).await?;
        let removed = {
            let mut state = self.0.state();
            if state.session.members.entries.get(id).is_some_and(|entry| {
                entry.native().is_ok_and(|native| {
                    native.purpose == EntryPurpose::ReportReceiver
                        && Arc::ptr_eq(&native.incarnation, incarnation)
                })
            }) {
                state.session.members.remove_entry(id)
            } else {
                None
            }
        };
        if removed.is_some() {
            drop(removed);
            self.0.changed.notify_waiters();
        }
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
        self.write_storage_message(owner, source, StorageWrite::ReviewDelivery(fact))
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
        self.write_storage_message(owner, source, StorageWrite::ReviewSettlement(settlement))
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
            StorageWrite::ClearReviewSettlement(settlement),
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
            StorageWrite::ClearReviewReceipt { message, sequence },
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
            StorageWrite::ReviewSettlement(settlement) => {
                use any_agent::thread::extensions::ExtensionMutation;
                let extension_id = settlement.extension_id();
                if !thread.snapshot().extensions.contains_key(&extension_id) {
                    thread
                        .mutate_extensions(vec![ExtensionMutation::Put {
                            id: extension_id.clone(),
                            expected_revision: None,
                            payload: settlement.encode()?,
                        }])
                        .await?;
                }
                let saved = thread
                    .snapshot()
                    .extensions
                    .get(&extension_id)
                    .map(|record| ReviewFeedbackSettlement::decode(&extension_id, &record.payload))
                    .transpose()?
                    .context("review feedback settlement was not committed")?;
                anyhow::ensure!(
                    saved == *settlement,
                    "review feedback settlement conflicts with its Current marker"
                );
            }
            StorageWrite::ClearReviewSettlement(settlement) => {
                use any_agent::thread::extensions::ExtensionMutation;
                let extension_id = settlement.extension_id();
                if let Some(record) = thread.snapshot().extensions.get(&extension_id).cloned() {
                    let saved = ReviewFeedbackSettlement::decode(&extension_id, &record.payload)?;
                    anyhow::ensure!(
                        saved == *settlement,
                        "review feedback settlement changed before cleanup"
                    );
                    thread
                        .mutate_extensions(vec![ExtensionMutation::Delete {
                            id: extension_id,
                            expected_revision: record.revision,
                        }])
                        .await?;
                }
            }
            StorageWrite::ClearReviewReceipt { message, sequence } => {
                use any_agent::thread::extensions::ExtensionMutation;
                let extension_id = review_feedback_receipt_extension_id(&message.id);
                if let Some(record) = thread.snapshot().extensions.get(&extension_id).cloned() {
                    let receipt = any_agent::thread::inbox::message_receipt(
                        &thread.snapshot(),
                        &extension_id,
                        message,
                    )?
                    .context("review feedback receipt extension is unreadable")?;
                    anyhow::ensure!(
                        receipt.sequence == *sequence,
                        "review feedback receipt changed before cleanup"
                    );
                    thread
                        .mutate_extensions(vec![ExtensionMutation::Delete {
                            id: extension_id,
                            expected_revision: record.revision,
                        }])
                        .await?;
                }
            }
            StorageWrite::ReviewDelivery(fact) => {
                use any_agent::thread::extensions::ExtensionMutation;
                let extension_id = fact.extension_id();
                if !thread.snapshot().extensions.contains_key(&extension_id) {
                    thread
                        .mutate_extensions(vec![ExtensionMutation::Put {
                            id: extension_id.clone(),
                            expected_revision: None,
                            payload: fact.encode()?,
                        }])
                        .await?;
                }
                let saved = thread
                    .snapshot()
                    .extensions
                    .get(&extension_id)
                    .map(|record| {
                        super::review_delivery::ReviewDeliveryFact::decode(&record.payload)
                    })
                    .transpose()?
                    .context("review delivery CAS has no current carrier")?;
                anyhow::ensure!(
                    saved.message.digest() == fact.message.digest(),
                    "review delivery identity conflicts with its current carrier"
                );
                if let Some(record) = thread.snapshot().extensions.get(&extension_id) {
                    let carrier =
                        super::review_delivery::ReviewDeliveryFact::decode(&record.payload)?;
                    anyhow::ensure!(
                        carrier.message.digest() == saved.message.digest(),
                        "review delivery carrier conflicts with durable original"
                    );
                    thread
                        .mutate_extensions(vec![ExtensionMutation::Delete {
                            id: extension_id,
                            expected_revision: record.revision,
                        }])
                        .await?;
                }
            }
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
            let recipient = {
                let state = owner.0.state();
                // Final close rejects new execution but still owns the original
                // admitted report. This private storage write never resumes it.
                let closing_inbox = matches!(write, StorageWrite::Pending(_))
                    && (state.session.close.sealed_agents.contains_key(parent)
                        || state.session.close.closing)
                    && !state.session.is_unpublished_child(parent)
                    && !state.session.activation.is_preparing_child(parent);
                let source_write = !matches!(write, StorageWrite::Pending(_));
                if state
                    .session
                    .activation
                    .preparation(parent)
                    .is_some_and(|preparation| preparation.settlement.is_none())
                {
                    Recipient::Preparing
                } else {
                    match state.session.members.entries.get(parent) {
                        None => Recipient::Cold(EntryPurpose::ReportReceiver),
                        Some(entry) => match entry.native()?.purpose {
                            EntryPurpose::ReportReceiver => {
                                if entry.native()?.thread.snapshot().lifecycle
                                    == ThreadLifecycle::Open
                                {
                                    Recipient::Temporary(
                                        entry.native()?.thread.clone(),
                                        entry.native()?.incarnation.clone(),
                                    )
                                } else {
                                    Recipient::Release(entry.native()?.incarnation.clone())
                                }
                            }
                            EntryPurpose::CloseStorage => {
                                if entry.native()?.thread.snapshot().lifecycle
                                    == ThreadLifecycle::Closed
                                {
                                    Recipient::Cold(EntryPurpose::CloseStorage)
                                } else {
                                    Recipient::Borrowed {
                                        thread: entry.native()?.thread.clone(),
                                        wake: false,
                                    }
                                }
                            }
                            EntryPurpose::Execution
                                if (entry.native()?.ready || closing_inbox || source_write)
                                    && entry.native()?.thread.snapshot().lifecycle
                                        == ThreadLifecycle::Open =>
                            {
                                Recipient::Borrowed {
                                    thread: entry.native()?.thread.clone(),
                                    // Readiness gates publication and model admission, not this
                                    // wake: the wake only advances the accepted-message watermark,
                                    // and `any-agent` refuses to start a model step across that
                                    // boundary. Skipping it here would leave the report accepted
                                    // but silent while its child lease is settled.
                                    wake: !closing_inbox,
                                }
                            }
                            EntryPurpose::Execution
                                if source_write
                                    && entry.native()?.thread.snapshot().lifecycle
                                        == ThreadLifecycle::Closed =>
                            {
                                Recipient::Cold(EntryPurpose::CloseStorage)
                            }
                            EntryPurpose::Execution => {
                                return Err(ThreadAssemblyError::Unpublished(parent.into()).into());
                            }
                        },
                    }
                }
            };
            let (thread, temporary, allow_wake) = match recipient {
                Recipient::Preparing => {
                    // reserve() precedes the activation worker's identity permit. Waiting with
                    // that permit held would prevent the worker from ever publishing its result.
                    drop(operation);
                    changed.await;
                    continue;
                }
                Recipient::Release(incarnation) => {
                    owner.release_report_receiver(parent, &incarnation).await?;
                    continue;
                }
                Recipient::Borrowed { thread, wake } => (thread, None, wake),
                Recipient::Temporary(thread, incarnation) => (thread, Some(incarnation), false),
                Recipient::Cold(purpose) => {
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
                    let thread = match self.install_storage_owner(owner, &record, current, purpose)
                    {
                        Ok(thread) => thread,
                        Err(ThreadAssemblyError::Preparing(_)) => {
                            drop(operation);
                            changed.await;
                            continue;
                        }
                        Err(error) => return Err(error.into()),
                    };
                    let incarnation = (purpose == EntryPurpose::ReportReceiver).then_some(
                        owner.0.state().session.members.entries[parent]
                            .native()?
                            .incarnation
                            .clone(),
                    );
                    (thread, incarnation, false)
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
