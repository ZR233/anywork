use std::sync::Arc;

use pl_tool::skill::{FrozenSkillCatalog, SkillSummary};
use serde::{Deserialize, Serialize};

use crate::ObservedResource;

/// 某 Project 已发布且可被未来 Turn 冻结的 catalog。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsStateSnapshot {
    pub workspace_id: String,
    pub state: ObservedResource<SkillsStateData>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsStateData {
    pub config_fingerprint: String,
    pub catalog_revision: u64,
    pub catalog: Arc<FrozenSkillCatalog>,
}

/// Cached Studio Skill search result over one published catalog revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillSearchResult {
    pub workspace_id: String,
    pub catalog_revision: u64,
    pub matches: Vec<SkillSummary>,
    pub truncated: bool,
}

impl SkillsStateSnapshot {
    pub fn catalog_for_turn(&self) -> Option<Arc<FrozenSkillCatalog>> {
        self.state.value().map(|data| data.catalog.clone())
    }
}
