use super::*;

pub(crate) async fn observe(
    args: &Args,
    scenario: &str,
    fixture: Arc<FixtureServer>,
) -> Result<()> {
    let ready_file = args
        .ready_file
        .as_ref()
        .context("--ready-file is required for a listening fixture")?;
    let ready = ReadyFile {
        base_url: fixture.base_url(),
        ws_url: fixture.ws_url(),
        scenario: scenario.to_owned(),
    };
    write_json(ready_file, &ready)?;
    let mut status_watch = watch_status(args, &fixture);
    if let Err(error) = wait_for_stop(&mut status_watch).await {
        if let Some((stop, watcher)) = status_watch {
            stop.cancel();
            if !watcher.is_finished() {
                watcher.await.context("fixture status watcher failed")??;
            }
        }
        return Err(error);
    }
    finish(args, scenario, fixture, status_watch).await
}

fn watch_status(args: &Args, fixture: &Arc<FixtureServer>) -> Option<StatusWatch> {
    // The status watcher is a plain reader of the same script state the strict
    // match writes, so it can never reorder or mask a request; it only rewrites
    // the counters file when they change.
    let mut status_watch: Option<StatusWatch> = None;
    if let Some(path) = args.status_file.clone() {
        let fixture = Arc::clone(fixture);
        let stop = CancellationToken::new();
        let token = stop.clone();
        status_watch = Some((
            stop,
            tokio::spawn(async move {
                let mut written: Option<FixtureLiveStatus> = None;
                write_status(&path, &mut written, fixture.live_status())?;
                loop {
                    tokio::select! {
                        () = token.cancelled() => break,
                        () = tokio::time::sleep(std::time::Duration::from_millis(200)) => {
                            write_status(&path, &mut written, fixture.live_status())?;
                        }
                    }
                }
                Ok(())
            }),
        ));
    }
    status_watch
}

async fn finish(
    args: &Args,
    scenario: &str,
    fixture: Arc<FixtureServer>,
    status_watch: Option<StatusWatch>,
) -> Result<()> {
    let shutdown_started = Instant::now();
    let delegation_diagnostics =
        pl_provider_fixture::delegation::Scenario::parse(scenario).is_some();
    let mut diagnostic_error = None;
    if delegation_diagnostics {
        record_diagnostic_error(
            &mut diagnostic_error,
            write_shutdown_diagnostic("stop_received", shutdown_started, None),
        );
    }
    // Stop the read-only watcher first so the server can be unwrapped from its
    // Arc and shut down exactly once.
    if let Some((stop, watcher)) = status_watch {
        stop.cancel();
        let joined = watcher.await.context("fixture status watcher failed")?;
        joined?;
        if delegation_diagnostics {
            record_diagnostic_error(
                &mut diagnostic_error,
                write_shutdown_diagnostic("watcher_joined", shutdown_started, None),
            );
        }
    }
    let fixture = Arc::try_unwrap(fixture)
        .map_err(|_| anyhow::anyhow!("fixture status watcher still holds the server"))?;
    if delegation_diagnostics {
        record_diagnostic_error(
            &mut diagnostic_error,
            write_shutdown_diagnostic("server_unwrapped", shutdown_started, None),
        );
        record_diagnostic_error(
            &mut diagnostic_error,
            write_shutdown_diagnostic("fixture_shutdown_started", shutdown_started, None),
        );
    }
    let shutdown_result = fixture.shutdown().await;
    if delegation_diagnostics {
        record_diagnostic_error(
            &mut diagnostic_error,
            write_shutdown_diagnostic("fixture_shutdown_returned", shutdown_started, None),
        );
    }
    let report = match shutdown_result {
        Ok(report) => report,
        Err(error) => {
            // The failure is printed on its own `fixture_` line so the
            // coordinator keeps the reason even when the process exit status is
            // the only other signal.
            println!("fixture_failure=shutdown error: {}", one_line(&error));
            return Err(error).context("fixture shutdown failed");
        }
    };
    persist(
        args,
        scenario,
        &report,
        shutdown_started,
        &mut diagnostic_error,
    )?;
    diagnostic_error.map_or(Ok(()), Err)
}

fn persist(
    args: &Args,
    scenario: &str,
    report: &pl_provider_fixture::FixtureReport,
    shutdown_started: Instant,
    diagnostic_error: &mut Option<anyhow::Error>,
) -> Result<()> {
    let delegation_diagnostics =
        pl_provider_fixture::delegation::Scenario::parse(scenario).is_some();
    // A short replay may finish between polls. Persist the listener's final
    // counters even when verification below will reject the run.
    if let Some(path) = args.status_file.as_ref() {
        write_json(path, &report.final_status())?;
    }
    if let Some(path) = args.requests_file.as_ref() {
        if delegation_diagnostics {
            record_diagnostic_error(
                diagnostic_error,
                write_shutdown_diagnostic(
                    "requests_write_started",
                    shutdown_started,
                    Some(("requests_count", report.requests.len() as u64)),
                ),
            );
        }
        write_json(path, &report.requests)?;
        if delegation_diagnostics {
            match fs::metadata(path) {
                Ok(metadata) => record_diagnostic_error(
                    diagnostic_error,
                    write_shutdown_diagnostic(
                        "requests_persisted",
                        shutdown_started,
                        Some(("requests_bytes", metadata.len())),
                    ),
                ),
                Err(error) => record_diagnostic_error(
                    diagnostic_error,
                    Err(error).context("failed to read requests-file diagnostic metadata"),
                ),
            }
        }
    }
    if let Some(path) = args.model_catalog_requests.as_ref() {
        write_json(path, &report.catalog_hits)?;
    }
    if let Some(path) = args.report_file.as_ref() {
        write_json(path, &report.stress)?;
    }
    // Print the strict-match facts first so the coordinator can persist a
    // reviewable reason even when the scenario fails part way through.
    for line in report.diagnostic_lines() {
        println!("{line}");
    }
    // No extra context is attached: the verification message already names the
    // rejected request and the step it expected, and it has to stay the
    // outermost reason the coordinator records.
    report.verify()?;
    if let Some(scenario) = pl_provider_fixture::delegation::Scenario::parse(scenario) {
        let result = pl_provider_fixture::delegation::verify_requests(scenario, &report.requests);
        println!(
            "fixture_delegation_status={}",
            if result.is_ok() {
                "complete"
            } else {
                "incomplete"
            }
        );
        if let Err(error) = &result {
            println!("fixture_failure={}", one_line(error));
        }
        result?;
    }
    Ok(())
}
fn record_diagnostic_error(slot: &mut Option<anyhow::Error>, result: Result<()>) {
    if let Err(error) = result
        && slot.is_none()
    {
        *slot = Some(error);
    }
}

fn write_shutdown_diagnostic(
    stage: &str,
    started: Instant,
    metric: Option<(&str, u64)>,
) -> Result<()> {
    let elapsed_ms = started.elapsed().as_millis();
    let mut stderr = std::io::stderr().lock();
    match metric {
        Some((name, value)) => writeln!(
            stderr,
            "fixture_shutdown_stage={stage} elapsed_ms={elapsed_ms} {name}={value}"
        ),
        None => writeln!(
            stderr,
            "fixture_shutdown_stage={stage} elapsed_ms={elapsed_ms}"
        ),
    }
    .context("failed to write fixture shutdown diagnostic")?;
    stderr
        .flush()
        .context("failed to flush fixture shutdown diagnostic")
}

/// The owned status watcher handle; it is never detached, and its `Ok(())`
/// only happens after the stop token fired with every counter change written.
type StatusWatch = (
    CancellationToken,
    tokio::task::JoinHandle<anyhow::Result<()>>,
);

/// Maps the joined watcher outcome: success is only a cancelled watcher that
/// durably wrote every counter change.
fn status_watch_failed(joined: Result<anyhow::Result<()>, tokio::task::JoinError>) -> Result<()> {
    match joined {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(error.context("fixture status file cannot be kept fresh")),
        Err(error) => Err(anyhow::Error::new(error).context("fixture status watcher crashed")),
    }
}

/// Waits for the platform stop signal, or fails the run the moment the status
/// watcher cannot keep its evidence fresh: the status file is required
/// evidence, so a stale file must end the fixture with a non-zero exit
/// instead of surviving until a coordinator trusts an old value.
async fn wait_for_stop(status_watch: &mut Option<StatusWatch>) -> Result<()> {
    let watcher = async {
        match status_watch.as_mut() {
            Some((_, handle)) => handle.await,
            None => {
                std::future::pending::<Result<anyhow::Result<()>, tokio::task::JoinError>>().await
            }
        }
    };
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.context("failed to listen for ctrl-c"),
            _ = terminate.recv() => Ok(()),
            joined = watcher => status_watch_failed(joined),
        }
    }
    #[cfg(windows)]
    {
        let mut break_signal = tokio::signal::windows::ctrl_break()?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.context("failed to listen for ctrl-c"),
            _ = break_signal.recv() => Ok(()),
            joined = watcher => status_watch_failed(joined),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.context("failed to listen for ctrl-c"),
            joined = watcher => status_watch_failed(joined),
        }
    }
}

/// Writes the live counters whenever they changed.
///
/// The `written` marker only advances after the file is durably rewritten, and
/// a failed write is an error rather than a log line: the status file is
/// required evidence, so the fixture must stop with a non-zero exit instead of
/// letting a coordinator trust a stale value.
fn write_status(
    path: &std::path::Path,
    written: &mut Option<FixtureLiveStatus>,
    status: FixtureLiveStatus,
) -> Result<()> {
    if written.is_some_and(|previous| previous == status) {
        return Ok(());
    }
    write_json(path, &status)?;
    *written = Some(status);
    Ok(())
}

/// Flattens one failure reason so it occupies exactly one log line.
fn one_line(error: &anyhow::Error) -> String {
    error.to_string().replace(['\n', '\r'], " ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shutdown_persists_rejections_even_without_a_watcher_poll() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("status.json");
        let mut args = Args::try_parse_from(["fixture"])?;
        args.status_file = Some(path.clone());
        let fixture = Arc::new(FixtureServer::start(vec![]).await?);
        write_json(&path, &fixture.live_status())?;
        let response = reqwest::Client::new()
            .post(format!("{}/responses", fixture.base_url()))
            .json(&serde_json::json!({}))
            .send()
            .await?;
        assert!(response.status().is_client_error());
        assert!(finish(&args, "case-file", fixture, None).await.is_err());
        let status: serde_json::Value = serde_json::from_slice(&fs::read(path)?)?;
        assert_eq!(status["rejected"], 1);
        Ok(())
    }
}
