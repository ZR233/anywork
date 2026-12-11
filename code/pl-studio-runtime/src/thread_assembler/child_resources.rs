//! Retained unpublished product resources and serialized cleanup outside registry locks.
use super::{ThreadAssemblyError, children::ChildFactory};
use std::sync::Arc;

pub use pl_studio_session::workspace_preparation::WorkspacePreparationOwner;

pub(crate) fn new_workspace_preparation() -> WorkspacePreparationOwner {
    WorkspacePreparationOwner::new(Arc::new(crate::session::NativeResources::default()))
}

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
impl super::SessionRuntime {
    pub(crate) fn bind_workspace_preparation(
        &self,
        workspace: &WorkspacePreparationOwner,
        id: &str,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<(), ThreadAssemblyError> {
        let registry = Arc::downgrade(&self.0);
        let member = id.to_owned();
        let cancellation = cancellation.clone();
        workspace.install_binding_gate(id, move |handoff| {
            let registry = registry.upgrade().ok_or(ThreadAssemblyError::Closed)?;
            let state = registry.state();
            state
                .session
                .require_workspace_binding(&member, &cancellation)?;
            handoff()
        })
    }
}

use pl_studio_session::unpublished_child::UnpublishedChild;

pub(crate) fn unpublished_child(
    parent: String,
    workspace: WorkspacePreparationOwner,
    factory: ChildFactory,
) -> UnpublishedChild {
    UnpublishedChild::new(parent, workspace, move |id, usage, disposition| {
        let factory = factory.clone();
        Box::pin(async move { factory.discard_unpublished(id, usage, disposition).await })
    })
}

impl super::SessionRuntime {
    pub(crate) fn publish_child_resources(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        let mut state = self.0.state();
        let unpublished = state.session.publish_native_child(id)?;
        if let Some(services) = &state.host.agent_services {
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
        if self.0.state().session.activation.is_preparing_child(id) {
            return Err(ThreadAssemblyError::Preparing(id.into()));
        }
        self.discard_child_resources(id).await
    }

    pub(crate) async fn discard_child_resources(
        &self,
        id: &str,
    ) -> Result<(), ThreadAssemblyError> {
        let pending = self.0.state().session.unpublished_child(id).cloned();
        let Some(pending) = pending else {
            return Ok(());
        };
        let owner = self.clone();
        let id = id.to_owned();
        let resources = pending.clone();
        pending
            .join_disposal(async move { owner.dispose_unpublished(&id, resources).await })
            .await
    }

    async fn dispose_unpublished(
        &self,
        id: &str,
        pending: UnpublishedChild,
    ) -> Result<(), ThreadAssemblyError> {
        if !self.0.state().session.is_unpublished_child(id) {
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
            .session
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
        let services = { self.0.state().host.agent_services.clone() };
        let stopped = UnpublishedChild::confirm_stopped(
            id,
            services.as_ref().map(|services| services.store.product()),
            purpose,
        )
        .await?;
        let disposition = {
            let _state = self.0.state();
            pending.admit_retirement()
        };
        let usage = pending.retire_workspace(id, disposition, stopped).await?;
        let removed = { self.0.state().session.retire_unpublished_child(id) };
        drop(removed);
        drop(usage);
        Ok(())
    }
}

#[cfg(test)]
#[path = "child_resources/unpublished_tests.rs"]
mod unpublished_tests;
