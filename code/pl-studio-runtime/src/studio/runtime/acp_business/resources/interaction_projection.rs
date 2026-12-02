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

/// ACP echoes can include model-facing values in raw data, text and media. Read safe
/// receipt data from its original session owner and discard the peer's copies.
pub(super) fn project_tool_calls(
    workflow: Option<Weak<AcpWorkflowPlanOwner>>,
) -> ProjectObservedToolCall {
    let mut projection = InteractionProjection {
        workflow,
        ..InteractionProjection::default()
    };
    Box::new(move |run, event| projection.project(run, event))
}

#[derive(Default)]
struct InteractionProjection {
    workflow: Option<Weak<AcpWorkflowPlanOwner>>,
    last_run: Option<RunId>,
    private: VecDeque<([u8; 32], &'static str)>,
    ordinary: VecDeque<([u8; 32], ToolIdentity)>,
}

struct QuestionEcho {
    public_receipt: Option<Value>,
}

impl InteractionProjection {
    fn project(&mut self, run: Option<RunId>, event: ObservedToolCall<'_>) -> bool {
        if self.last_run != run {
            self.ordinary.clear();
            self.last_run = run;
        }
        match event {
            ObservedToolCall::Call(call) => {
                let identity =
                    identity(&call.tool_call_id, call.name.as_deref(), call.meta.as_ref());
                let receipt = self.receipt(
                    identity,
                    call.raw_input.as_ref(),
                    call.raw_output.as_ref(),
                    &call.content,
                );
                if let Some((name, _)) = self.private_tool(identity, receipt.is_some()) {
                    call.title = name.into();
                    call.name = (name != INTERACTION).then(|| name.into());
                    call.raw_output = receipt.and_then(|echo| echo.public_receipt);
                    call.content.clear();
                    call.locations.clear();
                    call.raw_input = None;
                    call.meta = None;
                    return true;
                }
                self.remember_ordinary(identity);
            }
            ObservedToolCall::Update(update) => {
                let fields = &mut update.fields;
                let identity = identity(
                    &update.tool_call_id,
                    fields.name.as_deref(),
                    update.meta.as_ref(),
                );
                let receipt = self.receipt(
                    identity,
                    fields.raw_input.as_ref(),
                    fields.raw_output.as_ref(),
                    fields.content.as_deref().unwrap_or_default(),
                );
                if let Some((name, newly_private)) = self.private_tool(identity, receipt.is_some())
                {
                    // A partial update that first identifies the tool must also clear
                    // any details the product timeline merged from an earlier update.
                    if newly_private || fields.raw_output.is_some() || receipt.is_some() {
                        fields.raw_output = Some(
                            receipt
                                .and_then(|echo| echo.public_receipt)
                                .unwrap_or_else(|| Value::String(REDACTED.into())),
                        );
                    }
                    fields.title = Some(name.into());
                    fields.name = (name != INTERACTION).then(|| name.into());
                    fields.content = Some(Vec::new());
                    fields.locations = Some(Vec::new());
                    fields.raw_input = Some(Value::String(REDACTED.into()));
                    update.meta = Some(Meta::default());
                    return true;
                }
                if identity.tool != ToolIdentity::Unnamed {
                    self.remember_ordinary(identity);
                }
                // The peer can replay a partial update on its own, or omit identity
                // after a call has fallen out of the bounded window. Only withhold
                // output on those uncorrelated deltas. Named ordinary calls and their
                // correlated deltas still keep their details.
                if self.ordinary_identity(identity.id).is_none()
                    && (fields.content.is_some() || fields.raw_output.is_some())
                {
                    fields.content = Some(Vec::new());
                    fields.raw_output = Some(Value::String(REDACTED.into()));
                }
            }
        }
        false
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
        if tool == ToolIdentity::Other {
            return None;
        }
        let public_echo = |id| QuestionEcho {
            public_receipt: self.observed_receipt(id),
        };
        if let Some(id) = raw_output.and_then(question_result_id) {
            return Some(public_echo(id));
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
        content.iter().find_map(|block| {
            let ToolCallContent::Content(block) = block else {
                return None;
            };
            let ContentBlock::Text(text) = &block.content else {
                return None;
            };
            if !text.text.trim_start().starts_with('{') {
                return None;
            }
            let value = serde_json::from_str(&text.text).ok()?;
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
            ToolIdentity::Unnamed if has_answer_receipt => INTERACTION,
            _ => return None,
        };
        self.ordinary.retain(|(id, _)| *id != identity.id);
        remember(&mut self.private, (identity.id, tool));
        Some((tool, true))
    }

    fn effective_tool(&self, identity: Identity) -> ToolIdentity {
        if identity.tool == ToolIdentity::Unnamed {
            self.ordinary_identity(identity.id)
                .unwrap_or(ToolIdentity::Unnamed)
        } else {
            identity.tool
        }
    }

    fn ordinary_identity(&self, call_id: [u8; 32]) -> Option<ToolIdentity> {
        self.ordinary
            .iter()
            .find_map(|(id, tool)| (*id == call_id).then_some(*tool))
    }

    fn remember_ordinary(&mut self, identity: Identity) {
        if let Some((_, tool)) = self.ordinary.iter_mut().find(|(id, _)| *id == identity.id) {
            if identity.tool != ToolIdentity::Unnamed {
                *tool = identity.tool;
            }
        } else {
            remember(&mut self.ordinary, (identity.id, identity.tool));
        }
    }
}

fn question_result_id(raw: &Value) -> Option<&str> {
    // A nameless call can still carry the host's structured answered-question receipt.
    // The wire envelope and the unwrapped result both occur in ACP peer reports.
    [
        "",
        "/result",
        "/structuredContent/result",
        "/result/structuredContent/result",
        "/result/result/structuredContent/result",
        "/_meta/io.anywork~1partialResult/structuredContent/result",
        "/result/_meta/io.anywork~1partialResult/structuredContent/result",
    ]
    .iter()
    .filter_map(|path| raw.pointer(path))
    .find_map(|value| {
        if value["kind"] == "question"
            && value["status"] == "resolved"
            && value["decision"] == "answered"
            && value["answers"].is_object()
        {
            value["interactionId"].as_str()
        } else if value["task"]["toolId"] == ASK {
            interaction_task_id(&value["task"]["taskId"])
        } else {
            None
        }
    })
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
