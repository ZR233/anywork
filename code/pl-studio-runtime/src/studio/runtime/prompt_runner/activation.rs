//! Thread 对应 agent 的激活、驻留恢复与 canonical owner 读取。

use anyhow::Result;

use crate::studio::ThreadRecord;

use super::super::StudioRuntime;

impl StudioRuntime {
    pub(in crate::studio::runtime) fn validate_prompt_owner(
        &self,
        id: &str,
        session: &crate::session::SessionRuntime,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<()> {
        self.session_commands
            .domain
            .validate_prompt_owner(id, session, thread)
    }

    /// The canonical owner record; the narrow interaction owner resolves it from the directory.
    pub(in crate::studio::runtime) async fn read_owned_thread(
        &self,
        thread_id: &str,
    ) -> Result<ThreadRecord> {
        self.session_commands
            .reads
            .canonical()
            .require_directory_thread(thread_id)
    }

    pub(crate) fn find_owned_thread(&self, thread_id: &str) -> Result<Option<ThreadRecord>> {
        self.session_commands
            .reads
            .canonical()
            .find_directory_thread(thread_id)
    }
}
