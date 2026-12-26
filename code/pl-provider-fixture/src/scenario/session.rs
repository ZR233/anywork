use crate::{
    AppState, RecordedRequest, Reply, RequestMatch, Step, agent_report_contains,
    agent_report_identity, empty_model_reply, has_program_completion,
    invalid_schema_function_output, is_responses_tool_call, observed_tool_output, pending_programs,
    plan_decision_matches, program_batch_pending, prompt, prompt_identity_matches,
    prompt_images_match, question_history, reject_diagnostic, tool_delivery_contains,
    tool_directory, tool_images_pending, tool_output_contains, tool_scroll_pending,
    user_messages_contain,
};
use anyhow::Result;
use axum::http::StatusCode;
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct ScriptState {
    pub(crate) steps: Vec<Step>,
    pub(crate) cursor: usize,
    pub(crate) requests: Vec<RecordedRequest>,
    pub(crate) selecting_step: Option<usize>,
    // Duplicate optional prompts are a script constraint, independent of evidence retention.
    pub(crate) unseen_optional_prompts: HashSet<String>,
    pub(crate) omit_accepted_bodies: bool,
}

#[derive(Debug)]
pub(crate) enum MatchError {
    Unexpected,
    InvalidFunctionOutput,
}

pub(crate) fn match_step(
    state: &AppState,
    method: &str,
    path: &str,
    body: &Value,
) -> Result<Reply, MatchError> {
    let mut script = state.script.lock().expect("fixture state poisoned");
    consume(&mut script, method, path, body)
}

/// An upgrade is normally transparent. Consume a scripted rejection only if it
/// is reachable before the next required exchange, under the same cursor lock.
pub(crate) fn handshake_status(state: &AppState) -> Option<StatusCode> {
    let mut script = state.script.lock().expect("fixture state poisoned");
    let path = "/v1/responses";
    if !candidates(&script)
        .any(|index| matches!(script.steps[index].reply, Reply::WebSocketHandshake { .. }))
    {
        return None;
    }
    match consume(&mut script, "GET", path, &Value::Null) {
        Ok(Reply::WebSocketHandshake { status }) => {
            Some(StatusCode::from_u16(status).expect("validated status"))
        }
        _ => Some(StatusCode::BAD_REQUEST),
    }
}

fn consume(
    script: &mut ScriptState,
    method: &str,
    path: &str,
    body: &Value,
) -> Result<Reply, MatchError> {
    // Selection, consumption and evidence form one transaction. Network I/O is
    // performed by the transport after releasing the lock.
    let reply =
        select_step(script, method, path, body).and_then(|index| prepare_step(script, index, body));
    let diagnostic = reply.as_ref().err().map(|error| {
        let mut diagnostic = reject_diagnostic(script, method, path, body);
        if matches!(error, MatchError::InvalidFunctionOutput) {
            diagnostic.category = "invalid_function_call_output".into();
        }
        diagnostic
    });
    let accepted = reply.is_ok();
    if accepted
        && !script.unseen_optional_prompts.is_empty()
        && let Some(text) = prompt(body)
    {
        script.unseen_optional_prompts.remove(text);
    }
    let omit_body = accepted && script.omit_accepted_bodies;
    script.requests.push(RecordedRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        body: if omit_body { Value::Null } else { body.clone() },
        accepted,
        diagnostic,
    });
    reply
}

fn select_step(
    script: &ScriptState,
    method: &str,
    path: &str,
    body: &Value,
) -> Result<usize, MatchError> {
    if path == "/v1/responses" && invalid_schema_function_output(body, script) {
        return Err(MatchError::InvalidFunctionOutput);
    }
    candidates(script)
        .find(|&index| {
            let step = &script.steps[index];
            step.method() == method
                && step.protocol.path() == path
                && step.request.replay_matches(body)
                && matches_body(script, index, method, body)
        })
        .ok_or(MatchError::Unexpected)
}

fn candidates(script: &ScriptState) -> impl Iterator<Item = usize> + '_ {
    (script.cursor..script.steps.len())
        .take_while(|&index| index == script.cursor || script.steps[index - 1].optional)
}

fn matches_body(script: &ScriptState, index: usize, method: &str, body: &Value) -> bool {
    let step = &script.steps[index];
    match step.request.base() {
        RequestMatch::Replay { .. } => false,
        RequestMatch::Exact(value) => body == value,
        RequestMatch::EmptyContinuation {
            previous_response_id,
            step,
        } => {
            *step == index
                && method == "WS"
                && body["previous_response_id"].as_str() == Some(previous_response_id.as_str())
                && body["input"].as_array().is_some_and(Vec::is_empty)
        }
        RequestMatch::Prompt {
            text,
            step: ordinal,
        } => {
            *ordinal == index
                && prompt(body).is_some_and(|prompt| {
                    prompt == text
                        || (text == "请根据以上完整上下文生成压缩摘要。"
                            && prompt.ends_with(&format!("\n\n{text}")))
                })
                && (!step.optional
                    || script.selecting_step == Some(index)
                    || script.unseen_optional_prompts.contains(text))
        }
        RequestMatch::InteractionAnswers {
            call_id,
            text,
            step,
        } => {
            *step == index
                && question_history::matches_answers(
                    observed_tool_output(body, call_id).as_deref(),
                    text,
                )
        }
        RequestMatch::PlanDecision {
            call_id,
            revise,
            step,
        } => *step == index && plan_decision_matches(body, call_id, *revise),
        RequestMatch::PromptImages { text, images, step } => {
            *step == index && prompt_images_match(body, text.as_deref(), images)
        }
        RequestMatch::Compaction { marker, step } => {
            *step == index
                && body["input"]
                    .as_array()
                    .and_then(|items| items.last())
                    .is_some_and(|item| item["type"] == "compaction_trigger")
                && body["input"].to_string().contains(marker)
        }
        RequestMatch::Delivery { marker, step } => {
            *step == index
                && user_messages_contain(&step_context(body, &script.steps[index].request), marker)
        }
        RequestMatch::AgentReport { marker, step } => {
            *step == index && agent_report_contains(body, marker)
        }
        RequestMatch::AgentReportIdentity {
            child_id,
            turn_id,
            step,
        } => *step == index && agent_report_identity(body, child_id, turn_id),
        RequestMatch::ToolOutput {
            call_id,
            marker,
            step,
        } => {
            *step == index
                && tool_output_contains(
                    &step_context(body, &script.steps[index].request),
                    call_id,
                    marker,
                )
        }
        RequestMatch::ToolOutputs { outputs, step } => {
            *step == index
                && !outputs.is_empty()
                && (outputs
                    .iter()
                    .all(|(call_id, marker)| tool_output_contains(body, call_id, marker))
                    || program_batch_pending(body, outputs))
        }
        RequestMatch::ToolImages {
            images,
            outputs,
            step,
        } => {
            *step == index
                && tool_images_pending(body, images, outputs).is_some_and(|pending| {
                    pending.is_empty()
                        || has_program_completion(
                            body,
                            images
                                .iter()
                                .map(|image| image.call_id.as_str())
                                .chain(outputs.iter().map(|(id, _)| id.as_str())),
                        )
                })
        }
        RequestMatch::PromptIdentity {
            prefix,
            suffix,
            step,
        } => *step == index && prompt_identity_matches(prompt(body), prefix, suffix),
        RequestMatch::ToolCompletion {
            call_id,
            tool_id,
            marker,
            step,
        } => {
            *step == index
                && (tool_output_contains(body, call_id, marker)
                    || tool_delivery_contains(body, call_id, tool_id, marker))
        }
        RequestMatch::ToolScrollCompletion { call_ids, step } => {
            *step == index
                && tool_scroll_pending(body, call_ids).is_some_and(|pending| {
                    pending.is_empty()
                        || has_program_completion(body, call_ids.iter().map(String::as_str))
                })
        }
    }
}

fn prepare_step(script: &mut ScriptState, index: usize, body: &Value) -> Result<Reply, MatchError> {
    let pending = match script.steps[index].request.base() {
        RequestMatch::ToolOutput {
            call_id, marker, ..
        }
        | RequestMatch::ToolCompletion {
            call_id, marker, ..
        } => pending_programs(
            &step_context(body, &script.steps[index].request),
            &[(call_id.clone(), marker.clone())],
        ),
        RequestMatch::ToolOutputs { outputs, .. } => pending_programs(body, outputs),
        RequestMatch::ToolScrollCompletion { call_ids, .. } => tool_scroll_pending(body, call_ids),
        RequestMatch::ToolImages {
            images, outputs, ..
        } => tool_images_pending(body, images, outputs),
        _ => None,
    };
    if pending.is_some_and(|pending| !pending.is_empty()) {
        return Ok(empty_model_reply(
            script.steps[index].protocol,
            &format!("pending-{index}-{}", script.requests.len() + 1),
            "fixture-model",
        ));
    }
    let mut reply = script.steps[index].reply.clone();
    match tool_directory::prepare(&mut reply, body, &index.to_string()) {
        Ok(Some(discovery)) => {
            script.selecting_step = Some(index);
            return Ok(discovery);
        }
        Ok(None) => {}
        Err(error) => {
            eprintln!("fixture tool directory: {error:#}");
            return Err(MatchError::Unexpected);
        }
    }
    script.cursor = index + 1;
    script.selecting_step = None;
    Ok(reply)
}

pub(crate) fn step_context<'a>(body: &'a Value, request: &RequestMatch) -> Cow<'a, Value> {
    let RequestMatch::Replay { expected, .. } = request else {
        return Cow::Borrowed(body);
    };
    if expected.previous_response_id.is_none() || !request.replay_matches(body) {
        return Cow::Borrowed(body);
    }
    let Some(items) = body["input"].as_array() else {
        return Cow::Borrowed(body);
    };
    let mut context = body.clone();
    let preceding_calls = expected
        .history
        .iter()
        .filter(|item| is_responses_tool_call(item));
    context["input"] = Value::Array(preceding_calls.chain(items).cloned().collect());
    Cow::Owned(context)
}
