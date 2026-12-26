use std::{
    fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use anyhow::{Context, Result, bail, ensure};
use clap::Parser;
use pl_provider_fixture::{
    FixtureLiveStatus, FixtureOptions, FixtureServer, GUI_SCENARIOS,
    GUI_TIMELINE_HISTORY_20K_REQUEST_BODY_BYTES, ReadyFile, RealtimeScope, WebSearchFault,
    WebSearchOptions, gui_history_fault_script, gui_history_lock_script, gui_mode_editor_script,
    gui_plan_recovery_script, gui_realtime_script, gui_script, gui_shutdown_script,
    gui_statistics_script, gui_stress_body_large_script, gui_stress_body_script, gui_stress_script,
    gui_timeline_history_20k_script, gui_timeline_history_script, gui_tool_scroll_script,
    gui_wait_events_script, gui_web_search_script, gui_websocket_recovery_script,
};
use tokio_util::sync::CancellationToken;

mod cli;

#[derive(Parser)]
struct Args {
    /// Serve the offline Harbor file task on loopback port 19321.
    #[arg(long)]
    harbor_smoke: bool,
    #[arg(long, default_value = "file", value_parser = ["file", "cancel"])]
    harbor_case: String,
    #[arg(long)]
    scenario: Option<String>,
    /// Load an ordered, offline HTTP/SSE or WebSocket regression script.
    #[arg(long, value_name = "PATH", conflicts_with_all = ["scenario","fault","mcp_stdio","lsp_stdio","tool_peer","harbor_smoke","feishu","model_catalog_check"])]
    case_file: Option<PathBuf>,
    #[arg(long, value_parser = ["stop-background"])]
    realtime_focus: Option<String>,
    /// Generate POSIX commands for the tool-scroll workspace on remote Linux.
    #[arg(long)]
    posix_exec: bool,
    /// Use the isolated SSH execution-domain script in place of the tool-scroll script.
    #[arg(long, requires = "posix_exec", conflicts_with = "resource_lifecycle")]
    execution_domains: bool,
    /// Observe idle Mode changes and a subsequent real root input.
    #[arg(long)]
    resource_lifecycle: bool,
    #[arg(long)]
    ready_file: Option<PathBuf>,
    #[arg(long)]
    requests_file: Option<PathBuf>,
    #[arg(long)]
    report_file: Option<PathBuf>,
    /// Live strict-script counters, rewritten whenever they change so a
    /// coordinator can prove a window without provider traffic mid-run.
    #[arg(long)]
    status_file: Option<PathBuf>,
    /// Optional web-search fault so the operator can observe an error path.
    #[arg(long, value_name = "NAME")]
    fault: Option<String>,
    /// Run the stdio MCP peer for normal shutdown acceptance.
    #[arg(long)]
    mcp_stdio: bool,
    /// Run the LSP peer for normal shutdown acceptance.
    #[arg(long)]
    lsp_stdio: bool,
    /// Run the background command peer for normal shutdown acceptance.
    #[arg(long)]
    tool_peer: bool,
    /// Coordination file the stdio peer records its pids into.
    #[arg(long, value_name = "PATH")]
    coord_file: Option<PathBuf>,
    /// Startup-cached model-list control file. Read once; later edits need a restart.
    #[arg(long, value_name = "PATH")]
    model_catalog_control: Option<PathBuf>,
    /// Named catalog inventory used instead of a control file (`a`, `b`, `empty`,
    /// `reject-all`, `reject-second`, `real`). `real` replays captured `/models`
    /// responses; it never reaches the network.
    #[arg(long, value_name = "NAME", conflicts_with = "model_catalog_control")]
    model_catalog_inventory: Option<String>,
    /// Probe the four `/models` endpoints and exit. Requires
    /// `--model-catalog-control` or `--model-catalog-inventory`.
    #[arg(long)]
    model_catalog_check: bool,
    /// Bind the HTTP listener to this loopback port so a restart can reuse `config.toml`.
    #[arg(long, value_name = "PORT")]
    bind_port: Option<u16>,
    /// Catalog GET evidence written on shutdown; never mixed into `--requests-file`.
    #[arg(long, value_name = "PATH")]
    model_catalog_requests: Option<PathBuf>,
    /// Run the isolated Feishu HTTP/WebSocket peer instead of the model fixture.
    ///
    /// Independent of [`GUI_SCENARIOS`]. Old CLI behaviour is unchanged when this
    /// flag is absent.
    #[arg(long)]
    feishu: bool,
    /// Drive an explicit Feishu peer observation and exit. Not a crate test.
    #[arg(long, requires = "feishu")]
    feishu_observe: bool,
}

impl Args {
    fn realtime_scope(&self) -> Result<RealtimeScope> {
        match self.realtime_focus.as_deref() {
            None => Ok(RealtimeScope::Full),
            Some("stop-background") => {
                ensure!(
                    self.scenario.as_deref() == Some("realtime-presentation"),
                    "--realtime-focus requires --scenario realtime-presentation"
                );
                Ok(RealtimeScope::StopBackground)
            }
            Some(value) => bail!("unknown realtime focus: {value}"),
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // The catalog probe runs exactly `<program> --version`; answer it before clap
    // (which would reject the unknown flag) so the configured server is marked
    // available and a real language-service query can start it. This only applies
    // to the fixture CLI.
    if std::env::args().skip(1).any(|arg| arg == "--version") {
        println!("anywork-shutdown-lsp {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let args = Args::parse();
    if args.harbor_smoke {
        return pl_provider_fixture::harbor::serve(args.harbor_case == "cancel").await;
    }
    let realtime_scope = args.realtime_scope()?;
    if args.mcp_stdio {
        let coord_file = args
            .coord_file
            .clone()
            .context("--coord-file is required with --mcp-stdio")?;
        return pl_provider_fixture::run_mcp_stdio(pl_provider_fixture::McpStdioOptions {
            coord_file,
        });
    }
    if args.lsp_stdio {
        let coord_file = args
            .coord_file
            .clone()
            .context("--coord-file is required with --lsp-stdio")?;
        return pl_provider_fixture::run_lsp_stdio(pl_provider_fixture::LspStdioOptions {
            coord_file,
        });
    }
    if args.tool_peer {
        let coord_file = args
            .coord_file
            .clone()
            .context("--coord-file is required with --tool-peer")?;
        return pl_provider_fixture::run_tool_peer(pl_provider_fixture::ToolPeerOptions {
            coord_file,
        });
    }
    if args.feishu {
        if args.feishu_observe {
            return pl_provider_fixture::feishu::run_feishu_observe(
                pl_provider_fixture::feishu::FeishuObserveOptions {
                    bind_port: args.bind_port,
                },
            )
            .await;
        }
        let ready_file = args
            .ready_file
            .clone()
            .context("--ready-file is required with --feishu")?;
        return pl_provider_fixture::feishu::run_feishu_cli(
            pl_provider_fixture::feishu::FeishuCliOptions {
                ready_file,
                requests_file: args.requests_file.clone(),
                report_file: args.report_file.clone(),
                status_file: args.status_file.clone(),
                bind_port: args.bind_port,
            },
        )
        .await;
    }
    let model_catalog = match (
        args.model_catalog_control.as_ref(),
        args.model_catalog_inventory.as_deref(),
    ) {
        (Some(path), None) => Some(pl_provider_fixture::ModelCatalogControl::load(path)?),
        (None, Some(name)) => Some(pl_provider_fixture::ModelCatalogControl::named(name)?),
        (None, None) => None,
        // clap already rejects this pair; keep the invariant explicit for any
        // future call site that bypasses the parser.
        (Some(_), Some(_)) => {
            bail!("--model-catalog-control cannot be combined with --model-catalog-inventory")
        }
    };
    if args.model_catalog_check {
        return check_catalog(&args, model_catalog).await;
    }
    let run = cli::prepare(&args, realtime_scope, model_catalog)?;
    let fixture = FixtureServer::start_with_options(run.steps, run.options).await?;
    cli::observe(&args, run.name, Arc::new(fixture)).await
}

async fn check_catalog(
    args: &Args,
    model_catalog: Option<pl_provider_fixture::ModelCatalogControl>,
) -> Result<()> {
    let control = model_catalog.context(
        "--model-catalog-check requires --model-catalog-control or --model-catalog-inventory",
    )?;
    let fixture = FixtureServer::start_with_options(
        Vec::new(),
        FixtureOptions {
            model_catalog: Some(control.clone()),
            bind_port: args.bind_port,
            ..FixtureOptions::default()
        },
    )
    .await?;
    pl_provider_fixture::model_catalog_self_check(fixture.address(), &control).await?;
    let hang_probes =
        pl_provider_fixture::model_catalog_kick_hang_probes(fixture.address(), &control).await;
    wait_for_hang_hits(&fixture, &control).await?;
    let report = fixture.shutdown().await?;
    for probe in hang_probes {
        let _ = probe.await;
    }
    if let Some(path) = args.model_catalog_requests.as_ref() {
        write_json(path, &report.catalog_hits)?;
    }
    Ok(())
}
async fn wait_for_hang_hits(
    fixture: &pl_provider_fixture::FixtureServer,
    control: &pl_provider_fixture::ModelCatalogControl,
) -> Result<()> {
    if !(control.openai.hang
        || control.openai_second.hang
        || control.deepseek.hang
        || control.mimo.hang)
    {
        return Ok(());
    }
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let hits = fixture.model_catalog_hits();
        if (!control.openai.hang || hits.openai.hits > 0)
            && (!control.openai_second.hang || hits.openai_second.hits > 0)
            && (!control.deepseek.hang || hits.deepseek.hits > 0)
            && (!control.mimo.hang || hits.mimo.hits > 0)
        {
            return Ok(());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "hang catalog probes did not register before shutdown"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

fn write_json(path: &std::path::Path, value: &impl serde::Serialize) -> Result<()> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(&mut temporary);
        serde_json::to_writer_pretty(&mut writer, value)?;
        writer.flush()?;
    }
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod realtime_focus_tests {
    use super::*;

    #[test]
    fn realtime_focus_cli_is_finite_and_preset_bound() {
        let full =
            Args::try_parse_from(["fixture", "--scenario", "realtime-presentation"]).unwrap();
        assert_eq!(full.realtime_scope().unwrap(), RealtimeScope::Full);
        for scenario in GUI_SCENARIOS {
            let args = Args::try_parse_from([
                "fixture",
                "--scenario",
                scenario,
                "--realtime-focus",
                "stop-background",
            ])
            .unwrap();
            if scenario == "realtime-presentation" {
                assert_eq!(
                    args.realtime_scope().unwrap(),
                    RealtimeScope::StopBackground
                );
            } else {
                assert!(args.realtime_scope().is_err(), "{scenario}");
            }
        }
        for value in ["full", "parallel", "", "stop-background "] {
            assert!(
                Args::try_parse_from([
                    "fixture",
                    "--scenario",
                    "realtime-presentation",
                    "--realtime-focus",
                    value,
                ])
                .is_err(),
                "{value}"
            );
        }
        let stdio = Args::try_parse_from([
            "fixture",
            "--mcp-stdio",
            "--realtime-focus",
            "stop-background",
        ])
        .unwrap();
        assert!(stdio.realtime_scope().is_err());
    }
}
