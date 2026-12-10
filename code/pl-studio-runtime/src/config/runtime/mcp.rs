use crate::studio::runtime::latest_observation::{LatestObservation, validate_scope};
use pl_lifecycle::CancellationToken;
#[cfg(test)]
use std::collections::BTreeMap;

use super::super::{ConfigPaths, McpCatalogResource, McpDocumentError};
use super::{ConfigRuntime, ConfigRuntimeResult, config_runtime_poisoned};
use crate::{
    CreateMcpDocumentRequest, DeleteMcpDocumentRequest, McpCatalogSnapshot,
    McpDocumentCommitReceipt, McpDocumentContent, McpDocumentRef, McpScope,
    UpdateMcpDocumentRequest,
};

type DocumentCommit =
    std::result::Result<(McpDocumentCommitReceipt, Vec<McpScope>), McpDocumentError>;

impl ConfigRuntime {
    /// Initialize and register the requested scope without activating any MCP connection.
    pub(crate) fn observe_mcp_catalog(
        &self,
        scope: McpScope,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::McpCatalogSnapshot>> {
        if let McpScope::Ssh { ssh_alias } = &scope {
            validate_scope(ssh_alias, "ssh_alias")?;
        }
        let signal = self
            .watch_mcp_catalog(&scope)
            .map_err(|error| crate::studio_error_from_anyhow(error.into()))?;
        let owner = self.clone();
        Ok(LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| {
                std::future::ready(
                    owner
                        .mcp_catalog_snapshot(&scope)
                        .map(Some)
                        .map_err(|error| crate::studio_error_from_anyhow(error.into())),
                )
            },
            |value| value.revision,
        ))
    }

    pub(crate) fn subscribe_mcp_authority(
        &self,
        scope: &McpScope,
    ) -> Option<tokio::sync::watch::Receiver<u64>> {
        self.mcp_catalog.subscribe_authority(scope)
    }

    /// 读取指定环境作用域的 MCP 配置目录快照。
    pub fn mcp_catalog_snapshot(
        &self,
        scope: &McpScope,
    ) -> ConfigRuntimeResult<McpCatalogSnapshot> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let snapshot = self.read()?;
        Ok(self
            .mcp_catalog
            .read_catalog(self.store.paths(), &snapshot.config.models, scope)?)
    }

    /// Register for catalog changes, separately from execution authority.
    pub(crate) fn watch_mcp_catalog(
        &self,
        scope: &McpScope,
    ) -> ConfigRuntimeResult<tokio::sync::watch::Receiver<u64>> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let snapshot = self.read()?;
        Ok(self
            .mcp_catalog
            .watch_catalog(self.store.paths(), &snapshot.config.models, scope)?)
    }

    /// 订阅指定环境作用域的 MCP 配置目录变更唤醒。
    #[cfg(test)]
    pub(super) fn subscribe_mcp_catalog(
        &self,
        scope: &McpScope,
    ) -> ConfigRuntimeResult<(McpCatalogSnapshot, tokio::sync::watch::Receiver<u64>)> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let snapshot = self.read()?;
        Ok(self
            .mcp_catalog
            .subscribe(self.store.paths(), &snapshot.config.models, scope)?)
    }

    /// 解析指定环境作用域内所有有效 MCP 条目（含启用、禁用、缺前置条件）。
    #[cfg(test)]
    pub(super) fn effective_mcp_servers_for_scope(
        &self,
        scope: &McpScope,
    ) -> ConfigRuntimeResult<BTreeMap<String, super::super::ScopedEffectiveMcpServer>> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let snapshot = self.read()?;
        Ok(self.mcp_catalog.effective_servers_for_scope(
            self.store.paths(),
            &snapshot.config.models,
            scope,
        )?)
    }

    /// 解析单个 Thread 在指定环境作用域下需要连接的 MCP servers。
    #[cfg(test)]
    pub(super) fn resolve_thread_mcp_configs(
        &self,
        scope: &McpScope,
        workspace_root: &std::path::Path,
        host_base_cwd: &std::path::Path,
        remote_binding: Option<pl_tool::command::WorkspaceExecutionBinding>,
    ) -> ConfigRuntimeResult<BTreeMap<String, super::super::ResolvedThreadMcpServer>> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let snapshot = self.read()?;
        Ok(self.mcp_catalog.resolve_thread_mcp_configs(
            self.store.paths(),
            &snapshot.config.models,
            scope,
            workspace_root,
            host_base_cwd,
            remote_binding,
        )?)
    }

    /// Reads effective servers and their validity under the same configuration command boundary.
    pub(crate) fn resolve_thread_mcp_snapshot(
        &self,
        scope: &McpScope,
        workspace_root: &std::path::Path,
        host_base_cwd: &std::path::Path,
        remote_binding: Option<pl_tool::command::WorkspaceExecutionBinding>,
    ) -> ConfigRuntimeResult<super::super::mcp_resource::ResolvedThreadMcpSnapshot> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let snapshot = self.read()?;
        if self
            .mcp_catalog
            .configuration_authorization(scope)
            .is_some_and(|(authorization, _)| !authorization.is_active())
        {
            // A committed Host change can invalidate inherited scopes without commanding
            // their runtimes. Resolve that known invalidation before issuing a fresh lease.
            self.mcp_catalog
                .adopt_scan(self.store.paths(), &snapshot.config.models, scope)?;
        }
        Ok(self.mcp_catalog.resolve_thread_mcp_snapshot(
            self.store.paths(),
            &snapshot.config.models,
            scope,
            workspace_root,
            host_base_cwd,
            remote_binding,
        )?)
    }

    /// 读取单个 MCP 配置文件的完整源码与诊断。
    pub fn read_mcp_document(
        &self,
        document: &McpDocumentRef,
    ) -> std::result::Result<McpDocumentContent, McpDocumentError> {
        self.mcp_catalog.read_document(self.store.paths(), document)
    }

    /// 创建单个 MCP 配置文件，返回提交回执与受影响的作用域列表。
    pub fn create_mcp_document(&self, request: &CreateMcpDocumentRequest) -> DocumentCommit {
        self.edit_mcp_document(|catalog, paths, models| {
            catalog.create_document(paths, models, request)
        })
    }

    /// 更新单个 MCP 配置文件，返回提交回执与受影响的作用域列表。
    pub fn update_mcp_document(&self, request: &UpdateMcpDocumentRequest) -> DocumentCommit {
        self.edit_mcp_document(|catalog, paths, models| {
            catalog.update_document(paths, models, request)
        })
    }

    /// 删除单个 MCP 配置文件，返回提交回执与受影响的作用域列表。
    pub fn delete_mcp_document(&self, request: &DeleteMcpDocumentRequest) -> DocumentCommit {
        self.edit_mcp_document(|catalog, paths, models| {
            catalog.delete_document(paths, models, request)
        })
    }

    fn edit_mcp_document(
        &self,
        edit: impl FnOnce(
            &McpCatalogResource,
            &ConfigPaths,
            &pl_model::config::AgentModelConfig,
        ) -> DocumentCommit,
    ) -> DocumentCommit {
        let _command = self.command_lock.lock().map_err(|_| {
            McpDocumentError::Io("ConfigRuntime command lock is poisoned".to_owned())
        })?;
        let snapshot = self
            .read()
            .map_err(|error| McpDocumentError::Io(error.to_string()))?;
        edit(
            &self.mcp_catalog,
            self.store.paths(),
            &snapshot.config.models,
        )
    }

    /// 重新扫描指定环境作用域的 MCP 配置目录，返回最新快照与受影响的作用域列表。
    pub fn reload_mcp_catalog(
        &self,
        scope: &McpScope,
    ) -> ConfigRuntimeResult<(McpCatalogSnapshot, Vec<McpScope>)> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let snapshot = self.read()?;
        Ok(self.mcp_catalog.adopt_scan_with_inheritance(
            self.store.paths(),
            &snapshot.config.models,
            scope,
        )?)
    }

    /// Reloads the calling owner's scope and its Host source without commanding other Thread runtimes.
    pub(crate) fn reload_thread_mcp_catalog(&self, scope: &McpScope) -> ConfigRuntimeResult<()> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let snapshot = self.read()?;
        self.mcp_catalog
            .reload_thread_scope(self.store.paths(), &snapshot.config.models, scope)?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn refresh_mcp_catalogs_for_models(&self) -> ConfigRuntimeResult<()> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let snapshot = self.read()?;
        self.mcp_catalog
            .refresh_all_scopes(self.store.paths(), &snapshot.config.models);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigPaths, ConfigStore};

    #[tokio::test]
    async fn opening_scope_and_closing_reader_preserves_execution_authority() -> anyhow::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let config = ConfigRuntime::initialize_current_for_test(ConfigStore::new(
            ConfigPaths::from_config_dir(temp.path()),
            crate::config::config_environment(),
        ))?;
        let scope = McpScope::Ssh {
            ssh_alias: "b".into(),
        };
        let reader = config.observe_mcp_catalog(
            scope.clone(),
            "runtime-epoch",
            Default::default(),
            Default::default(),
        )?;
        let baseline = reader.next().await?.expect("baseline");
        assert_eq!(baseline.value.scope, scope);
        assert_eq!(baseline.stamp.revision, baseline.value.revision);
        let execution =
            config.resolve_thread_mcp_snapshot(&scope, temp.path(), temp.path(), None)?;
        let authority_updates = config
            .subscribe_mcp_authority(&scope)
            .expect("loaded scope");
        assert!(execution.authorization.is_active());
        reader.request_close();
        reader.close().await?;
        assert!(reader.next().await?.is_none());
        assert!(execution.authorization.is_active());
        assert!(!authority_updates.has_changed()?);
        Ok(())
    }
}
