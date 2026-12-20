//! Retained unpublished owner and workspace retirement; physical removal is injected.
use crate::{
    ThreadAssemblyError,
    native_resources::CleanupGate,
    session_data_error::adapt_preparation_error,
    session_state::NativePreparationHost,
    workspace_preparation::{WorkspacePreparationOwner, WorkspaceUsageLease},
};
use futures::future::BoxFuture;
use pl_studio_storage::{
    ClosePurpose, studio_store::StudioStorage, thread_preparation::PreparationDisposition,
};
use pl_tool::collaboration::thread::WorkspaceRelease;
use std::{
    fmt,
    future::Future,
    sync::{Arc, Mutex, PoisonError},
};

type PhysicalRelease = dyn for<'a> Fn(
        &'a str,
        Option<&'a WorkspaceUsageLease>,
        WorkspaceRelease,
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>>
    + Send
    + Sync;

type DisposalTask = tokio::task::JoinHandle<Result<(), ThreadAssemblyError>>;

pub struct UnpublishedChild<N: NativePreparationHost> {
    pub workspace: WorkspacePreparationOwner<N>,
    pub parent: String,
    release: Arc<PhysicalRelease>,
    cleanup: Arc<CleanupGate>,
    disposal: Arc<tokio::sync::Mutex<Option<DisposalTask>>>,
    retirement: Arc<Mutex<Option<WorkspaceRelease>>>,
}

impl<N: NativePreparationHost> Clone for UnpublishedChild<N> {
    fn clone(&self) -> Self {
        Self {
            workspace: self.workspace.clone(),
            parent: self.parent.clone(),
            release: Arc::clone(&self.release),
            cleanup: Arc::clone(&self.cleanup),
            disposal: Arc::clone(&self.disposal),
            retirement: Arc::clone(&self.retirement),
        }
    }
}

impl<N: NativePreparationHost> fmt::Debug for UnpublishedChild<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnpublishedChild")
            .field("parent", &self.parent)
            .finish_non_exhaustive()
    }
}

impl<N: NativePreparationHost> UnpublishedChild<N> {
    pub fn new(
        parent: String,
        workspace: WorkspacePreparationOwner<N>,
        release: impl for<'a> Fn(
            &'a str,
            Option<&'a WorkspaceUsageLease>,
            WorkspaceRelease,
        ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            parent,
            workspace,
            release: Arc::new(release),
            cleanup: Default::default(),
            disposal: Default::default(),
            retirement: Default::default(),
        }
    }

    /// Called while the generation lock serializes archive sealing with cleanup admission.
    pub fn is_cleanup_selected(&self) -> bool {
        *self
            .retirement
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            == Some(WorkspaceRelease::Cleanup)
    }

    /// The archive admission checks every selected child before promoting any of them.
    pub fn retain_for_archive(&self) {
        *self
            .retirement
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(WorkspaceRelease::Preserve);
    }

    /// Select a disposition under that same generation lock, before the asynchronous write.
    pub fn admit_retirement(&self) -> WorkspaceRelease {
        let mut slot = self
            .retirement
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *slot.get_or_insert(WorkspaceRelease::Cleanup)
    }

    fn retain_failed_retirement(&self, disposition: WorkspaceRelease) {
        if disposition == WorkspaceRelease::Cleanup {
            *self
                .retirement
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = None;
        }
    }

    /// Cancelling an observer of cleanup does not cancel the original disposal.
    pub async fn join_disposal(
        &self,
        dispose: impl Future<Output = Result<(), ThreadAssemblyError>> + Send + 'static,
    ) -> Result<(), ThreadAssemblyError> {
        let _cleanup = self.cleanup.acquire().await;
        let mut task = self.disposal.lock().await;
        let task_ref = task.get_or_insert_with(|| tokio::spawn(dispose));
        let result = task_ref.await;
        task.take();
        result.map_err(|source| ThreadAssemblyError::Resource {
            operation: "join unpublished workspace cleanup",
            source: Box::new(source),
        })?
    }

    /// The original Core and preparation producers must already have stopped.
    pub async fn confirm_stopped<'a>(
        id: &'a str,
        storage: Option<&'a StudioStorage>,
        purpose: ClosePurpose,
    ) -> Result<Option<UnpublishedRetirement<'a>>, ThreadAssemblyError> {
        let Some(storage) = storage else {
            return Ok(None);
        };
        let record = match purpose {
            ClosePurpose::Delete => storage.thread_preparation_for_deletion(id).await,
            ClosePurpose::Preserve => storage
                .thread_preparation(id)
                .await
                .map_err(adapt_preparation_error),
        }
        .map_err(retirement_error)?;
        if record.is_none() {
            return Ok(None);
        }
        match purpose {
            ClosePurpose::Delete => storage.confirm_preparation_stop_for_deletion(id).await,
            ClosePurpose::Preserve => storage
                .confirm_preparation_stop(id)
                .await
                .map_err(adapt_preparation_error),
        }
        .map_err(retirement_error)?;
        Ok(Some(UnpublishedRetirement { id, storage }))
    }

    /// Persist the selection before calling the physical release. A failure restores the
    /// original lease to this owner. Only a completed retirement releases its obligation.
    pub async fn retire_workspace(
        &self,
        id: &str,
        disposition: WorkspaceRelease,
        stopped: Option<UnpublishedRetirement<'_>>,
    ) -> Result<Option<WorkspaceUsageLease>, ThreadAssemblyError> {
        if let Some(stop) = &stopped {
            let stored = match disposition {
                WorkspaceRelease::Preserve => PreparationDisposition::ArchivePreserve,
                WorkspaceRelease::Cleanup => PreparationDisposition::Remove,
            };
            if let Err(error) = stop
                .storage
                .set_preparation_disposition(stop.id, stored)
                .await
            {
                self.retain_failed_retirement(disposition);
                return Err(retirement_error(adapt_preparation_error(error)));
            }
        }
        let usage = self.workspace.take();
        if let Err(error) = (self.release)(id, usage.as_ref(), disposition).await {
            if let Some(usage) = &usage {
                self.workspace.retain(usage);
            }
            self.retain_failed_retirement(disposition);
            return Err(error);
        }
        if let Some(stop) = stopped {
            stop.storage
                .confirm_preparation_retirement(stop.id)
                .await
                .map_err(adapt_preparation_error)
                .map_err(retirement_error)?;
        }
        // Release it after the registry has retired the unpublished owner.
        Ok(usage)
    }
}

pub struct UnpublishedRetirement<'a> {
    id: &'a str,
    storage: &'a StudioStorage,
}

fn retirement_error(source: anyhow::Error) -> ThreadAssemblyError {
    ThreadAssemblyError::Resource {
        operation: "confirm private preparation retirement",
        source: source.into_boxed_dyn_error(),
    }
}
