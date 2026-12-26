use super::*;
use pl_provider_fixture::{Step, timeline_concept::Control};
mod observe;
pub(crate) use observe::observe;

pub(crate) struct Run<'a> {
    pub name: &'a str,
    pub steps: Vec<pl_provider_fixture::Step>,
    pub options: FixtureOptions,
    // Keep the owned execution directory alive through verification and shutdown.
    _host_cwd: Option<tempfile::TempDir>,
}

pub(crate) fn prepare<'a>(
    args: &'a Args,
    realtime_scope: RealtimeScope,
    model_catalog: Option<pl_provider_fixture::ModelCatalogControl>,
) -> Result<Run<'a>> {
    if let Some(path) = &args.case_file {
        let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let case = pl_provider_fixture::fault::Scenario::from_json(&bytes)?;
        return Ok(Run {
            name: "regression",
            steps: case.into_steps(),
            options: FixtureOptions {
                model_catalog,
                bind_port: args.bind_port,
                ..Default::default()
            },
            _host_cwd: None,
        });
    }
    let name = validate_preset(args)?;
    let mut run = Run {
        name,
        steps: Vec::new(),
        options: preset_options(args, name, model_catalog)?,
        _host_cwd: None,
    };
    run.steps = preset_steps(&mut run, args, realtime_scope)?;
    Ok(run)
}

fn validate_preset(args: &Args) -> Result<&str> {
    let scenario = args
        .scenario
        .as_deref()
        .context("provide --scenario or --case-file")?;
    ensure!(
        GUI_SCENARIOS.contains(&scenario),
        "unknown fixture scenario: {scenario}"
    );
    ensure!(
        scenario != "timeline-history-20k" || cfg!(target_os = "linux"),
        "timeline-history-20k is supported only on Linux"
    );
    ensure!(
        !(args.posix_exec || args.resource_lifecycle) || scenario == "tool-scroll",
        "--posix-exec and --resource-lifecycle require --scenario tool-scroll"
    );
    ensure!(
        !args.execution_domains || cfg!(target_os = "linux"),
        "--execution-domains is supported only on Linux"
    );
    ensure!(
        args.fault.is_none() || scenario == "web-search",
        "--fault requires --scenario web-search"
    );
    Ok(scenario)
}

fn preset_options(
    args: &Args,
    scenario: &str,
    model_catalog: Option<pl_provider_fixture::ModelCatalogControl>,
) -> Result<FixtureOptions> {
    let fault = match args.fault.as_deref() {
        None => None,
        Some(value) => Some(
            WebSearchFault::parse(value)
                .ok_or_else(|| anyhow::anyhow!("unknown fixture fault: {value}"))?,
        ),
    };
    Ok(FixtureOptions {
        omit_accepted_bodies: false,
        request_body_limit: (scenario == "timeline-history-20k")
            .then_some(GUI_TIMELINE_HISTORY_20K_REQUEST_BODY_BYTES),
        web_search: (scenario == "web-search").then_some(WebSearchOptions { fault }),
        provider_usage: scenario == "provider-usage",
        model_catalog,
        bind_port: args.bind_port,
        wait_events: scenario == "wait-events",
        agent_definitions: None,
        delegation: pl_provider_fixture::delegation::Scenario::parse(scenario),
        timeline_concept: None,
    })
}

fn preset_steps(
    run: &mut Run<'_>,
    args: &Args,
    realtime_scope: RealtimeScope,
) -> Result<Vec<Step>> {
    Ok(match run.name {
        "gui" => gui_script(),
        "markdown-layout" => pl_provider_fixture::markdown_layout::script(),
        "skill-activity" => pl_provider_fixture::skill_activity_script(),
        "storage-compaction" => pl_provider_fixture::gui_storage_compaction_script(),
        "tool-scroll" if args.execution_domains => {
            pl_provider_fixture::gui_execution_domains_script()
        }
        "tool-scroll" => {
            gui_tool_scroll_script(cfg!(windows) && !args.posix_exec, args.resource_lifecycle)
        }
        "stress" => gui_stress_script(),
        "stress-body" => gui_stress_body_script(),
        "stress-body-large" => gui_stress_body_large_script(),
        "timeline-history" => gui_timeline_history_script(),
        "timeline-history-20k" => gui_timeline_history_20k_script(),
        "statistics" => gui_statistics_script(),
        "sidebar-profile-load" => pl_provider_fixture::sidebar_profile_script(),
        "timeline-concept" => run.controlled(Control::default(), Control::script),
        "timeline-boundary" => run.controlled(Control::boundary(), Control::boundary_script),
        "media-handoff" => run.controlled(Control::default(), Control::media_handoff_script),
        "question-history" => run.controlled(Control::questions(), Control::question_script),
        "message-submission" => run.controlled(
            Control::message_submission(),
            Control::message_submission_script,
        ),
        "realtime" | "realtime-presentation" => run.realtime(args, realtime_scope)?,
        "history-lock" => gui_history_lock_script(),
        "history-fault" => gui_history_fault_script(),
        "plan-recovery" => gui_plan_recovery_script(),
        "mode-editor" => gui_mode_editor_script(),
        "context-replay-recovery" => pl_provider_fixture::gui_context_replay_recovery_script(),
        "websocket-recovery" => gui_websocket_recovery_script(),
        "call-lifecycle-recovery" => pl_provider_fixture::gui_call_lifecycle_recovery_script(),
        "web-search" => gui_web_search_script(),
        "shutdown" => gui_shutdown_script(),
        "provider-usage" => gui_script(),
        "wait-events" => gui_wait_events_script(),
        "conversation-read-work" => Vec::new(),
        name if pl_provider_fixture::delegation::Scenario::parse(name).is_some() => Vec::new(),
        value => bail!("unknown fixture scenario: {value}"),
    })
}

impl Run<'_> {
    fn controlled(
        &mut self,
        control: Control,
        script: impl FnOnce(&Control) -> Vec<Step>,
    ) -> Vec<Step> {
        let steps = script(&control);
        self.options.timeline_concept = Some(control);
        steps
    }

    fn realtime(&mut self, args: &Args, scope: RealtimeScope) -> Result<Vec<Step>> {
        let directory = realtime_host_cwd_directory(args.ready_file.as_deref())?;
        let path = directory.path().to_str().with_context(|| {
            format!(
                "realtime host cwd directory is not valid UTF-8: {}",
                directory.path().display()
            )
        })?;
        let steps = if self.name == "realtime-presentation" {
            self.controlled(Control::realtime(), |control| {
                control.realtime_script(path, scope)
            })
        } else {
            gui_realtime_script(path, None, RealtimeScope::Full)
        };
        self._host_cwd = Some(directory);
        Ok(steps)
    }
}

/// The existing host directory the realtime host-cwd command runs in.
///
/// It is created inside the scenario isolation environment that already holds
/// the coordination files, which keeps it outside the session's project
/// workspace and away from shared global temporary directories. A coordination
/// path that cannot host it, an unresolvable location or a failed creation is an
/// error naming the attempted directory; the returned guard owns the directory
/// until the fixture has shut down.
fn realtime_host_cwd_directory(ready_file: Option<&Path>) -> Result<tempfile::TempDir> {
    let coordination = ready_file
        .and_then(Path::parent)
        .filter(|parent| !parent.as_os_str().is_empty())
        .context(
            "--ready-file must name a file inside the scenario isolation directory \
             that hosts the realtime cwd directory",
        )?;
    tempfile::Builder::new()
        .prefix("realtime-host-cwd-")
        .tempdir_in(coordination)
        .with_context(|| {
            format!(
                "failed to create the realtime host cwd directory in {}",
                coordination.display()
            )
        })
}
