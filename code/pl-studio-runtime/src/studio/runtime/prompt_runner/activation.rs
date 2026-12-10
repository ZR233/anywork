//! Thread 对应 agent 的激活、驻留恢复与 canonical owner 读取。

use anyhow::Result;

use crate::studio::ThreadRecord;

use super::super::{SessionCommandOwner, StudioRuntime};
use super::{UserThreadAction, ensure_user_root_target};
use crate::thread_assembler::ThreadAssemblyError;

impl SessionCommandOwner {
    /// Restore the owner without global lifecycle admission, then take its own input permit.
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
        let started = std::time::Instant::now();
        self.ensure_prompt_runtime_ready()?;
        let thread = tokio::select! {
            biased;
            () = self.shutdown_latch.committed() => anyhow::bail!("Studio runtime is closing"),
            thread = self.ensure_thread_owner(id) => thread?,
        };
        let operation_started = std::time::Instant::now();
        let session = self.require_session(id)?;
        let permit = tokio::select! {
            biased;
            () = self.shutdown_latch.committed() => anyhow::bail!("Studio runtime is closing"),
            permit = session.agent_operation(id) => permit,
        };
        tracing::debug!(
            target: "prompt_submission",
            thread_id = id,
            input_id,
            ?action,
            owner_ready_us = operation_started.duration_since(started).as_micros() as u64,
            operation_wait_us = operation_started.elapsed().as_micros() as u64,
            "prompt thread admission acquired"
        );
        let record = self.read_owned_thread(id).await?;
        ensure_user_root_target(&record, action)?;
        self.validate_prompt_owner(id, &session, &thread)?;
        Ok((record, thread, session, permit))
    }

    pub(in crate::studio::runtime) fn validate_prompt_owner(
        &self,
        id: &str,
        session: &crate::session::SessionRuntime,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<()> {
        let current = self.require_session(id)?;
        if !std::sync::Arc::ptr_eq(&session.0, &current.0)
            || !session
                .thread(id)
                .is_some_and(|owner| owner.same_instance(thread))
        {
            return Err(ThreadAssemblyError::Closed.into());
        }
        session.ensure_agent_admission_open(id)?;
        Ok(())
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
