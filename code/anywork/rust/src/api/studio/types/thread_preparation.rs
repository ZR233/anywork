use serde::{Deserialize, Serialize};

use super::{
    BridgeDelegationMode, BridgeDelegationPreference, BridgeError, BridgeStudioPromptInput,
    StartNewThreadResponse,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeStartNewThreadRequest {
    pub workspace_id: String,
    pub input: BridgeStudioPromptInput,
    pub mode: String,
    pub account_id: String,
    pub model_id: String,
    pub effort: Option<String>,
    pub service_tier: Option<String>,
    pub workspace_mode: Option<String>,
    /// `worktree` 会话的起始分支或引用；`None` 使用仓库当前 `HEAD`。
    pub worktree_base_ref: Option<String>,
    pub delegation_mode: BridgeDelegationMode,
    pub delegation_preference: BridgeDelegationPreference,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum BridgeThreadPreparationStage {
    CheckingProject,
    PreparingWorkspace,
    ResolvingRepository,
    CreatingWorktree,
    InitializingSession,
    SubmittingPrompt,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct BridgeThreadPreparationProgress {
    pub workspace_id: String,
    pub input_id: String,
    pub stage: BridgeThreadPreparationStage,
    pub workspace_path: Option<String>,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub enum BridgeNewThreadStartEvent {
    Progress(BridgeThreadPreparationProgress),
    Succeeded(Box<StartNewThreadResponse>),
    Failed(BridgeError),
}

impl From<pl_studio_runtime::ThreadPreparationProgress> for BridgeThreadPreparationProgress {
    fn from(progress: pl_studio_runtime::ThreadPreparationProgress) -> Self {
        use pl_studio_runtime::ThreadPreparationStage;
        Self {
            workspace_id: progress.workspace_id,
            input_id: progress.input_id,
            stage: match progress.stage {
                ThreadPreparationStage::CheckingProject => {
                    BridgeThreadPreparationStage::CheckingProject
                }
                ThreadPreparationStage::PreparingWorkspace => {
                    BridgeThreadPreparationStage::PreparingWorkspace
                }
                ThreadPreparationStage::ResolvingRepository => {
                    BridgeThreadPreparationStage::ResolvingRepository
                }
                ThreadPreparationStage::CreatingWorktree => {
                    BridgeThreadPreparationStage::CreatingWorktree
                }
                ThreadPreparationStage::InitializingSession => {
                    BridgeThreadPreparationStage::InitializingSession
                }
                ThreadPreparationStage::SubmittingPrompt => {
                    BridgeThreadPreparationStage::SubmittingPrompt
                }
            },
            workspace_path: progress.workspace_path,
            branch: progress.branch,
        }
    }
}
