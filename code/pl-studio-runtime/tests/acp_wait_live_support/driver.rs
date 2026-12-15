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
use super::facts::{self, ExactTarget};
use super::lifecycle::{Intent, Lifecycle, ParkFacts, Phase};
use super::metrics::RunRecord;
use super::scenario::Scenario;
use super::trace::{Capabilities, Evidence, TraceSummary, summarize, summarize_for};

/// The deterministic peer shipped with this test target.
pub const PEER: &str = include_str!("acp_live_peer.py");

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
        runtime.settings().save_user_agent_profile(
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
                record.functional_result = "fail".to_string();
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
        record.functional_result.clone_from(&record.assertion);
        record.efficiency_result =
            if record.assertion == "pass" && record.client_timeout_count.is_some_and(|n| n > 0) {
                "constrained"
            } else if !scenario.dependent_program() || scenario.intent == Intent::CancelPark {
                "not_applicable"
            } else if record.assertion != "pass" {
                "unknown"
            } else if record.wait_strategy == "auto_inline"
                && record.host_mcp_calls.run_code == Some(1)
                && record.host_mcp_calls.wait == Some(0)
                && record.host_mcp_calls.task == Some(0)
                && record.continuation_prompt_count == 0
            {
                "pass"
            } else if matches!(record.wait_strategy, "detached_observe" | "explicit_park")
                || record.host_mcp_calls.run_code.is_some_and(|n| n > 1)
                || record.host_mcp_calls.wait.is_some_and(|n| n > 0)
                || record.host_mcp_calls.task.is_some_and(|n| n > 0)
            {
                "not_met"
            } else {
                "unknown"
            };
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
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: self.config.account_id.clone(),
                expected_connection_revision: self.account_revision,
                workspace_id: workspace.id.clone(),
                thread_id: None,
                intent: AcpOpenIntent::New,
            })
            .await
            .map_err(|error| anyhow::anyhow!("open the ACP session: {error:?}"))?;
        if Instant::now() >= scenario_deadline {
            self.runtime
                .acp()
                .close_session(open.target.clone())
                .await?;
            bail!("scenario deadline during session open");
        }
        let Some(mut observation) = open.observation.take() else {
            self.runtime
                .acp()
                .close_session(open.target.clone())
                .await?;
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
                if let Err(error) = self.runtime.acp().close_session(open.target.clone()).await {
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
            self.runtime.acp().prompt_session(
                open.target.clone(),
                vec![ContentBlock::Text(TextContent::new(prompt.as_str()))],
            ),
        )
        .await
        {
            Ok(Ok(run)) => run,
            result => {
                if let Err(error) = self.runtime.acp().close_session(open.target.clone()).await {
                    eprintln!("acp_wait_live: cleanup after submission failure: {error}");
                }
                bail!("submit the scenario prompt failed or exceeded budget: {result:?}");
            }
        };
        // The submitted user prompt is the first physical prompt of this task.
        let mut task = Lifecycle::new(scenario.intent, run, scenario_deadline);
        let mut completions: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut files_after_first_completion: Vec<Option<String>> = Vec::new();
        let mut cancel_deadline = None;
        let mut cancelled = false;
        let origin = serde_json::to_value(run)?;
        let root = &open.target.agent_id;
        let instance = open.target.instance;
        let mut child_refs = None;
        let mut park = ParkFacts::default();
        let mut cancel_window_complete = false;
        let mut released = false;
        let mut dispatch_released = false;
        let mut terminal_status = None;
        let mut admitted_run = None;
        let exit_reason = loop {
            let now = Instant::now();
            let limit = task
                .deadline()
                .min(cancel_deadline.unwrap_or(scenario_deadline));
            if now >= limit {
                break if now >= account_deadline {
                    "account budget exhausted"
                } else if now >= scenario_deadline {
                    "scenario wall deadline exceeded"
                } else if cancelled && cancel_deadline.is_some_and(|end| now >= end) {
                    cancel_window_complete = true;
                    "cancel window elapsed"
                } else if task.continuation_expired(now) {
                    "continuation window elapsed"
                } else {
                    "scenario wall deadline exceeded"
                };
            }
            let evidence = self.evidence.since(trace_offset);
            let child_count = match scenario.id {
                "L3" => 5,
                "L4" | "L4-CANCEL" => 1,
                _ => 0,
            };
            if child_count != 0 {
                child_refs = facts::accepted(&evidence, root, instance, child_count);
                if child_refs.is_some() && !dispatch_released {
                    if fs::write(project.path().join("release-dispatch"), b"release").is_err() {
                        break "fixture dispatch release failed";
                    }
                    dispatch_released = true;
                }
            }

            if !task.completed.is_empty() {
                let registrations = facts::registration_count(&evidence, &origin);
                let parked_receipt = facts::host_results(&evidence, root, instance, &origin)
                    .any(|r| r["toolId"] == "anywork_wait" && r["data"]["reason"] == "parked");
                park.registration_seen = registrations != 0 || parked_receipt;
                if registrations > 1
                    || task.expected.get(1).is_some_and(|next| {
                        facts::has_registration(&evidence, &serde_json::json!(next))
                    })
                {
                    break "host.repeated_park";
                }
                if park.registration_seen {
                    let known_targets = if matches!(scenario.id, "L4" | "L4-CANCEL") {
                        child_refs
                            .as_ref()
                            .map(facts::child_targets)
                            .unwrap_or_default()
                    } else {
                        let mut accepted = facts::programs(&evidence, root, instance, &origin);
                        if !scenario.dependent_program() {
                            accepted.extend(
                                facts::accepted_child_refs(&evidence, root, instance)
                                    .into_iter()
                                    .map(ExactTarget::ChildRun),
                            );
                        }
                        facts::registered_targets(&evidence, &origin, &accepted).unwrap_or_default()
                    };
                    let key =
                        facts::exact_park_key(&evidence, &origin, &known_targets, "parkRegistered");
                    park.exact_key = key.is_some();
                    if let Some(key) = &key {
                        let phase = |name| {
                            facts::exact_phase(&evidence, &origin, &known_targets, name, key)
                        };
                        park.armed = phase("parkArmed");
                        park.revoked = phase("parkRevoked");
                        park.claimed = phase("parkClaimed");
                        let admissions = facts::admissions(&evidence, &origin, &known_targets, key);
                        if admissions.len() > 1
                            || (scenario.intent == Intent::CancelPark && !admissions.is_empty())
                        {
                            break "host.unexpected_continuation";
                        }
                        if let [admitted] = admissions.as_slice() {
                            let id = serde_json::from_value::<pl_studio_runtime::AcpRunId>(
                                (*admitted).clone(),
                            )
                            .ok();
                            if !id.is_some_and(|next| {
                                next.instance == run.instance && next.sequence > run.sequence
                            }) || task.expected.get(1).is_some_and(|seen| Some(*seen) != id)
                            {
                                break "admission_identity_mismatch";
                            }
                            admitted_run = id;
                        }
                        park.exact_admission =
                            admitted_run.is_some() && task.expected.get(1).copied() == admitted_run;
                        if phase("parkAdmissionUnknown") {
                            break "admission_unknown";
                        }
                        terminal_status = park_status(
                            &evidence,
                            &known_targets,
                            scenario.intent == Intent::CancelPark,
                        );
                        park.settled = terminal_status.is_some();
                        if terminal_status == Some("unexpected_terminal") {
                            break "park target ended unexpectedly";
                        }
                    }
                }

                // Registered is emitted synchronously by the Host before it returns `parked`.
                // Take the trace cut after receiving the SDK completion; if a receipt or
                // continuation independently indicates a park, reconcile its facts instead.
                let catalogue = evidence
                    .iter()
                    .rev()
                    .find(|r| {
                        r["kind"] == "acp_host_catalog" && r["callerAgentId"] == root.as_str()
                    })
                    .map(super::trace::catalog_capabilities);
                let held_program = scenario.held_program();
                if !park.registration_seen
                    && catalogue.as_ref().is_some_and(|c| !c.park_supported())
                    && (scenario.intent != Intent::NormalWork || held_program)
                {
                    break "park unsupported";
                }
                let no_park = !park.registration_seen
                    && catalogue.as_ref().is_some_and(|caps| {
                        !caps.park_supported()
                            || trace_coverage(
                                &evidence,
                                root,
                                instance,
                                std::slice::from_ref(&origin),
                            )
                            .complete_v4
                    });
                if no_park && scenario.intent != Intent::NormalWork {
                    break "park.not_registered";
                }
                if let Err(reason) = task.reconcile(now, &park, no_park) {
                    break reason;
                }
                if task.phase == Phase::Finished {
                    break "completed";
                }

                // Existing child and new Program barriers never release before confirmed arm
                // at this origin's normal EndTurn. A held Program must have really started.
                let program_started = !held_program
                    || project.read("program-executions").as_deref() == Some("start\n");
                if park.armed && program_started && !released {
                    if scenario.intent == Intent::CancelPark && !cancelled {
                        match tokio::time::timeout_at(
                            scenario_deadline.into(),
                            self.runtime
                                .acp()
                                .interrupt_session(open.target.clone(), run),
                        )
                        .await
                        {
                            Ok(Ok(())) => cancelled = true,
                            Ok(Err(error)) => {
                                eprintln!("acp_wait_live: park stop rejected: {:?}", error.kind);
                                break "park stop rejected";
                            }
                            Err(_) if Instant::now() >= account_deadline => {
                                break "account budget exhausted";
                            }
                            Err(_) => break "scenario wall deadline exceeded",
                        }
                    }
                    if scenario.intent != Intent::CancelPark || park.revoked {
                        let release = if held_program {
                            "release-program"
                        } else {
                            "release-child"
                        };
                        // For Program CancelPark specifically, Stop cancels the original
                        // Program. Never release it; require its published cancelled terminal.
                        if !(held_program && cancelled)
                            && (held_program || child_refs.is_some())
                            && fs::write(project.path().join(release), b"release").is_err()
                        {
                            break "fixture target release failed";
                        }
                        released = true;
                    }
                }
                // The quiet period starts after the real, exact terminal, not the Stop reply.
                if cancelled && park.revoked && park.settled {
                    cancel_deadline.get_or_insert_with(|| now + CANCEL_WINDOW);
                }
            }
            let remaining = task
                .deadline()
                .min(cancel_deadline.unwrap_or(scenario_deadline))
                .saturating_duration_since(Instant::now());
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
                    if let Err(reason) = task.started(run) {
                        record.continuation_prompt_count += 1;
                        break reason;
                    }
                }
                Ok(Some(AcpSessionEvent::Completed { completed })) => {
                    let normal = completed.local_stop.is_none()
                        && completed.result.as_ref().is_ok_and(|response| {
                            response.stop_reason
                                == pl_studio_runtime::acp_schema::StopReason::EndTurn
                        });
                    match task.complete(completed.run, normal) {
                        Err(reason) => break reason,
                        Ok(false) => continue,
                        Ok(true) => {}
                    }
                    completions.push(std::mem::take(&mut current));
                    if completions.len() == 1 {
                        if matches!(scenario.id, "L4" | "L4-CANCEL")
                            && (project.read("child-done.txt").is_some()
                                || project.read("summary.txt").is_some())
                        {
                            break "child or summary existed before origin ended";
                        }
                        files_after_first_completion = scenario
                            .files
                            .iter()
                            .map(|(name, _)| project.read(name))
                            .collect();
                    }
                }
                Ok(Some(AcpSessionEvent::Failed { error })) => {
                    eprintln!("acp_wait_live: the session failed: {:?}", error.kind);
                    break "session failed";
                }
                Ok(Some(_)) | Err(_) => {}
                Ok(None) => break "the observation stream ended",
            }
        };
        if matches!(
            exit_reason,
            "scenario wall deadline exceeded" | "account budget exhausted"
        ) {
            // Let blocked fixture workers abort before Close; never release held work on failure.
            let _ = fs::write(project.path().join("abort-fixture"), b"abort");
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
        record.completion_count = task.completed.len() as u32;
        record.continuation_prompt_count += (task.expected.len() - 1) as u32;
        record.prompt_count = 1 + u64::from(record.continuation_prompt_count);
        record.expected_runs = std::iter::once(run).chain(admitted_run).collect();
        record.completed_runs = task.completed.clone();
        record.phase = Some(task.phase.label());
        record.park_target_status = if park.registration_seen {
            Some(terminal_status.unwrap_or(if park.exact_key { "pending" } else { "unknown" }))
        } else {
            None
        };
        if self.config.backend == Backend::Live
            && usize::try_from(record.prompt_count).ok() == Some(task.expected.len())
        {
            record.model_step_count = super::steps::measured_steps(
                &self.runtime,
                &open.target,
                &task.expected,
                scenario_deadline.into(),
            )
            .await;
        }
        let outcome = SessionOutcome {
            completions,
            continuation_prompts: record.continuation_prompt_count,
            stop_confirmed: cancelled,
            files_after_first_completion,
        };
        record.exit_reason = exit_reason.to_owned();
        // Only this root instance and observed SDK runs may contribute calls.
        let observed: Vec<_> = task
            .expected
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()?;
        let trace = trace_coverage(&final_facts, root, instance, &observed);
        self.apply_trace(record, &trace);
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
                project
                    .markers(scenario)
                    .all(|marker| initial.contains(marker)),
            );
        }
        if let Some(continuation) = outcome.completions.get(1) {
            record.marker_in_continuation_answer = Some(
                project
                    .markers(scenario)
                    .all(|marker| continuation.contains(marker)),
            );
        }
        if scenario.intent == Intent::CancelPark {
            record.cancel_without_revival = Some(
                outcome.stop_confirmed
                    && cancel_window_complete
                    && admitted_run.is_none()
                    && !facts::has_park_fact(&final_facts, &origin, "parkAdmitted")
                    && outcome.continuation_prompts == 0
                    && record.completion_count == 1,
            );
        }
        let assertion = evaluate(scenario, project, &outcome, record);
        record.assertion = assertion.status;
        record.assertion_detail = assertion.detail;
        if record.assertion == "pass"
            && scenario.id == "L3"
            && !child_refs.as_ref().is_some_and(|refs| {
                facts::reports(&final_facts, refs)
                    && facts::all_wait_exact(&final_facts, root, instance, &origin, refs)
            })
        {
            record.assertion = "unknown".to_owned();
            record.assertion_detail = "host.all_wait_identity_missing".to_owned();
        }
        if record.assertion == "pass" && scenario.dependent_program() {
            let programs = facts::programs(&final_facts, root, instance, &origin);
            let expected = if cancelled { "cancelled" } else { "succeeded" };
            let terminal_proven = if let Some(next) = admitted_run {
                !cancelled
                    && facts::program_park_terminal(
                        &final_facts,
                        &origin,
                        &programs,
                        &serde_json::json!(next),
                    )
            } else {
                programs
                    .iter()
                    .all(|id| facts::program_terminal(&final_facts, id) == Some(expected))
            };
            if programs.len() > 1 {
                record.assertion = "fail".to_owned();
                record.assertion_detail = "program.executed_more_than_once".to_owned();
            } else if programs.len() != 1 || !terminal_proven {
                record.assertion = "unknown".to_owned();
                record.assertion_detail = "program.original_terminal_unproven".to_owned();
            }
        }
        if !matches!(record.assertion.as_str(), "unsupported" | "pass") {
            let detail = match exit_reason {
                "account budget exhausted" => Some(("unknown", "budget.exhausted")),
                "admission_unknown" => Some(("unknown", "admission_unknown")),
                "completed" | "cancel window elapsed" => None,
                _ if park.registration_seen && !park.exact_key => {
                    Some(("unknown", "host.park_identity_missing"))
                }
                _ if matches!(
                    exit_reason,
                    "scenario wall deadline exceeded" | "continuation window elapsed"
                ) =>
                {
                    Some(("fail", task.phase.label()))
                }
                _ => Some(("fail", exit_reason)),
            };
            if let Some((status, code)) = detail {
                record.assertion = status.to_owned();
                record.assertion_detail = code.to_owned();
            }
        }
        if let Some(detail) = assertion.raw_detail {
            eprintln!("acp_wait_live: {detail}");
        }
        // Capture and judge all task evidence while the original owner/session is still open.
        self.runtime
            .acp()
            .close_session(open.target.clone())
            .await
            .map_err(|error| anyhow::anyhow!("close the ACP session failed: {error:?}"))?;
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
        record.apply_trace_summary(trace);
        if trace.complete_v4 || trace.version == Some(3) {
            record.host_mcp_calls = trace.calls.clone();
        }
        record.wait_strategy = trace.wait_strategy.unwrap_or("unknown");
        record.auto_result_inline = trace.auto_result_inline;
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
    random_marker: Option<String>,
}

impl ProjectFixture {
    pub fn create(artifacts: &Path, scenario: &Scenario, repeat: usize) -> Result<Self> {
        let directory = artifacts.join(format!("{}-{}", scenario.id, repeat));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory)?;
        let project = directory.join("project");
        std::fs::create_dir_all(&project)?;
        std::fs::write(project.join("seed.txt"), "7\n")?;
        let random_marker = scenario
            .dependent_program()
            .then(|| format!("ACPLIVE-{}", uuid::Uuid::new_v4()));
        let marker_values = if let Some(marker) = random_marker.as_deref() {
            vec![marker]
        } else if scenario.id == "L4-CANCEL" {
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
        Ok(Self {
            path: project,
            random_marker,
        })
    }

    fn markers<'a>(&'a self, scenario: &'a Scenario) -> impl Iterator<Item = &'a str> {
        scenario.markers.iter().map(|marker| self.expected(marker))
    }

    fn expected<'a>(&'a self, static_value: &'a str) -> &'a str {
        self.random_marker.as_deref().unwrap_or(static_value)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.path.join(name)).ok()
    }
}

fn trace_coverage(
    records: &[serde_json::Value],
    root: &str,
    instance: u64,
    runs: &[serde_json::Value],
) -> TraceSummary {
    let caller: Vec<_> = records
        .iter()
        .filter(|r| r["callerAgentId"].as_str() == Some(root))
        .collect();
    let scoped: Vec<_> = caller
        .iter()
        .filter(|value| {
            value["kind"] == "acp_host_catalog"
                || (value["runtimeInstance"].as_u64() == Some(instance)
                    && runs.contains(&value["run"]))
        })
        .map(|v| (*v).clone())
        .collect();
    let mut trace = summarize(&scoped);
    // Any capture with missing run/instance or an unexplained run on this
    // materialization is not proof of complete traffic or known zero counts.
    let unscoped = caller.iter().any(|value| {
        value["version"] == 4
            && matches!(
                value["kind"].as_str(),
                Some("acp_host_call_start" | "acp_host_call_terminal" | "acp_host_call_result")
            )
            && (value["runtimeInstance"].is_null()
                || (value["runtimeInstance"].as_u64() == Some(instance)
                    && !runs.contains(&value["run"])))
    });
    if unscoped {
        // Keep known positive observations, not zeros introduced by coverage.
        for count in [
            &mut trace.calls.run_code,
            &mut trace.calls.wait,
            &mut trace.calls.task,
            &mut trace.calls.discover,
            &mut trace.empty_waits,
            &mut trace.observation_deadlines,
        ] {
            if *count == Some(0) {
                *count = None;
            }
        }
        trace.complete_v4 = false;
        if trace.wait_strategy != Some("explicit_park") {
            trace.wait_strategy = None;
        }
    } else if trace.version.is_none() {
        let mut fallback = summarize_for(records, root, None, None);
        fallback.capabilities = trace.capabilities;
        trace = fallback;
    }
    trace
}

fn park_status(
    records: &[serde_json::Value],
    targets: &std::collections::BTreeSet<ExactTarget>,
    cancelling: bool,
) -> Option<&'static str> {
    let mut runs = std::collections::BTreeSet::new();
    let mut pending = false;
    let expected = if cancelling { "cancelled" } else { "succeeded" };
    for target in targets {
        match target {
            ExactTarget::ChildRun(run) => {
                runs.insert(run.clone());
            }
            ExactTarget::Program(_) => match facts::program_terminal(records, target) {
                Some(status) if status != expected => return Some("unexpected_terminal"),
                None => pending = true,
                Some(_) => {}
            },
        }
    }
    if pending || (!runs.is_empty() && !facts::reports(records, &runs)) {
        None
    } else if cancelling && runs.is_empty() {
        Some("cancelled")
    } else {
        Some("succeeded")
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
    if record.exit_reason == "park unsupported" {
        return unsupported;
    }
    if record.completion_count == 0 {
        return fail("session.did_not_complete", None);
    }
    if scenario.held_program() && project.read("program-executions").as_deref() != Some("start\n") {
        return fail("program.fixture_execution_count_mismatch", None);
    }
    if scenario.intent == Intent::CancelPark {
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
        if scenario.id == "L4-CANCEL"
            && (project.read("child-done.txt").as_deref() != Some("ACPLIVE-L4-MARKER")
                || project.read("summary.txt").is_some())
        {
            return fail("cancel.child_result_missing_or_summary_present", None);
        }
        if scenario.held_program()
            && (project.read("probe-marker.txt").is_some()
                || project.path().join("release-program").exists())
        {
            return fail("cancel.program_released_or_product_present", None);
        }
        // A cancelled park must not produce a further host prompt.
        let revived = outcome.continuation_prompts > 0 || record.completion_count > 1;
        return if revived {
            fail(
                "cancel.revived",
                Some("a cancelled parked wait produced a further host prompt".to_string()),
            )
        } else if record.cancel_without_revival != Some(true) {
            fail("cancel.observation_incomplete", None)
        } else {
            Assertion {
                status: "pass".to_string(),
                detail: "cancel.no_revival".to_string(),
                raw_detail: None,
            }
        };
    }
    if record.exit_reason != "completed" {
        return fail("session.logical_task_incomplete", None);
    }
    if scenario.intent == Intent::RequirePark
        || scenario.held_program()
        || outcome.continuation_prompts > 0
    {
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
        let held = scenario.intent == Intent::RequirePark || scenario.held_program();
        if held
            && project
                .markers(scenario)
                .any(|marker| initial.contains(marker))
        {
            return fail(
                "l4.marker_reported_before_the_continuation",
                Some("the marker was reported before the continuation".to_string()),
            );
        }
        if !project
            .markers(scenario)
            .all(|marker| continuation.contains(marker))
        {
            return fail(
                "l4.continuation_did_not_report_the_marker",
                Some("the continuation answer does not report the marker".to_string()),
            );
        }
        // The product of the continuation must not exist before it.
        for (index, (name, expected)) in scenario.files.iter().enumerate() {
            if held
                && outcome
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
                Some(content) if content == project.expected(expected) => {}
                Some(content) => {
                    return fail(
                        "l4.product_mismatch",
                        Some(output_mismatch(name, &content, project.expected(expected))),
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
    if !project
        .markers(scenario)
        .all(|marker| answer.contains(marker))
    {
        return fail(
            "answer.marker_missing",
            Some("the final answer does not report every marker".to_string()),
        );
    }
    for (name, expected) in scenario.files {
        match project.read(name) {
            Some(content) if content == project.expected(expected) => {}
            Some(content) => {
                return fail(
                    "product.mismatch",
                    Some(output_mismatch(name, &content, project.expected(expected))),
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
        .accounts()
        .save_acp(UpdateAcpAccountRequest {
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
        .settings()
        .read()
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
