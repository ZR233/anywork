//! 会话身份与代次的领域边界。
//!
//! 应用只持有唯一的 [`SessionTable`]；每个代次实现 [`SessionGeneration`]，表只负责代次
//! 生命周期、计划登记与「先检查、后提交」的安装顺序，不运行任何回调，也不持有成员资源。
//! 本 crate 不依赖 runtime、connectors 或 exporter。

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use any_agent::thread::AgentHost;

pub use pl_protocol::{AgentId, SessionId, ThreadId};

/// 会话代次。单向前进，失败停在 Closing。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPhase {
    Open,
    Closing,
    Closed,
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
