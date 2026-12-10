//! 会话身份、代次与 Native 对话投影的领域边界。
//!
//! 应用只持有唯一的 [`SessionTable`]；每个代次实现 [`SessionGeneration`]，表只负责代次
//! 生命周期、计划登记与「先检查、后提交」的安装顺序，不运行任何回调，也不持有成员资源。
//! 代次自己的关闭生命周期（[`CloseLife`]）、成员索引（[`MemberIndex`]）、成员操作门
//! （[`OperationGates`]）与激活准入状态机（[`ActivationCoordinator`]）也只保存状态，不运行、
//! 不取消、不解释业务结果。Native 投影从已提交的 Thread 事实生成当前状态与 History 事件；
//! 时间线从同一事件契约交付冷读和增量，资源授权由装配方负责。
//! 本 crate 不依赖 runtime、connectors 或 exporter。

#[cfg(test)]
extern crate self as pl_studio_session;

pub mod agent_close;
mod assembly_contract;
pub mod chat;
pub mod chat_item;
pub mod conversation_store;
pub mod directory_state;
pub mod error;
pub mod interaction_router;
pub mod mode;
pub mod native_delivery;
pub mod permission_projection;
pub mod plan_confirmation;
pub mod plan_projection;
pub mod review_delivery;
pub mod session_draft;
pub mod thread_projection;
pub mod timeline;
pub mod workflow_projection;

use any_agent::model::ToolExecutionMetadata;
use pl_model::completion::{AttachmentModality, MessagePresentation};
use pl_model::runtime::ModelRecoveryStopReason;
use pl_protocol::{ProviderFailureKind, PureError};
use pl_studio_protocol::ThreadModeId;
use pl_studio_protocol::prelude as protocol;
use pl_studio_protocol::prelude::*;
use pl_studio_storage::history;
use pl_tool::request_user_input::{
    AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID, UserQuestion, UserQuestionOption,
};
use pl_tool::skill::{SkillActivationCause, SkillActivationResourceBase};
use pl_tool::todo::TodoListSnapshot;
use thread_projection::{ExecutionItem, ExecutionShape, ItemStamp};
pub mod collaboration;
pub mod command_receipts;
pub mod composer_staging;
pub mod delegation;
pub mod execution_commit;
pub mod generation;
pub mod history_query;
pub mod interaction_command;
pub mod interaction_key;
pub mod interaction_projection;
pub mod media_host;
pub mod model_route;
pub mod native_report;
pub mod native_resources;
pub mod prompt_input;
pub mod records;
pub mod residency;
pub mod session_data_error;
pub mod shutdown;
pub mod user_input;
pub mod wake_gate;
pub mod wake_leases;
pub mod workspace_receipt;

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use any_agent::thread::AgentHost;

pub use assembly_contract::{ThreadAssemblyError, ThreadPreparationGuard};
pub use media_host::MediaHost;
pub use pl_protocol::{AgentId, SessionId, ThreadId};

/// 会话代次。单向前进，失败停在 Closing。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPhase {
    Open,
    Closing,
    Closed,
}

/// 成员索引唯一依赖的成员身份合同。
pub trait MemberIdentity {
    fn agent_id(&self) -> &AgentId;
    fn parent_agent_id(&self) -> Option<&AgentId>;
}

/// 一个代次内成员的唯一索引：按 Thread id 的成员条目，以及按 Agent id 保留的规范
/// Thread 地址（活动成员或尚未物化的冷目录成员）。只保存索引、保留/移除与冻结父解析；
/// 成员的生命周期、资源与关闭图都不在这里。两个索引的写入只经过本类型的方法：
/// `entries` 暂供直读，Agent id 索引不对调用者开放。
#[derive(Debug)]
pub struct MemberIndex<E> {
    pub entries: BTreeMap<String, E>,
    by_agent: BTreeMap<AgentId, String>,
}

impl<E> Default for MemberIndex<E> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            by_agent: BTreeMap::new(),
        }
    }
}

impl<E> MemberIndex<E> {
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
    pub fn retire_entry_retaining_address(&mut self, id: &str) -> Option<E> {
        self.entries.remove(id)
    }
}

impl<E: MemberIdentity> MemberIndex<E> {
    pub fn insert_entry(&mut self, id: String, entry: E) {
        self.by_agent.insert(entry.agent_id().clone(), id.clone());
        self.entries.insert(id, entry);
    }

    /// 移除成员条目及其规范地址；地址已被其它 Thread 保留时不动它。
    pub fn remove_entry(&mut self, id: &str) -> Option<E> {
        let entry = self.entries.remove(id)?;
        if self.thread_of(entry.agent_id()) == Some(id) {
            self.by_agent.remove(entry.agent_id());
        }
        Some(entry)
    }

    /// 成员树父 Thread。只用冻结 `parent_agent_id` 解析，不从运行时字段回退。
    pub fn membership_parent(&self, entry: &E) -> Option<&str> {
        entry
            .parent_agent_id()
            .and_then(|parent| self.by_agent.get(parent))
            .map(String::as_str)
    }
}

/// 成员操作许可：每个 Thread id 一把真实的互斥门，让评估、冷激活、输入与关闭按成员串行。
/// 只保存弱引用：最后一个持锁者释放后门即消失，不延长任何成员寿命。
#[derive(Debug, Default)]
pub struct OperationGates {
    gates: BTreeMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>,
}

impl OperationGates {
    /// 返回该成员当前的活门；没有活门时先清理已消失的弱引用再新建。
    pub fn operation_gate(&mut self, id: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
        if let Some(gate) = self.gates.get(id).and_then(std::sync::Weak::upgrade) {
            return gate;
        }
        self.gates.retain(|_, gate| gate.strong_count() > 0);
        let gate = std::sync::Arc::new(tokio::sync::Mutex::new(()));
        self.gates
            .insert(id.to_owned(), std::sync::Arc::downgrade(&gate));
        gate
    }
}

/// 预备载荷向激活准入状态机暴露的事实。只读本体字段，不做 IO：工厂停止后是否仍持有
/// 未结算的义务，以及如何变成保留的失败 owner 等待宿主重试结算。
pub trait PreparationAdmission: Sized {
    type Failed;
    /// 结算尚未 ACK，或资源已承担义务而成员尚未登记时，退役不能丢弃这份预备。
    fn retains_obligations(&self, registered_owner: bool) -> bool;
    fn into_failed(self) -> Self::Failed;
}

/// 一个代次内的激活准入状态机：root 预备、子预备、未发布子资源、发布中的激活与保留的
/// 失败预备。只记录谁处于哪个阶段以及它们之间的转换；载荷（资源、工厂、取消令牌、
/// 结算 owner）由宿主提供，成员的实际 IO 与资源工厂不在这里。所有方法都由调用者在
/// 同一代次锁内调用，不另持锁；取消、排他与发布顺序由调用点保持。
#[derive(Debug)]
pub struct ActivationCoordinator<P, C, U, A, F> {
    creating: BTreeMap<String, P>,
    preparing_children: BTreeMap<String, C>,
    unpublished_children: BTreeMap<String, U>,
    pending_activation: BTreeMap<String, A>,
    failed_preparations: BTreeMap<String, Arc<F>>,
}

impl<P, C, U, A, F> Default for ActivationCoordinator<P, C, U, A, F> {
    fn default() -> Self {
        Self {
            creating: BTreeMap::new(),
            preparing_children: BTreeMap::new(),
            unpublished_children: BTreeMap::new(),
            pending_activation: BTreeMap::new(),
            failed_preparations: BTreeMap::new(),
        }
    }
}

impl<P, C, U, A, F> ActivationCoordinator<P, C, U, A, F> {
    /// 登记一份新的 root 预备；调用者已确认该身份没有成员条目或在途预备。
    pub fn reserve(&mut self, id: &str, preparation: P) {
        self.creating.insert(id.to_owned(), preparation);
    }

    pub fn preparation(&self, id: &str) -> Option<&P> {
        self.creating.get(id)
    }

    pub fn preparation_mut(&mut self, id: &str) -> Option<&mut P> {
        self.creating.get_mut(id)
    }

    pub fn is_creating(&self, id: &str) -> bool {
        self.creating.contains_key(id)
    }

    pub fn preparations(&self) -> impl Iterator<Item = (&String, &P)> {
        self.creating.iter()
    }

    pub fn has_root_preparations(&self) -> bool {
        !self.creating.is_empty()
    }

    /// 结算完成后交还保留的失败 owner。
    pub fn take_failed(&mut self, id: &str) -> Option<Arc<F>> {
        self.failed_preparations.remove(id)
    }

    pub fn failed(&self, id: &str) -> Option<&Arc<F>> {
        self.failed_preparations.get(id)
    }

    pub fn failures(&self) -> impl Iterator<Item = (&String, &Arc<F>)> {
        self.failed_preparations.iter()
    }

    pub fn is_failed(&self, id: &str) -> bool {
        self.failed_preparations.contains_key(id)
    }

    /// 释放一份 root 预备并撤销其发布窗口标记；工厂已停但义务未结清的预备转为保留的
    /// 失败 owner，让后续准入先重试结算而不是覆盖现场。
    pub fn release_reservation(&mut self, id: &str, registered_owner: bool)
    where
        P: PreparationAdmission<Failed = F>,
    {
        if let Some(preparation) = self.creating.remove(id)
            && preparation.retains_obligations(registered_owner)
        {
            self.failed_preparations
                .insert(id.to_owned(), Arc::new(preparation.into_failed()));
        }
        self.pending_activation.remove(id);
    }

    /// 登记一份子预备；子预备与未发布子资源分别跟踪。
    pub fn admit_child(&mut self, id: &str, child: C) {
        self.preparing_children.insert(id.to_owned(), child);
    }

    pub fn preparing_child(&self, id: &str) -> Option<&C> {
        self.preparing_children.get(id)
    }

    pub fn is_preparing_child(&self, id: &str) -> bool {
        self.preparing_children.contains_key(id)
    }

    pub fn preparing_children(&self) -> impl Iterator<Item = (&String, &C)> {
        self.preparing_children.iter()
    }

    /// 子预备结束（发布或放弃）时撤销登记。
    pub fn take_child(&mut self, id: &str) -> Option<C> {
        self.preparing_children.remove(id)
    }

    /// 持有一份尚未发布到成员条目的子资源。
    pub fn hold_unpublished_child(&mut self, id: &str, child: U) {
        self.unpublished_children.insert(id.to_owned(), child);
    }

    pub fn unpublished_child(&self, id: &str) -> Option<&U> {
        self.unpublished_children.get(id)
    }

    pub fn is_unpublished_child(&self, id: &str) -> bool {
        self.unpublished_children.contains_key(id)
    }

    pub fn unpublished_children(&self) -> impl Iterator<Item = (&String, &U)> {
        self.unpublished_children.iter()
    }

    /// 发布或丢弃未发布子资源时交还载荷。
    pub fn take_unpublished_child(&mut self, id: &str) -> Option<U> {
        self.unpublished_children.remove(id)
    }

    /// 进入发布窗口：装配期间身份从这里取出，排他由成员操作门保证。
    pub fn begin_publication(&mut self, id: &str, activation: A) {
        self.pending_activation.insert(id.to_owned(), activation);
    }

    pub fn pending_activation(&self, id: &str) -> Option<&A> {
        self.pending_activation.get(id)
    }

    pub fn is_publishing(&self, id: &str) -> bool {
        self.pending_activation.contains_key(id)
    }

    /// 装配取出本次发布的目录身份，窗口随之关闭。
    pub fn end_publication(&mut self, id: &str) -> Option<A> {
        self.pending_activation.remove(id)
    }

    /// 身份正处于 root 预备、子预备或持有未发布资源。
    pub fn is_held(&self, id: &str) -> bool {
        self.is_creating(id) || self.is_preparing_child(id) || self.is_unpublished_child(id)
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

/// 一个代次保留的关闭任务结果。`Shared` 让 JoinHandle 与结果在所有外部等待者取消后仍被保留。
pub type CloseCompletion<R> = futures::future::Shared<futures::future::BoxFuture<'static, R>>;

/// 关闭调用者持代次锁得到的裁决。
pub enum CloseAdmission<R> {
    /// 一次关闭仍在运行：加入它保留的 completion，不启动第二次。
    Running(CloseCompletion<R>),
    /// 代次已 Closed：返回它唯一的成功报告。
    Closed(R),
    /// 没有关闭在运行：调用者启动本次关闭，并用 [`CloseLife::install`] 登记其 completion。
    Start,
}

/// 一个代次的关闭生命周期：Open → Closing → Closed，失败停在 Closing，旧代次不能 reopen。
/// 它只保存状态与原关闭任务的 completion，不运行、不取消、不解释报告；关闭任务由代次
/// 自己启动，并在真正结束时 [`Self::publish`] 终态。
#[derive(Debug)]
pub struct CloseLife<R> {
    phase: SessionPhase,
    last: Option<R>,
    current: Option<CloseCompletion<R>>,
}

impl<R> CloseLife<R> {
    pub fn open() -> Self {
        Self {
            phase: SessionPhase::Open,
            last: None,
            current: None,
        }
    }

    pub fn phase(&self) -> SessionPhase {
        self.phase
    }

    /// 进入 Closing 而不启动关闭。已 Closed 的代次不回退。
    pub fn enter_closing(&mut self) {
        if self.phase == SessionPhase::Open {
            self.phase = SessionPhase::Closing;
        }
    }

    /// 登记调用者启动的关闭任务的 completion。
    pub fn install(&mut self, completion: CloseCompletion<R>) {
        self.current = Some(completion);
    }

    /// 发布一次关闭的终态报告。成功进入 Closed；失败留在 Closing 供重试。
    pub fn publish(&mut self, report: R, succeeded: bool) {
        self.last = Some(report);
        if succeeded {
            self.phase = SessionPhase::Closed;
        }
    }
}

impl<R: Clone> CloseLife<R> {
    /// 裁决一次关闭调用：运行中的关闭被加入，已 Closed 的返回成功报告，否则进入 Closing
    /// 并要求调用者启动本次关闭。上一次失败的任务只有真正结束后才允许新的运行。
    pub fn admit(&mut self) -> CloseAdmission<R> {
        if let Some(current) = self
            .current
            .as_ref()
            .filter(|current| current.peek().is_none())
        {
            return CloseAdmission::Running(current.clone());
        }
        if self.phase == SessionPhase::Closed {
            return CloseAdmission::Closed(
                self.last
                    .clone()
                    .expect("closed generation retains its successful report"),
            );
        }
        self.phase = SessionPhase::Closing;
        CloseAdmission::Start
    }
}

/// 一次安装计划落到某个代次上的准入结果。
pub enum AssignmentAdmission<E> {
    Ready,
    /// 该代次已在离开，不是安装目标。
    Skipping,
    Rejected(E),
}

/// 一个代次上的安装槽位。表在同一次持锁内先检查全部目标，再统一提交。
pub trait AssignmentSlot<A, E> {
    fn admission(&mut self, assignment: &A) -> AssignmentAdmission<E>;
    fn accepts(&mut self, assignment: &A) -> Result<(), E>;
    fn commit(&mut self, assignment: &A);
}

/// 一个会话代次。表只依赖这个窄合同，不依赖任何具体实现。
pub trait SessionGeneration: Clone + Send + Sync + 'static {
    /// 登记到表上的安装计划；表只保存并按顺序应用，不解释其内容。
    type Assignment: Clone;
    type Error;
    /// 一次持锁的安装槽位；表在同一次持锁内完成检查与提交，不额外分配。
    type Slot<'a>: AssignmentSlot<Self::Assignment, Self::Error>
    where
        Self: 'a;

    fn open(id: SessionId) -> Self;
    /// 代次身份：同一 SessionId 的不同代次必须给出不同值。
    fn incarnation(&self) -> usize;
    fn phase(&self) -> SessionPhase;
    fn slot(&self) -> Self::Slot<'_>;
    fn hosts(&self, thread_id: &str) -> bool;
    fn observed_threads(&self) -> Vec<(String, AgentHost)>;
    /// 汇合该代次自己的关闭任务；表不代它取消或收束。
    fn close(&self) -> Pin<Box<dyn Future<Output = Vec<(String, Arc<Self::Error>)>> + Send + '_>>;
    /// 表自身拒绝（表正在关闭，或目标代次正在离开）时使用的错误。
    fn closed() -> Self::Error;
}

struct TableState<G: SessionGeneration> {
    sessions: BTreeMap<SessionId, G>,
    plans: Vec<G::Assignment>,
    closing: bool,
}

impl<G: SessionGeneration> Default for TableState<G> {
    fn default() -> Self {
        Self {
            sessions: BTreeMap::new(),
            plans: Vec::new(),
            closing: false,
        }
    }
}

/// 应用级唯一会话表：代次登记、计划安装与关闭汇合。
pub struct SessionTable<G: SessionGeneration>(Arc<Mutex<TableState<G>>>);

/// 不延长任何代次寿命的弱句柄。
pub struct WeakSessionTable<G: SessionGeneration>(std::sync::Weak<Mutex<TableState<G>>>);

impl<G: SessionGeneration> Clone for SessionTable<G> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<G: SessionGeneration> Default for SessionTable<G> {
    fn default() -> Self {
        Self::new()
    }
}

impl<G: SessionGeneration> Clone for WeakSessionTable<G> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<G: SessionGeneration> Default for WeakSessionTable<G> {
    fn default() -> Self {
        Self(std::sync::Weak::new())
    }
}

impl<G: SessionGeneration> WeakSessionTable<G> {
    pub fn upgrade(&self) -> Option<SessionTable<G>> {
        self.0.upgrade().map(SessionTable)
    }
}

impl<G: SessionGeneration> SessionTable<G> {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(TableState::default())))
    }

    pub fn downgrade(&self) -> WeakSessionTable<G> {
        WeakSessionTable(Arc::downgrade(&self.0))
    }

    pub fn get(&self, id: &SessionId) -> Option<G> {
        self.state().sessions.get(id).cloned()
    }

    /// 代次安装与应用关闭共用这把锁。已登记计划在插入前应用到新代次，发布后才可见。
    ///
    /// `Closing` 拒绝复用；只有 `Closed` 能被新代次替换。替换看的是代次身份，不是 SessionId。
    pub fn materialize(&self, id: &SessionId) -> Result<G, G::Error> {
        let mut state = self.state();
        if state.closing {
            return Err(G::closed());
        }
        if let Some(existing) = state.sessions.get(id) {
            match existing.phase() {
                SessionPhase::Open => return Ok(existing.clone()),
                SessionPhase::Closing => return Err(G::closed()),
                SessionPhase::Closed => {}
            }
        }
        let created = G::open(id.clone());
        {
            let mut slot = created.slot();
            for plan in &state.plans {
                slot.accepts(plan)?;
                slot.commit(plan);
            }
        }
        state.sessions.insert(id.clone(), created.clone());
        Ok(created)
    }

    /// 先检查全部当前代次，再一次提交槽位，最后才登记计划。任何检查失败都不写会话。
    pub fn push_assignment(&self, assignment: G::Assignment) -> Result<(), G::Error> {
        let mut state = self.state();
        if state.closing {
            return Err(G::closed());
        }
        assignment_fits::<G>(&state.plans, &assignment)?;
        let mut targets = state
            .sessions
            .values()
            .filter(|session| session.phase() == SessionPhase::Open)
            .cloned()
            .collect::<Vec<_>>();
        targets.sort_by_key(|session| session.incarnation());
        let mut slots = targets
            .iter()
            .map(|session| session.slot())
            .collect::<Vec<_>>();
        let mut ready = Vec::new();
        for (index, slot) in slots.iter_mut().enumerate() {
            match slot.admission(&assignment) {
                AssignmentAdmission::Ready => ready.push(index),
                AssignmentAdmission::Skipping => {}
                AssignmentAdmission::Rejected(error) => return Err(error),
            }
        }
        for index in ready {
            slots[index].commit(&assignment);
        }
        state.plans.push(assignment);
        Ok(())
    }

    pub fn holding(&self, thread_id: &str) -> Option<G> {
        self.resident_sessions()
            .into_iter()
            .find(|session| session.hosts(thread_id))
    }

    pub fn observed_threads(&self) -> Vec<(String, AgentHost)> {
        self.resident_sessions()
            .into_iter()
            .flat_map(|session| session.observed_threads())
            .collect()
    }

    /// 短持锁标记关闭并收集已发布代次，然后等待各代次自己的关闭任务。
    pub async fn join_closes(&self) -> Vec<(String, Arc<G::Error>)> {
        let sessions = self.begin_close();
        futures::future::join_all(
            sessions
                .into_iter()
                .map(|session| async move { session.close().await }),
        )
        .await
        .into_iter()
        .flatten()
        .collect()
    }

    /// 标记表进入关闭并返回当前全部代次；此后不再发布或登记。
    pub fn begin_close(&self) -> Vec<G> {
        let mut state = self.state();
        state.closing = true;
        state.sessions.values().cloned().collect()
    }

    pub fn resident_sessions(&self) -> Vec<G> {
        self.state().sessions.values().cloned().collect()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, TableState<G>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn assignment_fits<G: SessionGeneration>(
    plans: &[G::Assignment],
    next: &G::Assignment,
) -> Result<(), G::Error> {
    let scratch = G::open(SessionId::new("plan-fit").expect("static session id"));
    let mut slot = scratch.slot();
    for plan in plans {
        slot.accepts(plan)?;
        slot.commit(plan);
    }
    slot.accepts(next)
}

pub fn unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
