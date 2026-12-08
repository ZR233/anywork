//! Retained unpublished product resources and serialized cleanup outside registry locks.
use super::{ThreadAssemblyError, children::ChildFactory};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

/// The actual preparation/unpublished owner retains its physical use independently of a caller
/// waiting for preparation. A published Entry takes over before this owner is released.
#[derive(Debug, Default)]
struct PreparationResources {
    native: Arc<crate::session::NativeResources>,
    usage: Option<super::WorkspaceUsageLease>,
    admission: Option<PreparationAdmission>,
}
#[derive(Debug, Clone)]
struct PreparationAdmission {
    registry: std::sync::Weak<super::Registry>,
    id: String,
    cancellation: tokio_util::sync::CancellationToken,
}
#[derive(Debug, Clone, Default)]
pub struct WorkspacePreparationOwner(Arc<std::sync::Mutex<PreparationResources>>);

/// Serializes a binding handoff with the original preparation's close admission.
pub(crate) trait WorkspaceBindingAdmission {
    fn with_binding_admission<T>(
        &self,
        id: &str,
        handoff: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<T>;
}

impl WorkspaceBindingAdmission for WorkspacePreparationOwner {
    fn with_binding_admission<T>(
        &self,
        id: &str,
        handoff: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        WorkspacePreparationOwner::with_binding_admission(self, id, handoff)
    }
}
impl WorkspacePreparationOwner {
    pub(crate) fn bind_admission(
        &self,
        assembler: &super::SessionRuntime,
        id: &str,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<(), ThreadAssemblyError> {
        let mut resources = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if resources.admission.is_some() {
            return Err(ThreadAssemblyError::Identity(id.into()));
        }
        resources.admission = Some(PreparationAdmission {
            registry: Arc::downgrade(&assembler.0),
            id: id.into(),
            cancellation: cancellation.clone(),
        });
        Ok(())
    }
    /// Only synchronous, IO-free handoffs may run here. Archive sealing uses this same lock.
    pub(crate) fn with_binding_admission<T>(
        &self,
        id: &str,
        handoff: impl FnOnce() -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        let admission = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .admission
            .clone()
            .ok_or(ThreadAssemblyError::Closed)?;
        if admission.id != id {
            return Err(ThreadAssemblyError::Identity(id.into()).into());
        }
        let registry = admission
            .registry
            .upgrade()
            .ok_or(ThreadAssemblyError::Closed)?;
        let state = registry.state();
        if state.close.closing
            || state.close.sealed_agents.contains_key(id)
            || admission.cancellation.is_cancelled()
            || !(state.activation.creating.contains_key(id)
                || state.activation.preparing_children.contains_key(id)
                || state.activation.unpublished_children.contains_key(id))
        {
            return Err(ThreadAssemblyError::Closed.into());
        }
        handoff()
    }

    pub(crate) fn native_resources(&self) -> Arc<crate::session::NativeResources> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .native
            .clone()
    }
    pub(crate) fn bind_native_resources(&self, native: Arc<crate::session::NativeResources>) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .native = native;
    }
    pub(crate) fn retain(&self, usage: &super::WorkspaceUsageLease) {
        let previous = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .usage
            .replace(usage.clone());
        drop(previous);
    }
    pub(crate) fn take(&self) -> Option<super::WorkspaceUsageLease> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .usage
            .take()
    }
}

#[derive(Debug, Default)]
pub(crate) struct CleanupGate {
    busy: AtomicBool,
    changed: tokio::sync::Notify,
}

pub(crate) struct CleanupPermit(Arc<CleanupGate>);
impl Drop for CleanupPermit {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
        self.0.changed.notify_waiters();
    }
}
impl CleanupGate {
    pub(crate) async fn acquire(self: &Arc<Self>) -> CleanupPermit {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self
                .busy
                .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
                .is_ok()
            {
                return CleanupPermit(self.clone());
            }
            changed.await;
        }
    }
}

type DisposalTask =
    Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<Result<(), ThreadAssemblyError>>>>>;

#[derive(Debug, Clone)]
pub(crate) struct UnpublishedChild {
    pub(crate) retirement:
        Arc<std::sync::Mutex<Option<pl_tool::collaboration::thread::WorkspaceRelease>>>,
    pub(crate) workspace: WorkspacePreparationOwner,
    pub(crate) parent: String,
    pub(crate) factory: ChildFactory,
    pub(crate) cleanup: Arc<CleanupGate>,
    pub(crate) disposal: DisposalTask,
}

impl super::SessionRuntime {
    pub(crate) fn publish_child_resources(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let mut state = self.0.state();
        if state.close.closing
            || state.close.sealed_agents.contains_key(id)
            || state
                .activation
                .preparing_children
                .get(id)
                .is_some_and(|child| child.cancellation.is_cancelled())
        {
            return Err(ThreadAssemblyError::Closed);
        }
        if !state.activation.unpublished_children.contains_key(id) {
            return Err(ThreadAssemblyError::Identity(id.into()));
        }
        let entry = state
            .members
            .entries
            .get_mut(id)
            .ok_or_else(|| ThreadAssemblyError::Identity(id.into()))?;
        if entry.native()?.thread.snapshot().lifecycle != any_agent::thread::ThreadLifecycle::Open {
            return Err(ThreadAssemblyError::Closed);
        }
        entry.native_mut()?.ready = true;
        let unpublished = state.activation.unpublished_children.remove(id);
        if let Some(services) = &state.agent_services {
            services.factory.publish_native_tool_admission(id);
        }
        drop(state);
        drop(unpublished);
        Ok(())
    }

    /// Retries cleanup of a failed, unpublished child without rerunning its factory or tools.
    ///
    /// # Errors
    /// Returns the retained Thread close or product resource cleanup error.
    pub async fn discard_unpublished_child(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        if self
            .0
            .state()
            .activation
            .preparing_children
            .contains_key(id)
        {
            return Err(ThreadAssemblyError::Preparing(id.into()));
        }
        self.discard_child_resources(id).await
    }

    pub(crate) async fn discard_child_resources(
        &self,
        id: &str,
    ) -> Result<(), ThreadAssemblyError> {
        let pending = {
            self.0
                .state()
                .activation
                .unpublished_children
                .get(id)
                .cloned()
        };
        let Some(pending) = pending else {
            return Ok(());
        };
        let _cleanup = pending.cleanup.acquire().await;
        let mut disposal = pending.disposal.lock().await;
        if disposal.is_none() {
            let owner = self.clone();
            let id = id.to_owned();
            let resources = pending.clone();
            *disposal = Some(tokio::spawn(async move {
                owner.dispose_unpublished(&id, resources).await
            }));
        }
        let result = disposal.as_mut().unwrap().await;
        disposal.take();
        result.map_err(|source| ThreadAssemblyError::Resource {
            operation: "join unpublished workspace cleanup",
            source: Box::new(source),
        })?
    }

    async fn dispose_unpublished(
        &self,
        id: &str,
        pending: UnpublishedChild,
    ) -> Result<(), ThreadAssemblyError> {
        if !self
            .0
            .state()
            .activation
            .unpublished_children
            .contains_key(id)
        {
            return Ok(());
        }
        let purpose = if self.review_dispatcher().is_deleting(id) {
            super::ClosePurpose::Delete
        } else {
            super::ClosePurpose::Preserve
        };
        let closing = self
            .0
            .state()
            .members
            .entries
            .get_mut(id)
            .and_then(|entry| {
                let native = entry.native_mut().ok()?;
                native.ready = false;
                Some(native.thread.clone())
            });
        if let Some(thread) = closing {
            drop(self.prepare_close_for_purpose(id, &thread, purpose));
        }
        // This retained disposal task owns only its cleanup gate, not the identity operation
        // permit. close_thread consumes that permit and may release it while joining producers.
        let operation = self.agent_operation(id).await;
        self.close_thread_for_purpose(id, operation, purpose, super::AcpCloseWait::Bounded)
            .await?;
        self.close_prepared_resources(
            id,
            &crate::session::PreparedResources::Native(pending.workspace.native_resources()),
            super::AcpCloseWait::Bounded,
        )
        .await?;
        let services = { self.0.state().agent_services.clone() };
        let has_preparation = if let Some(services) = &services {
            if purpose == super::ClosePurpose::Delete {
                services.store.thread_preparation_for_deletion(id).await
            } else {
                services.store.thread_preparation(id).await
            }
            .map_err(retirement_error)?
            .is_some()
        } else {
            false
        };
        if let Some(services) = &services
            && has_preparation
        {
            if purpose == super::ClosePurpose::Delete {
                services
                    .store
                    .confirm_preparation_stop_for_deletion(id)
                    .await
            } else {
                services.store.confirm_preparation_stop(id).await
            }
            .map_err(retirement_error)?;
        }
        let disposition = {
            let _state = self.0.state();
            let mut retirement = pending
                .retirement
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let disposition =
                retirement.unwrap_or(pl_tool::collaboration::thread::WorkspaceRelease::Cleanup);
            *retirement = Some(disposition);
            disposition
        };
        let retain_disposition = async {
            if let Some(services) = &services
                && has_preparation
            {
                use crate::studio::store::thread_preparation::PreparationDisposition;
                services
                    .store
                    .set_preparation_disposition(
                        id,
                        match disposition {
                            pl_tool::collaboration::thread::WorkspaceRelease::Preserve => {
                                PreparationDisposition::ArchivePreserve
                            }
                            pl_tool::collaboration::thread::WorkspaceRelease::Cleanup => {
                                PreparationDisposition::Remove
                            }
                        },
                    )
                    .await
                    .map_err(retirement_error)?;
            }
            Ok::<(), ThreadAssemblyError>(())
        }
        .await;
        if let Err(error) = retain_disposition {
            if disposition == pl_tool::collaboration::thread::WorkspaceRelease::Cleanup {
                *pending
                    .retirement
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            return Err(error);
        }
        let usage = pending.workspace.take();
        if let Err(error) = pending
            .factory
            .discard_unpublished(id, usage.as_ref(), disposition)
            .await
        {
            if let Some(usage) = &usage {
                pending.workspace.retain(usage);
            }
            if disposition == pl_tool::collaboration::thread::WorkspaceRelease::Cleanup {
                *pending
                    .retirement
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
            return Err(error);
        }
        if let Some(services) = services
            && has_preparation
        {
            services
                .store
                .confirm_preparation_retirement(id)
                .await
                .map_err(retirement_error)?;
        }
        let removed = { self.0.state().activation.unpublished_children.remove(id) };
        drop(removed);
        Ok(())
    }
}

fn retirement_error(source: anyhow::Error) -> ThreadAssemblyError {
    ThreadAssemblyError::Resource {
        operation: "confirm private preparation retirement",
        source: source.into_boxed_dyn_error(),
    }
}

#[cfg(test)]
#[path = "child_resources/unpublished_tests.rs"]
mod unpublished_tests;
