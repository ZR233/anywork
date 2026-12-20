//! The concrete reservation and failure records of one Session generation.
use crate::{
    ThreadAssemblyError,
    members::{AcpMemberHost, SessionBackends, ThreadActivation},
};
use any_agent::thread::AgentHost;
use futures::future::BoxFuture;
use pl_studio_protocol::AgentThreadIdentity;
use std::{collections::BTreeMap, fmt, sync::Arc};
use tokio::sync::{Mutex, watch};
use tokio_util::sync::CancellationToken;

/// The already-created physical Native thread context (bindings/MCP/observers); no product operations.
pub trait NativePreparationHost: fmt::Debug + Send + Sync + 'static {
    fn has_obligations(&self) -> bool;
    fn cancel_tool_producers(&self);
}

#[derive(Debug)]
pub enum PreparedResources<B: SessionBackends> {
    Native(Arc<B::NativeCtx>),
    Acp(Arc<B::AcpThread>),
}

impl<B: SessionBackends> Clone for PreparedResources<B> {
    fn clone(&self) -> Self {
        match self {
            Self::Native(native) => Self::Native(Arc::clone(native)),
            Self::Acp(acp) => Self::Acp(Arc::clone(acp)),
        }
    }
}

impl<B: SessionBackends> PreparedResources<B> {
    pub fn has_obligations(&self) -> bool {
        match self {
            Self::Native(native) => native.has_obligations(),
            Self::Acp(acp) => acp.has_preparation_obligations(),
        }
    }

    pub fn cancel(&self) {
        match self {
            Self::Native(native) => native.cancel_tool_producers(),
            Self::Acp(acp) => acp.cancel(),
        }
    }

    pub fn native(&self) -> Option<&Arc<B::NativeCtx>> {
        match self {
            Self::Native(native) => Some(native),
            Self::Acp(_) => None,
        }
    }

    pub fn acp(&self) -> Option<&Arc<B::AcpThread>> {
        match self {
            Self::Acp(acp) => Some(acp),
            Self::Native(_) => None,
        }
    }
}

pub type ActivationOutcome = Result<AgentHost, Arc<ThreadAssemblyError>>;
pub type ActivationWait = watch::Receiver<Option<ActivationOutcome>>;

/// The physical rollback of the original workspace attempt. The adapter holds a weak
/// generation reference so retaining an unacknowledged rollback never keeps a generation alive.
#[derive(Clone)]
pub struct PreparationSettlement(
    Arc<dyn Fn() -> BoxFuture<'static, Result<(), ThreadAssemblyError>> + Send + Sync>,
);

impl PreparationSettlement {
    pub fn new(
        settle: impl Fn() -> BoxFuture<'static, Result<(), ThreadAssemblyError>> + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(settle))
    }

    pub async fn settle(&self) -> Result<(), ThreadAssemblyError> {
        (self.0)().await
    }
}

impl fmt::Debug for PreparationSettlement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparationSettlement")
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub struct Preparation<B: SessionBackends> {
    pub resources: PreparedResources<B>,
    pub identity: Option<AgentThreadIdentity>,
    pub settlement: Option<PreparationSettlement>,
    pub parent_id: Option<String>,
    pub cancellation: CancellationToken,
    pub result: Option<ActivationWait>,
}

impl<B: SessionBackends> Preparation<B> {
    fn retains_obligations(&self, registered_owner: bool) -> bool {
        self.settlement.is_some() || (!registered_owner && self.resources.has_obligations())
    }

    fn into_failed(self) -> FailedPreparation<B> {
        FailedPreparation {
            resources: self.resources,
            identity: self.identity,
            settlement: self.settlement,
            gate: Default::default(),
        }
    }
}

#[derive(Debug)]
pub struct FailedPreparation<B: SessionBackends> {
    pub resources: PreparedResources<B>,
    pub identity: Option<AgentThreadIdentity>,
    pub settlement: Option<PreparationSettlement>,
    pub gate: Mutex<()>,
}

#[derive(Debug)]
pub struct PreparingChild {
    pub parent: String,
    pub cancellation: CancellationToken,
}

#[derive(Debug)]
pub struct Preparations<B: SessionBackends> {
    creating: BTreeMap<String, Preparation<B>>,
    preparing_children: BTreeMap<String, PreparingChild>,
    pending_activation: BTreeMap<String, ThreadActivation>,
    failed_preparations: BTreeMap<String, Arc<FailedPreparation<B>>>,
}

impl<B: SessionBackends> Default for Preparations<B> {
    fn default() -> Self {
        Self {
            creating: BTreeMap::new(),
            preparing_children: BTreeMap::new(),
            pending_activation: BTreeMap::new(),
            failed_preparations: BTreeMap::new(),
        }
    }
}

impl<B: SessionBackends> Preparations<B> {
    /// 登记一份新的 root 预备；调用者已确认该身份没有成员条目或在途预备。
    pub fn reserve(&mut self, id: &str, preparation: Preparation<B>) {
        self.creating.insert(id.to_owned(), preparation);
    }

    pub fn preparation(&self, id: &str) -> Option<&Preparation<B>> {
        self.creating.get(id)
    }

    pub fn preparation_mut(&mut self, id: &str) -> Option<&mut Preparation<B>> {
        self.creating.get_mut(id)
    }

    pub fn is_creating(&self, id: &str) -> bool {
        self.creating.contains_key(id)
    }

    pub fn preparations(&self) -> impl Iterator<Item = (&String, &Preparation<B>)> {
        self.creating.iter()
    }

    pub fn has_root_preparations(&self) -> bool {
        !self.creating.is_empty()
    }

    /// 结算完成后交还保留的失败 owner。
    pub fn take_failed(&mut self, id: &str) -> Option<Arc<FailedPreparation<B>>> {
        self.failed_preparations.remove(id)
    }

    pub fn failed(&self, id: &str) -> Option<&Arc<FailedPreparation<B>>> {
        self.failed_preparations.get(id)
    }

    pub fn failures(&self) -> impl Iterator<Item = (&String, &Arc<FailedPreparation<B>>)> {
        self.failed_preparations.iter()
    }

    pub fn is_failed(&self, id: &str) -> bool {
        self.failed_preparations.contains_key(id)
    }

    /// 释放一份 root 预备并撤销其发布窗口标记；工厂已停但义务未结清的预备转为保留的
    /// 失败 owner，让后续准入先重试结算而不是覆盖现场。
    pub(super) fn release_reservation(&mut self, id: &str, registered_owner: bool) {
        if let Some(preparation) = self.creating.remove(id)
            && preparation.retains_obligations(registered_owner)
        {
            self.failed_preparations
                .insert(id.to_owned(), Arc::new(preparation.into_failed()));
        }
        self.pending_activation.remove(id);
    }

    #[cfg(feature = "test-support")]
    pub fn release_reservation_for_test(&mut self, id: &str) {
        self.release_reservation(id, false);
    }

    /// 登记一份子预备；子预备与未发布子资源分别跟踪。
    pub fn admit_child(&mut self, id: &str, child: PreparingChild) {
        self.preparing_children.insert(id.to_owned(), child);
    }

    pub fn preparing_child(&self, id: &str) -> Option<&PreparingChild> {
        self.preparing_children.get(id)
    }

    pub fn is_preparing_child(&self, id: &str) -> bool {
        self.preparing_children.contains_key(id)
    }

    pub fn preparing_children(&self) -> impl Iterator<Item = (&String, &PreparingChild)> {
        self.preparing_children.iter()
    }

    /// 子预备结束（发布或放弃）时撤销登记。
    pub fn take_child(&mut self, id: &str) -> Option<PreparingChild> {
        self.preparing_children.remove(id)
    }

    /// 进入发布窗口：装配期间身份从这里取出，排他由成员操作门保证。
    pub fn begin_publication(&mut self, id: &str, activation: ThreadActivation) {
        self.pending_activation.insert(id.to_owned(), activation);
    }

    pub fn pending_activation(&self, id: &str) -> Option<&ThreadActivation> {
        self.pending_activation.get(id)
    }

    pub fn is_publishing(&self, id: &str) -> bool {
        self.pending_activation.contains_key(id)
    }

    /// 装配取出本次发布的目录身份，窗口随之关闭。
    pub fn end_publication(&mut self, id: &str) -> Option<ThreadActivation> {
        self.pending_activation.remove(id)
    }

    /// 身份正处于 root 或子预备。未发布物理工作区仍由宿主在同一事务内管理。
    pub fn is_held(&self, id: &str) -> bool {
        self.is_creating(id) || self.is_preparing_child(id)
    }

    /// 身份处于任一准入阶段：持有中、保留的失败 owner 或发布窗口内。
    pub fn is_admitted(&self, id: &str) -> bool {
        self.is_held(id) || self.is_failed(id) || self.is_publishing(id)
    }

    /// 仍有 root 或子预备在途。
    pub fn has_live_preparations(&self) -> bool {
        !(self.creating.is_empty() && self.preparing_children.is_empty())
    }
}

impl<B: SessionBackends> FailedPreparation<B> {
    /// ACP serializes (and retains) the connection's close in its own coordinator.
    /// Only a failed Native preparation waits on this existing cleanup gate.
    pub async fn retry_gate(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        match &self.resources {
            PreparedResources::Acp(_) => None,
            PreparedResources::Native(_) => Some(self.gate.lock().await),
        }
    }
}
