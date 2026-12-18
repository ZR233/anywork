use crate::studio::worktree::worktree_lease::WorktreeLeasePhysical;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::agent::worktree::{WorktreeError, WorktreeHandle, WorktreeManager};
use crate::studio::worktree::worktree_lease::{WorktreeLease, WorktreeLeaseState};
use crate::studio::{
    StudioRecoveryImpact, StudioRecoveryIssue, StudioRecoveryIssueAction,
    StudioRecoveryIssueCategory, StudioRecoveryIssueScope, StudioRecoveryRegistry,
    StudioRecoveryWorktreeOwner, StudioWorktreeInspection,
};
use pl_tool::workspace::resolve_workspace_root;

use super::super::StudioRuntime;

/// Shared preview and publication for workspace recovery. The Session table owns
/// the callback, which borrows this publisher through a weak reference.
pub(in crate::studio::runtime) struct WorkspaceRecovery {
    pub(super) store: crate::studio::StudioStore,
    pub(super) worktrees: crate::studio::worktree::worktree_lease::WorktreeLeaseOwner,
    pub(super) directory: crate::studio::StudioDirectoryState,
    pub(super) sessions: crate::session::SessionTable,
    pub(super) recovery: crate::studio::StudioRecoveryRegistry,
    pub(super) ssh_manager: std::sync::Arc<pl_tool::remote::SshManager>,
}

impl super::super::SessionCommandOwner {
    /// Schedule only explicit Native source obligations, including sessions that are not resident.
    /// Opening these histories does not activate an execution, a model or a workspace.
    pub(in crate::studio::runtime) async fn resume_native_terminal_deliveries(
        &self,
        issues: &mut Vec<StudioRecoveryIssue>,
    ) {
        let catalog = self.store.product().catalog();
        for entry in catalog.agents() {
            if matches!(entry.backend, crate::AgentBackend::Acp { .. }) {
                continue;
            }
            let result = async {
                let session_record = catalog
                    .get_session(&entry.session_id)
                    .context("Native terminal source has no session in catalog")?;
                let child =
                    crate::studio::records::thread_projection(&session_record, &entry, |id| {
                        catalog.get_agent(id).map(|agent| agent.thread_id)
                    })?;
                let Some(parent) = child.parent_thread_id.as_deref() else {
                    return Ok::<_, anyhow::Error>(());
                };
                if catalog
                    .agent_by_thread(parent)
                    .is_some_and(|parent| matches!(parent.backend, crate::AgentBackend::Acp { .. }))
                {
                    return Ok(());
                }
                if crate::session::native_terminal::saved_obligations(&self.store, &child)
                    .await?
                    .is_empty()
                {
                    return Ok(());
                }
                let session = self
                    .domain
                    .table()
                    .materialize(&crate::SessionId::new(entry.session_id.clone())?)?;
                session.recover_saved_review_deliveries(&child).await?;
                Ok(())
            }
            .await;
            if let Err(error) = result {
                tracing::warn!(thread_id = entry.thread_id, error = %format!("{error:#}"),
                    "Native terminal recovery remains pending");
                issues.push(StudioRecoveryIssue {
                    id: format!("native-terminal-delivery:{}", entry.thread_id),
                    scope: StudioRecoveryIssueScope::Thread,
                    category: StudioRecoveryIssueCategory::Storage,
                    impact: StudioRecoveryImpact::Advisory,
                    action: StudioRecoveryIssueAction::Retry,
                    workspace_id: catalog
                        .get_session(&entry.session_id)
                        .map(|session| session.workspace_id),
                    thread_id: Some(entry.thread_id),
                    message: format!("Native terminal delivery recovery failed: {error:#}"),
                    worktree: None,
                });
            }
        }
    }

    /// Materialize sessions for any durable unfinished explicit-close jobs and resume them even
    /// when no session was resident yet at startup.
    pub(in crate::studio::runtime) async fn resume_agent_closes(&self) -> Result<()> {
        let pending = self.store.agent_closes().await?;
        let mut session_ids = BTreeSet::new();
        let mut failures = Vec::new();
        for record in &pending {
            if record.execution_closed && record.worktree_cleanup.is_terminal() {
                continue;
            }
            if let Some((identity, _, _)) =
                self.directory.agent_execution_identity(&record.agent_id)
            {
                session_ids.insert(identity.session_id);
                continue;
            }
            match self
                .store
                .product()
                .catalog()
                .agent_by_thread(&record.agent_id)
            {
                Some(agent) => match crate::SessionId::new(agent.session_id) {
                    Ok(session_id) => {
                        session_ids.insert(session_id);
                    }
                    Err(error) => failures.push(format!("{}: {error:#}", record.agent_id)),
                },
                None => failures.push(format!(
                    "{}: saved close intent has no session identity",
                    record.agent_id
                )),
            }
        }
        for session_id in session_ids {
            match self.domain.table().materialize(&session_id) {
                Ok(session) => {
                    if let Err(error) = session.resume_agent_closes().await {
                        failures.push(format!("{}: {error:#}", session_id.as_str()));
                    }
                }
                Err(error) => failures.push(format!("{}: {error:#}", session_id.as_str())),
            }
        }
        for record in self.store.agent_closes().await? {
            self.thread_factory.sync_agent_close_recovery(&record);
        }
        anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
        Ok(())
    }

    pub(in crate::studio::runtime) async fn append_agent_close_recovery_issues(
        &self,
        issues: &mut Vec<StudioRecoveryIssue>,
    ) -> Result<()> {
        for record in self.store.agent_closes().await? {
            if let Some(issue) = pl_studio_session::agent_close::agent_close_recovery_issue(&record)
            {
                issues.push(issue);
            }
        }
        Ok(())
    }
}

impl WorkspaceRecovery {
    pub(in crate::studio::runtime) fn lease(&self, owner: &str) -> Option<WorktreeLease> {
        self.worktrees.get(owner)
    }

    pub(in crate::studio::runtime) async fn append_worktree_recovery_issues(
        &self,
        recovery_issues: &mut Vec<StudioRecoveryIssue>,
    ) -> Result<()> {
        for lease in self.worktrees.snapshot() {
            // Only resources that need manual handling enter the cleanup entry: a healthy
            // A healthy confirmed binding is not an incident. In-creation leases remain
            // protected separately; failed or unresolved Prepared/Preserved facts stay visible.
            if let Some(issue) = self.worktree_recovery_issue(&lease).await {
                recovery_issues.push(issue);
            }
        }
        self.append_unregistered_worktrees(recovery_issues).await?;
        Ok(())
    }

    /// Discover local resources whose last lease may have been lost with an unflushed process.
    /// Unknown ownership is diagnostic only: no inferred lease or automatic deletion.
    async fn append_unregistered_worktrees(
        &self,
        issues: &mut Vec<StudioRecoveryIssue>,
    ) -> Result<()> {
        let known = self
            .worktrees
            .snapshot()
            .into_iter()
            .filter(|lease| lease.state != WorktreeLeaseState::Cleaned)
            .flat_map(|lease| {
                [
                    Some(normalized_local_path(Path::new(&lease.path))),
                    lease
                        .legacy_path
                        .as_deref()
                        .map(|path| normalized_local_path(Path::new(path))),
                ]
            })
            .flatten()
            .collect::<BTreeSet<_>>();
        // Managed checkouts live in the user-level pool, never inside a business repository.
        let pool = normalized_local_path(&self.store.product().paths().worktrees_dir());
        let mut found = BTreeSet::new();
        collect_pool_leaves(&pool, &mut found).await?;
        let mut registered_owners = BTreeMap::new();
        for project in self.directory.project_snapshot().await {
            if project.ssh_alias.is_some() {
                continue;
            }
            let project_path = PathBuf::from(&project.path);
            let Some((_, registered)) =
                tokio::task::spawn_blocking(move || pl_git::registrations(&project_path)).await??
            else {
                continue;
            };
            for path in registered {
                let path = normalized_local_path(&path);
                if path.starts_with(&pool) {
                    registered_owners
                        .entry(path.clone())
                        .or_insert_with(|| project.id.clone());
                    found.insert(path);
                }
            }
        }
        for path in found.difference(&known) {
            issues.push(StudioRecoveryIssue {
                id: format!(
                    "unregistered-worktree:{}",
                    any_agent::context::content_hash(path.to_string_lossy().as_bytes())
                ),
                scope: StudioRecoveryIssueScope::Project,
                category: StudioRecoveryIssueCategory::Repository,
                impact: StudioRecoveryImpact::Advisory,
                action: StudioRecoveryIssueAction::Retry,
                workspace_id: registered_owners.get(path).cloned(),
                thread_id: None,
                message: format!("Unregistered worktree preserved at {}; ownership must be inspected before explicit cleanup", path.display()),
                worktree: None,
            });
        }
        Ok(())
    }

    /// Recovery issue for a lease that needs manual handling, or `None` when the resource
    /// is still used by a registered owner.
    async fn worktree_recovery_issue(&self, lease: &WorktreeLease) -> Option<StudioRecoveryIssue> {
        if self
            .store
            .agent_close(&lease.owner_thread_id)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            return None;
        }
        // 创建中的 lease 是进程内正在工作的资源：既不是崩溃遗留，也不可人工处置。
        if self.worktrees.is_creating(&lease.owner_thread_id) {
            return None;
        }
        if lease.state == WorktreeLeaseState::Cleaned {
            return if self.worktrees.is_durable(lease) {
                None
            } else {
                Some(self.worktree_issue(
                    lease,
                    &WorktreeIssueFacts {
                        observation: Err(WorktreeError::InvalidResource(
                            "physical cleanup completed; durable completion acknowledgement is pending".into(),
                        ).into()),
                        owner: self.worktree_owner_facts(&lease.owner_thread_id).await,
                    },
                    worktree_state_message(lease),
                ))
            };
        }
        let facts = self.worktree_issue_facts(lease).await;
        // Archiving intentionally retains the original workspace. A confirmed, healthy
        // binding with an existing owner is normal even when that owner is archived.
        // Local content affects deletion eligibility, not whether recovery is needed.
        if lease.state == WorktreeLeaseState::Active
            && self.worktrees.is_durable(lease)
            && matches!(facts.owner, Ok(WorktreeOwnerFacts { exists: true, .. }))
            && facts.inspection() == StudioWorktreeInspection::Available
        {
            return None;
        }
        let mut issue = self.worktree_issue(lease, &facts, worktree_state_message(lease));
        if self.thread_requires_execution_workspace(lease, &facts) && facts.observation.is_err() {
            issue.impact = StudioRecoveryImpact::ExecutionBlocked;
        }
        Some(issue)
    }
}

impl WorkspaceRecovery {
    /// Observation never changes lease state. Existence is established only by backend stat.
    async fn worktree_issue_facts(&self, lease: &WorktreeLease) -> WorktreeIssueFacts {
        let observation = async {
            lease.validate_identity()?;
            self.worktree_manager(lease)
                .await?
                .preview(&worktree_handle(lease))
                .await
                .map_err(anyhow::Error::from)
        }
        .await;
        WorktreeIssueFacts {
            observation,
            owner: self.worktree_owner_facts(&lease.owner_thread_id).await,
        }
    }

    fn worktree_issue(
        &self,
        lease: &WorktreeLease,
        facts: &WorktreeIssueFacts,
        message: String,
    ) -> StudioRecoveryIssue {
        let preview = facts.observation.as_ref().ok();
        let mut message = message;
        match facts
            .observation
            .as_ref()
            .err()
            .and_then(|error| error.downcast_ref::<WorktreeError>())
        {
            None if facts.observation.is_ok() => {}
            Some(WorktreeError::Missing) => message
                .push_str("; worktree path is missing; this inspection does not mark it cleaned"),
            Some(WorktreeError::IdentityMismatch(_)) => {
                message.push_str(
                    "; worktree identity conflicts with its lease; cleanup is not authorized by this inspection",
                );
            }
            _ => message.push_str(
                "; worktree could not be confirmed; cleanup is not authorized by this inspection",
            ),
        }
        if let Err(error) = &facts.observation {
            message.push_str("; ");
            message.push_str(&worktree_error_diagnostic(error));
        }
        match &facts.owner {
            Ok(owner) if !owner.exists => {
                message.push_str("; no published Thread remains for this lease")
            }
            Ok(owner) if owner.retained => {
                message.push_str("; a Thread retains ownership of this workspace")
            }
            Ok(_) => {}
            Err(error) => {
                message.push_str("; cannot confirm workspace owner: ");
                message.push_str(&super::shutdown::redacted_chain(error));
            }
        }
        let can_cleanup = matches!(
            &facts.owner,
            Ok(WorktreeOwnerFacts {
                retained: false,
                ..
            })
        ) && preview.is_some_and(|preview| {
            preview.changed_files.is_empty() && preview.ignored_files.is_empty()
        }) && !matches!(
            lease.state,
            WorktreeLeaseState::Cleaned | WorktreeLeaseState::CleanupRequested
        ) && !self.worktrees.is_creating(&lease.owner_thread_id);
        StudioRecoveryIssue {
            id: StudioRecoveryRegistry::worktree_issue_id(&lease.owner_thread_id),
            scope: StudioRecoveryIssueScope::Thread,
            category: StudioRecoveryIssueCategory::Repository,
            impact: StudioRecoveryImpact::Advisory,
            action: if can_cleanup {
                StudioRecoveryIssueAction::CleanupWorktree
            } else {
                StudioRecoveryIssueAction::Retry
            },
            workspace_id: Some(lease.workspace_id.clone()),
            // The issue belongs to the Thread that owns the workspace. A child's site must be resolvable
            // — and retirable — by that child alone; attributing it to the root made activation unable
            // to clear its own entry and let a root activation clear a different child's entry.
            thread_id: Some(lease.owner_thread_id.clone()),
            message: bounded_diagnostic(&message),
            worktree: Some(crate::StudioWorktreeRecoveryPreview {
                inspection: facts.inspection(),
                owner_kind: recovery_owner(lease.owner_kind),
                owner_thread_id: lease.owner_thread_id.clone(),
                lease_revision: lease.revision,
                state: lease.state.label().to_string(),
                repository_root: lease.repository_root.clone(),
                path: lease.path.clone(),
                branch: preview.and_then(|preview| preview.branch.clone()),
                base_commit: lease.base_commit.clone(),
                head_commit: preview.map(|preview| preview.head.clone()),
                dirty: preview.map(|preview| {
                    !preview.changed_files.is_empty() || !preview.ignored_files.is_empty()
                }),
                changed_files: preview.map(|preview| preview.changed_files.clone()),
                ignored_files: preview.map(|preview| preview.ignored_files.clone()),
            }),
        }
    }
}

impl StudioRuntime {
    pub async fn cleanup_preserved_worktree(
        &self,
        owner_kind: StudioRecoveryWorktreeOwner,
        owner_thread_id: &str,
        expected_lease_revision: u64,
    ) -> Result<()> {
        let workspace = self.workspaces.workspace_recovery.clone();
        let reads = self.session_commands.reads.clone();
        let owner_thread_id = owner_thread_id.to_owned();
        self.session_commands
            .run_thread_lifecycle_operation(async move {
                workspace
                    .cleanup_preserved_worktree_owned(
                        &reads,
                        owner_kind,
                        &owner_thread_id,
                        expected_lease_revision,
                    )
                    .await
            })
            .await
    }
}

impl WorkspaceRecovery {
    /// The retained lifecycle worker owns admission and the owner guard through every flush/Git
    /// await. Dropping the public waiter cannot abandon an admitted cleanupRequested lease.
    async fn cleanup_preserved_worktree_owned(
        &self,
        reads: &super::super::SessionReadOwner,
        owner_kind: StudioRecoveryWorktreeOwner,
        owner_thread_id: &str,
        expected_lease_revision: u64,
    ) -> Result<()> {
        // Physical cleanup is serialized with every other product operation on this owner: a restore or
        // archive holds the lifecycle admission, and activation, submission and stopping hold the
        // per-Thread operation guard. Both are taken here in the same order archiving uses (lifecycle
        // first), so a cleanup can neither race a restore that revives the Thread and reuses the site
        // nor an activation that is already running in it.
        let _operation = reads
            .require_session(owner_thread_id)?
            .agent_operation(owner_thread_id)
            .await;
        // Re-read the lease *after* the guards: the facts the card was rendered from may already be
        // stale, and every check below must run against the state that is true while nothing else can
        // change it.
        let lease = self
            .worktrees
            .get(owner_thread_id)
            .ok_or_else(|| anyhow::anyhow!("worktree lease does not exist"))?;
        anyhow::ensure!(
            self.store.agent_close(owner_thread_id).await?.is_none(),
            "closed child worktrees belong to their durable close owner, not generic Recovery cleanup"
        );
        // 创建中的 lease 属于进程内正在进行的创建，陈旧卡片不得删除它。
        anyhow::ensure!(
            !self.worktrees.is_creating(owner_thread_id),
            "worktree lease is still being created"
        );
        anyhow::ensure!(
            recovery_owner(lease.owner_kind) == owner_kind,
            "worktree lease ownership does not match the requested source"
        );
        anyhow::ensure!(
            lease.revision == expected_lease_revision,
            "worktree lease revision conflict: expected {expected_lease_revision}, actual {}",
            lease.revision
        );
        // Server-side precondition: a stale or forged card must never delete a workspace a
        // retained Thread still owns. The lease state cannot grant that: a `preserved` site may
        // still have an owner, so only a site without retained ownership is
        // eligible for explicit cleanup.
        anyhow::ensure!(
            !self
                .worktree_owner_facts(&lease.owner_thread_id)
                .await?
                .retained,
            "worktree lease still has retained Thread ownership"
        );
        let owner = reads
            .canonical()
            .find_directory_thread(&lease.owner_thread_id)?;
        if let Some(owner) = &owner {
            anyhow::ensure!(
                lease.workspace_id == owner.workspace_id
                    && lease.root_thread_id == owner.root_thread_id,
                WorktreeError::IdentityMismatch(
                    "owner: lease differs from the directory owner".into()
                )
            );
        }
        let project = match self
            .directory
            .project_snapshot()
            .await
            .into_iter()
            .find(|project| project.id == lease.workspace_id)
        {
            Some(project) => project,
            None => self
                .store
                .product()
                .read_project(&lease.workspace_id)
                .await?
                .ok_or_else(|| {
                    WorktreeError::IdentityMismatch("project: lease project is missing".into())
                })?,
        };
        anyhow::ensure!(
            project.ssh_alias == lease.ssh_alias,
            WorktreeError::IdentityMismatch("remote target: project differs from the lease".into())
        );
        let project_root =
            crate::studio::worktree::workspace_preparation::resolved_project_root(&project)?;
        let home = self.store.product().paths().home().to_owned();
        let (repository, manager, endpoint) =
            crate::studio::worktree::workspace_preparation::repository_manager(
                &home,
                &self.ssh_manager,
                project.ssh_alias.as_deref(),
                &project_root,
            )
            .await?;
        anyhow::ensure!(
            repository == std::path::Path::new(&lease.repository_root),
            WorktreeError::IdentityMismatch("repository: project differs from the lease".into())
        );
        let identity =
            crate::studio::worktree::workspace_preparation::cleanup_identity(&self.store, &lease)
                .await?;
        anyhow::ensure!(
            endpoint == identity.endpoint && identity.matches_root(&lease.path),
            WorktreeError::IdentityMismatch(
                "physical cleanup endpoint differs from the original binding".into()
            )
        );
        if let Err(error) = crate::studio::worktree::workspace_preparation::cleanup_workspace(
            &self.store,
            &self.worktrees,
            &manager,
            lease,
            crate::agent::worktree::WorktreeCleanupPolicy::Safe,
        )
        .await
        {
            if let Some(remaining) = self.worktrees.get(owner_thread_id) {
                self.publish_worktree_recovery(Some("safe cleanup did not complete"), &remaining)
                    .await;
            }
            return Err(error);
        }
        self.recovery
            .remove_issue(&StudioRecoveryRegistry::worktree_issue_id(owner_thread_id));
        Ok(())
    }
}

impl WorkspaceRecovery {
    /// The caller has settled the physical lease. Clear the creation window before
    /// publishing, so periodic recovery and explicit publication observe the same fact.
    pub(in crate::studio::runtime) async fn settle_session_worktree_failure(
        &self,
        thread_id: &str,
        reason: Option<&str>,
    ) {
        self.worktrees.clear_creating(thread_id);
        let Some(lease) = self.worktrees.get(thread_id) else {
            return;
        };
        if lease.state != WorktreeLeaseState::Preserved {
            return;
        }
        self.publish_worktree_recovery(reason, &lease).await;
    }

    /// Execution relevance is separate from physical cleanup eligibility. A closed or healthy
    /// preserved child must not turn a root's unrelated workspace into an execution dependency.
    fn thread_requires_execution_workspace(
        &self,
        lease: &WorktreeLease,
        facts: &WorktreeIssueFacts,
    ) -> bool {
        facts.owner.as_ref().is_ok_and(|owner| owner.retained)
            && !self
                .store
                .product()
                .catalog()
                .get_agent(&lease.owner_thread_id)
                .is_some_and(|entry| entry.explicitly_closed)
    }

    /// Publishes (or refreshes) the Recovery of one worktree lease from its **current**
    /// durable record; both ownership kinds share this entry.
    ///
    /// A creation failure that converges the lease to `preserved` must be visible
    /// immediately with its ownership, revision and preview instead of waiting for the
    /// next startup audit. The lease issue id is reused, so an earlier diagnostic for the
    /// same Thread is replaced rather than duplicated.
    pub(in crate::studio::runtime) async fn publish_worktree_recovery(
        &self,
        reason: Option<&str>,
        lease: &WorktreeLease,
    ) {
        let facts = self.worktree_issue_facts(lease).await;
        let state_message = worktree_state_message(lease);
        let message = match reason.map(str::trim).filter(|reason| !reason.is_empty()) {
            Some(reason) => format!("{reason}; {state_message}"),
            None => state_message,
        };
        let mut issue = self.worktree_issue(lease, &facts, message);
        if self.thread_requires_execution_workspace(lease, &facts) && facts.observation.is_err() {
            issue.impact = StudioRecoveryImpact::ExecutionBlocked;
        }
        let issue_id = issue.id.clone();
        self.recovery
            .update_if_current(&issue_id, Some(issue), || true);
    }

    /// Settles one owner's worktree Recovery entry after an explicit repair command.
    ///
    /// The command has just rewritten the recorded lease, so the entry is re-derived from
    /// those facts instead of the pre-repair snapshot: a checkout which verifies again
    /// clears its entry at once, and a defect which survived the command keeps one current
    /// description for the user.
    pub(in crate::studio::runtime) async fn settle_worktree_repair(&self, owner_thread_id: &str) {
        let Some(lease) = self.worktrees.get(owner_thread_id) else {
            self.recovery
                .remove_issue(&StudioRecoveryRegistry::worktree_issue_id(owner_thread_id));
            return;
        };
        match self.worktree_recovery_issue(&lease).await {
            Some(issue) => {
                let issue_id = issue.id.clone();
                self.recovery
                    .update_if_current(&issue_id, Some(issue), || true);
            }
            None => self
                .recovery
                .remove_issue(&StudioRecoveryRegistry::worktree_issue_id(owner_thread_id)),
        }
    }

    async fn worktree_manager(&self, lease: &WorktreeLease) -> Result<WorktreeManager> {
        crate::studio::worktree::workspace_preparation::manager_from_lease(
            &self.store,
            &self.ssh_manager,
            lease,
            None,
        )
        .await
    }

    /// Hot facts precede write-behind rows; query failure cannot disprove retained ownership.
    async fn worktree_owner_facts(&self, thread_id: &str) -> Result<WorktreeOwnerFacts> {
        // A retained execution/shutdown owner is stronger evidence than a missing or archived
        // directory row. Never infer inactivity while an in-process incarnation still exists.
        if self
            .sessions
            .resident_for_thread(&self.directory, thread_id)
            .and_then(|session| session.observed_thread(thread_id))
            .is_some()
        {
            return Ok(WorktreeOwnerFacts {
                exists: true,
                retained: true,
            });
        }
        if let Some(thread) = self.directory.directory_member(thread_id)? {
            return Ok(WorktreeOwnerFacts {
                exists: true,
                retained: !thread.session.archived,
            });
        }
        let record = self.store.directory_member(thread_id)?;
        Ok(WorktreeOwnerFacts {
            exists: record.is_some(),
            retained: record.is_some_and(|record| !record.session.archived),
        })
    }

    pub(super) fn scheduled_publisher(
        self: &std::sync::Arc<Self>,
    ) -> crate::session::WorkspaceRecoveryPublisher {
        let publisher = std::sync::Arc::downgrade(self);
        std::sync::Arc::new(move |thread, error| {
            let publisher = publisher.clone();
            Box::pin(async move {
                if let Some(publisher) = publisher.upgrade() {
                    publisher
                        .publish_session_workspace_issue(thread, error)
                        .await;
                }
            })
        })
    }

    /// Publishes the Recovery a failed `worktree` session activation must leave behind.
    ///
    /// The issue carries revision, branch, base and path whenever a durable lease still
    /// exists; a missing lease is reported without inventing ownership.
    pub(in crate::studio::runtime) async fn publish_session_workspace_issue(
        &self,
        thread: &crate::Thread,
        error: &anyhow::Error,
    ) {
        let issue_id = StudioRecoveryRegistry::worktree_issue_id(&thread.id);
        let without_lease = || StudioRecoveryIssue {
            id: issue_id.clone(),
            scope: StudioRecoveryIssueScope::Thread,
            category: StudioRecoveryIssueCategory::Repository,
            impact: StudioRecoveryImpact::ExecutionBlocked,
            action: StudioRecoveryIssueAction::Retry,
            workspace_id: Some(thread.workspace_id.clone()),
            thread_id: Some(thread.id.clone()),
            message: String::new(),
            worktree: None,
        };
        // 只要该 owner 还有 durable lease，就必须发布它的完整 preview（不论归属类型）；
        // 只有确实没有 lease 时才退化为无 preview 的诊断。
        let mut issue = match self.worktrees.get(&thread.id) {
            Some(lease) => {
                let facts = self.worktree_issue_facts(&lease).await;
                self.worktree_issue(&lease, &facts, String::new())
            }
            None => without_lease(),
        };
        issue.id = issue_id.clone();
        issue.impact = StudioRecoveryImpact::ExecutionBlocked;
        issue.thread_id = Some(thread.id.clone());
        let diagnostic = super::shutdown::redacted_chain(error);
        issue.message = bounded_diagnostic(&format!(
            "Thread cannot use its saved workspace and was not moved to the main workspace: {diagnostic}; {}",
            issue.message
        ));
        self.recovery
            .update_if_current(&issue_id, Some(issue), || true);
    }
}

impl super::super::SessionCommandOwner {
    pub(in crate::studio::runtime) async fn append_unavailable_project_recovery_issues(
        &self,
        recovery_issues: &mut Vec<StudioRecoveryIssue>,
    ) -> Result<()> {
        for project in self.store.product().list_projects().await? {
            if project.ssh_alias.is_some() {
                continue;
            }
            let Err(error) = resolve_workspace_root(Path::new(&project.path)) else {
                continue;
            };
            let issue_id = format!("recovery-issue-project-path-{}", project.id);
            // A project-scoped reminder (for example an unregistered worktree) must not hide an
            // independent, real failure of the project's execution workspace.
            if recovery_issues.iter().any(|issue| issue.id == issue_id) {
                continue;
            }
            recovery_issues.push(StudioRecoveryIssue {
                id: issue_id,
                scope: StudioRecoveryIssueScope::Project,
                category: StudioRecoveryIssueCategory::Repository,
                impact: StudioRecoveryImpact::ExecutionBlocked,
                action: StudioRecoveryIssueAction::Retry,
                workspace_id: Some(project.id),
                thread_id: None,
                message: format!("Project workspace is unavailable: {error}"),
                worktree: None,
            });
        }
        Ok(())
    }

    pub(in crate::studio::runtime) async fn append_thread_execution_recovery_issues(
        &self,
        issues: &mut Vec<StudioRecoveryIssue>,
    ) -> Result<()> {
        let catalog = self.store.product().catalog();
        let sessions: std::collections::BTreeMap<_, _> = catalog
            .sessions()
            .into_iter()
            .map(|session| (session.session_id.clone(), session))
            .collect();
        for entry in catalog.agents() {
            let Some(session) = sessions.get(&entry.session_id) else {
                continue;
            };
            if matches!(entry.backend, crate::AgentBackend::Acp { .. }) {
                continue;
            }
            let thread = crate::studio::records::thread_projection(session, &entry, |id| {
                catalog.get_agent(id).map(|agent| agent.thread_id)
            })?;
            if thread.archived || entry.explicitly_closed {
                continue;
            }
            let result = self
                .thread_factory
                .verify_execution_workspace(
                    &thread,
                    None,
                    crate::studio::thread_factory::ExecutionWorkspaceCheck::Audit,
                )
                .await;
            if let Err(error) = result {
                issues.push(StudioRecoveryRegistry::execution_workspace_issue(
                    &thread, &error,
                ));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn normalized_local_path(path: &Path) -> PathBuf {
    let path = dunce::simplified(path);
    PathBuf::from(path.to_string_lossy().replace('\\', "/"))
}

#[cfg(not(windows))]
fn normalized_local_path(path: &Path) -> PathBuf {
    dunce::simplified(path).to_path_buf()
}

/// Every managed leaf currently present below the user-level pool.
///
/// The pool is `<pool>/<thread-slot>/<repo-name>` for root sessions and
/// `<pool>/<thread-slot>/children/<child-slot>/<repo-name>` for child worktrees, so only those
/// exact shapes are inspected; unknown user directories are never enumerated as sessions.
async fn collect_pool_leaves(pool: &Path, found: &mut BTreeSet<PathBuf>) -> Result<()> {
    let Ok(mut slots) = tokio::fs::read_dir(pool).await else {
        return Ok(());
    };
    while let Some(slot) = slots.next_entry().await? {
        if !slot.file_type().await?.is_dir() {
            continue;
        }
        let mut children = tokio::fs::read_dir(slot.path()).await?;
        while let Some(entry) = children.next_entry().await? {
            if !entry.file_type().await?.is_dir() {
                continue;
            }
            if entry.file_name() == crate::agent::worktree::WORKTREE_CHILDREN_DIR {
                let mut child_slots = tokio::fs::read_dir(entry.path()).await?;
                while let Some(child) = child_slots.next_entry().await? {
                    if !child.file_type().await?.is_dir() {
                        continue;
                    }
                    let mut leaves = tokio::fs::read_dir(child.path()).await?;
                    while let Some(leaf) = leaves.next_entry().await? {
                        found.insert(normalized_local_path(&leaf.path()));
                    }
                }
            } else {
                found.insert(normalized_local_path(&entry.path()));
            }
        }
    }
    Ok(())
}

fn recovery_owner(
    owner_kind: crate::studio::worktree::worktree_lease::WorktreeLeaseOwnerKind,
) -> StudioRecoveryWorktreeOwner {
    use crate::studio::worktree::worktree_lease::WorktreeLeaseOwnerKind;
    match owner_kind {
        WorktreeLeaseOwnerKind::Session => StudioRecoveryWorktreeOwner::Session,
        WorktreeLeaseOwnerKind::Child => StudioRecoveryWorktreeOwner::Child,
    }
}

/// Preview facts of one durable lease; the single source for every worktree Recovery
/// entry so a published preview always matches the recorded lease.
struct WorktreeIssueFacts {
    observation: Result<crate::agent::worktree::WorktreeStatus>,
    owner: Result<WorktreeOwnerFacts>,
}

struct WorktreeOwnerFacts {
    exists: bool,
    retained: bool,
}

impl WorktreeIssueFacts {
    fn inspection(&self) -> StudioWorktreeInspection {
        match &self.observation {
            Ok(_) => StudioWorktreeInspection::Available,
            Err(error) => match error.downcast_ref::<WorktreeError>() {
                Some(WorktreeError::Missing) => StudioWorktreeInspection::Missing,
                Some(WorktreeError::IdentityMismatch(_)) => {
                    StudioWorktreeInspection::IdentityMismatch
                }
                _ => StudioWorktreeInspection::Unavailable,
            },
        }
    }
}

fn bounded_diagnostic(message: &str) -> String {
    message.chars().take(2048).collect()
}

fn worktree_error_diagnostic(error: &anyhow::Error) -> String {
    match error
        .chain()
        .find_map(|source| source.downcast_ref::<WorktreeError>())
    {
        Some(error) => error.safe_diagnostic(),
        None => super::shutdown::redacted_chain(error),
    }
}

/// Describes a lease by its actual ownership and state instead of assuming `preserved`.
fn worktree_state_message(lease: &WorktreeLease) -> String {
    if lease.state == WorktreeLeaseState::Cleaned {
        return "Worktree physical cleanup completed; durable completion acknowledgement is pending".into();
    }
    format!(
        "Managed {} worktree is {} and needs explicit review",
        lease.owner_kind.label(),
        lease.state.label()
    )
}

fn worktree_handle(lease: &WorktreeLease) -> WorktreeHandle {
    WorktreeHandle {
        path: PathBuf::from(&lease.path),
        base_commit: lease.base_commit.clone(),
    }
}
