use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use pl_acp::session::{Session, Snapshot, SuccessfulPromptWindow};
use tokio::sync::watch;

use super::super::{agy_telemetry, projection};
use super::AcpResources;
use crate::AcpMeasuredThroughput;
use crate::studio::runtime::acp_launch::{AcpThroughputSource, AntigravityArchive};

impl AcpResources {
    pub(in crate::studio::runtime::acp_business) fn subscribe_throughput(
        &self,
    ) -> watch::Receiver<Option<AcpMeasuredThroughput>> {
        self.measured_throughput.subscribe()
    }

    pub(in crate::studio::runtime::acp_business) fn throughput_snapshot(
        &self,
        snapshot: &Snapshot,
    ) -> Option<AcpMeasuredThroughput> {
        let current = self.measured_throughput.borrow();
        let measurement = current.as_ref()?;
        let completed = snapshot.last_completed.as_ref()?;
        let latest_text = snapshot
            .latest_text_performance
            .map(|text| text.run.sequence);
        (measurement.run.instance == completed.run.instance
            && measurement.run.sequence <= completed.run.sequence
            && latest_text.is_none_or(|sequence| sequence <= measurement.run.sequence))
        .then(|| measurement.clone())
    }

    pub(in crate::studio::runtime::acp_business) async fn start_throughput_projection(
        self: &Arc<Self>,
        source: AcpThroughputSource,
        session: &Session,
        session_id: &str,
    ) {
        let Ok(snapshot) = session.snapshot().await else {
            return;
        };
        let Some(database) = database_for(&source, &snapshot, session_id) else {
            return;
        };
        let mut owned = self.owned.lock().await;
        if self.cancellation.is_cancelled() {
            return;
        }
        let cancellation = self.cancellation.clone();
        let measurement = self.measured_throughput.clone();
        let session = session.clone();
        let mut changes = session.completion_changes();
        owned.throughput_join = Some(tokio::spawn(async move {
            let mut seen = 0;
            let mut total = agy_telemetry::TurnUsage {
                output_tokens: 0,
                response_millis: 0,
                calls: 0,
            };
            loop {
                let sequence = *changes.borrow_and_update();
                if sequence > seen {
                    seen = sequence;
                    let Ok(snapshot) = session.snapshot().await else {
                        break;
                    };
                    if let Some(done) = snapshot.last_completed
                        && done.completion_sequence == sequence
                        && let Some(window) = done.successful_prompt_window
                    {
                        if cancellation.is_cancelled() {
                            break;
                        }
                        let result =
                            read_usage(&database, source.archive, window, &cancellation).await;
                        if let Some(usage) = result {
                            session.with_idle_completion(done.run, || {
                                if cancellation.is_cancelled() {
                                    return;
                                }
                                total.output_tokens =
                                    total.output_tokens.saturating_add(usage.output_tokens);
                                total.response_millis =
                                    total.response_millis.saturating_add(usage.response_millis);
                                total.calls = total.calls.saturating_add(usage.calls);
                                measurement.send_replace(Some(AcpMeasuredThroughput {
                                    run: projection::run(done.run),
                                    output_tokens: total.output_tokens,
                                    response_millis: total.response_millis,
                                    calls: total.calls,
                                }));
                            });
                        }
                    }
                }
                tokio::select! {
                    biased;
                    () = cancellation.cancelled() => break,
                    result = changes.changed() => if result.is_err() { break; },
                }
            }
        }));
    }
}

fn database_for(source: &AcpThroughputSource, snapshot: &Snapshot, id: &str) -> Option<PathBuf> {
    let server = snapshot.server_info.as_ref()?;
    let version = semver::Version::parse(&server.version).ok()?;
    if server.name != source.archive.peer_name() || version.major != 1 {
        return None;
    }
    let id = uuid::Uuid::parse_str(id).ok()?;
    Some(source.conversations.join(format!("{id}.db")))
}

async fn read_usage(
    database: &Path,
    archive: AntigravityArchive,
    window: SuccessfulPromptWindow,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Option<agy_telemetry::TurnUsage> {
    use agy_telemetry::PromptMatch;

    let prompt = match archive {
        AntigravityArchive::Cli => PromptMatch::LastUserText(window.text.last_user_text),
        AntigravityArchive::Standalone => {
            PromptMatch::SpaceJoinedText(window.text.space_joined_text?)
        }
    };
    // Some releases commit the trajectory just after the protocol response.
    // Keep the opposite bound fixed across attempts so a new turn cannot enter
    // this lookup when the writer makes another commit.
    let mut previous = None;
    for delay in [0, 75, 150] {
        tokio::select! {
            biased;
            () = cancellation.cancelled() => return None,
            () = tokio::time::sleep(Duration::from_millis(delay)) => {},
        }
        let current =
            agy_telemetry::read_turn(database, window.started_at, window.finished_at, prompt).await;
        if current.is_some() && current == previous {
            return current;
        }
        previous = current;
    }
    None
}
