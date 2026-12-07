pub(crate) mod agent_close;
#[cfg(feature = "benchmarks")]
#[doc(hidden)]
pub mod benchmark;
pub(crate) mod bot_owner;
pub(crate) mod catalog;
pub(crate) mod conversation_store;
pub(crate) mod delegation;
mod ids;
mod instance;
pub(crate) mod model_binding;
pub(crate) mod model_route;
pub(crate) mod paths;
pub(crate) mod payload_alias;
mod persistence;
pub(crate) mod producer_migration;
mod product_event_bus;
mod records;
mod recovery_registry;
pub(crate) mod runtime;
mod runtime_lock;
mod runtime_options;
mod runtime_state;
pub(crate) mod session_data_error;
pub(crate) mod session_runtime;
pub(crate) mod startup;
pub(crate) mod storage;
mod worktree;

pub(crate) mod store;
pub(crate) mod thread;
pub(crate) mod thread_factory;
pub(crate) mod thread_projection;
mod toml_store;
pub(crate) mod transfer;
pub(crate) mod workspace_receipt;

pub(crate) use ids::{content_owner_key, new_id, unix_seconds};
pub use instance::{StudioInstance, StudioInstanceLease};
pub(crate) use paths::StudioPaths;
pub use persistence::*;
pub use product_event_bus::{
    ProductEventBus, ProductTopicReceiver, ProductTopicRecvError, ProductTopicTryRecvError,
};
pub use records::{
    AttachmentRecord, AttachmentStorage, LocationPreviewSnapshot, ThreadKind, ThreadRecord,
    ThreadVisibility, WorkspaceRecord,
};
pub use recovery_registry::StudioRecoveryRegistry;
pub use recovery_registry::{
    StudioRecoveryImpact, StudioRecoveryIssue, StudioRecoveryIssueAction,
    StudioRecoveryIssueCategory, StudioRecoveryIssueScope, StudioRecoveryWorktreeOwner,
    StudioWorktreeInspection, StudioWorktreeRecoveryPreview,
};
pub use runtime::StudioProductTopicSubscription;
pub use runtime::*;
pub use runtime_options::{
    StudioConfigurationSource, StudioHostKind, StudioRuntimeOptions, StudioStartupPolicy,
};
pub use runtime_state::*;
pub use startup::{StudioStartupError, StudioStartupErrorKind, StudioStartupRecovery};
pub(crate) use storage::thread_writer::{HistoryChannel, ThreadStorageBinding};
pub use store::attachment::authority::HostAttachmentAuthorization;
pub use store::{StudioDatabaseError, StudioStore};
pub use worktree::worktree_lease::WorkspaceUsageLease;

pub(crate) use thread_factory::StudioThreadFactory;

pub(crate) mod history_delivery;

pub(crate) mod history_resources;

#[cfg(test)]
pub(crate) mod io_pause;

#[cfg(test)]
pub(crate) async fn registered_test_store(
    thread: &str,
    workspace_path: &std::path::Path,
) -> anyhow::Result<StudioStore> {
    use store::directory::{DirectoryDelta, SessionDirectoryUpsert};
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
    store.persist_directory_summaries(&delta).await?;
    Ok(store)
}
