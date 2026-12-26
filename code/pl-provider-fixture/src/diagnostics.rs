use crate::{
    FieldMismatch, GUI_HISTORY_FAULT_LINES, GUI_HISTORY_FAULT_STEP_MILLIS,
    GUI_REALTIME_REASONING_LINES, GUI_REALTIME_REASONING_STEP_MILLIS,
    is_provider_usage_owned_reject, model_catalog, provider_usage, single_line,
};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub body: Value,
    pub accepted: bool,
    /// Strict-match facts for a rejected request. Scenario-owned text only: the
    /// caller's prompt and payload stay out of the diagnostic so the fixture log
    /// can be kept without persisting user content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<RejectDiagnostic>,
}

/// Why one request did not match the strict script.
///
/// The category names the failed comparison; the prompt fields describe the
/// step the script expected at the cursor, which is a fixture constant rather
/// than anything the caller sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RejectDiagnostic {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<FieldMismatch>,
    pub category: String,
    pub expected_method: Option<String>,
    pub expected_path: Option<String>,
    /// `prompt`, `delivery`, `tool_output` or `exact` for the step the cursor expected.
    pub expected_kind: String,
    pub expected_prompt: Option<String>,
    pub expected_step: Option<usize>,
    /// Whether the request carried a resolvable last user message at all.
    pub actual_prompt_present: bool,
    /// Whether that message text equalled the expected scenario prompt.
    pub prompt_matches_expected: bool,
    /// Whether any user-role message carried the expected delivery marker.
    ///
    /// Separates "the delivered result never reached the request" from "it was
    /// present but the last user message was something else".
    pub delivery_seen: bool,
    /// Whether the request carried the expected committed tool output for the
    /// expected call identity.
    ///
    /// Separates "the tool result never reached the request" from "it was present
    /// but the step's other facts did not match", so a fault-acceptance request
    /// issued before the tool ran is diagnosable without echoing tool output.
    #[serde(default)]
    pub tool_output_seen: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadyFile {
    pub base_url: String,
    pub ws_url: String,
    pub scenario: String,
}

pub struct FixtureReport {
    pub requests: Vec<RecordedRequest>,
    pub consumed_steps: usize,
    pub expected_steps: usize,
    pub remaining_optional: bool,
    pub stress: Option<StressReport>,
    pub catalog_hits: model_catalog::ModelCatalogRequestReport,
    pub(crate) expected_stress_events: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StressReport {
    pub emitted_events: usize,
    /// UTF-8 bytes of provider text the fixture actually emitted.
    ///
    /// This is the synthetic provider's own output size, not the bytes the
    /// bridge (FRB) transfers to the Flutter isolate, so it must never be read
    /// as an FRB transfer-volume measurement.
    #[serde(default)]
    pub emitted_bytes: usize,
    pub elapsed_millis: u128,
    pub started_unix_millis: u128,
    pub finished_unix_millis: Option<u128>,
}

/// A mid-run snapshot of the strict script counters, written by the optional
/// fixture status watcher so an acceptance coordinator can prove a window had no
/// provider traffic without waiting for the fixture to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureLiveStatus {
    pub accepted: usize,
    pub rejected: usize,
    pub total: usize,
    pub consumed_steps: usize,
    pub expected_steps: usize,
    /// Every step left at the cursor is optional, i.e. **every required step has
    /// been consumed**. The `concurrent-stop` phase waits for this to flip before
    /// it takes the writer lock, so the background-tool turn's required receipt
    /// continuation is really accepted by the strict script before the close is
    /// released; the final gate re-reads it so an unconsumed required step fails
    /// the run instead of hiding behind an accepted-request count.
    #[serde(default)]
    pub remaining_optional: bool,
}

#[derive(Default)]
pub(crate) struct StressProgress {
    pub(crate) started: Option<std::time::Instant>,
    pub(crate) finished: Option<std::time::Instant>,
    pub(crate) started_unix_millis: u128,
    pub(crate) finished_unix_millis: Option<u128>,
    pub(crate) emitted: usize,
    pub(crate) emitted_bytes: usize,
}

impl FixtureLiveStatus {
    pub(crate) fn snapshot(
        requests: &[RecordedRequest],
        consumed_steps: usize,
        expected_steps: usize,
        remaining_optional: bool,
    ) -> Self {
        let accepted = requests.iter().filter(|request| request.accepted).count();
        Self {
            accepted,
            rejected: requests.len() - accepted,
            total: requests.len(),
            consumed_steps,
            expected_steps,
            remaining_optional,
        }
    }
}

impl FixtureReport {
    /// Final counters after the listener and all upgraded connections have stopped.
    pub fn final_status(&self) -> FixtureLiveStatus {
        FixtureLiveStatus::snapshot(
            &self.requests,
            self.consumed_steps,
            self.expected_steps,
            self.remaining_optional,
        )
    }

    fn script_complete(&self) -> bool {
        self.remaining_optional
            && !self
                .requests
                .iter()
                .any(provider_usage::is_unexpected_reject)
    }

    pub fn verify(&self) -> Result<()> {
        if let Some(expected) = self.expected_stress_events {
            let actual = self
                .stress
                .as_ref()
                .map_or(0, |stress| stress.emitted_events);
            if actual != expected {
                bail!("fixture stress stream incomplete: emitted {actual}/{expected} data events");
            }
        }
        let script_complete = self.script_complete();
        if !script_complete {
            let accepted = self.requests.iter().filter(|r| r.accepted).count();
            let rejected = self.requests.len() - accepted;
            let owned = self
                .requests
                .iter()
                .filter(|request| is_provider_usage_owned_reject(request))
                .count();
            let unexpected = rejected - owned;
            bail!(
                "fixture script consumed {}/{} steps with {accepted} accepted, {rejected} rejected ({owned} owned, {unexpected} unexpected); {}",
                self.consumed_steps,
                self.expected_steps,
                self.first_reject_detail()
            );
        }
        Ok(())
    }

    /// One-line reason for the first rejected request, or a summary when every
    /// request was accepted but steps were still unconsumed.
    fn first_reject_detail(&self) -> String {
        let Some(request) = self
            .requests
            .iter()
            .find(|request| provider_usage::is_unexpected_reject(request))
        else {
            return "every request was accepted but the script did not reach its last step"
                .to_owned();
        };
        let mut detail = format!("rejected {} {}", request.method, request.path);
        let Some(diagnostic) = &request.diagnostic else {
            detail.push_str(": no scripted step was available");
            return detail;
        };
        detail.push_str(&format!(": {}", diagnostic.category));
        if let Some(step) = diagnostic.expected_step {
            let method = diagnostic.expected_method.as_deref().unwrap_or("any");
            let path = diagnostic.expected_path.as_deref().unwrap_or("any");
            detail.push_str(&format!(
                "; expected step {step} {} ({method} {path})",
                diagnostic.expected_kind
            ));
        }
        if let Some(prompt) = diagnostic.expected_prompt.as_deref() {
            detail.push_str(&format!(
                "; expected {} \"{}\"",
                diagnostic.expected_kind,
                single_line(prompt)
            ));
        }
        if let Some(field) = &diagnostic.field {
            detail.push_str(&format!(
                "; field {} expected {}, received {}",
                single_line(&field.pointer),
                field.expected,
                field.actual
            ));
        }
        if diagnostic.expected_kind == "delivery" {
            detail.push_str(&format!(
                "; delivery marker present in request context: {}",
                diagnostic.delivery_seen
            ));
        }
        if diagnostic.expected_kind == "tool_output" {
            detail.push_str(&format!(
                "; committed tool output present in request context: {}",
                diagnostic.tool_output_seen
            ));
        }
        detail
    }

    /// Reviewable, user-content-free strict-match facts for the fixture log.
    ///
    /// Every line starts with `fixture_` so the coordinator can pass them
    /// through to `fixture.log` while dropping everything else.
    pub fn diagnostic_lines(&self) -> Vec<String> {
        let accepted = self
            .requests
            .iter()
            .filter(|request| request.accepted)
            .count();
        let rejected = self.requests.len() - accepted;
        let owned_rejected = self
            .requests
            .iter()
            .filter(|request| is_provider_usage_owned_reject(request))
            .count();
        let unexpected_rejected = rejected - owned_rejected;
        let complete = self.script_complete();
        let mut lines = vec![
            format!(
                "fixture_status={}",
                if complete { "complete" } else { "failed" }
            ),
            format!("fixture_accepted={accepted}"),
            format!("fixture_rejected={rejected}"),
            format!("fixture_owned_rejected={owned_rejected}"),
            format!("fixture_unexpected_rejected={unexpected_rejected}"),
            format!(
                "fixture_consumed_steps={}/{}",
                self.consumed_steps, self.expected_steps
            ),
            format!("fixture_remaining_optional={}", self.remaining_optional),
        ];
        // The reasoning stream is paced so a human-acceptance driver can expand,
        // measure and collapse the live activity details. State the deliberate
        // duration so it is never mistaken for a performance measurement.
        lines.push(format!(
            "fixture_realtime_reasoning_lines={}",
            GUI_REALTIME_REASONING_LINES.len()
        ));
        lines.push(format!(
            "fixture_realtime_reasoning_stream_millis={}",
            GUI_REALTIME_REASONING_LINES.len() as u64 * GUI_REALTIME_REASONING_STEP_MILLIS
        ));
        // The fault turn is paced so the model response only completes after the
        // writer's retryable window has elapsed. State that deliberate duration
        // too, so it is never mistaken for a performance measurement.
        lines.push(format!(
            "fixture_history_fault_reasoning_lines={}",
            GUI_HISTORY_FAULT_LINES.len()
        ));
        lines.push(format!(
            "fixture_history_fault_step_millis={GUI_HISTORY_FAULT_STEP_MILLIS}"
        ));
        if let Some(request) = self
            .requests
            .iter()
            .find(|request| provider_usage::is_unexpected_reject(request))
        {
            lines.push(format!("fixture_rejected_method={}", request.method));
            lines.push(format!("fixture_rejected_path={}", request.path));
            match &request.diagnostic {
                Some(diagnostic) => {
                    lines.push(format!("fixture_reject_category={}", diagnostic.category));
                    if let Some(field) = &diagnostic.field {
                        lines.push(format!(
                            "fixture_reject_field={}",
                            single_line(&field.pointer)
                        ));
                        lines.push(format!("fixture_reject_expected_kind={}", field.expected));
                        lines.push(format!("fixture_reject_actual_kind={}", field.actual));
                    }
                    if let Some(step) = diagnostic.expected_step {
                        lines.push(format!("fixture_expected_step={step}"));
                    }
                    if let Some(method) = diagnostic.expected_method.as_deref() {
                        lines.push(format!("fixture_expected_method={method}"));
                    }
                    if let Some(path) = diagnostic.expected_path.as_deref() {
                        lines.push(format!("fixture_expected_path={path}"));
                    }
                    if let Some(prompt) = diagnostic.expected_prompt.as_deref() {
                        lines.push(format!("fixture_expected_prompt={}", single_line(prompt)));
                    }
                    lines.push(format!(
                        "fixture_expected_kind={}",
                        diagnostic.expected_kind
                    ));
                    lines.push(format!(
                        "fixture_actual_prompt_present={}",
                        diagnostic.actual_prompt_present
                    ));
                    lines.push(format!(
                        "fixture_actual_prompt_matches_expected={}",
                        diagnostic.prompt_matches_expected
                    ));
                    lines.push(format!(
                        "fixture_actual_delivery_seen={}",
                        diagnostic.delivery_seen
                    ));
                    lines.push(format!(
                        "fixture_actual_tool_output_seen={}",
                        diagnostic.tool_output_seen
                    ));
                }
                None => lines.push("fixture_reject_category=no_scripted_step".to_owned()),
            }
        }
        lines
    }
}
