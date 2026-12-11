//! Optional reliable capture of a single native run. These are session facts and
//! read capabilities, not an archive format or a public History resource grant.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use any_agent::context::ResourceReference;
use any_agent::thread::{UsageSummary, current::RuntimeEpoch};
use anyhow::Result;
use pl_model::completion::InferenceBillingRecord;
use pl_tool::skill::FrozenSkillCatalog;

use crate::ResourceCloseReport;
use crate::history::{HistoryCut, HistoryEventKind, HistoryEventMeta, HistoryEventRecord};
use serde::{Deserialize, Serialize};

pub type CaptureFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Frozen History position reported in the archive. This metadata alone does
/// not grant access to originals or resources.
#[derive(Debug, Clone)]
pub struct CapturedHistory {
    pub cut: HistoryCut,
    pub sequence: u64,
}

#[derive(Clone)]
pub struct CanonicalOriginal {
    pub event: HistoryEventRecord,
    pub meta: HistoryEventMeta,
    pub resources: Vec<OriginalResource>,
}

#[derive(Clone)]
pub struct OriginalResource {
    pub json_pointer: String,
    pub content: Arc<dyn CanonicalResource>,
}

pub struct OriginalsPage {
    pub records: Vec<CanonicalOriginal>,
    pub has_more: bool,
}

/// Owner-issued read capability for one member and one frozen History cut.
pub trait RunHistoryWindow: Send + Sync {
    fn thread_id(&self) -> &str;
    fn position(&self) -> &CapturedHistory;
    /// Current committed head for regression checks only; it cannot advance this
    /// window or grant another one.
    fn head(&self) -> CaptureFuture<'_, Result<u64>>;
    /// Ascending canonical originals strictly after `pivot` through the bound cut.
    /// The owner bounds each page by both rows and metadata bytes.
    fn originals(&self, pivot: u64) -> CaptureFuture<'_, Result<OriginalsPage>>;
}

/// Read capability issued for one validated slot of a canonical original in a
/// fixed History window. No caller-supplied resource identity is accepted.
pub trait CanonicalResource: Send + Sync {
    fn reference(&self) -> &ResourceReference;
    fn open(&self) -> CaptureFuture<'_, Result<Box<dyn OriginalBytes>>>;
}

/// Caller supplies a bounded buffer; `0` means EOF. Dropping this lease stops reading.
pub trait OriginalBytes: Send {
    fn read<'a>(&'a mut self, buffer: &'a mut [u8]) -> CaptureFuture<'a, Result<usize>>;
}

#[derive(Debug, Clone)]
pub struct LedgerPosition {
    pub recorded_at: i64,
    pub inference_id: String,
}

pub struct LedgerFact {
    pub position: LedgerPosition,
    pub turn_id: Option<String>,
    pub status: &'static str,
    pub billing: InferenceBillingRecord,
}

/// Committed native receipts; used only once the runtime has attempted producer
/// drain and persistence flush. The owner folds each page into the supplied
/// summary using the same rules as ordinary accounting.
pub trait RunLedgerSource: Send + Sync {
    fn has_statistics_gap(&self) -> bool;
    /// A run-bound, successfully committed Calls writer target.
    /// No target means the read pages are diagnostic, not proof of completeness.
    fn committed_ticket(&self) -> Option<u64> {
        None
    }
    fn read_page<'a>(
        &'a self,
        thread_id: &'a str,
        run_id: &'a str,
        after: Option<&'a LedgerPosition>,
        summary: &'a mut UsageSummary,
    ) -> CaptureFuture<'a, Result<Vec<LedgerFact>>>;
}

pub struct NewMemberRegistration {
    pub root_thread_id: String,
    pub thread_id: String,
    pub agent_id: String,
    pub parent_agent_id: Option<String>,
    pub parent_thread_id: Option<String>,
    pub role: Option<String>,
    pub workspace_id: String,
    pub spawn_tool_call_id: Option<String>,
    pub initial_effect_seq: u64,
    pub history: Result<Arc<dyn RunHistoryWindow>>,
}

pub struct LifecycleFact {
    pub event_id: String,
    pub event_kind: HistoryEventKind,
    pub occurred_at: Option<i64>,
    pub recorded_at: i64,
    pub head: HistoryEventMeta,
}

pub struct LiveEffect<'a> {
    pub thread_id: &'a str,
    pub sequence: u64,
    pub lifecycle: Result<Vec<LifecycleFact>>,
    pub usage: &'a UsageSummary,
    pub current_owner_id: &'a str,
    pub current_revision: u64,
    pub history: Result<Arc<dyn RunHistoryWindow>>,
}

pub struct RetiredThreadCut {
    pub run_id: String,
    pub thread_id: String,
    pub runtime_epoch: RuntimeEpoch,
    /// Actual final Current save receipt, not the source revision.
    pub current_revision: Option<u64>,
    /// Actual accepted and committed directory prefix.
    pub directory_ticket: u64,
    pub through_effect_seq: u64,
    pub history: Arc<dyn RunHistoryWindow>,
    pub summary: UsageSummary,
    pub status: Option<String>,
    pub aborted: bool,
    pub error: Option<String>,
}

/// The producer-side registration boundary, not a claim about the contents
/// of the capture queue. Each registered member still needs a matching cut
/// or a confirmed spawn abort in the original registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMembership {
    Frozen,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsettledRunMember {
    pub thread_id: String,
    pub obligations: Vec<MissingObligation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MissingObligation {
    FinalCut,
    ReliableDelivery,
    Directory,
    Current,
    History,
    Calls,
}

/// Facts produced once for a run as its Session closes. Contains only gaps;
/// registrations and retired member windows remain in the capture owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSettlement {
    pub run_id: String,
    pub membership: RunMembership,
    pub unsettled_members: Vec<UnsettledRunMember>,
}

/// Whether the archive owner accepted this cut for the registered epoch.
/// This does not certify that the archive writer has persisted it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutAdmission {
    Accepted,
    Rejected,
}

/// Session-to-host reliable handoff. Backpressure is awaited; returning from
/// registration/handoff means admission finished, not that archive bytes are durable.
/// Archive failures belong to the implementation and must release waiting producers.
pub trait RunCapture: std::fmt::Debug + Send + Sync {
    fn run_id(&self) -> &str;
    fn enroll_root(&self, root_thread_id: &str);
    fn is_enrolled_root(&self, root_thread_id: &str) -> bool;
    fn is_member(&self, thread_id: &str) -> bool;
    fn unenroll_or_abort_root(&self, root_thread_id: &str, reason: &str);
    fn register_member(&self, reg: NewMemberRegistration) -> CaptureFuture<'_, ()>;
    /// Bind the registered member to its real execution epoch before its first live effect.
    fn bind_member_epoch(&self, thread_id: &str, epoch: RuntimeEpoch);
    fn record_skills_discovered<'a>(
        &'a self,
        root_thread_id: &'a str,
        thread_id: &'a str,
        catalog: &'a FrozenSkillCatalog,
    ) -> CaptureFuture<'a, ()>;
    fn mark_spawn_aborted(&self, thread_id: &str, reason: &str);
    fn should_admit_effect(&self, thread_id: &str, effect_seq: u64) -> bool;
    fn admit_live_handoff<'a>(&'a self, effect: LiveEffect<'a>) -> CaptureFuture<'a, ()>;
    fn record_thread_final_cut(&self, cut: RetiredThreadCut) -> CutAdmission;
    fn arm_shutdown_deadline(&self, deadline: Option<Instant>);
    /// Seals the archive, settles accepted input and observes the single owned
    /// finalization. A deadline can leave the writer (and its read leases)
    /// retained; only an explicit release allows the host to close storage.
    fn finalize_run(
        &self,
        settlement: RunSettlement,
        ledger: Arc<dyn RunLedgerSource>,
        deadline: Option<Instant>,
    ) -> CaptureFuture<'_, ResourceCloseReport>;
}
