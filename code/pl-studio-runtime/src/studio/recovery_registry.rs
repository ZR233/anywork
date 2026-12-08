//! Recovery issues and scan lifecycle share one owner and revision.
/// 恢复问题影响的最小 UI 范围。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StudioRecoveryIssueScope {
    Application,
    Project,
    Thread,
}

/// 恢复问题的稳定类别。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StudioRecoveryIssueCategory {
    ProcessLease,
    ToolCatalog,
    Repository,
    Storage,
}

/// Authoritative admission impact, independent of diagnostic category and display grouping.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StudioRecoveryImpact {
    Advisory,
    ExecutionBlocked,
    AccessBlocked,
}

/// UI 可执行的恢复动作。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StudioRecoveryIssueAction {
    None,
    Retry,
    CleanupWorktree,
}

/// Recovery 中 worktree 的归属来源；使会话自身 worktree 与 child worktree 可区分。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StudioRecoveryWorktreeOwner {
    Session,
    Child,
}

impl StudioRecoveryWorktreeOwner {
    /// Canonical 归属标签；也是显式清理入口接受的唯一字符串口径。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Child => "child",
        }
    }

    /// 解析归属标签；未知标签明确失败，不默认为 child 或 session。
    pub fn from_label(label: &str) -> Option<Self> {
        match label {
            "session" => Some(Self::Session),
            "child" => Some(Self::Child),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum StudioWorktreeInspection {
    Available,
    Missing,
    IdentityMismatch,
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioWorktreeRecoveryPreview {
    pub inspection: StudioWorktreeInspection,
    pub owner_kind: StudioRecoveryWorktreeOwner,
    pub owner_thread_id: String,
    pub lease_revision: u64,
    pub state: String,
    pub repository_root: String,
    pub path: String,
    pub branch: Option<String>,
    pub base_commit: String,
    pub head_commit: Option<String>,
    pub dirty: Option<bool>,
    /// Tracked modifications and untracked files, excluding Git-ignored content.
    pub changed_files: Option<Vec<String>>,
    /// Ignored local content is protected independently from pending Git changes.
    pub ignored_files: Option<Vec<String>>,
}

/// 单个项目或 Thread 的可隔离恢复问题。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StudioRecoveryIssue {
    pub id: String,
    pub scope: StudioRecoveryIssueScope,
    pub category: StudioRecoveryIssueCategory,
    pub impact: StudioRecoveryImpact,
    pub action: StudioRecoveryIssueAction,
    pub workspace_id: Option<String>,
    pub thread_id: Option<String>,
    pub message: String,
    pub worktree: Option<StudioWorktreeRecoveryPreview>,
}

use crate::studio::ids::unix_seconds;
use crate::studio::runtime::latest_observation::LatestObservation;
use crate::studio::worktree::worktree_lease::{WorktreeLease, WorktreeLeaseOwnerKind};
use crate::{ObservedResource, ObservedResourceCommand, StateError, StateOperation};
use pl_lifecycle::CancellationToken;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

#[derive(Debug)]
enum RemovedIssue {
    Issue(String),
    Worktree(Box<WorktreeLease>),
}

impl RemovedIssue {
    fn matches(&self, issue: &StudioRecoveryIssue) -> bool {
        match self {
            Self::Issue(id) => *id == issue.id,
            Self::Worktree(lease) => {
                issue.id == format!("worktree-lease-{}", lease.owner_thread_id)
                    && issue.thread_id.as_deref() == Some(&lease.owner_thread_id)
                    && issue.workspace_id.as_deref() == Some(&lease.workspace_id)
                    && issue.worktree.as_ref().is_some_and(|preview| {
                        preview.owner_thread_id == lease.owner_thread_id
                            && preview.owner_kind
                                == match lease.owner_kind {
                                    WorktreeLeaseOwnerKind::Session => {
                                        StudioRecoveryWorktreeOwner::Session
                                    }
                                    WorktreeLeaseOwnerKind::Child => {
                                        StudioRecoveryWorktreeOwner::Child
                                    }
                                }
                            && preview.lease_revision == lease.revision
                            && preview.path == lease.path
                            && preview.repository_root == lease.repository_root
                            && preview.base_commit == lease.base_commit
                            && preview.state == lease.state.label()
                    })
            }
        }
    }
}

#[derive(Debug, Clone)]
enum ScanState {
    Idle,
    Stopped,
    Checking,
    Failed(StateError),
}
#[derive(Debug)]
struct State {
    issues: Vec<StudioRecoveryIssue>,
    removed: Vec<RemovedIssue>,
    retired_threads: BTreeSet<String>,
    deleted_threads: BTreeSet<String>,
    scan: ScanState,
    revision: u64,
    updated_at: i64,
}
impl State {
    fn touch(&mut self) {
        self.revision = self.revision.saturating_add(3);
        self.updated_at = unix_seconds();
    }
    fn snapshot(&self) -> ObservedResource<Vec<StudioRecoveryIssue>> {
        let base = ObservedResource::ready(self.revision, self.updated_at, self.issues.clone());
        if matches!(self.scan, ScanState::Idle) {
            return base;
        }
        if matches!(self.scan, ScanState::Stopped) {
            return base
                .decide(ObservedResourceCommand::Stop {
                    expected_revision: self.revision,
                    stopped_at: self.updated_at,
                })
                .expect("Ready accepts Stop")
                .next_state;
        }
        // These local transitions are valid by construction. Reserve two revisions for
        // projecting checking/failure so every mutation remains newer than its predecessor.
        let checking = base
            .decide(ObservedResourceCommand::Begin {
                expected_revision: self.revision,
                operation: StateOperation::Check,
                operation_id: "startup-recovery".into(),
                started_at: self.updated_at,
            })
            .expect("Ready accepts Begin")
            .next_state;
        match &self.scan {
            ScanState::Failed(error) => {
                checking
                    .decide(ObservedResourceCommand::Fail {
                        expected_revision: checking.revision(),
                        failed_at: self.updated_at,
                        error: error.clone(),
                    })
                    .expect("Refreshing accepts Fail")
                    .next_state
            }
            ScanState::Idle | ScanState::Stopped | ScanState::Checking => checking,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StudioRecoveryRegistry {
    inner: Arc<Mutex<State>>,
    updates: Arc<tokio::sync::watch::Sender<u64>>,
}

enum ThreadAccess {
    Read,
    Execute,
}

impl StudioRecoveryRegistry {
    pub(crate) fn observe_recovery_state(
        &self,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<crate::StudioRecoveryStateSnapshot> {
        let signal = self.subscribe();
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| {
                std::future::ready(Ok(Some(crate::StudioRecoveryStateSnapshot {
                    state: owner.state(),
                })))
            },
            |value| value.state.revision(),
        )
    }

    pub(crate) fn ensure_thread_read_access(&self, thread: &crate::Thread) -> anyhow::Result<()> {
        self.ensure_member_read_access(&thread.id, &thread.workspace_id)
    }

    pub(in crate::studio) fn ensure_member_read_access(
        &self,
        thread_id: &str,
        workspace_id: &str,
    ) -> anyhow::Result<()> {
        self.ensure_thread_access(thread_id, workspace_id, ThreadAccess::Read)
    }

    pub(crate) fn ensure_thread_execution_access(
        &self,
        thread: &crate::Thread,
    ) -> anyhow::Result<()> {
        self.ensure_thread_access(&thread.id, &thread.workspace_id, ThreadAccess::Execute)
    }

    fn ensure_thread_access(
        &self,
        thread_id: &str,
        workspace_id: &str,
        access: ThreadAccess,
    ) -> anyhow::Result<()> {
        use crate::{StudioRecoveryImpact as Impact, StudioRecoveryIssueScope as Scope};
        let issues = self
            .snapshot()
            .into_iter()
            .filter(|issue| {
                let applies = match issue.scope {
                    Scope::Application => true,
                    Scope::Project => false,
                    Scope::Thread => {
                        issue.thread_id.as_deref() == Some(thread_id)
                            && (issue.workspace_id.is_none()
                                || workspace_id.is_empty()
                                || issue.workspace_id.as_deref() == Some(workspace_id))
                    }
                };
                applies
                    && match issue.impact {
                        Impact::Advisory => false,
                        Impact::ExecutionBlocked => matches!(access, ThreadAccess::Execute),
                        Impact::AccessBlocked => true,
                    }
            })
            .collect::<Vec<_>>();
        if issues.is_empty() {
            return Ok(());
        }
        Err(crate::StudioError::new(
            crate::StudioErrorCode::Unavailable,
            match access {
                ThreadAccess::Execute => "Thread execution is blocked by recovery",
                ThreadAccess::Read => "Thread access is blocked by recovery",
            },
            true,
        )
        .with_details(serde_json::to_value(issues)?)
        .into())
    }

    pub(crate) fn ensure_project_execution_access(&self, workspace_id: &str) -> anyhow::Result<()> {
        use crate::{StudioRecoveryImpact as Impact, StudioRecoveryIssueScope as Scope};
        let issues = self
            .snapshot()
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
        Err(crate::StudioError::new(
            crate::StudioErrorCode::Unavailable,
            "Project execution preparation is blocked by recovery",
            true,
        )
        .with_details(serde_json::json!({"workspaceId": workspace_id, "issues": issues}))
        .into())
    }

    pub(crate) fn apply_execution_workspace_check(
        &self,
        thread: &crate::Thread,
        error: Option<&anyhow::Error>,
    ) {
        let id = format!("execution-workspace:{}", thread.id);
        let issue = error.map(|error| Self::execution_workspace_issue(thread, error));
        self.update_if_current(&id, issue, || true);
    }

    pub(crate) fn execution_workspace_issue(
        thread: &crate::Thread,
        error: &anyhow::Error,
    ) -> StudioRecoveryIssue {
        StudioRecoveryIssue {
            id: format!("execution-workspace:{}", thread.id),
            scope: crate::StudioRecoveryIssueScope::Thread,
            category: crate::StudioRecoveryIssueCategory::Repository,
            impact: crate::StudioRecoveryImpact::ExecutionBlocked,
            action: crate::StudioRecoveryIssueAction::Retry,
            workspace_id: Some(thread.workspace_id.clone()),
            thread_id: Some(thread.id.clone()),
            message: format!("Thread execution workspace is unavailable: {error:#}"),
            worktree: None,
        }
    }

    pub fn new() -> Self {
        Self {
            updates: Arc::new(tokio::sync::watch::Sender::new(0)),
            inner: Arc::new(Mutex::new(State {
                issues: Vec::new(),
                removed: Vec::new(),
                retired_threads: BTreeSet::new(),
                deleted_threads: BTreeSet::new(),
                scan: ScanState::Idle,
                revision: 0,
                updated_at: unix_seconds(),
            })),
        }
    }
    pub fn snapshot(&self) -> Vec<StudioRecoveryIssue> {
        self.inner
            .lock()
            .expect("recovery lock poisoned")
            .issues
            .clone()
    }
    pub(crate) fn state(&self) -> ObservedResource<Vec<StudioRecoveryIssue>> {
        self.inner
            .lock()
            .expect("recovery lock poisoned")
            .snapshot()
    }
    pub(in crate::studio) fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.updates.subscribe()
    }

    fn changed(&self, state: &mut State) {
        state.touch();
        self.updates.send_replace(state.revision);
    }

    pub(crate) fn begin(&self) {
        let mut inner = self.inner.lock().expect("recovery lock poisoned");
        inner.removed.clear();
        inner.retired_threads.clear();
        inner.scan = ScanState::Checking;
        self.changed(&mut inner);
    }
    pub(crate) fn stop(&self) {
        let mut inner = self.inner.lock().expect("recovery lock poisoned");
        inner.scan = ScanState::Stopped;
        self.changed(&mut inner);
    }
    pub(crate) fn fail(&self, error: StateError) {
        let mut inner = self.inner.lock().expect("recovery lock poisoned");
        inner.scan = ScanState::Failed(error);
        self.changed(&mut inner);
    }
    pub fn replace(&self, issues: Vec<StudioRecoveryIssue>) {
        let mut inner = self.inner.lock().expect("recovery lock poisoned");
        // Keep observer-owned issues; merge only the audit's categories and never resurrect
        // a result removed by a user or retired owner while this scan was in flight.
        inner.issues.retain(|issue| {
            issue.id.starts_with("tool-refresh:") || issue.id.starts_with("tool-cleanup:")
        });
        for issue in issues {
            if !inner.removed.iter().any(|removed| removed.matches(&issue))
                && !issue.thread_id.as_ref().is_some_and(|id| {
                    inner.deleted_threads.contains(id)
                        || (inner.retired_threads.contains(id) && !is_worktree_issue(&issue))
                })
            {
                inner.issues.push(issue);
            }
        }
        inner.scan = ScanState::Idle;
        self.changed(&mut inner);
    }
    pub(in crate::studio) fn update_if_current(
        &self,
        issue_id: &str,
        issue: Option<StudioRecoveryIssue>,
        is_current: impl FnOnce() -> bool,
    ) {
        let mut inner = self.inner.lock().expect("recovery lock poisoned");
        if !is_current()
            || issue
                .as_ref()
                .and_then(|issue| issue.thread_id.as_ref())
                .is_some_and(|id| inner.deleted_threads.contains(id))
        {
            return;
        }
        if inner.issues.iter().find(|current| current.id == issue_id) == issue.as_ref() {
            return;
        }
        inner.issues.retain(|current| current.id != issue_id);
        if let Some(issue) = issue {
            inner.issues.push(issue);
        }
        self.changed(&mut inner);
    }

    /// Retire only the binding versions covered by successful durable confirmation.
    /// The scan tombstones also cover Active -> Active, where revision filtering alone
    /// cannot prevent an older physical observation from reappearing.
    pub(in crate::studio) fn confirm_worktree(
        &self,
        verified: &WorktreeLease,
        confirmed: &WorktreeLease,
        is_current: impl FnOnce() -> bool,
    ) {
        let mut inner = self.inner.lock().expect("recovery lock poisoned");
        if !is_current() {
            return;
        }
        let before = inner.issues.len();
        for lease in [verified, confirmed] {
            let removed = RemovedIssue::Worktree(Box::new(lease.clone()));
            inner.issues.retain(|issue| !removed.matches(issue));
            if matches!(inner.scan, ScanState::Checking)
                && !inner.removed.iter().any(|previous| {
                    matches!(previous, RemovedIssue::Worktree(previous) if previous.as_ref() == lease)
                })
            {
                inner.removed.push(removed);
            }
        }
        if before != inner.issues.len() {
            self.changed(&mut inner);
        }
    }
    pub(crate) fn retire_thread(&self, thread_id: &str) {
        let mut inner = self.inner.lock().expect("recovery lock poisoned");
        inner.retired_threads.insert(thread_id.into());
        let before = inner.issues.len();
        inner.issues.retain(|issue| {
            issue.thread_id.as_deref() != Some(thread_id) || is_worktree_issue(issue)
        });
        if before != inner.issues.len() {
            self.changed(&mut inner);
        }
    }

    pub(in crate::studio) fn remove_issue(&self, issue_id: &str) {
        let mut inner = self.inner.lock().expect("recovery lock poisoned");
        inner.removed.push(RemovedIssue::Issue(issue_id.into()));
        let before = inner.issues.len();
        inner.issues.retain(|current| current.id != issue_id);
        if before != inner.issues.len() {
            self.changed(&mut inner);
        }
    }

    pub(crate) fn delete_thread(&self, thread_id: &str) {
        let mut inner = self.inner.lock().expect("recovery lock poisoned");
        inner.retired_threads.insert(thread_id.to_owned());
        inner.deleted_threads.insert(thread_id.to_owned());
        let before = inner.issues.len();
        inner
            .issues
            .retain(|issue| issue.thread_id.as_deref() != Some(thread_id));
        inner.removed.retain(|removed| {
            !matches!(removed,
            RemovedIssue::Worktree(lease) if lease.owner_thread_id == thread_id)
        });
        if before != inner.issues.len() {
            self.changed(&mut inner);
        }
    }
}

fn is_worktree_issue(issue: &StudioRecoveryIssue) -> bool {
    issue.id.starts_with("worktree-lease-")
}
impl Default for StudioRecoveryRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod binding_confirmation_tests {
    use super::*;
    use crate::studio::worktree::worktree_lease::{WorktreeLeaseOwnerKind, WorktreeLeaseState};
    use crate::{
        StudioRecoveryImpact, StudioRecoveryIssueAction, StudioRecoveryIssueCategory,
        StudioRecoveryIssueScope, StudioRecoveryWorktreeOwner, StudioWorktreeInspection,
        StudioWorktreeRecoveryPreview,
    };

    fn lease(id: &str) -> WorktreeLease {
        WorktreeLease {
            revision: 4,
            state: WorktreeLeaseState::Active,
            owner_kind: WorktreeLeaseOwnerKind::Child,
            owner_thread_id: id.into(),
            root_thread_id: "root".into(),
            workspace_id: "project".into(),
            ssh_alias: None,
            repository_root: "/repo".into(),
            path: format!("/repo/{id}"),
            base_commit: "a".repeat(40),
        }
    }

    fn issue(lease: &WorktreeLease) -> StudioRecoveryIssue {
        StudioRecoveryIssue {
            id: format!("worktree-lease-{}", lease.owner_thread_id),
            scope: StudioRecoveryIssueScope::Thread,
            category: StudioRecoveryIssueCategory::Repository,
            impact: StudioRecoveryImpact::Advisory,
            action: StudioRecoveryIssueAction::Retry,
            workspace_id: Some(lease.workspace_id.clone()),
            thread_id: Some(lease.owner_thread_id.clone()),
            message: "old physical observation".into(),
            worktree: Some(StudioWorktreeRecoveryPreview {
                inspection: StudioWorktreeInspection::Missing,
                owner_kind: StudioRecoveryWorktreeOwner::Child,
                owner_thread_id: lease.owner_thread_id.clone(),
                lease_revision: lease.revision,
                state: lease.state.label().into(),
                repository_root: lease.repository_root.clone(),
                path: lease.path.clone(),
                branch: None,
                base_commit: lease.base_commit.clone(),
                head_commit: None,
                dirty: None,
                changed_files: None,
                ignored_files: None,
            }),
        }
    }

    #[test]
    fn confirmation_retires_only_verified_versions_and_blocks_same_revision_scan_revival() {
        let registry = StudioRecoveryRegistry::new();
        let active = lease("child");
        let old = issue(&active);
        let sibling = issue(&lease("sibling"));
        let mut other_repository_problem = old.clone();
        other_repository_problem.id = "execution-workspace:child".into();
        other_repository_problem.worktree = None;
        registry.replace(vec![
            old.clone(),
            sibling.clone(),
            other_repository_problem.clone(),
        ]);
        registry.begin();
        registry.confirm_worktree(&active, &active, || false);
        assert_eq!(registry.snapshot().len(), 3);
        registry.confirm_worktree(&active, &active, || true);
        assert_eq!(registry.snapshot().len(), 2);
        // Physical inspection began before successful Active -> Active confirmation.
        registry.replace(vec![old, sibling.clone(), other_repository_problem.clone()]);
        assert_eq!(registry.snapshot().len(), 2);
        assert!(
            registry
                .snapshot()
                .iter()
                .any(|issue| issue.id == sibling.id)
        );
        assert!(
            registry
                .snapshot()
                .iter()
                .any(|issue| issue.id == other_repository_problem.id)
        );

        registry.begin();
        let mut preserved = active.clone();
        preserved.state = WorktreeLeaseState::Preserved;
        let mut confirmed = preserved.clone();
        confirmed.transition(WorktreeLeaseState::Active);
        registry.confirm_worktree(&preserved, &confirmed, || true);
        let mut newer = confirmed.clone();
        newer.transition(WorktreeLeaseState::Preserved);
        let mut different_binding = confirmed.clone();
        different_binding.path = "/replacement".into();
        registry.replace(vec![
            issue(&preserved),
            issue(&confirmed),
            issue(&newer),
            issue(&different_binding),
        ]);
        assert_eq!(registry.snapshot().len(), 2);
        assert!(
            registry
                .snapshot()
                .iter()
                .any(|issue| { issue.worktree.as_ref().unwrap().lease_revision == newer.revision })
        );
        assert!(
            registry
                .snapshot()
                .iter()
                .any(|issue| { issue.worktree.as_ref().unwrap().path == "/replacement" })
        );
        // A genuinely later scan is allowed to publish new physical failures.
        registry.begin();
        registry.replace(vec![issue(&confirmed)]);
        assert_eq!(registry.snapshot().len(), 1);
    }
}

#[cfg(test)]
mod observation_tests {
    use super::*;
    use crate::{
        StudioRecoveryImpact, StudioRecoveryIssueAction, StudioRecoveryIssueCategory,
        StudioRecoveryIssueScope,
    };

    fn issue(id: &str) -> StudioRecoveryIssue {
        StudioRecoveryIssue {
            id: id.into(),
            scope: StudioRecoveryIssueScope::Application,
            category: StudioRecoveryIssueCategory::Storage,
            impact: StudioRecoveryImpact::Advisory,
            action: StudioRecoveryIssueAction::None,
            workspace_id: None,
            thread_id: None,
            message: "storage needs recovery".into(),
            worktree: None,
        }
    }

    fn open(
        registry: &StudioRecoveryRegistry,
    ) -> LatestObservation<crate::StudioRecoveryStateSnapshot> {
        registry.observe_recovery_state(
            "runtime-epoch",
            CancellationToken::new(),
            CancellationToken::new(),
        )
    }

    #[tokio::test]
    async fn empty_baseline_then_problem_then_clear_are_delivered_with_matching_stamps() {
        let registry = StudioRecoveryRegistry::new();
        let observation = open(&registry);

        let baseline = observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");
        assert!(
            baseline
                .value
                .state
                .value()
                .expect("baseline value")
                .is_empty()
        );
        assert_eq!(baseline.stamp.owner_epoch, "runtime-epoch");
        assert_eq!(baseline.stamp.revision, baseline.value.state.revision());

        registry.replace(vec![issue("storage")]);
        let problem = observation
            .next()
            .await
            .expect("owner read")
            .expect("problem frame");
        assert!(problem.stamp.revision > baseline.stamp.revision);
        assert_eq!(problem.value.state.value().expect("value").len(), 1);
        assert_eq!(problem.stamp.revision, problem.value.state.revision());

        registry.replace(Vec::new());
        let cleared = observation
            .next()
            .await
            .expect("owner read")
            .expect("cleared frame");
        assert!(cleared.stamp.revision > problem.stamp.revision);
        assert!(cleared.value.state.value().expect("value").is_empty());
        assert_eq!(cleared.stamp.revision, cleared.value.state.revision());
    }

    #[tokio::test]
    async fn stopped_is_a_value_and_not_a_transport_close() {
        let registry = StudioRecoveryRegistry::new();
        let observation = open(&registry);
        let _ = observation
            .next()
            .await
            .expect("owner read")
            .expect("baseline frame");

        registry.stop();
        let stopped = observation
            .next()
            .await
            .expect("owner read")
            .expect("stopped frame");
        assert!(matches!(stopped.value.state, ObservedResource::Stopped(_)));
        assert_eq!(stopped.stamp.revision, stopped.value.state.revision());

        // 领域终态之后观察仍可继续交付新状态，而不是结束。
        registry.replace(vec![issue("storage")]);
        let after = observation
            .next()
            .await
            .expect("owner read")
            .expect("frame after stopped");
        assert!(after.stamp.revision > stopped.stamp.revision);
    }
}
