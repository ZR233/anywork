//! A fixture for export backpressure; writer, projection, and parent delivery are real.
use any_agent::thread::current::RuntimeEpoch;
use anyhow::{Context, Result};
use pl_studio_protocol::run_capture::{
    CaptureFuture, LiveEffect, NewMemberRegistration, RetiredThreadCut, RunCapture,
    RunLedgerSource, RunSettlement,
};
use pl_studio_storage::{
    history::{HistoryDemand, HistoryError, HistoryEventKind, HistoryStore, HistoryStoreShare},
    thread_writer::HistoryChannel,
};
use std::{
    fmt,
    num::NonZeroU64,
    sync::{Arc, OnceLock, Weak},
    time::Instant,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub(super) struct ArchiveGate {
    target: OnceLock<Target>,
    entered: mpsc::UnboundedSender<Result<String>>,
    release: CancellationToken,
}

struct Target {
    child: String,
    epoch: RuntimeEpoch,
    writer: Weak<HistoryChannel>,
    history: HistoryStoreShare,
}

impl fmt::Debug for ArchiveGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArchiveGate").finish_non_exhaustive()
    }
}

impl ArchiveGate {
    pub(super) fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<Result<String>>) {
        let (entered, rx) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                target: OnceLock::new(),
                entered,
                release: CancellationToken::new(),
            }),
            rx,
        )
    }

    pub(super) fn target(
        &self,
        child: String,
        epoch: RuntimeEpoch,
        writer: &Arc<HistoryChannel>,
        history: &HistoryStore,
    ) -> Result<()> {
        self.target
            .set(Target {
                child,
                epoch,
                writer: Arc::downgrade(writer),
                history: history.shared(),
            })
            .map_err(|_| anyhow::anyhow!("archive gate already armed"))
    }

    pub(super) fn release(&self) {
        self.release.cancel();
    }

    async fn terminal_report(&self, effect: LiveEffect<'_>) -> Result<Option<String>> {
        let Some(target) = self
            .target
            .get()
            .filter(|target| target.child == effect.thread_id)
        else {
            return Ok(None);
        };
        // Qualify the exact effect by its original report in the real writer, not by a
        // late snapshot or the parent inbox we are trying to observe.
        target
            .writer
            .upgrade()
            .context("original History writer is gone")?
            .await_handoff_durable(effect.thread_id, effect.sequence)
            .await?;
        let sequence = NonZeroU64::new(effect.sequence).context("invalid archive sequence")?;
        let id = pl_studio_session::native_report::terminal_report_id(
            &target.child,
            target.epoch,
            sequence,
        );
        let reader = HistoryStore::from_share(&target.history)
            .context("original History store is gone")?
            .reader();
        match reader
            .read_event(format!("parent_report:{id}"), HistoryDemand::default())
            .await
        {
            Ok(event) => {
                anyhow::ensure!(event.kind == HistoryEventKind::ParentReportRecorded);
                let history = effect.history?;
                anyhow::ensure!(history.thread_id() == target.child);
                Ok(Some(id))
            }
            Err(HistoryError::NotFound(_)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

impl RunCapture for ArchiveGate {
    fn run_id(&self) -> &str {
        "terminal-archive-gate"
    }
    fn enroll_root(&self, _: &str) {}
    fn is_enrolled_root(&self, _: &str) -> bool {
        true
    }
    fn is_member(&self, _: &str) -> bool {
        true
    }
    fn unenroll_or_abort_root(&self, _: &str, _: &str) {}
    fn register_member(&self, _: NewMemberRegistration) -> CaptureFuture<'_, ()> {
        Box::pin(async {})
    }
    fn bind_member_epoch(&self, _: &str, _: any_agent::thread::current::RuntimeEpoch) {}
    fn record_skills_discovered<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
        _: &'a pl_tool::skill::FrozenSkillCatalog,
    ) -> CaptureFuture<'a, ()> {
        Box::pin(async {})
    }
    fn mark_spawn_aborted(&self, _: &str, _: &str) {}
    fn should_admit_effect(&self, thread_id: &str, _: u64) -> bool {
        self.target
            .get()
            .is_some_and(|target| target.child == thread_id)
    }
    fn admit_live_handoff<'a>(&'a self, effect: LiveEffect<'a>) -> CaptureFuture<'a, ()> {
        Box::pin(async move {
            match self.terminal_report(effect).await {
                Ok(Some(id)) => {
                    if self.entered.send(Ok(id)).is_ok() {
                        self.release.cancelled().await;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = self.entered.send(Err(error));
                }
            }
        })
    }
    fn record_thread_final_cut(
        &self,
        _: RetiredThreadCut,
    ) -> pl_studio_protocol::run_capture::CutAdmission {
        pl_studio_protocol::run_capture::CutAdmission::Accepted
    }
    fn arm_shutdown_deadline(&self, _: Option<Instant>) {}
    fn finalize_run(
        &self,
        _: RunSettlement,
        _: Arc<dyn RunLedgerSource>,
        _: Option<Instant>,
    ) -> CaptureFuture<'_, crate::ResourceCloseReport> {
        Box::pin(async {
            self.release();
            crate::ResourceCloseReport {
                resource: crate::ShutdownResourceId {
                    domain: crate::ShutdownResourceDomain::RunExport,
                    owner_id: self.run_id().to_owned(),
                    agent_id: None,
                    epoch: None,
                    resource_id: None,
                },
                operation: crate::ShutdownOperation::Finalize,
                status: crate::CloseStatus::Closed,
                release: crate::ReleaseState::Released,
                blocked_by: Vec::new(),
                issues: Vec::new(),
                elapsed_ms: 0,
                remaining_ms: None,
            }
        })
    }
}
