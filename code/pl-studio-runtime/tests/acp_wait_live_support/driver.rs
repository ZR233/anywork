//! Opt-in acceptance driver built only on the public Studio API.
//!
//! The driver opens a real Studio runtime against an isolated home, opens one
//! ACP session per scenario run, submits the fixed prompt, observes the public
//! session events and closes the session again. It never reads credentials and
//! never logs tokens, raw tool responses or private session libraries.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use pl_studio_runtime::acp_schema::{ContentBlock, SessionUpdate, TextContent};
use pl_studio_runtime::{
    AcpAccountUpdate, AcpEntryChange, AcpEntryKind, AcpOpenIntent, AcpSessionEvent, HostMcpSource,
    OpenAcpSessionRequest, StudioHostKind, StudioRuntime, StudioRuntimeOptions,
    UpdateAcpAccountRequest,
};

use super::config::{Backend, LiveConfig};
use super::metrics::{HostMcpCalls, RunRecord};
use super::scenario::Scenario;

/// The deterministic peer shipped with this test target.
pub const PEER: &str = include_str!("acp_live_peer.py");

/// A missing account or a missing client is a skip with a reason, never a pass.
pub enum Startup {
    Ready(Box<Driver>),
    Skipped(String),
}

pub struct Driver {
    pub config: LiveConfig,
    pub runtime: StudioRuntime,
    pub peer_root: Option<PathBuf>,
    pub account_revision: u64,
    pub candidate_sha: Option<String>,
}

impl Driver {
    pub async fn start(config: LiveConfig) -> Result<Startup> {
        std::fs::create_dir_all(&config.artifacts).with_context(|| {
            format!("create artifacts directory {}", config.artifacts.display())
        })?;
        let peer_root = match config.backend {
            Backend::Fixture => Some(prepare_peer(&config)?),
            Backend::Live => None,
        };
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            studio_home: Some(config.studio_home.clone()),
            host: StudioHostKind::Test,
            host_mcp_source: HostMcpSource::External,
            ..StudioRuntimeOptions::desktop()
        })
        .await
        .context("initialize the isolated Studio runtime")?;
        let account_revision = match config.backend {
            Backend::Fixture => {
                register_fixture_account(&runtime, &config, peer_root.as_ref()).await?
            }
            Backend::Live => match live_account_revision(&runtime, &config)? {
                Some(revision) => revision,
                None => {
                    runtime.shutdown_runtime().await.ok();
                    return Ok(Startup::Skipped(format!(
                        "account {} is not configured in the isolated home {}",
                        config.account_id,
                        config.studio_home.display()
                    )));
                }
            },
        };
        Ok(Startup::Ready(Box::new(Self {
            config,
            runtime,
            peer_root,
            account_revision,
            candidate_sha: git_sha(),
        })))
    }

    /// Runs one scenario once in a fresh session with a fresh synthetic project.
    pub async fn run_once(&self, scenario: &Scenario, repeat: usize) -> Result<RunRecord> {
        let mut record = RunRecord::new(
            &self.config.variant,
            self.config.backend.label(),
            scenario.id,
            repeat,
        );
        record.candidate_sha = self.candidate_sha.clone();
        record.baseline_sha = self.config.baseline_sha.clone();
        record.model_configured = self.config.model_configured.clone();
        let started = Instant::now();
        let project = match ProjectFixture::create(&self.config.artifacts, scenario, repeat) {
            Ok(project) => project,
            Err(error) => {
                record.assertion = "fail".to_string();
                record.assertion_detail = error.to_string();
                record.exit_reason = "project setup failed".to_string();
                record.wall_ms = started.elapsed().as_millis() as u64;
                return Ok(record);
            }
        };
        let call_log_offset = self.peer_call_log_len();
        let outcome = self.run_session(scenario, &project, &mut record).await;
        record.wall_ms = started.elapsed().as_millis() as u64;
        if let Err(error) = outcome {
            record.assertion = "fail".to_string();
            record.assertion_detail = error.to_string();
            record.exit_reason = "harness error".to_string();
        }
        self.apply_call_log(&mut record, call_log_offset);
        record.cleanup = self.cleanup(&project);
        Ok(record)
    }

    async fn run_session(
        &self,
        scenario: &Scenario,
        project: &ProjectFixture,
        record: &mut RunRecord,
    ) -> Result<()> {
        let workspace = self
            .runtime
            .open_project(project.path())
            .await
            .context("open the synthetic project")?;
        let mut open = self
            .runtime
            .open_acp_session(OpenAcpSessionRequest {
                account_id: self.config.account_id.clone(),
                expected_connection_revision: self.account_revision,
                workspace_id: workspace.id.clone(),
                thread_id: None,
                intent: AcpOpenIntent::New,
            })
            .await
            .map_err(|error| anyhow::anyhow!("open the ACP session: {error:?}"))?;
        let mut observation = open
            .observation
            .take()
            .context("the ACP session exposes no observation")?;
        let ready = tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                match observation.recv().await {
                    Some(AcpSessionEvent::Ready { .. }) => return Ok::<_, anyhow::Error>(()),
                    Some(AcpSessionEvent::Failed { error }) => {
                        bail!("the ACP session failed before it was ready: {error:?}")
                    }
                    Some(_) => {}
                    None => bail!("the ACP observation ended before the session was ready"),
                }
            }
        })
        .await;
        if let Err(error) = ready {
            let _ = self.runtime.close_acp_session(open.target.clone()).await;
            return Err(anyhow::anyhow!("the ACP session was not ready: {error}"));
        }
        self.runtime
            .prompt_acp_session(
                open.target.clone(),
                vec![ContentBlock::Text(TextContent::new(
                    scenario.prompt.as_str(),
                ))],
            )
            .await
            .map_err(|error| anyhow::anyhow!("submit the scenario prompt: {error:?}"))?;
        let mut answer = String::new();
        // The submitted user prompt is the first prompt of this run.
        record.prompt_count += 1;
        let debug = std::env::var("ANYWORK_ACP_LIVE_DEBUG").is_ok();
        let deadline = Instant::now() + self.config.scenario_deadline;
        let mut completed = false;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                record.exit_reason = "scenario wall deadline exceeded".to_string();
                break;
            }
            match tokio::time::timeout(remaining, observation.recv()).await {
                Ok(Some(AcpSessionEvent::Update { update, .. })) => {
                    if debug {
                        eprintln!("acp_wait_live update: {:?}", update.update);
                    }
                    if let SessionUpdate::AgentMessageChunk(chunk) = update.update
                        && let ContentBlock::Text(text) = chunk.content
                    {
                        answer.push_str(&text.text);
                    }
                }
                Ok(Some(AcpSessionEvent::EntryPage { changes })) => {
                    // The ACP transcript carries the agent answer as message entries.
                    for change in changes {
                        if let AcpEntryChange::Message { kind, chunks, .. } = change
                            && kind == AcpEntryKind::Text
                        {
                            for chunk in chunks {
                                if let ContentBlock::Text(text) = chunk.content {
                                    answer.push_str(&text.text);
                                }
                            }
                        }
                    }
                }
                Ok(Some(AcpSessionEvent::HostPromptStarted { .. })) => {
                    // A host continuation is an extra prompt on top of the submitted one.
                    record.continuation_prompt_count += 1;
                    record.prompt_count += 1;
                }
                Ok(Some(AcpSessionEvent::Completed { .. })) => {
                    completed = true;
                    record.exit_reason = "completed".to_string();
                    break;
                }
                Ok(Some(AcpSessionEvent::Failed { error })) => {
                    record.exit_reason = format!("session failed: {error:?}");
                    break;
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    record.exit_reason = "the observation stream ended".to_string();
                    break;
                }
                Err(_) => {
                    record.exit_reason = "scenario wall deadline exceeded".to_string();
                    break;
                }
            }
        }
        let close = self.runtime.close_acp_session(open.target.clone()).await;
        if let Err(error) = &close {
            record
                .notes
                .push(format!("closing the ACP session reported {error:?}"));
        }
        if record.exit_reason.is_empty() {
            record.exit_reason = "completed".to_string();
        }
        record.answer = answer.chars().take(2000).collect();
        let assertion = evaluate(scenario, project, &record.answer, completed);
        record.assertion = assertion.status;
        record.assertion_detail = assertion.detail;
        Ok(())
    }

    /// Reads the fixture peer call log written after `offset` and fills the MCP metrics.
    fn apply_call_log(&self, record: &mut RunRecord, offset: usize) {
        let Some(root) = self.peer_root.as_ref() else {
            record.notes.push(
                "host MCP call counts are not observable for a real external backend".to_string(),
            );
            return;
        };
        let path = root.join("mcp-calls.jsonl");
        let Ok(content) = std::fs::read_to_string(&path) else {
            return;
        };
        let mut calls = HostMcpCalls {
            run_code: Some(0),
            wait: Some(0),
            task: Some(0),
            discover: Some(0),
        };
        let mut empty_waits = 0u64;
        let mut deadlines = 0u64;
        let mut dispatches = 0u64;
        let mut terminals = 0u64;
        for line in content.lines().skip(offset) {
            let Ok(row) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let tool = row["tool"].as_str().unwrap_or_default();
            let has_content = row["hasContent"].as_bool().unwrap_or(false);
            let has_structured = row["hasStructuredContent"].as_bool().unwrap_or(false);
            let reason = row["reason"].as_str().unwrap_or_default();
            match tool {
                "anywork_run_code" => {
                    calls.run_code = Some(calls.run_code.unwrap_or(0) + 1);
                    dispatches += 1;
                }
                "anywork_wait" => {
                    calls.wait = Some(calls.wait.unwrap_or(0) + 1);
                    let events = row["events"].as_u64();
                    let empty = match events {
                        Some(events) => events == 0,
                        None => !has_content && !has_structured,
                    };
                    if empty {
                        empty_waits += 1;
                    }
                    if reason == "observationDeadline" || row["timedOut"].as_bool() == Some(true) {
                        deadlines += 1;
                    }
                }
                "anywork_task" => {
                    calls.task = Some(calls.task.unwrap_or(0) + 1);
                }
                "anywork_discover_tools" => {
                    calls.discover = Some(calls.discover.unwrap_or(0) + 1);
                }
                _ => {}
            }
            if reason == "conditionMet" || reason == "actionableEvent" {
                terminals += 1;
            }
        }
        record.host_mcp_calls = calls;
        record.empty_wait_count = Some(empty_waits);
        record.observation_deadline_count = Some(deadlines);
        record.dispatch_unique_count = Some(dispatches);
        record.terminal_unique_count = Some(terminals);
    }

    fn peer_call_log_len(&self) -> usize {
        self.peer_root
            .as_ref()
            .map(|root| {
                std::fs::read_to_string(root.join("mcp-calls.jsonl"))
                    .map(|content| content.lines().count())
                    .unwrap_or(0)
            })
            .unwrap_or(0)
    }

    /// Removes the synthetic project and reports whether the fixture peer is gone.
    fn cleanup(&self, project: &ProjectFixture) -> String {
        let mut notes = Vec::new();
        if let Some(root) = self.peer_root.as_ref() {
            let pid_file = root.join("pid");
            if let Ok(pid) = std::fs::read_to_string(&pid_file) {
                let pid = pid.trim().to_string();
                if !pid.is_empty() && process_alive(&pid) {
                    notes.push(format!("the fixture peer {pid} is still running"));
                } else {
                    notes.push("the fixture peer exited".to_string());
                }
            }
        }
        match std::fs::remove_dir_all(project.path()) {
            Ok(()) => notes.push("the synthetic project was removed".to_string()),
            Err(error) => notes.push(format!("the synthetic project was not removed: {error}")),
        }
        notes.join("; ")
    }

    pub async fn shutdown(self) {
        self.runtime.shutdown_runtime().await.ok();
    }
}

/// The synthetic project directory of one scenario run.
pub struct ProjectFixture {
    path: PathBuf,
}

impl ProjectFixture {
    pub fn create(artifacts: &Path, scenario: &Scenario, repeat: usize) -> Result<Self> {
        let directory = artifacts.join(format!("{}-{}", scenario.id, repeat));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory)?;
        let project = directory.join("project");
        std::fs::create_dir_all(&project)?;
        std::fs::write(project.join("seed.txt"), "7\n")?;
        git(&project, &["init", "--quiet"])?;
        git(&project, &["add", "seed.txt"])?;
        git(
            &project,
            &[
                "-c",
                "user.name=anywork acp live",
                "-c",
                "user.email=acp-live@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--quiet",
                "-m",
                "synthetic seed",
            ],
        )?;
        Ok(Self { path: project })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.path.join(name)).ok()
    }
}

struct Assertion {
    status: String,
    detail: String,
}

/// Fixed artifact assertions; identical for every backend and variant.
fn evaluate(
    scenario: &Scenario,
    project: &ProjectFixture,
    answer: &str,
    completed: bool,
) -> Assertion {
    if !completed {
        return Assertion {
            status: "fail".to_string(),
            detail: "the session did not complete".to_string(),
        };
    }
    let require_file = |name: &str, needle: &str| -> Result<(), String> {
        match project.read(name) {
            Some(content) if content.contains(needle) => Ok(()),
            Some(content) => Err(format!("{name} does not contain {needle}: {content:?}")),
            None => Err(format!("{name} is missing")),
        }
    };
    let outcome = match scenario.id {
        "L1" => require_file("result.txt", "42").and_then(|()| {
            if answer.contains("42") {
                Ok(())
            } else {
                Err("the final answer does not report the value".to_string())
            }
        }),
        "L2" => require_file("marker.txt", "ACPLIVE-L2-MARKER").and_then(|()| {
            if answer.contains("ACPLIVE-L2-MARKER") {
                Ok(())
            } else {
                Err("the final answer does not report the marker".to_string())
            }
        }),
        "L3" => (1..=5).try_for_each(|index| {
            require_file(
                &format!("child-{index}.txt"),
                &format!("ACPLIVE-L3-CHILD-{index}"),
            )?;
            if answer.contains(&format!("ACPLIVE-L3-CHILD-{index}")) {
                Ok(())
            } else {
                Err(format!("the final answer does not report child {index}"))
            }
        }),
        "L4" => {
            if answer.contains("UNSUPPORTED") {
                return Assertion {
                    status: "unsupported".to_string(),
                    detail: "the backend does not support an explicit park".to_string(),
                };
            }
            require_file("parked.txt", "ACPLIVE-L4-MARKER").and_then(|()| {
                if answer.contains("ACPLIVE-L4-PARKED") {
                    Ok(())
                } else {
                    Err("the final answer does not report the parked marker".to_string())
                }
            })
        }
        "L5" => require_file("failure.txt", "ACPLIVE-L5-FAILURE").and_then(|()| {
            if answer.contains("ACPLIVE-L5-FAILURE") {
                Ok(())
            } else {
                Err("the final answer does not report the failure".to_string())
            }
        }),
        other => Err(format!("no assertion is defined for {other}")),
    };
    match outcome {
        Ok(()) => Assertion {
            status: "pass".to_string(),
            detail: String::new(),
        },
        Err(detail) => Assertion {
            status: "fail".to_string(),
            detail,
        },
    }
}

fn prepare_peer(config: &LiveConfig) -> Result<PathBuf> {
    let root = config.artifacts.join("fixture-peer");
    std::fs::create_dir_all(&root)?;
    std::fs::write(root.join("peer.py"), PEER)?;
    std::fs::write(root.join("scale"), format!("{}", config.fixture_scale))?;
    let isolated = root.join("home");
    std::fs::create_dir_all(isolated.join("config"))?;
    std::fs::create_dir_all(isolated.join("data"))?;
    std::fs::create_dir_all(isolated.join("cache"))?;
    std::fs::create_dir_all(isolated.join("state"))?;
    Ok(root)
}

async fn register_fixture_account(
    runtime: &StudioRuntime,
    config: &LiveConfig,
    peer_root: Option<&PathBuf>,
) -> Result<u64> {
    let peer_root = peer_root.context("the fixture peer root is missing")?;
    let program = peer_root.join("peer.py");
    let isolated = peer_root.join("home");
    runtime
        .save_acp_account(UpdateAcpAccountRequest {
            operation_id: "acp-live-fixture-account".to_string(),
            expected_document_revision: None,
            account: AcpAccountUpdate {
                billing_policy: None,
                account_id: config.account_id.clone(),
                name: "ACP live fixture".to_string(),
                enabled: true,
                command: Some("/usr/bin/python3".to_string()),
                args: Some(vec![program.to_string_lossy().into_owned()]),
                template: None,
                env: BTreeMap::from([
                    (
                        "ACP_LIVE_FIXTURE_ROOT".to_string(),
                        peer_root.to_string_lossy().into_owned(),
                    ),
                    ("HOME".to_string(), isolated.to_string_lossy().into_owned()),
                    ("PYTHONNOUSERSITE".to_string(), "1".to_string()),
                    (
                        "XDG_CONFIG_HOME".to_string(),
                        isolated.join("config").to_string_lossy().into_owned(),
                    ),
                    (
                        "XDG_DATA_HOME".to_string(),
                        isolated.join("data").to_string_lossy().into_owned(),
                    ),
                    (
                        "XDG_CACHE_HOME".to_string(),
                        isolated.join("cache").to_string_lossy().into_owned(),
                    ),
                    (
                        "XDG_STATE_HOME".to_string(),
                        isolated.join("state").to_string_lossy().into_owned(),
                    ),
                ]),
            },
        })
        .map_err(|error| anyhow::anyhow!("save the fixture ACP account: {error:?}"))?;
    account_revision(runtime, &config.account_id)?
        .context("the saved fixture ACP account is missing from the public settings")
}

fn live_account_revision(runtime: &StudioRuntime, config: &LiveConfig) -> Result<Option<u64>> {
    account_revision(runtime, &config.account_id)
}

fn account_revision(runtime: &StudioRuntime, account_id: &str) -> Result<Option<u64>> {
    let settings = runtime
        .read_settings()
        .map_err(|error| anyhow::anyhow!("read the Studio settings: {error:?}"))?;
    Ok(settings
        .config
        .settings
        .acp_accounts
        .into_iter()
        .find(|account| account.account_id == account_id)
        .map(|account| account.connection_revision))
}

fn git(path: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .args(["-c", "core.fsync=none", "-c", "gc.auto=0", "-C"])
        .arg(path)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()?;
    if !output.status.success() {
        bail!(
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

fn git_sha() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!sha.is_empty()).then_some(sha)
}

fn process_alive(pid: &str) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}
