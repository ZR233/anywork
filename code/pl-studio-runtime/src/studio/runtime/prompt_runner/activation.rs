//! Thread 对应 agent 的激活、驻留恢复与 canonical owner 读取。

use anyhow::Result;

use crate::studio::ThreadRecord;

use super::super::{SessionCommandOwner, StudioRuntime};
use super::UserThreadAction;

impl SessionCommandOwner {
    pub(in crate::studio::runtime) async fn prepare_prompt_admission(
        &self,
        id: &str,
        action: UserThreadAction,
        input_id: &str,
    ) -> Result<(
        ThreadRecord,
        any_agent::thread::AgentHost,
        crate::session::SessionRuntime,
        tokio::sync::OwnedMutexGuard<()>,
    )> {
        self.ensure_prompt_runtime_ready()?;
        self.domain
            .prepare_prompt_admission(id, action, input_id)
            .await
    }

    pub(in crate::studio::runtime) fn validate_prompt_owner(
        &self,
        id: &str,
        session: &crate::session::SessionRuntime,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<()> {
        self.domain.validate_prompt_owner(id, session, thread)
    }
}

impl StudioRuntime {
    pub(in crate::studio::runtime) fn validate_prompt_owner(
        &self,
        id: &str,
        session: &crate::session::SessionRuntime,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<()> {
        self.session_commands
            .validate_prompt_owner(id, session, thread)
    }

    /// The canonical owner record; the narrow interaction owner resolves it from the directory.
    pub(in crate::studio::runtime) async fn read_owned_thread(
        &self,
        thread_id: &str,
    ) -> Result<ThreadRecord> {
        self.session_commands.read_owned_thread(thread_id).await
    }

    pub(crate) fn find_owned_thread(&self, thread_id: &str) -> Result<Option<ThreadRecord>> {
        self.session_commands.find_owned_thread(thread_id)
    }
}
