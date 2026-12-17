//! 持久化的 worktree lease 事实：版本化对象身份、归属与执行侧规范路径。
//!
//! 物理生命周期（受管 leaf 分配、Git 注册与清理）仍归 runtime 的 worktree owner；本模块只拥有
//! 已保存事实及其 codec。解码只做执行侧路径的词法规范化，物理身份校验由调用方在同一
//! 启动事务内注入（见 [`crate::studio_store::StudioStorage::load_worktree_leases`]）。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::studio_objects::PersistedStudioObject;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeLeaseState {
    Prepared,
    Active,
    Preserved,
    CleanupRequested,
    Cleaned,
}

impl WorktreeLeaseState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Prepared => "prepared",
            Self::Active => "active",
            Self::Preserved => "preserved",
            Self::CleanupRequested => "cleanupRequested",
            Self::Cleaned => "cleaned",
        }
    }
}

/// worktree lease 的归属类型：根会话自身工作区，或子智能体工作区。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeLeaseOwnerKind {
    Session,
    Child,
}

impl WorktreeLeaseOwnerKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Child => "child",
        }
    }
}

/// Progress of the one-time move out of the retired in-repository worktree pool.
///
/// The value is persisted so an interrupted move keeps its responsibility: `None` needs no
/// move, the two pending values name the original location, and `MigrationFailed` keeps the
/// original checkout in place for a retry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeMigrationState {
    #[default]
    None,
    PendingLocalMove,
    PendingRemoteMove,
    MigrationFailed,
}

impl WorktreeMigrationState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::PendingLocalMove => "pendingLocalMove",
            Self::PendingRemoteMove => "pendingRemoteMove",
            Self::MigrationFailed => "migrationFailed",
        }
    }
}

/// Whether `path` lies inside the retired in-repository pool `<repository_root>/.anywork/worktrees/`.
///
/// Comparison follows host path component semantics so `/`, `\` and Windows verbatim prefixes
/// cannot make one frozen workspace look like two; letter case is never folded and the stored
/// spelling is never rewritten.
pub fn is_legacy_repository_pool_path(repository_root: &str, path: &str) -> bool {
    let root = dunce::simplified(Path::new(repository_root));
    let candidate = dunce::simplified(Path::new(path));
    let Ok(relative) = candidate.strip_prefix(root) else {
        return false;
    };
    let mut depth = 0;
    for component in relative.components() {
        let accepted = match component {
            std::path::Component::Normal(name) if depth == 0 => name == ".anywork",
            std::path::Component::Normal(name) if depth == 1 => name == "worktrees",
            std::path::Component::Normal(_) => true,
            _ => false,
        };
        if !accepted {
            return false;
        }
        depth += 1;
    }
    depth >= 3
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeLease {
    pub revision: u64,
    pub state: WorktreeLeaseState,
    pub owner_kind: WorktreeLeaseOwnerKind,
    /// 归属 Thread id：`session` 为根会话自身，`child` 为子智能体 Thread。
    pub owner_thread_id: String,
    pub root_thread_id: String,
    pub workspace_id: String,
    pub ssh_alias: Option<String>,
    pub repository_root: String,
    pub path: String,
    pub base_commit: String,
    pub git_phase: LeaseGitPhase,
    /// 创建时选择的起始分支或引用；未记录时为 `None`。
    #[serde(default)]
    pub base_ref: Option<String>,
    /// 归档快照或最近记录到的 `HEAD` 提交。
    #[serde(default)]
    pub head_commit: Option<String>,
    /// 归档前或当前已知的具名分支；detached 时为 `None`。
    #[serde(default)]
    pub branch_name: Option<String>,
    /// 归档恢复快照引用，例如 `refs/anywork/snapshots/<safe-id>`。
    #[serde(default)]
    pub snapshot_ref: Option<String>,
    #[serde(default)]
    pub snapshot_commit: Option<String>,
    /// 旧仓库内工作树池的一次性位置迁移状态。
    #[serde(default)]
    pub migration_state: WorktreeMigrationState,
    /// 仍处于待迁移或迁移失败状态时记录的原旧路径。
    #[serde(default)]
    pub legacy_path: Option<String>,
}

/// A preserved legacy checkout has no proof that creation or removal completed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LeaseGitPhase {
    CreateRequested,
    Bound,
    RemovalRequested { site: Option<String> },
    Removed,
    LegacyUnknown,
}

impl WorktreeLease {
    /// Whether this lease points into the retired in-repository worktree pool.
    pub fn is_legacy_pool_path(&self) -> bool {
        is_legacy_repository_pool_path(&self.repository_root, &self.path)
    }

    /// Moves the lease to `state` and bumps its revision.
    pub fn transition(&mut self, state: WorktreeLeaseState) {
        self.revision = self.revision.saturating_add(1);
        self.git_phase = match state {
            WorktreeLeaseState::Prepared => LeaseGitPhase::CreateRequested,
            WorktreeLeaseState::Active => LeaseGitPhase::Bound,
            WorktreeLeaseState::CleanupRequested => LeaseGitPhase::RemovalRequested { site: None },
            WorktreeLeaseState::Cleaned => LeaseGitPhase::Removed,
            WorktreeLeaseState::Preserved => self.git_phase.clone(),
        };
        self.state = state;
    }
}

impl PersistedStudioObject for WorktreeLease {
    type PersistenceDto = Self;

    const OWNER_KIND: &'static str = "agent";
    const OBJECT_KIND: &'static str = "worktreeLease";
    const SCHEMA_VERSION: i64 = 7;

    fn revision(&self) -> u64 {
        self.revision
    }

    fn to_persistence_dto(&self) -> Self::PersistenceDto {
        self.clone()
    }

    fn from_persistence_dto(mut dto: Self::PersistenceDto) -> Result<Self> {
        if dto.ssh_alias.is_some() {
            // 远端 lease 的已保存路径按共享 POSIX 契约规范化；本地拼写保持原样。
            dto.repository_root =
                pl_tool::remote::normalize_remote_absolute_path(&dto.repository_root)?;
            dto.path = pl_tool::remote::normalize_remote_absolute_path(&dto.path)?;
        }
        Ok(dto)
    }

    fn validate_owner(&self, owner_id: &str) -> Result<()> {
        anyhow::ensure!(
            owner_id == self.owner_thread_id,
            "worktree lease owner identity mismatch"
        );
        Ok(())
    }
}
