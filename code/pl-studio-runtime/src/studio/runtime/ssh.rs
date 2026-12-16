//! Typed SSH management commands delegated to `pl-tool::remote`.

use crate::RemoteDirectoryListing;
use anyhow::Result;
use pl_tool::remote::{SshConnectionSnapshot, SshServerProfile};

use crate::studio::records::WorkspaceRecord;

use super::StudioRuntime;

/// SSH 服务器密码更新语义，与供应商 API Key 更新保持一致。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SshPasswordUpdate {
    Preserve,
    Replace { value: String },
    Clear,
}

/// Studio 暴露的 SSH 服务器运行时条目（不携带密码明文，只暴露 `has_password`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshServerRuntimeEntry {
    pub profile: SshServerProfile,
    pub managed: bool,
    pub has_password: bool,
}

// Borrow only the configuration and workspace binding owners for one SSH command.
struct SshCommands<'a> {
    ssh_manager: &'a pl_tool::remote::SshManager,
    config_runtime: &'a crate::config::ConfigRuntime,
    thread_factory: &'a crate::studio::thread_factory::StudioThreadFactory,
}

impl SshCommands<'_> {
    async fn hydrate_ssh_servers(&self) -> Result<()> {
        let reload = self
            .ssh_manager
            .reload_servers()
            .await
            .map_err(|error| anyhow::anyhow!(error))?;
        if !reload.changed_aliases.is_empty() {
            for alias in &reload.changed_aliases {
                self.thread_factory.invalidate_ssh_bindings(alias);
            }
        }
        for (alias, error) in &reload.disconnect_errors {
            tracing::error!(%alias, %error, "reloaded SSH profile has pending connection cleanup");
        }
        if let Some((alias, error)) = reload.disconnect_errors.into_iter().next() {
            return Err(
                anyhow::anyhow!(error).context(format!("retire reloaded SSH profile {alias}"))
            );
        }
        for entry in self.ssh_manager.list_servers().await {
            self.ensure_ssh_password_hydrated(&entry.profile.alias)
                .await;
        }
        Ok(())
    }

    async fn ensure_ssh_password_hydrated(&self, alias: &str) {
        let config = self.config_runtime.clone();
        let _ = self
            .ssh_manager
            .hydrate_server_password(alias, move |alias| {
                config.load_ssh_password(alias).map_err(anyhow::Error::from)
            })
            .await;
    }

    async fn list_ssh_servers(&self) -> Result<Vec<SshServerRuntimeEntry>> {
        // 以文件为唯一事实源；每次列表都重新解析，拾取手工编辑。
        self.hydrate_ssh_servers().await?;
        let entries = self.ssh_manager.list_servers().await;
        let mut out = Vec::with_capacity(entries.len());
        for entry in entries {
            let has_password = self
                .ssh_manager
                .has_server_password(&entry.profile.alias)
                .await;
            out.push(SshServerRuntimeEntry {
                profile: entry.profile,
                managed: entry.managed,
                has_password,
            });
        }
        Ok(out)
    }

    async fn save_ssh_server(
        &self,
        profile: SshServerProfile,
        password: SshPasswordUpdate,
    ) -> Result<SshServerRuntimeEntry> {
        if let SshPasswordUpdate::Replace { ref value } = password
            && value.trim().is_empty()
        {
            return Err(
                crate::StudioError::invalid_argument("SSH password must not be empty").into(),
            );
        }
        let profile = self
            .ssh_manager
            .save_server(profile, |alias| self.revoke_ssh_workspace(alias))
            .await
            .map_err(|error| anyhow::anyhow!(error))?
            .into_result()
            .map_err(|error| {
                anyhow::anyhow!(error).context("retire SSH connection after saving profile")
            })?;
        let password_edit = match password {
            SshPasswordUpdate::Preserve => {
                self.ensure_ssh_password_hydrated(&profile.alias).await;
                None
            }
            SshPasswordUpdate::Replace { value } => Some(Some(value)),
            SshPasswordUpdate::Clear => Some(None),
        };
        if let Some(desired) = password_edit {
            let config = self.config_runtime.clone();
            let alias = profile.alias.clone();
            let thread_factory = self.thread_factory.clone();
            self.ssh_manager
                .update_server_password(
                    &profile,
                    desired,
                    move |desired| {
                        let previous = config.load_ssh_password(&alias)?;
                        if previous.as_deref() == desired {
                            return Ok::<_, anyhow::Error>(false);
                        }
                        match desired {
                            Some(value) => config.save_ssh_password(&alias, value)?,
                            None => config.delete_ssh_password(&alias)?,
                        }
                        Ok(true)
                    },
                    move |alias| thread_factory.invalidate_ssh_bindings(alias),
                )
                .await?
                .into_result()
                .map_err(|error| {
                    anyhow::anyhow!(error).context("retire SSH connection after saving password")
                })?;
        }
        let has_password = self.ssh_manager.has_server_password(&profile.alias).await;
        Ok(SshServerRuntimeEntry {
            profile,
            managed: true,
            has_password,
        })
    }

    async fn delete_ssh_server(&self, alias: &str) -> Result<()> {
        let config = self.config_runtime.clone();
        let thread_factory = self.thread_factory.clone();
        self.ssh_manager
            .delete_server(
                alias,
                move |alias| {
                    let had_password = config.load_ssh_password(alias)?.is_some();
                    if had_password {
                        config.delete_ssh_password(alias)?;
                    }
                    Ok::<_, anyhow::Error>(had_password)
                },
                move |alias| thread_factory.invalidate_ssh_bindings(alias),
            )
            .await?
            .into_result()
            .map_err(|error| {
                anyhow::anyhow!(error).context("retire SSH connection after deleting profile")
            })
    }

    fn revoke_ssh_workspace(&self, alias: &str) {
        self.thread_factory.invalidate_ssh_bindings(alias);
    }

    async fn authenticate_ssh_server(
        &self,
        alias: &str,
        password: String,
        remember_password: bool,
    ) -> Result<SshConnectionSnapshot> {
        if password.trim().is_empty() {
            return Err(
                crate::StudioError::invalid_argument("SSH password must not be empty").into(),
            );
        }
        let attempt = self
            .ssh_manager
            .begin_password_attempt(alias, password)
            .await?;
        match self.ssh_manager.test_connection(alias).await {
            Ok(snapshot) => {
                let config = self.config_runtime.clone();
                let alias = alias.to_owned();
                let applied = self
                    .ssh_manager
                    .persist_password_attempt(attempt, move |password| {
                        if remember_password {
                            config.save_ssh_password(&alias, password)?;
                        }
                        Ok::<_, anyhow::Error>(())
                    })
                    .await?;
                anyhow::ensure!(applied, "SSH authentication was superseded");
                Ok(snapshot)
            }
            Err(error) => {
                self.ssh_manager.rollback_password_attempt(attempt).await;
                Err(anyhow::anyhow!(error))
            }
        }
    }

    async fn test_ssh_connection(&self, alias: &str) -> Result<SshConnectionSnapshot> {
        self.ensure_ssh_password_hydrated(alias).await;
        self.ssh_manager
            .test_connection(alias)
            .await
            .map_err(|error| anyhow::anyhow!(error))
    }

    async fn reconnect_ssh_server(&self, alias: &str) -> Result<SshConnectionSnapshot> {
        self.ensure_ssh_password_hydrated(alias).await;
        self.ssh_manager
            .reconnect_server(alias)
            .await
            .map_err(|error| anyhow::anyhow!(error))?;
        Ok(self.ssh_manager.connection_snapshot(alias).await?)
    }

    async fn browse_remote_directories(
        &self,
        alias: &str,
        path: Option<String>,
        cursor: Option<String>,
    ) -> Result<RemoteDirectoryListing> {
        self.ensure_ssh_password_hydrated(alias).await;
        self.ssh_manager
            .browse_directories(alias, path, cursor)
            .await
            .map_err(|error| anyhow::anyhow!(error))
    }

    async fn close_remote_directory(&self, alias: &str, cursor: String) -> Result<()> {
        self.ssh_manager
            .close_directory(alias, cursor)
            .await
            .map_err(|error| anyhow::anyhow!(error))
    }
}
#[derive(Clone, Copy)]
pub struct StudioSshHandle<'a> {
    runtime: &'a StudioRuntime,
}

impl StudioRuntime {
    pub fn ssh(&self) -> StudioSshHandle<'_> {
        StudioSshHandle { runtime: self }
    }

    pub(super) async fn hydrate_ssh_servers(&self) -> Result<()> {
        self.ssh().commands().hydrate_ssh_servers().await
    }
}

impl<'a> StudioSshHandle<'a> {
    fn commands(self) -> SshCommands<'a> {
        SshCommands {
            ssh_manager: &self.runtime.workspaces.ssh_manager,
            config_runtime: &self.runtime.config_runtime,
            thread_factory: &self.runtime.session_commands.thread_factory,
        }
    }

    pub async fn list_servers(self) -> Result<Vec<SshServerRuntimeEntry>> {
        self.commands().list_ssh_servers().await
    }

    pub async fn save_server(
        self,
        profile: SshServerProfile,
        password: SshPasswordUpdate,
    ) -> Result<SshServerRuntimeEntry> {
        self.commands().save_ssh_server(profile, password).await
    }

    pub async fn delete_server(self, alias: &str) -> Result<()> {
        self.commands().delete_ssh_server(alias).await
    }

    pub async fn authenticate_server(
        self,
        alias: &str,
        password: String,
        remember_password: bool,
    ) -> Result<SshConnectionSnapshot> {
        self.commands()
            .authenticate_ssh_server(alias, password, remember_password)
            .await
    }

    pub async fn test_connection(self, alias: &str) -> Result<SshConnectionSnapshot> {
        self.commands().test_ssh_connection(alias).await
    }

    pub async fn reconnect_server(self, alias: &str) -> Result<SshConnectionSnapshot> {
        self.commands().reconnect_ssh_server(alias).await
    }

    pub async fn browse_remote_directories(
        self,
        alias: &str,
        path: Option<String>,
        cursor: Option<String>,
    ) -> Result<RemoteDirectoryListing> {
        self.commands()
            .browse_remote_directories(alias, path, cursor)
            .await
    }

    pub async fn close_remote_directory(self, alias: &str, cursor: String) -> Result<()> {
        self.commands().close_remote_directory(alias, cursor).await
    }

    pub async fn open_remote_project(self, alias: &str, path: String) -> Result<WorkspaceRecord> {
        self.commands().ensure_ssh_password_hydrated(alias).await;
        let workspace = self
            .runtime
            .workspaces
            .ssh_manager
            .open_workspace(alias, path)
            .await
            .map_err(|error| anyhow::anyhow!(error))?;
        let canonical_path = workspace.canonical_path().to_string();
        self.runtime
            .sessions()
            .serialize_directory_change(
                self.runtime
                    .workspaces
                    .commit_remote_project(alias, canonical_path),
            )
            .await
    }
}
