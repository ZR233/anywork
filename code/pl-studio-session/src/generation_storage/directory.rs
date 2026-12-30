//! Collaboration directory decisions never restore execution or open a conversation writer.
use anyhow::{Context, Result, bail};
use pl_studio_protocol::{
    AgentBackend, AgentBackendKind, AgentId, AgentThreadIdentity, SessionDirectoryRow, Thread,
};

use super::GenerationProduct;
use crate::{
    ThreadAssemblyError,
    records::row_projection,
    session_reads::{read_catalog_member, read_catalog_thread, read_directory_tree},
};

impl GenerationProduct {
    pub fn identity(&self, thread: &str) -> Result<AgentThreadIdentity> {
        self.directory
            .agent_execution_identity(thread)
            .map(|(identity, _, _)| identity)
            .context("agent directory identity is missing")
    }

    pub fn direct_child(&self, caller: &str, target: &str) -> Result<bool> {
        let caller = self.identity(caller)?;
        let target = self.identity(target)?;
        Ok(caller.session_id == target.session_id
            && target.parent_agent_id.as_ref() == Some(&caller.agent_id))
    }

    pub fn record(&self, id: &str) -> Result<Thread> {
        // CatalogStore is the directory owner already loaded in RAM. There is no SQL/file read
        // and no fallback through a second product mirror during unpublished preparation.
        read_catalog_thread(&self.storage, id)?
            .map(Thread::from)
            .context("agent product association is missing")
    }
    pub fn authorize(&self, caller: &str, target: &str) -> Result<Vec<AgentId>> {
        let caller = self.identity(caller)?;
        let mut member = self.identity(target)?;
        let mut path = Vec::new();
        loop {
            anyhow::ensure!(
                member.session_id == caller.session_id,
                "agent query target belongs to another tree"
            );
            if path.contains(&member.agent_id) {
                bail!("cyclic agent ancestry");
            }
            path.push(member.agent_id.clone());
            let Some(parent) = member.parent_agent_id else {
                break;
            };
            member = self
                .directory
                .member_identity(&caller.session_id, &parent)
                .context("agent parent directory identity is missing")?;
        }
        anyhow::ensure!(
            path.contains(&caller.agent_id),
            "agent query target is not the caller or its descendant"
        );
        path.reverse();
        Ok(path)
    }
    pub fn directory_rows_for_root(
        &self,
        caller: &str,
    ) -> anyhow::Result<
        Vec<(
            SessionDirectoryRow,
            bool,
            Option<pl_studio_protocol::ThreadStatus>,
        )>,
    > {
        let caller = self
            .directory
            .directory_member(caller)
            .and_then(|member| match member {
                Some(member) => Ok(Some(member)),
                None => read_catalog_member(&self.storage, caller),
            })
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "read directory association",
                source: source.reallocate_into_boxed_dyn_error_without_backtrace(),
            })?
            .ok_or_else(|| ThreadAssemblyError::Identity(caller.into()))?;
        let members = read_directory_tree(&self.storage, &caller.root_thread_id)?;
        Ok(members
            .into_iter()
            .map(|member| {
                (
                    row_projection(&member.session, &member.agent),
                    member.agent.explicitly_closed,
                    self.directory.explicit_close_status(&member.agent.agent_id),
                )
            })
            .collect())
    }

    pub fn child_close_scope(
        &self,
        caller: &str,
        target: &AgentId,
    ) -> Result<Vec<(usize, String, AgentBackendKind)>> {
        let mut scope = Vec::new();
        for (member, _, _) in self.directory_rows_for_root(caller)? {
            if member.thread_id != caller {
                let path = self.authorize(caller, &member.thread_id)?;
                if path.contains(target) {
                    let backend = match member.backend {
                        AgentBackend::Native { .. } => AgentBackendKind::Native,
                        AgentBackend::Acp { .. } => AgentBackendKind::Acp,
                    };
                    scope.push((path.len(), member.thread_id, backend));
                }
            }
        }
        scope.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| left.1.cmp(&right.1)));
        Ok(scope)
    }
}
