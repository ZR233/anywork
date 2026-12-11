//! Canonical reads of a session member, without activation or a second directory.
mod access;
mod activation;
pub use activation::NativeActivationRoute;
mod conversation;
mod history;

pub use access::{ThreadAccess, require_thread_access};
pub use conversation::project_thread_snapshot;
pub use history::{ColdHistoryFormatCheck, open_history_database_read_only, open_native_history};

use anyhow::Result;
use pl_studio_protocol::{StudioError, Thread, recovery_types::StudioRecoveryIssue};
use pl_studio_storage::studio_store::StudioStorage;

use crate::{
    SessionGeneration, SessionTable,
    directory_state::StudioDirectoryState,
    records::{ThreadRecord, thread_projection},
};

/// Read only the canonical recovery facts. Recovery scans and worktree mutation aren't
/// capabilities of a session reader.
pub trait RecoveryReadFacts: Sync {
    fn recovery_issues(&self) -> Vec<StudioRecoveryIssue>;
}

/// Borrows the existing directory, recovery facts, and concrete Storage owner.
/// It retains no generation, reader, or recovery snapshot.
pub struct SessionReads<'a> {
    directory: &'a StudioDirectoryState,
    storage: &'a StudioStorage,
    recovery: &'a dyn RecoveryReadFacts,
}

impl<'a> SessionReads<'a> {
    pub fn new(
        directory: &'a StudioDirectoryState,
        storage: &'a StudioStorage,
        recovery: &'a dyn RecoveryReadFacts,
    ) -> Self {
        Self {
            directory,
            storage,
            recovery,
        }
    }

    /// Metadata-only lookup. The committed directory wins; only an absent row
    /// falls back to the saved catalog. This lookup alone grants no content access.
    pub fn read_thread(&self, id: &str) -> Result<Thread> {
        if let Some(thread) = self.directory.thread_snapshot(id)? {
            return Ok(thread);
        }
        read_catalog_thread(self.storage, id)?
            .map(Into::into)
            .ok_or_else(|| StudioError::not_found("session").into())
    }

    /// Commands requiring an owned directory row intentionally have no cold catalog fallback.
    pub fn find_directory_thread(&self, id: &str) -> Result<Option<ThreadRecord>> {
        Ok(self
            .directory
            .thread_snapshot(id)?
            .map(ThreadRecord::from_directory_thread))
    }

    pub fn require_directory_thread(&self, id: &str) -> Result<ThreadRecord> {
        self.find_directory_thread(id)?
            .ok_or_else(|| StudioError::not_found("session").into())
    }

    pub fn read_authorized_thread(&self, id: &str) -> Result<Thread> {
        let thread = self.read_thread(id)?;
        self.require_member_read(&thread.id, &thread.workspace_id)?;
        Ok(thread)
    }

    pub fn require_project_thread_admission(&self, workspace_id: &str) -> Result<()> {
        self.require_project_execution_access(workspace_id)?;
        anyhow::ensure!(
            self.storage
                .workspaces()
                .get(workspace_id)
                .is_some_and(|entry| !entry.closed),
            "selected Project is closed or its archive needs to be retried"
        );
        Ok(())
    }

    fn require_project_execution_access(&self, workspace_id: &str) -> anyhow::Result<()> {
        use pl_studio_protocol::{
            StudioRecoveryImpact as Impact, StudioRecoveryIssueScope as Scope,
        };
        let issues = self
            .recovery
            .recovery_issues()
            .into_iter()
            .filter(|issue| {
                (issue.scope == Scope::Application
                    || (issue.scope == Scope::Project
                        && issue.workspace_id.as_deref() == Some(workspace_id)))
                    && issue.impact != Impact::Advisory
            })
            .collect::<Vec<_>>();
        if issues.is_empty() {
            return Ok(());
        }
        Err(pl_studio_protocol::StudioError::new(
            pl_studio_protocol::StudioErrorCode::Unavailable,
            "Project execution preparation is blocked by recovery",
            true,
        )
        .with_details(serde_json::json!({"workspaceId": workspace_id, "issues": issues}))
        .into())
    }

    pub fn require_member_execution(&self, id: &str, workspace: &str) -> Result<()> {
        require_thread_access(
            self.recovery.recovery_issues(),
            id,
            workspace,
            ThreadAccess::Execute,
        )
    }

    pub fn require_member_read(&self, id: &str, workspace: &str) -> Result<()> {
        require_thread_access(
            self.recovery.recovery_issues(),
            id,
            workspace,
            ThreadAccess::Read,
        )
    }
}

/// Cold directory metadata is projected from the registered catalog's original member and session.
pub fn read_catalog_thread(storage: &StudioStorage, id: &str) -> Result<Option<ThreadRecord>> {
    let catalog = storage.catalog();
    catalog
        .agent_by_thread(id)
        .and_then(|agent| {
            catalog
                .get_session(&agent.session_id)
                .map(|session| (session, agent))
        })
        .map(|(session, agent)| {
            thread_projection(&session, &agent, |id| {
                catalog.get_agent(id).map(|agent| agent.thread_id)
            })
            .map(ThreadRecord::from_directory_thread)
        })
        .transpose()
}

/// Saved directory facts for one project; callers decide how to combine live rows.
pub fn read_catalog_members_for_project(
    storage: &StudioStorage,
    workspace_id: &str,
) -> Result<Vec<crate::records::DirectoryMember>> {
    let catalog = storage.catalog();
    catalog
        .sessions()
        .into_iter()
        .filter(|session| session.workspace_id == workspace_id)
        .flat_map(|session| {
            catalog
                .agents_for_session(&session.session_id)
                .into_iter()
                .map(move |agent| (session.clone(), agent))
        })
        .map(|(session, agent)| {
            crate::records::DirectoryMember::resolve(session, agent, |id| catalog.get_agent(id))
        })
        .collect()
}

/// Saved members of the exact root, including archived descendants.
pub fn read_directory_tree(
    storage: &StudioStorage,
    root_id: &str,
) -> Result<Vec<crate::records::DirectoryMember>> {
    let catalog = storage.catalog();
    root_members(storage, root_id, |session, agent| {
        crate::records::DirectoryMember::resolve(session.clone(), agent, |id| catalog.get_agent(id))
    })
}

/// Saved thread summaries without restoring a generation or opening Current.
pub fn read_catalog_threads_for_root(
    storage: &StudioStorage,
    root_id: &str,
) -> Result<Vec<ThreadRecord>> {
    let catalog = storage.catalog();
    root_members(storage, root_id, |session, agent| {
        thread_projection(session, &agent, |id| {
            catalog.get_agent(id).map(|agent| agent.thread_id)
        })
        .map(ThreadRecord::from_directory_thread)
    })
}

fn root_members<T>(
    storage: &StudioStorage,
    root_id: &str,
    mut project: impl FnMut(
        &crate::records::SessionDirectoryRecord,
        crate::records::AgentDirectoryRecord,
    ) -> Result<T>,
) -> Result<Vec<T>> {
    let catalog = storage.catalog();
    let Some(session) = catalog
        .agent_by_thread(root_id)
        .filter(|agent| agent.is_root_agent())
        .and_then(|agent| {
            catalog
                .get_session(&agent.session_id)
                .filter(|session| session.root_agent_id == agent.agent_id)
        })
    else {
        return Ok(Vec::new());
    };
    catalog
        .agents_for_session(&session.session_id)
        .into_iter()
        .map(|agent| project(&session, agent))
        .collect()
}

impl<G: SessionGeneration> SessionTable<G> {
    /// Only an absent directory identity may fall back to an unpublished resident preparation.
    /// A known but cold session remains absent, even if another generation holds this address.
    pub fn resident_for_thread(&self, directory: &StudioDirectoryState, id: &str) -> Option<G> {
        if let Some((identity, _, _)) = directory.agent_execution_identity(id) {
            return self.get(&identity.session_id);
        }
        self.holding(id)
    }
}

/// Cold read of the saved association, used by factories and activation planning.
pub fn read_catalog_member(
    storage: &StudioStorage,
    thread_id: &str,
) -> Result<Option<crate::records::DirectoryMember>> {
    let catalog = storage.catalog();
    catalog
        .agent_by_thread(thread_id)
        .map(|agent| {
            let session = catalog
                .get_session(&agent.session_id)
                .ok_or_else(|| anyhow::anyhow!("directory Session is missing"))?;
            crate::records::DirectoryMember::resolve(session, agent, |id| catalog.get_agent(id))
        })
        .transpose()
}

/// Select a single authorized directory scope before materializing a close generation.
pub fn session_for_roots(
    directory: &StudioDirectoryState,
    roots: &[String],
) -> Result<crate::SessionId, crate::ThreadAssemblyError> {
    use crate::ThreadAssemblyError;
    let mut session_id = None;
    for root in roots {
        let (identity, _, _) = directory
            .agent_execution_identity(root)
            .ok_or_else(|| ThreadAssemblyError::Identity(root.clone()))?;
        match &session_id {
            None => session_id = Some(identity.session_id),
            Some(existing) if existing != &identity.session_id => {
                return Err(ThreadAssemblyError::Identity(root.clone()));
            }
            Some(_) => {}
        }
    }
    let session_id =
        session_id.ok_or_else(|| ThreadAssemblyError::Identity("archive scope is empty".into()))?;
    Ok(session_id)
}
