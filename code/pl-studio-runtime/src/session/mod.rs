//! 会话运行时所有权。
//!
//! 应用持有活动 [`SessionTable`]。每个 [`SessionRuntime`] 是一个会话代次，内部
//! [`crate::thread_assembler::Registry`] 是该代次的成员登记，不是应用级成员表。
//! 代次只沿 Open → Closing → Closed 前进；失败留在 Closing，旧对象不能 reopen。
mod agent_runtime;
mod generation;

mod table;

pub(crate) use agent_runtime::AcpHostExt;
pub(crate) use agent_runtime::NativeResources;
pub(crate) use agent_runtime::{PreparedResourcesExt, native_preparation_scope};
pub(crate) use pl_studio_session::members::AgentRuntime;
#[cfg(test)]
pub(crate) use pl_studio_session::members::{AgentInstance, NativeThreadRuntime};
pub(crate) use pl_studio_session::session_state::{PreparedResources, Reservation};
pub(crate) use table::SessionTable;
pub(crate) use table::WeakSessionTable;

use std::sync::Arc;

use crate::thread_assembler::Registry;

/// 一个会话代次的执行、准备与关闭 owner。
///
/// 成员 `close` 仍按 id 收束单个成员。会话收束是 [`Self::close_session`]：它与成员
/// 方法同名会冲突，因此用这个名字承载 design 中的 `Session::close`。
#[derive(Debug, Clone)]
pub(crate) struct SessionRuntime(pub(crate) Arc<Registry>);

impl SessionRuntime {
    /// 创建一个 Open 代次。安装服务与观察由 [`SessionTable`] 的 installer 完成。
    pub(crate) fn open(id: crate::SessionId) -> Self {
        Self(Arc::new(Registry::open(id)))
    }

    pub(crate) fn id(&self) -> &crate::SessionId {
        self.0.id()
    }

    pub(crate) fn phase(&self) -> SessionPhase {
        self.0.phase()
    }
}

#[cfg(test)]
impl Default for SessionRuntime {
    fn default() -> Self {
        Self::open(crate::SessionId::new("test-session").expect("valid test session"))
    }
}

/// 会话代次事实属于 `pl-studio-session`；本模块只把 Runtime 的代次接到它上面。
pub(crate) use pl_studio_session::SessionPhase;

#[cfg(test)]
pub(crate) mod session_close_tests;
