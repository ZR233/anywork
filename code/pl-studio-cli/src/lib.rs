//! A noninteractive adapter of the production Studio lifecycle, without a second agent loop.
#![recursion_limit = "256"]
mod acp;
mod args;
mod direct;
mod signals;
mod text;

pub use acp::{AcpExecutionReport, AcpOptionsArgs, ExecAcpArgs, PreparedAcp, execute_acp};
pub use args::{
    Cli, Command, ExecArgs, HostArgs, ModelSelection, PreparedExec, PreparedExport, PromptArgs,
};
pub use direct::{Api, DirectArgs};
pub use signals::SignalListener;

use anyhow::{Result, ensure};
use pl_studio_run_export::{
    BuildInfoV4, CaptureError, CoverageStatus, ExecutionErrorStage, ExecutionErrorV5,
    ExecutionOutcome, ManifestConfiguration, PersistenceReceiptStatus, RESULT_SCHEMA_VERSION,
    ResultV5, RunExportOptions, RunExportReport, RunExporter, TimingReportV4, format_utc_rfc3339,
};
use pl_studio_runtime::history::{
    HISTORY_PROTOCOL_VERSION, HistoryBusinessRowHead, HistoryCut, HistoryDemand, HistoryReader,
    HistoryTurnState,
};
use pl_studio_runtime::{
    StudioPendingPersistence, StudioRuntime, StudioShutdownOutcome, StudioShutdownReport,
    StudioStartNewThreadRequest, StudioStartupError, StudioStartupErrorKind,
    StudioSubmitPromptOptions,
};
use pl_studio_runtime::{
    StudioPromptInput, ThreadStatus, ThreadWorkspaceMode, Turn, TurnCompletion, TurnState,
};
use std::future::Future;
use std::time::{Instant, SystemTime};

pub const SHUTDOWN_BUDGET_MS: u32 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancellationSignal {
    Interrupt,
    Terminate,
    Budget(pl_studio_runtime::RunBudgetExceeded),
}

impl CancellationSignal {
    pub const fn exit_code(self) -> u8 {
        match self {
            Self::Interrupt => 130,
            Self::Terminate => 143,
            Self::Budget(_) => 4,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExecutionError {
    #[error("任务输入或路由无效: {0}")]
    Input(#[source] anyhow::Error),
    #[error(transparent)]
    Startup(#[from] StudioStartupError),
    #[error("任务运行环境失败: {0}")]
    Runtime(#[source] anyhow::Error),
}

/// Why the noninteractive CLI stopped observing its freshly submitted root input.
/// Waiting belongs to Current and does not imply that a terminal History Turn exists.
#[derive(Debug)]
pub enum InputObservation {
    Terminal(Box<Turn>),
    WaitingForInteraction,
}

/// Retains the actual input observation, shutdown, and optional export report.
#[derive(Debug)]
pub struct ExecutionReport {
    pub submission: Option<pl_studio_runtime::StudioSubmitPromptResponse>,
    pub observation: Option<InputObservation>,
    pub final_text: String,
    pub signal: Option<CancellationSignal>,
    pub error: Option<ExecutionError>,
    pub shutdown: StudioShutdownReport,
    pub export: Option<RunExportReport>,
    pub export_error: Option<CaptureError>,
}

impl ExecutionReport {
    pub fn turn(&self) -> Option<&Turn> {
        match &self.observation {
            Some(InputObservation::Terminal(turn)) => Some(turn),
            Some(InputObservation::WaitingForInteraction) | None => None,
        }
    }

    fn waiting_for_interaction(&self) -> bool {
        matches!(
            self.observation,
            Some(InputObservation::WaitingForInteraction)
        )
    }

    fn shutdown_failed(&self) -> bool {
        let not_started = self.submission.is_none()
            && self
                .export
                .as_ref()
                .is_none_or(|export| export.root_thread_id.is_none())
            && self.observation.is_none()
            && self.shutdown.outcome == StudioShutdownOutcome::NotStarted
            && !matches!(
                self.error,
                Some(ExecutionError::Input(_) | ExecutionError::Runtime(_))
            );
        (self.shutdown.outcome != StudioShutdownOutcome::Clean && !not_started)
            || self.shutdown.persistence != StudioPendingPersistence::Drained
    }

    fn export_failed(&self) -> bool {
        if self.export_error.is_some() {
            return true;
        }
        let Some(export) = &self.export else {
            return false;
        };
        if export.artifacts.capture_error.is_some() || !export.artifacts.coverage_reasons.is_empty()
        {
            return true;
        }
        let has_root = self.submission.is_some() || export.root_thread_id.is_some();
        if !has_root && export.artifacts.status == CoverageStatus::NotApplicable {
            return false;
        }
        export.artifacts.status != CoverageStatus::Complete
            || export
                .artifacts
                .required_persistence
                .iter()
                .any(|receipt| receipt.status != PersistenceReceiptStatus::Committed)
            || export.settlement.status != CoverageStatus::Complete
            || !export.trace_complete
            || !export.trace.sealed
            || export.trace.events_sha256.is_none()
    }

    pub fn exit_code(&self) -> u8 {
        if self.export_failed() {
            return 12;
        }
        if self.shutdown_failed() {
            return 13;
        }
        match self.observed_outcome() {
            Some(ExecutionOutcome::Completed) => {
                // A final text read error can fail the CLI without changing the Turn terminal.
                return if self.error.is_some() { 11 } else { 0 };
            }
            Some(ExecutionOutcome::BlockedOnInput) => return 3,
            Some(ExecutionOutcome::BudgetExceeded) => return 4,
            Some(ExecutionOutcome::Failed) => return 10,
            Some(ExecutionOutcome::Cancelled) => return 14,
            None => {}
        }
        if let Some(signal) = self.signal {
            return signal.exit_code();
        }
        match &self.error {
            Some(ExecutionError::Input(_)) => 2,
            Some(ExecutionError::Startup(error)) => match error.kind {
                StudioStartupErrorKind::Configuration
                | StudioStartupErrorKind::RecoveryRequired
                | StudioStartupErrorKind::PersistentData
                | StudioStartupErrorKind::Migration => 2,
                StudioStartupErrorKind::Cancelled => 14,
                StudioStartupErrorKind::Environment | StudioStartupErrorKind::Internal => 11,
            },
            Some(ExecutionError::Runtime(_)) | None => 11,
        }
    }

    fn observed_outcome(&self) -> Option<ExecutionOutcome> {
        if matches!(self.signal, Some(CancellationSignal::Budget(_))) && self.observation.is_none()
        {
            return Some(ExecutionOutcome::BudgetExceeded);
        }
        if self.waiting_for_interaction() {
            return Some(ExecutionOutcome::BlockedOnInput);
        }
        if let Some(turn) = self.turn() {
            return match &turn.state {
                TurnState::Completed(state) => Some(match state.completion() {
                    TurnCompletion::Normal => ExecutionOutcome::Completed,
                    TurnCompletion::InteractionRequested => ExecutionOutcome::BlockedOnInput,
                }),
                TurnState::BudgetLimited(_) => Some(ExecutionOutcome::BudgetExceeded),
                TurnState::Failed(_) => Some(ExecutionOutcome::Failed),
                TurnState::Cancelled(_) => Some(ExecutionOutcome::Cancelled),
                TurnState::Queued(_) | TurnState::Running(_) => None,
            };
        }
        None
    }

    fn execution_outcome(&self) -> Option<ExecutionOutcome> {
        if let Some(outcome) = self.observed_outcome() {
            return Some(outcome);
        }
        if self.signal.is_some()
            || matches!(&self.error, Some(ExecutionError::Startup(error)) if error.kind == StudioStartupErrorKind::Cancelled)
        {
            return Some(ExecutionOutcome::Cancelled);
        }
        if self.submission.is_some() && matches!(self.error, Some(ExecutionError::Runtime(_))) {
            return Some(ExecutionOutcome::Failed);
        }
        None
    }

    fn native_execution_error(&self) -> Option<ExecutionErrorV5> {
        if let Some(CancellationSignal::Budget(reason)) = self.signal
            && self.observation.is_none()
        {
            return Some(ExecutionErrorV5 {
                stage: if self.submission.is_some() {
                    ExecutionErrorStage::Turn
                } else {
                    ExecutionErrorStage::Startup
                },
                code: "runBudgetExceeded".to_string(),
                message: reason.to_string(),
                turn_failure: None,
            });
        }
        if let Some(error) = &self.error {
            return Some(match error {
                ExecutionError::Input(err) => ExecutionErrorV5 {
                    stage: ExecutionErrorStage::Startup,
                    code: "invalidInput".to_string(),
                    message: format!("{err:#}"),
                    turn_failure: None,
                },
                ExecutionError::Startup(err) => ExecutionErrorV5 {
                    stage: ExecutionErrorStage::Startup,
                    code: format!("{:?}", err.kind),
                    message: err.to_string(),
                    turn_failure: None,
                },
                ExecutionError::Runtime(err) => ExecutionErrorV5 {
                    stage: if self.submission.is_some() {
                        ExecutionErrorStage::Turn
                    } else {
                        ExecutionErrorStage::Startup
                    },
                    code: "runtimeError".to_string(),
                    message: format!("{err:#}"),
                    turn_failure: None,
                },
            });
        }
        if let Some(turn) = self.turn()
            && let TurnState::Failed(failed) = &turn.state
        {
            let failure = failed.failure();
            return Some(ExecutionErrorV5 {
                stage: ExecutionErrorStage::Turn,
                code: failure
                    .code
                    .clone()
                    .unwrap_or_else(|| "turnFailed".to_string()),
                message: failure.message.clone(),
                turn_failure: Some(failure.clone()),
            });
        }
        None
    }
}

/// A signal latches once. Initialization/admission/shutdown retain their original owner until return.
/// Their large futures are allocated before entering this latch, so selection only pins a handle.
async fn latch_during<F: Future, S: Future<Output = CancellationSignal>>(
    mut work: std::pin::Pin<Box<F>>,
    signal: std::pin::Pin<&mut S>,
    caught: &mut Option<CancellationSignal>,
) -> F::Output {
    if caught.is_some() {
        return work.await;
    }
    tokio::select! { biased;
        value = signal => { *caught = Some(value); work.await }
        result = work.as_mut() => result,
    }
}

pub async fn execute(
    request: PreparedExec,
    signal: impl Future<Output = CancellationSignal>,
) -> ExecutionReport {
    execute_observed(request, signal, std::sync::Arc::new(|_| {})).await
}

async fn execute_observed(
    mut request: PreparedExec,
    signal: impl Future<Output = CancellationSignal>,
    observer: std::sync::Arc<dyn Fn(pl_studio_runtime::StudioStartupStage) + Send + Sync>,
) -> ExecutionReport {
    let run_start = Instant::now();
    let budget = if request.max_inferences.is_some()
        || request.max_output_tokens.is_some()
        || request.time_limit.is_some()
    {
        let deadline = request
            .time_limit
            .map(|seconds| run_start + std::time::Duration::from_secs(u64::from(seconds.get())));
        let mut budget = pl_studio_runtime::RunBudget::new(request.max_inferences, deadline);
        if let Some(tokens) = request.max_output_tokens {
            budget = budget.with_max_output_tokens(tokens);
        }
        request.runtime = request.runtime.with_run_budget(budget.clone());
        Some(budget)
    } else {
        None
    };
    let mut signal = std::pin::pin!(async {
        let Some(budget) = budget.as_ref() else {
            return signal.await;
        };
        tokio::select! {
            biased;
            caught = signal => caught,
            reason = budget.exhausted() => CancellationSignal::Budget(reason),
        }
    });
    let mut report = ExecutionReport {
        submission: None,
        observation: None,
        final_text: String::new(),
        signal: None,
        error: None,
        shutdown: StudioShutdownReport::not_started(),
        export: None,
        export_error: None,
    };
    let exporter = match request.export.take() {
        Some(export_cfg) => {
            let configuration = match &request.runtime.configuration {
                pl_studio_runtime::StudioConfigurationSource::User => {
                    let paths =
                        pl_studio_runtime::ConfigPaths::from_config_dir(&export_cfg.studio_home);
                    ManifestConfiguration::User {
                        config_file: paths.config_file().to_path_buf(),
                        agents_dir: paths.agents_dir(),
                        acp_dir: paths.acp_dir(),
                        modes_dir: paths.modes_dir(),
                        mcp_host_dir: paths.mcp_host_dir(),
                    }
                }
                pl_studio_runtime::StudioConfigurationSource::Transient(config) => {
                    ManifestConfiguration::Transient {
                        external_dirs: config.skills.external_dirs.clone(),
                        system_enabled: config.skills.system.enabled,
                        skills_enabled: config.skills.enabled,
                    }
                }
            };
            let options = RunExportOptions {
                output_dir: export_cfg.output_dir,
                run_id: export_cfg.run_id,
                cwd: export_cfg.cwd,
                studio_home: export_cfg.studio_home,
                account_id: export_cfg.account_id,
                model_id: export_cfg.model_id,
                reasoning_effort: export_cfg.reasoning_effort,
                mode: export_cfg.mode,
                max_model_steps: export_cfg.max_model_steps,
                prompt_sha256: export_cfg.prompt_sha256,
                skill_search: export_cfg.skill_search,
                configuration,
            };
            match RunExporter::start(options).await {
                Ok(exp) => {
                    request.runtime = request.runtime.with_run_export(exp.capture_port());
                    Some(exp)
                }
                Err(error) => {
                    report.export_error =
                        Some(CaptureError::new("exportStartFailed", format!("{error:#}")));
                    return report;
                }
            }
        }
        None => None,
    };

    let init_start = Instant::now();
    let runtime = match latch_during(
        Box::pin(StudioRuntime::initialize_with_observer(
            request.runtime,
            observer,
        )),
        signal.as_mut(),
        &mut report.signal,
    )
    .await
    {
        Ok(runtime) => runtime,
        Err(error) => {
            let init_wall_ms = init_start.elapsed().as_millis() as u64;
            report.error = Some(error.into());
            if let Some(exp) = &exporter {
                finalize_and_write_export_result(
                    &mut report,
                    exp,
                    run_start,
                    Some(init_wall_ms),
                    None,
                    None,
                )
                .await;
            }
            return report;
        }
    };
    let init_wall_ms = init_start.elapsed().as_millis() as u64;

    let mut agent_start = None;
    if report.signal.is_none() {
        let project = latch_during(
            Box::pin(runtime.open_project(&request.cwd)),
            signal.as_mut(),
            &mut report.signal,
        )
        .await;
        let project = match project {
            Ok(project) => Some(project),
            Err(error) => {
                report.error = Some(ExecutionError::Runtime(error));
                None
            }
        };
        if report.signal.is_none()
            && let Some(project) = project
        {
            agent_start = Some(Instant::now());
            let operation = Box::pin(async {
                let route = request
                    .route
                    .resolve(&runtime, &request.mode)
                    .map_err(ExecutionError::Input)?;
                let response = runtime
                    .start_new_thread(StudioStartNewThreadRequest {
                        workspace_id: project.id,
                        title: Some("anywk run".into()),
                        input: StudioPromptInput {
                            session_references: Vec::new(),
                            input_id: format!("anywk-{}", uuid::Uuid::new_v4()),
                            text: request.prompt,
                            attachments: Vec::new(),
                        },
                        mode: request.mode,
                        route,
                        service_tier: None,
                        delegation_mode: None,
                        delegation_preference: None,
                        workspace_mode: ThreadWorkspaceMode::Local,
                        worktree_base_ref: None,
                        options: StudioSubmitPromptOptions {
                            max_model_steps: request.max_model_steps,
                            ..Default::default()
                        },
                        preparation_observer: None,
                    })
                    .await
                    .map_err(|error| {
                        use pl_studio_runtime::StudioErrorCode;
                        match pl_studio_runtime::studio_error_from_anyhow_ref(&error).code {
                            StudioErrorCode::InvalidArgument | StudioErrorCode::NotFound => {
                                ExecutionError::Input(error)
                            }
                            _ => ExecutionError::Runtime(error),
                        }
                    })?;
                Ok::<_, ExecutionError>(response.submission)
            });
            match latch_during(operation, signal.as_mut(), &mut report.signal).await {
                Ok(submission) => report.submission = Some(submission),
                Err(error) => report.error = Some(error),
            }
        }
    }
    if report.signal.is_none()
        && let Some(submission) = &report.submission
    {
        let task = wait_for_input(&runtime, &submission.thread_id, &submission.input_id);
        let export_cancelled = async {
            match &exporter {
                Some(exp) => exp.cancellation().cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! { biased;
            result = task => match (budget.as_ref().and_then(pl_studio_runtime::RunBudget::exceeded),result) {
                (Some(reason), _) => report.signal = Some(CancellationSignal::Budget(reason)),
                (None, Ok(observation)) => report.observation = Some(observation),
                (None, Err(error)) => report.error = Some(ExecutionError::Runtime(error)),
            },
            caught = signal.as_mut() => report.signal = Some(caught),
            _ = export_cancelled => {}
        }
    }
    let agent_wall_ms = agent_start.map(|start| start.elapsed().as_millis() as u64);
    if let Some(InputObservation::Terminal(turn)) = &report.observation
        && matches!(&turn.state, TurnState::Completed(state) if state.completion() == TurnCompletion::Normal)
    {
        let text = Box::pin(text::final_text(&runtime, turn));
        match latch_during(text, signal.as_mut(), &mut report.signal).await {
            Ok(text) => report.final_text = text,
            Err(error) => report.error = Some(ExecutionError::Runtime(error)),
        }
    }

    let shutdown_start = Instant::now();
    report.shutdown = latch_during(
        Box::pin(runtime.shutdown_runtime_for_exit(SHUTDOWN_BUDGET_MS, Vec::new())),
        signal.as_mut(),
        &mut report.signal,
    )
    .await;
    let shutdown_wall_ms = shutdown_start.elapsed().as_millis() as u64;

    if let Some(exp) = &exporter {
        finalize_and_write_export_result(
            &mut report,
            exp,
            run_start,
            Some(init_wall_ms),
            agent_wall_ms,
            Some(shutdown_wall_ms),
        )
        .await;
    }
    report
}

async fn finalize_and_write_export_result(
    report: &mut ExecutionReport,
    exporter: &RunExporter,
    run_start: Instant,
    initialize_wall_ms: Option<u64>,
    agent_wall_ms: Option<u64>,
    shutdown_wall_ms: Option<u64>,
) {
    let export_report = exporter.finish_report().await;
    let timing = TimingReportV4 {
        total_wall_ms: run_start.elapsed().as_millis() as u64,
        initialize_wall_ms,
        agent_wall_ms,
        shutdown_wall_ms,
        export_finalize_ms: export_report.export_finalize_ms,
    };
    let finished_at = format_utc_rfc3339(SystemTime::now());
    report.export = Some(export_report);
    let result = build_result(
        report,
        report.export.as_ref().expect("just assigned"),
        timing,
        finished_at,
    );
    if let Err(err) = exporter.write_result(&result) {
        report.export_error = Some(CaptureError::new("resultWriteFailed", format!("{err:#}")));
    }
}

fn build_result(
    report: &ExecutionReport,
    export_report: &RunExportReport,
    timing: TimingReportV4,
    finished_at: String,
) -> ResultV5 {
    let final_text = if report.error.is_none()
        && matches!(
            report.turn().map(|t| &t.state),
            Some(TurnState::Completed(state)) if state.completion() == TurnCompletion::Normal
        ) {
        Some(report.final_text.clone())
    } else {
        None
    };
    ResultV5 {
        schema_version: RESULT_SCHEMA_VERSION,
        run_id: export_report.run_id.clone(),
        root_thread_id: report
            .submission
            .as_ref()
            .map(|s| s.thread_id.clone())
            .or_else(|| export_report.root_thread_id.clone()),
        execution_outcome: report.execution_outcome(),
        exit_code: i32::from(report.exit_code()),
        started_at: export_report.started_at.clone(),
        finished_at,
        build: BuildInfoV4::current(),
        timing,
        final_text,
        trace_complete: export_report.trace_complete,
        usage_complete: export_report.usage_complete,
        cost_complete: export_report.cost_complete,
        trace: export_report.trace.clone(),
        usage: export_report.usage.clone(),
        settlement: export_report.settlement.clone(),
        artifacts: export_report.artifacts.clone(),
        shutdown: report.shutdown.clone(),
        execution_error: report.native_execution_error(),
    }
}

async fn wait_for_input(
    runtime: &StudioRuntime,
    thread_id: &str,
    input_id: &str,
) -> Result<InputObservation> {
    let history = runtime
        .sessions()
        .open_history_reader(thread_id, HISTORY_PROTOCOL_VERSION)
        .await?;
    let initial = async {
        let cut = history.capture().await?;
        let terminal =
            terminal_turn_for_input(runtime, &history, thread_id, input_id, cut.clone()).await?;
        Ok::<_, anyhow::Error>((cut, terminal))
    }
    .await;
    let initial_cut = match initial {
        Ok((cut, None)) => cut,
        Ok((_, Some(turn))) => {
            history.close().await;
            return Ok(InputObservation::Terminal(Box::new(turn)));
        }
        Err(error) => {
            history.close().await;
            return Err(error);
        }
    };
    let feed = match runtime.open_conversation_feed(thread_id, 64).await {
        Ok(feed) => feed,
        Err(error) => {
            history.close().await;
            return Err(error);
        }
    };
    let observed = async {
        let mut cut = initial_cut;
        loop {
            if let Some(turn) = terminal_turn_for_input(runtime, &history, thread_id, input_id, cut.clone()).await? {
                return Ok(InputObservation::Terminal(Box::new(turn)));
            }
            let meta = feed.session_meta_snapshot();
            if meta.status == ThreadStatus::WaitingInteraction {
                // This CLI owns one freshly submitted root input. The owner can retain an
                // unanswered interaction after retiring its active Turn; do not invent one.
                return Ok(InputObservation::WaitingForInteraction);
            }
            // Either domain can change independently. SessionMeta can require a human while the
            // Turn is still running; only History can establish its immutable terminal facts.
            tokio::select! {
                changed = history.wait_changed(cut.clone()) => cut = changed?,
                event = feed.next_event() => { ensure!(event.is_some(), "ConversationFeed ended before the input settled"); }
            }
        }
    }
    .await;
    feed.close().await;
    history.close().await;
    observed
}

fn is_target_terminal(turn: &Turn, input_id: &str) -> bool {
    turn.input_id.as_deref() == Some(input_id) && turn.state.is_terminal()
}

async fn terminal_turn_for_input(
    runtime: &StudioRuntime,
    history: &HistoryReader,
    thread_id: &str,
    input_id: &str,
    cut: HistoryCut,
) -> Result<Option<Turn>> {
    let mut page_cursor = None;
    loop {
        let page = history
            .turns_page(Some(cut.clone()), page_cursor.clone(), history_demand())
            .await?;
        for entry in page.entries {
            let HistoryBusinessRowHead::Turn(head) = entry.head else {
                continue;
            };
            if head.input_id.as_deref() != Some(input_id)
                || !matches!(
                    head.state,
                    HistoryTurnState::Completed
                        | HistoryTurnState::Cancelled
                        | HistoryTurnState::Failed
                        | HistoryTurnState::BudgetLimited
                )
            {
                continue;
            }
            let turn_id = head.turn_id.clone();
            let turn = runtime
                .sessions()
                .read_history_turn(thread_id, head)
                .await?;
            ensure!(
                turn.id == turn_id
                    && turn.thread_id == thread_id
                    && is_target_terminal(&turn, input_id),
                "terminal History Turn identity does not match the submitted input"
            );
            return Ok(Some(turn));
        }
        let Some(next) = page.next else {
            return Ok(None);
        };
        ensure!(
            page_cursor.as_deref() != Some(next.as_str()),
            "History Turn cursor did not advance"
        );
        page_cursor = Some(next);
    }
}

fn history_demand() -> HistoryDemand {
    HistoryDemand {
        max_rows: 128,
        max_bytes: 1024 * 1024,
    }
}

#[cfg(test)]
#[path = "../tests/support/config.rs"]
mod support_config;

#[cfg(test)]
mod tests {
    use super::*;
    use pl_model::{
        config::{AccountConfig, AccountId, ModelRouteConfig},
        model::{CatalogModel, ModelTransportProfile},
    };

    #[tokio::test]
    async fn initialization_signal_waits_for_owner_and_never_submits_a_task() -> Result<()> {
        for cancellation in [CancellationSignal::Interrupt, CancellationSignal::Terminate] {
            let root = tempfile::tempdir()?;
            let home = root.path().join("profile");
            let task = root.path().join("task");
            std::fs::create_dir_all(&task)?;
            let server = pl_provider_fixture::FixtureServer::start(Vec::new()).await?;
            let mut config = pl_studio_runtime::StudioConfig::default_config()?;
            config.models.accounts.clear();
            let mut model = CatalogModel::compatible("startup-test");
            model
                .spec
                .binding
                .set_transport(ModelTransportProfile::responses_http());
            let account_id = AccountId::new(format!("cli-startup-{}", uuid::Uuid::new_v4()))?;
            config.models.accounts.insert(
                account_id.clone(),
                AccountConfig::from_explicit_models(
                    pl_model::protocol::providers::openai::compatible_endpoint(
                        "fixture",
                        server.base_url(),
                    ),
                    vec![model],
                ),
            );
            let route = ModelRouteConfig {
                account_id: account_id.clone(),
                model_id: "startup-test".into(),
                effort: None,
            };
            for selected in config
                .models
                .routes
                .values_mut()
                .chain(config.mode_model_routes.values_mut())
            {
                *selected = route.clone();
            }
            config.runtime.tool_capabilities.mcp = false;
            config.skills.auto_learn = false;
            support_config::config_store(pl_studio_runtime::ConfigPaths::from_config_dir(&home))?
                .save(&config)?;
            let (sender, receiver) = tokio::sync::oneshot::channel();
            let sender = std::sync::Mutex::new(Some(sender));
            let observer = std::sync::Arc::new(move |stage| {
                if stage == pl_studio_runtime::StudioStartupStage::WaitingForSteps
                    && let Some(sender) = sender.lock().unwrap().take()
                {
                    let _ = sender.send(());
                }
            });
            let mut options = pl_studio_runtime::StudioRuntimeOptions::cli(Some(home.clone()));
            options.skill_search.include_default_user_dir = false;
            let request = PreparedExec {
                runtime: options,
                cwd: task,
                route: ModelSelection {
                    account: Some(account_id.to_string()),
                    model: Some("startup-test".into()),
                    effort: None,
                },
                mode: pl_studio_runtime::mode::ThreadModeId::auto(),
                prompt: "must not run".into(),
                max_model_steps: None,
                max_inferences: None,
                max_output_tokens: None,
                time_limit: None,
                export: None,
            };
            let report = tokio::time::timeout(
                std::time::Duration::from_secs(60),
                execute_observed(
                    request,
                    async {
                        receiver.await.unwrap();
                        cancellation
                    },
                    observer,
                ),
            )
            .await?;
            assert_eq!(report.exit_code(), cancellation.exit_code(), "{report:?}");
            assert!(report.error.is_none(), "{report:?}");
            assert_eq!(report.shutdown.outcome, StudioShutdownOutcome::Clean);
            assert_eq!(
                report.shutdown.persistence,
                StudioPendingPersistence::Drained
            );
            assert!(report.submission.is_none());
            assert!(server.recorded().is_empty());
            let reopened = StudioRuntime::initialize(pl_studio_runtime::StudioRuntimeOptions::cli(
                Some(home.clone()),
            ))
            .await?;
            reopened.shutdown_runtime().await?;
            server.finish().await?;
        }
        Ok(())
    }

    #[test]
    fn terminal_filter_requires_the_accepted_input_and_shutdown_failure_overrides_success() {
        let turn = Turn {
            input_id: Some("accepted".into()),
            id: "turn".into(),
            thread_id: "thread".into(),
            revision: 12,
            state: TurnState::Completed(pl_studio_runtime::CompletedTurnState::new(
                Some(1),
                2,
                TurnCompletion::Normal,
            )),
            updated_at: 2,
        };
        assert!(!is_target_terminal(&turn, "another-input"));
        assert!(is_target_terminal(&turn, "accepted"));
        let mut report = ExecutionReport {
            submission: None,
            observation: Some(InputObservation::Terminal(Box::new(turn))),
            final_text: "answer".into(),
            signal: None,
            error: None,
            shutdown: StudioShutdownReport {
                outcome: StudioShutdownOutcome::Clean,
                ..StudioShutdownReport::not_started()
            },
            export: None,
            export_error: None,
        };
        assert_eq!(report.exit_code(), 0);
        report.shutdown.persistence = StudioPendingPersistence::Pending { count: 1 };
        assert_eq!(report.exit_code(), 13);
        report.signal = Some(CancellationSignal::Interrupt);
        assert_eq!(report.exit_code(), 13);
        report.shutdown.persistence = StudioPendingPersistence::Drained;
        report.shutdown.outcome = StudioShutdownOutcome::Degraded;
        assert_eq!(report.exit_code(), 13);
        report.observation = None;
        report.signal = None;
        report.error = Some(ExecutionError::Input(anyhow::anyhow!("invalid route")));
        report.shutdown = StudioShutdownReport::not_started();
        assert_eq!(report.exit_code(), 13, "an initialized runtime must close");
    }

    #[test]
    fn exit_policy_prefers_failed_artifacts_over_shutdown_without_rewriting_execution() {
        use pl_studio_run_export::{
            ArtifactReport, CoverageReason, CoverageReasonCode, MemberSettlement,
            MemberSettlementStatus, SettlementReport, TraceSummaryV4,
        };
        let completed_turn = Turn {
            input_id: Some("accepted".into()),
            id: "turn".into(),
            thread_id: "thread".into(),
            revision: 12,
            state: TurnState::Completed(pl_studio_runtime::CompletedTurnState::new(
                Some(1),
                2,
                TurnCompletion::Normal,
            )),
            updated_at: 2,
        };
        let clean_shutdown = StudioShutdownReport {
            outcome: StudioShutdownOutcome::Clean,
            ..StudioShutdownReport::not_started()
        };
        let mut report = ExecutionReport {
            submission: None,
            observation: Some(InputObservation::Terminal(Box::new(completed_turn))),
            final_text: "ok".into(),
            signal: Some(CancellationSignal::Terminate),
            error: None,
            shutdown: clean_shutdown.clone(),
            export: Some(RunExportReport {
                run_id: "run-1".into(),
                started_at: "2026-11-13T15:00:00.000Z".into(),
                manifest_sha256: "a".repeat(64),
                root_thread_id: Some("thread".into()),
                trace_complete: true,
                usage_complete: false,
                cost_complete: false,
                trace: TraceSummaryV4 {
                    events_path: "events.jsonl".into(),
                    events_sha256: Some("b".repeat(64)),
                    event_count: 5,
                    last_event_seq: Some(5),
                    sealed: true,
                    reason: None,
                },
                usage: None,
                export_finalize_ms: Some(1),
                settlement: SettlementReport {
                    status: CoverageStatus::Complete,
                    members: vec![MemberSettlement {
                        thread_id: "thread".into(),
                        status: MemberSettlementStatus::Settled,
                        missing_obligations: Vec::new(),
                    }],
                },
                artifacts: ArtifactReport {
                    status: CoverageStatus::Complete,
                    required_persistence: Vec::new(),
                    capture_error: None,
                    coverage_reasons: Vec::new(),
                },
            }),
            export_error: None,
        };

        // Unknown cost and a late signal must not invalidate a completed Turn.
        assert_eq!(report.exit_code(), 0);
        report.shutdown.outcome = StudioShutdownOutcome::Degraded;
        assert_eq!(report.exit_code(), 13);

        let make_result = |value: &ExecutionReport| {
            build_result(
                value,
                value.export.as_ref().unwrap(),
                TimingReportV4 {
                    total_wall_ms: 3,
                    initialize_wall_ms: Some(1),
                    agent_wall_ms: Some(1),
                    shutdown_wall_ms: Some(1),
                    export_finalize_ms: Some(1),
                },
                "2026-11-13T15:00:00.003Z".into(),
            )
        };
        let cleanup_only = make_result(&report);
        assert_eq!(cleanup_only.schema_version, 5);
        assert_eq!(cleanup_only.artifacts.status, CoverageStatus::Complete);
        assert_eq!(cleanup_only.final_text.as_deref(), Some("ok"));
        assert_eq!(
            cleanup_only.execution_outcome,
            Some(ExecutionOutcome::Completed)
        );
        assert!(cleanup_only.execution_error.is_none());

        let export = report.export.as_mut().unwrap();
        export.artifacts.status = CoverageStatus::Partial;
        export.artifacts.coverage_reasons.push(CoverageReason {
            code: CoverageReasonCode::RequiredPersistence,
            thread_id: Some("thread".into()),
        });
        let both_failed = make_result(&report);
        assert_eq!(both_failed.exit_code, 12);
        assert_eq!(
            both_failed.shutdown.outcome,
            StudioShutdownOutcome::Degraded
        );
        assert_eq!(both_failed.artifacts.status, CoverageStatus::Partial);
        assert_eq!(
            both_failed.execution_outcome,
            Some(ExecutionOutcome::Completed)
        );
        assert!(both_failed.execution_error.is_none());
        report.shutdown = clean_shutdown.clone();
        assert_eq!(report.exit_code(), 12);
        let export = report.export.as_mut().unwrap();
        export.artifacts.status = CoverageStatus::Complete;
        export.artifacts.coverage_reasons.clear();
        assert_eq!(report.exit_code(), 0);
        report.export_error = Some(CaptureError::new("resultWriteFailed", "disk full"));
        assert_eq!(report.exit_code(), 12);

        let mut pre_root = report.export.take().unwrap();
        pre_root.root_thread_id = None;
        pre_root.settlement = SettlementReport::not_applicable();
        pre_root.artifacts = ArtifactReport::not_applicable();
        pre_root.trace_complete = false;
        pre_root.trace.sealed = false;
        report.export = Some(pre_root);
        report.observation = None;
        report.export_error = None;
        assert_eq!(report.exit_code(), 143);
        assert_eq!(
            report.execution_outcome(),
            Some(ExecutionOutcome::Cancelled)
        );
        report.signal = None;
        report.error = Some(ExecutionError::Input(anyhow::anyhow!("invalid route")));
        assert_eq!(report.exit_code(), 2);

        report.error = None;
        report.export = None;
        report.shutdown = StudioShutdownReport::not_started();
        report.export_error = Some(CaptureError::new(
            "exportStartFailed",
            "cannot write run.json",
        ));
        assert_eq!(report.exit_code(), 12);
    }
}

#[cfg(test)]
mod context_recovery;
