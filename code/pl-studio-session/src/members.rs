//! Concrete resident members of one Session generation.
//!
//! The caller mutates this index only under the existing generation transaction lock.
//! Host attachments carry physical cleanup resources, not admission or membership state.
use crate::native_resources::CleanupGate;
use crate::{AgentId, SessionId, ThreadAssemblyError};
use any_agent::thread::{AgentHost, ThreadLifecycle};
use pl_studio_protocol::{AgentBackendKind, AgentBinding, AgentThreadIdentity};
use std::{collections::BTreeMap, fmt, sync::Arc};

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

/// 一个代次内成员的规范槽位：
/// - `Cold`：已保留的规范地址（尚未物化，或退役后为后代保留父地址）；
/// - `Resident`：已物化成员（`Session -> Agent -> Thread -> Ctx`）。
#[derive(Debug)]
enum AgentSlot<B: SessionBackends> {
    Cold { thread_id: crate::ThreadId },
    Resident(AgentInstance<B>),
}

impl<B: SessionBackends> AgentSlot<B> {
    fn thread_id(&self) -> &crate::ThreadId {
        match self {
            Self::Cold { thread_id } => thread_id,
            Self::Resident(instance) => &instance.identity.thread_id,
        }
    }

    fn resident(&self) -> Option<&AgentInstance<B>> {
        match self {
            Self::Cold { .. } => None,
            Self::Resident(instance) => Some(instance),
        }
    }

    fn resident_mut(&mut self) -> Option<&mut AgentInstance<B>> {
        match self {
            Self::Cold { .. } => None,
            Self::Resident(instance) => Some(instance),
        }
    }
}

/// 一个代次内成员的唯一索引：以 `AgentId -> AgentSlot<B>` 为唯一规范所有权表（`Session -> Agent -> Thread -> Ctx`），
/// 并维护 1:1 覆盖所有槽位（含冷成员）的强类型 `ThreadId -> AgentId` 反向索引。
/// 所有写入均经显式前置校验，禁止静默覆盖现存成员或在持锁内丢弃旧实例。
#[derive(Debug)]
pub struct EntryRegistry<B: SessionBackends> {
    slots: BTreeMap<AgentId, AgentSlot<B>>,
    thread_to_agent: BTreeMap<crate::ThreadId, AgentId>,
}

impl<B: SessionBackends> Default for EntryRegistry<B> {
    fn default() -> Self {
        Self {
            slots: BTreeMap::new(),
            thread_to_agent: BTreeMap::new(),
        }
    }
}

impl<B: SessionBackends> EntryRegistry<B> {
    /// 按 Thread id 读取已物化成员，并校验主表与反向索引一致。
    pub fn get(&self, thread_id: &str) -> Option<&AgentInstance<B>> {
        let agent = self.thread_to_agent.get(thread_id)?;
        let slot = self
            .slots
            .get(agent)
            .expect("EntryRegistry invariant violated: thread_to_agent points to missing AgentId");
        debug_assert_eq!(slot.thread_id().as_str(), thread_id);
        slot.resident()
    }

    /// 按 Thread id 可变访问 Native 后端运行时（不暴露 `&mut AgentInstance`，防止外部修改 `identity`）。
    pub fn native_mut(
        &mut self,
        thread_id: &str,
    ) -> Option<&mut NativeThreadRuntime<B::NativeCtx>> {
        let agent = self.thread_to_agent.get(thread_id)?;
        let slot = self
            .slots
            .get_mut(agent)
            .expect("EntryRegistry invariant violated: thread_to_agent points to missing AgentId");
        debug_assert_eq!(slot.thread_id().as_str(), thread_id);
        slot.resident_mut()?.native_mut().ok()
    }

    /// 撤销成员执行发布资格：Native 置 `ready = false`，ACP 触发 `cancel()`。
    pub fn unpublish_or_cancel_member(&mut self, thread_id: &str) {
        let Some(agent) = self.thread_to_agent.get(thread_id) else {
            return;
        };
        let slot = self
            .slots
            .get_mut(agent)
            .expect("EntryRegistry invariant violated: thread_to_agent points to missing AgentId");
        if let Some(instance) = slot.resident_mut() {
            match &mut instance.runtime {
                AgentRuntime::Native(native) => native.ready = false,
                AgentRuntime::Acp(acp) => acp.cancel(),
            }
        }
    }

    /// 按 AgentId 读取已物化成员。
    pub fn get_by_agent(&self, agent: &AgentId) -> Option<&AgentInstance<B>> {
        self.slots.get(agent).and_then(AgentSlot::resident)
    }

    /// 是否有已物化的成员占用该 Thread id。
    pub fn contains_thread(&self, thread_id: &str) -> bool {
        self.get(thread_id).is_some()
    }

    /// 已物化成员数量（不含纯冷地址槽）。
    pub fn len(&self) -> usize {
        self.slots
            .values()
            .filter(|slot| matches!(slot, AgentSlot::Resident(_)))
            .count()
    }

    /// 是否没有任何已物化成员。
    pub fn is_empty(&self) -> bool {
        self.slots
            .values()
            .all(|slot| matches!(slot, AgentSlot::Cold { .. }))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &AgentInstance<B>)> {
        self.slots.values().filter_map(|slot| {
            let entry = slot.resident()?;
            debug_assert_eq!(
                self.thread_to_agent.get(&entry.identity.thread_id),
                Some(&entry.identity.agent_id)
            );
            Some((entry.identity.thread_id.as_str(), entry))
        })
    }

    pub fn values(&self) -> impl Iterator<Item = &AgentInstance<B>> {
        self.slots.values().filter_map(AgentSlot::resident)
    }

    pub fn native_values_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut NativeThreadRuntime<B::NativeCtx>> {
        self.slots
            .values_mut()
            .filter_map(|slot| slot.resident_mut()?.native_mut().ok())
    }

    pub fn thread_ids(&self) -> impl Iterator<Item = &str> {
        self.values().map(|entry| entry.identity.thread_id.as_str())
    }

    /// 该 Agent id 当前保留的规范 Thread 地址（覆盖冷成员与已物化成员）。
    pub fn thread_of(&self, agent: &AgentId) -> Option<&str> {
        self.slots.get(agent).map(|slot| slot.thread_id().as_str())
    }

    /// 是否有 Agent id 保留的规范地址指向 `thread`（覆盖冷成员与已物化成员）。
    pub fn retains_address_of(&self, thread: &str) -> bool {
        self.thread_to_agent.contains_key(thread)
    }

    /// 为尚未物化的成员保留规范 Thread 地址（写入 `Cold` 槽）。
    /// 同一 `(agent, thread)` 幂等返回 `Ok(())`；与现存任意 Agent/Thread 绑定冲突时拒绝且不改状态。
    pub fn reserve_address(
        &mut self,
        agent: &AgentId,
        thread: &crate::ThreadId,
    ) -> Result<(), ThreadAssemblyError> {
        if let Some(existing) = self.slots.get(agent) {
            return if existing.thread_id() == thread {
                Ok(())
            } else {
                Err(ThreadAssemblyError::Identity(thread.to_string()))
            };
        }
        if let Some(existing_agent) = self.thread_to_agent.get(thread) {
            return if existing_agent == agent {
                Ok(())
            } else {
                Err(ThreadAssemblyError::Identity(thread.to_string()))
            };
        }
        self.slots.insert(
            agent.clone(),
            AgentSlot::Cold {
                thread_id: thread.clone(),
            },
        );
        self.thread_to_agent.insert(thread.clone(), agent.clone());
        Ok(())
    }

    /// 只退役已物化成员并保留其规范地址（转为 `Cold` 槽），让已物化后代仍能解析父 Thread。
    /// 返回被移除的实例由调用方在锁外释放。
    pub fn retire_entry_retaining_address(&mut self, id: &str) -> Option<AgentInstance<B>> {
        let agent = self.thread_to_agent.get(id)?.clone();
        let slot = self.slots.get_mut(&agent)?;
        if !matches!(slot, AgentSlot::Resident(_)) {
            return None;
        }
        let thread_id = slot.thread_id().clone();
        match std::mem::replace(slot, AgentSlot::Cold { thread_id }) {
            AgentSlot::Resident(instance) => Some(instance),
            AgentSlot::Cold { .. } => unreachable!(),
        }
    }

    /// 原子写入或将同身份的 `Cold` 槽升级为 `Resident`；禁止覆盖任何已物化成员或冲突地址。
    /// 冲突时把被拒绝的 `AgentInstance` 归还调用方以便锁外释放。
    pub fn insert_entry(
        &mut self,
        entry: AgentInstance<B>,
    ) -> Result<(), Box<(AgentInstance<B>, ThreadAssemblyError)>> {
        // All publication paths, including storage-only owners, converge here. Reject
        // before changing either index and return the physical owner for caller cleanup.
        let backend = entry.binding.backend();
        let runtime_backend = match &entry.runtime {
            AgentRuntime::Native(_) => AgentBackendKind::Native,
            AgentRuntime::Acp(_) => AgentBackendKind::Acp,
        };
        if backend != runtime_backend {
            return Err(Box::new((
                entry,
                ThreadAssemblyError::UnsupportedBackend { backend },
            )));
        }
        let agent = entry.identity.agent_id.clone();
        let thread_id = entry.identity.thread_id.clone();
        match self.slots.get(&agent) {
            Some(AgentSlot::Resident(_)) => {
                return Err(Box::new((
                    entry,
                    ThreadAssemblyError::Identity(thread_id.to_string()),
                )));
            }
            Some(AgentSlot::Cold {
                thread_id: reserved,
            }) if *reserved != thread_id => {
                return Err(Box::new((
                    entry,
                    ThreadAssemblyError::Identity(thread_id.to_string()),
                )));
            }
            Some(AgentSlot::Cold { .. }) | None => {}
        }
        if let Some(existing_agent) = self.thread_to_agent.get(&thread_id)
            && *existing_agent != agent
        {
            return Err(Box::new((
                entry,
                ThreadAssemblyError::Identity(thread_id.to_string()),
            )));
        }
        self.slots.insert(agent.clone(), AgentSlot::Resident(entry));
        self.thread_to_agent.insert(thread_id, agent);
        Ok(())
    }

    /// 移除已物化成员条目及其规范地址，返回被移除的实例由调用方在锁外释放。
    pub fn remove_entry(&mut self, id: &str) -> Option<AgentInstance<B>> {
        let agent = self.thread_to_agent.get(id)?.clone();
        if !matches!(self.slots.get(&agent), Some(AgentSlot::Resident(_))) {
            return None;
        }
        self.thread_to_agent.remove(id);
        match self.slots.remove(&agent) {
            Some(AgentSlot::Resident(instance)) => Some(instance),
            _ => None,
        }
    }

    /// 成员树父 Thread。只用冻结 `parent_agent_id` 解析，不从运行时字段回退。
    pub fn membership_parent(&self, entry: &AgentInstance<B>) -> Option<&str> {
        entry
            .identity
            .parent_agent_id
            .as_ref()
            .and_then(|parent| self.slots.get(parent))
            .map(|slot| slot.thread_id().as_str())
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
/// `identity` 在实例生命周期内不可变，保证与 `EntryRegistry` 索引严格一致。
#[derive(Debug)]
pub struct AgentInstance<B: SessionBackends> {
    identity: AgentThreadIdentity,
    pub binding: AgentBinding,
    pub runtime: AgentRuntime<B>,
}

#[derive(Debug)]
pub enum AgentRuntime<B: SessionBackends> {
    Native(Box<NativeThreadRuntime<B::NativeCtx>>),
    Acp(Arc<B::AcpThread>),
}

impl<B: SessionBackends> AgentInstance<B> {
    pub fn new(
        identity: AgentThreadIdentity,
        binding: AgentBinding,
        runtime: AgentRuntime<B>,
    ) -> Self {
        Self {
            identity,
            binding,
            runtime,
        }
    }

    pub fn identity(&self) -> &AgentThreadIdentity {
        &self.identity
    }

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
        activation: ThreadActivation,
        thread: AgentHost,
        execution: any_agent::thread::input::InputDriverOptions,
        parent_id: Option<String>,
        attachment: NativeMemberAttachment<B::NativeCtx>,
    ) -> Result<(), Box<(AgentInstance<B>, ThreadAssemblyError)>> {
        self.insert_entry(AgentInstance::new(
            activation.agent,
            activation.binding,
            AgentRuntime::Native(Box::new(NativeThreadRuntime {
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
        ))
    }

    pub fn register_acp(
        &mut self,
        identity: AgentThreadIdentity,
        binding: AgentBinding,
        host: Arc<B::AcpThread>,
    ) -> Result<(), Box<(AgentInstance<B>, ThreadAssemblyError)>> {
        self.insert_entry(AgentInstance::new(
            identity,
            binding,
            AgentRuntime::Acp(host),
        ))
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
        let native = self.native_mut(id)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ThreadId;

    #[derive(Debug)]
    struct TestBackends;
    #[derive(Debug)]
    struct TestNativeCtx;
    #[derive(Debug)]
    struct TestAcp {
        id: u64,
    }

    impl crate::session_state::NativePreparationHost for TestNativeCtx {
        fn has_obligations(&self) -> bool {
            false
        }
        fn cancel_tool_producers(&self) {}
    }
    impl AcpMemberHost for TestAcp {
        fn cancel(&self) {}
        fn is_cancelled(&self) -> bool {
            false
        }
        fn instance(&self) -> u64 {
            self.id
        }
        fn has_session(&self) -> bool {
            true
        }
        fn has_preparation_obligations(&self) -> bool {
            false
        }
        fn close_member(
            self: Arc<Self>,
            _: pl_studio_storage::ClosePurpose,
            _: crate::shutdown::CloseWait,
        ) -> futures::future::BoxFuture<'static, Result<(), crate::ThreadAssemblyError>> {
            Box::pin(async { Ok(()) })
        }
    }
    impl SessionBackends for TestBackends {
        type NativeCtx = TestNativeCtx;
        type AcpThread = TestAcp;
    }

    #[test]
    fn registry_rejects_native_binding_on_acp_without_claiming_address() {
        let mut reg = EntryRegistry::<TestBackends>::default();
        let activation = ThreadActivation::native_test("root", None);
        let host = Arc::new(TestAcp { id: 42 });
        let (rejected, error) = *reg
            .register_acp(activation.agent, activation.binding, host.clone())
            .unwrap_err();
        assert!(matches!(
            error,
            ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Native
            }
        ));
        assert!(Arc::ptr_eq(rejected.acp().unwrap(), &host));
        assert!(!reg.retains_address_of("root"));
        assert!(reg.thread_of(&AgentId::new("root").unwrap()).is_none());
    }

    #[tokio::test]
    async fn registry_rejects_acp_binding_on_native_without_promoting_cold_slot() {
        let mut reg = EntryRegistry::<TestBackends>::default();
        let mut activation = ThreadActivation::native_test("root", None);
        activation.binding = AgentBinding::Acp(pl_studio_protocol::AcpAgentConfig {
            account_id: "acp-1".into(),
        });
        let agent = activation.agent.agent_id.clone();
        reg.reserve_address(&agent, &activation.agent.thread_id)
            .unwrap();
        let resources = Arc::new(TestNativeCtx);
        let (rejected, error) = *reg
            .register_paused_native(
                activation,
                AgentHost::start_current("root".into(), None).unwrap(),
                any_agent::thread::input::InputDriverOptions {
                    max_model_steps: any_agent::thread::ModelStepLimit::Unlimited,
                },
                None,
                NativeMemberAttachment {
                    resources: resources.clone(),
                    workspace_usage: None,
                    close_storage: None,
                },
            )
            .unwrap_err();
        assert!(matches!(
            error,
            ThreadAssemblyError::UnsupportedBackend {
                backend: AgentBackendKind::Acp
            }
        ));
        assert!(Arc::ptr_eq(rejected.native().unwrap().ctx(), &resources));
        rejected.cancel();
        assert_eq!(reg.thread_of(&agent), Some("root"));
        assert!(reg.retains_address_of("root"));
        assert!(reg.get("root").is_none());
    }

    #[test]
    fn registry_rejects_duplicate_agent_or_thread_without_overwriting_existing_member() {
        let mut reg = EntryRegistry::<TestBackends>::default();
        reg.insert_entry(acp_instance("agent-a", None, "thread-a", 1))
            .unwrap();

        // Duplicate AgentId with same or different ThreadId must fail atomically.
        let (rejected, _) = *reg
            .insert_entry(acp_instance("agent-a", None, "thread-other", 2))
            .unwrap_err();
        assert_eq!(rejected.acp().unwrap().instance(), 2);
        assert_eq!(reg.get("thread-a").unwrap().acp().unwrap().instance(), 1);
        assert!(reg.get("thread-other").is_none());
        assert_eq!(reg.len(), 1);

        // Duplicate ThreadId under a different AgentId must fail atomically.
        let (rejected, _) = *reg
            .insert_entry(acp_instance("agent-b", None, "thread-a", 3))
            .unwrap_err();
        assert_eq!(rejected.acp().unwrap().instance(), 3);
        assert_eq!(
            reg.get("thread-a").unwrap().identity().agent_id.as_str(),
            "agent-a"
        );
        assert!(
            reg.get_by_agent(&AgentId::new("agent-b").unwrap())
                .is_none()
        );
    }

    #[test]
    fn registry_cold_reservation_materializes_and_retires_retaining_parent_address() {
        let mut reg = EntryRegistry::<TestBackends>::default();
        let parent_agent = AgentId::new("agent-root").unwrap();
        let parent_thread = ThreadId::new("thread-root").unwrap();
        reg.reserve_address(&parent_agent, &parent_thread).unwrap();
        // Idempotent repeat succeeds; mismatched reservation fails.
        reg.reserve_address(&parent_agent, &parent_thread).unwrap();
        assert!(
            reg.reserve_address(&parent_agent, &ThreadId::new("thread-other").unwrap())
                .is_err()
        );
        assert!(
            reg.reserve_address(&AgentId::new("agent-other").unwrap(), &parent_thread)
                .is_err()
        );
        assert!(reg.is_empty());
        assert!(reg.retains_address_of("thread-root"));

        // Materializing child while parent is cold resolves parent thread via Cold slot.
        reg.insert_entry(acp_instance(
            "agent-child",
            Some("agent-root"),
            "thread-child",
            10,
        ))
        .unwrap();
        let child = reg.get("thread-child").unwrap();
        assert_eq!(reg.membership_parent(child), Some("thread-root"));

        // Materializing parent promotes Cold -> Resident; retiring returns to Cold.
        reg.insert_entry(acp_instance("agent-root", None, "thread-root", 11))
            .unwrap();
        assert_eq!(reg.len(), 2);
        let retired = reg.retire_entry_retaining_address("thread-root").unwrap();
        assert_eq!(retired.acp().unwrap().instance(), 11);
        assert_eq!(reg.len(), 1);
        assert!(reg.get("thread-root").is_none());
        assert!(reg.retains_address_of("thread-root"));
        assert_eq!(
            reg.membership_parent(reg.get("thread-child").unwrap()),
            Some("thread-root")
        );
    }

    fn acp_instance(
        agent: &str,
        parent: Option<&str>,
        thread: &str,
        id: u64,
    ) -> AgentInstance<TestBackends> {
        AgentInstance::new(
            AgentThreadIdentity {
                session_id: SessionId::new("sess-1").unwrap(),
                agent_id: AgentId::new(agent).unwrap(),
                parent_agent_id: parent.map(|p| AgentId::new(p).unwrap()),
                thread_id: ThreadId::new(thread).unwrap(),
            },
            AgentBinding::Acp(pl_studio_protocol::AcpAgentConfig {
                account_id: "acp-1".into(),
            }),
            AgentRuntime::Acp(Arc::new(TestAcp { id })),
        )
    }
}
