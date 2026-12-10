//! Anonymous run records for the live acceptance report.
//!
//! The report stays anonymous: it carries counters, schema facts and short
//! status codes only. Answers, tool responses and file contents never reach
//! the JSONL; they are printed to the operator console when a run fails.
use serde::Serialize;
use std::io::Write;
use std::path::Path;

use super::trace::{Capabilities, TraceSummary};

#[derive(Debug, Clone, Default, Serialize)]
pub struct HostMcpCalls {
    pub run_code: Option<u64>,
    pub wait: Option<u64>,
    pub task: Option<u64>,
    pub discover: Option<u64>,
}

impl HostMcpCalls {
    pub fn is_empty(&self) -> bool {
        self.run_code.is_none()
            && self.wait.is_none()
            && self.task.is_none()
            && self.discover.is_none()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct RunRecord {
    pub variant: String,
    pub baseline_sha: Option<String>,
    pub candidate_sha: Option<String>,
    pub backend: String,
    pub backend_version: Option<String>,
    pub model_configured: Option<String>,
    pub model_actual: Option<String>,
    pub scenario: String,
    pub repeat: usize,
    /// Prompts admitted by the product: the submitted prompt plus continuations.
    pub prompt_count: u64,
    /// How many prompt runs finished, including a host continuation.
    pub completion_count: u32,
    /// Host continuation prompts admitted by the product.
    pub continuation_prompt_count: u32,
    pub host_mcp_calls: HostMcpCalls,
    /// Host call counts read from the product's own evidence trace.
    pub trace_calls: HostMcpCalls,
    /// The evidence schema version of the runtime that served the Host MCP.
    pub host_mcp_schema_version: Option<u32>,
    /// The served schemas, reduced to the facts the harness branches on.
    pub capabilities: Option<Capabilities>,
    /// Where the grouped counts came from.
    pub trace_source: Option<String>,
    pub empty_wait_count: Option<u64>,
    pub observation_deadline_count: Option<u64>,
    pub client_timeout_count: Option<u64>,
    pub periodic_event_count: Option<u64>,
    pub actionable_event_count: Option<u64>,
    pub waits_with_cursor: Option<u64>,
    pub run_code_with_request_id: Option<u64>,
    /// The wait strategy the backend actually used (`all`, `any`, `sequential`).
    pub wait_mode: Option<String>,
    /// The run mode the backend actually used (`auto`, `detach`, `default`).
    pub run_code_mode: Option<String>,
    /// Whether an auto mode call delivered its terminal result inline.
    pub auto_result_inline: Option<bool>,
    pub dispatch_unique_count: Option<u64>,
    pub terminal_unique_count: Option<u64>,
    /// Lifecycle starts are distinct from terminal/result records.
    pub started_count: Option<u64>,
    pub all_count: Option<u64>,
    pub parked_count: Option<u64>,
    pub task_target_count: Option<u64>,
    pub run_target_count: Option<u64>,
    pub settled_target_count: Option<u64>,
    pub task_tick_count: Option<u64>,
    /// Real model steps; `None` unless the backend exposes verified evidence.
    pub model_step_count: Option<u64>,
    pub wall_ms: u64,
    pub expected_runs: Vec<pl_studio_runtime::AcpRunId>,
    pub completed_runs: Vec<pl_studio_runtime::AcpRunId>,
    pub phase: Option<&'static str>,
    pub wait_strategy: &'static str,
    pub efficiency_result: &'static str,
    pub functional_result: String,
    pub park_target_status: Option<&'static str>,
    /// `pass`, `fail`, `skipped` or `unsupported`.
    pub assertion: String,
    /// A short status code. Never raw answers, errors or file contents.
    pub assertion_detail: String,
    pub exit_reason: String,
    pub cleanup: String,
    /// Whether the reported marker appeared in the first answer.
    pub marker_in_initial_answer: Option<bool>,
    /// Whether the reported marker appeared in a continuation answer.
    pub marker_in_continuation_answer: Option<bool>,
    /// Size of the observed answer; the text itself stays out of the report.
    pub answer_bytes: Option<u64>,
    /// Whether a cancelled park produced no further host prompt.
    pub cancel_without_revival: Option<bool>,
    pub notes: Vec<String>,
}

impl RunRecord {
    pub fn new(variant: &str, backend: &str, scenario: &str, repeat: usize) -> Self {
        Self {
            variant: variant.to_string(),
            baseline_sha: None,
            candidate_sha: None,
            backend: backend.to_string(),
            backend_version: None,
            model_configured: None,
            model_actual: None,
            scenario: scenario.to_string(),
            repeat,
            prompt_count: 0,
            completion_count: 0,
            continuation_prompt_count: 0,
            host_mcp_calls: HostMcpCalls::default(),
            trace_calls: HostMcpCalls::default(),
            host_mcp_schema_version: None,
            capabilities: None,
            trace_source: None,
            empty_wait_count: None,
            observation_deadline_count: None,
            client_timeout_count: None,
            periodic_event_count: None,
            actionable_event_count: None,
            waits_with_cursor: None,
            run_code_with_request_id: None,
            wait_mode: None,
            run_code_mode: None,
            auto_result_inline: None,
            dispatch_unique_count: None,
            terminal_unique_count: None,
            started_count: None,
            all_count: None,
            parked_count: None,
            task_target_count: None,
            run_target_count: None,
            settled_target_count: None,
            task_tick_count: None,
            model_step_count: None,
            wall_ms: 0,
            expected_runs: Vec::new(),
            completed_runs: Vec::new(),
            phase: None,
            wait_strategy: "unknown",
            efficiency_result: "unknown",
            functional_result: "skipped".to_owned(),
            park_target_status: None,
            assertion: "skipped".to_string(),
            assertion_detail: String::new(),
            exit_reason: String::new(),
            cleanup: "pending".to_string(),
            marker_in_initial_answer: None,
            marker_in_continuation_answer: None,
            answer_bytes: None,
            cancel_without_revival: None,
            notes: Vec::new(),
        }
    }
    /// Apply the shared trace reducer without inferring absent evidence.
    /// The harness should call this after collecting its bounded trace slice and
    /// before evaluation; root/continuation filtering remains the caller's job.
    pub fn apply_trace_summary(&mut self, trace: &TraceSummary) {
        self.trace_calls = trace.calls.clone();
        self.host_mcp_schema_version = trace.version;
        self.capabilities = trace.capabilities.clone();
        self.empty_wait_count = trace.empty_waits;
        self.observation_deadline_count = trace.observation_deadlines;
        self.waits_with_cursor = trace.waits_with_cursor;
        self.run_code_with_request_id = trace.run_code_with_request_id;
        self.started_count = trace.started_count;
        self.terminal_unique_count = trace.terminal_unique_count;
        self.all_count = trace.all_count;
        self.parked_count = trace.parked_count;
        self.task_target_count = trace.task_target_count;
        self.run_target_count = trace.run_target_count;
        self.settled_target_count = trace.settled_target_count;
        self.task_tick_count = trace.task_tick_count;
    }
}

/// Writes the JSONL run log and the Markdown summary next to each other.
pub struct ReportWriter {
    jsonl: std::fs::File,
    markdown: std::fs::File,
}

impl ReportWriter {
    pub fn create(
        directory: &Path,
        stem: &str,
    ) -> std::io::Result<(Self, std::path::PathBuf, std::path::PathBuf)> {
        std::fs::create_dir_all(directory)?;
        let jsonl_path = directory.join(format!("{stem}.jsonl"));
        let markdown_path = directory.join(format!("{stem}.md"));
        Ok((
            Self {
                jsonl: std::fs::File::create(&jsonl_path)?,
                markdown: std::fs::File::create(&markdown_path)?,
            },
            jsonl_path,
            markdown_path,
        ))
    }

    pub fn write_record(&mut self, record: &RunRecord) -> std::io::Result<()> {
        let line = serde_json::to_string(record)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        writeln!(self.jsonl, "{line}")?;
        self.jsonl.flush()
    }

    pub fn write_summary(
        &mut self,
        records: &[RunRecord],
        notes: &[String],
    ) -> std::io::Result<()> {
        writeln!(self.markdown, "# ACP live acceptance summary")?;
        writeln!(self.markdown)?;
        writeln!(self.markdown, "| field | value |")?;
        writeln!(self.markdown, "| --- | --- |")?;
        if let Some(first) = records.first() {
            writeln!(self.markdown, "| variant label | {} |", first.variant)?;
            writeln!(self.markdown, "| backend | {} |", first.backend)?;
            writeln!(
                self.markdown,
                "| baseline sha | {} |",
                first.baseline_sha.as_deref().unwrap_or("unknown")
            )?;
            writeln!(
                self.markdown,
                "| candidate sha | {} |",
                first.candidate_sha.as_deref().unwrap_or("unknown")
            )?;
            writeln!(
                self.markdown,
                "| model (configured) | {} |",
                first.model_configured.as_deref().unwrap_or("unknown")
            )?;
            writeln!(
                self.markdown,
                "| host mcp evidence version | {} |",
                show_u32(first.host_mcp_schema_version)
            )?;
        }
        writeln!(self.markdown)?;
        writeln!(
            self.markdown,
            "| scenario | repeat | functional result | detail | wait strategy | efficiency result | completions | continuations | prompts | run_code | wait | task | discover | model steps | client timeout | observation deadline | wall ms | exit |"
        )?;
        writeln!(
            self.markdown,
            "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |"
        )?;
        for record in records {
            writeln!(
                self.markdown,
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                record.scenario,
                record.repeat,
                record.functional_result,
                record.assertion_detail,
                record.wait_strategy,
                record.efficiency_result,
                record.completion_count,
                record.continuation_prompt_count,
                record.prompt_count,
                show(
                    record
                        .trace_calls
                        .run_code
                        .or(record.host_mcp_calls.run_code)
                ),
                show(record.trace_calls.wait.or(record.host_mcp_calls.wait)),
                show(record.trace_calls.task.or(record.host_mcp_calls.task)),
                show(
                    record
                        .trace_calls
                        .discover
                        .or(record.host_mcp_calls.discover)
                ),
                show(record.model_step_count),
                show(record.client_timeout_count),
                show(record.observation_deadline_count),
                record.wall_ms,
                record.exit_reason,
            )?;
        }
        writeln!(self.markdown)?;
        writeln!(self.markdown, "## Notes")?;
        writeln!(self.markdown)?;
        for note in notes {
            writeln!(self.markdown, "- {note}")?;
        }
        self.markdown.flush()
    }
}

fn show(value: Option<u64>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "unknown".to_string(),
    }
}

fn show_u32(value: Option<u32>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "unknown".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_summary_is_applied_without_zero_filling() {
        let mut record = RunRecord::new("fixture", "fixture", "L3", 1);
        let trace = TraceSummary {
            started_count: Some(2),
            terminal_unique_count: Some(1),
            ..TraceSummary::default()
        };
        record.apply_trace_summary(&trace);
        assert_eq!(record.started_count, Some(2));
        assert_eq!(record.terminal_unique_count, Some(1));
        assert_eq!(record.empty_wait_count, None);
    }
}
