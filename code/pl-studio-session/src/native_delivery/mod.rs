//! The one resident Native projection and reliable delivery driver.
//! Registration in the app's resource graph is supplied by the assembly owner.

mod isolated;
mod live_owner;
mod observation;
mod reports;
mod slot;
mod terminal;
mod worker;

use crate::conversation_store::{ConversationStore, ProjectionBinding};
use any_agent::thread::{AgentHost, ThreadSnapshot};
use anyhow::Result;
use futures::future::BoxFuture;
use pl_studio_config::ConfigRuntime;
use pl_studio_protocol::{StudioRecoveryIssue, Thread, ThreadStatus, run_capture::RunCapture};
use pl_studio_statistics::service::StatisticsService;
use pl_studio_storage::{history::HistoryStore, studio_store::StudioStorage};
use std::sync::Arc;

pub use isolated::{FileDisplayFact, attach_isolated_projection};
pub(crate) use live_owner::RetainedProjection;
pub use observation::{DisplayRequest, NativeObservation};
pub use slot::ObservationSlot;
pub use terminal::{
    ReviewDeliverySource, TerminalAuthority, TerminalDelivery, terminal_material_bytes,
};
pub use worker::Progress;
#[cfg(any(test, feature = "test-support"))]
pub use worker::WorkerProbe;

/// Real installed writer and Current/History owners resolved by the application.
pub struct ProjectionStorage {
    pub conversation: Arc<ConversationStore>,
    pub binding: Arc<ProjectionBinding>,
    pub history: HistoryStore,
}

/// The per-member execution boundary: lookup the registered attachment, or transfer an already
/// admitted terminal obligation to the resident Session. Neither call owns the batch.
pub trait NativeExecutionDelivery: Send + Sync {
    fn open_projection_storage<'a>(
        &'a self,
        thread_id: &'a str,
    ) -> BoxFuture<'a, Result<ProjectionStorage>>;
    fn take_terminal_delivery(&self, delivery: Arc<TerminalDelivery>) -> BoxFuture<'_, Result<()>>;
}

/// The directory's answer for a terminal cut. Untracked members have no display token to revoke.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TerminalCut {
    Covered,
    Untracked,
    Revoked,
}

/// Directory qualification is scoped to the token issued at observation installation.
/// LiveOwner never fabricates a token or uses the original historical effect as a newer cut.
pub trait NativeProductPublication: Send + Sync {
    fn association<'a>(&'a self, thread_id: &'a str) -> BoxFuture<'a, Result<Thread>>;
    fn accept_terminal_cut(
        &self,
        status: ThreadStatus,
        committed_at: i64,
        snapshot: &ThreadSnapshot,
    ) -> Result<TerminalCut>;
    fn publish_directory(
        &self,
        thread: Thread,
        snapshot: &ThreadSnapshot,
        summary: Option<String>,
    ) -> Result<()>;
    fn publish_cleanup(
        &self,
        thread: &AgentHost,
        issue_id: &str,
        issue: Option<StudioRecoveryIssue>,
    );
    /// Freeze the product writer's already-admitted target and wait for exactly that ticket.
    fn flush_admitted_directory(&self) -> BoxFuture<'_, Result<()>>;
}

/// Concrete services owned by one projection driver and the two narrow product boundaries.
pub struct NativeDelivery {
    pub config: ConfigRuntime,
    pub statistics: StatisticsService,
    pub storage: StudioStorage,
    pub run_export: Option<Arc<dyn RunCapture>>,
    pub products: Arc<dyn NativeProductPublication>,
    pub execution: Arc<dyn NativeExecutionDelivery>,
}
