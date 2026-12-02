use std::collections::VecDeque;
use std::sync::Weak;

use pl_acp::session::{
    ObservedToolCall, ProjectObservedToolCall, RunId,
    schema::{ContentBlock, Meta, ToolCallContent, ToolCallId},
};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::super::AcpWorkflowPlanOwner;

#[cfg(all(test, target_os = "linux"))]
mod tests;

const ASK: &str = "anywork_request_user_input";
const STATUS: &str = "anywork_interaction_status";
const QUERY: &str = "anywork_get_tool_task";
const INTERACTION: &str = "Host interaction";
const REDACTED: &str = "[redacted]";
const MAX_CALLS: usize = 256;
const MAX_TASK_ID_BYTES: usize = 256;

/// ACP echoes can include model-facing values in raw data, text and media. Read safe
/// receipt data from its original session owner and discard the peer's copies.
pub(super) fn project_tool_calls(
    workflow: Option<Weak<AcpWorkflowPlanOwner>>,
    ordinary_task: impl Fn(&str) -> bool + Send + 'static,
) -> ProjectObservedToolCall {
    let mut projection = InteractionProjection {
        workflow,
        ordinary_task: Box::new(ordinary_task),
        last_run: None,
        private: VecDeque::new(),
        tools: VecDeque::new(),
    };
    Box::new(move |run, event| projection.project(run, event))
}

struct InteractionProjection {
    workflow: Option<Weak<AcpWorkflowPlanOwner>>,
    ordinary_task: Box<dyn Fn(&str) -> bool + Send>,
    last_run: Option<RunId>,
    private: VecDeque<([u8; 32], &'static str)>,
    tools: VecDeque<ObservedTool>,
}

struct ObservedTool {
    identity: Identity,
    query_task_id: Option<String>,
    query_conflict: bool,
}

struct QuestionEcho {
    public_receipt: Option<Value>,
}

struct RestrictedEcho {
    name: &'static str,
    public_receipt: Option<Value>,
    clear_previous: bool,
}

impl InteractionProjection {
    fn project(&mut self, run: Option<RunId>, event: ObservedToolCall<'_>) -> bool {
        if self.last_run != run {
            self.tools.clear();
            self.last_run = run;
        }
        match event {
            ObservedToolCall::Call(call) => {
                let identity =
                    identity(&call.tool_call_id, call.name.as_deref(), call.meta.as_ref());
                if let Some(echo) = self.restriction(
                    identity,
                    call.raw_input.as_ref(),
                    call.raw_output.as_ref(),
                    &call.content,
                ) {
                    let name = echo.name;
                    call.title = name.into();
                    call.name = (name != INTERACTION).then(|| name.into());
                    call.raw_output = echo.public_receipt;
                    call.content.clear();
                    call.locations.clear();
                    call.raw_input = None;
                    call.meta = None;
                    return true;
                }
                self.remember_tool(identity);
            }
            ObservedToolCall::Update(update) => {
                let fields = &mut update.fields;
                let identity = identity(
                    &update.tool_call_id,
                    fields.name.as_deref(),
                    update.meta.as_ref(),
                );
                if let Some(echo) = self.restriction(
                    identity,
                    fields.raw_input.as_ref(),
                    fields.raw_output.as_ref(),
                    fields.content.as_deref().unwrap_or_default(),
                ) {
                    let name = echo.name;
                    // A partial update that first identifies the tool must also clear
                    // any details the product timeline merged from an earlier update.
                    if echo.clear_previous
                        || echo.public_receipt.is_some()
                        || fields.raw_output.is_some()
                        || fields.content.is_some()
                    {
                        fields.raw_output = Some(
                            echo.public_receipt
                                .unwrap_or_else(|| Value::String(REDACTED.into())),
                        );
                        fields.content = Some(Vec::new());
                    }
                    fields.title = Some(name.into());
                    fields.name = (name != INTERACTION).then(|| name.into());
                    fields.locations = Some(Vec::new());
                    fields.raw_input = Some(Value::String(REDACTED.into()));
                    update.meta = Some(Meta::default());
                    return true;
                }
                if identity.tool != ToolIdentity::Unnamed {
                    self.remember_tool(identity);
                }
                // The peer can replay a partial update on its own, or omit identity
                // after a call has fallen out of the bounded window. Only withhold
                // output on those uncorrelated deltas. Named ordinary calls and their
                // correlated deltas still keep their details.
                if self.known_tool(identity.id).is_none()
                    && (fields.content.is_some() || fields.raw_output.is_some())
                {
                    fields.content = Some(Vec::new());
                    fields.raw_output = Some(Value::String(REDACTED.into()));
                }
            }
        }
        false
    }

    fn restriction(
        &mut self,
        identity: Identity,
        raw_input: Option<&Value>,
        raw_output: Option<&Value>,
        content: &[ToolCallContent],
    ) -> Option<RestrictedEcho> {
        let receipt = self.receipt(identity, raw_input, raw_output, content);
        if let Some((name, newly_private)) = self.private_tool(identity, receipt.is_some()) {
            return Some(RestrictedEcho {
                name,
                public_receipt: receipt.and_then(|echo| echo.public_receipt),
                clear_previous: newly_private,
            });
        }
        if self.effective_tool(identity) != ToolIdentity::Query
            || self.proves_ordinary_query(identity, raw_input, raw_output, content)
        {
            return None;
        }
        // A query result can contain only an opaque fragment of the original answer.
        // A missing or momentarily inaccessible interaction record cannot prove it
        // belongs to an ordinary tool. Keep tracking the query until a reply proves it.
        Some(RestrictedEcho {
            name: QUERY,
            public_receipt: None,
            clear_previous: false,
        })
    }

    fn proves_ordinary_query(
        &mut self,
        identity: Identity,
        raw_input: Option<&Value>,
        raw_output: Option<&Value>,
        content: &[ToolCallContent],
    ) -> bool {
        let observed = self.remember_tool(Identity {
            tool: ToolIdentity::Query,
            ..identity
        });
        if observed.query_conflict {
            return false;
        }
        let mut task_id = observed.query_task_id.clone();
        let mut agrees = |candidate: &str| match &task_id {
            Some(previous) => previous == candidate,
            None if candidate.starts_with("task:") && candidate.len() <= MAX_TASK_ID_BYTES => {
                task_id = Some(candidate.to_owned());
                true
            }
            None => false,
        };
        for candidate in [
            raw_input.and_then(|input| input["taskId"].as_str()),
            raw_output.and_then(reported_query_task_id),
        ]
        .into_iter()
        .flatten()
        {
            if !agrees(candidate) {
                observed.query_conflict = true;
                return false;
            }
        }
        for value in content.iter().filter_map(tool_content_json) {
            if let Some(candidate) = reported_query_task_id(&value)
                && !agrees(candidate)
            {
                observed.query_conflict = true;
                return false;
            }
        }
        // The protocol is only a source of candidate IDs. Revalidate against
        // the originating Host MCP instance on each observation.
        observed.query_task_id = task_id;
        self.known_tool(identity.id)
            .and_then(|tool| tool.query_task_id.as_deref())
            .is_some_and(&self.ordinary_task)
    }

    fn observed_receipt(&self, id: &str) -> Option<Value> {
        self.workflow
            .as_ref()?
            .upgrade()?
            .observed_question_receipt(id)
    }

    fn receipt(
        &self,
        identity: Identity,
        raw_input: Option<&Value>,
        raw_output: Option<&Value>,
        content: &[ToolCallContent],
    ) -> Option<QuestionEcho> {
        let tool = self.effective_tool(identity);
        if let Some(id) = raw_output.and_then(question_result_id) {
            let public_receipt = self.observed_receipt(id);
            // A provider-specific tool name can still wrap a result known by this owner.
            if tool != ToolIdentity::Other || public_receipt.is_some() {
                return Some(QuestionEcho { public_receipt });
            }
        }
        if tool == ToolIdentity::Other {
            return None;
        }
        if tool == ToolIdentity::Query
            && let Some(id) = raw_input
                .and_then(|input| input.get("taskId"))
                .and_then(interaction_task_id)
            && let Some(public_receipt) = self.observed_receipt(id)
        {
            // The same task ID syntax is used by ordinary tools. Only the
            // original workflow owner can confirm that this ID is a question.
            return Some(QuestionEcho {
                public_receipt: Some(public_receipt),
            });
        }
        // HostResult's text fallback can be echoed as an independent ACP block.
        // Only inspect blocks that decode as complete, structured receipts.
        content
            .iter()
            .filter_map(tool_content_json)
            .find_map(|value| {
                question_result_id(&value).map(|id| QuestionEcho {
                    public_receipt: self.observed_receipt(id),
                })
            })
    }

    fn private_tool(
        &mut self,
        identity: Identity,
        has_answer_receipt: bool,
    ) -> Option<(&'static str, bool)> {
        if let Some((_, name)) = self.private.iter().find(|(id, _)| *id == identity.id) {
            return Some((*name, false));
        }
        let tool = match self.effective_tool(identity) {
            ToolIdentity::Interaction(name) => name,
            ToolIdentity::Query if has_answer_receipt => QUERY,
            ToolIdentity::Unnamed | ToolIdentity::Other if has_answer_receipt => INTERACTION,
            _ => return None,
        };
        self.tools.retain(|tool| tool.identity.id != identity.id);
        remember(&mut self.private, (identity.id, tool));
        Some((tool, true))
    }

    fn effective_tool(&self, identity: Identity) -> ToolIdentity {
        match (
            identity.tool,
            self.known_tool(identity.id).map(|tool| tool.identity.tool),
        ) {
            (ToolIdentity::Unnamed, Some(tool))
            | (ToolIdentity::Other, Some(tool @ ToolIdentity::Query)) => tool,
            (tool, _) => tool,
        }
    }

    fn known_tool(&self, call_id: [u8; 32]) -> Option<&ObservedTool> {
        self.tools.iter().find(|tool| tool.identity.id == call_id)
    }

    fn remember_tool(&mut self, identity: Identity) -> &mut ObservedTool {
        let known = self
            .tools
            .iter()
            .position(|tool| tool.identity.id == identity.id);
        if let Some(index) = known {
            let tool = &mut self.tools[index];
            if identity.tool != ToolIdentity::Unnamed && tool.identity.tool != ToolIdentity::Query {
                tool.identity.tool = identity.tool;
            }
            return tool;
        }
        remember(
            &mut self.tools,
            ObservedTool {
                identity,
                query_task_id: None,
                query_conflict: false,
            },
        );
        self.tools.back_mut().expect("just recorded tool")
    }
}

fn question_result_id(raw: &Value) -> Option<&str> {
    // A nameless call can still carry the host's structured answered-question receipt.
    // The wire envelope and the unwrapped result both occur in ACP peer reports.
    reported_result_values(raw).find_map(|value| {
        if value["kind"] == "question"
            && value["status"] == "resolved"
            && value["decision"] == "answered"
            && value["answers"].is_object()
        {
            value["interactionId"].as_str()
        } else if matches!(
            value["task"]["toolId"].as_str(),
            Some(ASK | "request_user_input")
        ) {
            interaction_task_id(&value["task"]["taskId"])
        } else {
            None
        }
    })
}

fn reported_result_values(raw: &Value) -> impl Iterator<Item = &Value> {
    [
        "",
        "/result",
        "/structuredContent/result",
        "/result/structuredContent/result",
        "/result/result/structuredContent/result",
        "/_meta/io.anywork~1partialResult/structuredContent/result",
        "/result/_meta/io.anywork~1partialResult/structuredContent/result",
    ]
    .into_iter()
    .filter_map(|path| raw.pointer(path))
}

fn reported_query_task_id(value: &Value) -> Option<&str> {
    reported_result_values(value).find_map(|result| result["task"]["taskId"].as_str())
}

fn tool_content_json(block: &ToolCallContent) -> Option<Value> {
    let ToolCallContent::Content(block) = block else {
        return None;
    };
    let ContentBlock::Text(text) = &block.content else {
        return None;
    };
    if !text.text.trim_start().starts_with('{') {
        return None;
    }
    serde_json::from_str(&text.text).ok()
}

fn interaction_task_id(value: &Value) -> Option<&str> {
    value.as_str()?.strip_prefix("task:")
}

fn remember<T>(calls: &mut VecDeque<T>, entry: T) {
    if calls.len() == MAX_CALLS {
        calls.pop_front();
    }
    calls.push_back(entry);
}

#[derive(Clone, Copy)]
struct Identity {
    id: [u8; 32],
    tool: ToolIdentity,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToolIdentity {
    Unnamed,
    Other,
    Query,
    Interaction(&'static str),
}

fn identity(id: &ToolCallId, name: Option<&str>, meta: Option<&Meta>) -> Identity {
    let name = name.filter(|name| !name.is_empty());
    let mcp = meta
        .and_then(|meta| meta.get("mcp"))
        .and_then(Value::as_object);
    let server = mcp
        .and_then(|mcp| mcp.get("server"))
        .and_then(Value::as_str);
    let tool = mcp.and_then(|mcp| mcp.get("tool")).and_then(Value::as_str);
    let meta_tool = tool
        .filter(|_| server == Some("anywork"))
        .and_then(host_tool_identity);
    let named = name.and_then(host_tool_from_name);
    let tool = match (named, meta_tool) {
        (Some(private @ ToolIdentity::Interaction(_)), _)
        | (_, Some(private @ ToolIdentity::Interaction(_))) => private,
        (Some(known), _) | (_, Some(known)) => known,
        _ if name.is_some() || (server.is_some() && tool.is_some()) => ToolIdentity::Other,
        _ => ToolIdentity::Unnamed,
    };
    Identity {
        // The peer supplies the ID. Store a fixed-size key even for unusually long IDs.
        id: Sha256::digest(id.0.as_bytes()).into(),
        tool,
    }
}

fn host_tool_identity(tool: &str) -> Option<ToolIdentity> {
    match tool {
        ASK => Some(ToolIdentity::Interaction(ASK)),
        STATUS => Some(ToolIdentity::Interaction(STATUS)),
        QUERY => Some(ToolIdentity::Query),
        _ => None,
    }
}

fn host_tool_from_name(name: &str) -> Option<ToolIdentity> {
    host_tool_identity(name).or_else(|| {
        let namespace = name
            .strip_prefix("mcp")
            .and_then(strip_separator)
            .unwrap_or(name);
        namespace
            .strip_prefix("anywork")
            .and_then(strip_separator)
            .and_then(host_tool_identity)
    })
}

fn strip_separator(name: &str) -> Option<&str> {
    ["__", "_", ":", "/", ".", "-"]
        .iter()
        .find_map(|separator| name.strip_prefix(separator))
}
