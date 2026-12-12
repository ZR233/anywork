use anyhow::{Context, Result, ensure};
use pl_model::{
    config::{AccountConfig, AccountId, ModelRouteConfig},
    model::{ModelDefinition, ModelTransportProfile},
};
use pl_provider_fixture::{
    FixtureServer, Protocol, RealtimeToolCall, RecordedRequest, Reply, ReplyStage, Step,
    observed_tool_output, responses_tool_calls,
};
use pl_studio_runtime::{ConfigPaths, StudioConfig};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[path = "support/long_run.rs"]
mod long_run;
#[path = "support/config.rs"]
mod support_config;
use support_config::config_store;

const MODEL: &str = "vendor/cli-fixture";
const PROMPT: &str = "CLI synthetic task";

fn direct_command(
    home: &std::path::Path,
    cwd: &std::path::Path,
    endpoint: &str,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_anywk"));
    command
        .current_dir(cwd)
        .args([
            "exec",
            "--no-user-config",
            "--no-default-user-skills",
            "--api",
            "responses",
            "--model",
            MODEL,
            "--base-url",
            endpoint,
            "--studio-home",
        ])
        .arg(home)
        .arg(PROMPT)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

#[tokio::test]
async fn direct_connection_ignores_missing_and_broken_user_configuration_and_exports_no_secret()
-> Result<()> {
    for broken in [false, true] {
        let server = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            PROMPT,
            0,
            Reply::Sse(pl_provider_fixture::responses_text(
                "direct success",
                "direct",
                MODEL,
            )),
        )])
        .await?;
        let temporary = tempfile::tempdir()?;
        let home = temporary.path().join("profile");
        std::fs::create_dir(&home)?;
        if broken {
            std::fs::write(home.join("config.toml"), "broken user configuration")?;
            for (directory, file) in [
                ("agents", "bad.toml"),
                ("modes", "bad.json"),
                ("mcp/host", "bad.toml"),
                ("acp", "bad.toml"),
                ("lsp/host", "bad.toml"),
            ] {
                std::fs::create_dir_all(home.join(directory))?;
                std::fs::write(home.join(directory).join(file), "not a configuration")?;
            }
        }
        let export = temporary.path().join("export");
        let result = output(
            direct_command(&home, temporary.path(), &server.base_url())
                .args(["--api-key-env", "ANYWK_DIRECT_TEST_KEY", "--output-dir"])
                .arg(&export)
                .env("ANYWK_DIRECT_TEST_KEY", "one-run-synthetic-secret"),
        )
        .await?;
        assert_eq!(
            result.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(String::from_utf8(result.stdout)?, "direct success\n");
        assert!(!String::from_utf8(result.stderr)?.contains("one-run-synthetic-secret"));
        for file in ["run.json", "events.jsonl", "result.json"] {
            assert!(
                !std::fs::read_to_string(export.join(file))?.contains("one-run-synthetic-secret")
            );
        }
        for entry in std::fs::read_dir(export.join("contents"))? {
            let bytes = std::fs::read(entry?.path())?;
            assert!(
                !bytes
                    .windows(b"one-run-synthetic-secret".len())
                    .any(|part| part == b"one-run-synthetic-secret")
            );
        }
        let manifest: Value = serde_json::from_slice(&std::fs::read(export.join("run.json"))?)?;
        assert_eq!(manifest["configInputs"], json!([]));
        if broken {
            assert_eq!(
                std::fs::read_to_string(home.join("config.toml"))?,
                "broken user configuration"
            );
        } else {
            assert!(!home.join("config.toml").exists());
            // A later desktop/runtime must be able to read this history and select a saved
            // account even though the direct account itself was deliberately never saved.
            let replacement = Environment::new(&server.base_url())?;
            let config = config_store(ConfigPaths::from_config_dir(&replacement.home))?.load()?;
            config_store(ConfigPaths::from_config_dir(&home))?.save(&config)?;
            let result: pl_studio_run_export::ResultV5 =
                serde_json::from_slice(&std::fs::read(export.join("result.json"))?)?;
            let id = result.root_thread_id.context("exported root Thread")?;
            let runtime = pl_studio_runtime::StudioRuntime::initialize(
                pl_studio_runtime::StudioRuntimeOptions {
                    studio_home: Some(home.clone()),
                    host: pl_studio_runtime::StudioHostKind::Test,
                    skill_search: pl_studio_runtime::SkillSearchOptions {
                        include_default_user_dir: false,
                        additional_dirs: Vec::new(),
                    },
                    ..pl_studio_runtime::StudioRuntimeOptions::desktop()
                },
            )
            .await?;
            let reopened = async {
                let old = runtime
                    .read_thread_agent_info(&id)
                    .await?
                    .model_route
                    .context("saved model route")?;
                assert!(!old.available);
                let feed = runtime.open_conversation_feed(&id, 8).await?;
                feed.close().await;
                runtime
                    .save_thread_model_route(
                        &id,
                        pl_studio_runtime::SetThreadModelRouteRequest {
                            operation_id: uuid::Uuid::new_v4().to_string(),
                            expected_model_route_revision: old.revision,
                            account_id: replacement.account.to_string(),
                            model_id: MODEL.into(),
                            effort: None,
                            service_tier: None,
                        },
                    )
                    .await?;
                let new = runtime
                    .read_thread_agent_info(&id)
                    .await?
                    .model_route
                    .context("replacement model route")?;
                assert!(new.available);
                assert_eq!(new.account_id, replacement.account.as_str());
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let closed = runtime.shutdown_runtime().await;
            reopened?;
            closed?;
        }
        server.finish().await?;
    }
    Ok(())
}

#[tokio::test]
async fn desktop_and_cli_share_the_runtime_lock_until_clean_shutdown() -> Result<()> {
    use pl_studio_runtime::{StudioErrorCode, StudioInstance, StudioRuntimeOptions};
    let stage = ReplyStage::new();
    let response = pl_provider_fixture::responses_text("lock released", "lock", MODEL);
    let server = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        PROMPT,
        0,
        stage.gated(response[..1].to_vec(), response[1..].to_vec()),
    )])
    .await?;
    let environment = Environment::new(&server.base_url())?;
    let desktop = StudioInstance::prepare(StudioRuntimeOptions {
        studio_home: Some(environment.home.clone()),
        ..StudioRuntimeOptions::desktop()
    })?;
    let lease = desktop.try_acquire()?;
    let busy = output(&mut environment.command()).await?;
    assert_eq!(
        busy.status.code(),
        Some(11),
        "{}",
        String::from_utf8_lossy(&busy.stderr)
    );
    assert!(busy.stdout.is_empty());
    assert!(server.recorded().is_empty());
    drop(lease);
    let child = RunningCommand::spawn(&mut direct_command(
        &environment.home,
        &environment.task,
        &server.base_url(),
    ))?;
    tokio::time::timeout(Duration::from_secs(60), stage.wait_reached()).await?;
    assert_eq!(
        desktop.try_acquire().unwrap_err().code,
        StudioErrorCode::InstanceBusy
    );
    let busy = output(&mut environment.command()).await?;
    assert_eq!(busy.status.code(), Some(11));
    #[cfg(unix)]
    {
        let alias = environment.temporary.path().join("home-alias");
        std::os::unix::fs::symlink(&environment.home, &alias)?;
        let busy = output(&mut direct_command(
            &alias,
            &environment.task,
            &server.base_url(),
        ))
        .await?;
        assert_eq!(busy.status.code(), Some(11));
    }
    let other_home = environment.temporary.path().join("other-home");
    let other = StudioInstance::prepare(StudioRuntimeOptions {
        studio_home: Some(other_home),
        ..StudioRuntimeOptions::desktop()
    })?;
    let _other_lease = other.try_acquire()?;
    stage.release();
    let result = tokio::time::timeout(Duration::from_secs(60), child.finish()).await??;
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8(result.stdout)?, "lock released\n");
    let _lease = desktop.try_acquire()?;
    server.finish().await?;
    Ok(())
}

#[tokio::test]
async fn default_home_and_model_route_are_reused() -> Result<()> {
    let cases = [
        "environment",
        "explicit",
        #[cfg(unix)]
        "default-user-home",
    ];
    for case in cases {
        let server = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            PROMPT,
            0,
            Reply::Sse(pl_provider_fixture::responses_text(
                "defaults reused",
                "defaults",
                MODEL,
            )),
        )])
        .await?;
        let environment = Environment::new(&server.base_url())?;
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_anywk"));
        command
            .current_dir(&environment.task)
            .env_remove("ANYWORK_HOME")
            .args([
                "exec",
                "--prompt-file",
                "../prompt.txt",
                "--no-default-user-skills",
            ])
            .kill_on_drop(true);
        match case {
            "environment" => {
                command.env("ANYWORK_HOME", &environment.home);
            }
            "explicit" => {
                command
                    .env("ANYWORK_HOME", "invalid-relative-environment")
                    .arg("--studio-home")
                    .arg(&environment.home);
            }
            _ => {
                std::fs::rename(
                    &environment.home,
                    environment.temporary.path().join(".anywork"),
                )?;
                command.env("HOME", environment.temporary.path());
            }
        }
        let result = output(&mut command).await?;
        assert_eq!(
            result.status.code(),
            Some(0),
            "{case}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(String::from_utf8(result.stdout)?, "defaults reused\n");
        server.finish().await?;
    }
    Ok(())
}

struct Environment {
    temporary: tempfile::TempDir,
    home: PathBuf,
    task: PathBuf,
    account: AccountId,
}

impl Environment {
    fn new(endpoint: &str) -> Result<Self> {
        Self::new_with_config(endpoint, |_| Ok(()))
    }

    fn new_with_config(
        endpoint: &str,
        configure: impl FnOnce(&mut StudioConfig) -> Result<()>,
    ) -> Result<Self> {
        let temporary = tempfile::tempdir()?;
        let home = temporary.path().join("profile");
        let task = temporary.path().join("task");
        std::fs::create_dir_all(&task)?;
        let mut config = StudioConfig::default_config()?;
        config.models.accounts.clear();
        let mut model = ModelDefinition::compatible(MODEL);
        model
            .extra
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        let account_id = AccountId::new(format!("cli-fixture-{}", uuid::Uuid::new_v4()))?;
        config.models.accounts.insert(
            account_id.clone(),
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint("fixture", endpoint),
                vec![model],
            ),
        );
        let route = ModelRouteConfig {
            account_id: account_id.clone(),
            model_id: MODEL.into(),
            effort: None,
        };
        for value in config
            .models
            .routes
            .values_mut()
            .chain(config.mode_model_routes.values_mut())
        {
            *value = route.clone();
        }
        config.runtime.tool_capabilities.mcp = false;
        config.skills.auto_learn = false;
        config.skills.system.enabled = false;
        configure(&mut config)?;
        config_store(ConfigPaths::from_config_dir(&home))?.save(&config)?;
        std::fs::write(temporary.path().join("prompt.txt"), PROMPT)?;
        Ok(Self {
            temporary,
            home,
            task,
            account: account_id,
        })
    }

    fn command(&self) -> tokio::process::Command {
        self.command_for(self.account.as_str(), MODEL)
    }

    fn command_for(&self, account: &str, model: &str) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_anywk"));
        command.current_dir(self.temporary.path()).args([
            "exec",
            "--studio-home",
            "profile",
            "--cwd",
            "task",
            "--account",
            account,
            "--model",
            model,
            "--prompt-file",
            "prompt.txt",
            "--no-default-user-skills",
        ]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }

    #[cfg(target_os = "linux")]
    fn configure_acp_peer(&self) -> Result<()> {
        use pl_studio_runtime::config::{AcpLaunch, AcpServiceDefinition};
        use std::collections::BTreeMap;

        let root = self.temporary.path();
        let peer = root.join("peer.py");
        std::fs::write(root.join("mode"), "config")?;
        std::fs::write(
            &peer,
            include_str!("../../pl-studio-runtime/tests/support/acp_business_peer.py"),
        )?;
        let definition = AcpServiceDefinition {
            id: "business-peer".into(),
            display_name: "Fixture peer".into(),
            enabled: true,
            billing_policy: None,
            launch: AcpLaunch::Command {
                command: "/usr/bin/python3".into(),
                args: vec![peer.to_str().context("peer path")?.into()],
            },
            env: BTreeMap::from([(
                "ACP_FIXTURE_ROOT".into(),
                root.to_str().context("fixture root")?.into(),
            )]),
        };
        std::fs::create_dir_all(self.home.join("acp"))?;
        std::fs::write(
            self.home.join("acp/business-peer.toml"),
            definition.encode()?,
        )?;
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn acp_command(&self, subcommand: &str) -> tokio::process::Command {
        let root = self.temporary.path();
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_anywk"));
        command
            .current_dir(root)
            .args([
                subcommand,
                "--studio-home",
                "profile",
                "--cwd",
                "task",
                "--account",
                "business-peer",
            ])
            .env("HOME", root)
            .env("XDG_CONFIG_HOME", root.join("xdg-config"))
            // Model requests may reach the loopback fixture. Package checks stay offline.
            .env("HTTPS_PROXY", "http://127.0.0.1:0")
            .env("https_proxy", "http://127.0.0.1:0")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .kill_on_drop(true);
        command
    }
}

fn native_tool(name: &str, call: &str, arguments: Value) -> Reply {
    Reply::Sse(responses_tool_calls(
        call,
        MODEL,
        &[RealtimeToolCall {
            item_id: call,
            call_id: call,
            name,
            arguments: arguments.to_string(),
        }],
    ))
}

fn program(call: &str, code: &str, args: Value) -> Reply {
    native_tool(
        "run_code",
        call,
        json!({"input": format!("--! wake_ms=-1\n{}", pl_provider_fixture::source_with_args(code, &args))}),
    )
}

fn assert_native_model_tools(requests: &[RecordedRequest]) {
    assert!(!requests.is_empty(), "expected a Native model request");
    for request in requests {
        let mut names = request.body["tools"]
            .as_array()
            .expect("Native Responses request must declare tools")
            .iter()
            .map(|tool| tool["name"].as_str().expect("tool name"))
            .collect::<Vec<_>>();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "discover_tools",
                "return_control_now",
                "run_code",
                "task",
                "wait"
            ]
        );
    }
}

/// Drain both pipes while the test retains the child until its explicit wait.
/// In particular, a signal target cannot be reaped and have its PID reused before kill.
struct RunningCommand {
    #[cfg(unix)]
    pid: u32,
    child: tokio::process::Child,
    output: tokio::task::JoinSet<std::io::Result<(bool, Vec<u8>)>>,
}

impl RunningCommand {
    fn spawn(command: &mut tokio::process::Command) -> Result<Self> {
        let mut child = command.spawn()?;
        #[cfg(unix)]
        let pid = child.id().context("child pid")?;
        let mut stdout = child.stdout.take().context("piped stdout")?;
        let mut stderr = child.stderr.take().context("piped stderr")?;
        let mut output = tokio::task::JoinSet::new();
        output.spawn(async move {
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes).await?;
            Ok((true, bytes))
        });
        output.spawn(async move {
            let mut bytes = Vec::new();
            stderr.read_to_end(&mut bytes).await?;
            Ok((false, bytes))
        });
        Ok(Self {
            #[cfg(unix)]
            pid,
            child,
            output,
        })
    }

    async fn finish(mut self) -> Result<std::process::Output> {
        let status = self.child.wait().await?;
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        while let Some(result) = self.output.join_next().await {
            let (is_stdout, bytes) = result??;
            if is_stdout {
                stdout = bytes;
            } else {
                stderr = bytes;
            }
        }
        Ok(std::process::Output {
            status,
            stdout,
            stderr,
        })
    }
}

async fn output(command: &mut tokio::process::Command) -> Result<std::process::Output> {
    tokio::time::timeout(Duration::from_secs(90), command.output())
        .await
        .context("CLI watchdog")?
        .context("run anywk")
}

#[tokio::test]
async fn help_version_and_usage_do_not_create_a_runtime() -> Result<()> {
    let directory = tempfile::tempdir()?;
    for argument in ["--help", "--version"] {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_anywk"));
        command.current_dir(directory.path()).arg(argument);
        let result = output(&mut command).await?;
        ensure!(result.status.success());
        if argument == "--version" {
            assert_eq!(
                String::from_utf8(result.stdout)?,
                format!("anywk {}\n", pl_studio_update::STUDIO_VERSION.trim())
            );
        }
        assert!(std::fs::read_dir(directory.path())?.next().is_none());
    }
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_anywk"));
    command.args(["exec", "--max-model-steps", "0"]);
    assert_eq!(output(&mut command).await?.status.code(), Some(2));
    Ok(())
}

#[tokio::test]
async fn native_cli_waits_for_startup_catalog_before_first_request() -> Result<()> {
    use pl_provider_fixture::{FixtureOptions, MODEL_CATALOG_CONTROL_PATH, ModelCatalogControl};

    let mut catalog = ModelCatalogControl::inventory_a();
    catalog.openai.models.push(MODEL.into());
    let server = FixtureServer::start_with_options(
        vec![Step::prompt(
            Protocol::ResponsesHttp,
            PROMPT,
            0,
            Reply::Sse(pl_provider_fixture::responses_text(
                "catalog ready",
                "catalog-ready",
                MODEL,
            )),
        )],
        FixtureOptions {
            model_catalog: Some(catalog),
            ..FixtureOptions::default()
        },
    )
    .await?;
    let environment =
        Environment::new_with_config(&format!("{}/openai", server.base_url()), |config| {
            let account = config
                .models
                .accounts
                .values_mut()
                .next()
                .context("fixture account")?;
            account.http_headers = Some(std::collections::HashMap::from([(
                "Authorization".into(),
                "Bearer fixture-catalog".into(),
            )]));
            Ok(())
        })?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()?;
    let endpoint = format!("http://{}{MODEL_CATALOG_CONTROL_PATH}", server.address());
    let (client, endpoint) = (&client, endpoint.as_str());
    let command = |payload: Value| async move {
        client
            .post(endpoint)
            .json(&payload)
            .send()
            .await?
            .error_for_status()?
            .json::<Value>()
            .await
    };
    command(json!({"action": "gate", "provider": "openai", "enabled": true})).await?;
    let mut child = environment.command().spawn()?;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let state = command(json!({"action": "state"})).await?;
            if state["providers"]["openai"]["waiting"]
                .as_array()
                .is_some_and(|waiting| !waiting.is_empty())
            {
                return Ok::<_, anyhow::Error>(());
            }
            ensure!(
                child.try_wait()?.is_none(),
                "CLI exited before catalog probe"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("catalog probe did not reach the gate")??;

    // A held reply is the synchronization point. Observe that CLI cannot exit
    // or send an inference while the provider has not yet released it.
    ensure!(
        tokio::time::timeout(Duration::from_secs(1), child.wait())
            .await
            .is_err(),
        "CLI exited while discovery was gated"
    );
    ensure!(
        server.recorded().is_empty(),
        "first model request overtook startup discovery"
    );
    command(json!({"action": "release", "provider": "openai"})).await?;
    let result = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output()).await??;
    ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8(result.stdout)?.trim(), "catalog ready");
    let recorded = server.recorded();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].accepted);
    assert_eq!(recorded[0].body["model"], MODEL);
    server.finish().await?;
    Ok(())
}

#[tokio::test]
async fn production_cli_runs_non_git_task_from_stdin_and_emits_only_final_text() -> Result<()> {
    let prompt = "In ./inputs, inspect report.csv";
    let answer = "最终输出🙂".repeat(24_000);
    let server = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        prompt,
        0,
        Reply::Sse(pl_provider_fixture::responses_text(
            &answer, "cli-done", MODEL,
        )),
    )])
    .await?;
    let environment = Environment::new(&server.base_url())?;
    std::fs::create_dir(environment.task.join("inputs"))?;
    std::fs::write(
        environment.task.join("inputs/report.csv"),
        "private_file_body",
    )?;
    let original_config = std::fs::read(environment.home.join("config.toml"))?;
    let mut command = {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_anywk"));
        command.current_dir(environment.temporary.path()).args([
            "exec",
            "--studio-home",
            "profile",
            "--cwd",
            "task",
            "--account",
            environment.account.as_str(),
            "--model",
            MODEL,
            "--prompt-file",
            "-",
            "--no-default-user-skills",
        ]);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    };
    let mut child = command.spawn()?;
    let mut input = child.stdin.take().context("stdin")?;
    input.write_all(prompt.as_bytes()).await?;
    input.shutdown().await?;
    drop(input);
    let result = tokio::time::timeout(Duration::from_secs(90), child.wait_with_output()).await??;
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8(result.stdout)?, format!("{answer}\n"));
    assert_eq!(
        std::fs::read(environment.home.join("config.toml"))?,
        original_config
    );
    assert!(!environment.task.join(".git").exists());
    assert!(!environment.home.join("startup-backups").exists());
    let requests = server.finish().await?;
    assert_eq!(
        requests.len(),
        1,
        "a fixed title must not invoke another model"
    );
    let body = requests[0].body.to_string();
    assert!(body.contains("mtimeMs"));
    assert!(!body.contains("private_file_body"));
    assert_native_model_tools(&requests);
    Ok(())
}

#[tokio::test]
async fn tree_budget_denies_a_second_request_and_seals_the_run() -> Result<()> {
    let server = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        PROMPT,
        0,
        program("list", "return tools.skills_list(args)", json!({})),
    )])
    .await?;
    let environment = Environment::new(&server.base_url())?;
    let directory = environment.temporary.path().join("budget-export");
    let result = output(
        environment
            .command()
            .args(["--no-subagents", "--max-inferences", "1", "--output-dir"])
            .arg(&directory),
    )
    .await?;
    assert_eq!(
        result.status.code(),
        Some(4),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let result: pl_studio_run_export::ResultV5 =
        serde_json::from_slice(&std::fs::read(directory.join("result.json"))?)?;
    assert_eq!(
        result.execution_outcome,
        Some(pl_studio_run_export::ExecutionOutcome::BudgetExceeded)
    );
    assert_eq!(
        result.execution_error.context("budget reason")?.code,
        "runBudgetExceeded"
    );
    assert_eq!(server.finish().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn production_cli_preserves_blocked_budget_and_model_failure_exits() -> Result<()> {
    const QUESTION: &str = "Choose a CLI fixture option?";
    for (reply, expected, steps) in [
        (
            program(
                "ask",
                "return tools.request_user_input(args)",
                json!({"questions":[{"id":"choice","header":"Choice","question": QUESTION}]}),
            ),
            3,
            None,
        ),
        (
            program("list", "return tools.skills_list(args)", json!({})),
            4,
            Some("1"),
        ),
        (
            Reply::HttpError {
                status: 400,
                code: "invalid_request_error".into(),
                message: "synthetic provider failure".into(),
            },
            10,
            None,
        ),
    ] {
        let server = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            PROMPT,
            0,
            reply,
        )])
        .await?;
        let environment = Environment::new(&server.base_url())?;
        let mut command = environment.command();
        let blocked_export = environment.temporary.path().join("blocked-export");
        if expected == 3 {
            command.arg("--output-dir").arg(&blocked_export);
        }
        if let Some(steps) = steps {
            command.args(["--max-model-steps", steps]);
        }
        let result = output(&mut command).await?;
        assert_eq!(
            result.status.code(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(result.stdout.is_empty());
        if expected == 3 {
            let result: pl_studio_run_export::ResultV5 =
                serde_json::from_slice(&std::fs::read(blocked_export.join("result.json"))?)?;
            assert_eq!(
                result.execution_outcome,
                Some(pl_studio_run_export::ExecutionOutcome::BlockedOnInput)
            );
            assert_eq!(result.exit_code, 3);
            assert!(result.execution_error.is_none());
        }
        let requests = server.finish().await?;
        assert_eq!(requests.len(), 1, "exit {expected} must end model requests");
        assert_native_model_tools(&requests);
    }
    Ok(())
}

#[tokio::test]
async fn strict_cli_rejects_bad_inputs_without_replacing_configuration() -> Result<()> {
    let server = FixtureServer::start(Vec::new()).await?;
    let environment = Environment::new(&server.base_url())?;
    for bytes in [b"not valid TOML [".as_slice(), b"schema_version = 999999\n"] {
        std::fs::write(environment.home.join("config.toml"), bytes)?;
        let result = output(&mut environment.command()).await?;
        assert_eq!(
            result.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(result.stdout.is_empty());
        assert_eq!(std::fs::read(environment.home.join("config.toml"))?, bytes);
        assert!(!environment.home.join("startup-backups").exists());
    }
    std::fs::remove_file(environment.home.join("config.toml"))?;
    assert_eq!(
        output(&mut environment.command()).await?.status.code(),
        Some(2)
    );
    assert!(!environment.home.join("config.toml").exists());
    assert!(server.recorded().is_empty());
    server.finish().await?;
    Ok(())
}

#[tokio::test]
async fn invalid_native_routes_and_prompt_inputs_fail_before_inference() -> Result<()> {
    let server = FixtureServer::start(Vec::new()).await?;
    let environment = Environment::new(&server.base_url())?;
    for mut command in [
        environment.command_for("missing-account", MODEL),
        environment.command_for(environment.account.as_str(), "missing/model"),
    ] {
        let result = output(&mut command).await?;
        assert_eq!(
            result.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    for arguments in [
        ["--mode", "mode.missing"],
        ["--reasoning-effort", "not-supported"],
        ["--skill-dir", "missing-skills"],
    ] {
        let result = output(environment.command().args(arguments)).await?;
        assert_eq!(
            result.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    for bytes in [b" \n\t".as_slice(), b"\xff\xfe"] {
        std::fs::write(environment.temporary.path().join("prompt.txt"), bytes)?;
        assert_eq!(
            output(&mut environment.command()).await?.status.code(),
            Some(2)
        );
    }
    assert!(server.recorded().is_empty());
    server.finish().await?;
    Ok(())
}

#[tokio::test]
async fn selected_route_uses_environment_credentials_and_rejects_missing_authentication()
-> Result<()> {
    let server = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        PROMPT,
        0,
        Reply::Sse(pl_provider_fixture::responses_text(
            "environment credential accepted",
            "credential-done",
            MODEL,
        )),
    )])
    .await?;
    let environment = Environment::new(&server.base_url())?;
    let store = config_store(ConfigPaths::from_config_dir(&environment.home))?;
    let mut config = store.load()?;
    let mut model = ModelDefinition::compatible(MODEL);
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let mut account = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::deepseek::endpoint(Some(server.base_url())),
        vec![model],
    );
    account.bearer_token_env = Some("ANYWK_REQUIRED_TEST_TOKEN".into());
    config
        .models
        .accounts
        .insert(environment.account.clone(), account);
    store.save(&config)?;
    let before = std::fs::read(environment.home.join("config.toml"))?;
    let command = || {
        let mut command = environment.command();
        // Exercise a fresh process with no Secret Service, regardless of the host desktop.
        #[cfg(target_os = "linux")]
        command.env(
            "DBUS_SESSION_BUS_ADDRESS",
            format!(
                "unix:path={}",
                environment
                    .temporary
                    .path()
                    .join("no-session-bus")
                    .display()
            ),
        );
        command.env_remove("ANYWK_REQUIRED_TEST_TOKEN");
        command
    };
    let result = output(&mut command()).await?;
    assert_eq!(
        result.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let diagnostic = String::from_utf8_lossy(&result.stderr);
    assert!(
        diagnostic.contains("model account credential is unavailable"),
        "{diagnostic}"
    );
    assert!(result.stdout.is_empty());
    assert!(server.recorded().is_empty());
    let result =
        output(command().env("ANYWK_REQUIRED_TEST_TOKEN", "synthetic-secret-value")).await?;
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8(result.stdout)?,
        "environment credential accepted\n"
    );
    assert!(!String::from_utf8(result.stderr)?.contains("synthetic-secret-value"));
    assert_eq!(std::fs::read(environment.home.join("config.toml"))?, before);
    server.finish().await?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn acp_cli_uses_the_peer_with_missing_native_credentials() -> Result<()> {
    use pl_provider_fixture::{FixtureOptions, ModelCatalogControl};

    let server = FixtureServer::start_with_options(
        Vec::new(),
        FixtureOptions {
            model_catalog: Some(ModelCatalogControl::named("empty")?),
            ..FixtureOptions::default()
        },
    )
    .await?;
    // The compatible account is eligible for a real /models request without a key.
    const MISSING_TOKEN: &str = "ANYWK_REQUIRED_ACP_TEST_TOKEN";
    let native_id = AccountId::new(format!("cli-native-{}", uuid::Uuid::new_v4()))?;
    let environment =
        Environment::new_with_config(&format!("{}/openai", server.base_url()), |config| {
            let mut native = AccountConfig::from_explicit_models(
                pl_model::protocol::providers::deepseek::endpoint(Some(server.base_url())),
                vec![ModelDefinition::compatible(MODEL)],
            );
            native.bearer_token_env = Some(MISSING_TOKEN.into());
            config.models.accounts.insert(native_id.clone(), native);
            for route in config.mode_model_routes.values_mut() {
                route.account_id = native_id.clone();
            }
            Ok(())
        })?;
    let store = config_store(ConfigPaths::from_config_dir(&environment.home))?;
    let canonical = std::fs::read_to_string(store.paths().config_file())?;

    let root = environment.temporary.path();
    let mode = root.join("mode");
    environment.configure_acp_peer()?;
    let command = |subcommand: &str| {
        let mut command = environment.acp_command(subcommand);
        command.env_remove(MISSING_TOKEN);
        command
    };

    let calls = root.join("calls");
    let discovered = output(&mut command("acp-options")).await?;
    ensure!(
        discovered.status.success(),
        "{}",
        String::from_utf8_lossy(&discovered.stderr)
    );
    let options: serde_json::Value = serde_json::from_slice(&discovered.stdout)?;
    assert_eq!(options["configOptions"][0]["id"], "format");
    assert!(
        !std::fs::read_to_string(&calls)?
            .lines()
            .any(|method| method == "session/prompt")
    );

    let executed = output(command("exec-acp").args([
        "--prompt-file",
        "prompt.txt",
        "--config",
        "format=json",
        "--no-default-user-skills",
    ]))
    .await?;
    ensure!(
        executed.status.success(),
        "{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    assert_eq!(String::from_utf8(executed.stdout)?, "actual answer\n");
    let methods = std::fs::read_to_string(&calls)?;
    assert!(
        methods
            .lines()
            .any(|method| method == "session/set_config_option")
    );
    assert_eq!(
        methods
            .lines()
            .filter(|method| *method == "session/prompt")
            .count(),
        1
    );

    assert_eq!(
        std::fs::read_to_string(store.paths().config_file())?,
        canonical
    );
    let invalid = canonical.replace(
        &format!("account_id = \"{}\"", native_id),
        "account_id = \"missing-native\"",
    );
    assert_ne!(invalid, canonical);
    std::fs::write(store.paths().config_file(), invalid)?;
    let invalid = output(&mut command("acp-options")).await?;
    let diagnostic = String::from_utf8_lossy(&invalid.stderr);
    assert_eq!(invalid.status.code(), Some(2), "{diagnostic}");
    assert!(
        diagnostic.contains("model route references missing account: missing-native"),
        "{diagnostic}"
    );
    assert_eq!(std::fs::read_to_string(&calls)?, methods);

    std::fs::write(store.paths().config_file(), canonical)?;
    std::fs::write(&mode, "auth")?;
    let cached = output(&mut command("acp-options")).await?;
    assert!(cached.status.success());
    assert_eq!(cached.stdout, discovered.stdout);
    assert_eq!(std::fs::read_to_string(&calls)?, methods);

    // Rewriting the account definition invalidates the persisted configuration.
    environment.configure_acp_peer()?;
    std::fs::write(mode, "auth")?;
    let auth = output(&mut command("acp-options")).await?;
    let diagnostic = String::from_utf8_lossy(&auth.stderr);
    assert_eq!(auth.status.code(), Some(10), "{diagnostic}");
    assert!(auth.stdout.is_empty());
    assert!(diagnostic.contains("ACP 账号需要登录"), "{diagnostic}");
    assert!(
        diagnostic.contains("Use the official server login"),
        "{diagnostic}"
    );

    let catalogs = server.model_catalog_hits();
    assert!(catalogs.requests.is_empty(), "{catalogs:?}");
    assert!(server.recorded().is_empty());
    server.finish().await?;
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn acp_cli_opens_when_native_discovery_cache_requires_removed_authentication() -> Result<()> {
    use pl_model::protocol::discovery::ModelCatalogQuery;
    use pl_provider_fixture::{FixtureOptions, ModelCatalogControl};
    use pl_studio_runtime::{
        StudioHostKind, StudioModelCatalogSource, StudioRuntime, StudioRuntimeOptions,
    };

    const DISCOVERED_MODEL: &str = "fixture-model-old";
    let server = FixtureServer::start_with_options(
        Vec::new(),
        FixtureOptions {
            model_catalog: Some(ModelCatalogControl::named("a")?),
            ..FixtureOptions::default()
        },
    )
    .await?;
    let environment = Environment::new(&format!("{}/openai-second", server.base_url()))?;
    let store = config_store(ConfigPaths::from_config_dir(&environment.home))?;
    let mut config = store.load()?;
    let discovery_id = AccountId::new(format!("cli-discovery-{}", uuid::Uuid::new_v4()))?;
    let mut discovery = AccountConfig::from_explicit_models(
        pl_model::protocol::providers::openai::compatible_endpoint(
            "Discovery fixture",
            format!("{}/openai", server.base_url()),
        ),
        Vec::new(),
    );
    // This credential is confined to the loopback provider and the temporary profile.
    discovery.http_headers = Some(std::collections::HashMap::from([(
        "Authorization".into(),
        "Bearer fixture-discovery-credential".into(),
    )]));
    let authenticated = ModelCatalogQuery::for_account(&discovery)?;
    config
        .models
        .accounts
        .insert(discovery_id.clone(), discovery.clone());
    store.save(&config)?;

    let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
        studio_home: Some(environment.home.clone()),
        host: StudioHostKind::Test,
        ..StudioRuntimeOptions::desktop()
    })
    .await?;
    let updates = runtime.open_model_catalog_observation(Default::default());
    let seeded = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let frame = updates
                .next()
                .await?
                .context("model catalog observation ended")?;
            let Some(snapshot) = frame.value.state.value() else {
                continue;
            };
            let account = snapshot
                .accounts
                .iter()
                .find(|item| item.account_id == discovery_id.as_str())
                .context("discovery fixture account missing")?;
            for catalog in &snapshot.accounts {
                if let Some(error) = &catalog.model_catalog.error {
                    anyhow::bail!("{} discovery fixture failed: {error:?}", catalog.account_id);
                }
            }
            if snapshot
                .accounts
                .iter()
                .all(|catalog| catalog.model_catalog.source == StudioModelCatalogSource::Online)
            {
                ensure!(
                    account
                        .effective_models
                        .iter()
                        .any(|item| item.model_id == DISCOVERED_MODEL)
                );
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await;
    updates.close().await?;
    runtime.shutdown_runtime().await?;
    seeded??;
    let before = server.model_catalog_hits();
    assert_eq!(before.openai.hits, 1, "{before:?}");
    assert_eq!(before.openai_second.hits, 1, "{before:?}");

    discovery.http_headers = None;
    let unauthenticated = ModelCatalogQuery::for_account(&discovery)?;
    assert_ne!(authenticated.identity(), unauthenticated.identity());
    config
        .models
        .accounts
        .insert(discovery_id.clone(), discovery);
    for route in config.mode_model_routes.values_mut() {
        route.account_id = discovery_id.clone();
        route.model_id = DISCOVERED_MODEL.into();
    }
    store.save(&config)?;
    environment.configure_acp_peer()?;

    let result = output(&mut environment.acp_command("acp-options")).await?;
    ensure!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let options: serde_json::Value = serde_json::from_slice(&result.stdout)?;
    assert_eq!(options["configOptions"][0]["id"], "format");
    assert_eq!(server.model_catalog_hits(), before);
    assert!(server.recorded().is_empty());
    server.finish().await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn native_signals_cancel_the_same_runtime_and_release_its_lock() -> Result<()> {
    for (signal, expected) in [(libc::SIGINT, 130), (libc::SIGTERM, 143)] {
        let stage = ReplyStage::new();
        let server = FixtureServer::start(vec![Step::prompt(Protocol::ResponsesHttp, PROMPT, 0, stage.gated(vec![serde_json::json!({"type":"response.created","response":{"id":"signal","model":MODEL}})], Vec::new()))]).await?;
        let environment = Environment::new(&server.base_url())?;
        let child = RunningCommand::spawn(&mut environment.command())?;
        tokio::time::timeout(Duration::from_secs(60), stage.wait_reached()).await?;
        // SAFETY: kill takes only integer values, with no borrowed memory. This positive PID
        // belongs to the live child retained here; the signal is one of the two native constants.
        assert_eq!(unsafe { libc::kill(child.pid as i32, signal) }, 0);
        let result = tokio::time::timeout(Duration::from_secs(45), child.finish()).await??;
        assert_eq!(
            result.status.code(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(result.stdout.is_empty());
        let runtime = pl_studio_runtime::StudioRuntime::initialize(
            pl_studio_runtime::StudioRuntimeOptions::cli(Some(environment.home.clone())),
        )
        .await?;
        runtime.shutdown_runtime().await?;
        server.finish().await?;
    }
    Ok(())
}

#[tokio::test]
async fn export_dir_captures_root_child_skills_and_large_content_blobs() -> Result<()> {
    use pl_studio_run_export::{
        EventBodyV4, EventV4, ExecutionOutcome, ExportedBlobV4, ExportedContentV4, ResultV5,
        RunManifestV4,
    };
    use pl_studio_runtime::{
        ChatTerminalOutcome, HistoryEntityState,
        history::{HISTORY_PROTOCOL_VERSION, HistoryDemand},
    };

    const SKILL: &str = "cli-export-skill";
    const MARKER: &str = "CLI_EXPORT_SKILL_BODY";
    const READ_SKILL: &str = r#"
        local listing = tools.skills_list({query = args.skill})
        assert(listing.success and listing.count == 1)
        local selected = listing.skills[1].name
        local viewed = tools.skill_view({name = selected})
        assert(viewed.success)
        return {name = selected, content = viewed.content}
    "#;
    fn read_contents_manifest(
        root: &std::path::Path,
        manifest: &ExportedBlobV4,
    ) -> Result<Vec<ExportedContentV4>> {
        let bytes = std::fs::read(root.join(&manifest.path))?;
        ensure!(
            bytes.len() as u64 == manifest.byte_length,
            "contents manifest length mismatch"
        );
        ensure!(
            pl_studio_run_export::sha256_hex(&bytes) == manifest.sha256,
            "contents manifest hash mismatch"
        );
        String::from_utf8(bytes)?
            .lines()
            .map(|line| serde_json::from_str(line).map_err(Into::into))
            .collect()
    }
    let child_input = format!("child-export-input {}", "C".repeat(32 * 1024));
    let huge_answer = format!("root finished {}\n", "L".repeat(320 * 1024));

    let child_stage = ReplyStage::new();
    let root_stage = ReplyStage::new();
    let child = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            child_input.as_str(),
            0,
            native_tool(
                "discover_tools",
                "child-discover",
                json!({"op":"details","ids": ["skills_list", "skill_view"]}),
            ),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            "child-discover",
            r#""id":"skill_view""#,
            1,
            program("child-skill", READ_SKILL, json!({"skill": SKILL})),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            "child-skill",
            MARKER,
            2,
            child_stage.gated(
                vec![serde_json::json!({"type":"response.created","response":{"id":"child-done","model":MODEL}})],
                pl_provider_fixture::responses_text("child finished", "child-done", MODEL)
                    .into_iter()
                    .skip(1)
                    .collect(),
            ),
        ),
    ])
    .await?;

    let root = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            PROMPT,
            0,
            native_tool(
                "discover_tools",
                "root-discover",
                json!({"op":"details","ids": ["skills_list", "skill_view", "spawn_agent"]}),
            ),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            "root-discover",
            r#""id":"spawn_agent""#,
            1,
            program("root-skill", READ_SKILL, json!({"skill": SKILL})),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            "root-skill",
            MARKER,
            2,
            program(
                "spawn",
                "return tools.spawn_agent(args)",
                json!({
                    "profileId": "cli_child",
                    "taskSummary": "check child export",
                    "message": child_input
                }),
            ),
        ),
        // Gate on the spawn receipt; WakeLease keeps the parent Turn suspended automatically.
        Step::tool_output(
            Protocol::ResponsesHttp,
            "spawn",
            "agentId",
            3,
            root_stage.gated(
                vec![serde_json::json!({"type":"response.created","response":{"id":"root-done","model":MODEL}})],
                pl_provider_fixture::responses_text(&huge_answer, "root-done", MODEL)
                    .into_iter().skip(1).collect(),
            ),
        ),
        Step::agent_report(
            Protocol::ResponsesHttp,
            "child finished",
            4,
            Reply::Sse(pl_provider_fixture::responses_text(
                "noted",
                "root-after-child",
                MODEL,
            )),
        ),
    ])
    .await?;

    let environment = Environment::new(&root.base_url())?;
    let paths = ConfigPaths::from_config_dir(&environment.home);
    let store = config_store(paths.clone())?;
    let mut config = store.load()?;
    {
        let fixture_account = config
            .models
            .accounts
            .get_mut(&environment.account)
            .context("fixture account")?;
        let pl_model::config::AccountModelCatalogConfig::Explicit { models, .. } =
            &mut fixture_account.catalog
        else {
            anyhow::bail!("fixture account must use an explicit model catalog");
        };
        let model = models
            .iter_mut()
            .find(|model| model.base.slug == MODEL)
            .context("fixture model")?;
        model
            .base
            .fields
            .insert("context_window".into(), 512_000.into());
        model
            .base
            .fields
            .insert("max_context_window".into(), 512_000.into());
    }
    let child_id = AccountId::new(format!("cli-child-{}", uuid::Uuid::new_v4()))?;
    let mut account = config.models.accounts[&environment.account].clone();
    account.base_url = child.base_url();
    account.bearer_token_env = Some("ANYWK_TEST_ENV_TOKEN".into());
    config.models.accounts.insert(child_id.clone(), account);
    store.save(&config)?;
    pl_studio_runtime::config::save_user_agent_profile(
        &paths,
        "cli_child",
        &pl_studio_runtime::UserAgentProfile {
            enabled: true,
            display_name: "CLI Child".into(),
            description: "CLI child test".into(),
            when_to_use: "CLI child test".into(),
            binding: pl_studio_runtime::AgentBinding::Native(
                pl_studio_runtime::NativeAgentConfig {
                    route: Some(pl_studio_runtime::NewThreadModelRoute {
                        account_id: child_id.to_string(),
                        model_id: MODEL.into(),
                        effort: None,
                    }),
                    system_instructions: Some("Use the configured skill".into()),
                },
            ),
            workspace_mode: pl_studio_runtime::AgentWorkspaceMode::Directory,
        },
        &config,
        &Default::default(),
        &pl_studio_runtime::config::BuiltinAgentIds,
    )?;

    let collection = environment.temporary.path().join("evaluation-skills");
    let skill = collection.join(SKILL);
    std::fs::create_dir_all(&skill)?;
    let skill_document =
        format!("---\nname: {SKILL}\ndescription: CLI export test\n---\n{MARKER}\n");
    std::fs::write(skill.join("SKILL.md"), &skill_document)?;

    let export_dir = environment.temporary.path().join("export-run");
    let mut command = environment.command();
    command
        .args([
            "--skill-dir",
            "evaluation-skills",
            "--output-dir",
            "export-run",
        ])
        .env("ANYWK_TEST_ENV_TOKEN", "synthetic-secret-should-not-leak");
    let process = RunningCommand::spawn(&mut command)?.finish();
    tokio::pin!(process);
    for (name, stage, fixture) in [
        ("child", &child_stage, &child),
        ("root", &root_stage, &root),
    ] {
        tokio::select! {
            reached = tokio::time::timeout(Duration::from_secs(60), stage.wait_reached()) => {
                reached.with_context(|| format!(
                    "{name} export reply did not reach its gate: {:?}", fixture.live_status()
                ))?;
            }
            exited = &mut process => {
                let output = exited?;
                anyhow::bail!(
                    "CLI exited before the {name} export reply reached its gate ({}). Root fixture: {:?}, rejection: {:?}. Child fixture: {:?}, rejection: {:?}. stderr: {}",
                    output.status,
                    root.live_status(),
                    root.recorded().into_iter().find_map(|request| request.diagnostic),
                    child.live_status(),
                    child.recorded().into_iter().find_map(|request| request.diagnostic),
                    String::from_utf8_lossy(&output.stderr),
                );
            }
        }
    }
    child_stage.release();
    root_stage.release();
    let result = tokio::time::timeout(Duration::from_secs(90), process).await??;
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8(result.stdout)?,
        format!("noted\n{huge_answer}\n")
    );

    let root_requests = root.finish().await?;
    let child_requests = child.finish().await?;
    for (requests, program_call, expected_bindings) in [
        (
            &root_requests,
            "root-skill",
            &["skills_list", "skill_view", "spawn_agent"][..],
        ),
        (
            &child_requests,
            "child-skill",
            &["skills_list", "skill_view"][..],
        ),
    ] {
        assert_native_model_tools(requests);
        let (request, result) = requests
            .iter()
            .find_map(|request| {
                let result = observed_tool_output(&request.body, program_call)?;
                Some((request, result))
            })
            .with_context(|| format!("{program_call} must deliver its terminal result"))?;
        let result: Value = serde_json::from_str(&result)?;
        assert_eq!(result["name"], SKILL, "{program_call}");
        assert_eq!(
            result["content"].as_str(),
            Some(skill_document.as_str()),
            "{program_call}"
        );
        let bindings = pl_provider_fixture::callable_tool_names(&request.body);
        for binding in expected_bindings {
            assert!(
                bindings.iter().any(|name| name == binding),
                "{binding} must be discovered"
            );
        }
    }
    assert!(
        !skill.join(".usage.json").exists(),
        "External reads cannot update usage in the collection"
    );

    // Verify no leftover temp files remain in export_dir or contents/.
    for entry in std::fs::read_dir(&export_dir)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(
            !name.starts_with('.'),
            "unexpected leftover temp file {name}"
        );
    }
    for entry in std::fs::read_dir(export_dir.join("contents"))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        assert!(
            name.ends_with(".bin"),
            "unexpected file in contents/: {name}"
        );
    }

    let run_bytes = std::fs::read(export_dir.join("run.json"))?;
    let manifest: RunManifestV4 = serde_json::from_slice(&run_bytes)?;
    let manifest_sha = pl_studio_run_export::sha256_hex(&run_bytes);
    let manifest_text = String::from_utf8(run_bytes)?;
    assert!(!manifest_text.contains("synthetic-secret-should-not-leak"));
    assert!(
        manifest
            .config_inputs
            .iter()
            .all(|entry| entry.redacted_summary.is_none())
    );
    uuid::Uuid::parse_str(&manifest.run_id)?;
    assert_eq!(manifest.schema_version, 4);
    assert_eq!(manifest.export_schema.result, 5);

    let events_bytes = std::fs::read(export_dir.join("events.jsonl"))?;
    let events_sha = pl_studio_run_export::sha256_hex(&events_bytes);
    let events_text = String::from_utf8(events_bytes)?;
    let events: Vec<EventV4> = events_text
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<_>, _>>()?;
    assert!(!events.is_empty());

    let mut seen_agents = 0usize;
    let mut seen_skills = false;
    let mut seen_inference = 0usize;
    let mut seen_large_blob = false;
    let mut sealed_threads = 0usize;
    let mut seen_run_sealed = false;
    let mut seen_child_spawn = false;
    let mut child_history_input = None;
    let mut seen_root_input = false;
    let mut seen_spawn_completion = false;

    let spawn_call = events
        .iter()
        .find_map(|event| match &event.body {
            EventBodyV4::Completion { atom, .. } => atom
                .tool
                .as_ref()
                .filter(|tool| tool.name == "spawn_agent")
                .map(|tool| tool.call_id.clone()),
            _ => None,
        })
        .context("canonical nested spawn call")?;
    assert_ne!(spawn_call, "spawn", "spawn has its own nested identity");
    let (child_thread, parent_thread, child_agent) = events
        .iter()
        .find_map(|event| match &event.body {
            EventBodyV4::AgentRegistered {
                agent_id,
                thread_id,
                parent_thread_id: Some(parent_thread),
                parent_agent_id: Some(_),
                spawn_tool_call_id: Some(call),
                ..
            } if call == &spawn_call => Some((thread_id, parent_thread, agent_id)),
            _ => None,
        })
        .context("registered child and its direct parent")?;
    let spawn_result = root_requests
        .iter()
        .find_map(|request| observed_tool_output(&request.body, "spawn"))
        .context("missing parent Program's spawn result")?;
    let spawn_result: Value = serde_json::from_str(&spawn_result)?;
    assert_eq!(spawn_result["agentId"].as_str(), Some(child_agent.as_str()));
    assert_eq!(spawn_result["messageAccepted"], true);

    for (idx, ev) in events.iter().enumerate() {
        assert_eq!(ev.event_seq, idx as u64 + 1);
        assert_eq!(ev.run_id, manifest.run_id);
        match &ev.body {
            EventBodyV4::RunStarted {
                manifest_sha256, ..
            } => {
                assert_eq!(manifest_sha256, &manifest_sha);
            }
            EventBodyV4::AgentRegistered {
                parent_agent_id,
                spawn_tool_call_id,
                ..
            } => {
                seen_agents += 1;
                if parent_agent_id.is_some() {
                    assert_eq!(spawn_tool_call_id.as_deref(), Some(spawn_call.as_str()));
                    seen_child_spawn = true;
                }
            }
            EventBodyV4::SkillsDiscovered {
                winners, complete, ..
            } => {
                assert!(*complete);
                if winners.iter().any(|w| w.name == SKILL) {
                    seen_skills = true;
                }
            }
            EventBodyV4::InferenceFinished { .. } => seen_inference += 1,
            EventBodyV4::Completion {
                header,
                atom,
                payload,
                contents_manifest,
            } => {
                let contents = read_contents_manifest(&export_dir, contents_manifest)?;
                let p_bytes = std::fs::read(export_dir.join(&payload.path))?;
                let document: Value = serde_json::from_slice(&p_bytes)?;
                let is_child_input = ev.thread_id.as_ref() == Some(child_thread)
                    && matches!(
                        header.event.source,
                        Some(pl_studio_runtime::ChatSourceId::InboxMessage { .. })
                    );
                if is_child_input {
                    assert_eq!(atom.entity_kind, pl_studio_runtime::ChatAtomKind::Text);
                    assert_eq!(
                        atom.text_channel,
                        Some(pl_studio_runtime::ThreadTextChannel::ParentAgent)
                    );
                    let body = contents
                        .iter()
                        .find(|content| content.json_pointer == "/text")
                        .context("child input history reference must have an exported body")?;
                    assert_eq!(body.role, Some(pl_studio_runtime::ChatContentRole::Body));
                    assert_eq!(document["text"], serde_json::to_value(&body.resource_ref)?);
                    assert_eq!(
                        std::fs::read(export_dir.join(&body.path))?,
                        child_input.as_bytes()
                    );
                    child_history_input = Some((
                        ev.source
                            .history_event_id
                            .clone()
                            .context("child input event identity")?,
                        p_bytes.clone(),
                        body.resource_ref.clone(),
                    ));
                }
                if !is_child_input && atom.entity_kind == pl_studio_runtime::ChatAtomKind::Text {
                    assert!(
                        !document["text"]
                            .as_str()
                            .is_some_and(|text| text.contains(child_input.as_str())),
                        "child task body must not be exported as model output or in another thread"
                    );
                }
                if ev.thread_id.as_ref() == Some(parent_thread)
                    && atom.text_channel == Some(pl_studio_runtime::ThreadTextChannel::User)
                {
                    assert_eq!(document["text"].as_str(), Some(PROMPT));
                    assert!(
                        contents
                            .iter()
                            .all(|content| content.json_pointer != "/text")
                    );
                    seen_root_input = true;
                }
                if ev.thread_id.as_ref() == Some(parent_thread)
                    && let Some(tool) = &atom.tool
                    && atom.state
                        == (HistoryEntityState::KnownTerminal {
                            outcome: ChatTerminalOutcome::Completed,
                        })
                {
                    seen_spawn_completion |=
                        tool.name == "spawn_agent" && tool.call_id == spawn_call;
                }
                assert_eq!(p_bytes.len() as u64, payload.byte_length);
                assert_eq!(pl_studio_run_export::sha256_hex(&p_bytes), payload.sha256);
                for content in contents {
                    let c_bytes = std::fs::read(export_dir.join(&content.path))?;
                    assert_eq!(c_bytes.len() as u64, content.byte_length);
                    assert_eq!(pl_studio_run_export::sha256_hex(&c_bytes), content.sha256);

                    if !is_child_input
                        && atom.entity_kind == pl_studio_runtime::ChatAtomKind::Text
                        && content.json_pointer == "/text"
                    {
                        assert!(
                            !String::from_utf8_lossy(&c_bytes).contains(child_input.as_str()),
                            "externalized child task body must not be exported as model output or in another thread"
                        );
                    }
                    if content.byte_length > 256 * 1024 {
                        assert_eq!(c_bytes, huge_answer.as_bytes());
                        assert_eq!(content.resource_ref.byte_len(), content.byte_length);
                        assert_eq!(
                            document.pointer(&content.json_pointer),
                            Some(&serde_json::to_value(&content.resource_ref)?),
                            "externalized content must refer to the same resource as its canonical slot"
                        );
                        seen_large_blob |= ev.thread_id.as_ref() == Some(parent_thread)
                            && content.role == Some(pl_studio_runtime::ChatContentRole::Body);
                    }
                }
            }
            EventBodyV4::ExecutionLifecycle { facts } => {
                assert!(!facts.is_empty());
                for fact in facts {
                    assert!(!fact.event_id.is_empty());
                    assert!(!fact.head.entity_id.is_empty());
                    assert!(fact.occurred_at.is_none_or(|at| at > 0));
                }
            }
            EventBodyV4::ThreadSealed { .. } => sealed_threads += 1,
            EventBodyV4::RunSealed {
                reconciled,
                reconcile_error,
                trace_complete,
                members,
                ..
            } => {
                assert!(
                    *reconciled,
                    "ledger reconciliation failed: {reconcile_error:?}"
                );
                assert!(*trace_complete);
                assert!(members.len() >= 2);
                seen_run_sealed = true;
            }
        }
    }
    assert!(seen_agents >= 2, "expected root + child agents");
    assert!(seen_child_spawn, "expected child spawnToolCallId");
    assert!(
        child_history_input.is_some(),
        "expected original parent-to-child input; completions={:?}",
        events
            .iter()
            .filter_map(|event| match &event.body {
                EventBodyV4::Completion { header, atom, .. } =>
                    Some((&event.thread_id, &header.event.source, &atom.text_channel)),
                _ => None,
            })
            .collect::<Vec<_>>()
    );
    assert!(seen_root_input, "expected original inline user input");
    let (child_event_id, exported_payload, child_body) =
        child_history_input.context("child input history")?;
    let runtime = pl_studio_runtime::StudioRuntime::initialize(
        pl_studio_runtime::StudioRuntimeOptions::cli(Some(environment.home.clone())),
    )
    .await?;
    let committed = async {
        let child_thread = child_thread.as_str();
        let reader = runtime
            .sessions()
            .open_history_reader(child_thread, HISTORY_PROTOCOL_VERSION)
            .await?;
        let event = reader
            .read_event(
                child_event_id,
                HistoryDemand {
                    max_rows: 1,
                    max_bytes: 1024 * 1024,
                },
            )
            .await;
        reader.close().await;
        let event = event?;
        let body = runtime
            .read_resource_window(child_thread, child_body.id(), 0, 64 * 1024)
            .await?;
        Ok::<_, anyhow::Error>((event, body))
    }
    .await;
    runtime.shutdown_runtime().await?;
    let (committed, body) = committed?;
    assert!(matches!(
        committed.source,
        Some(pl_studio_runtime::ChatSourceId::InboxMessage { .. })
    ));
    assert_eq!(committed.payload_json.as_bytes(), exported_payload);
    assert_eq!(body.text.as_deref(), Some(child_input.as_str()));
    assert_eq!(body.total_bytes, child_body.byte_len());
    assert!(body.eof);
    assert!(
        seen_spawn_completion,
        "expected the completed nested spawn observation"
    );
    assert!(seen_skills, "expected explicit skill provenance");
    assert!(seen_inference >= 4, "expected root + child inferences");
    assert!(
        seen_large_blob,
        "expected >256KiB streamed blob in contents/"
    );
    assert!(sealed_threads >= 2);
    assert!(seen_run_sealed);

    let result_doc: ResultV5 =
        serde_json::from_slice(&std::fs::read(export_dir.join("result.json"))?)?;
    assert_eq!(
        result_doc.execution_outcome,
        Some(ExecutionOutcome::Completed)
    );
    assert_eq!(result_doc.exit_code, 0);
    assert!(result_doc.trace_complete);
    assert!(result_doc.trace.sealed);
    assert_eq!(
        result_doc.trace.events_sha256.as_deref(),
        Some(events_sha.as_str())
    );
    assert_eq!(result_doc.trace.event_count, events.len() as u64);
    assert_eq!(
        result_doc.shutdown.outcome,
        pl_studio_runtime::StudioShutdownOutcome::Clean
    );
    let usage = result_doc.usage.as_ref().context("expected usage")?;
    assert!(usage.by_thread.len() >= 2);
    assert!(!usage.by_model.is_empty());

    Ok(())
}

#[tokio::test]
async fn export_keeps_exit_zero_when_provider_omits_usage_or_pricing() -> Result<()> {
    use pl_studio_run_export::{ExecutionOutcome, ResultV5};

    let no_usage_sse = Reply::Sse(vec![
        serde_json::json!({"type":"response.created","response":{"id":"no-usage","model":MODEL}}),
        serde_json::json!({"type":"response.output_item.added","item":{"id":"m1","type":"message","role":"assistant","content":[]}}),
        serde_json::json!({"type":"response.output_text.delta","item_id":"m1","delta":"unreported ok"}),
        serde_json::json!({"type":"response.output_item.done","item":{"id":"m1","type":"message","role":"assistant","content":[{"type":"output_text","text":"unreported ok"}]}}),
        serde_json::json!({"type":"response.completed","response":{"id":"no-usage","model":MODEL,"output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"unreported ok"}]}]}}),
    ]);
    let server = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        PROMPT,
        0,
        no_usage_sse,
    )])
    .await?;
    let environment = Environment::new(&server.base_url())?;
    let export_dir = environment.temporary.path().join("export-unreported");
    let res = output(
        environment
            .command()
            .args(["--output-dir", export_dir.to_str().unwrap()]),
    )
    .await?;
    assert_eq!(
        res.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&res.stderr)
    );
    assert_eq!(String::from_utf8(res.stdout)?, "unreported ok\n");

    let result_doc: ResultV5 =
        serde_json::from_slice(&std::fs::read(export_dir.join("result.json"))?)?;
    assert_eq!(
        result_doc.execution_outcome,
        Some(ExecutionOutcome::Completed)
    );
    assert_eq!(result_doc.exit_code, 0);
    assert!(result_doc.trace_complete);
    assert!(result_doc.trace.sealed);
    assert!(!result_doc.usage_complete);
    assert!(!result_doc.cost_complete);
    let usage = result_doc.usage.as_ref().context("usage present")?;
    assert!(usage.has_unknown_values);
    assert_eq!(usage.totals.input_tokens, None);
    for dimension in [&usage.costs.standard, &usage.costs.actual] {
        assert!(dimension.incomplete);
        assert!(dimension.estimated_costs.is_empty());
        assert!(dimension.confirmed_costs.is_empty());
        assert_eq!(dimension.zero_calls, 0);
    }

    server.finish().await?;
    Ok(())
}

#[tokio::test]
async fn export_preflight_rejects_bad_output_dir_without_modifying_files() -> Result<()> {
    let server = FixtureServer::start(Vec::new()).await?;
    let environment = Environment::new(&server.base_url())?;

    // 1. Non-empty directory
    let non_empty = environment.temporary.path().join("non-empty-out");
    std::fs::create_dir_all(&non_empty)?;
    std::fs::write(non_empty.join("keep.txt"), b"do-not-touch")?;
    let r1 = output(
        environment
            .command()
            .args(["--output-dir", non_empty.to_str().unwrap()]),
    )
    .await?;
    assert_eq!(r1.status.code(), Some(2));
    assert_eq!(std::fs::read(non_empty.join("keep.txt"))?, b"do-not-touch");
    assert!(!non_empty.join("run.json").exists());

    // 2. Existing regular file
    let existing_file = environment.temporary.path().join("file-out");
    std::fs::write(&existing_file, b"file-content")?;
    let r2 = output(
        environment
            .command()
            .args(["--output-dir", existing_file.to_str().unwrap()]),
    )
    .await?;
    assert_eq!(r2.status.code(), Some(2));
    assert_eq!(std::fs::read(&existing_file)?, b"file-content");

    // 3. Symlink directory (Unix)
    #[cfg(unix)]
    {
        let target = environment.temporary.path().join("sym-target");
        std::fs::create_dir_all(&target)?;
        let link = environment.temporary.path().join("sym-out");
        std::os::unix::fs::symlink(&target, &link)?;
        let r3 = output(
            environment
                .command()
                .args(["--output-dir", link.to_str().unwrap()]),
        )
        .await?;
        assert_eq!(r3.status.code(), Some(2));
        assert!(std::fs::read_dir(&target)?.next().is_none());
    }

    assert!(server.recorded().is_empty());
    server.finish().await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn export_records_startup_failure_and_sigterm_partial_run() -> Result<()> {
    use pl_studio_run_export::{CoverageStatus, ExecutionErrorStage, ExecutionOutcome, ResultV5};

    // 1. Corrupt config.toml triggers StartupFailed(2) while still writing run.json + result.json.
    let server = FixtureServer::start(Vec::new()).await?;
    let env_bad = Environment::new(&server.base_url())?;
    std::fs::write(
        env_bad.home.join("config.toml"),
        b"schema_version = 999999\n",
    )?;
    let out_bad = env_bad.temporary.path().join("export-startup-fail");
    let r_bad = output(
        env_bad
            .command()
            .args(["--output-dir", out_bad.to_str().unwrap()]),
    )
    .await?;
    assert_eq!(r_bad.status.code(), Some(2));
    assert!(out_bad.join("run.json").exists());
    let res_bad: ResultV5 = serde_json::from_slice(&std::fs::read(out_bad.join("result.json"))?)?;
    assert_eq!(res_bad.execution_outcome, None);
    assert_eq!(
        res_bad.execution_error.as_ref().map(|error| error.stage),
        Some(ExecutionErrorStage::Startup)
    );
    assert_eq!(res_bad.settlement.status, CoverageStatus::NotApplicable);
    assert_eq!(res_bad.artifacts.status, CoverageStatus::NotApplicable);
    assert_eq!(res_bad.exit_code, 2);
    assert!(!res_bad.trace_complete);
    assert!(!res_bad.trace.sealed);
    server.finish().await?;

    // 2. SIGTERM mid-turn produces clean shutdown + cancelled result.json (exit 143).
    let stage = ReplyStage::new();
    let server2 = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        PROMPT,
        0,
        stage.gated(
            vec![serde_json::json!({"type":"response.created","response":{"id":"sigterm-export","model":MODEL}})],
            Vec::new(),
        ),
    )])
    .await?;
    let env_sig = Environment::new(&server2.base_url())?;
    let out_sig = env_sig.temporary.path().join("export-sigterm");
    let child = RunningCommand::spawn(
        env_sig
            .command()
            .args(["--output-dir", out_sig.to_str().unwrap()]),
    )?;
    tokio::time::timeout(Duration::from_secs(60), stage.wait_reached()).await?;
    assert_eq!(unsafe { libc::kill(child.pid as i32, libc::SIGTERM) }, 0);
    let r_sig = tokio::time::timeout(Duration::from_secs(45), child.finish()).await??;
    assert_eq!(
        r_sig.status.code(),
        Some(143),
        "{}",
        String::from_utf8_lossy(&r_sig.stderr)
    );
    assert!(out_sig.join("run.json").exists());
    assert!(out_sig.join("events.jsonl").exists());
    let res_sig: ResultV5 = serde_json::from_slice(&std::fs::read(out_sig.join("result.json"))?)?;
    assert_eq!(res_sig.execution_outcome, Some(ExecutionOutcome::Cancelled));
    assert_eq!(res_sig.exit_code, 143);
    assert_eq!(
        res_sig.shutdown.outcome,
        pl_studio_runtime::StudioShutdownOutcome::Clean
    );
    server2.finish().await?;
    Ok(())
}

#[tokio::test]
async fn keep_builtin_resources_preserve_uses_disk_edits_and_refresh_restores_builtin() -> Result<()>
{
    const SENTINEL: &str = "PRESERVE_DISK_SENTINEL_848";
    let server = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            PROMPT,
            0,
            Reply::Sse(pl_provider_fixture::responses_text(
                "refresh initial ok",
                "refresh-1",
                MODEL,
            )),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            PROMPT,
            1,
            Reply::Sse(pl_provider_fixture::responses_text(
                "preserve edit ok",
                "preserve-2",
                MODEL,
            )),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            PROMPT,
            2,
            Reply::Sse(pl_provider_fixture::responses_text(
                "refresh restored ok",
                "refresh-3",
                MODEL,
            )),
        ),
    ])
    .await?;
    let temporary = tempfile::tempdir()?;
    let home = temporary.path().join("studio-home");
    let cwd = temporary.path().join("workspace");
    std::fs::create_dir_all(&home)?;
    std::fs::create_dir_all(&cwd)?;

    // 1. Initial normal Refresh run publishes builtin resources to disk.
    let first = output(&mut direct_command(&home, &cwd, &server.base_url())).await?;
    ensure!(
        first.status.success(),
        "initial refresh exec failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let system_doc = home
        .join("studio")
        .join("builtin")
        .join("instructions")
        .join("system")
        .join("SKILL.md");
    ensure!(
        system_doc.is_file(),
        "expected builtin instruction doc at {}",
        system_doc.display()
    );

    // 2. Edit the published instruction doc on disk and restart with --keep-builtin-resources.
    let original_doc = std::fs::read_to_string(&system_doc)?;
    ensure!(!original_doc.contains(SENTINEL));
    std::fs::write(&system_doc, format!("{original_doc}\n{SENTINEL}\n"))?;

    let mut preserve_cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_anywk"));
    preserve_cmd
        .current_dir(&cwd)
        .args([
            "exec",
            "--no-user-config",
            "--no-default-user-skills",
            "--keep-builtin-resources",
            "--api",
            "responses",
            "--model",
            MODEL,
            "--base-url",
            &server.base_url(),
            "--studio-home",
        ])
        .arg(&home)
        .arg(PROMPT)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let second = output(&mut preserve_cmd).await?;
    ensure!(
        second.status.success(),
        "preserve exec failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let after_preserve_disk = std::fs::read_to_string(&system_doc)?;
    ensure!(
        after_preserve_disk.contains(SENTINEL),
        "Preserve startup must not overwrite edited builtin instruction doc"
    );

    // 3. Normal Refresh startup restores the embedded builtin resource and clears disk edits.
    let third = output(&mut direct_command(&home, &cwd, &server.base_url())).await?;
    ensure!(
        third.status.success(),
        "restoring refresh exec failed: {}",
        String::from_utf8_lossy(&third.stderr)
    );
    let restored_disk = std::fs::read_to_string(&system_doc)?;
    ensure!(
        !restored_disk.contains(SENTINEL),
        "Normal Refresh startup must restore embedded builtin instruction doc"
    );

    let recorded = server.recorded();
    ensure!(
        recorded.len() == 3,
        "expected 3 outbound requests, got {}",
        recorded.len()
    );
    let req0 = recorded[0].body.to_string();
    let req1 = recorded[1].body.to_string();
    let req2 = recorded[2].body.to_string();
    ensure!(
        !req0.contains(SENTINEL),
        "initial refresh request must not contain sentinel"
    );
    ensure!(
        req1.contains(SENTINEL),
        "Preserve request must carry disk-edited instruction marker without recompiling"
    );
    ensure!(
        !req2.contains(SENTINEL),
        "post-refresh request must no longer contain disk-edited sentinel"
    );

    server.finish().await?;
    Ok(())
}

async fn native_agent_once_fixture(
    timeout: u32,
    children: Vec<Reply>,
    marker: &str,
) -> Result<String> {
    let question = "Locate the public entry point in entry.rs";
    let mut task = format!(
        "{question}\n\nOne-shot investigation, at most {timeout} seconds including setup. Use known targets directly. Include any necessary validation in the same pass. Once the check succeeds, report immediately without rereading unless a concrete discrepancy or explicit requirement calls for it. Put the requested result in summary, brief evidence in findings, and uncertainty in unverified. Do not modify the workspace."
    );
    let mut handoff = pl_tool::collaboration::handoff::AgentHandoff::default();
    handoff.require_findings();
    handoff.append_to(&mut task)?;
    let program_source = if children.len() == 1 {
        // The fixture matches a successful program output. Catch the expected tool failure
        // so it can verify the timeout reason in the same model turn.
        "local ok, err = pcall(tools.agent_once, args); assert(not ok); return err.message"
    } else {
        "local ask = function() return tools.agent_once(args) end; return parallel({ask, ask})"
    };
    let mut steps = vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            PROMPT,
            0,
            native_tool(
                "discover_tools",
                "discover-once",
                json!({"op":"details","ids":["agent_once"]}),
            ),
        ),
        Step::tool_output(
            Protocol::ResponsesHttp,
            "discover-once",
            r#""id":"agent_once""#,
            1,
            program(
                "once",
                program_source,
                json!({"task":question,"timeoutSeconds":timeout}),
            ),
        ),
    ];
    for reply in children {
        steps.push(Step::prompt(
            Protocol::ResponsesHttp,
            task.clone(),
            steps.len(),
            reply,
        ));
    }
    let parent = steps.len();
    steps.push(Step::tool_output(
        Protocol::ResponsesHttp,
        "once",
        marker,
        parent,
        Reply::Sse(pl_provider_fixture::responses_text(
            "parent done",
            "parent-done",
            MODEL,
        )),
    ));
    let server = FixtureServer::start(steps).await?;
    let temporary = tempfile::tempdir()?;
    std::fs::write(temporary.path().join("entry.rs"), "private_file_body")?;
    let home = temporary.path().join("profile");
    std::fs::create_dir(&home)?;
    let result = output(
        direct_command(&home, temporary.path(), &server.base_url())
            .args(["--api-key-env", "ANYWK_DIRECT_TEST_KEY"])
            .env("ANYWK_DIRECT_TEST_KEY", "one-run-synthetic-secret"),
    )
    .await?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8(result.stdout)?, "parent done\n");
    let requests = server.finish().await?;
    for child in &requests[2..parent] {
        let body = child.body.to_string();
        assert!(body.contains("Existing workspace targets at task start"));
        assert!(body.contains("mtimeMs"));
        assert!(!body.contains("private_file_body"));
    }
    // No extra parent turn or inline Inbox copy after consuming the direct result.
    assert_eq!(requests.len(), parent + 1);
    assert!(
        !requests[parent].body["input"]
            .to_string()
            .contains("reportRef=studio.child.v2.")
    );
    observed_tool_output(&requests[parent].body, "once").context("direct result")
}

#[tokio::test]
async fn native_agent_once_parallel_returns_each_report_once_without_an_inbox_turn() -> Result<()> {
    let stages = [ReplyStage::new(), ReplyStage::new()];
    let scenario = native_agent_once_fixture(
        20,
        ["ENTRY_REPORT_A", "ENTRY_REPORT_B"]
            .into_iter()
            .zip(&stages)
            .map(|(id, stage)| {
                stage.gated(
                    vec![],
                    pl_provider_fixture::responses_text(
                        &json!({"summary":id,"findings":[],"unverified":[]}).to_string(),
                        id,
                        MODEL,
                    ),
                )
            })
            .collect(),
        "ENTRY_REPORT",
    );
    // Neither child can finish until both requests have reached the provider.
    let barrier = async {
        let reached = tokio::time::timeout(Duration::from_secs(10), async {
            for stage in &stages {
                stage.wait_reached().await;
            }
        })
        .await;
        for stage in &stages {
            stage.release();
        }
        reached.context("agent_once requests did not overlap")
    };
    let (output, overlap) = tokio::join!(scenario, barrier);
    overlap?;
    let output = output?;
    let value: Value = serde_json::from_str(&output)?;
    let answers = value.as_array().context("parallel results")?;
    assert_eq!(answers.len(), 2);
    let mut summaries = Vec::new();
    for answer in answers {
        assert_eq!(answer["completed"], true);
        assert_eq!(answer["report"]["structured"], true);
        summaries.push(answer["report"]["summary"].as_str().context("summary")?);
    }
    summaries.sort_unstable();
    assert_eq!(summaries, ["ENTRY_REPORT_A", "ENTRY_REPORT_B"]);
    for key in ["agentId", "reportRef"] {
        assert!(
            answers
                .iter()
                .all(|answer| answer[key].as_str().is_some_and(|s| !s.is_empty()))
        );
        assert_ne!(answers[0][key], answers[1][key]);
    }
    Ok(())
}

#[tokio::test]
async fn native_agent_once_deadline_joins_a_stalled_child_without_an_inbox_turn() -> Result<()> {
    let reply = Reply::HangingSse(vec![json!({
        "type":"response.created",
        "response":{"id":"child-stalled","model":MODEL}
    })]);
    native_agent_once_fixture(3, vec![reply], "agent_once exceeded").await?;
    Ok(())
}
