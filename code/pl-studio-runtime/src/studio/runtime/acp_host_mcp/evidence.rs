//! Opt-in Host call trace wire. The projections here are diagnostic only.
//!
//! Version 2 defines an allowlist for each argument and result direction.
//! An unlisted input projects to an empty object. An unlisted result projects
//! to null. The outer record still identifies the invocation and its outcome.

use super::{
    CLOSE_AGENT, HostResult, SPAWN_AGENT, WAIT_AGENT, collaboration_evidence,
    command_task_query_evidence, command_terminal_evidence,
};
use any_agent::thread::task::TaskStatus;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

type Fields = Map<String, Value>;

const EXEC: &str = "anywork_exec";
const LIST_TASKS: &str = "anywork_list_tool_tasks";
const GET_TASK: &str = "anywork_get_tool_task";
const CANCEL_TASK: &str = "anywork_cancel_tool_task";
const WAIT: &str = "anywork_wait";
const LIST_AGENTS: &str = "anywork_list_agents";
const FIXTURE_CHILD_PROFILE: &str = "agy-live-acceptance-child";
pub(super) const VERSION: u32 = 2;

pub(super) fn domain(id: &str) -> Option<&str> {
    matches!(id, "workspace" | "host").then_some(id)
}

/// Admit the synthetic AGY child Profile in arguments and original receipts.
pub(super) fn fixture_child_profile_id(value: &Value) -> Option<&'static str> {
    (value.as_str() == Some(FIXTURE_CHILD_PROFILE)).then_some(FIXTURE_CHILD_PROFILE)
}

fn one_of<'a>(value: &'a Value, options: &[&str]) -> Option<&'a str> {
    value.as_str().filter(|value| options.contains(value))
}

fn generated_id<'a>(value: &'a Value, prefix: &str) -> Option<&'a str> {
    let id = value.as_str()?;
    let (stamp, sequence) = id.strip_prefix(prefix)?.split_once('-')?;
    let hex = |part: &str, max_len| {
        (1..=max_len).contains(&part.len())
            && part.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    };
    (hex(stamp, 32) && hex(sequence, 16)).then_some(id)
}

fn task_id(value: &Value) -> Option<&str> {
    generated_id(value, "task:acp-call-")
}

fn agent_id(value: &Value) -> Option<&str> {
    generated_id(value, "agent-").or_else(|| generated_id(value, "thread-"))
}

fn tracked_tool(value: &Value) -> Option<&str> {
    one_of(
        value,
        &[EXEC, "exec", SPAWN_AGENT, WAIT_AGENT, CLOSE_AGENT, WAIT],
    )
}

fn keep<T: Into<Value>>(fields: &mut Fields, key: &str, value: Option<T>) {
    if let Some(value) = value {
        fields.insert(key.into(), value.into());
    }
}

/// Produce the only argument values allowed to outlive dispatch for tracing.
/// The AGY fixture's Dart projection mirrors this wire for multiset matching.
pub(super) fn arguments(tool: &str, input: &Value, continued: bool) -> Value {
    let mut out = Fields::new();
    if continued {
        return Value::Object(out);
    }
    match tool {
        EXEC => match input["action"].as_str() {
            Some(action @ ("write" | "close")) => {
                keep(&mut out, "action", Some(action));
                keep(&mut out, "pid", task_id(&input["pid"]));
                if action == "write"
                    && let Some(data) = input["data"].as_str()
                {
                    keep(&mut out, "stdinBytes", Some(data.len()));
                    keep(
                        &mut out,
                        "fixtureStdinSha256",
                        fixture_stdin(data).then(|| hex::encode(Sha256::digest(data))),
                    );
                }
            }
            _ if input.get("action").is_none() => {
                keep(&mut out, "cwd", one_of(&input["cwd"], &["."]));
                keep(
                    &mut out,
                    "domain",
                    input["domain"].as_str().and_then(domain),
                );
                keep(&mut out, "timeoutMs", input["timeoutMs"].as_u64());
                keep(&mut out, "maxOutputBytes", input["maxOutputBytes"].as_u64());
                keep(&mut out, "interactive", input["interactive"].as_bool());
                keep(
                    &mut out,
                    "fixtureCommand",
                    input["command"].as_str().and_then(fixture_command),
                );
            }
            _ => {}
        },
        LIST_TASKS => {
            keep(&mut out, "toolId", tracked_tool(&input["toolId"]));
            keep(
                &mut out,
                "scope",
                one_of(&input["scope"], &["turn", "session"]),
            );
        }
        GET_TASK | CANCEL_TASK => {
            keep(&mut out, "taskId", task_id(&input["taskId"]));
            if tool == GET_TASK {
                keep(&mut out, "resultCursor", input["resultCursor"].as_u64());
            }
        }
        WAIT => {
            if let Some(ids) = input["taskIds"].as_array() {
                let ids: Vec<_> = ids.iter().filter_map(task_id).collect();
                keep(&mut out, "taskIds", Some(json!(ids)));
            }
            keep(&mut out, "timeoutMs", input["timeoutMs"].as_u64());
        }
        SPAWN_AGENT => {
            keep(
                &mut out,
                "profileId",
                fixture_child_profile_id(&input["profileId"]),
            );
            for (key, fact) in [
                ("message", "messageBytes"),
                ("taskSummary", "taskSummaryBytes"),
            ] {
                keep(&mut out, fact, input[key].as_str().map(str::len));
            }
            let has_non_acp_options = [
                "modelSelection",
                "writablePaths",
                "reviewTargetAgentId",
                "reviewFeedback",
            ]
            .iter()
            .any(|key| !input[*key].is_null());
            keep(&mut out, "hasNonAcpOptions", Some(has_non_acp_options));
        }
        WAIT_AGENT | CLOSE_AGENT => {
            keep(&mut out, "target", agent_id(&input["target"]));
            if tool == WAIT_AGENT {
                keep(&mut out, "timeoutMs", input["timeoutMs"].as_u64());
                keep(
                    &mut out,
                    "afterBytes",
                    input["after"].as_str().map(str::len),
                );
            } else {
                keep(&mut out, "force", input["force"].as_bool());
            }
        }
        _ => {}
    }
    Value::Object(out)
}

fn fixture_command(command: &str) -> Option<&'static str> {
    // Exact strings produced by AgyRemoteWorkspace.processCommand. No substring
    // matching, general shell parsing, or digest of a caller-supplied command.
    match command {
        r#"sh -c 'cat /proc/$$/stat > stdin.proc; cat > stdin-value.txt; printf "eof\n" > stdin-eof.txt'"# => {
            Some("stdin")
        }
        r#"sh -c 'cat /proc/$$/stat > cancel.proc; sleep 300 & child=$!; cat /proc/$child/stat > cancel-child.proc; wait "$child"'"# => {
            Some("cancel")
        }
        r#"sh -c 'cat /proc/$$/stat > shutdown.proc; sleep 300 & child=$!; cat /proc/$child/stat > shutdown-child.proc; wait "$child"'"# => {
            Some("shutdown")
        }
        _ => None,
    }
}

fn fixture_stdin(data: &str) -> bool {
    data.strip_prefix("ACP284LIVEOK")
        .and_then(|value| value.strip_suffix("A-stdin\n"))
        .is_some_and(|digits| digits.len() == 13 && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn task_row(row: &Value) -> Option<Value> {
    let mut projected = json!({
        "taskId": task_id(&row["taskId"])?,
        "status": TaskStatus::deserialize(&row["status"]).ok()?,
        "cancelRequested": row["cancelRequested"].as_bool()?,
    });
    if let Some(tool) = tracked_tool(&row["toolId"]) {
        projected["toolId"] = json!(tool);
    }
    Some(projected)
}

pub(super) fn close_agent_result(value: &Value, arguments: Option<&Value>) -> Option<Value> {
    let target = agent_id(&value["target"])?;
    if arguments.is_some_and(|input| input["target"] != target) {
        return None;
    }
    let agents = value["agents"]
        .as_array()?
        .iter()
        .map(|row| {
            Some(json!({
                "agentId": agent_id(&row["agentId"])?,
                "executionClosed": row["executionClosed"].as_bool()?,
            }))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(json!({
        "target": target,
        "agents": agents,
        "errorPresent": !value.get("error")?.is_null(),
    }))
}

/// Select facts from the original reply. Unknown tools and errors contribute
/// only the enclosing call record. An accepted pending ID comes from HostCall.
pub(super) fn data(
    tool: &str,
    caller: &str,
    input: &Value,
    result: &HostResult,
    continued: bool,
) -> Option<Value> {
    if continued || result.is_error {
        return None;
    }
    let value = result.result.data()?;
    match tool {
        GET_TASK => command_task_query_evidence(input, value),
        SPAWN_AGENT | WAIT_AGENT | CLOSE_AGENT => collaboration_evidence(tool, result, Some(input)),
        EXEC => match input["action"].as_str() {
            Some("write") => Some(json!({"writtenBytes": value["writtenBytes"].as_u64()?})),
            Some("close") => Some(json!({"closed": value["closed"].as_bool()?})),
            None => command_terminal_evidence(task_id(&value["pid"])?, result),
            _ => None,
        },
        LIST_TASKS => Some(json!(
            value
                .as_array()?
                .iter()
                .filter_map(task_row)
                .collect::<Vec<_>>()
        )),
        WAIT => Some(json!({
            "timedOut": value["timedOut"].as_bool()?,
            "tasks": value["tasks"].as_array()?.iter().filter_map(task_row).collect::<Vec<_>>(),
        })),
        CANCEL_TASK if value["taskId"] == input["taskId"] => Some(json!({
            "taskId": task_id(&value["taskId"])?,
            "cancellation": one_of(&value["cancellation"], &["requested", "alreadyRequested", "alreadyFinished"])?,
        })),
        LIST_AGENTS => {
            let mut rows = value.as_array()?.iter().filter(|row| row["id"] == caller);
            let row = rows.next()?;
            if rows.next().is_some() {
                return None;
            }
            Some(json!([{
                "id": caller,
                "hostMcp": {
                    "injected": row["hostMcp"]["injected"].as_bool()?,
                    "observedToolCalls": row["hostMcp"]["observedToolCalls"].as_u64()?,
                },
            }]))
        }
        _ => None,
    }
}
