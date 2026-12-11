//! A cold owner's exact storage binding and one retained AttachCold operation.

use super::{ClosePurpose, EntryPurpose, SessionRuntime, ThreadAssemblyError};
pub(crate) use pl_studio_session::close_storage::wait_with_confirmed_current;
#[cfg(test)]
pub(crate) use pl_studio_session::close_storage::{
    CloseStorage, NativeStorageAttachment, StorageAttachment,
};
use pl_studio_session::{
    close_storage::preparation_storage_error, conversation_store::ProjectionBinding,
};
use std::sync::Arc;

impl SessionRuntime {
    pub(crate) async fn settle_failed_activation(
        &self,
        id: &str,
        workspace: &super::WorkspacePreparationOwner,
    ) -> Result<(), ThreadAssemblyError> {
        use crate::studio::store::thread_preparation::PreparationSave;
        if self.observed_thread(id).is_some() {
            self.close(id).await?;
        }
        self.close_prepared_resources(
            id,
            &crate::session::PreparedResources::Native(workspace.native_resources()),
            crate::thread_assembler::AcpCloseWait::Bounded,
        )
        .await?;
        let services = { self.0.state().host.agent_services.clone() };
        let Some(services) = services else {
            return Ok(());
        };
        let purpose = self.operation_close_purpose(id, ClosePurpose::Preserve);
        let record = if purpose == ClosePurpose::Delete {
            services.store.thread_preparation_for_deletion(id).await
        } else {
            services.store.thread_preparation(id).await
        }
        .map_err(preparation_storage_error)?;
        let Some(record) = record else {
            return Ok(());
        };
        if record.published {
            return Ok(());
        }
        if purpose == ClosePurpose::Preserve
            && record.save == PreparationSave::Unattached
            && !record.stopped
            && record.identity.parent_id.is_none()
            && let Ok(member) = services.factory.directory_member(id)
            && !member.session.archived
            && member.session.workspace_id == record.identity.workspace_id
        {
            let session = services
                .store
                .product()
                .paths()
                .session_paths(&record.identity.workspace_id, id)
                .map_err(preparation_storage_error)?;
            let first_input = session.root().join("first-input.json");
            match tokio::fs::symlink_metadata(first_input).await {
                Ok(metadata) if metadata.is_file() && !metadata.is_symlink() => {
                    // The formal root still owns this preparation for an explicit retry.
                    // Runtime producers have joined above, and no checkpoint was attached.
                    return Ok(());
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(preparation_storage_error(error.into())),
            }
        }
        if purpose == ClosePurpose::Delete || record.save == PreparationSave::Unattached {
            // The stopped factory (including an unwound factory) and its scope have now joined.
            // No unconfirmed core/storage producer remains before the durable stop ACK.
            self.confirm_preparation_close_for_purpose(id, false, purpose)
                .await?;
        } else if !record.stopped {
            return Err(ThreadAssemblyError::Identity(
                "failed activation still owns an unconfirmed checkpoint".into(),
            ));
        }
        let record = services
            .store
            .thread_preparation(id)
            .await
            .map_err(preparation_storage_error)?
            .ok_or_else(|| ThreadAssemblyError::Identity(id.into()))?;
        match purpose {
            ClosePurpose::Preserve => {
                let usage = workspace.take();
                if let Err(error) = services
                    .factory
                    .retire_failed_preparation(&record, usage.as_ref())
                    .await
                {
                    if let Some(usage) = &usage {
                        workspace.retain(usage);
                    }
                    return Err(error);
                }
            }
            ClosePurpose::Delete => services.factory.retire_deleted_preparation(&record).await?,
        }
        drop(workspace.take());
        Ok(())
    }

    /// Cold archive repair is storage-only and retains the normal close binding/ACK owner.
    pub(crate) async fn ensure_archive_storage_owner(
        &self,
        record: &crate::Thread,
    ) -> Result<(), ThreadAssemblyError> {
        let _operation = self.agent_operation(&record.id).await;
        if self.observed_thread(&record.id).is_some() {
            return Ok(());
        }
        let services =
            { self.0.state().host.agent_services.clone() }.ok_or(ThreadAssemblyError::Closed)?;
        if services
            .store
            .thread_preparation(&record.id)
            .await
            .map_err(preparation_storage_error)?
            .is_some_and(|owner| !owner.published)
        {
            return Err(ThreadAssemblyError::Identity(
                "private preparation requires its original storage receipt, not a cold owner"
                    .into(),
            ));
        }
        // A cold descendant may still use a supported old history format even when the root
        // was already opened. Prepare its storage through the shared recovery boundary before
        // decoding a complete current document; no model, tools or execution identity are restored.
        let current = crate::studio::thread_factory::recovery::load_current_for_recovery(
            &services.store,
            record,
        )
        .await
        .map_err(preparation_storage_error)?
        .ok_or_else(|| {
            ThreadAssemblyError::Identity(format!(
                "archive current is unconfirmed for {}",
                record.id
            ))
        })?;
        self.install_storage_only_member(record, current, EntryPurpose::CloseStorage)?;
        Ok(())
    }

    /// Cold owners have no live tools. Allocate the Runtime's empty resource slots only when
    /// the registry cannot inherit the exact physical scope from the previous storage owner.
    pub(super) fn install_storage_only_member(
        &self,
        record: &crate::Thread,
        current: any_agent::thread::current::ThreadCurrent,
        purpose: EntryPurpose,
    ) -> Result<pl_studio_session::generation_storage::StorageOnlyMember, ThreadAssemblyError> {
        self.0
            .install_storage_only_member(record, current, purpose, || {
                std::sync::Arc::new(crate::session::NativeResources::default())
            })
    }

    pub(crate) async fn confirm_preparation_close_for_purpose(
        &self,
        id: &str,
        retired: bool,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        self.0
            .confirm_preparation_closure(id, retired, purpose)
            .await
    }

    /// The caller holds this identity's operation permit. Register the one shared operation
    /// before polling it: cancellation only drops a waiter, not AttachCold or its real result.
    pub(crate) async fn attach_close_storage(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        self.attach_close_storage_for_purpose(id, ClosePurpose::Preserve)
            .await
    }

    pub(crate) async fn attach_close_storage_for_purpose(
        &self,
        id: &str,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        self.0
            .attach_close_storage_for_purpose(id, purpose, |record, current| {
                let services = self.0.state().host.agent_services.clone();
                Box::pin(async move {
                    let services = services.ok_or(ThreadAssemblyError::Closed)?;
                    services.factory.child_close_storage(record, current).await
                })
            })
            .await
    }

    pub(crate) fn projection_storage_binding(
        &self,
        id: &str,
    ) -> Result<Option<Arc<ProjectionBinding>>, ThreadAssemblyError> {
        self.0.projection_storage_binding(id)
    }

    pub(crate) fn close_storage_binding(
        &self,
        id: &str,
    ) -> Result<Option<Arc<ProjectionBinding>>, ThreadAssemblyError> {
        self.0.close_storage_binding(id)
    }

    pub(crate) fn retained_close_storage_binding(
        &self,
        id: &str,
    ) -> Option<Arc<ProjectionBinding>> {
        self.0.retained_close_storage_binding(id)
    }

    pub(crate) async fn close_storage_core(
        &self,
        id: &str,
    ) -> Result<Arc<ProjectionBinding>, ThreadAssemblyError> {
        self.attach_close_storage(id).await?;
        self.0.join_close_only_core(id).await
    }

    pub(crate) async fn join_close_storage(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        self.join_close_storage_for_purpose(id, ClosePurpose::Preserve)
            .await
    }

    pub(crate) async fn join_close_storage_for_purpose(
        &self,
        id: &str,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        if purpose == ClosePurpose::Delete {
            // Await the retained operation (including a seal rejection) before asking its
            // exact writer owner to enter actual deletion shutdown.
            self.attach_close_storage_for_purpose(id, purpose).await?;
        }
        self.0.join_close_storage_for_purpose(id, purpose).await
    }
}
