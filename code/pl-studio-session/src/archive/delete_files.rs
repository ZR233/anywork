//! Original per-target durable fences; the host owns only physical file operations.
use crate::archive::{
    ArchiveDomain,
    journal::{ArchiveLeaseValidator, ArchiveScope},
};
use crate::session_service::{DeleteHost, unresolved_removal};
use anyhow::{Context, Result, ensure};
use pl_studio_storage::thread_delete::ThreadDeleteOperation;
use pl_studio_storage::thread_preparation::PreparationBinding;
use pl_tool::workspace::{SessionFiles, SessionTempBackend, path_safety};

impl<V: ArchiveLeaseValidator> ArchiveDomain<'_, V> {
    pub(crate) async fn delete_execution_session(
        &self,
        operation: &mut ThreadDeleteOperation,
        index: usize,
        host: &impl DeleteHost,
    ) -> Result<()> {
        let member = operation.members[index].clone();
        if let PreparationBinding::Bound { identity } = &member.execution
            && let Some(backend) = host.execution_files(identity).await?
        {
            self.remove_bound_execution_session(operation, index, backend)
                .await?;
        }
        let mut completed = operation.clone();
        completed.members[index].execution_deleted = true;
        completed.changed()?;
        self.store.save_thread_delete(&completed).await?;
        *operation = completed;
        Ok(())
    }

    async fn remove_bound_execution_session(
        &self,
        operation: &mut ThreadDeleteOperation,
        index: usize,
        backend: SessionTempBackend,
    ) -> Result<()> {
        let files = SessionFiles::new(&operation.members[index].identity.thread_id);
        if operation.members[index].execution_removal_started {
            ensure!(
                !backend.session_exists(&files).await?,
                unresolved_removal("执行端目录")
            );
            return Ok(());
        }
        let mut intent = operation.clone();
        intent.members[index].execution_removal_started = true;
        intent.changed()?;
        self.store.save_thread_delete(&intent).await?;
        *operation = intent;
        if let Err(error) = backend.remove_session(&files).await {
            if error.definitely_not_started() {
                operation.members[index].execution_removal_started = false;
                operation.changed()?;
                self.store.save_thread_delete(operation).await?;
            }
            return Err(error.into());
        }
        Ok(())
    }

    pub(crate) async fn delete_host_execution(
        &self,
        operation: &mut ThreadDeleteOperation,
        index: usize,
        host: &impl DeleteHost,
    ) -> Result<()> {
        use pl_studio_storage::host_execution::{directory_exists, removal_may_have_started};
        let member = operation.members[index].clone();
        let entry = member
            .host_execution
            .as_ref()
            .context("missing host execution cleanup entry")?
            .clone();
        let paths = self.store.paths();
        entry.require_root(&paths.host_execution_workspace(
            &member.identity.workspace_id,
            &member.identity.thread_id,
        )?)?;
        let allocation_id = entry.allocation_id.clone();
        if entry.cleaned
            && let Some(id) = &allocation_id
            && let Some(owner) = self
                .store
                .host_execution()
                .host_execution_allocation(&member.identity.thread_id)
                .await?
            && owner.identity == member.identity
            && owner.allocation_id == *id
            && owner.removed
        {
            return Ok(());
        }
        let exists = self
            .store
            .host_execution()
            .verify_host_execution_allocation(
                &member.identity,
                &entry.root,
                entry.allocation_id.as_deref(),
            )
            .await?;
        let mut operation_id = entry.temp_operation_id.clone();
        if entry
            .archive_temp_intent
            .as_ref()
            .is_some_and(|intent| intent.removal_started && !intent.cleaned)
            && let Some(id) = &allocation_id
        {
            if operation_id.is_none() {
                let new_id = pl_studio_protocol::new_id("host-temp-removal");
                let mut retained = operation.clone();
                retained.members[index]
                    .host_execution
                    .as_mut()
                    .expect("host duty")
                    .temp_operation_id = Some(new_id.clone());
                retained.changed()?;
                self.store.save_thread_delete(&retained).await?;
                *operation = retained;
                operation_id = Some(new_id);
            }
            self.store
                .host_execution()
                .retain_host_temp_removal(
                    &member.identity.thread_id,
                    id,
                    operation_id
                        .as_deref()
                        .expect("retained operation identity"),
                )
                .await?;
        }
        if let Some(id) = &allocation_id {
            self.store
                .host_execution()
                .reconcile_absent_host_temp(&member.identity.thread_id, id)
                .await?;
        }
        let settled = if let (Some(id), Some(operation_id)) = (&allocation_id, &operation_id) {
            self.store
                .host_execution()
                .host_temp_removals(&member.identity.thread_id, id)
                .await?
                .get(operation_id)
                == Some(&pl_studio_storage::host_execution::HostTempRemovalState::Settled)
        } else {
            false
        };
        if exists {
            // A legacy/undecodable predecessor cannot prove that a smaller removal settled.
            // Keep the strict read local to the independent domain that needs this evidence.
            self.thread_archive(&ArchiveScope::Thread(member.identity.root_id.clone()))
                .await?;
            self.thread_archive(&ArchiveScope::Workspace(
                member.identity.workspace_id.clone(),
            ))
            .await?;
            ensure!(
                entry.archive_temp_intent.is_some(),
                "host deletion lacks original archive temp progress; existing root preserved"
            );
        }
        if entry
            .archive_temp_intent
            .as_ref()
            .is_some_and(|intent| intent.removal_started && !intent.cleaned)
        {
            let temp = entry
                .root
                .join(SessionFiles::flat(&member.identity.thread_id).temp());
            ensure!(
                settled || !exists || !directory_exists(paths.home(), &temp).await?,
                "original archive temp removal is unresolved; host root and replacement preserved"
            );
            // The original temp is absent. Persist its reconciliation before a larger effect.
            let mut reconciled = operation.clone();
            reconciled.members[index]
                .host_execution
                .as_mut()
                .expect("frozen host duty")
                .archive_temp_intent
                .as_mut()
                .expect("original archive intent")
                .cleaned = true;
            reconciled.changed()?;
            self.store.save_thread_delete(&reconciled).await?;
            *operation = reconciled;
        }
        if exists {
            ensure!(!entry.removal_started, unresolved_removal("宿主执行域目录"));
            let mut intent = operation.clone();
            intent.members[index]
                .host_execution
                .as_mut()
                .expect("frozen journal entry")
                .removal_started = true;
            intent.changed()?;
            self.store.save_thread_delete(&intent).await?;
            *operation = intent;
            self.store
                .host_execution()
                .begin_host_root_removal(
                    &member.identity.thread_id,
                    allocation_id
                        .as_deref()
                        .context("host root removal has no allocation identity")?,
                )
                .await?;
            if let Err(error) = host.remove_host_directory(paths.home(), &entry.root).await {
                if !removal_may_have_started(&error) {
                    let mut refused = operation.clone();
                    refused.members[index]
                        .host_execution
                        .as_mut()
                        .expect("frozen journal entry")
                        .removal_started = false;
                    refused.changed()?;
                    self.store.save_thread_delete(&refused).await?;
                    *operation = refused;
                }
                return Err(error.into());
            }
        }
        let mut completed = operation.clone();
        completed.members[index]
            .host_execution
            .as_mut()
            .expect("frozen journal entry")
            .cleaned = true;
        completed.changed()?;
        self.store.save_thread_delete(&completed).await?;
        *operation = completed;
        if let Some(id) = &allocation_id {
            self.store
                .host_execution()
                .confirm_host_root_removal(&member.identity.thread_id, id)
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn delete_host_session(
        &self,
        operation: &mut ThreadDeleteOperation,
        index: usize,
        host: &impl DeleteHost,
    ) -> Result<()> {
        let member = operation.members[index].clone();
        let current = self
            .store
            .session_paths(&member.identity.workspace_id, &member.identity.thread_id)?;
        ensure!(
            current.root() == member.host_session,
            "delete host session binding changed"
        );
        if member.host_removal_started {
            ensure!(
                !host.host_session_exists(&member.host_session).await?,
                unresolved_removal("宿主会话目录")
            );
        } else {
            let mut intent = operation.clone();
            intent.members[index].host_removal_started = true;
            intent.changed()?;
            self.store.save_thread_delete(&intent).await?;
            *operation = intent;
            let anchor = member
                .host_session
                .ancestors()
                .last()
                .context("delete host path has no root")?;
            if let Err(error) = host
                .remove_host_directory(anchor, &member.host_session)
                .await
            {
                let absent = matches!(&error, path_safety::PathSafetyError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound);
                if !absent {
                    let started = matches!(
                        &error,
                        path_safety::PathSafetyError::Io {
                            removal_started: true,
                            ..
                        }
                    );
                    if !started {
                        operation.members[index].host_removal_started = false;
                        operation.changed()?;
                        self.store.save_thread_delete(operation).await?;
                    }
                    return Err(error.into());
                }
            }
        }
        self.store.forget_resources_at(&current.resources_dir());
        let mut completed = operation.clone();
        completed.members[index].host_deleted = true;
        completed.changed()?;
        self.store.save_thread_delete(&completed).await?;
        *operation = completed;
        Ok(())
    }
}
