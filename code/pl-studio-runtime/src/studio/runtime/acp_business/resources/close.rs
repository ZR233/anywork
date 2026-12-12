//! A member owns its cleanup; callers own only their observation windows.

use std::collections::BTreeMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::Ordering;

use futures::FutureExt;
use pl_studio_protocol::prelude::ReleaseState;
use tokio::sync::watch;
use tokio::task::{JoinError, JoinHandle};
use tokio::time::{Duration, Instant};

use super::{AcpCloseOutcome, AcpResources};
use crate::studio::runtime::acp_host_mcp::{HostProgram, HostTransport, HostTransportCloseError};
use crate::thread_assembler::{ClosePurpose, ThreadAssemblyError};
use crate::{StudioError, StudioErrorCode as Kind};

#[derive(Debug, Clone)]
pub(super) enum CloseStatus {
    Complete,
    InProgress,
    Failed(Failure),
}

#[derive(Debug, Clone)]
pub(super) struct Failure {
    error: StudioError,
    release: ReleaseState,
}

impl Failure {
    fn new(stage: &'static str, kind: Kind, recoverable: bool, detail: &'static str) -> Self {
        Self {
            error: StudioError::new(
                kind,
                format!("ACP member close failed at {stage}: {detail}"),
                recoverable,
            )
            .with_details(serde_json::json!({ "stage": stage })),
            release: ReleaseState::Unknown,
        }
    }

    fn operation(
        stage: &'static str,
        kind: Kind,
        recoverable: bool,
        detail: &'static str,
        error: &anyhow::Error,
    ) -> Self {
        // Join failures cannot be fixed by calling an operation on an empty/terminal owner.
        for cause in error.chain() {
            if let Some(join) = cause.downcast_ref::<JoinError>() {
                return Self::join(stage, join);
            }
            if let Some(join) = cause.downcast_ref::<std::sync::Arc<JoinError>>() {
                return Self::join(stage, join);
            }
            let original = cause.downcast_ref::<StudioError>().or_else(|| {
                cause
                    .downcast_ref::<ThreadAssemblyError>()
                    .and_then(ThreadAssemblyError::acp_close_error)
            });
            if let Some(original) = original {
                let mut failure = Self::new(
                    stage,
                    original.code,
                    recoverable && original.retryable,
                    detail,
                );
                failure
                    .error
                    .correlation_id
                    .clone_from(&original.correlation_id);
                return failure;
            }
        }
        use any_agent::thread::ThreadError;
        let thread_error = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<ThreadError>());
        let storage = matches!(
            thread_error,
            Some(ThreadError::Storage(_) | ThreadError::StoragePressure)
        ) || error.chain().any(|cause| {
            matches!(
                cause.downcast_ref::<ThreadAssemblyError>(),
                Some(ThreadAssemblyError::Current(_))
            )
        });
        let recoverable = recoverable
            && !matches!(
                thread_error,
                Some(ThreadError::Closed | ThreadError::InvalidDriver)
            );
        Self::new(
            stage,
            if storage { Kind::Storage } else { kind },
            recoverable,
            detail,
        )
    }

    fn join(stage: &'static str, error: &JoinError) -> Self {
        if error.is_panic() {
            Self::new(stage, Kind::Internal, false, "cleanup worker panicked")
        } else {
            Self::new(
                stage,
                Kind::Unavailable,
                false,
                "cleanup worker was cancelled before joining",
            )
        }
    }

    fn host_transport(error: HostTransportCloseError) -> Self {
        let (detail, release) = if error.endpoint_pending {
            (
                "Host IPC endpoint could not be removed",
                ReleaseState::Retained,
            )
        } else {
            (
                "Host MCP transport did not close cleanly",
                ReleaseState::Released,
            )
        };
        Self::new("hostTransport", error.kind, error.endpoint_pending, detail).with_release(release)
    }

    fn recoverable(&self) -> bool {
        self.error.retryable
    }

    fn with_release(mut self, release: ReleaseState) -> Self {
        self.release = release;
        self
    }
}

impl AcpCloseOutcome {
    pub(crate) fn local_complete(&self) -> bool {
        matches!(self.status, CloseStatus::Complete)
    }

    pub(crate) fn require_complete(&self) -> Result<(), ThreadAssemblyError> {
        match &self.status {
            CloseStatus::Complete => Ok(()),
            CloseStatus::InProgress => Err(ThreadAssemblyError::AcpClose(StudioError::new(
                Kind::Busy,
                "ACP member is still closing",
                true,
            ))),
            CloseStatus::Failed(failure) => {
                Err(ThreadAssemblyError::AcpClose(failure.error.clone()))
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Stage {
    Pending,
    NotApplicable,
    Running,
    Complete,
    Failed(Failure),
}

/// Release evidence from the physical member owner, independent of close success.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AcpCloseRelease {
    pub(crate) host_ipc: ReleaseState,
    pub(crate) program: ReleaseState,
    pub(crate) upstream_mcp: ReleaseState,
    pub(crate) workspace: ReleaseState,
    pub(crate) lsp: ReleaseState,
    pub(crate) write_permissions: ReleaseState,
}

enum Run {
    Idle,
    Running(watch::Receiver<Option<AcpCloseOutcome>>),
    PausedFailed(AcpCloseOutcome),
    Failed(AcpCloseOutcome),
    Complete(AcpCloseOutcome),
}

pub(super) struct CloseMachine {
    run: Run,
    stages: BTreeMap<&'static str, Stage>,
    started: Option<Instant>,
    workspace_usage: ReleaseState,
}

impl CloseMachine {
    fn release(&self, stage: &str) -> ReleaseState {
        match self.stages.get(stage) {
            Some(Stage::Complete | Stage::NotApplicable) => ReleaseState::Released,
            Some(Stage::Failed(failure)) => failure.release,
            Some(Stage::Pending | Stage::Running) | None => ReleaseState::Unknown,
        }
    }

    fn releases(&self, stages: &[&str]) -> ReleaseState {
        stages
            .iter()
            .map(|stage| self.release(stage))
            .fold(ReleaseState::Released, |all, next| match (all, next) {
                (ReleaseState::Retained, _) | (_, ReleaseState::Retained) => ReleaseState::Retained,
                (ReleaseState::Unknown, _) | (_, ReleaseState::Unknown) => ReleaseState::Unknown,
                _ => ReleaseState::Released,
            })
    }
}

impl Default for CloseMachine {
    fn default() -> Self {
        Self {
            run: Run::Idle,
            stages: [
                "association",
                "driver",
                "measurement",
                "activity",
                "title",
                "resultDelivery",
                "finalResultDelivery",
                "statistics",
                "hostTransport",
                "interactionWakeup",
                "workflow",
                "installer",
                "program",
                "history",
                "programResources",
                "workspace",
                "hostTools",
                "upstreamMcp",
            ]
            .into_iter()
            .map(|name| (name, Stage::Pending))
            .collect(),
            started: None,
            workspace_usage: ReleaseState::Unknown,
        }
    }
}

impl AcpResources {
    pub(crate) const CLOSE_OBSERVATION: Duration = Duration::from_secs(5);

    pub(super) fn lock_close(&self) -> std::sync::MutexGuard<'_, CloseMachine> {
        self.close_machine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn close_release(&self) -> AcpCloseRelease {
        let machine = self.lock_close();
        AcpCloseRelease {
            host_ipc: machine.release("hostTransport"),
            program: machine.release("programResources"),
            upstream_mcp: machine.release("upstreamMcp"),
            workspace: machine.workspace_usage,
            lsp: machine.release("workspace"),
            write_permissions: machine.releases(&[
                "association",
                "driver",
                "title",
                "resultDelivery",
                "finalResultDelivery",
                "statistics",
                "interactionWakeup",
                "workflow",
                "programResources",
                "hostTools",
            ]),
        }
    }

    pub(crate) async fn close(self: &std::sync::Arc<Self>) -> AcpCloseOutcome {
        self.close_with_purpose(ClosePurpose::Preserve).await
    }

    pub(crate) fn begin_close(self: &std::sync::Arc<Self>, purpose: ClosePurpose) {
        let _ = self.admit_close(purpose, false);
    }

    pub(crate) fn request_delete(&self) {
        let _machine = self.lock_close();
        self.upgrade_delete();
        self.cancel_admission();
    }

    // Called under the close admission lock: fence the Program first, then publish
    // the monotonic disposition to stages waiting on local persistence.
    fn upgrade_delete(&self) {
        if !self.close_delete.is_cancelled() {
            if let Some(owner) = self.program_owner.get() {
                owner.prepare_close_for_deletion();
            }
            self.close_delete.cancel();
        }
    }

    fn close_purpose(&self) -> ClosePurpose {
        if self.close_delete.is_cancelled() {
            ClosePurpose::Delete
        } else {
            ClosePurpose::Preserve
        }
    }

    pub(crate) async fn close_with_purpose(
        self: &std::sync::Arc<Self>,
        purpose: ClosePurpose,
    ) -> AcpCloseOutcome {
        self.observe_close(purpose, Self::CLOSE_OBSERVATION).await
    }

    /// A containing Session close or application shutdown owns the observation
    /// budget. Its member join must never manufacture a second, shorter deadline.
    pub(crate) async fn join_close(
        self: &std::sync::Arc<Self>,
        purpose: ClosePurpose,
    ) -> AcpCloseOutcome {
        let mut change = match self.admit_close(purpose, true) {
            Ok(change) => change,
            Err(settled) => return settled,
        };
        change
            .wait_for(Option::is_some)
            .await
            .expect("the close task publishes before dropping its sender")
            .as_ref()
            .expect("settled close outcome")
            .clone()
    }

    async fn observe_close(
        self: &std::sync::Arc<Self>,
        purpose: ClosePurpose,
        budget: Duration,
    ) -> AcpCloseOutcome {
        let change = match self.admit_close(purpose, true) {
            Ok(change) => change,
            Err(settled) => return settled,
        };
        self.observe_attempt(change, budget).await
    }

    pub(crate) async fn observe_started_close(&self) -> AcpCloseOutcome {
        let change = {
            let machine = self.lock_close();
            match &machine.run {
                Run::Running(change) => change.clone(),
                Run::Idle => unreachable!("observe only an admitted member close"),
                Run::Complete(outcome) | Run::PausedFailed(outcome) | Run::Failed(outcome) => {
                    return outcome.clone();
                }
            }
        };
        self.observe_attempt(change, Self::CLOSE_OBSERVATION).await
    }

    async fn observe_attempt(
        &self,
        mut change: watch::Receiver<Option<AcpCloseOutcome>>,
        budget: Duration,
    ) -> AcpCloseOutcome {
        if let Ok(Ok(outcome)) =
            tokio::time::timeout(budget, change.wait_for(Option::is_some)).await
        {
            return outcome.as_ref().expect("settled close outcome").clone();
        }
        // Recheck the specific attempt after a deadline race; never attach this waiter
        // to a later attempt that may already have resumed a known failure.
        if let Some(outcome) = change.borrow().as_ref() {
            return outcome.clone();
        }
        self.log_unsettled("ACP member close observation expired", false);
        AcpCloseOutcome {
            status: CloseStatus::InProgress,
            exit: None,
            driver_error: None,
        }
    }

    fn admit_close(
        self: &std::sync::Arc<Self>,
        purpose: ClosePurpose,
        retry_failed: bool,
    ) -> Result<watch::Receiver<Option<AcpCloseOutcome>>, AcpCloseOutcome> {
        let mut machine = self.lock_close();
        if purpose == ClosePurpose::Delete {
            self.upgrade_delete();
        }
        match &machine.run {
            Run::Running(change) => return Ok(change.clone()),
            Run::Complete(outcome) | Run::Failed(outcome) => return Err(outcome.clone()),
            Run::PausedFailed(outcome) if !retry_failed => return Err(outcome.clone()),
            Run::Idle | Run::PausedFailed(_) => {}
        }
        self.cancel_admission();
        machine.started.get_or_insert_with(Instant::now);
        let (publish, change) = watch::channel(None);
        machine.run = Run::Running(change.clone());
        let resources = self.clone();
        tokio::spawn(async move {
            let result = AssertUnwindSafe(resources.run_close()).catch_unwind().await;
            if result.is_err() {
                resources.lock_close().stages.insert(
                    "coordinator",
                    Stage::Failed(Failure::new(
                        "coordinator",
                        Kind::Internal,
                        false,
                        "member cleanup task panicked",
                    )),
                );
            }
            resources.finish_close(publish).await;
        });
        Ok(change)
    }

    pub(crate) async fn outcome(&self) -> AcpCloseOutcome {
        let owned = self.owned.lock().await;
        match &self.lock_close().run {
            Run::Complete(outcome) | Run::PausedFailed(outcome) | Run::Failed(outcome) => {
                outcome.clone()
            }
            Run::Idle | Run::Running(_) => AcpCloseOutcome {
                status: CloseStatus::InProgress,
                exit: owned.exit.clone(),
                driver_error: owned.driver_error.clone(),
            },
        }
    }

    async fn finish_close(&self, publish: watch::Sender<Option<AcpCloseOutcome>>) {
        let (outcome, account) = {
            let mut owned = self.owned.lock().await;
            let mut machine = self.lock_close();
            let failure = machine
                .stages
                .values()
                .filter_map(|stage| match stage {
                    Stage::Failed(failure) => Some(failure),
                    _ => None,
                })
                // Report a recoverable obligation first so an unrelated terminal
                // failure cannot strand a still-owned endpoint lease.
                .max_by_key(|failure| failure.recoverable())
                .cloned();
            let status = failure.map_or(CloseStatus::Complete, CloseStatus::Failed);
            // A delivery/persistence failure does not keep an unrelated Workspace
            // usage lease. Keep it only while an actual Workspace user might remain.
            if matches!(status, CloseStatus::Complete)
                || machine.releases(&[
                    "driver",
                    "hostTransport",
                    "programResources",
                    "workspace",
                    "hostTools",
                    "upstreamMcp",
                ]) == ReleaseState::Released
            {
                owned.usage = None;
            }
            machine.workspace_usage = if owned.usage.is_none() {
                ReleaseState::Released
            } else {
                ReleaseState::Retained
            };
            let account = if matches!(status, CloseStatus::Complete) {
                self.mcp_frontend
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                self.obligations.store(false, Ordering::Release);
                owned.account.take()
            } else {
                owned.account.clone()
            };
            let outcome = AcpCloseOutcome {
                status,
                exit: owned.exit.clone(),
                driver_error: owned.driver_error.clone(),
            };
            machine.run = match &outcome.status {
                CloseStatus::Complete => Run::Complete(outcome.clone()),
                CloseStatus::Failed(failure) if failure.recoverable() => {
                    Run::PausedFailed(outcome.clone())
                }
                CloseStatus::Failed(_) => Run::Failed(outcome.clone()),
                CloseStatus::InProgress => {
                    unreachable!("a worker publishes only a settled attempt")
                }
            };
            publish.send_replace(Some(outcome.clone()));
            (outcome, account)
        };
        if !outcome.local_complete() {
            self.log_unsettled("ACP member close stage failed", true);
        }
        if let Some(account) = account {
            if outcome.local_complete() {
                account.notify_member_closed();
            } else {
                account.notify_member_close_changed();
            }
        }
    }

    fn log_unsettled(&self, message: &'static str, failed: bool) {
        let machine = self.lock_close();
        let elapsed = machine
            .started
            .map_or(0, |started| started.elapsed().as_millis() as u64);
        // Stage diagnostics contain no error source, path, protocol data or credentials.
        if failed {
            tracing::error!(instance = self.instance, thread = self.thread_id.get().map(String::as_str),
                purpose = ?self.close_purpose(), stages = ?machine.stages, elapsed_ms = elapsed, "{message}");
        } else {
            tracing::warn!(instance = self.instance, thread = self.thread_id.get().map(String::as_str),
                purpose = ?self.close_purpose(), stages = ?machine.stages, elapsed_ms = elapsed, "{message}");
        }
    }

    /// Stages are retained independently of their resource slots. Of the stages visited
    /// again, only an explicitly recoverable failure can run a second time.
    async fn stage(
        &self,
        name: &'static str,
        applicable: bool,
        run: impl Future<Output = Result<(), Failure>>,
    ) -> bool {
        {
            let mut machine = self.lock_close();
            match machine.stages.get(name) {
                Some(Stage::Complete | Stage::NotApplicable) => return true,
                Some(Stage::Failed(failure)) if !failure.recoverable() => return false,
                Some(Stage::Running) => unreachable!("a member has one running close attempt"),
                Some(Stage::Failed(_)) => {}
                Some(Stage::Pending) | None if !applicable => {
                    machine.stages.insert(name, Stage::NotApplicable);
                    return true;
                }
                Some(Stage::Pending) | None => {}
            }
            machine.stages.insert(name, Stage::Running);
        }
        let result = AssertUnwindSafe(run)
            .catch_unwind()
            .await
            .unwrap_or_else(|_| {
                Err(Failure::new(
                    name,
                    Kind::Internal,
                    false,
                    "cleanup stage panicked",
                ))
            });
        let complete = result.is_ok();
        self.lock_close().stages.insert(
            name,
            result.map_or_else(Stage::Failed, |()| Stage::Complete),
        );
        complete
    }

    async fn join_worker(&self, stage: &'static str, join: Option<JoinHandle<()>>) -> bool {
        self.stage(stage, join.is_some(), async move {
            if let Some(join) = join {
                join.await.map_err(|error| {
                    Failure::join(stage, &error).with_release(ReleaseState::Released)
                })?;
            }
            Ok(())
        })
        .await
    }

    async fn run_close(&self) {
        tokio::join!(
            self.close_driver_and_projections(),
            self.close_host_and_workspace(),
            self.close_upstream_mcp(),
        );
    }

    async fn close_host_and_workspace(&self) {
        let mut host = {
            let _preparation = self.host_preparation.lock().await;
            self.host_mcp
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        };
        let tools_complete = {
            let (transport, program, tools) = match host.as_mut() {
                Some(host) => {
                    let (transport, program, tools) = host.close_parts();
                    (Some(transport), Some(program), Some(tools))
                }
                None => (None, None, None),
            };
            // These dependents share the original join, but workflow persistence
            // and tool closure must not wait for one another.
            let transport = self.close_host_transport(transport).shared();
            let ((), tools_complete) = tokio::join!(
                async {
                    self.close_interaction_workflow(transport.clone().await)
                        .await
                },
                async {
                    let (transport_released, workspace_complete) =
                        tokio::join!(transport.clone(), self.close_program_and_workspace(program),);
                    transport_released
                        && workspace_complete
                        && self
                            .stage("hostTools", tools.is_some(), async {
                                if let Some(tools) = tools {
                                    tools.await.map_err(|error| {
                                        Failure::operation(
                                            "hostTools",
                                            Kind::Unavailable,
                                            true,
                                            "a Host tool could not close",
                                            &error,
                                        )
                                    })?;
                                }
                                Ok(())
                            })
                            .await
                },
            );
            tools_complete
        };
        if tools_complete {
            host = None;
        }
        *self
            .host_mcp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = host;
    }

    async fn close_driver_and_projections(&self) {
        let (inactive, driver, measurement, activity, title, report) = {
            // The successful-open tail can still publish its remote identity and the
            // measurement worker can still settle its pre-cancellation queue.
            let _opening = self.open_publication.lock().await;
            let _publication = self.prompt_publication.lock().await;
            let _association = self.association_gate.lock().await;
            let mut owned = self.owned.lock().await;
            (
                owned.driver.take(),
                owned.join.take(),
                owned.measurement_join.take(),
                owned.activity_join.take(),
                owned.title_join.take(),
                owned.report_join.take(),
            )
        };
        // An unlaunched driver must settle opened() without ever sending protocol traffic.
        drop(inactive);
        let association_pending = self.owned.lock().await.association.is_some();
        let driver = self.close_driver(driver).shared();
        tokio::join!(
            self.join_worker("activity", activity),
            self.join_worker("title", title),
            self.stage("association", association_pending, async {
                self.settle_association().await.map_err(|error| {
                    Failure::operation(
                        "association",
                        Kind::Storage,
                        true,
                        "the peer session association was not persisted",
                        &error,
                    )
                })
            }),
            async {
                let driver_complete = driver.clone().await;
                self.close_result_delivery(driver_complete, report).await;
            },
            async {
                let (driver_complete, measurement_complete) =
                    tokio::join!(driver.clone(), self.join_worker("measurement", measurement));
                if driver_complete && measurement_complete {
                    self.end_statistics().await;
                }
            },
        );
    }

    async fn close_result_delivery(&self, driver_complete: bool, report: Option<JoinHandle<()>>) {
        self.join_worker("resultDelivery", report).await;
        if driver_complete {
            let completed = self
                .owned
                .lock()
                .await
                .exit
                .as_ref()
                .and_then(|exit| exit.last_completed.clone());
            self.stage(
                "finalResultDelivery",
                self.report_delivery.get().is_some(),
                async {
                    self.settle_reports(completed).await.map_err(|error| {
                        Failure::operation(
                            "finalResultDelivery",
                            Kind::Unavailable,
                            true,
                            "the parent did not acknowledge the terminal report",
                            error.as_ref(),
                        )
                        .with_release(ReleaseState::Retained)
                    })
                },
            )
            .await;
        }
    }

    async fn end_statistics(&self) {
        self.stage("statistics", self.statistics().is_some(), async {
            if let Some(session) = self.session.get() {
                session.statistics_settled().await;
            }
            if let Some(statistics) = self.statistics() {
                statistics.end_execution();
            }
            Ok(())
        })
        .await;
    }

    async fn close_driver(&self, join: Option<JoinHandle<pl_acp::session::Exit>>) -> bool {
        self.stage("driver", join.is_some(), async {
            if let Some(join) = join {
                // cancel_admission wakes the driver wrapper, which sends the SDK close
                // while continuing to poll the driver on the independent SDK budget.
                match join.await {
                    Ok(exit) => self.owned.lock().await.exit = Some(std::sync::Arc::new(exit)),
                    Err(error) => {
                        self.owned.lock().await.driver_error = Some(
                            if error.is_panic() {
                                "ACP driver panicked"
                            } else {
                                "ACP driver was cancelled"
                            }
                            .into(),
                        );
                    }
                }
            }
            // A peer/driver failure is diagnostic, not a local lease reclamation failure.
            Ok(())
        })
        .await
    }

    async fn close_host_transport(&self, transport: Option<&mut HostTransport>) -> bool {
        self.stage(
            "hostTransport",
            transport
                .as_ref()
                .is_some_and(|transport| transport.exists()),
            async {
                if let Some(transport) = transport {
                    let result = transport.close().await;
                    if let Some(mcp) = self.mounted_mcp.get() {
                        mcp.injected.store(false, Ordering::Release);
                    }
                    result.map_err(Failure::host_transport)?;
                }
                Ok(())
            },
        )
        .await;
        self.lock_close().release("hostTransport") == ReleaseState::Released
    }

    async fn close_interaction_workflow(&self, transport_released: bool) {
        // The wakeup is already cancelled. Join it even when the transport join
        // failed, but don't fence persistence before the transport is released.
        let wakeup = self.owned.lock().await.interaction_wakeup_join.take();
        let wakeup_complete = self
            .stage("interactionWakeup", wakeup.is_some(), async {
                if let Some(join) = wakeup {
                    join.await
                        .map_err(|error| Failure::join("interactionWakeup", &error))?
                        .map_err(|error| {
                            Failure::operation(
                                "interactionWakeup",
                                Kind::Storage,
                                false,
                                "interaction wakeup did not settle",
                                &error,
                            )
                        })?;
                }
                Ok(())
            })
            .await;
        if transport_released && wakeup_complete {
            self.stage("workflow", self.workflow_plan.get().is_some(), async {
                if let Some(owner) = self.workflow_plan.get() {
                    owner.close_persistence().await.map_err(|error| {
                        Failure::operation(
                            "workflow",
                            Kind::Storage,
                            true,
                            "workflow persistence did not settle",
                            &error,
                        )
                    })?;
                }
                Ok(())
            })
            .await;
        }
    }

    async fn close_program_and_workspace(&self, program: Option<&mut HostProgram>) -> bool {
        if let Some(program) = program {
            let installer_complete = self
                .stage("installer", program.has_installer(), async {
                    program
                        .join_installer()
                        .await
                        .map_err(|error| Failure::join("installer", &error))
                })
                .await;
            if !installer_complete {
                return false;
            }
            if !self
                .stage("program", program.exists(), async {
                    let purpose = self.close_purpose();
                    program.close(purpose).await.map_err(|error| {
                        Failure::operation(
                            "program",
                            Kind::Unavailable,
                            true,
                            "Program resources did not close",
                            &error,
                        )
                    })
                })
                .await
            {
                return false;
            }
            if !self
                .stage("history", program.history.is_some(), async {
                    let Some(history) = &program.history else {
                        return Ok(());
                    };
                    let result = history
                        .close_isolated(
                            self.thread_id.get().map_or("ACP", String::as_str),
                            &self.close_delete,
                        )
                        .await;
                    result.map_err(|error| {
                        Failure::operation(
                            "history",
                            Kind::Storage,
                            history.can_retry_close(),
                            "History writer did not close",
                            &error,
                        )
                    })
                })
                .await
            {
                return false;
            }
            self.stage("programResources", program.exists(), async {
                program.release().await;
                Ok(())
            })
            .await;
        } else {
            let mut machine = self.lock_close();
            for name in ["installer", "program", "history", "programResources"] {
                if let Some(stage @ Stage::Pending) = machine.stages.get_mut(name) {
                    *stage = Stage::NotApplicable;
                }
            }
        }
        self.stage("workspace", self.workspace_tools.get().is_some(), async {
            if let Some(tools) = self.workspace_tools.get() {
                tools.close().await.map_err(|error| {
                    Failure::operation(
                        "workspace",
                        Kind::Unavailable,
                        true,
                        "Workspace/LSP resources did not close",
                        &error,
                    )
                })?;
            }
            Ok(())
        })
        .await
    }

    async fn close_upstream_mcp(&self) {
        let owner = self.mcp.current();
        self.stage("upstreamMcp", owner.is_some(), async {
            if let Some(owner) = owner {
                let factory = self.mcp_factory.get().ok_or_else(|| {
                    Failure::new(
                        "upstreamMcp",
                        Kind::Internal,
                        false,
                        "MCP owner has no closing authority",
                    )
                })?;
                factory.close_mcp_owner(&owner).await.map_err(|error| {
                    Failure::operation(
                        "upstreamMcp",
                        Kind::Unavailable,
                        true,
                        "upstream MCP resources did not close",
                        &error,
                    )
                })?;
                self.mcp.remove(&owner);
            }
            Ok(())
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::runtime::acp_business::resources::tests::test_resources;

    #[tokio::test]
    async fn failed_host_transport_preserves_error_and_releases_proven_dependencies() {
        let member = test_resources();
        // The transport owner has joined its handler/driver tasks. Its failure
        // is diagnostic, not an endpoint removal obligation.
        let transport_error = HostTransportCloseError {
            kind: Kind::Unavailable,
            endpoint_pending: false,
        };
        member
            .stage("hostTransport", true, async {
                Err(Failure::host_transport(transport_error))
            })
            .await;
        let outcome = member.join_close(ClosePurpose::Preserve).await;
        let failure = outcome.require_complete().expect_err("failed transport");
        let error = failure.acp_close_error().unwrap();
        assert_eq!(error.code, Kind::Unavailable);
        assert!(!error.retryable);
        let release = member.close_release();
        for dependency in [
            release.host_ipc,
            release.program,
            release.workspace,
            release.lsp,
            release.upstream_mcp,
            release.write_permissions,
        ] {
            assert_eq!(dependency, ReleaseState::Released);
        }
    }
}
