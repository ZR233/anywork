//! 跨 Thread 入口先按目录 `SessionId` 定位会话，再调用该代次自己的方法。
//!
//! 这里不是成员强表，也不转发旧 assembler 的方法全集。冷读找不到已物化代次时返回
//! `None`，不因此激活成员。
use super::StudioRuntime;
use crate::session::SessionRuntime;
use crate::session::ThreadAssemblyError;

impl StudioRuntime {
    pub(super) fn session_of(&self, thread_id: &str) -> Option<SessionRuntime> {
        self.session_commands.reads.session_of(thread_id)
    }

    pub(super) fn require_session(
        &self,
        thread_id: &str,
    ) -> Result<SessionRuntime, ThreadAssemblyError> {
        self.session_commands.reads.require_session(thread_id)
    }

    /// 归档/删除要封住的是目录里的会话代次，不是一个全局成员表。
    /// 多个根不属于同一会话时拒绝，不猜应该封哪一个。
    #[cfg(test)]
    pub(super) fn session_for_roots(
        &self,
        roots: &[String],
    ) -> Result<SessionRuntime, ThreadAssemblyError> {
        self.session_commands.domain.session_for_roots(roots)
    }
}
