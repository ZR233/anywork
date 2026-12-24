pub(crate) mod agent_close;
pub(crate) use pl_studio_session::{
    delegation, model_route, records, session_data_error, workspace_receipt,
};
#[cfg(feature = "benchmarks")]
#[doc(hidden)]
pub mod benchmark;
pub(crate) mod bot_owner;
pub(crate) use pl_studio_session::conversation_store;
mod directory_state;
mod evaluation_identity;
mod ids;
mod instance;
pub(crate) mod model_binding;
pub(crate) mod paths;
pub(crate) mod producer_migration;
mod recovery_registry;
pub(crate) mod runtime;
mod runtime_lock;
mod runtime_options;
mod runtime_state;
pub(crate) mod session;
pub(crate) mod startup;
pub(crate) mod storage;
mod worktree;

pub(crate) mod store;
pub(crate) mod thread;
pub(crate) mod thread_factory;
pub(crate) mod transfer;

pub use directory_state::StudioDirectoryState;
pub(crate) use ids::{new_id, unix_seconds};
pub use instance::{StudioInstance, StudioInstanceLease};
pub use paths::StudioPaths;
pub use pl_studio_protocol::persistence_types::*;
pub use pl_studio_protocol::{BranchInfoDto, RepositoryBranchListingDto, ThreadWorktreeStatusDto};
pub use records::{
    AttachmentRecord, AttachmentStorage, LocationPreviewSnapshot, ThreadRecord, ThreadVisibility,
    WorkspaceRecord,
};
pub use recovery_registry::StudioRecoveryRegistry;
pub use recovery_registry::{
    StudioRecoveryImpact, StudioRecoveryIssue, StudioRecoveryIssueAction,
    StudioRecoveryIssueCategory, StudioRecoveryIssueScope, StudioRecoveryWorktreeOwner,
    StudioWorktreeInspection, StudioWorktreeRecoveryPreview,
};
pub use runtime::*;
pub use runtime_options::{
    StudioConfigurationSource, StudioHostKind, StudioRuntimeOptions, StudioStartupPolicy,
};
pub use runtime_state::*;
pub use startup::{StudioStartupError, StudioStartupErrorKind, StudioStartupRecovery};
pub(crate) use storage::thread_writer::HistoryChannel;
pub use store::attachment::authority::HostAttachmentAuthorization;
pub use store::{StudioDatabaseError, StudioStore};
pub(crate) use worktree::worktree_lease::WorkspaceRemovalBusy;
pub use worktree::worktree_lease::WorkspaceUsageLease;

pub(crate) use thread_factory::StudioThreadFactory;

#[cfg(test)]
pub(crate) mod io_pause;

#[cfg(test)]
pub(crate) async fn registered_test_store(
    thread: &str,
    workspace_path: &std::path::Path,
) -> anyhow::Result<StudioStore> {
    use pl_studio_storage::studio_store::directory::{DirectoryDelta, SessionDirectoryUpsert};
    let store = StudioStore::open_memory().await?;
    let (delta, _, _) = DirectoryDelta::register_session(SessionDirectoryUpsert {
        session_id: thread.into(),
        workspace_id: "timeline-test-workspace",
        title: "Timeline test",
        mode: crate::mode::ThreadModeId::auto(),
        workspace_mode: crate::ThreadWorkspaceMode::Local,
        workspace_path: workspace_path.to_string_lossy().into_owned(),
        role: crate::config::ROOT_AGENT_ROUTE_KEY,
    });
    store.product().persist_directory_summaries(&delta).await?;
    Ok(store)
}

#[cfg(any(test, feature = "migration-test-support"))]
#[doc(hidden)]
pub mod migration_test_support;
