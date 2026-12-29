#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::module_name_repetitions
)]

pub mod cost_amount;
pub mod history;
pub mod identity;
pub mod mode_types;
pub mod persistence_types;
pub mod plan_types;
pub mod recovery_types;
pub mod run_capture;
pub mod runtime_state_types;
pub mod session_detail_types;
pub mod session_draft_types;
pub mod skills_types;
pub mod thread_mode_id;
pub mod time;
pub mod updater_types;
pub mod work_group;
pub mod workflow_types;
pub mod workspace_types;
pub mod worktree_types;

pub mod prelude {
    pub use super::{
        activity::*, agent::*, agent_info::*, agent_profile::*, budget::*, context_section::*,
        conversation::*, current::*, delegation::*, event::*, interaction::*, lsp_server_state::*,
        mcp::*, observed_state::*, runtime::*, session::*, shutdown_progress::*,
        shutdown_report::*, studio::*, thread::*, thread_item::*, turn::*, turn_failure::*,
        usage_diagnostics::*,
    };

    pub use super::cost_amount::LegacyCostAmount;
    pub use super::history::*;
    pub use super::session_detail_types::{SessionDetailKind, SessionDetailWindow};
    pub use super::session_draft_types::{DraftStartRequest, SessionReference};
}

mod activity;
mod agent;
mod agent_info;
mod agent_profile;
mod budget;
mod context_section;
mod conversation;
mod current;
mod delegation;
mod event;
mod interaction;
mod lsp_server_state;
mod mcp;
mod observed_state;
mod runtime;
mod session;
mod shutdown_progress;
mod shutdown_report;
mod studio;
mod thread;
mod thread_item;
mod turn;
mod turn_failure;
mod usage_diagnostics;

pub use cost_amount::{LegacyCostAmount, legacy_finite_number};
pub use identity::{GenerationSequence, new_id};
pub use persistence_types::{
    BlockedPersistence, DegradedPersistence, FlushingPersistence, PersistenceState,
    PersistenceStateSnapshot, ReadyPersistence, RecoveringPersistence,
};
pub use pl_model::completion::MessagePresentation;
pub use pl_model::config::{
    AccountAuthenticationMethod, BillingKind, ModelCapabilitiesDto, ModelDescriptor,
    ModelInputCapabilityDto, ModelSelectionGuideDto,
};
pub use pl_model::model::{AgentTaskCategory, BillingPolicy, UsageReport};
pub use pl_model::runtime::PromptPrefixChangedReason;
pub use pl_model_auth::chatgpt::ChatGptAccountInfo;
pub use pl_protocol::{
    AgentBackendKind, AgentId, AgentThreadIdentity, AgentWorkspaceMode, DelegationMode,
    DelegationPreference, DelegationSettings, LabeledEnum, NewThreadModelRoute,
    ProviderFailureKind, PureError, Result, RetryDisposition, StateError, UnknownLabelError,
};
pub use pl_studio_statistics::CostSummary;
pub use pl_tool::mcp::McpHealthSnapshot;
pub use pl_tool::request_user_input::UserQuestion;
pub use pl_tool::skill::{ActiveSkill, SkillActivation};
pub use pl_tool::todo::TodoListSnapshot;
pub use prelude::*;
pub use recovery_types::{
    StudioRecoveryImpact, StudioRecoveryIssue, StudioRecoveryIssueAction,
    StudioRecoveryIssueCategory, StudioRecoveryIssueScope, StudioRecoveryWorktreeOwner,
    StudioWorktreeInspection, StudioWorktreeRecoveryPreview,
};
pub use runtime_state_types::{
    FailedStudioRuntime, InitializingStudioRuntime, ReadyStudioRuntime, ShuttingDownStudioRuntime,
    StoppedStudioRuntime, StudioActiveTurn, StudioRuntimeLifecycleState, StudioRuntimeSnapshot,
    StudioRuntimeStateKind, StudioStartupRecovery, UninitializedStudioRuntime,
};
pub use session_draft_types::{
    DraftAcpSelection, DraftAttachment, DraftBackend, SessionDraft, SessionDraftContent,
    SessionReference,
};
pub use skills_types::{SkillSearchResult, SkillsStateData, SkillsStateSnapshot};
pub use thread_mode_id::ThreadModeId;
pub use updater_types::{
    AvailableUpdateState, CheckFailedUpdateState, CheckingUpdateState, DisabledUpdateState,
    DownloadingUpdateState, IdleUpdateState, InstallFailedUpdateState,
    InstallerLaunchedUpdateState, ReadyUpdateState, StudioReadyUpdate, StudioUpdateActivity,
    StudioUpdateStateKind, StudioUpdateStateSnapshot, UpToDateUpdateState, VerifyingUpdateState,
};
pub use workspace_types::WorkspaceRecord;
pub use worktree_types::{BranchInfoDto, RepositoryBranchListingDto, ThreadWorktreeStatusDto};

pub mod mode {
    pub use crate::mode_types::*;
    pub use crate::thread_mode_id::*;
}

pub mod plan_tool {
    pub use crate::plan_types::*;
}

pub mod workflow_tool {
    pub use crate::workflow_types::*;
}
