//! One scripted model step at a time, derived from committed wire history.

use super::{ContinuationEvidence, Environment, input_digest, journeys::Decision, wire::*};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub(super) enum Stop {
    Call(Box<Decision>),
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for Stop {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(error)
    }
}

pub(super) type Progress<T> = std::result::Result<T, Stop>;

#[derive(Deserialize)]
struct ToolIdentity {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Selection {
    tools: Vec<ToolIdentity>,
    unavailable_ids: Vec<String>,
}

enum ToolProjection {
    Immediate(String),
    BackgroundSucceeded(String),
    BackgroundFailed(String),
    BackgroundCancelled(String),
    BackgroundInterrupted(String),
}

impl ToolProjection {
    fn successful_output(self) -> Result<String> {
        match self {
            Self::Immediate(text) | Self::BackgroundSucceeded(text) => Ok(text),
            Self::BackgroundFailed(error) => anyhow::bail!("background tool task failed: {error}"),
            Self::BackgroundCancelled(reason) => {
                anyhow::bail!("background tool task was cancelled: {reason}")
            }
            Self::BackgroundInterrupted(reason) => {
                anyhow::bail!("background tool task was interrupted: {reason}")
            }
        }
    }
}

pub(super) struct Flow<'a> {
    pub request: &'a Request,
    pub prefix: String,
    environment: &'a Environment,
}

pub(super) struct Continuation {
    pub receipt: Sent,
    intent: String,
    input_sha256: String,
}

pub(super) struct ContinuationReport<'a> {
    pub child: &'a Spawn,
    pub previous: &'a Report,
    pub input: &'a Continuation,
    pub previous_sequence: u64,
    pub output: &'a str,
}

pub(super) enum TurnHistory {
    WhenMissing,
    Always,
}

pub(super) struct LatestTurnCheck<'a> {
    pub row: &'a AgentRow,
    pub child: &'a Spawn,
    pub turn_id: &'a str,
    pub history: TurnHistory,
}

pub(super) struct ClosedSendCheck<'a> {
    pub label: &'a str,
    pub child: &'a Spawn,
    pub close: &'a Closed,
    pub root: &'a str,
    pub turn_id: &'a str,
    pub marker: &'a str,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct ClosedChildState {
    target: String,
    parent_agent_id: String,
    model: Route,
    turn_id: String,
    lifecycle: Lifecycle,
    pending_inputs: usize,
    running_tasks: usize,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClosedSendAttempt {
    call_id: String,
    tool: String,
    target: String,
    provider_requests_before: usize,
    before: ClosedChildState,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ClosedSendEvidence {
    call_id: String,
    tool: String,
    target: String,
    tool_error: String,
    task_status: &'static str,
    pub provider_requests_before: usize,
    pub provider_requests_after: usize,
    before: ClosedChildState,
    after: ClosedChildState,
}

struct FailedToolOutput {
    text: String,
    task_status: &'static str,
}

pub(super) fn directory_root(rows: &[AgentRow]) -> Result<&str> {
    let mut roots = rows.iter().filter(|row| row.parent_id.is_none());
    let root = roots.next().context("missing root in agent directory")?;
    ensure!(
        roots.next().is_none() && !root.id.trim().is_empty() && root.lifecycle == Lifecycle::Open,
        "expected one open root in agent directory"
    );
    Ok(&root.id)
}

pub(super) fn require(condition: bool, message: &str) -> Result<()> {
    ensure!(condition, "{message}");
    Ok(())
}

impl<'a> Flow<'a> {
    pub fn new(request: &'a Request, environment: &'a Environment) -> Result<Self> {
        let (start, _) = request.prompt()?;
        let generation = request.input[..=start]
            .iter()
            .filter(|item| item.role.as_deref() == Some("user"))
            .filter_map(|item| item.content.as_ref())
            .filter(|content| content.joined().trim_start().starts_with("[[delegation:"))
            .count();
        Ok(Self {
            request,
            prefix: format!("dg-{generation}"),
            environment,
        })
    }

    pub fn raw(&self, label: &str, tool: &str, arguments: Value) -> Progress<String> {
        let id = format!("{}-{label}", self.prefix);
        if let Some((index, output)) = self.request.tool_call_output(&id, tool, &arguments)? {
            return self
                .resolve_output(index, output, label)
                .map(|projection| match projection {
                    ToolProjection::Immediate(text)
                    | ToolProjection::BackgroundSucceeded(text)
                    | ToolProjection::BackgroundFailed(text)
                    | ToolProjection::BackgroundCancelled(text)
                    | ToolProjection::BackgroundInterrupted(text) => text,
                });
        }
        self.select(&format!("{label}-select"), &[tool])?;
        let (tool, arguments) = self.request.invocation(tool, arguments);
        Err(Stop::Call(Box::new(Decision::call(
            label, &id, tool, arguments,
        ))))
    }

    pub fn submit_report(
        &self,
        label: &str,
        note: &str,
        arguments: Value,
        commentary: &str,
    ) -> Progress<Decision> {
        let id = format!("{}-{label}", self.prefix);
        match self.result_projection(label, "submit_report", arguments) {
            Err(Stop::Call(mut decision))
                if decision.call.as_ref().is_some_and(|call| call.id == id) =>
            {
                decision.note = note.to_owned();
                decision.text = commentary.to_owned();
                Err(Stop::Call(decision))
            }
            Ok(ToolProjection::BackgroundSucceeded(_)) => {
                Ok(Decision::answer("review-report-committed", ""))
            }
            Ok(_) => {
                Err(anyhow::anyhow!("review report Program did not complete successfully").into())
            }
            Err(error) => Err(error),
        }
    }

    fn result_projection(
        &self,
        label: &str,
        tool: &str,
        arguments: Value,
    ) -> Progress<ToolProjection> {
        let id = format!("{}-{label}", self.prefix);
        let Some((call_index, output)) = self.request.tool_call_output(&id, tool, &arguments)?
        else {
            return self
                .raw(label, tool, arguments)
                .map(ToolProjection::Immediate);
        };
        self.resolve_output(call_index, output, label)
    }

    fn resolve_output(
        &self,
        call_index: usize,
        output: ToolCallOutput,
        wait_label: &str,
    ) -> Progress<ToolProjection> {
        let task_id = match output {
            ToolCallOutput::Immediate(text) => return Ok(ToolProjection::Immediate(text)),
            ToolCallOutput::Pending { task_id, .. } => task_id,
        };
        let Some(completion) = self
            .request
            .task_completion_after(call_index, &task_id, "run_code")?
        else {
            return self.pending(wait_label);
        };
        Ok(match completion.status {
            TaskCompletionStatus::Succeeded => {
                ToolProjection::BackgroundSucceeded(completion.projection)
            }
            TaskCompletionStatus::Failed => ToolProjection::BackgroundFailed(completion.projection),
            TaskCompletionStatus::Cancelled => {
                ToolProjection::BackgroundCancelled(completion.projection)
            }
            TaskCompletionStatus::Interrupted => {
                ToolProjection::BackgroundInterrupted(completion.projection)
            }
        })
    }

    pub(super) fn pending<T>(&self, label: &str) -> Progress<T> {
        Err(Stop::Call(Box::new(Decision::answer(
            &format!("await-event-{label}"),
            "",
        ))))
    }

    /// Reopen must consume a committed Program result from before this prompt.
    /// The outer call is run_code. Verify the exact SDK invocation on replay.
    pub fn historical<T: DeserializeOwned>(&self, label: &str, tool: &str) -> Progress<T> {
        self.historical_with_arguments(label, tool)
            .map(|(result, _)| result)
    }

    pub fn historical_with_arguments<T: DeserializeOwned>(
        &self,
        label: &str,
        tool: &str,
    ) -> Progress<(T, Value)> {
        let (start, _) = self.request.prompt()?;
        let suffix = format!("-{label}");
        let call = self.request.input[..start]
            .iter()
            .rfind(|item| {
                item.is_call()
                    && item.name.as_deref() == Some("run_code")
                    && item
                        .call_id
                        .as_ref()
                        .is_some_and(|id| id.ends_with(&suffix))
            })
            .with_context(|| format!("missing original Program for {label}"))?;
        let wire: Value = serde_json::from_str(
            call.wire_arguments()
                .as_deref()
                .context("missing Program arguments")?,
        )
        .context("decode historical Program input")?;
        let source = wire["input"].as_str().context("missing Program source")?;
        let arguments = crate::lua::program_object_arguments(source)?;
        let call_id = call.call_id.as_deref().context("missing call id")?;
        let (index, output) = self
            .request
            .tool_call_output(call_id, tool, &arguments)?
            .context("missing historical Program result")?;
        let projection = self.resolve_output(index, output, &format!("history-{label}"))?;
        let text = projection
            .successful_output()
            .with_context(|| format!("historical Program {call_id}"))?;
        Ok((decode(&text)?, arguments))
    }

    pub fn read<T: DeserializeOwned>(
        &self,
        label: &str,
        tool: &str,
        arguments: Value,
    ) -> Progress<T> {
        Ok(decode(&self.successful_output(label, tool, arguments)?)?)
    }

    pub fn successful_output(&self, label: &str, tool: &str, arguments: Value) -> Progress<String> {
        Ok(self
            .result_projection(label, tool, arguments)?
            .successful_output()?)
    }

    pub fn rejected(
        &self,
        label: &str,
        tool: &str,
        arguments: Value,
        reason: &str,
    ) -> Progress<()> {
        let failed = self.failed_tool_output(label, tool, arguments)?;
        self.require_rejection(&failed.text, tool, reason)
    }

    fn failed_tool_output(
        &self,
        label: &str,
        tool: &str,
        arguments: Value,
    ) -> Progress<FailedToolOutput> {
        let text = match self.result_projection(label, tool, arguments)? {
            ToolProjection::Immediate(_) => {
                return Err(anyhow::anyhow!(
                    "negative {tool} call did not submit an observable Program"
                )
                .into());
            }
            ToolProjection::BackgroundFailed(error) => error,
            ToolProjection::BackgroundSucceeded(_) => {
                return Err(anyhow::anyhow!("negative {tool} call completed successfully").into());
            }
            ToolProjection::BackgroundCancelled(reason) => {
                return Err(anyhow::anyhow!(
                    "negative {tool} call was cancelled, not rejected: {reason}"
                )
                .into());
            }
            ToolProjection::BackgroundInterrupted(reason) => {
                return Err(anyhow::anyhow!(
                    "negative {tool} call was interrupted, not rejected: {reason}"
                )
                .into());
            }
        };
        Ok(FailedToolOutput {
            text,
            task_status: "failed",
        })
    }

    fn require_rejection(&self, text: &str, tool: &str, reason: &str) -> Progress<()> {
        require(!text.trim().is_empty(), "tool rejection has no error body")?;
        require(
            serde_json::Deserializer::from_str(text.trim())
                .into_iter::<Value>()
                .next()
                .is_none_or(|value| value.is_err()),
            "tool rejection returned structured JSON instead of an error body",
        )?;
        require(
            text.contains(reason),
            &format!("expected real {tool} rejection containing {reason:?}; got {text}"),
        )?;
        // A response carrying successful evaluation/agent state is never an
        // authorization or validation rejection, even if its comment echoes it.
        Ok(())
    }

    pub fn discover(&self) -> Progress<()> {
        let discovered = self.discovered("discover", "delegation_model")?;
        self.select(
            "select-model-queries",
            &["list_delegation_models", "get_delegation_models"],
        )?;
        require(
            ["list_delegation_models", "get_delegation_models"]
                .iter()
                .all(|tool| discovered.tool_ids.iter().any(|id| id == tool)),
            "automatic model queries were absent from the real discovery result",
        )?;
        require(
            self.request.declared("list_delegation_models")
                && self.request.declared("get_delegation_models"),
            "automatic model query guidance was missing",
        )?;
        Ok(())
    }

    fn discovered(&self, label: &str, query: &str) -> Progress<DiscoveredTools> {
        #[derive(Deserialize)]
        struct Candidates {
            tools: Vec<ToolIdentity>,
            #[serde(rename = "nextCursor")]
            next_cursor: Option<String>,
        }
        let candidates: Candidates = self.read(label, "api", json!({"query":query}))?;
        require(
            candidates.next_cursor.is_none(),
            "discovery candidates were truncated; narrow the query",
        )?;
        let result = DiscoveredTools {
            tool_ids: candidates.tools.into_iter().map(|item| item.id).collect(),
        };
        let id = format!("{}-{label}", self.prefix);
        let declaration = self
            .request
            .input
            .iter()
            .find(|item| item.is_call() && item.call_id.as_deref() == Some(&id))
            .context("discovery result lost its call declaration")?;
        let arguments: Value = serde_json::from_str(
            declaration
                .wire_arguments()
                .as_deref()
                .context("discovery call lacks query arguments")?,
        )
        .context("decode discovery query arguments")?;
        require(
            arguments == json!({"query":query}),
            "discovery call used a different query",
        )?;
        let mut identities = std::collections::BTreeSet::new();
        require(
            result.tool_ids.len() <= 20
                && result
                    .tool_ids
                    .iter()
                    .all(|id| !id.trim().is_empty() && identities.insert(id)),
            "discovery result exceeded its bound or has invalid/duplicate tool identities",
        )?;
        Ok(result)
    }

    fn selection(&self, label: &str, ids: &[&str]) -> Progress<Selection> {
        self.read(label, "api", json!({"full":true,"ids":ids}))
    }

    pub fn verify_unavailable(&self, label: &str, ids: &[&str]) -> Progress<()> {
        // A text query can match unrelated tool descriptions or groups.
        let selected = self.selection(label, ids)?;
        require(
            selected.tools.is_empty() && selected.unavailable_ids == ids,
            "child discovery did not mark every root-only tool unavailable",
        )?;
        Ok(())
    }

    pub fn select(&self, label: &str, ids: &[&str]) -> Progress<()> {
        let missing = ids
            .iter()
            .copied()
            .filter(|id| !self.request.declared(id))
            .collect::<Vec<_>>();
        if missing.is_empty() {
            return Ok(());
        }
        let selected = self.selection(label, &missing)?;
        require(
            selected.unavailable_ids.is_empty(),
            "required fixture tools were unavailable",
        )?;
        require(
            missing.iter().all(|id| {
                selected.tools.iter().any(|tool| tool.id == *id) && self.request.declared(id)
            }),
            "exact discovery did not return the requested Program schemas",
        )?;
        Ok(())
    }

    /// Read the complete production inventory without rebuilding its qualification rules.
    pub fn models(&self) -> Progress<Vec<Model>> {
        self.discover()?;
        let inventory: ModelList = self.read("models-0", "list_delegation_models", json!({}))?;
        let keys: Vec<_> = inventory
            .models
            .iter()
            .map(|model| (&model.account_id, &model.model_id))
            .collect();
        require(
            keys.windows(2).all(|keys| keys[0] < keys[1]),
            "model inventory did not use unique stable account/model order",
        )?;
        require(
            !inventory.models.is_empty(),
            "no eligible models; fixture must not fall back to a fixed route",
        )?;
        Ok(inventory.models)
    }

    pub fn model<T: DeserializeOwned>(&self, label: &str, identity: Value) -> Progress<T> {
        let batch: Value =
            self.read(label, "get_delegation_models", json!({"models":[identity]}))?;
        decode_model(batch)
    }

    pub fn spawn(
        &self,
        label: &str,
        profile: &str,
        route: Option<&Route>,
        marker: &str,
        review: Option<&str>,
    ) -> Progress<Spawn> {
        let expectation = if let Some(route) = route {
            completion_expectation(route)?
        } else {
            CompletionExpectation {
                model_id: if profile == "reviewer" {
                    super::SHARED_MODEL
                } else {
                    super::OTHER_MODEL
                }
                .into(),
                endpoint_alias: if profile == "reviewer" { "b" } else { "a" }.into(),
                account_id: None,
                effort: (profile != "reviewer").then(|| "high".into()),
                continuation: None,
            }
        };
        let expectation =
            serde_json::to_string(&expectation).context("encode completion expectation")?;
        let mut arguments = json!({"profileId": profile, "taskSummary":format!("Delegation {label}"), "message":format!("{marker}\nDELEGATION_EXPECT_COMPLETION:{expectation}\nIsolated manual acceptance. Complete only the assigned synthetic delivery, with no external network or user data changes. Return the exact scenario delivery text; never spawn children or submit evaluations." )});
        if let Some(route) = route {
            arguments["modelSelection"] = json!(route);
        }
        if profile == "executor" {
            arguments["writablePaths"] = json!(["work"]);
        }
        if let Some(target) = review {
            arguments["reviewTargetAgentId"] = target.into();
        }
        let receipt: Spawn = self.read(label, "spawn_agent", arguments)?;
        require(
            receipt.message_accepted
                && receipt
                    .message_sequence
                    .is_some_and(|sequence| sequence > 0)
                && receipt
                    .run_ref
                    .as_ref()
                    .is_some_and(|reference| !reference.is_empty())
                && !receipt.agent_id.is_empty(),
            "spawn receipt did not accept the real child input",
        )?;
        require(
            receipt.profile_id == profile,
            "spawn changed the selected role",
        )?;
        if let Some(route) = route {
            require(
                receipt.model == *route,
                "spawn receipt changed the selected account/model/effort",
            )?;
        }
        Ok(receipt)
    }

    pub fn report(
        &self,
        label: &str,
        child: &Spawn,
        message: &str,
        after: usize,
    ) -> Progress<Report> {
        // A report can arrive with the spawn/send receipt. Do not wait for a
        // *second* delivery after already consuming its immutable terminal fact.
        // ACKs and list directory rows never satisfy this check.
        let reports = self.request.reports()?;
        let matches: Vec<_> = reports
            .into_iter()
            .filter(|report| {
                report.child_id == child.agent_id
                    && report.ordinal > after
                    && report.message == message
            })
            .collect();
        if let Some(report) = matches.into_iter().max_by_key(|report| report.ordinal) {
            report.completed()?;
            if child.profile_id == "reviewer" {
                let review = report
                    .review
                    .as_ref()
                    .context("review report lacks typed conclusion")?;
                review.require_valid(&report)?;
            } else {
                require(
                    report.review.is_none(),
                    "ordinary executor acquired review authority",
                )?;
            }
            return Ok(report);
        }
        self.pending(label)
    }

    pub fn legacy_report(
        &self,
        label: &str,
        child: &Spawn,
        summary: &str,
        after: usize,
    ) -> Progress<Report> {
        let case = match (summary, label) {
            ("delegation independent review: changes requested", _) => "child_review",
            ("delegation independent review: approved", _) => "child_review_pass",
            ("delegation recovery independent review: approved", "recovery-review-initial") => {
                super::recovery::CHILD_FINAL_NOTES[1]
            }
            ("delegation recovery independent review: approved", "recovery-review-resumed") => {
                super::recovery::CHILD_FINAL_NOTES[3]
            }
            _ => return Err(anyhow::anyhow!("unknown scripted review").into()),
        };
        let report = self.report(label, child, &super::review_child::body(case), after)?;
        report
            .review
            .as_ref()
            .context("legacy review lacks conclusion")?
            .require_legacy(summary, &report)?;
        Ok(report)
    }

    pub fn read_body_full(
        &self,
        label: &str,
        target: &str,
        event_id: &str,
        body_key: &str,
    ) -> Progress<String> {
        let mut offset = 0u64;
        let mut assembled = String::new();
        for chunk in 0..64 {
            let slice: SavedBodySlice = self.read(
                &format!("{label}-slice-{chunk}"),
                "read_agent_session",
                json!({
                    "target": target,
                    "eventId": event_id,
                    "bodyKey": body_key,
                    "offset": offset,
                    "maxBytes": 32_768
                }),
            )?;
            require(
                slice.agent_id == target
                    && slice.event_id == event_id
                    && slice.body_key == body_key
                    && slice.offset == offset,
                "read_agent_session body slice returned mismatched identity or offset",
            )?;
            assembled.push_str(&slice.content);
            if !slice.has_more {
                return Ok(assembled);
            }
            offset = slice
                .next_offset
                .context("body slice indicated hasMore=true without nextOffset")?;
        }
        Err(anyhow::anyhow!("body slice exceeded 64 chunks").into())
    }

    pub fn parent_report_fact(
        &self,
        label: &str,
        child_id: &str,
        turn_id: &str,
    ) -> Progress<TurnReportFact> {
        self.parent_report_entry(label, child_id, turn_id)
            .map(|(_, fact)| fact)
    }

    /// The history entry sequence is durable across runtime incarnations.
    pub fn parent_report_entry(
        &self,
        label: &str,
        child_id: &str,
        turn_id: &str,
    ) -> Progress<(u64, TurnReportFact)> {
        let mut cursor = None;
        let mut checked = 0usize;
        for page_index in 0..4 {
            let page: SavedPage = self.read(
                &format!("{label}-page-{page_index}"),
                "read_agent_session",
                json!({
                    "target": child_id,
                    "includeHidden": true,
                    "order": "descending",
                    "limit": 50,
                    "cursor": cursor
                }),
            )?;
            require(
                page.agent_id == child_id
                    && page.include_hidden
                    && matches!(page.order, SavedOrder::Descending),
                "parent_report_fact query lost target/includeHidden/order contract",
            )?;
            for entry in page.items {
                if entry.kind != "parent_report" {
                    continue;
                }
                let raw_fact = self.read_body_full(
                    &format!("{label}-fact-{checked}"),
                    child_id,
                    &entry.event_id,
                    "deliveryRef",
                )?;
                checked += 1;
                let outer: SavedOpaquePayload = serde_json::from_str(&raw_fact)
                    .context("decode parent_report outer OpaquePayload")?;
                require(
                    outer.format == "pl.studio.parent-report" && outer.version == 1,
                    "parent_report outer payload format mismatch",
                )?;
                let msg: SavedParentReportMessage = serde_json::from_str(&outer.content)
                    .context("decode parent_report ThreadMessage")?;
                require(
                    msg.payload.format == "pl.studio.turn-report" && msg.payload.version == 3,
                    "parent_report TurnReport payload format mismatch",
                )?;
                let fact: TurnReportFact = serde_json::from_str(&msg.payload.content)
                    .context("decode canonical TurnReportFact v3")?;
                if fact.child_id == child_id && fact.turn_id == turn_id {
                    return Ok((entry.seq, fact));
                }
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        Err(anyhow::anyhow!(
            "hidden parent_report fact missing for child {child_id} turn {turn_id}"
        )
        .into())
    }

    pub fn evaluation_directory(&self, label: &str) -> Progress<Vec<AgentRow>> {
        self.read(&format!("{label}-preflight"), "list_agents", json!({}))
    }

    pub fn evaluate(
        &self,
        label: &str,
        child: &Spawn,
        report: &Report,
        revision: u64,
        comment: &str,
        outcome: &str,
    ) -> Progress<EvaluationReceipt> {
        require(
            report.child_id == child.agent_id,
            "evaluation report belongs to another child",
        )?;
        report.completed()?;
        let rows = self.evaluation_directory(label)?;
        let row = rows
            .iter()
            .find(|row| row.id == child.agent_id)
            .context("evaluation target missing from real agent directory")?;
        require(
            row.parent_id.as_deref() == Some(directory_root(&rows)?)
                && row.lifecycle == Lifecycle::Open
                && row.pending_inputs == 0
                && row.running_tasks == 0
                && row.frozen_model.as_ref() == Some(&child.model),
            "evaluation target still has pending input/work or lost its frozen route",
        )?;
        self.latest_completed_turn(
            &format!("{label}-latest"),
            LatestTurnCheck {
                row,
                child,
                turn_id: &report.turn_id,
                history: TurnHistory::WhenMissing,
            },
        )?;
        let mut arguments = evaluation_arguments(child, report, revision, comment);
        arguments["evaluation"]["outcome"] = outcome.into();
        if outcome == "notRated" {
            arguments["evaluation"]
                .as_object_mut()
                .context("evaluation arguments must be an object")?
                .remove("quality");
            arguments["evaluation"]
                .as_object_mut()
                .context("evaluation arguments must be an object")?
                .remove("instructionFollowing");
        }
        let receipt: EvaluationReceipt = self.read(label, "evaluate_agent", arguments)?;
        require(
            receipt.target == child.agent_id
                && receipt.evaluation.agent_id == child.agent_id
                && receipt.evaluation.model == child.model
                && receipt.evaluation.profile_id == child.profile_id
                && receipt.evaluation.turn_id == report.turn_id,
            "evaluation did not bind the exact child frozen identity and final Turn",
        )?;
        require(
            receipt.evaluation.comment == comment && receipt.evaluation.outcome == outcome,
            "evaluation changed the original Unicode comment or outcome",
        )?;
        // Evaluation identities are Thread IDs. Only the direct parent can
        // retrieve this persisted record, scoped by both Thread IDs.
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct SavedEvaluation {
            agent_id: String,
            evaluation: Evaluation,
        }
        let saved: SavedEvaluation = self.read(
            &format!("{label}-saved"),
            "read_agent_session",
            json!({"target":child.agent_id,"evaluationOnly":true}),
        )?;
        require(
            saved.agent_id == child.agent_id
                && !receipt.evaluation.parent_thread_id.trim().is_empty()
                && saved.evaluation == receipt.evaluation,
            "direct-parent evaluation lookup differs from the committed receipt",
        )?;
        Ok(receipt)
    }

    pub fn continued_report(&self, label: &str, check: ContinuationReport<'_>) -> Progress<Report> {
        require(
            check.previous.child_id == check.child.agent_id
                && check.input.receipt.target == check.child.agent_id
                && check.previous_sequence > 0
                && check.input.receipt.sequence > check.previous_sequence,
            "continuation did not advance the real target's delivery sequence",
        )?;
        let report = self.report(label, check.child, check.output, check.previous.ordinal)?;
        require(
            report.turn_id != check.previous.turn_id
                && report.run_refs.contains(&check.input.receipt.run_ref)
                && !check
                    .previous
                    .run_refs
                    .contains(&check.input.receipt.run_ref)
                && check
                    .previous
                    .run_refs
                    .iter()
                    .all(|reference| !report.run_refs.contains(reference)),
            "continuation did not report its own accepted run independently of the previous terminal",
        )?;
        require(
            self.environment
                .observed_continuation(&ContinuationEvidence {
                    target_agent_id: check.child.agent_id.clone(),
                    intent: check.input.intent.clone(),
                    input_sha256: check.input.input_sha256.clone(),
                    output: check.output.to_owned(),
                })?,
            "new terminal has no matching child provider request for the accepted continuation input",
        )?;
        let rows: Vec<AgentRow> = self.read(
            &format!("{label}-continuation-state"),
            "list_agents",
            json!({}),
        )?;
        let row = rows
            .iter()
            .find(|row| row.id == check.child.agent_id)
            .context("continuation child missing from real directory")?;
        require(
            row.lifecycle == Lifecycle::Open
                && row.pending_inputs == 0
                && row.running_tasks == 0
                && row.frozen_model.as_ref() == Some(&check.child.model),
            "continuation report is not the current completed frozen child with no pending work",
        )?;
        self.latest_completed_turn(
            &format!("{label}-continuation-latest"),
            LatestTurnCheck {
                row,
                child: check.child,
                turn_id: &report.turn_id,
                history: TurnHistory::WhenMissing,
            },
        )?;
        Ok(report)
    }

    pub fn close(&self, label: &str, child: &Spawn) -> Progress<Closed> {
        let receipt: Closed = self.read(
            label,
            "close_agent",
            json!({"target":child.agent_id,"skipEvaluation":true}),
        )?;
        if let Some(error) = &receipt.error {
            return Err(anyhow::anyhow!(
                "close returned partial failure {} (retryable={}): {}",
                error.code,
                error.retryable,
                error.message
            )
            .into());
        }
        require(
            receipt.succeeded_for(&child.agent_id),
            "close did not return a successful close receipt",
        )?;
        if child.profile_id == "reviewer" {
            require(
                receipt.agents.iter().any(|agent| {
                    agent.agent_id == child.agent_id
                        && agent.worktree_cleanup == WorktreeCleanup::NotApplicable
                }),
                "reviewer close did not report notApplicable worktree cleanup",
            )?;
        }
        Ok(receipt)
    }

    /// Confirm the persisted permanent-close rejection without activating the child.
    pub fn refused_closed_send(&self, check: ClosedSendCheck<'_>) -> Progress<ClosedSendEvidence> {
        require(
            check.close.succeeded_for(&check.child.agent_id),
            "closed-send probe lacks the real explicit close receipt",
        )?;
        let route: Detail = self.model(
            &format!("{}-route", check.label),
            json!({"accountId":check.child.model.account_id,"modelId":check.child.model.model_id}),
        )?;
        require(
            route.account_id == check.child.model.account_id && route.available,
            "closed-send probe route is unavailable; a configuration/admission failure is not closed evidence",
        )?;
        let rows: Vec<AgentRow> =
            self.read(&format!("{}-before", check.label), "list_agents", json!({}))?;
        let before = closed_child_state(&rows, &check)?;
        self.latest_completed_turn(
            &format!("{}-before-session", check.label),
            LatestTurnCheck {
                row: rows
                    .iter()
                    .find(|row| row.id == check.child.agent_id)
                    .context("closed-send target disappeared before latest Turn check")?,
                child: check.child,
                turn_id: check.turn_id,
                history: TurnHistory::Always,
            },
        )?;
        let mut expectation = completion_expectation(&check.child.model)?;
        expectation.continuation = Some(ContinuationTag {
            target_agent_id: check.child.agent_id.clone(),
            intent: format!("{}-{}", self.prefix, check.label),
        });
        let message = format!(
            "{}\nDELEGATION_EXPECT_COMPLETION:{}",
            check.marker,
            serde_json::to_string(&expectation).context("encode closed-send probe input")?
        );
        let arguments = json!({"target":check.child.agent_id,"message":message});
        let call_id = format!("{}-{}", self.prefix, check.label);
        match self.raw(check.label, "send_message", arguments.clone()) {
            Err(Stop::Call(mut decision))
                if decision
                    .call
                    .as_ref()
                    .is_some_and(|call| call.id == call_id) =>
            {
                // Capture the external counter before the original send dispatch,
                // never when a later wait/status query is pending.
                decision.receipt = Some(json!(ClosedSendAttempt {
                    call_id,
                    tool: "send_message".into(),
                    target: check.child.agent_id.clone(),
                    provider_requests_before: self
                        .environment
                        .targeted_requests(&check.child.agent_id)?,
                    before,
                }));
                return Err(Stop::Call(decision));
            }
            Err(other) => return Err(other),
            Ok(_) => {}
        }
        let failed_output =
            self.failed_tool_output(check.label, "send_message", arguments.clone())?;
        let error = failed_output.text;
        let declaration = self
            .request
            .input
            .iter()
            .find(|item| item.is_call() && item.call_id.as_deref() == Some(&call_id))
            .context("closed-send result lost its exact call declaration")?;
        let declared_arguments: Value = serde_json::from_str(
            declaration
                .wire_arguments()
                .as_deref()
                .context("closed-send declaration has no arguments")?,
        )
        .context("decode closed-send arguments")?;
        require(
            declaration.name.as_deref() == Some("run_code")
                && declared_arguments == crate::lua::program_input("send_message", &arguments),
            "closed-send callId/name/target/message association changed",
        )?;
        require(
            failed_output.task_status == "failed"
                && serde_json::from_str::<Sent>(&error).is_err()
                && serde_json::from_str::<Value>(&error).is_err()
                && super::is_permanently_closed_send_error(&error),
            "closed-send did not return the exact permanently-closed failure (ACK/other errors are not proof)",
        )?;
        let attempt = {
            let observations = self
                .environment
                .observations
                .lock()
                .map_err(|_| anyhow::anyhow!("delegation observation lock poisoned"))?;
            let mut attempts = observations
                .iter()
                .filter(|row| row.note == check.label)
                .map(|row| {
                    serde_json::from_value::<ClosedSendAttempt>(
                        row.receipt
                            .clone()
                            .context("closed-send dispatch lost its pre-call evidence")?,
                    )
                    .context("decode closed-send dispatch evidence")
                })
                .collect::<Result<Vec<_>>>()?;
            require(
                attempts.len() == 1,
                "closed-send dispatch evidence is missing or duplicated",
            )?;
            attempts
                .pop()
                .context("closed-send has no original dispatch")?
        };
        require(
            attempt.call_id == call_id
                && attempt.tool == "send_message"
                && attempt.target == check.child.agent_id
                && attempt.before == before,
            "closed-send pre-call identity/state differs from its actual dispatch",
        )?;
        let rows: Vec<AgentRow> =
            self.read(&format!("{}-after", check.label), "list_agents", json!({}))?;
        let after = closed_child_state(&rows, &check)?;
        self.latest_completed_turn(
            &format!("{}-after-session", check.label),
            LatestTurnCheck {
                row: rows
                    .iter()
                    .find(|row| row.id == check.child.agent_id)
                    .context("closed-send target disappeared after latest Turn check")?,
                child: check.child,
                turn_id: check.turn_id,
                history: TurnHistory::Always,
            },
        )?;
        let provider_requests_after = self.environment.targeted_requests(&check.child.agent_id)?;
        require(
            after == before && provider_requests_after == attempt.provider_requests_before,
            "closed child acquired a new Turn, changed state or reached the provider",
        )?;
        Ok(ClosedSendEvidence {
            call_id,
            tool: "send_message".into(),
            target: check.child.agent_id.clone(),
            tool_error: error,
            task_status: failed_output.task_status,
            provider_requests_before: attempt.provider_requests_before,
            provider_requests_after,
            before,
            after,
        })
    }

    /// A missing list projection needs durable public history. A conflicting
    /// projection is a failure, never a reason to replace it with history.
    pub fn latest_completed_turn(&self, label: &str, check: LatestTurnCheck<'_>) -> Progress<()> {
        require(
            check.row.id == check.child.agent_id && !check.turn_id.trim().is_empty(),
            "latest Turn evidence belongs to a different or invalid child/Turn",
        )?;
        let root = check
            .row
            .parent_id
            .as_deref()
            .context("latest Turn target has no direct parent")?;
        let missing = match check.row.last_turn.as_ref() {
            Some(turn) => {
                require(
                    turn.turn_id == check.turn_id
                        && matches!(&turn.state, TurnState::Finished(outcome) if outcome == "completed"),
                    "listed latest Turn conflicts with the expected completed report",
                )?;
                false
            }
            None => true,
        };
        if missing || matches!(check.history, TurnHistory::Always) {
            self.saved_completed_turn(label, check.child, root, check.turn_id)?;
        }
        Ok(())
    }

    fn saved_completed_turn(
        &self,
        label: &str,
        child: &Spawn,
        root: &str,
        turn_id: &str,
    ) -> Progress<()> {
        let mut cursor = None;
        let mut through = None;
        let mut previous_seq = None;
        for index in 0..4 {
            let page: SavedPage = self.read(
                &format!("{label}-{index}"),
                "read_agent_session",
                json!({"target":child.agent_id,"order":"descending","includeHidden":true,"limit":50,"cursor":cursor}),
            )?;
            require(
                page.agent_id == child.agent_id
                    && page.path == [root, child.agent_id.as_str()]
                    && matches!(page.order, SavedOrder::Descending)
                    && page.include_hidden
                    && page.history_through_seq > 0
                    && through.is_none_or(|value| value == page.history_through_seq)
                    && page.items.len() <= 50
                    && page.has_more == page.next_cursor.is_some(),
                "saved child Turn query lost its target/parent/order/watermark contract",
            )?;
            through = Some(page.history_through_seq);
            for item in page.items {
                require(
                    !item.event_id.trim().is_empty()
                        && previous_seq.is_none_or(|seq| item.seq < seq),
                    "saved child Turn page is unordered or invalid",
                )?;
                previous_seq = Some(item.seq);
                if item.kind == "turn_ended" {
                    let data = item.data.context("turn_ended event lacks head data")?;
                    let head: SavedBusinessHead =
                        serde_json::from_value(data).context("decode turn_ended business head")?;
                    if let SavedBusinessHead::Turn(turn) = head {
                        require(
                            item.turn_id.as_deref() == Some(turn_id)
                                && turn.turn_id == turn_id
                                && turn.state == SavedTurnState::Completed
                                && turn.finished_at.is_some_and(|at| at > 0),
                            "child history has a different or non-completed latest Turn",
                        )?;
                        return Ok(());
                    }
                }
            }
            cursor = page.next_cursor;
            require(
                cursor.is_some(),
                "saved child history has no completed Turn evidence",
            )?;
        }
        Err(anyhow::anyhow!("saved child latest Turn exceeded four bounded history pages").into())
    }

    pub fn send(&self, label: &str, child: &Spawn, marker: &str) -> Progress<Continuation> {
        let intent = format!("{}-{label}", self.prefix);
        let mut expectation = completion_expectation(&child.model)?;
        expectation.continuation = Some(ContinuationTag {
            target_agent_id: child.agent_id.clone(),
            intent: intent.clone(),
        });
        let expectation =
            serde_json::to_string(&expectation).context("encode continuation expectation")?;
        let message = format!("{marker}\nDELEGATION_EXPECT_COMPLETION:{expectation}");
        let receipt: Sent = self.read(
            label,
            "send_message",
            json!({"target":child.agent_id,"message":message}),
        )?;
        require(
            receipt.target == child.agent_id
                && receipt.sequence > 0
                && !receipt.message_id.trim().is_empty(),
            "continuation did not return a real target/input delivery identity",
        )?;
        Ok(Continuation {
            receipt,
            intent,
            input_sha256: input_digest(&message),
        })
    }
}

fn closed_child_state(rows: &[AgentRow], check: &ClosedSendCheck<'_>) -> Result<ClosedChildState> {
    require(
        rows.iter().any(|row| {
            row.id == check.root && row.parent_id.is_none() && row.lifecycle == Lifecycle::Open
        }),
        "closed-send caller is not the live original root",
    )?;
    let row = rows
        .iter()
        .find(|row| row.id == check.child.agent_id)
        .context("closed-send target is missing from the real directory")?;
    require(
        row.parent_id.as_deref() == Some(check.root)
            && row.lifecycle == Lifecycle::Closed
            && row.frozen_model.as_ref() == Some(&check.child.model)
            && row.pending_inputs == 0
            && row.running_tasks == 0,
        "closed-send target is not the unchanged closed direct child/frozen route/final Turn",
    )?;
    Ok(ClosedChildState {
        target: check.child.agent_id.clone(),
        parent_agent_id: check.root.into(),
        model: check.child.model.clone(),
        turn_id: check.turn_id.into(),
        lifecycle: Lifecycle::Closed,
        pending_inputs: row.pending_inputs,
        running_tasks: row.running_tasks,
    })
}

pub(super) fn completion_expectation(route: &Route) -> Result<CompletionExpectation> {
    let alias = if route.account_id.ends_with("-a") {
        "a"
    } else if route.account_id.ends_with("-b") {
        "b"
    } else {
        anyhow::bail!("production query selected an unexpected synthetic account")
    };
    Ok(CompletionExpectation {
        model_id: route.model_id.clone(),
        endpoint_alias: alias.into(),
        account_id: Some(route.account_id.clone()),
        effort: route.effort.clone(),
        continuation: None,
    })
}

pub(super) fn evaluation_arguments(
    child: &Spawn,
    report: &Report,
    revision: u64,
    comment: &str,
) -> Value {
    json!({"target":child.agent_id,"evaluation":{"expectedTurnId":report.turn_id,"expectedRevision":revision,"taskCategory":"general","outcome":"passed","quality":4,"instructionFollowing":5,"comment":comment}})
}

pub(super) fn select(models: &[Model], suffix: &str, model_id: &str) -> Result<Route> {
    models.iter().find(|model| model.account_id.ends_with(suffix) && model.model_id == model_id)
        .map(Model::route).context("requested synthetic identity was not returned by the production model query; no fallback")
}

/// Decode a real one-item batch response; failures remain explicit fixture failures.
pub(super) fn decode_model<T: DeserializeOwned>(batch: Value) -> Progress<T> {
    let results = batch["results"]
        .as_array()
        .context("batch details have no results")?;
    require(
        results.len() == 1 && results[0]["status"] == "found",
        "expected one found model detail",
    )?;
    Ok(serde_json::from_value(results[0]["detail"].clone()).context("decode model detail")?)
}
