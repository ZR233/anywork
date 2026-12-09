//! Anonymous run records for the live acceptance report.
//!
//! Every count that the public product API cannot observe stays `None`; the
//! report never converts MCP traffic into a model step estimate.
use serde::Serialize;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize)]
pub struct HostMcpCalls {
    pub run_code: Option<u64>,
    pub wait: Option<u64>,
    pub task: Option<u64>,
    pub discover: Option<u64>,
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
    /// Prompts admitted by the product, counted from the host prompt fact.
    pub prompt_count: u64,
    pub host_mcp_calls: HostMcpCalls,
    pub empty_wait_count: Option<u64>,
    pub observation_deadline_count: Option<u64>,
    pub client_timeout_count: Option<u64>,
    pub periodic_event_count: Option<u64>,
    pub actionable_event_count: Option<u64>,
    pub continuation_prompt_count: u64,
    pub dispatch_unique_count: Option<u64>,
    pub terminal_unique_count: Option<u64>,
    /// Real model steps; `None` unless the backend exposes verified evidence.
    pub model_step_count: Option<u64>,
    pub wall_ms: u64,
    /// `pass`, `fail`, `skipped` or `unsupported`.
    pub assertion: String,
    pub assertion_detail: String,
    pub exit_reason: String,
    pub cleanup: String,
    /// The agent answer observed through the public session events.
    pub answer: String,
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
            host_mcp_calls: HostMcpCalls::default(),
            empty_wait_count: None,
            observation_deadline_count: None,
            client_timeout_count: None,
            periodic_event_count: None,
            actionable_event_count: None,
            continuation_prompt_count: 0,
            dispatch_unique_count: None,
            terminal_unique_count: None,
            model_step_count: None,
            wall_ms: 0,
            assertion: "skipped".to_string(),
            assertion_detail: String::new(),
            exit_reason: String::new(),
            cleanup: "pending".to_string(),
            answer: String::new(),
            notes: Vec::new(),
        }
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
            writeln!(self.markdown, "| variant | {} |", first.variant)?;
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
        }
        writeln!(self.markdown)?;
        writeln!(
            self.markdown,
            "| scenario | repeat | assertion | prompt | run_code | wait | task | discover | empty wait | observation deadline | wall ms | exit |"
        )?;
        writeln!(
            self.markdown,
            "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |"
        )?;
        for record in records {
            writeln!(
                self.markdown,
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
                record.scenario,
                record.repeat,
                record.assertion,
                record.prompt_count,
                show(record.host_mcp_calls.run_code),
                show(record.host_mcp_calls.wait),
                show(record.host_mcp_calls.task),
                show(record.host_mcp_calls.discover),
                show(record.empty_wait_count),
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
