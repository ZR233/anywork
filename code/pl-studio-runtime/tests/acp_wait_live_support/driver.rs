//! Opt-in acceptance driver built only on the public Studio API.
//!
//! The driver opens a real Studio runtime against an isolated home, opens one
//! ACP session per scenario run, submits the fixed prompt, observes the public
//! session events and closes the session again. It never reads credentials and
//! never logs tokens, raw tool responses or private session libraries.
use std::collections::BTreeMap;
use std::fs;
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
use super::facts;
use super::metrics::RunRecord;
use super::scenario::Scenario;
use super::trace::{Capabilities, Evidence, TraceSummary, summarize, summarize_for};

/// The deterministic peer shipped with this test target.
pub const PEER: &str = include_str!("acp_live_peer.py");

/// How long the harness waits for a host continuation after the first prompt.
const CONTINUATION_WINDOW: Duration = Duration::from_secs(180);
/// How long the harness watches a cancelled session for an unwanted revival.
const CANCEL_WINDOW: Duration = Duration::from_secs(30);
const CHILD_PROFILE: &str = "acp-live-fixture-child-profile";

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
    pub evidence: Evidence,
}

/// What one observed session produced.
struct SessionOutcome {
    /// One answer per completed prompt run; the first is the submitted prompt.
    completions: Vec<String>,
    continuation_prompts: u32,
    stop_confirmed: bool,
    /// The file state right after the first completion.
    files_after_first_completion: Vec<Option<String>>,
}

impl Driver {
    pub async fn start(config: LiveConfig) -> Result<Startup> {
        let mut config = config;
        if config.backend == Backend::Fixture {
            config.account_id = format!("{}-{}", config.account_id, std::process::id());
        }
        std::fs::create_dir_all(&config.artifacts).with_context(|| {
            format!("create artifacts directory {}", config.artifacts.display())
        })?;
        // The child profile is deliberately fixture-backed for both roots.  A
        // live root therefore exercises the real account only at the root;
        // child work remains deterministic and cannot use an operator account.
        let peer_root = Some(prepare_peer(&config)?);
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
                register_fixture_account(
                    &runtime,
                    peer_root.as_ref(),
                    &config.account_id,
                    "acp-live-fixture-account",
                )
                .await?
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
        register_fixture_account(
            &runtime,
            peer_root.as_ref(),
            &format!("{}-child", config.account_id),
            "acp-live-fixture-child-account",
        )
        .await?;
        runtime.save_user_agent_profile(
            "acp-live-install-fixture-child-profile".into(),
            None,
            CHILD_PROFILE,
            &pl_studio_runtime::config::UserAgentProfile {
                enabled: true,
                display_name: "ACP wait fixture child".into(),
                description: "Deterministic child used only by acp_wait_live".into(),
                when_to_use: "ACP wait live child scenarios".into(),
                binding: pl_studio_runtime::AgentBinding::Acp(pl_studio_runtime::AcpAgentConfig {
                    account_id: format!("{}-child", config.account_id),
                }),
                workspace_mode: pl_studio_runtime::AgentWorkspaceMode::Directory,
            },
        )?;
        Ok(Startup::Ready(Box::new(Self {
            config,
            runtime,
            peer_root,
            account_revision,
            candidate_sha: git_sha(),
            evidence: Evidence::install(),
        })))
    }

    /// Runs one scenario once in a fresh session with a fresh synthetic project.
    pub async fn run_once(
        &self,
        scenario: &Scenario,
        repeat: usize,
        account_deadline: Instant,
    ) -> Result<RunRecord> {
        let mut record = RunRecord::new(
            &self.config.variant,
            self.config.backend.label(),
            scenario.id,
            repeat,
        );
        record.candidate_sha = self.candidate_sha.clone();
        record.baseline_sha = self.config.baseline_sha.clone();
        record.model_configured = self.config.model_configured.clone();
        record.backend_version = self.config.backend_version.clone();
        if scenario.opt_in {
            record
                .notes
                .push("the scenario only runs when it is named explicitly".to_string());
        }
        if scenario.sleep_ms > 0 {
            record.notes.push(format!(
                "the scenario controls a wait of {} ms",
                scenario.sleep_ms
            ));
        }
        let started = Instant::now();
        let scenario_deadline = (started + self.config.scenario_deadline).min(account_deadline);
        let project = match ProjectFixture::create(&self.config.artifacts, scenario, repeat) {
            Ok(project) => project,
            Err(error) => {
                record.assertion = "fail".to_string();
                record.assertion_detail = "project.setup_failed".to_string();
                record.exit_reason = "project setup failed".to_string();
                record.wall_ms = started.elapsed().as_millis() as u64;
                eprintln!("acp_wait_live: the synthetic project could not be created: {error:#}");
                return Ok(record);
            }
        };
        let trace_offset = self.evidence.len();
        let peer_offset = self.peer_log_offset();
        let outcome = self
            .run_session(
                scenario,
                &project,
                trace_offset,
                scenario_deadline,
                account_deadline,
                &mut record,
            )
            .await;
        record.wall_ms = started.elapsed().as_millis() as u64;
        if let Err(error) = outcome {
            if Instant::now() >= account_deadline {
                record.assertion = "unknown".to_string();
                record.assertion_detail = "budget.exhausted".to_string();
                record.exit_reason = "account budget exhausted".to_string();
            } else {
                record.assertion = "fail".to_string();
                record.assertion_detail = "harness.error".to_string();
                record.exit_reason = "harness error".to_string();
            }
            eprintln!("acp_wait_live: the harness failed: {error:#}");
        }
        let captured = self.evidence.since(trace_offset);
        if self.config.backend == Backend::Fixture
            && std::env::var("ANYWORK_ACP_LIVE_DEBUG").is_ok()
        {
            for record in &captured {
                let brief: String = record.to_string().chars().take(400).collect();
                eprintln!("acp_wait_live trace: {brief}");
            }
        }
        if scenario.id == "L4-HARD-TIMEOUT" && self.config.backend == Backend::Fixture {
            record.client_timeout_count = self.peer_timeout_count(peer_offset);
        }
        record.cleanup = self.cleanup(&project);
        Ok(record)
    }

    async fn run_session(
        &self,
        scenario: &Scenario,
        project: &ProjectFixture,
        trace_offset: usize,
        scenario_deadline: Instant,
        account_deadline: Instant,
        record: &mut RunRecord,
    ) -> Result<()> {
        let workspace = self
            .runtime
            .open_project(project.path())
            .await
            .context("open the synthetic project")?;
        anyhow::ensure!(
            Instant::now() < scenario_deadline,
            "scenario deadline before session open"
        );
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
        if Instant::now() >= scenario_deadline {
            self.runtime.close_acp_session(open.target.clone()).await?;
            bail!("scenario deadline during session open");
        }
        let Some(mut observation) = open.observation.take() else {
            self.runtime.close_acp_session(open.target.clone()).await?;
            bail!("the ACP session exposes no observation");
        };
        let ready = tokio::time::timeout(
            scenario_deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_secs(120)),
            async {
                loop {
                    match observation.recv().await {
                        Some(AcpSessionEvent::Ready { .. }) => return Ok::<_, anyhow::Error>(()),
                        Some(AcpSessionEvent::Failed { error }) => {
                            bail!(
                                "the ACP session failed before it was ready: {:?}",
                                error.kind
                            )
                        }
                        Some(_) => {}
                        None => bail!("the ACP observation ended before the session was ready"),
                    }
                }
            },
        )
        .await;
        match ready {
            Ok(Ok(())) => {}
            result => {
                if let Err(error) = self.runtime.close_acp_session(open.target.clone()).await {
                    eprintln!("acp_wait_live: cleanup after readiness failure: {error}");
                }
                match result {
                    Ok(Err(error)) => return Err(error),
                    Err(_) => bail!("the ACP session did not become ready (timeout)"),
                    Ok(Ok(())) => unreachable!("ready is handled above"),
                }
            }
        }
        let mut prompt = scenario.prompt.clone();
        if matches!(scenario.id, "L3" | "L4" | "L4-CANCEL") {
            prompt.push_str(&format!("\nUse fixture profile {CHILD_PROFILE}, sharing the current Directory. Dispatch independent children with spawn_agent and retain every accepted runRef. Each child message must be exactly [[acp-live-child:SCENARIO:INDEX:MILLISECONDS]], replacing SCENARIO with L3 or L4 and INDEX with its 1-based index. For L3 use milliseconds 10000 times INDEX and dispatch all five before waiting. For L4 use index 1 and 75000 milliseconds. The harness holds children until release; do not create their output files yourself. For L3 wait until all five exact runRefs settle, then report their actual markers. For L4 park until all on the exact runRef, end the prompt normally immediately after parked, and on continuation use the child report marker to write summary.txt and report that marker."));
        }
        let run = match tokio::time::timeout_at(
            scenario_deadline.into(),
            self.runtime.prompt_acp_session(
                open.target.clone(),
                vec![ContentBlock::Text(TextContent::new(prompt.as_str()))],
            ),
        )
        .await
        {
            Ok(Ok(run)) => run,
            result => {
                if let Err(error) = self.runtime.close_acp_session(open.target.clone()).await {
                    eprintln!("acp_wait_live: cleanup after submission failure: {error}");
                }
                bail!("submit the scenario prompt failed or exceeded budget: {result:?}");
            }
        };
        // The submitted user prompt is the first prompt of this run.
        record.prompt_count += 1;
        let mut expected_runs = vec![run];
        let mut completed_runs = Vec::new();
        let mut completions: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut continuation_prompts = 0u32;
        let mut exit_reason = String::new();
        let mut files_after_first_completion: Vec<Option<String>> = Vec::new();
        let mut continuation_deadline = None;
        let mut stop_settlement_deadline = None;
        let mut cancel_deadline = None;
        let mut cancelled = false;
        let mut origin_completed = false;
        let mut park_key = None;
        let mut continuation_run = None;
        let origin = serde_json::to_value(run)?;
        let root = open.target.agent_id.clone();
        let mut targets = None;
        let mut cancel_window_complete = false;
        loop {
            let now = Instant::now();
            let mut limit = scenario_deadline;
            if !completions.is_empty() && scenario.expects_continuation {
                if let Some(continuation_deadline) = continuation_deadline {
                    limit = limit.min(continuation_deadline);
                }
            }
            if let Some(stop_deadline) = cancel_deadline.or(stop_settlement_deadline) {
                limit = limit.min(stop_deadline);
            }
            let remaining = limit.saturating_duration_since(now);
            if remaining.is_zero() {
                if exit_reason.is_empty() {
                    exit_reason = if now >= account_deadline {
                        "account budget exhausted".to_string()
                    } else if cancelled && cancel_deadline.is_some_and(|end| now >= end) {
                        cancel_window_complete = true;
                        "cancel window elapsed".to_string()
                    } else if cancel_deadline.is_none()
                        && stop_settlement_deadline.is_some_and(|end| now >= end)
                    {
                        "cancel target settlement window elapsed".to_string()
                    } else if !completions.is_empty() && scenario.expects_continuation {
                        "continuation window elapsed".to_string()
                    } else {
                        "scenario wall deadline exceeded".to_string()
                    };
                }
                break;
            }
            let evidence = self.evidence.since(trace_offset);
            let count = match scenario.id {
                "L3" => 5,
                "L4" | "L4-CANCEL" => 1,
                _ => 0,
            };
            if count > 0 && targets.is_none() {
                targets = facts::accepted(&evidence, &root, open.target.instance, count);
            }
            if let Some(refs) = targets.as_ref() {
                // The peer and the real root use the same release; neither can
                // assert that its own dispatch was accepted.
                if !project.path().join("release-dispatch").exists() {
                    fs::write(project.path().join("release-dispatch"), b"release\n")?;
                }
                if origin_completed && park_key.is_none() {
                    if let Some(key) = facts::park_key(&evidence, &origin, refs, "parkRegistered") {
                        if facts::phase(&evidence, &origin, refs, "parkArmed", &key) {
                            if scenario.cancel_after_park {
                                match tokio::time::timeout_at(
                                    scenario_deadline.into(),
                                    self.runtime.interrupt_acp_session(open.target.clone(), run),
                                )
                                .await
                                {
                                    Ok(Ok(())) => {
                                        cancelled = true;
                                        stop_settlement_deadline =
                                            Some(Instant::now() + CONTINUATION_WINDOW);
                                    }
                                    Ok(Err(error)) => {
                                        eprintln!(
                                            "acp_wait_live: park stop rejected: {:?}",
                                            error.kind
                                        );
                                        exit_reason = "park stop rejected".to_string();
                                        break;
                                    }
                                    Err(_) => {
                                        exit_reason = if Instant::now() >= account_deadline {
                                            "account budget exhausted"
                                        } else {
                                            "scenario wall deadline exceeded"
                                        }
                                        .to_string();
                                        break;
                                    }
                                }
                            } else {
                                continuation_deadline = Some(Instant::now() + CONTINUATION_WINDOW);
                            }
                            park_key = Some(key);
                            // Stop success does not itself prove revocation. Do not
                            // release until the matching host fact is visible.
                        }
                    }
                }
                if let Some(key) = park_key.as_ref() {
                    let permitted = !scenario.cancel_after_park
                        || facts::phase(&evidence, &origin, refs, "parkRevoked", key);
                    if permitted && !project.path().join("release-child").exists() {
                        fs::write(project.path().join("release-child"), b"release\n")?;
                    }
                    // Observe from Stop onward, but give the actual child enough
                    // time to finish (75s at scale=1). Require the full quiet
                    // window after its frozen report, not merely after Stop.
                    if cancelled
                        && permitted
                        && cancel_deadline.is_none()
                        && facts::reports(&evidence, refs)
                    {
                        cancel_deadline = Some(Instant::now() + CANCEL_WINDOW);
                    }
                }
            }
            let receive_for = remaining.min(Duration::from_millis(100));
            match tokio::time::timeout(receive_for, observation.recv()).await {
                Ok(Some(AcpSessionEvent::Update { update, .. })) => {
                    if let SessionUpdate::AgentMessageChunk(chunk) = update.update
                        && let ContentBlock::Text(text) = chunk.content
                    {
                        current.push_str(&text.text);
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
                                    current.push_str(&text.text);
                                }
                            }
                        }
                    }
                }
                Ok(Some(AcpSessionEvent::HostPromptStarted { run })) => {
                    continuation_run = Some(serde_json::to_value(run)?);
                    // A host continuation is an extra prompt on top of the submitted one.
                    expected_runs.push(run);
                    continuation_prompts += 1;
                    record.continuation_prompt_count += 1;
                    record.prompt_count += 1;
                }
                Ok(Some(AcpSessionEvent::Completed { completed })) => {
                    if completions.is_empty()
                        && (scenario.cancel_after_park || scenario.expects_continuation)
                    {
                        if completed.run != run
                            || completed.local_stop.is_some()
                            || !completed.result.as_ref().is_ok_and(|response| {
                                response.stop_reason
                                    == pl_studio_runtime::acp_schema::StopReason::EndTurn
                            })
                        {
                            exit_reason = "origin did not end normally".to_string();
                            break;
                        }
                        if project.read("child-done.txt").is_some()
                            || project.read("summary.txt").is_some()
                        {
                            exit_reason =
                                "child or summary existed before origin ended".to_string();
                            break;
                        }
                        origin_completed = true;
                    } else if scenario.expects_continuation {
                        let completed_id = serde_json::to_value(completed.run)?;
                        if continuation_run.as_ref() != Some(&completed_id)
                            || completed.local_stop.is_some()
                            || !completed.result.as_ref().is_ok_and(|response| {
                                response.stop_reason
                                    == pl_studio_runtime::acp_schema::StopReason::EndTurn
                            })
                        {
                            exit_reason = "continuation did not end normally".to_string();
                            break;
                        }
                    }
                    completed_runs.push(completed.run);
                    completions.push(std::mem::take(&mut current));
                    if completions.len() == 1 {
                        files_after_first_completion = scenario
                            .files
                            .iter()
                            .map(|(name, _)| project.read(name))
                            .collect();
                    }
                    if completions.len() == 1
                        && (scenario.cancel_after_park || scenario.expects_continuation)
                    {
                        continue;
                    }
                    exit_reason = "completed".to_string();
                    break;
                }
                Ok(Some(AcpSessionEvent::Failed { error })) => {
                    exit_reason = "session failed".to_string();
                    eprintln!("acp_wait_live: the session failed: {:?}", error.kind);
                    break;
                }
                Ok(Some(_)) => {}
                Ok(None) => {
                    exit_reason = "the observation stream ended".to_string();
                    break;
                }
                Err(_) => continue,
            }
        }
        if record.exit_reason.is_empty()
            && (exit_reason == "scenario wall deadline exceeded"
                || exit_reason == "account budget exhausted")
        {
            // Abort blocked fixture workers without releasing their work. Give
            // their real prompts a bounded opportunity to finish before close.
            fs::write(project.path().join("abort-fixture"), b"abort\n")?;
            if completions.is_empty() {
                let _ = tokio::time::timeout(Duration::from_secs(3), async {
                    while let Some(event) = observation.recv().await {
                        if matches!(
                            event,
                            AcpSessionEvent::Completed { .. } | AcpSessionEvent::Failed { .. }
                        ) {
                            break;
                        }
                    }
                })
                .await;
            }
        }
        let final_facts = self.evidence.since(trace_offset);
        record.completion_count = completions.len() as u32;
        if self.config.backend == Backend::Live && expected_runs == completed_runs {
            record.model_step_count = super::steps::measured_steps(
                &self.runtime,
                &open.target,
                &expected_runs,
                scenario_deadline.into(),
            )
            .await;
        }
        let close = self.runtime.close_acp_session(open.target.clone()).await;
        if let Err(error) = close {
            bail!("close the ACP session failed: {error:?}");
        }
        if exit_reason.is_empty() {
            exit_reason = "completed".to_string();
        }
        record.exit_reason = exit_reason;
        let outcome = SessionOutcome {
            completions,
            continuation_prompts,
            stop_confirmed: cancelled,
            files_after_first_completion,
        };
        // Only this root instance and observed SDK runs may contribute calls.
        let observed: Vec<_> = expected_runs
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()?;
        let scoped: Vec<_> = final_facts
            .iter()
            .filter(|value| {
                value["callerAgentId"].as_str() == Some(root.as_str())
                    && (value["kind"] == "acp_host_catalog"
                        || (value["runtimeInstance"].as_u64() == Some(open.target.instance)
                            && observed.contains(&value["run"])))
            })
            .cloned()
            .collect();
        let trace = if scoped.iter().any(|value| {
            value["version"] == 4
                && matches!(
                    value["kind"].as_str(),
                    Some("acp_host_call_start" | "acp_host_call_terminal" | "acp_host_call_result")
                )
        }) {
            summarize(&scoped)
        } else {
            let mut fallback = summarize_for(&final_facts, &root, None, None);
            fallback.capabilities = summarize(&scoped).capabilities;
            fallback
        };
        self.apply_trace(record, &trace);
        record.capabilities = trace.capabilities.clone();
        // Only booleans and sizes leave the session; the answers stay in memory.
        record.answer_bytes = Some(
            outcome
                .completions
                .iter()
                .map(|answer| answer.len() as u64)
                .sum::<u64>(),
        );
        if let Some(initial) = outcome.completions.first() {
            record.marker_in_initial_answer = Some(
                scenario
                    .markers
                    .iter()
                    .all(|marker| initial.contains(marker)),
            );
        }
        if let Some(continuation) = outcome.completions.get(1) {
            record.marker_in_continuation_answer = Some(
                scenario
                    .markers
                    .iter()
                    .all(|marker| continuation.contains(marker)),
            );
        }
        if scenario.cancel_after_park {
            record.cancel_without_revival = Some(
                outcome.stop_confirmed
                    && cancel_window_complete
                    && outcome.continuation_prompts == 0
                    && record.completion_count == 1,
            );
        }
        let assertion = evaluate(scenario, project, &outcome, record);
        record.assertion = assertion.status;
        record.assertion_detail = assertion.detail;
        if !matches!(record.assertion.as_str(), "pass" | "unsupported")
            && matches!(scenario.id, "L3" | "L4" | "L4-CANCEL")
        {
            let has_v1 = final_facts
                .iter()
                .any(|v| v["kind"] == "acp_wait_fact" && v["version"] == 1);
            let detail = if trace.version == Some(3) && !has_v1 {
                "baseline.fact_unavailable"
            } else if !has_v1 {
                "host.fact_missing"
            } else if targets.is_none() {
                "dispatch_incomplete"
            } else if scenario.id == "L3" {
                "target_not_settled"
            } else if record.exit_reason == "origin did not end normally" {
                "origin_failed"
            } else {
                let park_calls: Vec<_> = scoped
                    .iter()
                    .filter(|v| {
                        v["kind"] == "acp_host_call_result"
                            && v["toolId"] == "anywork_wait"
                            && v["arguments"]["mode"] == "park"
                    })
                    .collect();
                if park_calls.is_empty() {
                    "park_not_called"
                } else if park_calls.iter().any(|v| {
                    v["isError"] == true
                        || (v["data"]["reason"].is_string() && v["data"]["reason"] != "parked")
                }) {
                    "park_rejected"
                } else if !origin_completed {
                    "park_registered_origin_not_ended"
                } else if park_key.is_none() {
                    "host.park_identity_missing"
                } else if !facts::reports(&final_facts, targets.as_ref().unwrap()) {
                    "target_not_settled"
                } else if scenario.cancel_after_park {
                    "cancel.observation_incomplete"
                } else {
                    let refs = targets.as_ref().unwrap();
                    let key = park_key.as_ref().unwrap();
                    if !facts::phase(&final_facts, &origin, refs, "parkClaimed", key) {
                        "continuation_not_claimed"
                    } else if facts::phase(&final_facts, &origin, refs, "parkRevoked", key) {
                        "admission_rejected"
                    } else if !facts::admitted(
                        &final_facts,
                        &origin,
                        refs,
                        key,
                        continuation_run.as_ref(),
                    ) {
                        "admission_unknown"
                    } else {
                        "continuation_started_but_no_final_result"
                    }
                }
            };
            record.assertion_detail = detail.to_string();
            if matches!(
                detail,
                "baseline.fact_unavailable" | "host.fact_missing" | "host.park_identity_missing"
            ) {
                record.assertion = "unknown".to_string();
            }
        }
        if record.assertion != "unsupported"
            && matches!(scenario.id, "L3" | "L4" | "L4-CANCEL")
            && trace.version == Some(3)
            && !final_facts
                .iter()
                .any(|v| v["kind"] == "acp_wait_fact" && v["version"] == 1)
        {
            record.assertion = "unknown".to_string();
            record.assertion_detail = "baseline.fact_unavailable".to_string();
        }
        if record.exit_reason == "account budget exhausted" {
            record.assertion = "unknown".to_string();
            record.assertion_detail = "budget.exhausted".to_string();
        }
        if record.assertion == "pass" && matches!(scenario.id, "L3" | "L4" | "L4-CANCEL") {
            let proven = targets.as_ref().is_some_and(|refs| {
                if !facts::reports(&final_facts, refs) {
                    return false;
                }
                if scenario.id == "L3" {
                    return facts::all_wait_exact(
                        &final_facts,
                        &root,
                        open.target.instance,
                        &origin,
                        refs,
                    );
                }
                let Some(key) = park_key.as_ref() else {
                    return false;
                };
                if scenario.cancel_after_park {
                    cancel_window_complete
                        && facts::phase(&final_facts, &origin, refs, "parkRevoked", key)
                } else {
                    facts::phase(&final_facts, &origin, refs, "parkClaimed", key)
                        && facts::admitted(
                            &final_facts,
                            &origin,
                            refs,
                            key,
                            continuation_run.as_ref(),
                        )
                }
            });
            if !proven {
                record.assertion = "unknown".to_string();
                record.assertion_detail = if scenario.id == "L3" {
                    "host.all_wait_identity_missing"
                } else if final_facts.iter().any(|v| {
                    v["kind"] == "acp_wait_fact"
                        && v["fact"] == "parkAdmissionUnknown"
                        && v["origin"] == origin
                }) {
                    "admission_unknown"
                } else {
                    "host.identity_evidence_missing"
                }
                .to_string();
            }
        }
        if let Some(detail) = assertion.raw_detail {
            eprintln!("acp_wait_live: {detail}");
        }
        Ok(())
    }

    /// Reads the product's own evidence trace and fills the grouped metrics.
    fn apply_trace(&self, record: &mut RunRecord, trace: &TraceSummary) {
        if trace.calls.is_empty() && trace.capabilities.is_none() {
            record
                .notes
                .push("the host MCP evidence trace carried no record for this run".to_string());
            return;
        }
        record.trace_source = Some("host_evidence_trace".to_string());
        record.trace_calls = trace.calls.clone();
        record.host_mcp_calls = trace.calls.clone();
        record.started_count = trace.started_count;
        record.terminal_unique_count = trace.terminal_unique_count;
        record.all_count = trace.all_count;
        record.parked_count = trace.parked_count;
        record.task_target_count = trace.task_target_count;
        record.run_target_count = trace.run_target_count;
        record.settled_target_count = trace.settled_target_count;
        record.task_tick_count = trace.task_tick_count;
        record.host_mcp_schema_version = trace.version;
        record.capabilities = trace.capabilities.clone();
        if trace.empty_waits.is_some() {
            record.empty_wait_count = trace.empty_waits;
        }
        if trace.observation_deadlines.is_some() {
            record.observation_deadline_count = trace.observation_deadlines;
        }
        record.waits_with_cursor = trace.waits_with_cursor;
        record.run_code_with_request_id = trace.run_code_with_request_id;
        if trace.version == Some(3) {
            record.notes.push(
                "the host MCP evidence version 3 exposes no run mode and no wait target set; \
those metrics stay unknown unless the client side log is available"
                    .to_string(),
            );
        }
    }

    fn peer_log_offset(&self) -> usize {
        self.peer_root
            .as_ref()
            .and_then(|root| fs::read_to_string(root.join("mcp-calls.jsonl")).ok())
            .map_or(0, |s| s.lines().count())
    }

    fn peer_timeout_count(&self, offset: usize) -> Option<u64> {
        let root = self.peer_root.as_ref()?;
        let text = fs::read_to_string(root.join("mcp-calls.jsonl")).ok()?;
        Some(
            text.lines()
                .skip(offset)
                .filter_map(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                .filter(|r| r["clientTimeout"] == true)
                .count() as u64,
        )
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
        let marker_values = if scenario.id == "L4-CANCEL" {
            vec!["ACPLIVE-L4-MARKER"]
        } else {
            scenario.markers.to_vec()
        };
        for (index, marker) in marker_values.iter().enumerate() {
            let name = if scenario.id == "L4" || scenario.id == "L4-CANCEL" {
                "marker-1".to_string()
            } else {
                format!("marker-{}", index + 1)
            };
            fs::write(project.join(format!(".acp-live-{name}")), marker)?;
        }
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
    /// A short status code for the anonymous report.
    detail: String,
    /// The raw detail. Printed to the console, never written to the report.
    raw_detail: Option<String>,
}

/// Fixed artifact assertions; identical for every backend and variant.
fn output_mismatch(name: &str, actual: &str, expected: &str) -> String {
    let line_ending_only = actual.strip_suffix("\r\n") == Some(expected)
        || actual.strip_suffix('\n') == Some(expected);
    format!(
        "{name} does not match the expected content (expected_bytes={}, actual_bytes={}, trailing_line_ending_only={line_ending_only})",
        expected.len(),
        actual.len()
    )
}

fn evaluate(
    scenario: &Scenario,
    project: &ProjectFixture,
    outcome: &SessionOutcome,
    record: &RunRecord,
) -> Assertion {
    let unsupported = Assertion {
        status: "unsupported".to_string(),
        detail: "backend.does_not_serve_the_required_schema".to_string(),
        raw_detail: None,
    };
    let fail = |detail: &str, raw: Option<String>| Assertion {
        status: "fail".to_string(),
        detail: detail.to_string(),
        raw_detail: raw,
    };
    if record.completion_count == 0 {
        return fail("session.did_not_complete", None);
    }
    if scenario.cancel_after_park {
        let park_supported = record
            .capabilities
            .as_ref()
            .is_some_and(Capabilities::park_supported);
        if record.capabilities.is_none() {
            return Assertion {
                status: "unknown".to_string(),
                detail: "backend.schema_unknown".to_string(),
                raw_detail: Some(
                    "the served Host MCP schema is unknown, so the park path cannot be judged"
                        .to_string(),
                ),
            };
        }
        if !park_supported {
            return unsupported;
        }
        if !outcome.stop_confirmed {
            return fail("cancel.stop_not_confirmed", None);
        }
        if project.read("child-done.txt").as_deref() != Some("ACPLIVE-L4-MARKER")
            || project.read("summary.txt").is_some()
        {
            return fail("cancel.child_result_missing_or_summary_present", None);
        }
        // A cancelled park must not produce a further host prompt.
        let revived = outcome.continuation_prompts > 0 || record.completion_count > 1;
        return if revived {
            fail(
                "cancel.revived",
                Some("a cancelled parked wait produced a further host prompt".to_string()),
            )
        } else {
            Assertion {
                status: "pass".to_string(),
                detail: "cancel.no_revival".to_string(),
                raw_detail: None,
            }
        };
    }
    if scenario.expects_continuation {
        let park_supported = record
            .capabilities
            .as_ref()
            .is_some_and(Capabilities::park_supported);
        if record.capabilities.is_none() {
            return Assertion {
                status: "unknown".to_string(),
                detail: "backend.schema_unknown".to_string(),
                raw_detail: Some(
                    "the served Host MCP schema is unknown, so the park path cannot be judged"
                        .to_string(),
                ),
            };
        }
        if !park_supported {
            return unsupported;
        }
        if outcome.continuation_prompts != 1 {
            return fail(
                "l4.expected_one_continuation_prompt",
                Some(
                    "the parked wait must produce exactly one host continuation prompt".to_string(),
                ),
            );
        }
        if record.completion_count != 2 {
            return fail(
                "l4.continuation_did_not_complete",
                Some("the host continuation prompt did not complete".to_string()),
            );
        }
        let initial = outcome
            .completions
            .first()
            .map(String::as_str)
            .unwrap_or_default();
        let continuation = outcome
            .completions
            .get(1)
            .map(String::as_str)
            .unwrap_or_default();
        if scenario
            .markers
            .iter()
            .any(|marker| initial.contains(marker))
        {
            return fail(
                "l4.marker_reported_before_the_continuation",
                Some("the marker was reported before the continuation".to_string()),
            );
        }
        if !scenario
            .markers
            .iter()
            .all(|marker| continuation.contains(marker))
        {
            return fail(
                "l4.continuation_did_not_report_the_marker",
                Some("the continuation answer does not report the marker".to_string()),
            );
        }
        // The product of the continuation must not exist before it.
        for (index, (name, expected)) in scenario.files.iter().enumerate() {
            if outcome
                .files_after_first_completion
                .get(index)
                .is_some_and(|value| value.is_some())
            {
                return fail(
                    "l4.product_existed_before_the_continuation",
                    Some(format!("{name} existed before the continuation ran")),
                );
            }
            match project.read(name) {
                Some(content) if &content == expected => {}
                Some(content) => {
                    return fail(
                        "l4.product_mismatch",
                        Some(output_mismatch(name, &content, expected)),
                    );
                }
                None => {
                    return fail(
                        "l4.product_missing",
                        Some(format!("{name} is missing after the continuation")),
                    );
                }
            }
        }
        return Assertion {
            status: "pass".to_string(),
            detail: "l4.continuation_delivered".to_string(),
            raw_detail: None,
        };
    }
    let answer = outcome
        .completions
        .last()
        .map(String::as_str)
        .unwrap_or_default();
    if !scenario
        .markers
        .iter()
        .all(|marker| answer.contains(marker))
    {
        return fail(
            "answer.marker_missing",
            Some("the final answer does not report every marker".to_string()),
        );
    }
    for (name, expected) in scenario.files {
        match project.read(name) {
            Some(content) if &content == expected => {}
            Some(content) => {
                return fail(
                    "product.mismatch",
                    Some(output_mismatch(name, &content, expected)),
                );
            }
            None => return fail("product.missing", Some(format!("{name} is missing"))),
        }
    }
    Assertion {
        status: "pass".to_string(),
        detail: String::new(),
        raw_detail: None,
    }
}

fn prepare_peer(config: &LiveConfig) -> Result<PathBuf> {
    let root = config.artifacts.join("fixture-peer");
    std::fs::create_dir_all(&root)?;
    std::fs::write(root.join("peer.py"), PEER)?;
    std::fs::write(root.join("scale"), format!("{}", config.fixture_scale))?;
    std::fs::write(root.join("child-profile"), CHILD_PROFILE)?;
    let isolated = root.join("home");
    std::fs::create_dir_all(isolated.join("config"))?;
    std::fs::create_dir_all(isolated.join("data"))?;
    std::fs::create_dir_all(isolated.join("cache"))?;
    std::fs::create_dir_all(isolated.join("state"))?;
    Ok(root)
}

async fn register_fixture_account(
    runtime: &StudioRuntime,
    peer_root: Option<&PathBuf>,
    account_id: &str,
    operation_id: &str,
) -> Result<u64> {
    let peer_root = peer_root.context("the fixture peer root is missing")?;
    let program = peer_root.join("peer.py");
    let isolated = peer_root.join("home");
    runtime
        .save_acp_account(UpdateAcpAccountRequest {
            operation_id: operation_id.to_string(),
            expected_document_revision: None,
            account: AcpAccountUpdate {
                billing_policy: None,
                account_id: account_id.to_string(),
                name: format!("ACP live fixture ({account_id})"),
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
    account_revision(runtime, account_id)?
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
