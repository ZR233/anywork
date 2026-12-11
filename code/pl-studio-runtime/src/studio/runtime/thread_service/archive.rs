//! The archive worker owns admission, the original binding and every incomplete cleanup step.
use std::path::Path;

use anyhow::{Context, Result, ensure};
use pl_tool::workspace::{SessionFiles, SessionTempBackend, path_safety};

use super::super::StudioRuntime;
use crate::studio::store::host_execution::{
    directory_exists, removal_may_have_started, remove_directory,
};
use crate::studio::{
    records::DirectoryMember,
    store::thread_archive::{
        ArchiveMember, ArchivePhase, ArchiveScope, HostExecutionCleanup, PrivateArchiveMember,
        ThreadArchiveOperation,
    },
    store::thread_preparation::{
        PreparationBinding, PreparationIdentity, PreparationRemovalProgress, PreparationSave,
    },
    worktree::worktree_lease::{WorkspaceEndpoint, WorkspaceIdentity},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ArchivePurpose {
    Preserve,
    Delete,
}

#[derive(Clone, Copy)]
enum ArchiveTempTarget {
    Public(usize),
    Private(usize),
}

struct HostTempBinding<'a> {
    workspace_id: &'a str,
    thread_id: &'a str,
    host_session: &'a Path,
    host_temp: &'a Path,
    mismatch: &'static str,
}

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

    pub(super) async fn freeze_thread_removal(
        &self,
        scope: ArchiveScope,
        threads: &[DirectoryMember],
        admitted: &[PreparationIdentity],
    ) -> Result<ThreadArchiveOperation> {
        self.freeze_archive_scope(scope, threads, admitted, ArchivePurpose::Delete)
            .await
    }

    pub(super) async fn restore_deleted_members(
        &self,
        archive: &mut ThreadArchiveOperation,
        deletion: &crate::studio::store::thread_delete::ThreadDeleteOperation,
    ) -> Result<()> {
        // The durable deletion is the complete identity/binding authority. Auxiliary archive
        // rows may retain progress, but losing them cannot shrink this frozen responsibility.
        for frozen in &deletion.members {
            let record = self
                .store
                .thread_preparation_for_deletion(&frozen.identity.thread_id)
                .await?;
            if let Some(record) = &record {
                ensure!(
                    record.identity == frozen.identity,
                    "delete preparation original identity changed"
                );
                if let (
                    PreparationBinding::Bound { identity: original },
                    PreparationBinding::Bound { identity: current },
                ) = (&frozen.execution, &record.binding)
                {
                    ensure!(
                        original == current,
                        "delete preparation original binding changed"
                    );
                }
            }
            if let Some(member) = archive
                .members
                .iter()
                .find(|member| member.thread_id == frozen.identity.thread_id)
            {
                ensure!(
                    member.workspace_id == frozen.identity.workspace_id
                        && member.root_id == frozen.identity.root_id
                        && member.parent_id == frozen.identity.parent_id
                        && member.host_session == frozen.host_session,
                    "delete archive member changed its original identity"
                );
                if let PreparationBinding::Bound { identity } = &frozen.execution {
                    ensure!(
                        *identity == member.execution,
                        "delete archive original binding changed"
                    );
                }
                continue;
            }
            if let Some(member) = archive
                .private_members
                .iter_mut()
                .find(|member| member.identity.thread_id == frozen.identity.thread_id)
            {
                ensure!(
                    member.identity == frozen.identity
                        && member.host_session == frozen.host_session,
                    "delete archive member changed its original identity"
                );
                if let PreparationBinding::Bound { .. } = &frozen.execution {
                    ensure!(
                        member.binding == PreparationBinding::Unbound
                            || member.binding == frozen.execution,
                        "delete archive original binding changed"
                    );
                    member.binding = frozen.execution.clone();
                }
                let progress = member
                    .workspace_cleanup
                    .get_or_insert(PreparationRemovalProgress {
                        removal_started: false,
                        cleaned: false,
                    });
                progress.removal_started |= frozen.execution_removal_started;
                progress.cleaned |= frozen.execution_deleted;
                continue;
            }
            let binding = if frozen.execution == PreparationBinding::Unbound {
                record
                    .as_ref()
                    .map(|record| record.binding.clone())
                    .unwrap_or(PreparationBinding::Unbound)
            } else {
                frozen.execution.clone()
            };
            let host_temp = frozen.host_session.join("temp");
            if let PreparationBinding::Bound { identity } = &binding
                && record.as_ref().is_none_or(|record| record.published)
            {
                archive.members.push(ArchiveMember {
                    association_only: frozen.association_only,
                    thread_id: frozen.identity.thread_id.clone(),
                    workspace_id: frozen.identity.workspace_id.clone(),
                    root_id: frozen.identity.root_id.clone(),
                    parent_id: frozen.identity.parent_id.clone(),
                    host_session: frozen.host_session.clone(),
                    host_temp,
                    execution: identity.clone(),
                    host_cleaned: false,
                    execution_cleaned: false,
                    host_execution: frozen.host_execution.as_ref().cloned(),
                });
            } else {
                archive.private_members.push(PrivateArchiveMember {
                    identity: frozen.identity.clone(),
                    host_session: frozen.host_session.clone(),
                    host_temp,
                    binding,
                    workspace_cleanup: Some(PreparationRemovalProgress {
                        removal_started: frozen.execution_removal_started,
                        cleaned: frozen.execution_deleted,
                    }),
                    stopped: record.as_ref().is_some_and(|record| record.stopped),
                    save: record
                        .as_ref()
                        .map_or(PreparationSave::Unattached, |record| record.save),
                    retired: record.as_ref().is_some_and(|record| record.retired),
                    host_cleaned: false,
                    execution_cleaned: false,
                    host_execution: frozen.host_execution.as_ref().cloned(),
                });
            }
        }
        Ok(())
    }

    pub(super) async fn archive_save_confirmed(
        &self,
        operation: &mut ThreadArchiveOperation,
    ) -> Result<()> {
        ensure!(
            operation.private_members.iter().all(|member| member.stopped
                && member.retired
                && member.save != PreparationSave::Required),
            "private archive members still have pending stop/save/resource responsibility"
        );
        if operation.phase == ArchivePhase::Sealed {
            operation.phase = ArchivePhase::Saved;
            operation.changed()?;
            self.store.save_thread_archive(operation).await?;
        }
        Ok(())
    }

    pub(super) async fn retire_private_archive_members(
        &self,
        operation: &mut ThreadArchiveOperation,
    ) -> Result<()> {
        for index in 0..operation.private_members.len() {
            let member = operation.private_members[index].clone();
            let mut record = self
                .store
                .thread_preparation(&member.identity.thread_id)
                .await?
                .context("private archive responsibility is missing")?;
            // Only the original incarnation can have persisted this closed/joined receipt.
            // It also proves producer stop if a crash separated receipt persistence from stop.
            if !record.stopped
                && record.save == PreparationSave::Confirmed
                && record.storage.as_ref().is_some_and(|storage| {
                    storage
                        .closed_receipt
                        .is_some_and(|through| through >= storage.required_through)
                })
            {
                self.store
                    .confirm_preparation_stop(&member.identity.thread_id)
                    .await?;
                record = self
                    .store
                    .thread_preparation(&member.identity.thread_id)
                    .await?
                    .context("original receipt owner disappeared")?;
            }
            ensure!(
                record.identity == member.identity && record.binding == member.binding,
                "private archive original binding changed"
            );
            ensure!(
                record.stopped && record.save != PreparationSave::Required,
                "private preparation has not acknowledged its original producers/checkpoint; responsibility retained"
            );
            if !record.retired {
                self.thread_factory
                    .retire_archive_preparation(&record)
                    .await?;
            }
            let confirmed = self
                .store
                .thread_preparation(&member.identity.thread_id)
                .await?
                .context("private retirement ACK disappeared")?;
            ensure!(
                confirmed.retired && confirmed.stopped,
                "private resource retirement remains pending"
            );
            operation.private_members[index].stopped = confirmed.stopped;
            operation.private_members[index].save = confirmed.save;
            operation.private_members[index].retired = confirmed.retired;
            operation.changed()?;
            self.store.save_thread_archive(operation).await?;
        }
        Ok(())
    }

    /// Invoked only after close_tree returned its stop/join/writer ACK and resource-release ACK.
    pub(super) async fn clean_archive_temps(
        &self,
        operation: &mut ThreadArchiveOperation,
    ) -> Result<()> {
        ensure!(
            operation.phase != ArchivePhase::Sealed,
            "archive has no durable save confirmation"
        );
        // Public and private duties stay distinct, but each flag is still persisted alone.
        let targets = (0..operation.members.len())
            .map(ArchiveTempTarget::Public)
            .chain((0..operation.private_members.len()).map(ArchiveTempTarget::Private))
            .collect::<Vec<_>>();
        for &target in &targets {
            self.clean_archive_host_execution(operation, target).await?;
        }
        self.clean_archive_worktrees(operation).await?;
        for target in targets {
            self.clean_archive_temp_target(operation, target).await?;
        }
        operation.phase = ArchivePhase::Cleaned;
        operation.changed()?;
        self.store.save_thread_archive(operation).await
    }

    async fn clean_archive_host_execution(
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

    async fn clean_archive_temp_target(
        &self,
        operation: &mut ThreadArchiveOperation,
        target: ArchiveTempTarget,
    ) -> Result<()> {
        match target {
            ArchiveTempTarget::Public(index) => {
                let member = operation.members[index].clone();
                if member.association_only {
                    // ACP has only a product association, never Native SessionFiles or history.
                    return Ok(());
                }
                if !member.execution_cleaned {
                    if !execution_removed_with_worktree(operation, &member.execution) {
                        clean_execution_temp(&self.ssh_manager, &member).await?;
                    }
                    self.acknowledge_temp_flag(operation, |operation| {
                        operation.members[index].execution_cleaned = true;
                    })
                    .await?;
                }
                self.clean_recorded_host_temp(HostTempBinding {
                    workspace_id: &member.workspace_id,
                    thread_id: &member.thread_id,
                    host_session: &member.host_session,
                    host_temp: &member.host_temp,
                    mismatch: "archive host session binding changed",
                })
                .await?;
                if !member.host_cleaned {
                    self.acknowledge_temp_flag(operation, |operation| {
                        operation.members[index].host_cleaned = true;
                    })
                    .await?;
                }
                Ok(())
            }
            ArchiveTempTarget::Private(index) => {
                let member = operation.private_members[index].clone();
                ensure!(
                    member.stopped && member.retired && member.save != PreparationSave::Required,
                    "private producer/save ACK is pending"
                );
                if !member.execution_cleaned {
                    if let PreparationBinding::Bound { identity } = &member.binding
                        && !execution_removed_with_worktree(operation, identity)
                    {
                        clean_execution_temp(
                            &self.ssh_manager,
                            &ArchiveMember {
                                association_only: false,
                                thread_id: member.identity.thread_id.clone(),
                                workspace_id: member.identity.workspace_id.clone(),
                                parent_id: member.identity.parent_id.clone(),
                                root_id: member.identity.root_id.clone(),
                                host_session: member.host_session.clone(),
                                host_temp: member.host_temp.clone(),
                                execution: identity.clone(),
                                host_cleaned: member.host_cleaned,
                                execution_cleaned: false,
                                host_execution: None,
                            },
                        )
                        .await?;
                    }
                    self.acknowledge_temp_flag(operation, |operation| {
                        operation.private_members[index].execution_cleaned = true;
                    })
                    .await?;
                }
                self.clean_recorded_host_temp(HostTempBinding {
                    workspace_id: &member.identity.workspace_id,
                    thread_id: &member.identity.thread_id,
                    host_session: &member.host_session,
                    host_temp: &member.host_temp,
                    mismatch: "private host binding changed",
                })
                .await?;
                if !member.host_cleaned {
                    self.acknowledge_temp_flag(operation, |operation| {
                        operation.private_members[index].host_cleaned = true;
                    })
                    .await?;
                }
                self.store
                    .confirm_preparation_temp_cleanup(&member.identity, &member.binding)
                    .await?;
                Ok(())
            }
        }
    }

    async fn acknowledge_temp_flag(
        &self,
        operation: &mut ThreadArchiveOperation,
        mark: impl FnOnce(&mut ThreadArchiveOperation),
    ) -> Result<()> {
        mark(operation);
        operation.changed()?;
        self.store.save_thread_archive(operation).await
    }

    /// Host temp is removed on every retry. Resuming the archive reopens the session layout,
    /// which may recreate a directory this member already acknowledged as cleaned.
    async fn clean_recorded_host_temp(&self, binding: HostTempBinding<'_>) -> Result<()> {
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

    pub(super) async fn archive_published(
        &self,
        operation: &mut ThreadArchiveOperation,
    ) -> Result<()> {
        operation.phase = ArchivePhase::Published;
        operation.changed()?;
        self.store.save_thread_archive(operation).await
    }
}

fn execution_removed_with_worktree(
    operation: &ThreadArchiveOperation,
    identity: &WorkspaceIdentity,
) -> bool {
    // A new archive/delete can revisit a previously archived SSH worktree. Opening that removed
    // directory would fail before reaching the existing Git absence verification below.
    operation.worktrees.iter().any(|worktree| {
        (worktree.cleaned
            || worktree.lease.state
                == crate::studio::worktree::worktree_lease::WorktreeLeaseState::Cleaned)
            && identity.within(&worktree.identity)
    })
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

async fn clean_execution_temp(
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
