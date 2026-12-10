//! Opt-in live acceptance entry for the ACP wait contract (issue #837, §5).
//!
//! The entry is a separate integration target so that it never joins the
//! default test run. It is opt-in, isolated and never touches credentials:
//!
//! ```sh
//! ANYWORK_ACP_LIVE_TEST=1 ANYWORK_ACP_LIVE_HOME=/path/to/isolated-home \
//! ANYWORK_ACP_LIVE_ACCOUNT_ID=<configured-account-id> \
//! cargo test -p pl-studio-runtime --test acp_wait_live -- --ignored --nocapture
//! ```
//!
//! `ANYWORK_ACP_LIVE_BACKEND=fixture` runs the same harness against the
//! deterministic local peer that ships with this target. The variant label
//! (`ANYWORK_ACP_LIVE_VARIANT=baseline|candidate`) only labels the report; it
//! never changes the flow.
#![recursion_limit = "256"]

#[path = "acp_wait_live_support/mod.rs"]
mod support;

use std::time::Instant;

use support::config::{ConfigError, LiveConfig};
use support::driver::{Driver, Startup};
use support::metrics::{ReportWriter, RunRecord};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires an explicitly configured ACP account and an isolated home"]
async fn acp_wait_live_scenarios() {
    let config = match LiveConfig::load() {
        Ok(config) => config,
        Err(ConfigError::NotOptedIn) => {
            report_skip(
                &LiveConfig::skip_defaults(),
                "ANYWORK_ACP_LIVE_TEST is not set to 1",
            );
            return;
        }
        Err(error) => {
            eprintln!("acp_wait_live: invalid opt-in settings: {error}");
            report_skip(&LiveConfig::skip_defaults(), "harness.invalid_opt_in");
            return;
        }
    };
    let scenarios = match support::scenario::select(&config.scenarios) {
        Ok(scenarios) => scenarios,
        Err(reason) => {
            eprintln!("acp_wait_live: invalid scenario selection: {reason}");
            report_skip(&config, "harness.invalid_scenario");
            return;
        }
    };
    assert!(
        config.backend == support::config::Backend::Fixture
            || !scenarios.iter().any(|scenario| scenario.held_program()),
        "held Program regression scenarios require the isolated fixture backend"
    );
    let report_config = config.clone();
    let repeats = config.repeats;
    let started = Instant::now();
    let account_deadline = started + config.budget;
    let driver = match Driver::start(config).await {
        Ok(Startup::Ready(driver)) => driver,
        Ok(Startup::Skipped(reason)) => {
            eprintln!(
                "acp_wait_live: account is not configured or the backend is unavailable: {reason}"
            );
            report_skip(&report_config, "backend.unavailable");
            return;
        }
        Err(error) => {
            eprintln!("acp_wait_live: startup error: {error:#}");
            report_skip(&report_config, "harness.startup_failed");
            return;
        }
    };
    eprintln!(
        "acp_wait_live: the host MCP evidence capture is {} (self check {})",
        driver
            .evidence
            .init_error()
            .map(|error| format!("unavailable: {error}"))
            .unwrap_or_else(|| "installed".to_string()),
        driver.evidence.self_check(),
    );
    let (mut writer, jsonl_path, markdown_path) =
        match ReportWriter::create(&driver.config.artifacts, &report_stem(&driver.config)) {
            Ok(report) => report,
            Err(error) => panic!("create the live report: {error}"),
        };
    let mut records: Vec<RunRecord> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    for scenario in &scenarios {
        let repeats = repeats.min(scenario.repeats);
        for repeat in 1..=repeats {
            if started.elapsed() >= driver.config.budget {
                let mut skipped = RunRecord::new(
                    &driver.config.variant,
                    driver.config.backend.label(),
                    scenario.id,
                    repeat,
                );
                skipped.assertion = "skipped".to_string();
                skipped.assertion_detail = "the run budget was exhausted".to_string();
                skipped.exit_reason = "budget exhausted".to_string();
                records.push(skipped);
                continue;
            }
            let record = driver
                .run_once(scenario, repeat, account_deadline)
                .await
                .unwrap_or_else(|_| {
                    let mut failed = RunRecord::new(
                        &driver.config.variant,
                        driver.config.backend.label(),
                        scenario.id,
                        repeat,
                    );
                    failed.assertion = "fail".to_string();
                    failed.functional_result = "fail".to_string();
                    failed.assertion_detail = "harness.error".to_string();
                    failed.exit_reason = "harness error".to_string();
                    failed
                });
            eprintln!(
                "acp_wait_live {}#{} [{}] -> {} ({})",
                record.scenario,
                record.repeat,
                scenario.title,
                record.assertion,
                record.assertion_detail
            );
            records.push(record);
        }
    }
    notes.push(format!(
        "the run budget was {} minutes and the scenario deadline was {} minutes",
        driver.config.budget.as_secs() / 60,
        driver.config.scenario_deadline.as_secs() / 60
    ));
    if driver.config.backend == support::config::Backend::Fixture {
        notes.push(
            "the fixture backend drives the Host MCP directly; the child artifacts are written \
by the deterministic peer and the counts measure protocol traffic, not model steps"
                .to_string(),
        );
    } else {
        notes.push(
            "Host MCP counts come from the available directed trace. Missing evidence remains unknown; tool call counts are not model step counts."
                .to_string(),
        );
    }
    writer
        .write_summary(&records, &notes)
        .unwrap_or_else(|error| panic!("write the live summary: {error}"));
    for record in &records {
        writer
            .write_record(record)
            .unwrap_or_else(|error| panic!("write the live record: {error}"));
    }
    eprintln!(
        "acp_wait_live report: {} and {}",
        jsonl_path.display(),
        markdown_path.display()
    );
    driver.shutdown().await;
    let failures = records
        .iter()
        .filter(|record| matches!(record.assertion.as_str(), "fail" | "unknown"))
        .map(|record| {
            format!(
                "{}#{}: {} ({})",
                record.scenario, record.repeat, record.assertion_detail, record.exit_reason
            )
        })
        .collect::<Vec<_>>();
    assert!(
        failures.is_empty(),
        "the live acceptance run failed:\n{}",
        failures.join("\n")
    );
}

fn report_stem(config: &LiveConfig) -> String {
    format!("acp-live-{}-{}", config.variant, config.backend.label())
}

/// Records a skip with its reason. A skip is never reported as a pass.
fn report_skip(config: &LiveConfig, reason: &str) {
    let mut record = RunRecord::new(&config.variant, config.backend.label(), "none", 0);
    record.assertion = "skipped".to_string();
    record.assertion_detail = reason.to_string();
    record.exit_reason = "skipped".to_string();
    eprintln!("acp_wait_live: SKIPPED — {reason}");
    if let Ok((mut writer, jsonl_path, markdown_path)) =
        ReportWriter::create(&config.artifacts, &report_stem(config))
    {
        let _ = writer.write_record(&record);
        let _ = writer.write_summary(&[record], &[reason.to_string()]);
        eprintln!(
            "acp_wait_live skip report: {} and {}",
            jsonl_path.display(),
            markdown_path.display()
        );
    }
}
