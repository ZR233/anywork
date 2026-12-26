//! Noninteractive ACP adapter over the original Studio session owner and observation.
use std::{
    future::Future,
    io::Read,
    path::{Path, PathBuf},
    pin::Pin,
};

use anyhow::{Context, Result, ensure};
use clap::Args;
use pl_studio_runtime::{
    AcpAuthState, AcpBusinessFailure, AcpBusinessFailureKind, AcpBusinessSnapshot, AcpCompletedRun,
    AcpConfigCacheState, AcpEntryChange, AcpEntryKind, AcpRunId, AcpSessionEvent,
    AcpSessionObservation, AcpSessionTarget, DraftStartState, SkillSearchOptions,
    StudioPendingPersistence, StudioPromptInput, StudioRuntime, StudioRuntimeOptions,
    StudioShutdownOutcome, StudioShutdownReport, StudioStartAcpThreadRequest,
    StudioStartupErrorKind,
    acp_schema::{ContentBlock, StopReason},
};

use crate::{CancellationSignal, SHUTDOWN_BUDGET_MS, latch_during};

#[derive(Args)]
pub struct AcpOptionsArgs {
    #[command(flatten)]
    pub host: crate::HostArgs,
    /// 已配置的 ACP 账号 ID，不是显示名。
    #[arg(long, value_name = "ACP_ID")]
    pub account: String,
}

#[derive(Args)]
pub struct ExecAcpArgs {
    #[command(flatten)]
    pub session: AcpOptionsArgs,
    #[command(flatten)]
    pub input: crate::PromptArgs,
    /// 对端声明的配置 ID=值 ID；可重复，按出现顺序设置并回读。
    #[arg(long, value_name = "ID=VALUE", value_parser = parse_config)]
    pub config: Vec<(String, String)>,
    /// 关闭隐式用户技能来源，不影响显式目录。
    #[arg(long)]
    pub no_default_user_skills: bool,
    /// 追加只读技能集合根，可重复。
    #[arg(long, value_name = "PATH")]
    pub skill_dir: Vec<PathBuf>,
}

fn parse_config(value: &str) -> std::result::Result<(String, String), String> {
    let (id, value) = value.split_once('=').ok_or("配置必须为 ID=VALUE")?;
    if id.is_empty() || value.is_empty() {
        return Err("配置 ID 和值不能为空".into());
    }
    Ok((id.into(), value.into()))
}

pub struct PreparedAcp {
    runtime: StudioRuntimeOptions,
    cwd: PathBuf,
    account: String,
    prompt: Option<String>,
    config: Vec<(String, String)>,
}

impl AcpOptionsArgs {
    pub fn prepare(self, startup_cwd: &Path) -> Result<PreparedAcp> {
        let (runtime, cwd) = self.host.prepare(startup_cwd)?;
        std::fs::File::open(runtime.resolved_home()?.join("config.toml"))
            .context("必须提供已有的 config.toml")?;
        ensure!(!self.account.trim().is_empty(), "ACP 账号 ID 不能为空");
        Ok(PreparedAcp {
            runtime,
            cwd,
            account: self.account,
            prompt: None,
            config: Vec::new(),
        })
    }
}

impl ExecAcpArgs {
    pub fn prepare(self, startup_cwd: &Path, stdin: impl Read) -> Result<PreparedAcp> {
        let mut prepared = self.session.prepare(startup_cwd)?;
        let prompt = self.input.read(startup_cwd, stdin)?;
        prepared.runtime.skill_search =
            SkillSearchOptions::resolve(!self.no_default_user_skills, self.skill_dir, startup_cwd)?;
        prepared.prompt = Some(prompt);
        prepared.config = self.config;
        Ok(prepared)
    }
}

/// ACP identities and terminal facts are not Native Turns or execution exports.
#[derive(Debug)]
pub struct AcpExecutionReport {
    pub run: Option<AcpRunId>,
    pub completed: Option<AcpCompletedRun>,
    pub output: String,
    pub signal: Option<CancellationSignal>,
    pub error: Option<String>,
    pub shutdown: StudioShutdownReport,
    failure_code: u8,
    runtime_started: bool,
}

impl AcpExecutionReport {
    pub fn exit_code(&self) -> u8 {
        if (self.runtime_started && self.shutdown.outcome != StudioShutdownOutcome::Clean)
            || self.shutdown.persistence != StudioPendingPersistence::Drained
        {
            13
        } else if let Some(signal) = self.signal {
            signal.exit_code()
        } else {
            self.failure_code
        }
    }
}

struct Failure {
    code: u8,
    message: String,
}
impl Failure {
    fn input(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
        }
    }
    fn runtime(message: impl Into<String>) -> Self {
        Self {
            code: 11,
            message: message.into(),
        }
    }
    fn business(error: AcpBusinessFailure) -> Self {
        Self {
            code: match error.kind {
                AcpBusinessFailureKind::InvalidOption
                | AcpBusinessFailureKind::InvalidDefinition
                | AcpBusinessFailureKind::InvalidWorkingDirectory => 2,
                AcpBusinessFailureKind::InstallRequired
                | AcpBusinessFailureKind::InstallationInvalid
                | AcpBusinessFailureKind::UnsupportedPlatform
                | AcpBusinessFailureKind::MissingExecutable
                | AcpBusinessFailureKind::Io => 11,
                _ => 10,
            },
            message: format!("{error:?}"),
        }
    }

    fn environment(error: anyhow::Error) -> Self {
        if let Some(failure) = error.downcast_ref::<AcpBusinessFailure>() {
            Self::business(failure.clone())
        } else {
            Self::runtime(format!("{error:?}"))
        }
    }
}

pub async fn execute_acp(
    request: PreparedAcp,
    signal: impl Future<Output = CancellationSignal>,
) -> AcpExecutionReport {
    let mut signal = std::pin::pin!(signal);
    let mut report = AcpExecutionReport {
        run: None,
        completed: None,
        output: String::new(),
        signal: None,
        error: None,
        shutdown: StudioShutdownReport::not_started(),
        failure_code: 0,
        runtime_started: false,
    };
    let runtime = match latch_during(
        Box::pin(StudioRuntime::initialize_acp_cli(request.runtime)),
        signal.as_mut(),
        &mut report.signal,
    )
    .await
    {
        Ok(runtime) => runtime,
        Err(error) => {
            report.failure_code = match error.kind {
                StudioStartupErrorKind::Configuration
                | StudioStartupErrorKind::RecoveryRequired
                | StudioStartupErrorKind::PersistentData
                | StudioStartupErrorKind::Migration => 2,
                _ => 11,
            };
            report.error = Some(format!("{error:?}"));
            return report;
        }
    };
    report.runtime_started = true;
    if report.signal.is_none()
        && let Err(error) = run_session(
            &runtime,
            request.cwd,
            request.account,
            request.prompt,
            request.config,
            signal.as_mut(),
            &mut report,
        )
        .await
    {
        report.failure_code = error.code;
        report.error = Some(error.message);
    }
    report.shutdown = latch_during(
        Box::pin(runtime.shutdown_runtime_for_exit(SHUTDOWN_BUDGET_MS, Vec::new())),
        signal.as_mut(),
        &mut report.signal,
    )
    .await;
    if report.exit_code() != 0 {
        report.output.clear();
    }
    report
}

async fn read_options<S: Future<Output = CancellationSignal>>(
    runtime: &StudioRuntime,
    account: &str,
    revision: u64,
    mut signal: Pin<&mut S>,
    report: &mut AcpExecutionReport,
) -> std::result::Result<(), Failure> {
    loop {
        let state = tokio::select! {
            biased;
            caught = signal.as_mut() => {
                report.signal = Some(caught);
                return Ok(());
            }
            state = runtime.accounts().read_acp_initial_configuration(account, revision, false) => {
                state.map_err(Failure::environment)?
            }
        };
        match state {
            AcpConfigCacheState::Ready { snapshot }
            | AcpConfigCacheState::Stale {
                snapshot,
                refreshing: false,
                failure: None,
            } => {
                report.output = serde_json::to_string_pretty(&serde_json::json!({
                    "capabilities": snapshot.capabilities,
                    "configOptions": snapshot.config_options,
                    "modes": snapshot.modes,
                }))
                .map_err(|error| Failure::runtime(error.to_string()))?;
                return Ok(());
            }
            AcpConfigCacheState::AuthenticationRequired => {
                let mut message = String::from("ACP 账号需要登录");
                if let Some(AcpAuthState::Required { methods, .. }) = runtime
                    .accounts()
                    .read_acp_auth_state()
                    .accounts
                    .into_iter()
                    .find(|state| {
                        state.account_id == account && state.connection_revision == revision
                    })
                    .map(|state| state.state)
                {
                    for method in methods {
                        message.push('\n');
                        message.push_str(method.description.as_deref().unwrap_or(&method.name));
                    }
                }
                return Err(Failure { code: 10, message });
            }
            AcpConfigCacheState::Failed { failure }
            | AcpConfigCacheState::Stale {
                failure: Some(failure),
                refreshing: false,
                ..
            } => {
                return Err(Failure {
                    code: 10,
                    message: failure.message,
                });
            }
            AcpConfigCacheState::Loading
            | AcpConfigCacheState::Stale {
                refreshing: true, ..
            } => {}
        }
        tokio::select! {
            biased;
            caught = signal.as_mut() => {
                report.signal = Some(caught);
                return Ok(());
            }
            () = tokio::time::sleep(std::time::Duration::from_millis(50)) => {}
        }
    }
}

async fn run_session<S: Future<Output = CancellationSignal>>(
    runtime: &StudioRuntime,
    cwd: PathBuf,
    account: String,
    prompt: Option<String>,
    configs: Vec<(String, String)>,
    mut signal: Pin<&mut S>,
    report: &mut AcpExecutionReport,
) -> std::result::Result<(), Failure> {
    let settings = runtime.settings().read().map_err(Failure::environment)?;
    let account = settings
        .config
        .settings
        .acp_accounts
        .iter()
        .find(|a| a.account_id == account)
        .ok_or_else(|| Failure::input("ACP 账号 ID 不存在"))?;
    if !account.enabled {
        return Err(Failure::input("ACP 账号未启用"));
    }
    let Some(prompt) = prompt else {
        return read_options(
            runtime,
            &account.account_id,
            account.connection_revision,
            signal,
            report,
        )
        .await;
    };
    let project = latch_during(
        Box::pin(runtime.open_project(&cwd)),
        signal.as_mut(),
        &mut report.signal,
    )
    .await
    .map_err(Failure::environment)?;
    if report.signal.is_some() {
        return Ok(());
    }
    let request = StudioStartAcpThreadRequest {
        workspace_id: project.id,
        account_id: account.account_id.clone(),
        expected_connection_revision: account.connection_revision,
        input: StudioPromptInput {
            session_references: Vec::new(),
            input_id: format!("anywk-acp-{}", uuid::Uuid::new_v4()),
            text: prompt,
            attachments: Vec::new(),
        },
        config: configs,
        cancellation: Default::default(),
    };
    let cancel = request.cancellation.clone();
    let outcome = tokio::select! {
        biased;
        caught = signal.as_mut() => {
            cancel.cancel();
            report.signal = Some(caught);
            return Ok(());
        }
        result = runtime.start_acp_thread(request) => result.map_err(Failure::environment)?,
    };
    let (target, run) = match outcome {
        DraftStartState::AcpSettled { target, receipt } => (target, receipt.run),
        DraftStartState::AcpNeedsInput { error, .. } => return Err(Failure::business(error)),
        _ => return Err(Failure::runtime("ACP 首次输入结果尚未确认")),
    };
    let mut observation = runtime
        .acp()
        .take_started_observation(target.clone())
        .await
        .map_err(Failure::environment)?;
    report.run = Some(run);
    if report.signal.is_some() {
        return Ok(());
    }
    loop {
        let Some(event) = next_event(&mut observation, signal.as_mut(), report).await? else {
            return Ok(());
        };
        match event {
            AcpSessionEvent::EntryPage { changes } => {
                for change in changes {
                    let AcpEntryChange::Message {
                        kind: AcpEntryKind::Text,
                        chunks,
                        ..
                    } = change
                    else {
                        continue;
                    };
                    for chunk in chunks {
                        if let ContentBlock::Text(text) = chunk.content {
                            report.output.push_str(&text.text);
                        }
                    }
                }
            }
            AcpSessionEvent::Completed { completed } => {
                if completed.run != run {
                    return Err(Failure::runtime("ACP 终态运行身份不匹配"));
                }
                let result = completed.result.clone();
                report.completed = Some(completed);
                let response = result.map_err(Failure::business)?;
                if response.stop_reason != StopReason::EndTurn {
                    return Err(Failure {
                        code: 10,
                        message: format!("ACP 非正常停止: {:?}", response.stop_reason),
                    });
                }
                snapshot(runtime, &target).await?;
                return Ok(());
            }
            event => check_event(runtime, &target, event).await?,
        }
    }
}

async fn next_event<S: Future<Output = CancellationSignal>>(
    observation: &mut AcpSessionObservation,
    signal: Pin<&mut S>,
    report: &mut AcpExecutionReport,
) -> std::result::Result<Option<AcpSessionEvent>, Failure> {
    tokio::select! { biased;
        caught = signal => { report.signal = Some(caught); Ok(None) }
        event = observation.recv() => event.map(Some).ok_or_else(|| Failure::runtime("ACP 观察流断连")),
    }
}

async fn check_event(
    runtime: &StudioRuntime,
    target: &AcpSessionTarget,
    event: AcpSessionEvent,
) -> std::result::Result<(), Failure> {
    match event {
        AcpSessionEvent::Failed { error } => Err(Failure::business(error)),
        AcpSessionEvent::Gap { gap } => Err(Failure::runtime(format!("ACP 观察缺口: {gap:?}"))),
        AcpSessionEvent::WorkflowStateUpdated { state } if state.pending_interaction.is_some() => {
            Err(Failure {
                code: 3,
                message: "ACP 需要用户答复，非交互执行已结束".into(),
            })
        }
        AcpSessionEvent::Permission { id, .. } => {
            let rejected = runtime
                .acp()
                .answer_permission(target.clone(), id, None, false)
                .await;
            Err(Failure {
                code: 3,
                message: match rejected {
                    Ok(()) => "ACP 等待权限，非交互执行已拒绝请求".into(),
                    Err(error) => format!("ACP 等待权限，拒绝请求失败: {error:?}"),
                },
            })
        }
        _ => Ok(()),
    }
}

async fn snapshot(
    runtime: &StudioRuntime,
    target: &AcpSessionTarget,
) -> std::result::Result<AcpBusinessSnapshot, Failure> {
    let snapshot = runtime
        .acp()
        .session_snapshot(target.clone())
        .await
        .map_err(Failure::business)?;
    if snapshot.observation_gap.is_some()
        || !snapshot.ready
        || snapshot.closing
        || snapshot.config_pending
    {
        return Err(Failure::runtime(format!("ACP 会话不可执行: {snapshot:?}")));
    }
    Ok(snapshot)
}
