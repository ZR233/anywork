//! Minimal consumer DTOs for the real Responses/tool/report wire. Unknown
//! producer fields remain ignored, but every field used for a decision is typed
//! and required. A tool acceptance acknowledgement is never a terminal report.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

#[derive(Debug, Deserialize)]
pub(crate) struct Request {
    pub model: String,
    pub(super) input: Vec<Item>,
    #[serde(default)]
    pub(super) tools: Vec<Function>,
    pub tool_choice: Option<Value>,
    pub(super) reasoning: Option<Reasoning>,
    #[serde(skip)]
    pub(super) directory: Value,
}

#[derive(Debug, Deserialize)]
pub(super) struct Reasoning {
    pub effort: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct CompletionExpectation {
    pub model_id: String,
    pub endpoint_alias: String,
    pub account_id: Option<String>,
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<ContinuationTag>,
}

/// Scenario-owned input correlation, never a Runtime message/Turn identity or permission.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ContinuationTag {
    pub target_agent_id: String,
    pub intent: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct Function {
    pub name: Option<String>,
    pub function: Option<Box<Function>>,
}

impl Function {
    pub fn name(&self) -> Option<&str> {
        self.name
            .as_deref()
            .or_else(|| self.function.as_ref()?.name())
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct Item {
    #[serde(rename = "type", default)]
    pub kind: String,
    pub role: Option<String>,
    pub content: Option<Text>,
    pub call_id: Option<String>,
    pub name: Option<String>,
    pub output: Option<Text>,
    pub arguments: Option<String>,
    #[serde(rename = "input")]
    pub custom_input: Option<String>,
}

impl Item {
    pub fn is_call(&self) -> bool {
        matches!(self.kind.as_str(), "function_call" | "custom_tool_call")
    }

    pub fn wire_arguments(&self) -> Option<std::borrow::Cow<'_, str>> {
        match self.kind.as_str() {
            "custom_tool_call" => {
                Some(crate::lua::function_input(self.custom_input.as_deref()?).into())
            }
            _ => self.arguments.as_deref().map(std::borrow::Cow::Borrowed),
        }
    }
}

#[derive(Debug)]
pub(crate) enum ToolCallOutput {
    Immediate(String),
    Pending { task_id: String },
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TaskCompletionStatus {
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Debug)]
pub(super) struct TaskCompletion {
    pub status: TaskCompletionStatus,
    pub projection: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProgramTaskQuery {
    pub id: String,
    pub status: String,
    pub result_available: bool,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum Text {
    Plain(String),
    Parts(Vec<TextPart>),
}

#[derive(Debug, Deserialize)]
pub(super) struct TextPart {
    pub text: Option<String>,
}

impl Text {
    pub fn joined(&self) -> String {
        match self {
            Self::Plain(text) => text.clone(),
            Self::Parts(parts) => parts
                .iter()
                .filter_map(|part| part.text.as_deref())
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    fn joined_complete(&self) -> Result<String> {
        match self {
            Self::Plain(text) => Ok(text.clone()),
            Self::Parts(parts) => joined_text_parts(parts),
        }
    }
}

fn joined_text_parts(parts: &[TextPart]) -> Result<String> {
    parts
        .iter()
        .map(|part| part.text.as_deref().context("text part has no text"))
        .collect::<Result<Vec<_>>>()
        .map(|parts| parts.join("\n"))
}

impl Request {
    /// The leading trusted instruction text as it appears on the wire: the first input message
    /// (`developer` or `system` depending on the vendor). There is no legacy top-level
    /// `instructions` fallback; the fixture rejects that shape in the request handler.
    pub fn system_instructions(&self) -> String {
        self.input
            .first()
            .filter(|item| matches!(item.role.as_deref(), Some("developer") | Some("system")))
            .and_then(|item| item.content.as_ref())
            .map(Text::joined)
            .unwrap_or_default()
    }

    pub(super) fn expected_completion(&self) -> Result<Option<CompletionExpectation>> {
        let Ok((_, prompt)) = self.prompt() else {
            return Ok(None);
        };
        prompt
            .lines()
            .find_map(|line| line.strip_prefix("DELEGATION_EXPECT_COMPLETION:"))
            .map(|text| {
                serde_json::from_str(text).context("decode scenario completion expectation")
            })
            .transpose()
    }
    pub fn declared(&self, name: &str) -> bool {
        self.direct(name)
            || crate::lua::catalogue(&self.directory)
                .iter()
                .any(|id| id == name)
    }

    fn direct(&self, name: &str) -> bool {
        self.tools.iter().any(|tool| tool.name() == Some(name))
    }

    pub(super) fn invocation<'a>(&self, name: &'a str, arguments: Value) -> (&'a str, Value) {
        if self.direct(name) {
            (name, arguments)
        } else {
            ("run_code", crate::lua::program_input(name, &arguments))
        }
    }

    pub fn tool_call_output(
        &self,
        id: &str,
        tool: &str,
        expected_arguments: &Value,
    ) -> Result<Option<(usize, ToolCallOutput)>> {
        let calls: Vec<_> = self
            .input
            .iter()
            .enumerate()
            .filter(|(_, item)| item.is_call() && item.call_id.as_deref() == Some(id))
            .collect();
        let outputs: Vec<_> = self
            .input
            .iter()
            .filter(|item| {
                matches!(
                    item.kind.as_str(),
                    "function_call_output" | "custom_tool_call_output"
                ) && item.call_id.as_deref() == Some(id)
            })
            .collect();
        ensure!(
            calls.len() <= 1 && outputs.len() <= 1,
            "duplicate call/output identity {id}"
        );
        let Some((call_index, declaration)) = calls.first().copied() else {
            ensure!(outputs.is_empty(), "orphan tool output {id}");
            return Ok(None);
        };
        let (tool, expected_arguments) =
            if declaration.name.as_deref() == Some("run_code") && tool != "run_code" {
                (
                    "run_code",
                    crate::lua::program_input(tool, expected_arguments),
                )
            } else {
                (tool, expected_arguments.clone())
            };
        ensure!(
            declaration.name.as_deref() == Some(tool),
            "tool result belongs to the wrong tool"
        );
        let declared_arguments: Value = serde_json::from_str(
            declaration
                .wire_arguments()
                .as_deref()
                .context("tool call declaration has no arguments")?,
        )
        .context("decode tool call declaration arguments")?;
        ensure!(
            declared_arguments == expected_arguments,
            "tool call arguments changed during history replay"
        );
        let Some(output) = outputs.first() else {
            anyhow::bail!("tool call {id} has no committed result")
        };
        let expected_kind = if declaration.kind == "custom_tool_call" {
            "custom_tool_call_output"
        } else {
            "function_call_output"
        };
        ensure!(
            output.kind == expected_kind,
            "tool result kind changed during replay"
        );
        let text = output
            .output
            .as_ref()
            .context("tool output missing text")?
            .joined_complete()?;
        if tool == "run_code"
            && let Some(task_id) = parse_task_ack(&text)?
        {
            return Ok(Some((call_index, ToolCallOutput::Pending { task_id })));
        }
        Ok(Some((call_index, ToolCallOutput::Immediate(text))))
    }

    pub(super) fn task_completion_after(
        &self,
        call_index: usize,
        task_id: &str,
        _tool: &str,
    ) -> Result<Option<TaskCompletion>> {
        let mut completion = None;
        let items = crate::request_items(&self.directory).context("missing raw response input")?;
        let receipt_index = items
            .iter()
            .enumerate()
            .skip(call_index + 1)
            .find_map(|(index, item)| {
                let id = items[call_index]["call_id"].as_str()?;
                crate::is_output_for(item, id).then_some(index)
            })
            .context("Program completion observation lost its receipt")?;
        for item in &items[receipt_index + 1..] {
            let Some(event) = crate::completion_event(item) else {
                continue;
            };
            if event.kind != "program" || event.id != task_id {
                continue;
            }
            let status = match event.status.as_str() {
                "succeeded" => TaskCompletionStatus::Succeeded,
                "failed" => TaskCompletionStatus::Failed,
                "cancelled" => TaskCompletionStatus::Cancelled,
                "timedOut" | "interrupted" => TaskCompletionStatus::Interrupted,
                _ => unreachable!("validated terminal status"),
            };
            let (_, projection) = crate::runtime_message(item).context("missing Program output")?;
            ensure!(
                !projection.is_empty(),
                "task completion has no result projection parts"
            );
            ensure!(
                completion.is_none(),
                "duplicate task completion report for {task_id}"
            );
            completion = Some(TaskCompletion {
                status,
                projection: projection.into_owned(),
            });
        }
        Ok(completion)
    }

    pub fn is_title(&self) -> bool {
        self.system_instructions()
            .contains("You name coding sessions from untrusted request data")
            && self.tools.is_empty()
            && self.tool_choice.as_ref().and_then(Value::as_str) == Some("none")
    }

    pub fn reports(&self) -> Result<Vec<Report>> {
        let mut reports = Vec::new();
        for (index, item) in self.input.iter().enumerate() {
            if item.role.as_deref() != Some("user") {
                continue;
            }
            let Some(text) = item.content.as_ref().map(Text::joined) else {
                continue;
            };
            let trimmed = text.trim_start();
            if trimmed.starts_with("[child_report] ") || trimmed.starts_with("[review_report] ") {
                reports.push(parse_report_context(index + 1, text)?);
            }
        }
        let mut identities = std::collections::BTreeSet::new();
        for report in &reports {
            report.validate_identity()?;
        }
        ensure!(
            reports
                .iter()
                .all(|report| identities.insert((report.child_id.clone(), report.turn_id.clone()))),
            "the same child terminal Turn report was delivered more than once"
        );
        Ok(reports)
    }

    /// Only exact authored scenario markers start a new request window. Reports,
    /// host facts and task notices cannot replace the parent's original input.
    pub fn prompt(&self) -> Result<(usize, String)> {
        self.input
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, item)| item.role.as_deref() == Some("user"))
            .filter_map(|(index, item)| Some((index, item.content.as_ref()?.joined())))
            .find(|(_, text)| text.trim_start().starts_with("[[delegation:"))
            .context("request has no authored delegation marker")
    }
}

fn parse_task_ack(text: &str) -> Result<Option<String>> {
    let Some(task_id) = crate::parse_running_receipt(text) else {
        return Ok(None);
    };
    ensure!(
        !task_id.is_empty() && !task_id.chars().any(char::is_whitespace),
        "invalid background task acknowledgement identity"
    );
    Ok(Some(task_id))
}

pub(super) fn decode<T: DeserializeOwned>(text: &str) -> Result<T> {
    ensure!(
        !text.contains("Framework recorded tool failure:"),
        "production tool failed: {text}"
    );
    serde_json::from_str(text)
        .context("tool did not return its required typed result (an ACK is not completion)")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DiscoveredTools {
    pub tool_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Route {
    pub account_id: String,
    pub model_id: String,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Spawn {
    pub agent_id: String,
    pub profile_id: String,
    pub(super) model: Route,
    pub message_accepted: bool,
    pub message_sequence: Option<u64>,
}

#[derive(Debug, Clone)]
pub(crate) struct Report {
    /// Exact model-visible producer bytes, never a reserialized approximation.
    pub raw: String,
    pub ordinal: usize,
    pub child_id: String,
    pub turn: Turn,
    pub turn_id: String,
    pub input_id: Option<String>,
    pub message: String,
    pub(super) messages_header: Vec<MessageHeaderIdentity>,
    pub running_tasks: Vec<String>,
    pub pending_interactions: Vec<String>,
    pub has_pending_permissions: bool,
    pub review: Option<super::review_wire::CompactReview>,
    pub last_tool: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct MessageHeaderIdentity {
    pub id: String,
    pub consumed: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnReportFact {
    pub child_id: String,
    pub commit_sequence: u64,
    #[serde(deserialize_with = "super::review_wire::terminal_turn")]
    pub turn: Turn,
    pub turn_id: String,
    #[serde(deserialize_with = "super::review_wire::required_option")]
    pub input_id: Option<String>,
    pub message: String,
    pub(super) messages: Vec<MessageIdentity>,
    pub running_tasks: Vec<String>,
    pub pending_interactions: Vec<String>,
    pub(super) permissions: Vec<Permission>,
    pub review: Option<super::review_wire::Review>,
    pub last_tool: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Turn {
    #[serde(deserialize_with = "super::review_wire::required_option")]
    pub input_id: Option<String>,
    pub turn_id: String,
    pub state: TurnState,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub(crate) enum TurnState {
    Running,
    Finished(String),
    Cancelled,
    Interrupted,
    Failed(Value),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MessageIdentity {
    pub id: String,
    pub source_id: String,
    pub sequence: u64,
    pub consumed: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct Permission {
    pub state: PermissionState,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum PermissionState {
    Pending,
    Allowed,
    Denied,
    Cancelled,
}

impl Report {
    pub fn validate_identity(&self) -> Result<()> {
        ensure!(
            !self.child_id.trim().is_empty()
                && !self.turn_id.trim().is_empty()
                && self.turn_id == self.turn.turn_id
                && self.input_id == self.turn.input_id,
            "terminal report lacks committed child/Turn identity"
        );
        ensure!(
            self.turn
                .input_id
                .as_ref()
                .is_none_or(|id| !id.trim().is_empty()),
            "terminal report has an invalid optional chat input identity"
        );
        if let Some(review) = &self.review {
            review.require_valid(self)?;
        }
        Ok(())
    }

    pub fn completed(&self) -> Result<()> {
        self.validate_identity()?;
        let outcome = match &self.turn.state {
            TurnState::Finished(value) => value.as_str(),
            TurnState::Failed(failure) => anyhow::bail!("child failed: {failure}"),
            _ => anyhow::bail!("child is not a completed delivery: {:?}", self.turn.state),
        };
        ensure!(
            outcome == "completed",
            "child stopped without completing: {outcome}"
        );
        ensure!(
            self.running_tasks.is_empty()
                && self.pending_interactions.is_empty()
                && !self.has_pending_permissions,
            "terminal report still has pending work/interaction/permission"
        );
        ensure!(
            self.messages_header
                .iter()
                .all(|message| message.consumed && !message.id.trim().is_empty()),
            "terminal report has an invalid or unconsumed projected message identity"
        );
        Ok(())
    }
}

fn parse_report_status(status: &str) -> Result<TurnState> {
    match status {
        "running" => Ok(TurnState::Running),
        "completed" => Ok(TurnState::Finished("completed".into())),
        "waitingInteraction" => Ok(TurnState::Finished("waitingInteraction".into())),
        "stepLimit" => Ok(TurnState::Finished("stepLimit".into())),
        "cancelled" => Ok(TurnState::Cancelled),
        "interrupted" => Ok(TurnState::Interrupted),
        other if other == "failed" || other.starts_with("failed(") => {
            Ok(TurnState::Failed(Value::String(other.to_owned())))
        }
        other => anyhow::bail!("unknown child report status token: {other}"),
    }
}

struct ParsedAlertLines {
    reviewed_version: Option<String>,
    messages: Vec<MessageHeaderIdentity>,
    running_tasks: Vec<String>,
    pending_interactions: Vec<String>,
    has_pending_permissions: bool,
    last_tool: Option<String>,
}

fn parse_alert_lines(lines: &[&str]) -> ParsedAlertLines {
    let mut reviewed_version = None;
    let mut messages = Vec::new();
    let mut running_tasks = Vec::new();
    let mut pending_interactions = Vec::new();
    let mut has_pending_permissions = false;
    let mut last_tool = None;
    for line in lines {
        if let Some(value) = line.strip_prefix("reviewedVersion=") {
            reviewed_version = Some(value.to_owned());
        } else if let Some(value) = line.strip_prefix("messages=") {
            for item in value.split(',').filter(|part| !part.is_empty()) {
                if let Some(id) = item.strip_suffix("(unconsumed)") {
                    messages.push(MessageHeaderIdentity {
                        id: id.to_owned(),
                        consumed: false,
                    });
                } else {
                    messages.push(MessageHeaderIdentity {
                        id: item.to_owned(),
                        consumed: true,
                    });
                }
            }
        } else if let Some(value) = line.strip_prefix("runningTasks=") {
            running_tasks.extend(
                value
                    .split(',')
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned),
            );
        } else if let Some(value) = line.strip_prefix("pendingInteractions=") {
            pending_interactions.extend(
                value
                    .split(',')
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned),
            );
        } else if let Some(value) = line.strip_prefix("permissions=") {
            if value.split(',').any(|item| item.ends_with("(pending)")) {
                has_pending_permissions = true;
            }
        } else if let Some(value) = line.strip_prefix("lastTool=") {
            last_tool = Some(value.to_owned());
        }
    }
    ParsedAlertLines {
        reviewed_version,
        messages,
        running_tasks,
        pending_interactions,
        has_pending_permissions,
        last_tool,
    }
}

fn parse_report_context(ordinal: usize, raw: String) -> Result<Report> {
    let trimmed = raw.trim_start();
    let (header_block, body_block) = trimmed
        .split_once("\n\n")
        .context("report plain-text block missing blank separator")?;
    let mut header_lines = header_block.lines();
    let first = header_lines.next().context("report header missing")?;
    let rest_lines: Vec<&str> = header_lines.collect();
    let ParsedAlertLines {
        reviewed_version,
        messages: messages_header,
        running_tasks,
        pending_interactions,
        has_pending_permissions,
        last_tool,
    } = parse_alert_lines(&rest_lines);

    if let Some(rest) = first.strip_prefix("[child_report] ") {
        let (meta_part, status_raw) = rest
            .split_once(" status=")
            .context("[child_report] header missing status=")?;
        let tokens: Vec<&str> = meta_part.split_whitespace().collect();
        let child_id = tokens
            .iter()
            .find_map(|token| token.strip_prefix("childId="))
            .context("[child_report] header missing childId=")?
            .to_owned();
        let turn_id = tokens
            .iter()
            .find_map(|token| token.strip_prefix("turnId="))
            .context("[child_report] header missing turnId=")?
            .to_owned();
        let input_id = tokens
            .iter()
            .find_map(|token| token.strip_prefix("inputId="))
            .map(str::to_owned);
        let state = parse_report_status(status_raw.trim())?;
        let message = body_block.to_owned();
        return Ok(Report {
            raw,
            ordinal,
            child_id,
            turn: Turn {
                input_id: input_id.clone(),
                turn_id: turn_id.clone(),
                state,
            },
            turn_id,
            input_id,
            message,
            messages_header,
            running_tasks,
            pending_interactions,
            has_pending_permissions,
            review: None,
            last_tool,
        });
    }

    if let Some(rest) = first.strip_prefix("[review_report] ") {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        let child_id = tokens
            .iter()
            .find_map(|token| token.strip_prefix("childId="))
            .context("[review_report] header missing childId=")?
            .to_owned();
        let turn_id = tokens
            .iter()
            .find_map(|token| token.strip_prefix("turnId="))
            .context("[review_report] header missing turnId=")?
            .to_owned();
        let input_id = tokens
            .iter()
            .find_map(|token| token.strip_prefix("inputId="))
            .map(str::to_owned);
        let target_agent_id = tokens
            .iter()
            .find_map(|token| token.strip_prefix("target="))
            .map(str::to_owned);
        let disposition = tokens
            .iter()
            .find_map(|token| token.strip_prefix("disposition="))
            .context("[review_report] header missing disposition=")
            .and_then(super::review_wire::parse_disposition)?;
        let reason = tokens
            .iter()
            .find_map(|token| token.strip_prefix("reason="))
            .map(super::review_wire::parse_reason)
            .transpose()?;
        let (summary, hint) = body_block
            .rsplit_once("\n(full report: read_agent_session ")
            .context("[review_report] body missing full-report locator")?;
        let hint_body = hint
            .strip_suffix(')')
            .context("[review_report] malformed full-report locator")?;
        let hint_tokens: Vec<&str> = hint_body.split_whitespace().collect();
        let hint_agent = hint_tokens
            .iter()
            .find_map(|token| token.strip_prefix("target="))
            .context("[review_report] locator missing target=")?
            .to_owned();
        let hint_turn = hint_tokens
            .iter()
            .find_map(|token| token.strip_prefix("turnId="))
            .context("[review_report] locator missing turnId=")?
            .to_owned();
        let state = if matches!(
            reason,
            Some(super::review_wire::ConclusionReason::AbnormalTerminal)
        ) {
            TurnState::Cancelled
        } else {
            TurnState::Finished("completed".into())
        };
        let summary = summary.to_owned();
        let review = super::review_wire::CompactReview {
            target_agent_id,
            disposition,
            summary: summary.clone(),
            reviewed_version,
            reason,
            full_report: super::review_wire::Location {
                agent_id: hint_agent,
                turn_id: hint_turn,
            },
        };
        return Ok(Report {
            raw,
            ordinal,
            child_id,
            turn: Turn {
                input_id: input_id.clone(),
                turn_id: turn_id.clone(),
                state,
            },
            turn_id,
            input_id,
            message: summary,
            messages_header,
            running_tasks,
            pending_interactions,
            has_pending_permissions,
            review: Some(review),
            last_tool,
        });
    }

    anyhow::bail!("unexpected report context header: {first}")
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ModelList {
    pub models: Vec<Model>,
    pub catalog_revision: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Model {
    pub account_id: String,
    pub model_id: String,
    pub context_window: Option<u64>,
    #[serde(default)]
    pub reasoning_efforts: Vec<String>,
    pub billing_kind: String,
}

impl Model {
    pub fn route(&self) -> Route {
        Route {
            account_id: self.account_id.clone(),
            model_id: self.model_id.clone(),
            effort: self.reasoning_efforts.first().cloned(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Performance {
    pub sample_count: u64,
    pub tokens_per_second: Option<f64>,
    pub average_ttft_millis: Option<f64>,
    pub ttft_sample_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Evaluation {
    pub agent_id: String,
    pub parent_agent_id: String,
    pub model: Route,
    pub profile_id: String,
    pub mode: String,
    pub preference: String,
    pub turn_id: String,
    pub revision: u64,
    pub outcome: String,
    pub quality: Option<u8>,
    pub instruction_following: Option<u8>,
    pub comment: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub(super) struct EvaluationReceipt {
    pub target: String,
    pub write: String,
    pub evaluation: Evaluation,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Detail {
    pub account_id: String,
    pub available: bool,
    pub unavailable_reason: Option<String>,
    pub guide: Option<Value>,
    pub billing_kind: String,
    pub descriptor: ModelReference,
    pub performance: Performance,
    pub recent_evaluations: Vec<Evaluation>,
    pub evaluations: EvaluationSummary,
}

#[derive(Debug, Deserialize)]
pub(super) struct ModelReference {
    pub pricing: Option<ReferencePricing>,
}

#[derive(Debug, Deserialize, PartialEq)]
pub(super) struct ReferencePricing {
    pub currency: String,
    pub tiers: Vec<ReferencePriceTier>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReferencePriceTier {
    pub input_per_mtok: f64,
    pub output_per_mtok: f64,
    pub cache_read_per_mtok: Option<f64>,
    pub cache_write_per_mtok: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct EvaluationSummary {
    pub rated_samples: usize,
    pub not_rated: usize,
    pub average_quality: Option<f64>,
    pub average_instruction_following: Option<f64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AgentRow {
    pub id: String,
    pub parent_id: Option<String>,
    pub frozen_model: Option<Route>,
    pub lifecycle: Lifecycle,
    pub pending_inputs: usize,
    pub running_tasks: usize,
    #[serde(deserialize_with = "super::review_wire::required_option")]
    pub last_turn: Option<Turn>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Closed {
    pub target: String,
    pub agents: Vec<ClosedAgent>,
    pub error: Option<CloseFailure>,
}

impl Closed {
    pub fn succeeded_for(&self, target: &str) -> bool {
        self.target == target
            && self.error.is_none()
            && self.agents.iter().any(|agent| agent.agent_id == target)
            && self.agents.iter().all(|agent| {
                agent.execution_closed
                    && matches!(
                        &agent.worktree_cleanup,
                        WorktreeCleanup::NotApplicable
                            | WorktreeCleanup::NotPresent { .. }
                            | WorktreeCleanup::Removed { .. }
                    )
            })
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct ClosedAgent {
    pub agent_id: String,
    pub execution_closed: bool,
    pub worktree_cleanup: WorktreeCleanup,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum WorktreeCleanup {
    Pending,
    NotApplicable,
    NotPresent {
        path: String,
        registration_present: bool,
    },
    Removed {
        path: String,
    },
    Failed {
        path: Option<String>,
        error: CloseFailure,
    },
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct CloseFailure {
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", tag = "kind", content = "value")]
pub(super) enum Lifecycle {
    Open,
    Closing,
    Closed,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Sent {
    pub target: String,
    pub message_id: String,
    pub sequence: u64,
}

/// Minimal typed consumer of layered `read_agent_session`, not a private history reader.
#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedPage {
    pub agent_id: String,
    pub path: Vec<String>,
    pub history_through_seq: u64,
    pub order: SavedOrder,
    pub include_work: bool,
    pub include_hidden: bool,
    pub items: Vec<SavedEntry>,
    pub work_before_oldest: Option<SavedWorkRange>,
    pub has_more: bool,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum SavedOrder {
    Ascending,
    Descending,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum SavedTimelineRole {
    Boundary,
    Work,
    Hidden,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedWorkRange {
    pub after_seq: Option<u64>,
    pub before_seq: Option<u64>,
    pub count: u64,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedBodyPreview {
    pub key: String,
    pub total_bytes: u64,
    #[serde(default)]
    pub truncated: bool,
    pub preview: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedEntry {
    pub seq: u64,
    pub event_id: String,
    pub turn_id: Option<String>,
    pub call_id: Option<String>,
    pub role: SavedTimelineRole,
    pub kind: String,
    pub channel: Option<SavedTextChannel>,
    pub tool_name: Option<String>,
    pub status: Option<String>,
    pub text: Option<String>,
    pub truncated: Option<bool>,
    pub total_bytes: Option<u64>,
    pub body_key: Option<String>,
    pub data: Option<Value>,
    #[serde(default)]
    pub bodies: Vec<SavedBodyPreview>,
    pub work_after: Option<SavedWorkRange>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum SavedTextChannel {
    User,
    ParentAgent,
    Commentary,
    Final,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedBodySlice {
    pub agent_id: String,
    pub event_id: String,
    pub body_key: String,
    pub offset: u64,
    pub byte_length: u64,
    pub total_bytes: u64,
    pub has_more: bool,
    pub next_offset: Option<u64>,
    #[serde(default)]
    pub available_bodies: Vec<String>,
    pub content: String,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub(super) enum SavedBusinessHead {
    Turn(SavedTurnHead),
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedTurnHead {
    pub turn_id: String,
    pub state: SavedTurnState,
    pub finished_at: Option<i64>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) enum SavedTurnState {
    Completed,
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedOpaquePayload {
    pub format: String,
    pub version: u32,
    pub content: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SavedParentReportMessage {
    pub payload: SavedOpaquePayload,
}
