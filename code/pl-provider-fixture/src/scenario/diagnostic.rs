use crate::{
    FieldMismatch, RejectDiagnostic, RequestMatch, ScriptState, Step, agent_report_contains,
    agent_report_identity, observed_tool_output, plan_decision_matches, prompt,
    prompt_identity_matches, prompt_images_match, question_history, step_context,
    tool_delivery_contains, tool_images_match, tool_output_contains, tool_scroll_pending,
    user_messages_contain,
};
use serde_json::Value;
use std::borrow::Cow;

pub(crate) fn reject_diagnostic(
    script: &ScriptState,
    method: &str,
    path: &str,
    body: &Value,
) -> RejectDiagnostic {
    let expected = script.steps.get(script.cursor);
    let context = expected.map_or(Cow::Borrowed(body), |step| {
        step_context(body, &step.request)
    });
    let expected_method = expected.map(|step| step.method().to_owned());
    let expected_path = expected.map(|step| step.protocol.path());
    let actual = prompt(body);
    let (expected_kind, expected_prompt) = describe(expected);
    let actual_prompt_present = actual.is_some();
    let prompt_matches_expected = matches_expected(expected, body, &context, actual);
    let delivery_seen = match expected.map(|step| step.request.base()) {
        Some(RequestMatch::Delivery { marker, .. }) => user_messages_contain(body, marker),
        Some(RequestMatch::ToolCompletion {
            call_id,
            tool_id,
            marker,
            ..
        }) => tool_delivery_contains(body, call_id, tool_id, marker),
        _ => false,
    };
    let tool_output_seen = match expected.map(|step| step.request.base()) {
        Some(RequestMatch::ToolOutput {
            call_id, marker, ..
        }) => tool_output_contains(&context, call_id, marker),
        Some(RequestMatch::ToolImages {
            images, outputs, ..
        }) => tool_images_match(body, images, outputs),
        Some(RequestMatch::ToolCompletion {
            call_id, marker, ..
        }) => tool_output_contains(&context, call_id, marker),
        _ => false,
    };
    let field = match expected.map(|step| step.request.base()) {
        Some(RequestMatch::Exact(value)) => FieldMismatch::first(value, body),
        _ => None,
    };
    let category = if expected.is_none() {
        "no_remaining_step"
    } else if expected_method.as_deref() != Some(method) || expected_path.as_deref() != Some(path) {
        "route_mismatch"
    } else if field.is_some() {
        "field_mismatch"
    } else if matches!(expected_kind, "tool_output" | "tool_completion")
        && !tool_output_seen
        && !delivery_seen
    {
        "tool_output_missing"
    } else if !actual_prompt_present {
        "unresolvable_prompt"
    } else if !prompt_matches_expected {
        "prompt_mismatch"
    } else {
        "identity_mismatch"
    };
    RejectDiagnostic {
        field,
        category: category.to_owned(),
        expected_method,
        expected_path,
        expected_kind: expected_kind.to_owned(),
        expected_prompt,
        expected_step: expected.map(|_| script.cursor),
        actual_prompt_present,
        prompt_matches_expected,
        delivery_seen,
        tool_output_seen,
    }
}

/// Flattens scenario-owned text so one diagnostic fact stays one log line.
pub(crate) fn single_line(text: &str) -> String {
    text.replace('\n', "\\n").replace('\r', "")
}

fn describe(expected: Option<&Step>) -> (&'static str, Option<String>) {
    match expected.map(|step| step.request.base()) {
        Some(RequestMatch::Prompt { text, .. }) => ("prompt", Some(text.clone())),
        Some(RequestMatch::PromptIdentity { prefix, suffix, .. }) => (
            "prompt_identity",
            Some(format!("{prefix}<runtime identity>{suffix}")),
        ),
        Some(RequestMatch::PromptImages { text, .. }) => ("prompt_images", text.clone()),
        Some(RequestMatch::EmptyContinuation {
            previous_response_id,
            ..
        }) => ("empty_continuation", Some(previous_response_id.clone())),
        Some(RequestMatch::InteractionAnswers { text, .. }) => {
            ("interaction_answers", Some(text.clone()))
        }
        Some(RequestMatch::PlanDecision { call_id, .. }) => {
            ("plan_decision", Some(call_id.clone()))
        }
        Some(RequestMatch::Compaction { marker, .. }) => ("compaction", Some(marker.clone())),
        Some(RequestMatch::Delivery { marker, .. }) => ("delivery", Some(marker.clone())),
        Some(RequestMatch::AgentReport { marker, .. }) => ("agent_report", Some(marker.clone())),
        Some(RequestMatch::AgentReportIdentity {
            child_id, turn_id, ..
        }) => (
            "agent_report_identity",
            Some(format!("{child_id}:{turn_id}")),
        ),
        Some(RequestMatch::ToolOutput {
            call_id, marker, ..
        }) => ("tool_output", Some(format!("{call_id}:{marker}"))),
        Some(RequestMatch::ToolOutputs { outputs, .. }) => (
            "tool_outputs",
            Some(
                outputs
                    .iter()
                    .map(|(id, marker)| format!("{id}:{marker}"))
                    .collect::<Vec<_>>()
                    .join(","),
            ),
        ),
        Some(RequestMatch::ToolImages { images, .. }) => (
            "tool_images",
            Some(
                images
                    .iter()
                    .map(|image| image.call_id.as_str())
                    .collect::<Vec<_>>()
                    .join(","),
            ),
        ),
        Some(RequestMatch::ToolCompletion {
            call_id, marker, ..
        }) => ("tool_completion", Some(format!("{call_id}:{marker}"))),
        Some(RequestMatch::ToolScrollCompletion { call_ids, .. }) => {
            ("tool_scroll_completion", Some(call_ids.join(",")))
        }
        Some(RequestMatch::Exact(_) | RequestMatch::Replay { .. }) => ("exact", None),
        None => ("none", None),
    }
}

fn matches_expected(
    expected: Option<&Step>,
    body: &Value,
    context: &Value,
    actual: Option<&str>,
) -> bool {
    match expected.map(|step| step.request.base()) {
        Some(RequestMatch::Prompt { text, .. }) => actual == Some(text.as_str()),
        Some(RequestMatch::PromptIdentity { prefix, suffix, .. }) => {
            prompt_identity_matches(actual, prefix, suffix)
        }
        Some(RequestMatch::PromptImages { text, images, .. }) => {
            prompt_images_match(body, text.as_deref(), images)
        }
        Some(RequestMatch::InteractionAnswers { call_id, text, .. }) => {
            question_history::matches_answers(observed_tool_output(body, call_id).as_deref(), text)
        }
        Some(RequestMatch::PlanDecision {
            call_id, revise, ..
        }) => plan_decision_matches(body, call_id, *revise),
        Some(RequestMatch::Compaction { marker, .. }) => body["input"].to_string().contains(marker),
        Some(RequestMatch::Delivery { marker, .. }) => {
            actual.is_some_and(|value| value.contains(marker.as_str()))
        }
        Some(RequestMatch::AgentReport { marker, .. }) => agent_report_contains(body, marker),
        Some(RequestMatch::AgentReportIdentity {
            child_id, turn_id, ..
        }) => agent_report_identity(body, child_id, turn_id),
        Some(RequestMatch::ToolOutput {
            call_id, marker, ..
        }) => tool_output_contains(context, call_id, marker),
        Some(RequestMatch::ToolOutputs { outputs, .. }) => outputs
            .iter()
            .all(|(id, marker)| tool_output_contains(body, id, marker)),
        Some(RequestMatch::ToolImages {
            images, outputs, ..
        }) => tool_images_match(body, images, outputs),
        Some(RequestMatch::ToolCompletion {
            call_id,
            tool_id,
            marker,
            ..
        }) => {
            tool_output_contains(body, call_id, marker)
                || tool_delivery_contains(body, call_id, tool_id, marker)
        }
        Some(RequestMatch::ToolScrollCompletion { call_ids, .. }) => {
            tool_scroll_pending(body, call_ids).is_some()
        }
        Some(
            RequestMatch::Exact(_)
            | RequestMatch::Replay { .. }
            | RequestMatch::EmptyContinuation { .. },
        )
        | None => false,
    }
}
