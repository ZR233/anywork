//! The archive worker owns admission, the original binding and every incomplete cleanup step.
use std::path::Path;

use anyhow::{Context, Result, ensure};
use pl_tool::workspace::{SessionFiles, SessionTempBackend, path_safety};

use super::{super::StudioRuntime, archive_host::ArchivePhysical};
use crate::studio::store::host_execution::{
    directory_exists, removal_may_have_started, remove_directory,
};
use crate::studio::{
    records::DirectoryMember,
    store::thread_archive::{
        ArchiveMember, ArchiveScope, HostExecutionCleanup, ThreadArchiveOperation,
    },
    store::thread_preparation::{PreparationIdentity, PreparationSave},
    worktree::worktree_lease::WorkspaceEndpoint,
};
use pl_studio_session::archive::{ArchiveTempTarget, HostTempBinding};

#[cfg(test)]
use crate::studio::worktree::worktree_lease::WorkspaceIdentity;

pub(super) use pl_studio_session::archive::ArchivePurpose;

impl StudioRuntime {
    pub(super) async fn freeze_thread_archive(
        &self,
        scope: ArchiveScope,
        threads: &[DirectoryMember],
        admitted: &[PreparationIdentity],
    ) -> Result<ThreadArchiveOperation> {
        let operation = self
            .freeze_archive_scope(scope, threads, admitted, ArchivePurpose::Preserve)
            .await?;
        self.store.save_thread_archive(&operation).await?;
        Ok(operation)
    }

    #[cfg(test)]
    pub(super) async fn freeze_thread_removal(
        &self,
        scope: ArchiveScope,
        threads: &[DirectoryMember],
        admitted: &[PreparationIdentity],
    ) -> Result<ThreadArchiveOperation> {
        self.freeze_archive_scope(scope, threads, admitted, ArchivePurpose::Delete)
            .await
    }

    // Project archive uses the same durable phases; its application workflow is separate.
    pub(super) async fn archive_save_confirmed(
        &self,
        operation: &mut ThreadArchiveOperation,
    ) -> Result<()> {
        let host = self.archive_host();
        host.domain().archive_save_confirmed(operation).await
    }
    pub(super) async fn retire_private_archive_members(
        &self,
        operation: &mut ThreadArchiveOperation,
    ) -> Result<()> {
        let host = self.archive_host();
        host.domain()
            .retire_private_archive_members(operation, &host)
            .await
    }
    pub(super) async fn clean_archive_temps(
        &self,
        operation: &mut ThreadArchiveOperation,
    ) -> Result<()> {
        let host = self.archive_host();
        host.domain().clean_archive_temps(operation, &host).await
    }
    pub(super) async fn archive_published(
        &self,
        operation: &mut ThreadArchiveOperation,
    ) -> Result<()> {
        let host = self.archive_host();
        host.domain().archive_published(operation).await
    }
}

impl ArchivePhysical {
    pub(super) async fn clean_archive_host_execution(
        &self,
        operation: &mut ThreadArchiveOperation,
        target: ArchiveTempTarget,
    ) -> Result<()> {
        fn journal(
            operation: &mut ThreadArchiveOperation,
            target: ArchiveTempTarget,
        ) -> &mut Option<HostExecutionCleanup> {
            match target {
                ArchiveTempTarget::Public(index) => &mut operation.members[index].host_execution,
                ArchiveTempTarget::Private(index) => {
                    &mut operation.private_members[index].host_execution
                }
            }
        }
        let identity = match target {
            ArchiveTempTarget::Public(index) => {
                let member = &operation.members[index];
                PreparationIdentity {
                    workspace_id: member.workspace_id.clone(),
                    thread_id: member.thread_id.clone(),
                    parent_id: member.parent_id.clone(),
                    root_id: member.root_id.clone(),
                }
            }
            ArchiveTempTarget::Private(index) => {
                let member = &operation.private_members[index];
                ensure!(
                    member.stopped && member.retired && member.save != PreparationSave::Required,
                    "private producer/save ACK is pending"
                );
                member.identity.clone()
            }
        };
        use crate::studio::store::host_execution::HostTempRemovalState;
        let Some(mut entry) = journal(operation, target).clone() else {
            return Ok(());
        };
        let paths = self.store.product().paths();
        entry.require_root(
            &paths.host_execution_workspace(&identity.workspace_id, &identity.thread_id)?,
        )?;
        let owned_root = self
            .store
            .verify_host_execution_allocation(
                &identity,
                &entry.root,
                entry.allocation_id.as_deref(),
            )
            .await?;
        let temp = entry
            .root
            .join(SessionFiles::flat(&identity.thread_id).temp());
        let exists = owned_root && directory_exists(paths.home(), &temp).await?;
        let allocation_id = entry.allocation_id.clone();
        let mut ledger = match &allocation_id {
            Some(id) => {
                self.store
                    .host_temp_removals(&identity.thread_id, id)
                    .await?
            }
            None => Default::default(),
        };
        // A journal may predate the independent ledger. Import its pending fence,
        // never another operation's completion, before considering a side effect.
        if entry.removal_started
            && !entry.cleaned
            && let Some(id) = &allocation_id
        {
            let operation_id = match entry.temp_operation_id.clone() {
                Some(id) => id,
                None => {
                    let id = crate::studio::new_id("host-temp-removal");
                    let mut retained = operation.clone();
                    journal(&mut retained, target)
                        .as_mut()
                        .expect("host duty")
                        .temp_operation_id = Some(id.clone());
                    retained.changed()?;
                    self.store.save_thread_archive(&retained).await?;
                    *operation = retained;
                    entry.temp_operation_id = Some(id.clone());
                    id
                }
            };
            self.store
                .retain_host_temp_removal(&identity.thread_id, id, &operation_id)
                .await?;
            ledger = self
                .store
                .host_temp_removals(&identity.thread_id, id)
                .await?;
        }
        let pending = ledger
            .values()
            .any(|state| *state == HostTempRemovalState::Pending);
        ensure!(
            !pending || !exists,
            "original host temp operation is unresolved; same-name target preserved"
        );
        if entry.cleaned && !pending {
            return Ok(());
        }
        let settled = entry
            .temp_operation_id
            .as_ref()
            .is_some_and(|id| ledger.get(id) == Some(&HostTempRemovalState::Settled));
        if exists && !settled {
            let id = allocation_id
                .as_deref()
                .context("host removal has no allocation identity")?;
            let operation_id = crate::studio::new_id("host-temp-removal");
            let mut intent = operation.clone();
            let value = journal(&mut intent, target).as_mut().expect("host duty");
            value.removal_started = true;
            value.cleaned = false;
            value.temp_operation_id = Some(operation_id.clone());
            intent.changed()?;
            self.store.save_thread_archive(&intent).await?;
            *operation = intent;
            self.store
                .begin_host_temp_removal(&identity.thread_id, id, &operation_id)
                .await?;
            if let Err(error) = remove_directory(paths.home(), &temp).await {
                if !removal_may_have_started(&error) {
                    let mut refused = operation.clone();
                    let entry = journal(&mut refused, target).as_mut().expect("host duty");
                    entry.removal_started = false;
                    // This attempt had no effects. A retry must acquire a new operation,
                    // rather than treating its settled no-op as successful temp removal.
                    entry.temp_operation_id = None;
                    refused.changed()?;
                    self.store.save_thread_archive(&refused).await?;
                    *operation = refused;
                    self.store
                        .finish_host_temp_removal(&identity.thread_id, id, &operation_id)
                        .await?;
                }
                return Err(error.into());
            }
        }
        let mut completed = operation.clone();
        journal(&mut completed, target)
            .as_mut()
            .expect("host duty")
            .cleaned = true;
        completed.changed()?;
        self.store.save_thread_archive(&completed).await?;
        *operation = completed;
        if let Some(id) = &allocation_id {
            // The allocation fence is settled only after the original journal ACK.
            self.store
                .reconcile_absent_host_temp(&identity.thread_id, id)
                .await?;
        }
        Ok(())
    }

    /// Host temp is removed on every retry. Resuming the archive reopens the session layout,
    /// which may recreate a directory this member already acknowledged as cleaned.
    pub(super) async fn clean_recorded_host_temp(
        &self,
        binding: HostTempBinding<'_>,
    ) -> Result<()> {
        let current = self
            .store
            .product()
            .session_paths(binding.workspace_id, binding.thread_id)?;
        ensure!(
            current.root() == binding.host_session && current.temp_dir() == binding.host_temp,
            "{}",
            binding.mismatch
        );
        clean_host_temp(binding.host_session, binding.host_temp).await?;
        self.store
            .product()
            .forget_resources_at(&current.resources_dir());
        Ok(())
    }
}

async fn clean_host_temp(session: &Path, temp: &Path) -> Result<()> {
    let anchor = session
        .ancestors()
        .last()
        .context("archive host path has no root")?;
    path_safety::validate_path_for_write_async(anchor, session).await?;
    match tokio::fs::symlink_metadata(temp).await {
        Ok(_) => {
            path_safety::validate_existing_path_async(session, temp).await?;
            path_safety::remove_dir_all_no_follow_async(session, temp).await?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub(super) async fn clean_execution_temp(
    ssh: &pl_tool::remote::SshManager,
    member: &ArchiveMember,
) -> Result<()> {
    let files = SessionFiles::new(&member.thread_id);
    match &member.execution.endpoint {
        WorkspaceEndpoint::Local => {
            let backend = SessionTempBackend::local(Path::new(&member.execution.root)).await?;
            backend.migrate(&files).await?;
            backend.remove(&files).await?;
        }
        WorkspaceEndpoint::Ssh { .. } => {
            let profile = ssh
                .list_servers()
                .await
                .into_iter()
                .find(|entry| {
                    WorkspaceEndpoint::from_profile(Some(&entry.profile))
                        == member.execution.endpoint
                })
                .context("archive frozen SSH endpoint is no longer configured")?
                .profile;
            let host = ssh
                .open_workspace_binding(&profile.alias, member.execution.root.clone())
                .await?;
            ensure!(
                WorkspaceEndpoint::from_profile(Some(&host.profile)) == member.execution.endpoint
                    && host.files().canonical_path() == member.execution.root,
                "archive SSH endpoint or canonical root changed"
            );
            let backend = SessionTempBackend::new(&host.files());
            backend.migrate(&files).await?;
            backend.remove(&files).await?;
        }
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod ssh_tests {
    use super::*;

    #[tokio::test]
    async fn archive_temp_ssh_identity_change_and_disconnect_preserve_cleanup_responsibility()
    -> Result<()> {
        use pl_tool::remote::{SshConfigFile, SshManager, SshServerProfile};
        let temp = tempfile::tempdir()?;
        let config = temp.path().join("ssh-config");
        // `-F` uses only this fixture. No user SSH config, keys, agent or known_hosts are read.
        tokio::fs::write(&config,
            "Host *\n  UserKnownHostsFile /dev/null\n  GlobalKnownHostsFile /dev/null\n  IdentityAgent none\n  IdentityFile none\n  IdentitiesOnly yes\n").await?;
        let ssh = SshManager::new(None, None).with_ssh_config(SshConfigFile::at(&config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let profile = SshServerProfile {
            alias: "isolated-archive".into(),
            host_name: "127.0.0.1".into(),
            port: listener.local_addr()?.port(),
            username: "isolated-fixture".into(),
            identity_file: None,
        };
        let host_session = temp.path().join("session");
        tokio::fs::create_dir_all(host_session.join("temp")).await?;
        tokio::fs::write(host_session.join("temp/transfer"), b"owned").await?;
        let member = ArchiveMember {
            association_only: false,
            thread_id: "ssh-thread".into(),
            workspace_id: "workspace".into(),
            parent_id: None,
            root_id: "ssh-thread".into(),
            host_temp: host_session.join("temp"),
            host_session,
            execution: WorkspaceIdentity::canonical(
                WorkspaceEndpoint::from_profile(Some(&profile)),
                "/isolated/workspace".into(),
            )?,
            host_cleaned: false,
            execution_cleaned: false,
            host_execution: None,
        };
        let mut changed = profile.clone();
        changed.username = "different-identity".into();
        ssh.save_server(changed, |_| {}).await?.into_result()?;
        let mismatch = clean_execution_temp(&ssh, &member).await.unwrap_err();
        assert!(mismatch.to_string().contains("frozen SSH endpoint"));
        ssh.save_server(profile, |_| {}).await?.into_result()?;
        let mut peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            drop(stream); // Real SSH transport loss before a helper can report any path fact.
            Ok::<_, std::io::Error>(())
        });
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            clean_execution_temp(&ssh, &member),
        )
        .await;
        ssh.shutdown().await?;
        match tokio::time::timeout(std::time::Duration::from_secs(2), &mut peer).await {
            Ok(joined) => joined??,
            Err(_) => {
                peer.abort();
                let _ = peer.await;
                anyhow::bail!("isolated SSH fixture was never contacted: {outcome:?}");
            }
        }
        let error = outcome?.expect_err("transport loss is not PathNotFound or archive success");
        assert!(
            error.downcast_ref::<pl_tool::remote::SshError>().is_some(),
            "the original transport error must survive the archive boundary"
        );
        assert!(!member.execution_cleaned && !member.host_cleaned);
        assert_eq!(
            tokio::fs::read(member.host_temp.join("transfer")).await?,
            b"owned"
        );
        Ok(())
    }
}
