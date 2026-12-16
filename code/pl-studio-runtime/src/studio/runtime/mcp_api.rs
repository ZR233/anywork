//! StudioRuntime 的按环境作用域 MCP 配置目录 API 与 Thread 级 MCP 状态/重连 API。

use crate::{
    CreateMcpDocumentRequest, DeleteMcpDocumentRequest, McpCatalogSnapshot,
    McpDocumentCommitReceipt, McpDocumentContent, McpDocumentRef, McpScope,
    ReconnectThreadMcpRequest, ThreadMcpStateSnapshot, UpdateMcpDocumentRequest,
};
use anyhow::Result;

use super::StudioRuntime;
use crate::config::McpDocumentError;

#[derive(Clone, Copy)]
pub struct StudioMcpHandle<'a> {
    runtime: &'a StudioRuntime,
}

impl StudioRuntime {
    pub fn mcp(&self) -> StudioMcpHandle<'_> {
        StudioMcpHandle { runtime: self }
    }

    pub(crate) async fn reconcile_mcp_scopes(&self, affected_scopes: &[McpScope]) {
        if affected_scopes.is_empty() {
            return;
        }
        self.session_commands
            .thread_factory
            .reconcile_open_threads_for_scopes(affected_scopes)
            .await;
    }

    pub(crate) async fn reconcile_pending_mcp_scopes(&self) {
        let affected_scopes = self.config_runtime.take_pending_mcp_reconcile_scopes();
        self.reconcile_mcp_scopes(&affected_scopes).await;
    }
}

impl StudioMcpHandle<'_> {
    pub fn observe_catalog(
        self,
        scope: McpScope,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<super::LatestObservation<McpCatalogSnapshot>> {
        crate::config::observation::observe_mcp_catalog(
            &self.runtime.config_runtime,
            scope,
            self.runtime.owner_epoch(),
            cancellation,
            self.runtime.lifecycle.observations.readers_cancellation(),
        )
    }

    pub fn observe_thread(
        self,
        thread_id: String,
        cancellation: pl_lifecycle::CancellationToken,
    ) -> crate::StudioResult<super::LatestObservation<ThreadMcpStateSnapshot>> {
        self.runtime
            .session_commands
            .thread_factory
            .observe_thread_mcp(
                thread_id,
                self.runtime.owner_epoch(),
                cancellation,
                self.runtime.lifecycle.observations.readers_cancellation(),
            )
    }

    /// 读取指定环境作用域的 MCP 配置目录快照。
    pub fn read_catalog(self, scope: &McpScope) -> Result<McpCatalogSnapshot> {
        Ok(self.runtime.config_runtime.mcp_catalog_snapshot(scope)?)
    }

    /// 重新扫描配置目录，发布事件并通知受影响的打开 Thread 增量协调；不等待连接握手。
    pub async fn reload_catalog(self, scope: &McpScope) -> Result<McpCatalogSnapshot> {
        let (snapshot, affected_scopes) = self.runtime.config_runtime.reload_mcp_catalog(scope)?;
        self.runtime.reconcile_mcp_scopes(&affected_scopes).await;
        Ok(snapshot)
    }

    /// 读取单个 MCP 配置文件的完整源码与诊断。
    pub fn read_document(
        self,
        document: &McpDocumentRef,
    ) -> std::result::Result<McpDocumentContent, McpDocumentError> {
        self.runtime.config_runtime.read_mcp_document(document)
    }

    /// 创建配置文件，发布事件并通知受影响的打开 Thread 增量协调；不等待连接握手。
    pub async fn create_document(
        self,
        request: &CreateMcpDocumentRequest,
    ) -> std::result::Result<McpDocumentCommitReceipt, McpDocumentError> {
        let (receipt, affected_scopes) =
            self.runtime.config_runtime.create_mcp_document(request)?;
        self.runtime.reconcile_mcp_scopes(&affected_scopes).await;
        Ok(receipt)
    }

    /// 更新配置文件，发布事件并通知受影响的打开 Thread 增量协调；不等待连接握手。
    pub async fn update_document(
        self,
        request: &UpdateMcpDocumentRequest,
    ) -> std::result::Result<McpDocumentCommitReceipt, McpDocumentError> {
        let (receipt, affected_scopes) =
            self.runtime.config_runtime.update_mcp_document(request)?;
        self.runtime.reconcile_mcp_scopes(&affected_scopes).await;
        Ok(receipt)
    }

    /// 删除配置文件，发布事件并通知受影响的打开 Thread 增量协调；不等待连接握手。
    pub async fn delete_document(
        self,
        request: &DeleteMcpDocumentRequest,
    ) -> std::result::Result<McpDocumentCommitReceipt, McpDocumentError> {
        let (receipt, affected_scopes) =
            self.runtime.config_runtime.delete_mcp_document(request)?;
        self.runtime.reconcile_mcp_scopes(&affected_scopes).await;
        Ok(receipt)
    }

    /// 读取指定 Thread 的 MCP 运行时状态快照（关闭或未打开的已知 Thread 返回空快照）。
    pub async fn read_thread(self, thread_id: &str) -> Result<ThreadMcpStateSnapshot> {
        self.runtime
            .session_commands
            .thread_factory
            .read_thread_mcp(thread_id)
            .await
    }

    /// 重连指定打开 Thread 的全部或单个 MCP server。
    pub async fn reconnect_thread(
        self,
        request: ReconnectThreadMcpRequest,
    ) -> Result<ThreadMcpStateSnapshot> {
        self.runtime
            .session_commands
            .thread_factory
            .reconnect_thread_mcp(&request.thread_id, request.server_id.as_deref())
            .await
    }
}

#[cfg(test)]
mod tests;
