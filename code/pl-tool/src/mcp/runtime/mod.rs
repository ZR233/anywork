use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::mcp::McpHealthSnapshot;
use pl_protocol::{PureError, Result};
use rmcp::model::CallToolResult;
use serde_json::Value;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use crate::approval::ToolEffect;
use crate::mcp::McpToolRefreshReport;
use crate::mcp::config::EffectiveMcpServerConfig;

use super::connector::McpConnector;
use super::health::McpAvailabilitySnapshot;
pub(super) use pl_tool_mcp::support::ResourceOperation;
use pl_tool_mcp::support::{FrozenMcpLease, FrozenTool};

mod worker;

/// MCP 配置原子生效的 generation 标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct McpGeneration(pub u64);

/// 远端 annotations 解析出的 typed 安全提示。
///
/// 解析失败时全字段为 `None`（保守默认）；hints、icons 与其余 annotations
/// 仅作为展示与审计信息，不能授予本地权限。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolSafetyHints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

impl McpToolSafetyHints {
    /// 宽容解析 annotations；失败时返回全 `None`。
    pub fn parse(annotations: Option<&Value>) -> Self {
        annotations
            .and_then(|value| serde_json::from_value::<Self>(value.clone()).ok())
            .unwrap_or_default()
    }
}

/// 固定 generation 内的模型可见 MCP 工具。
#[derive(Debug, Clone, PartialEq)]
pub struct McpRuntimeToolDescriptor {
    pub(crate) computer_use: bool,
    pub server_id: String,
    pub raw_name: String,
    pub exposed_name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Option<Value>,
    pub annotations: Option<Value>,
    pub icons: Option<Value>,
    pub metadata: Option<Value>,
    pub safety_hints: McpToolSafetyHints,
    pub effect: Option<ToolEffect>,
}

/// MCP worker 所有者。
pub struct McpRuntime {
    handle: McpRuntimeHandle,
}

impl fmt::Debug for McpRuntime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("McpRuntime").finish_non_exhaustive()
    }
}

impl McpRuntime {
    /// 启动一个由薄 connector 驱动的 MCP worker。
    ///
    /// 模型可见工具由 agent 的 step 刷新窗口从固定 generation lease 获取，
    /// 再原子安装到该 agent 自己的工具集。
    pub fn new(connector: McpConnector) -> Self {
        let (commands, receiver) = mpsc::unbounded_channel();
        let (updates, _) = broadcast::channel(64);
        let (catalog_updates, catalog) = watch::channel(0);
        let notification_commands = commands.clone();
        let connector = connector.with_tool_list_changed(move |server_id, identity, event| {
            let _ = notification_commands.send(RuntimeCommand::ConnectionEvent {
                server_id,
                identity,
                event,
            });
        });
        let shutdown_completion = ShutdownCompletion::default();
        let handle = McpRuntimeHandle {
            commands: commands.clone(),
            updates: updates.clone(),
            catalog,
            shutdown_completion: shutdown_completion.clone(),
        };
        tokio::spawn(worker::run(
            connector,
            receiver,
            commands,
            updates,
            catalog_updates,
            shutdown_completion,
        ));
        Self { handle }
    }

    /// 返回不携带泛型 Host 的命令句柄。
    pub fn handle(&self) -> McpRuntimeHandle {
        self.handle.clone()
    }
}

/// 产品 facade 和工具持有的非泛型 MCP 命令句柄。
#[derive(Clone)]
pub struct McpRuntimeHandle {
    commands: mpsc::UnboundedSender<RuntimeCommand>,
    updates: broadcast::Sender<()>,
    catalog: watch::Receiver<u64>,
    /// Single-owned closing completion shared by every handle clone and the worker.
    shutdown_completion: ShutdownCompletion,
}

/// Single-owned MCP closing completion shared by every [`McpRuntimeHandle`] clone.
///
/// The first caller drives the worker's one closing command; every other caller (concurrent
/// or a later retry) joins that same completion and observes its recorded result. Once the
/// worker has reliably stopped, a retry is an idempotent success instead of a spurious
/// "runtime stopped" error. A close that was never acknowledged is never guessed as success
/// from a vanished worker: only a real recorded result is replayed.
#[derive(Clone, Default)]
struct ShutdownCompletion {
    recorded: Arc<tokio::sync::Mutex<Option<std::result::Result<(), String>>>>,
    attempt: Arc<tokio::sync::Mutex<()>>,
}

impl ShutdownCompletion {
    async fn recorded(&self) -> Option<std::result::Result<(), String>> {
        self.recorded.lock().await.clone()
    }

    async fn record(&self, result: std::result::Result<(), String>) {
        let mut recorded = self.recorded.lock().await;
        if recorded.is_none() {
            *recorded = Some(result);
        }
    }
}

impl fmt::Debug for McpRuntimeHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("McpRuntimeHandle")
            .finish_non_exhaustive()
    }
}

impl McpRuntimeHandle {
    /// Watches committed changes to the active generation or its lease availability.
    pub fn subscribe_tool_catalog(&self) -> watch::Receiver<u64> {
        self.catalog.clone()
    }

    /// 订阅 generation 或 health 变化通知。
    pub fn subscribe(&self) -> broadcast::Receiver<()> {
        self.updates.subscribe()
    }

    /// 增量应用配置；新 generation 完全探测后才替换当前 generation。
    pub async fn reconcile(
        &self,
        servers: BTreeMap<String, EffectiveMcpServerConfig>,
    ) -> Result<()> {
        let (reply, response) = oneshot::channel();
        self.send(RuntimeCommand::Reconcile { servers, reply })?;
        response.await.map_err(runtime_stopped)?
    }

    /// Applies a host configuration snapshot constrained by its revocable authority.
    /// Expired snapshots cannot publish a generation or authorize new calls.
    pub async fn reconcile_authorized(
        &self,
        servers: BTreeMap<String, EffectiveMcpServerConfig>,
        authorization: any_agent::tool::opaque::ToolAuthorization,
    ) -> Result<()> {
        let (reply, response) = oneshot::channel();
        self.send(RuntimeCommand::ReconcileAuthorized {
            servers,
            authorization,
            reply,
        })?;
        response.await.map_err(runtime_stopped)?
    }

    /// 在现有可用连接上重新发现工具，不重建 transport；返回实际完成的逐服务结果。
    pub async fn refresh_tools(&self) -> Result<McpToolRefreshReport> {
        let (reply, response) = oneshot::channel();
        self.send(RuntimeCommand::RefreshTools { reply })?;
        response.await.map_err(runtime_stopped)?
    }

    /// 显式重置目标连接；范围外 server 继续复用。
    pub async fn reset(
        &self,
        scope: McpResetScope,
        servers: BTreeMap<String, EffectiveMcpServerConfig>,
    ) -> Result<()> {
        let (reply, response) = oneshot::channel();
        self.send(RuntimeCommand::Reset {
            servers,
            scope,
            reply,
        })?;
        response.await.map_err(runtime_stopped)?
    }

    /// Resets selected transports under the same host snapshot validity rules as reconciliation.
    pub async fn reset_authorized(
        &self,
        scope: McpResetScope,
        servers: BTreeMap<String, EffectiveMcpServerConfig>,
        authorization: any_agent::tool::opaque::ToolAuthorization,
    ) -> Result<()> {
        let (reply, response) = oneshot::channel();
        self.send(RuntimeCommand::ResetAuthorized {
            servers,
            scope,
            authorization,
            reply,
        })?;
        response.await.map_err(runtime_stopped)?
    }

    /// 获取本轮固定 generation 的工具与资源 lease。
    pub async fn acquire_turn_lease(&self) -> Result<McpTurnLease> {
        let (reply, response) = oneshot::channel();
        self.send(RuntimeCommand::AcquireLease { reply })?;
        let snapshot = response.await.map_err(runtime_stopped)??;
        Ok(McpTurnLease {
            generation: snapshot.generation,
            authorization: snapshot.authorization,
            tools: Arc::new(snapshot.tools),
            server_ids: Arc::new(snapshot.server_ids),
            resource_server_ids: Arc::new(snapshot.resource_server_ids),
            guard: Arc::new(McpLeaseGuard {
                generation: snapshot.generation,
                handle: self.clone(),
            }),
        })
    }

    /// 返回当前 generation 的兼容 health 快照。
    pub async fn snapshots(&self) -> BTreeMap<String, McpAvailabilitySnapshot> {
        let (reply, response) = oneshot::channel();
        if self.send(RuntimeCommand::Snapshots { reply }).is_err() {
            return BTreeMap::new();
        }
        response.await.unwrap_or_default()
    }

    /// 返回公共无密钥 health 快照。
    pub async fn health_snapshot(&self) -> Result<McpHealthSnapshot> {
        let (reply, response) = oneshot::channel();
        self.send(RuntimeCommand::HealthSnapshot { reply })?;
        response.await.map_err(runtime_stopped)
    }

    /// 返回当前可用于新 turn 的 server 名称。
    pub async fn available_server_names(&self) -> Vec<String> {
        let (reply, response) = oneshot::channel();
        if self
            .send(RuntimeCommand::AvailableServerNames { reply })
            .is_err()
        {
            return Vec::new();
        }
        response.await.unwrap_or_default()
    }

    /// 幂等关闭所有 generation 和 transport session。
    ///
    /// 关闭完成是单一 owned、被所有 handle clone 共享的真实结果：首个调用驱动唯一一次
    /// `Shutdown`，其余调用（并发或稍后重试）join 同一次并读取同一结果。worker 已可靠
    /// 停止时重试是幂等 success；未收到 ACK 时不把 worker 消失猜作 success，只重放真实
    /// 记录的结果或如实返回错误。
    pub async fn shutdown(&self) -> Result<()> {
        let _attempt = self.shutdown_completion.attempt.lock().await;
        if let Some(recorded) = self.shutdown_completion.recorded().await {
            return replay_shutdown(recorded);
        }
        let (reply, response) = oneshot::channel();
        let recorded = match self.send(RuntimeCommand::Shutdown { reply }) {
            Ok(()) => match response.await {
                Ok(Ok(())) => Ok(()),
                Ok(Err(error)) => return Err(error),
                Err(error) => match self.shutdown_completion.recorded().await {
                    Some(recorded) => recorded,
                    None => return Err(runtime_stopped(error)),
                },
            },
            Err(error) => match self.shutdown_completion.recorded().await {
                Some(recorded) => recorded,
                // The worker vanished without acknowledging the close: never guess success.
                None => return Err(error),
            },
        };
        self.shutdown_completion.record(recorded.clone()).await;
        replay_shutdown(recorded)
    }

    pub(super) async fn call_tool(
        &self,
        generation: McpGeneration,
        server_id: String,
        raw_name: String,
        arguments: Value,
        interaction: Option<any_agent::thread::TaskAccess>,
        cancellation: CancellationToken,
    ) -> Result<CallToolResult> {
        let (reply, response) = oneshot::channel();
        self.send(RuntimeCommand::CallTool {
            generation,
            server_id,
            raw_name,
            arguments,
            interaction: interaction.map(Box::new),
            cancellation,
            reply,
        })?;
        response.await.map_err(runtime_stopped)?
    }

    pub(super) async fn resource_query(
        &self,
        generation: McpGeneration,
        server_id: Option<String>,
        operation: ResourceOperation,
        cancellation: CancellationToken,
    ) -> Result<Value> {
        let (reply, response) = oneshot::channel();
        self.send(RuntimeCommand::ResourceQuery {
            generation,
            server_id,
            operation,
            cancellation,
            reply,
        })?;
        response.await.map_err(runtime_stopped)?
    }

    fn send(&self, command: RuntimeCommand) -> Result<()> {
        self.commands
            .send(command)
            .map_err(|_| PureError::ToolExecutionFailed {
                tool: "mcp".to_string(),
                error: "MCP runtime is stopped".to_string(),
            })
    }
}

/// 固定 generation 的 MCP 工具、资源和调用入口。
#[derive(Clone)]
pub struct McpTurnLease {
    generation: McpGeneration,
    authorization: any_agent::tool::opaque::ToolAuthorization,
    tools: Arc<Vec<McpRuntimeToolDescriptor>>,
    server_ids: Arc<Vec<String>>,
    resource_server_ids: Arc<Vec<String>>,
    guard: Arc<McpLeaseGuard>,
}

impl fmt::Debug for McpTurnLease {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("McpTurnLease")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl McpTurnLease {
    /// Captured at publication; subsequent generations cannot change this lease's authority.
    pub fn authorization(&self) -> any_agent::tool::opaque::ToolAuthorization {
        self.authorization.clone()
    }

    pub fn generation(&self) -> McpGeneration {
        self.generation
    }

    pub fn tools(&self) -> &[McpRuntimeToolDescriptor] {
        self.tools.as_slice()
    }

    /// 返回本 generation 已就绪并对本轮可见的 MCP server ID。
    pub fn server_ids(&self) -> &[String] {
        self.server_ids.as_slice()
    }

    /// Reports whether this lease includes a resource-capable service.
    pub fn has_resources(&self) -> bool {
        !self.resource_server_ids.is_empty()
    }

    pub(super) async fn resource_query(
        &self,
        server_id: Option<String>,
        operation: ResourceOperation,
        cancellation: CancellationToken,
    ) -> Result<Value> {
        if !self.authorization.is_active() {
            return Err(worker::expired_authority_error());
        }
        if let Some(server) = server_id {
            if !self.resource_server_ids.contains(&server) {
                return Err(PureError::ToolExecutionFailed {
                    tool: "mcp_resource".into(),
                    error: "server has no resource capability in this lease".into(),
                });
            }
            return self
                .guard
                .handle
                .resource_query(self.generation, Some(server), operation, cancellation)
                .await;
        }
        if let [server] = self.resource_server_ids.as_slice() {
            return self
                .guard
                .handle
                .resource_query(
                    self.generation,
                    Some(server.clone()),
                    operation,
                    cancellation,
                )
                .await;
        }
        let mut values = serde_json::Map::new();
        for server in self.resource_server_ids.iter() {
            let value = self
                .guard
                .handle
                .resource_query(
                    self.generation,
                    Some(server.clone()),
                    operation.clone(),
                    cancellation.clone(),
                )
                .await?;
            values.insert(server.clone(), value);
        }
        Ok(Value::Object(values))
    }
}

#[derive(Debug)]
struct McpLeaseGuard {
    generation: McpGeneration,
    handle: McpRuntimeHandle,
}

impl Drop for McpLeaseGuard {
    fn drop(&mut self) {
        let _ = self.handle.commands.send(RuntimeCommand::ReleaseLease {
            generation: self.generation,
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpResetScope {
    Server { server_id: String },
    All,
}

impl FrozenMcpLease for McpTurnLease {
    type Interaction = any_agent::thread::TaskAccess;
    type Error = PureError;

    fn generation(&self) -> u64 {
        self.generation.0
    }

    fn tool(&self, exposed_name: &str) -> Option<FrozenTool> {
        self.tools
            .iter()
            .find(|tool| tool.exposed_name == exposed_name)
            .map(FrozenTool::from)
    }

    fn resource_server_ids(&self) -> &[String] {
        &self.resource_server_ids
    }

    async fn call_tool(
        &self,
        server_id: String,
        raw_name: String,
        arguments: Value,
        interaction: Option<Self::Interaction>,
        cancellation: CancellationToken,
    ) -> Result<CallToolResult> {
        self.guard
            .handle
            .call_tool(
                self.generation,
                server_id,
                raw_name,
                arguments,
                interaction,
                cancellation,
            )
            .await
    }

    async fn resource_query(
        &self,
        server_id: Option<String>,
        operation: ResourceOperation,
        cancellation: CancellationToken,
    ) -> Result<Value> {
        self.resource_query(server_id, operation, cancellation)
            .await
    }
}

impl From<&McpRuntimeToolDescriptor> for FrozenTool {
    fn from(tool: &McpRuntimeToolDescriptor) -> Self {
        Self {
            server_id: tool.server_id.clone(),
            raw_name: tool.raw_name.clone(),
            exposed_name: tool.exposed_name.clone(),
            description: tool.description.clone(),
            input_schema: tool.input_schema.clone(),
            output_schema: tool.output_schema.clone(),
        }
    }
}

pub(super) struct LeaseSnapshot {
    generation: McpGeneration,
    authorization: any_agent::tool::opaque::ToolAuthorization,
    tools: Vec<McpRuntimeToolDescriptor>,
    server_ids: Vec<String>,
    resource_server_ids: Vec<String>,
}

pub(super) enum RuntimeCommand {
    ReconcileAuthorized {
        servers: BTreeMap<String, EffectiveMcpServerConfig>,
        authorization: any_agent::tool::opaque::ToolAuthorization,
        reply: oneshot::Sender<Result<()>>,
    },
    ResetAuthorized {
        servers: BTreeMap<String, EffectiveMcpServerConfig>,
        scope: McpResetScope,
        authorization: any_agent::tool::opaque::ToolAuthorization,
        reply: oneshot::Sender<Result<()>>,
    },
    Reconcile {
        servers: BTreeMap<String, EffectiveMcpServerConfig>,
        reply: oneshot::Sender<Result<()>>,
    },
    Reset {
        servers: BTreeMap<String, EffectiveMcpServerConfig>,
        scope: McpResetScope,
        reply: oneshot::Sender<Result<()>>,
    },
    RefreshTools {
        reply: oneshot::Sender<Result<McpToolRefreshReport>>,
    },
    AcquireLease {
        reply: oneshot::Sender<Result<LeaseSnapshot>>,
    },
    ReleaseLease {
        generation: McpGeneration,
    },
    Snapshots {
        reply: oneshot::Sender<BTreeMap<String, McpAvailabilitySnapshot>>,
    },
    HealthSnapshot {
        reply: oneshot::Sender<McpHealthSnapshot>,
    },
    AvailableServerNames {
        reply: oneshot::Sender<Vec<String>>,
    },
    CallTool {
        generation: McpGeneration,
        server_id: String,
        raw_name: String,
        arguments: Value,
        interaction: Option<Box<any_agent::thread::TaskAccess>>,
        cancellation: CancellationToken,
        reply: oneshot::Sender<Result<CallToolResult>>,
    },
    ResourceQuery {
        generation: McpGeneration,
        server_id: Option<String>,
        operation: ResourceOperation,
        cancellation: CancellationToken,
        reply: oneshot::Sender<Result<Value>>,
    },
    MarkUnavailable {
        identity: Arc<super::connector::ConnectionIdentity>,
        server_id: String,
        error: String,
    },
    ConnectionEvent {
        server_id: String,
        identity: Arc<super::connector::ConnectionIdentity>,
        event: super::connector::ConnectionEvent,
    },
    Shutdown {
        reply: oneshot::Sender<Result<()>>,
    },
}

fn runtime_stopped(error: oneshot::error::RecvError) -> PureError {
    PureError::ToolExecutionFailed {
        tool: "mcp".to_string(),
        error: format!("MCP runtime response channel closed: {error}"),
    }
}

/// Rebuild the typed `Result` for a recorded closing completion.
fn replay_shutdown(result: std::result::Result<(), String>) -> Result<()> {
    result.map_err(|message| PureError::ToolExecutionFailed {
        tool: "mcp".to_string(),
        error: message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refresh_tools_reports_dropped_worker_response_and_receiver() {
        let (commands, mut receiver) = mpsc::unbounded_channel();
        let (updates, _) = broadcast::channel(1);
        let handle = McpRuntimeHandle {
            commands,
            updates,
            catalog: watch::channel(0).1,
            shutdown_completion: ShutdownCompletion::default(),
        };
        let request_handle = handle.clone();
        let request = tokio::spawn(async move { request_handle.refresh_tools().await });
        let RuntimeCommand::RefreshTools { reply } = receiver.recv().await.unwrap() else {
            panic!("expected explicit tool refresh");
        };
        drop(reply);
        let error = tokio::time::timeout(std::time::Duration::from_secs(1), request)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("response channel closed"));
        drop(receiver);
        assert!(
            handle
                .refresh_tools()
                .await
                .unwrap_err()
                .to_string()
                .contains("runtime is stopped")
        );
    }
}
