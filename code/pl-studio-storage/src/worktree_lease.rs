//! 持久化的 worktree lease 事实：版本化对象身份、归属与执行侧规范路径。
//!
//! 物理生命周期（受管 leaf 分配、Git 注册与清理）仍归 runtime 的 worktree owner；本模块只拥有
//! 已保存事实及其 codec。解码只做执行侧路径的词法规范化，物理身份校验由调用方在同一
//! 启动事务内注入（见 [`crate::studio_store::StudioStorage::load_worktree_leases`]）。

use anyhow::Result;
use serde::{Deserialize, Serialize};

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
    const SCHEMA_VERSION: i64 = 6;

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
