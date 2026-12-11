//! Concrete resident members of one Session generation.
//!
//! The caller mutates this index only under the existing generation transaction lock.
//! Host attachments carry physical cleanup resources, not admission or membership state.
use crate::native_resources::CleanupGate;
use crate::{AgentId, SessionId, ThreadAssemblyError};
use any_agent::thread::{AgentHost, ThreadLifecycle};
use pl_studio_protocol::{AgentBackendKind, AgentBinding, AgentThreadIdentity};
use std::{
    any::Any,
    collections::{BTreeMap, btree_map::Entry},
    fmt,
    sync::Arc,
};

mod admission;
mod close_graph;

pub use admission::MemberAdmission;

/// 一个代次内成员的唯一索引：按 Thread id 的成员条目，以及按 Agent id 保留的规范
/// Thread 地址（活动成员或尚未物化的冷目录成员）。两个索引的写入只经过本类型的方法：
/// `entries` 暂供直读，Agent id 索引不对调用者开放。
#[derive(Debug, Default)]
pub struct EntryRegistry {
    pub entries: BTreeMap<String, AgentInstance>,
    by_agent: BTreeMap<AgentId, String>,
}

impl EntryRegistry {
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
    pub fn retire_entry_retaining_address(&mut self, id: &str) -> Option<AgentInstance> {
        self.entries.remove(id)
    }
}

impl EntryRegistry {
    pub fn insert_entry(&mut self, id: String, entry: AgentInstance) {
        self.by_agent
            .insert(entry.identity.agent_id.clone(), id.clone());
        self.entries.insert(id, entry);
    }

    /// 移除成员条目及其规范地址；地址已被其它 Thread 保留时不动它。
    pub fn remove_entry(&mut self, id: &str) -> Option<AgentInstance> {
        let entry = self.entries.remove(id)?;
        if self.thread_of(&entry.identity.agent_id) == Some(id) {
            self.by_agent.remove(&entry.identity.agent_id);
        }
        Some(entry)
    }

    /// 成员树父 Thread。只用冻结 `parent_agent_id` 解析，不从运行时字段回退。
    pub fn membership_parent(&self, entry: &AgentInstance) -> Option<&str> {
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
pub trait AcpMemberHost: Any + fmt::Debug + Send + Sync {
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

/// The host's per-member workspace lease, close storage and physical tool attachments.
/// Only the host that attached them reads or mutates these handles, under the same lock.
pub struct NativeMemberAttachment(Box<dyn Any + Send + Sync>);

impl NativeMemberAttachment {
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self(Box::new(value))
    }

    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }

    pub fn get_mut<T: Any>(&mut self) -> Option<&mut T> {
        self.0.downcast_mut()
    }
}

impl fmt::Debug for NativeMemberAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeMemberAttachment")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryPurpose {
    Execution,
    CloseStorage,
    ReportReceiver,
}

/// 一个已物化成员。冷成员不构造本对象。
#[derive(Debug)]
pub struct AgentInstance {
    pub identity: AgentThreadIdentity,
    pub binding: AgentBinding,
    pub runtime: AgentRuntime,
}

#[derive(Debug)]
pub enum AgentRuntime {
    Native(Box<NativeThreadRuntime>),
    Acp(Arc<dyn AcpMemberHost>),
}

impl AgentInstance {
    pub fn native(&self) -> Result<&NativeThreadRuntime, ThreadAssemblyError> {
        match &self.runtime {
            AgentRuntime::Native(native) => Ok(native),
            AgentRuntime::Acp(_) => Err(ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Acp,
            }),
        }
    }

    pub fn native_mut(&mut self) -> Result<&mut NativeThreadRuntime, ThreadAssemblyError> {
        match &mut self.runtime {
            AgentRuntime::Native(native) => Ok(native),
            AgentRuntime::Acp(_) => Err(ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Acp,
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

/// 一个已登记 Native 成员的产品资源。
///
/// 执行状态、工具与检查点由 `any-agent` 持有；这里只组合会话关闭、存储交接和
/// 发布资格所需的产品句柄，不复制 core 的 activeTurn。
/// 字段来自原全局 `Entry` 的 Native 资源组合。成员关系不在这里用 Thread id 推断。
#[derive(Debug)]
pub struct NativeThreadRuntime {
    pub attachment: NativeMemberAttachment,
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

impl NativeThreadRuntime {
    pub fn is_executable(&self) -> bool {
        self.ready && self.thread.snapshot().lifecycle == ThreadLifecycle::Open
    }
}

impl EntryRegistry {
    pub fn register_paused_native(
        &mut self,
        id: String,
        activation: ThreadActivation,
        thread: AgentHost,
        execution: any_agent::thread::input::InputDriverOptions,
        parent_id: Option<String>,
        attachment: NativeMemberAttachment,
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
        host: Arc<dyn AcpMemberHost>,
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
        Some(self.entries.get(id)?.native().ok()?.thread.clone())
    }

    pub fn observed_threads(&self) -> Vec<(String, AgentHost)> {
        self.entries
            .iter()
            .filter_map(|(id, entry)| Some((id.clone(), entry.native().ok()?.thread.clone())))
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

impl EntryRegistry {
    pub fn unpublish_native(&mut self, id: &str) -> Option<(Arc<()>, AgentHost)> {
        let native = self.entries.get_mut(id)?.native_mut().ok()?;
        native.ready = false;
        Some((native.incarnation.clone(), native.thread.clone()))
    }

    /// The caller has acknowledged physical retirement. A stale completion must not
    /// remove a replacement at the same address.
    pub fn finish_native_retirement(
        &mut self,
        id: &str,
        incarnation: &Arc<()>,
    ) -> Option<AgentInstance> {
        let native = self.entries.get(id)?.native().ok()?;
        if !Arc::ptr_eq(&native.incarnation, incarnation) {
            return None;
        }
        self.remove_entry(id)
    }

    pub fn finish_acp_retirement(
        &mut self,
        id: &str,
        closed: &dyn AcpMemberHost,
        retain_address: bool,
    ) -> Option<AgentInstance> {
        let AgentRuntime::Acp(current) = &self.entries.get(id)?.runtime else {
            return None;
        };
        // The caller retains the same allocation through the physical close; compare its
        // address, not the trait object's metadata or the remotely supplied session ID.
        if !std::ptr::addr_eq(Arc::as_ptr(current), closed) {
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
