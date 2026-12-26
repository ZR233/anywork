mod config;

pub(crate) use config::config_store;

use anyhow::{Context, Result, ensure};
use pl_model::{
    config::{AccountConfig, AccountId, ModelRouteConfig},
    model::{CatalogModel, ModelTransportProfile},
};
use pl_provider_fixture::protocol::responses as response_wire;
use pl_provider_fixture::{FixtureServer, Protocol, RealtimeToolCall, Reply, ReplyStage, Step};
use pl_studio_runtime::{
    AgentWorkspaceMode, CreateThreadRequest, NewThreadModelRoute, StudioHostKind,
    StudioPromptInput, StudioRuntime, StudioRuntimeOptions, ThreadWorkspaceMode,
    config::{ConfigPaths, StudioConfig, UserAgentProfile, save_user_agent_profile},
};
use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub const MODEL: &str = "lifecycle-model";
pub const EXECUTOR: &str = "lifecycle_executor";

/// A runner watchdog for real database integration, not a product latency target.
/// One configured deadline covers the operation; notifications never extend it.
pub fn integration_test_deadline() -> Result<Duration> {
    match std::env::var("ANYWORK_TEST_INTEGRATION_TIMEOUT_SECONDS") {
        Ok(value) => {
            let seconds = value
                .parse::<u64>()
                .context("ANYWORK_TEST_INTEGRATION_TIMEOUT_SECONDS must be a positive integer")?;
            ensure!(
                seconds > 0,
                "ANYWORK_TEST_INTEGRATION_TIMEOUT_SECONDS must be greater than zero"
            );
            Ok(Duration::from_secs(seconds))
        }
        Err(std::env::VarError::NotPresent) => Ok(Duration::from_secs(300)),
        Err(error) => Err(error).context("read integration test watchdog configuration"),
    }
}

pub fn git(path: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(["-c", "core.fsync=none", "-c", "gc.auto=0", "-C"])
        .arg(path)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub fn text_reply(text: &str, id: &str) -> Reply {
    Reply::Sse(pl_provider_fixture::responses_text(text, id, MODEL))
}

pub fn tool_reply(name: &str, call: &str, args: serde_json::Value) -> Reply {
    call_reply(RealtimeToolCall {
        item_id: call,
        call_id: call,
        name,
        arguments: args.to_string(),
    })
}

pub fn program_reply(name: &str, call: &str, args: serde_json::Value) -> Reply {
    call_reply(program_call(name, call, args))
}

pub fn program_error_reply(name: &str, call: &str, args: serde_json::Value) -> Reply {
    let mut invocation = program_call(name, call, args);
    let mut input: serde_json::Value = serde_json::from_str(&invocation.arguments).unwrap();
    let (directives, invocation_source) = input["input"]
        .as_str()
        .unwrap()
        .rsplit_once("\nreturn ")
        .unwrap();
    input["input"] = format!(
        "{directives}\nlocal ok, err = pcall(function() return {invocation_source} end); \
         assert(not ok, 'expected business tool failure'); return tostring(err)"
    )
    .into();
    invocation.arguments = input.to_string();
    call_reply(invocation)
}

fn program_call<'a>(name: &str, call: &'a str, args: serde_json::Value) -> RealtimeToolCall<'a> {
    RealtimeToolCall {
        item_id: call,
        call_id: call,
        name: "run_code",
        arguments: args.to_string(),
    }
    .program(name)
}

fn call_reply(call: RealtimeToolCall<'_>) -> Reply {
    Reply::Sse(pl_provider_fixture::responses_tool_calls(
        call.call_id,
        MODEL,
        &[call],
    ))
}

pub fn held_reply(stage: &ReplyStage, id: &str) -> Reply {
    stage.gated(
        vec![response_wire::created(id, Some(MODEL))],
        pl_provider_fixture::responses_text("released", id, MODEL)
            .into_iter()
            .skip(1)
            .collect(),
    )
}

pub async fn reached(stage: &ReplyStage) -> Result<()> {
    tokio::time::timeout(integration_test_deadline()?, stage.wait_reached())
        .await
        .context("provider stage was not reached")
}

pub async fn completed_prompt(
    runtime: &StudioRuntime,
    id: &str,
    prompt: &str,
) -> Result<pl_studio_runtime::Turn> {
    terminal(runtime, id, Some(&format!("input-{prompt}"))).await
}

pub async fn submit(env: &Environment, id: &str, prompt: &str) -> Result<()> {
    let turn = submit_turn(env, id, prompt).await?;
    ensure_completed(prompt, &turn)?;
    Ok(())
}

pub async fn completed(env: &Environment, id: &str, prompt: &str) -> Result<()> {
    let turn = completed_prompt(&env.runtime, id, prompt).await?;
    ensure_completed(prompt, &turn)?;
    Ok(())
}

pub(super) async fn submit_turn(
    env: &Environment,
    id: &str,
    prompt: &str,
) -> Result<pl_studio_runtime::Turn> {
    let revision = env
        .runtime
        .thread_snapshot(id)
        .await?
        .model_route
        .context("frozen model route")?
        .revision;
    env.runtime
        .sessions()
        .submit_prompt_command(
            id.to_owned(),
            pl_studio_runtime::SubmitPromptRequest {
                input: StudioPromptInput {
                    session_references: Vec::new(),
                    input_id: format!("input-{prompt}"),
                    text: prompt.to_owned(),
                    attachments: Vec::new(),
                },
                expected_model_route_revision: revision,
            },
        )
        .await?;
    completed_prompt(&env.runtime, id, prompt).await
}

fn ensure_completed(prompt: &str, turn: &pl_studio_runtime::Turn) -> Result<()> {
    ensure!(
        matches!(turn.state, pl_studio_runtime::TurnState::Completed(_)),
        "{prompt}: unexpected terminal state {:?}",
        turn.state
    );
    Ok(())
}

pub async fn pending_interaction(
    feed: &pl_studio_runtime::timeline::ConversationFeed,
    input: &str,
) -> Result<(
    pl_studio_runtime::Turn,
    pl_studio_runtime::InteractionRequest,
)> {
    loop {
        let meta = feed.session_meta_snapshot();
        if let Some(interaction) = meta.interactions.into_iter().find(|interaction| {
            interaction.status() == pl_studio_runtime::InteractionStatus::Pending
        }) && let Some(turn) = meta.active_turn
            && turn.id == interaction.scope.turn_id
            && turn.input_id.as_deref() == Some(input)
            && matches!(turn.state, pl_studio_runtime::TurnState::Running(_))
        {
            return Ok((turn, interaction));
        }
        ensure!(
            feed.next_event().await.is_some(),
            "ConversationFeed ended before the original Turn suspended: {input}"
        );
    }
}

pub async fn terminal(
    runtime: &StudioRuntime,
    id: &str,
    input: Option<&str>,
) -> Result<pl_studio_runtime::Turn> {
    use pl_studio_runtime::history::{HistoryBusinessRowHead, HistoryDemand, HistoryTurnState};
    let reader = runtime
        .sessions()
        .open_history_reader(id, pl_studio_runtime::history::HISTORY_PROTOCOL_VERSION)
        .await?;
    let demand = HistoryDemand {
        max_rows: 128,
        max_bytes: 256 * 1024,
    };
    let observed = tokio::time::timeout(integration_test_deadline()?, async {
        let mut cut = reader.capture().await?;
        loop {
            let mut cursor = None;
            loop {
                let page = reader
                    .turns_page(Some(cut.clone()), cursor.clone(), demand)
                    .await?;
                for entry in page.entries {
                    let HistoryBusinessRowHead::Turn(head) = entry.head else {
                        continue;
                    };
                    if !input.is_none_or(|input| head.input_id.as_deref() == Some(input))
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
                    let turn = runtime.sessions().read_history_turn(id, head).await?;
                    ensure!(
                        turn.id == turn_id
                            && turn.thread_id == id
                            && turn.state.is_terminal()
                            && input.is_none_or(|input| turn.input_id.as_deref() == Some(input)),
                        "immutable Turn detail identity differs"
                    );
                    return Ok::<_, anyhow::Error>(turn);
                }
                let Some(next) = page.next else { break };
                ensure!(
                    cursor.as_ref() != Some(&next),
                    "Turn cursor did not advance"
                );
                cursor = Some(next);
            }
            cut = reader.wait_changed(cut).await?;
        }
    })
    .await
    .context("terminal History Turn not observed");
    reader.close().await;
    observed?
}

pub struct Environment {
    pub _temp: tempfile::TempDir,
    pub home: PathBuf,
    pub repo: PathBuf,
    pub root_provider: FixtureServer,
    pub child_provider: FixtureServer,
    pub runtime: StudioRuntime,
    pub project: pl_studio_runtime::WorkspaceRecord,
}

impl Environment {
    pub async fn new(root: Vec<Step>, child: Vec<Step>) -> Result<Self> {
        Self::with_transport(root, child, ModelTransportProfile::responses_http()).await
    }

    pub async fn with_transport(
        root: Vec<Step>,
        child: Vec<Step>,
        transport: ModelTransportProfile,
    ) -> Result<Self> {
        Self::configured(root, child, transport, false).await
    }

    pub async fn with_git(root: Vec<Step>) -> Result<Self> {
        Self::configured(root, vec![], ModelTransportProfile::responses_http(), true).await
    }

    async fn configured(
        root: Vec<Step>,
        child: Vec<Step>,
        transport: ModelTransportProfile,
        enable_git: bool,
    ) -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo)?;
        git(&repo, &["init", "-b", "main"])?;
        // Production Git and the isolated test helper must agree on checkout bytes,
        // regardless of the host's system-wide Windows line-ending configuration.
        git(&repo, &["config", "--local", "core.autocrlf", "false"])?;
        git(&repo, &["config", "--local", "core.eol", "lf"])?;
        git(&repo, &["config", "user.name", "Lifecycle Test"])?;
        git(
            &repo,
            &["config", "user.email", "lifecycle@example.invalid"],
        )?;
        std::fs::write(repo.join("tracked.txt"), "preserve project content\n")?;
        std::fs::write(repo.join(".gitignore"), ".anywork/\nignored.txt\n")?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-m", "initial"])?;
        let root_provider = FixtureServer::start(root).await?;
        let child_provider = FixtureServer::start(child).await?;
        let mut config = StudioConfig::default_config()?;
        config.runtime.tool_capabilities.git = enable_git;
        config.models.accounts.clear();
        for (account, provider) in [
            ("root-fixture", &root_provider),
            ("child-fixture", &child_provider),
        ] {
            let mut model = CatalogModel::compatible(MODEL);
            model.spec.binding.set_transport(transport.clone());
            model.spec.capabilities.instruction_snapshot_overrides = true;
            model.spec.metadata.instructions = "Lifecycle fixture model base".into();
            config.models.accounts.insert(
                AccountId::new(account)?,
                AccountConfig::from_explicit_models(
                    pl_model::protocol::providers::openai::compatible_endpoint(
                        account,
                        provider.base_url(),
                    ),
                    vec![model],
                ),
            );
        }
        let route = ModelRouteConfig {
            account_id: AccountId::new("root-fixture")?,
            model_id: MODEL.into(),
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
        let paths = ConfigPaths::from_config_dir(&home);
        config_store(paths.clone()).save(&config)?;
        save_user_agent_profile(
            &paths,
            EXECUTOR,
            &UserAgentProfile {
                enabled: true,
                display_name: EXECUTOR.into(),
                description: "Identity integration".into(),
                when_to_use: "Identity integration".into(),
                binding: pl_studio_runtime::AgentBinding::Native(
                    pl_studio_runtime::NativeAgentConfig {
                        route: Some(pl_studio_runtime::NewThreadModelRoute {
                            account_id: "child-fixture".into(),
                            model_id: MODEL.into(),
                            effort: None,
                        }),
                        system_instructions: Some("Follow the finite fixture script.".into()),
                    },
                ),
                workspace_mode: AgentWorkspaceMode::Worktree,
            },
            &config,
            &Default::default(),
            &pl_studio_runtime::config::BuiltinAgentIds,
        )?;
        let runtime = Box::pin(StudioRuntime::initialize(Self::options(&home))).await?;
        let project = runtime.open_project(&repo).await?;
        Ok(Self {
            _temp: temp,
            home,
            repo,
            root_provider,
            child_provider,
            runtime,
            project,
        })
    }

    pub fn options(home: &Path) -> StudioRuntimeOptions {
        StudioRuntimeOptions {
            studio_home: Some(home.into()),
            host: StudioHostKind::Test,
            skill_search: pl_studio_runtime::SkillSearchOptions {
                include_default_user_dir: false,
                additional_dirs: Vec::new(),
            },
            ..StudioRuntimeOptions::desktop()
        }
    }

    pub async fn start(
        &self,
        mode: ThreadWorkspaceMode,
        prompt: &str,
    ) -> Result<pl_studio_runtime::StudioStartNewThreadResponse> {
        self.start_with_delegation(mode, prompt, pl_studio_runtime::DelegationMode::Profile)
            .await
    }

    pub async fn start_with_delegation(
        &self,
        mode: ThreadWorkspaceMode,
        prompt: &str,
        delegation: pl_studio_runtime::DelegationMode,
    ) -> Result<pl_studio_runtime::StudioStartNewThreadResponse> {
        Box::pin(self.runtime.create_thread_command(
            self.project.id.clone(),
            CreateThreadRequest {
                title: Some("Lifecycle integration".into()),
                input: StudioPromptInput {
                    session_references: Vec::new(),
                    input_id: format!("input-{prompt}"),
                    text: prompt.into(),
                    attachments: Vec::new(),
                },
                mode: pl_studio_runtime::mode::ThreadModeId::auto().to_string(),
                route: NewThreadModelRoute {
                    account_id: "root-fixture".into(),
                    model_id: MODEL.into(),
                    effort: None,
                },
                service_tier: None,
                delegation_mode: Some(delegation),
                delegation_preference: None,
                workspace_mode: mode,
            },
            None,
        ))
        .await
    }

    pub async fn restart(&mut self) -> Result<()> {
        self.restart_after_shutdown(async || Ok(())).await
    }

    /// Allows a fixture to change its saved files while no runtime is using them.
    pub async fn restart_after_shutdown(
        &mut self,
        prepare_saved_files: impl AsyncFnOnce() -> Result<()>,
    ) -> Result<()> {
        self.runtime.shutdown_runtime().await?;
        prepare_saved_files().await?;
        self.runtime = Box::pin(StudioRuntime::initialize(Self::options(&self.home))).await?;
        Ok(())
    }

    pub async fn finish(self, result: Result<()>) -> Result<()> {
        let shutdown = self.runtime.shutdown_runtime().await.map(|_| ());
        self.finish_after_shutdown(result, shutdown).await
    }

    /// Finishes the same provider contracts after a caller validates a typed exit report.
    pub async fn finish_after_shutdown(
        self,
        result: Result<()>,
        shutdown: Result<()>,
    ) -> Result<()> {
        let root = self
            .root_provider
            .finish()
            .await
            .map(|requests| requests.len());
        let child = self
            .child_provider
            .finish()
            .await
            .map(|requests| requests.len());
        if let Err(error) = result {
            return Err(error.context(format!(
                "cleanup results: runtime={:?}; root request count={root:?}; child request count={child:?}",
                shutdown.as_ref().map(|_| ()),
            )));
        }
        shutdown.with_context(|| {
            format!(
                "runtime resource cleanup failed; root request count={root:?}; child request count={child:?}"
            )
        })?;
        root.with_context(|| {
            format!("root provider script failed; child request count={child:?}")
        })?;
        child.context("child provider script failed")?;
        Ok(())
    }
}

pub fn prompt_step(prompt: &str, step: usize, reply: Reply) -> Step {
    Step::prompt(Protocol::ResponsesHttp, prompt, step, reply)
}

pub fn spawn_reply(call: &str, message: &str) -> Reply {
    program_reply(
        "spawn_agent",
        call,
        serde_json::json!({
            "profileId":EXECUTOR, "taskSummary":"Identity child", "message":message
        }),
    )
}

pub fn receipt(provider: &FixtureServer, call: &str) -> Result<serde_json::Value> {
    Ok(serde_json::from_str(&tool_output(provider, call)?)?)
}

pub fn tool_output(provider: &FixtureServer, call: &str) -> Result<String> {
    for request in provider.recorded().iter().rev() {
        if let Some(text) = pl_provider_fixture::observed_tool_output(&request.body, call) {
            return Ok(text);
        }
    }
    anyhow::bail!("provider did not observe a real tool receipt for {call}")
}

pub fn child_id(receipt: &serde_json::Value) -> Result<&str> {
    receipt["agentId"].as_str().context("real spawn agentId")
}

pub fn child_path(receipt: &serde_json::Value) -> Result<&Path> {
    Ok(Path::new(
        receipt["workspace"]["root"]
            .as_str()
            .context("spawn workspace root")?,
    ))
}

pub struct Saved {
    pub path: PathBuf,
    pub root: PathBuf,
    pub current: any_agent::thread::current::ThreadCurrent,
    pub current_bytes: Vec<u8>,
}

/// Locate the Thread-owned saved Current without opening a provider or requiring History.
/// The returned History path can legitimately be absent for a Current-only Thread.
pub async fn saved(home: &Path, id: &str) -> Result<Saved> {
    find_saved(home, id)
        .await?
        .with_context(|| format!("no saved Current for {id}"))
}

/// An absent checkpoint can become visible after a persistence notification.
pub async fn find_saved(home: &Path, id: &str) -> Result<Option<Saved>> {
    let key = pl_studio_storage::storage_paths::storage_key(id, "Thread")?;
    let mut pending = vec![home.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                pending.push(entry.path());
                continue;
            }
            if entry.file_name() != "context.sqlite" || directory.file_name() != Some(key.as_ref())
            {
                continue;
            }
            let Some(current_bytes) =
                pl_studio_storage::current_file::read_head(&directory).await?
            else {
                continue;
            };
            let current =
                pl_studio_storage::current_file::restore_checkpoint(&directory, &current_bytes, id)
                    .await?;
            let root = directory.clone();
            return Ok(Some(Saved {
                path: root.join("history.sqlite"),
                root,
                current,
                current_bytes,
            }));
        }
    }
    Ok(None)
}

/// Reads a producer-owned event field through the same public authority as a conversation feed.
#[allow(dead_code)]
pub async fn public_event_material(
    runtime: &pl_studio_runtime::StudioRuntime,
    thread: &str,
    field: &serde_json::Value,
) -> Result<Option<Vec<u8>>> {
    if field.is_null() {
        return Ok(None);
    }
    if let Some(text) = field.as_str() {
        return Ok(Some(text.as_bytes().to_vec()));
    }
    use base64::Engine as _;
    let reference: pl_studio_storage::resource_store::ResourceReference =
        serde_json::from_value(field.clone())?;
    let mut bytes = Vec::new();
    loop {
        let offset = bytes.len() as u64;
        let window = runtime
            .read_resource_window(thread, reference.id(), offset, 64 * 1024)
            .await?;
        ensure!(
            window.offset == offset && window.total_bytes == reference.byte_len(),
            "resource window identity changed"
        );
        let chunk = if let Some(text) = window.text {
            text.into_bytes()
        } else {
            base64::engine::general_purpose::STANDARD
                .decode(window.bytes_base64.context("missing binary bytes")?)?
        };
        ensure!(
            !chunk.is_empty() || window.eof,
            "resource read made no progress"
        );
        bytes.extend(chunk);
        ensure!(bytes.len() as u64 <= reference.byte_len());
        if window.eof {
            ensure!(bytes.len() as u64 == reference.byte_len());
            return Ok(Some(bytes));
        }
    }
}
