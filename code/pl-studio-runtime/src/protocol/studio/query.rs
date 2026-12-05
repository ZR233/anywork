//! Studio 查询参数与健康探测响应。

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub status: String,
}

/// Project-scoped directory query; filtering precedes keyset pagination.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadDirectoryQuery {
    pub workspace_id: Option<String>,
    pub search: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub filter: ThreadDirectoryFilter,
    /// Optional fixed membership, used by the bounded pinned group.
    #[serde(default)]
    pub thread_ids: Option<Vec<String>>,
    /// Membership excluded from the independent ordinary window.
    #[serde(default)]
    pub excluded_thread_ids: Vec<String>,
    /// Discover matching workspace groups using the same search/filter rules.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub group_by_workspace: bool,
}

/// Immutable keyset demand. A boundary is a saved sort key, not a moving row ID.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadDirectoryWindow {
    pub before: Option<String>,
    pub limit: u32,
}

impl ThreadDirectoryWindow {
    pub const MAX_LIMIT: u32 = 100;
    pub const MAX_FRAME_BYTES: usize = 256 * 1024;

    pub fn validate(&self) -> Result<(), super::StudioError> {
        if self.limit == 0 || self.limit > Self::MAX_LIMIT {
            return Err(super::StudioError::invalid_argument(
                "Directory window limit must be between 1 and 100",
            ));
        }
        Ok(())
    }
}

/// One complete current result for precisely this query and window.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadDirectoryFrame {
    pub query: ThreadDirectoryQuery,
    pub window: ThreadDirectoryWindow,
    pub stamp: super::ResourceStamp,
    pub thread_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspace_ids: Vec<String>,
    pub next_cursor: Option<String>,
}

/// Metadata observation independent of all list memberships.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadMetadataFrame {
    pub thread_id: String,
    pub stamp: super::ResourceStamp,
    pub row: Option<crate::SessionDirectoryRow>,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ThreadDirectoryFilter {
    #[default]
    All,
    Running,
    Attention,
}

impl ThreadDirectoryQuery {
    pub const MAX_ID_FILTER_ITEMS: usize = 64;

    pub fn normalized(mut self) -> Result<Self, super::StudioError> {
        if self.group_by_workspace
            && (self.workspace_id.is_some()
                || self.thread_ids.is_some()
                || !self.excluded_thread_ids.is_empty())
        {
            return Err(super::StudioError::invalid_argument(
                "Workspace group queries cannot be scoped to individual threads or workspaces",
            ));
        }
        fn normalize(ids: &mut Vec<String>) -> Result<(), super::StudioError> {
            if ids.len() > ThreadDirectoryQuery::MAX_ID_FILTER_ITEMS
                || ids.iter().any(|id| id.trim().is_empty())
            {
                return Err(super::StudioError::invalid_argument(
                    "Directory ID filters require at most 64 nonempty identities",
                ));
            }
            ids.sort();
            ids.dedup();
            Ok(())
        }
        if let Some(ids) = self.thread_ids.as_mut() {
            normalize(ids)?;
        }
        normalize(&mut self.excluded_thread_ids)?;
        Ok(self)
    }

    pub fn matches(&self, row: &crate::SessionDirectoryRow, project_matches: bool) -> bool {
        use crate::ThreadStatus;
        row.is_root_row()
            && row.archived == self.archived
            && self
                .thread_ids
                .as_ref()
                .is_none_or(|ids| ids.contains(&row.thread_id))
            && !self.excluded_thread_ids.contains(&row.thread_id)
            && self
                .workspace_id
                .as_ref()
                .is_none_or(|id| id.as_str() == row.workspace_id)
            && (project_matches
                || self.search.as_ref().is_none_or(|text| {
                    row.title
                        .to_lowercase()
                        .contains(&text.trim().to_lowercase())
                }))
            && match self.filter {
                ThreadDirectoryFilter::All => true,
                ThreadDirectoryFilter::Running => matches!(
                    row.projected_status(),
                    Some(ThreadStatus::Queued | ThreadStatus::Running | ThreadStatus::Cancelling)
                ),
                ThreadDirectoryFilter::Attention => matches!(
                    row.projected_status(),
                    Some(
                        ThreadStatus::WaitingInteraction
                            | ThreadStatus::Faulted
                            | ThreadStatus::CloseFailed
                    )
                ),
            }
    }
}

impl crate::SessionDirectoryRow {
    /// ACP reports activity only while a resident instance is active. Absence
    /// is unknown (idle or not resident), so do not infer an idle status here.
    pub(crate) fn projected_status(&self) -> Option<crate::ThreadStatus> {
        use crate::{AcpDirectoryActivity, AgentBackend, ThreadStatus};
        match &self.backend {
            AgentBackend::Native { status, .. } => Some(*status),
            AgentBackend::Acp { .. } => self.acp_activity.map(|activity| match activity {
                AcpDirectoryActivity::Running => ThreadStatus::Running,
                AcpDirectoryActivity::WaitingInteraction => ThreadStatus::WaitingInteraction,
                AcpDirectoryActivity::Cancelling => ThreadStatus::Cancelling,
            }),
        }
    }
}
