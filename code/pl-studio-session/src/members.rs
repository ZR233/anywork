//! Concrete resident members of one Session generation.
//!
//! The caller mutates this index only under the existing generation transaction lock.
//! Host attachments carry physical cleanup resources, not admission or membership state.
use crate::native_resources::CleanupGate;
use crate::{AgentId, SessionId, ThreadAssemblyError};
use any_agent::thread::{AgentHost, ThreadLifecycle};
use pl_studio_protocol::{AgentBackendKind, AgentBinding, AgentThreadIdentity};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt,
    sync::Arc,
};

mod admission;
mod close_graph;

pub use admission::MemberAdmission;

/// Typed backend pair owned by a Session generation (`Session -> Agent -> Thread -> Ctx`).
///
/// Replaces type-erased `dyn Any` downcasts between `pl-studio-session` and `pl-studio-runtime`.
pub trait SessionBackends: fmt::Debug + Send + Sync + 'static {
    type NativeCtx: crate::session_state::NativePreparationHost;
    type AcpThread: AcpMemberHost;
}

/// 一个代次内成员的唯一索引：以 `AgentId -> AgentInstance<B>` 为规范所有权表（`Session -> Agent -> Thread -> Ctx`），
/// 并维护受封装的 `thread_id -> AgentId` 索引与冷成员保留地址。所有写入必须经本类型方法，杜绝双表漂移。
#[derive(Debug)]
pub struct EntryRegistry<B: SessionBackends> {
    agents: BTreeMap<AgentId, AgentInstance<B>>,
    thread_to_agent: BTreeMap<String, AgentId>,
    by_agent: BTreeMap<AgentId, String>,
}

impl<B: SessionBackends> Default for EntryRegistry<B> {
    fn default() -> Self {
        Self {
            agents: BTreeMap::new(),
            thread_to_agent: BTreeMap::new(),
            by_agent: BTreeMap::new(),
        }
    }
}

impl<B: SessionBackends> EntryRegistry<B> {
    /// 按 Thread id 读取已物化成员（经 `thread_to_agent -> agents` 一致索引）。
    pub fn get(&self, thread_id: &str) -> Option<&AgentInstance<B>> {
        let agent = self.thread_to_agent.get(thread_id)?;
        self.agents.get(agent)
    }

    /// 按 Thread id 可变访问已物化成员。
    pub fn get_mut(&mut self, thread_id: &str) -> Option<&mut AgentInstance<B>> {
        let agent = self.thread_to_agent.get(thread_id)?;
        self.agents.get_mut(agent)
    }

    /// 按 AgentId 读取已物化成员。
    pub fn get_by_agent(&self, agent: &AgentId) -> Option<&AgentInstance<B>> {
        self.agents.get(agent)
    }

    pub fn contains_thread(&self, thread_id: &str) -> bool {
        self.thread_to_agent.contains_key(thread_id)
    }

    pub fn len(&self) -> usize {
        self.agents.len()
    }

    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &AgentInstance<B>)> {
        self.thread_to_agent
            .iter()
            .filter_map(|(thread_id, agent)| {
                self.agents
                    .get(agent)
                    .map(|entry| (thread_id.as_str(), entry))
            })
    }

    pub fn values(&self) -> impl Iterator<Item = &AgentInstance<B>> {
        self.agents.values()
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut AgentInstance<B>> {
        self.agents.values_mut()
    }

    pub fn thread_ids(&self) -> impl Iterator<Item = &str> {
        self.thread_to_agent.keys().map(String::as_str)
    }

    /// 该 Agent id 当前保留的规范 Thread 地址。
    pub fn thread_of(&self, agent: &AgentId) -> Option<&str> {
        self.by_agent.get(agent).map(String::as_str)
    }

    /// 是否有 Agent id 保留的规范地址指向 `thread`。
    pub fn retains_address_of(&self, thread: &str) -> bool {
        self.by_agent.values().any(|current| current == thread)
    }

    /// 为尚未物化的成员保留规范 Thread 地址，不写入任何条目。同一 Agent id 已保留其它
    /// 地址时不写入并返回该地址；地址相同则保持不变。检查与写入在同一次 entry 匹配内
    /// 完成，返回的借用不与插入交叠。
    pub fn reserve_address(&mut self, agent: &AgentId, thread: &str) -> Result<(), &str> {
        match self.by_agent.entry(agent.clone()) {
            Entry::Occupied(current) if current.get() != thread => Err(current.into_mut()),
            Entry::Occupied(_) => Ok(()),
            Entry::Vacant(vacant) => {
                vacant.insert(thread.to_owned());
                Ok(())
            }
        }
    }

    /// 只退役成员条目并保留其规范地址，让已物化的后代仍能解析父 Thread。
    pub fn retire_entry_retaining_address(&mut self, id: &str) -> Option<AgentInstance<B>> {
        let agent = self.thread_to_agent.remove(id)?;
        self.agents.remove(&agent)
    }

    pub fn insert_entry(&mut self, id: String, entry: AgentInstance<B>) {
        let agent = entry.identity.agent_id.clone();
        if let Some(previous_agent) = self.thread_to_agent.insert(id.clone(), agent.clone())
            && previous_agent != agent
        {
            self.agents.remove(&previous_agent);
        }
        if let Some(previous) = self.agents.insert(agent.clone(), entry)
            && previous.identity.thread_id.as_str() != id
            && self
                .thread_to_agent
                .get(previous.identity.thread_id.as_str())
                == Some(&agent)
        {
            self.thread_to_agent
                .remove(previous.identity.thread_id.as_str());
        }
        self.by_agent.insert(agent, id);
    }

    /// 移除成员条目及其规范地址；地址已被其它 Thread 保留时不动它。
    pub fn remove_entry(&mut self, id: &str) -> Option<AgentInstance<B>> {
        let agent = self.thread_to_agent.remove(id)?;
        let entry = self.agents.remove(&agent)?;
        if self.thread_of(&entry.identity.agent_id) == Some(id) {
            self.by_agent.remove(&entry.identity.agent_id);
        }
        Some(entry)
    }

    /// 成员树父 Thread。只用冻结 `parent_agent_id` 解析，不从运行时字段回退。
    pub fn membership_parent(&self, entry: &AgentInstance<B>) -> Option<&str> {
        entry
            .identity
            .parent_agent_id
            .as_ref()
            .and_then(|parent| self.by_agent.get(parent))
            .map(String::as_str)
    }
}

/// ACP's local connection owner is kept alive by the entry. Session owns the
/// admission and retirement decision; the physical owner settles its original
/// local close task and reports the actual outcome, without exposing peer state.
pub trait AcpMemberHost: fmt::Debug + Send + Sync + 'static {
    fn cancel(&self);
    fn is_cancelled(&self) -> bool;
    fn instance(&self) -> u64;
    fn has_session(&self) -> bool;
    fn has_preparation_obligations(&self) -> bool;

    fn close_member(
        self: Arc<Self>,
        purpose: pl_studio_storage::ClosePurpose,
        wait: crate::shutdown::CloseWait,
    ) -> futures::future::BoxFuture<'static, Result<(), crate::ThreadAssemblyError>>;
}

/// Exact Native preparation context, workspace use and attached storage retained by an entry.
#[derive(Debug)]
pub struct NativeMemberAttachment<N: crate::session_state::NativePreparationHost> {
    pub resources: Arc<N>,
    pub workspace_usage: Option<crate::workspace_preparation::WorkspaceUsageLease>,
    pub close_storage: Option<crate::close_storage::CloseStorage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryPurpose {
    Execution,
    CloseStorage,
    ReportReceiver,
}

/// 一个已物化成员（`Session -> Agent -> Thread -> Ctx` 中的 Agent 节点）。冷成员不构造本对象。
#[derive(Debug)]
pub struct AgentInstance<B: SessionBackends> {
    pub identity: AgentThreadIdentity,
    pub binding: AgentBinding,
    pub runtime: AgentRuntime<B>,
}

#[derive(Debug)]
pub enum AgentRuntime<B: SessionBackends> {
    Native(Box<NativeThreadRuntime<B::NativeCtx>>),
    Acp(Arc<B::AcpThread>),
}

impl<B: SessionBackends> AgentInstance<B> {
    pub fn native(&self) -> Result<&NativeThreadRuntime<B::NativeCtx>, ThreadAssemblyError> {
        match &self.runtime {
            AgentRuntime::Native(native) => Ok(native),
            AgentRuntime::Acp(_) => Err(ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Acp,
            }),
        }
    }

    pub fn native_mut(
        &mut self,
    ) -> Result<&mut NativeThreadRuntime<B::NativeCtx>, ThreadAssemblyError> {
        match &mut self.runtime {
            AgentRuntime::Native(native) => Ok(native),
            AgentRuntime::Acp(_) => Err(ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Acp,
            }),
        }
    }

    pub fn acp(&self) -> Result<&Arc<B::AcpThread>, ThreadAssemblyError> {
        match &self.runtime {
            AgentRuntime::Acp(acp) => Ok(acp),
            AgentRuntime::Native(_) => Err(ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Native,
            }),
        }
    }

    /// Backend availability for parent/child scope checks, not execution authorization.
    pub fn is_open(&self) -> bool {
        match &self.runtime {
            AgentRuntime::Native(native) => native.is_executable(),
            AgentRuntime::Acp(acp) => !acp.is_cancelled(),
        }
    }

    pub fn cancel(&self) {
        match &self.runtime {
            AgentRuntime::Native(native) => {
                native.thread.request_shutdown();
            }
            AgentRuntime::Acp(acp) => acp.cancel(),
        }
    }
}

/// 一个已登记 Native 成员的产品线程对象（`Thread -> Ctx`）。
///
/// 执行状态、工具与检查点由 `any-agent` 持有；这里直接强类型组合本线程上下文（`attachment.resources`）
/// 以及会话关闭、存储交接和发布资格所需的产品句柄，不复制 core 的 activeTurn。
#[derive(Debug)]
pub struct NativeThreadRuntime<N: crate::session_state::NativePreparationHost> {
    pub attachment: NativeMemberAttachment<N>,
    pub purpose: EntryPurpose,
    pub published_resources_closed: bool,
    /// Studio 只在显式关闭标记持久后发布 `Some`。普通退役保持 `None`，消费默认 Preserve。
    pub workspace_disposition: Option<pl_tool::collaboration::thread::WorkspaceRelease>,
    pub cleanup: Arc<CleanupGate>,
    pub execution: any_agent::thread::input::InputDriverOptions,
    pub incarnation: Arc<()>,
    /// 调用方显式给出的父 Thread id，只用于调用者匹配，不是成员树边。
    pub parent_id: Option<String>,
    pub ready: bool,
    pub thread: AgentHost,
}

impl<N: crate::session_state::NativePreparationHost> NativeThreadRuntime<N> {
    pub fn ctx(&self) -> &Arc<N> {
        &self.attachment.resources
    }
}

/// Product identity selected before allocating physical resources.
#[derive(Debug, Clone)]
pub struct ThreadActivation {
    pub agent: AgentThreadIdentity,
    pub parent_thread_id: Option<crate::ThreadId>,
    pub binding: AgentBinding,
}

impl ThreadActivation {
    pub fn id(&self) -> &str {
        self.agent.thread_id.as_str()
    }

    pub fn parent_id(&self) -> Option<&str> {
        self.parent_thread_id.as_ref().map(crate::ThreadId::as_str)
    }

    pub fn ensure_native(&self) -> Result<(), ThreadAssemblyError> {
        match &self.binding {
            AgentBinding::Native(_) => Ok(()),
            AgentBinding::Acp(_) => Err(ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Acp,
            }),
        }
    }
}

impl<N: crate::session_state::NativePreparationHost> NativeThreadRuntime<N> {
    pub fn is_executable(&self) -> bool {
        self.ready && self.thread.snapshot().lifecycle == ThreadLifecycle::Open
    }
}

impl<B: SessionBackends> EntryRegistry<B> {
    pub fn register_paused_native(
        &mut self,
        id: String,
        activation: ThreadActivation,
        thread: AgentHost,
        execution: any_agent::thread::input::InputDriverOptions,
        parent_id: Option<String>,
        attachment: NativeMemberAttachment<B::NativeCtx>,
    ) {
        self.insert_entry(
            id,
            AgentInstance {
                identity: activation.agent,
                binding: activation.binding,
                runtime: AgentRuntime::Native(Box::new(NativeThreadRuntime {
                    attachment,
                    purpose: EntryPurpose::Execution,
                    published_resources_closed: false,
                    workspace_disposition: None,
                    cleanup: Arc::new(CleanupGate::default()),
                    execution,
                    incarnation: Arc::new(()),
                    parent_id,
                    ready: false,
                    thread,
                })),
            },
        );
    }

    pub fn register_acp(
        &mut self,
        identity: AgentThreadIdentity,
        binding: AgentBinding,
        host: Arc<B::AcpThread>,
    ) {
        self.insert_entry(
            identity.thread_id.to_string(),
            AgentInstance {
                identity,
                binding,
                runtime: AgentRuntime::Acp(host),
            },
        );
    }

    /// Read resident Native members regardless of execution readiness or closure.
    pub fn observed_thread(&self, id: &str) -> Option<AgentHost> {
        Some(self.get(id)?.native().ok()?.thread.clone())
    }

    pub fn observed_threads(&self) -> Vec<(String, AgentHost)> {
        self.iter()
            .filter_map(|(id, entry)| Some((id.to_owned(), entry.native().ok()?.thread.clone())))
            .collect()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ThreadActivation {
    pub fn native_test(id: &str, parent_id: Option<&str>) -> Self {
        Self {
            agent: AgentThreadIdentity {
                session_id: crate::SessionId::new("test-session").expect("valid test session"),
                agent_id: crate::AgentId::new(id).expect("valid test agent"),
                parent_agent_id: parent_id
                    .map(crate::AgentId::new)
                    .transpose()
                    .expect("valid test parent agent"),
                thread_id: crate::ThreadId::new(id).expect("valid test Thread"),
            },
            parent_thread_id: parent_id
                .map(crate::ThreadId::new)
                .transpose()
                .expect("valid test parent Thread"),
            binding: crate::AgentBinding::Native(pl_studio_protocol::NativeAgentConfig {
                route: None,
                system_instructions: None,
            }),
        }
    }
}

impl<B: SessionBackends> EntryRegistry<B> {
    pub fn unpublish_native(&mut self, id: &str) -> Option<(Arc<()>, AgentHost)> {
        let native = self.get_mut(id)?.native_mut().ok()?;
        native.ready = false;
        Some((native.incarnation.clone(), native.thread.clone()))
    }

    /// The caller has acknowledged physical retirement. A stale completion must not
    /// remove a replacement at the same address.
    pub fn finish_native_retirement(
        &mut self,
        id: &str,
        incarnation: &Arc<()>,
    ) -> Option<AgentInstance<B>> {
        let native = self.get(id)?.native().ok()?;
        if !Arc::ptr_eq(&native.incarnation, incarnation) {
            return None;
        }
        self.remove_entry(id)
    }

    pub fn finish_acp_retirement(
        &mut self,
        id: &str,
        closed: &B::AcpThread,
        retain_address: bool,
    ) -> Option<AgentInstance<B>> {
        let AgentRuntime::Acp(current) = &self.get(id)?.runtime else {
            return None;
        };
        if !std::ptr::eq(Arc::as_ptr(current), closed) {
            return None;
        }
        if retain_address {
            self.retire_entry_retaining_address(id)
        } else {
            self.remove_entry(id)
        }
    }
}

impl ThreadActivation {
    /// Consume explicit publication identity or consult the concrete committed directory.
    /// An unknown Thread address never becomes an Agent identity.
    pub fn resolve_native(
        explicit: Option<Self>,
        directory: Option<&crate::directory_state::StudioDirectoryState>,
        session: &SessionId,
        thread_id: &str,
    ) -> Result<Self, ThreadAssemblyError> {
        let activation = match explicit {
            Some(activation) => activation,
            None => {
                let (agent, binding, parent_thread_id) = directory
                    .and_then(|directory| directory.agent_execution_identity(thread_id))
                    .ok_or_else(|| ThreadAssemblyError::Identity(thread_id.to_owned()))?;
                Self {
                    agent,
                    binding,
                    parent_thread_id,
                }
            }
        };
        activation.ensure_native()?;
        if &activation.agent.session_id != session || activation.id() != thread_id {
            return Err(ThreadAssemblyError::Identity(thread_id.to_owned()));
        }
        Ok(activation)
    }
}
