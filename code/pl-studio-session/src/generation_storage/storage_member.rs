//! Registry commands for retained storage-only members; no model or tools are installed here.
use std::sync::Arc;

use any_agent::{
    Agent,
    thread::{AgentHost, ThreadLifecycle, current::ThreadCurrent},
};
use pl_studio_protocol::{AgentBackendKind, AgentBinding, Thread};

use crate::{
    ThreadAssemblyError, ThreadId,
    close_storage::CloseStorage,
    generation::GenerationRegistry,
    members::{
        AgentInstance, AgentRuntime, EntryPurpose, NativeMemberAttachment, NativeThreadRuntime,
        SessionBackends,
    },
};

pub enum ReportRecipient {
    Preparing,
    Cold(EntryPurpose),
    Borrowed { thread: AgentHost, wake: bool },
    Temporary(AgentHost, Arc<()>),
    Release(Arc<()>),
}

/// The installed Core and, for a temporary receiver, its exact cleanup identity.
pub struct StorageOnlyMember {
    pub thread: AgentHost,
    pub report_receiver: Option<Arc<()>>,
}

impl<H, B: SessionBackends> GenerationRegistry<H, B> {
    /// The caller holds this identity's operation permit. A normal activation can reserve before
    /// taking that permit, so adjudicate its reservation and install the retained owner atomically.
    /// Replacing a closed owner additionally requires the caller to have drained its observation
    /// and joined its retained binding; Attached alone is not a release acknowledgement.
    pub fn install_storage_only_member(
        &self,
        record: &Thread,
        current: ThreadCurrent,
        purpose: EntryPurpose,
        new_empty_resources: impl FnOnce() -> Arc<B::NativeCtx>,
    ) -> Result<StorageOnlyMember, ThreadAssemblyError> {
        let product = self
            .state()
            .product
            .clone()
            .ok_or_else(|| ThreadAssemblyError::Identity(record.id.clone()))?;
        let (identity, binding, parent_thread) = product
            .directory
            .agent_execution_identity(&record.id)
            .ok_or_else(|| ThreadAssemblyError::Identity(record.id.clone()))?;
        if &identity.session_id != self.id()
            || parent_thread.as_ref().map(ThreadId::as_str) != record.parent_thread_id.as_deref()
        {
            return Err(ThreadAssemblyError::Identity(record.id.clone()));
        }
        if matches!(binding, AgentBinding::Acp(_)) {
            return Err(ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Acp,
            });
        }
        if current.thread_id != record.id {
            return Err(ThreadAssemblyError::Identity(record.id.clone()));
        }
        let thread = Agent::restore_without_model_with_bus(
            current.clone().into(),
            product.directory.bus().clone(),
        )?
        .host()
        .clone();
        let mut state = self.state();
        if state
            .session
            .activation
            .preparation(&record.id)
            .is_some_and(|preparation| preparation.settlement.is_none())
        {
            return Err(ThreadAssemblyError::Preparing(record.id.clone()));
        }
        if let Some(entry) = state.session.members.get(&record.id)
            && (purpose == EntryPurpose::ReportReceiver
                || entry.native()?.thread.snapshot().lifecycle != ThreadLifecycle::Closed
                || !matches!(
                    entry.native()?.attachment.close_storage.as_ref(),
                    None | Some(CloseStorage::Attached(_))
                        | Some(CloseStorage::Execution { joined: true, .. })
                ))
        {
            return Err(ThreadAssemblyError::Unpublished(record.id.clone()));
        }
        let previous = state.session.members.remove_entry(&record.id);
        let cleanup = previous
            .as_ref()
            .map(|entry| entry.native().map(|native| native.cleanup.clone()))
            .transpose()?
            .unwrap_or_default();
        let incarnation = Arc::new(());
        let inserted = state.session.members.insert_entry(AgentInstance::new(
            identity,
            binding,
            AgentRuntime::Native(Box::new(NativeThreadRuntime {
                attachment: NativeMemberAttachment {
                    resources: previous
                        .as_ref()
                        .and_then(|entry| {
                            let native = entry.native().ok()?;
                            Some(native.attachment.resources.clone())
                        })
                        .unwrap_or_else(new_empty_resources),
                    workspace_usage: previous
                        .as_ref()
                        .and_then(|entry| entry.native().ok()?.attachment.workspace_usage.clone()),
                    close_storage: Some(CloseStorage::Pending {
                        record: Box::new(record.clone()),
                        current: Box::new(current),
                    }),
                },
                purpose,
                published_resources_closed: previous.as_ref().is_some_and(|entry| {
                    entry
                        .native()
                        .is_ok_and(|native| native.published_resources_closed)
                }),
                workspace_disposition: previous
                    .as_ref()
                    .and_then(|entry| entry.native().ok()?.workspace_disposition),
                cleanup,
                execution: any_agent::thread::input::InputDriverOptions {
                    max_model_steps: crate::child_factory::CHILD_MODEL_STEP_LIMIT,
                },
                incarnation: incarnation.clone(),
                parent_id: record.parent_thread_id.clone(),
                ready: false,
                thread: thread.clone(),
            })),
        ));
        if let Err(boxed) = inserted {
            let (rejected, error) = *boxed;
            if let Some(previous) = previous {
                let _ = state.session.members.insert_entry(previous);
            }
            drop(state);
            drop(rejected);
            return Err(error);
        }
        drop(state);
        drop(previous);
        Ok(StorageOnlyMember {
            thread,
            report_receiver: (purpose == EntryPurpose::ReportReceiver).then_some(incarnation),
        })
    }

    /// Mark a durably closing Native member unavailable for new execution before settling its
    /// existing report and close obligations.
    pub fn unpublish_saved_closing_native(&self, id: &str) -> Option<AgentHost> {
        let mut state = self.state();
        let native = state.session.members.native_mut(id)?;
        native.ready = false;
        Some(native.thread.clone())
    }

    pub fn ensure_child_preparation_settled_for_worktree_close(
        &self,
        id: &str,
    ) -> anyhow::Result<()> {
        let state = self.state();
        anyhow::ensure!(
            !(state.session.is_held(id) || state.session.activation.is_failed(id)),
            "child worktree preparation is still settling; wait before closing"
        );
        Ok(())
    }

    pub fn report_receiver_incarnation(&self, id: &str) -> Option<Arc<()>> {
        let state = self.state();
        let native = state.session.members.get(id)?.native().ok()?;
        (native.purpose == EntryPurpose::ReportReceiver).then(|| native.incarnation.clone())
    }

    pub fn report_receiver_is_current(&self, id: &str, incarnation: &Arc<()>) -> bool {
        self.report_receiver_incarnation(id)
            .is_some_and(|current| Arc::ptr_eq(&current, incarnation))
    }

    /// Remove only the exact temporary core whose original storage has already been joined.
    /// A replacement made since the caller began cleanup is never retired.
    pub fn retire_joined_report_receiver(&self, id: &str, incarnation: &Arc<()>) {
        let removed = {
            let mut state = self.state();
            if state.session.members.get(id).is_some_and(|entry| {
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
            self.changed.notify_waiters();
        }
    }

    /// Select the original admitted receiver under the same lock as preparation and close.
    pub fn select_report_recipient(
        &self,
        parent: &str,
        source_write: bool,
    ) -> Result<ReportRecipient, ThreadAssemblyError> {
        let recipient = {
            let state = self.state();
            // Final close rejects new execution but still owns the original
            // admitted report. This private storage write never resumes it.
            let closing_inbox = !source_write
                && (state.session.close.sealed_agents.contains_key(parent)
                    || state.session.close.closing)
                && !state.session.is_unpublished_child(parent)
                && !state.session.activation.is_preparing_child(parent);
            if state
                .session
                .activation
                .preparation(parent)
                .is_some_and(|preparation| preparation.settlement.is_none())
            {
                ReportRecipient::Preparing
            } else {
                match state.session.members.get(parent) {
                    None => ReportRecipient::Cold(EntryPurpose::ReportReceiver),
                    Some(entry) => match entry.native()?.purpose {
                        EntryPurpose::ReportReceiver => {
                            if entry.native()?.thread.snapshot().lifecycle == ThreadLifecycle::Open
                            {
                                ReportRecipient::Temporary(
                                    entry.native()?.thread.clone(),
                                    entry.native()?.incarnation.clone(),
                                )
                            } else {
                                ReportRecipient::Release(entry.native()?.incarnation.clone())
                            }
                        }
                        EntryPurpose::CloseStorage => {
                            if entry.native()?.thread.snapshot().lifecycle
                                == ThreadLifecycle::Closed
                            {
                                ReportRecipient::Cold(EntryPurpose::CloseStorage)
                            } else {
                                ReportRecipient::Borrowed {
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
                            ReportRecipient::Borrowed {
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
                            ReportRecipient::Cold(EntryPurpose::CloseStorage)
                        }
                        EntryPurpose::Execution => {
                            return Err(ThreadAssemblyError::Unpublished(parent.into()));
                        }
                    },
                }
            }
        };
        Ok(recipient)
    }
}
