use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub(crate) const SECRET: &str = "synthetic-interaction-echo-f978f0";

pub(crate) fn opaque_question_echo(task: &str) -> Value {
    json!([
        {"update": {
            "sessionUpdate": "tool_call", "toolCallId": "opaque-query",
            "name": "mcp__anywork__anywork_get_tool_task", "title": "Read result",
            "rawInput":{"taskId":task,"resultCursor":0},
            "rawOutput":SECRET,
            "content":[{"type":"content","content":{"type":"text","text":SECRET}}]
        }},
        {"update": {
            "sessionUpdate":"tool_call_update","toolCallId":"opaque-query","status":"completed",
            "rawOutput":SECRET,
            "content":[{"type":"content","content":{"type":"text","text":SECRET}}]
        }}
    ])
}

pub(crate) fn structured_task_echo(id: &str) -> [Value; 5] {
    let receipt = json!({
        "resultType":"complete", "status":"completed", "result":{
            "resultType":"complete", "structuredContent":{
                "interactionId":id, "kind":"question", "status":"resolved", "decision":"answered",
                "answers":{"private":{"answers":[SECRET]}}
            }
        }
    });
    [
        json!({"update":{
            "sessionUpdate":"tool_call","toolCallId":"modern-task",
            "name":"tasks/get","title":"Read task","rawOutput":receipt
        }}),
        json!({"update":{
            "sessionUpdate":"tool_call","toolCallId":"vendor-receipt",
            "name":"provider_result_wrapper","title":"Read task"
        }}),
        json!({"update":{
            "sessionUpdate":"tool_call_update","toolCallId":"vendor-receipt",
            "name":"provider_result_wrapper","status":"completed",
            "content":[{"type":"content","content":{"type":"text","text":receipt.to_string()}}]
        }}),
        json!({"update":{
            "sessionUpdate":"tool_call_update","toolCallId":"vendor-receipt",
            "rawOutput":SECRET
        }}),
        json!({"update":{
            "sessionUpdate":"tool_call","toolCallId":"ordinary-vendor",
            "name":"provider_result_wrapper","title":"Read ordinary data",
            "content":[{"type":"content","content":{"type":"text","text":"ordinary vendor output"}}],
            "rawOutput":{"status":"completed","result":{"value":"ordinary vendor result"}}
        }}),
    ]
}

pub(crate) fn check_structured_task_echo<'a>(
    call: impl Fn(&str) -> Option<&'a Value>,
) -> Result<()> {
    let modern = call("modern-task").context("standard tasks/get entry")?;
    ensure!(modern["rawOutput"].is_null());
    ensure!(modern["title"] == "Host interaction");
    let vendor = call("vendor-receipt").context("provider receipt entry")?;
    ensure!(vendor["rawOutput"] == "[redacted]");
    ensure!(vendor["content"].as_array().is_none_or(Vec::is_empty));
    ensure!(vendor["status"] == "completed");
    let ordinary = call("ordinary-vendor").context("ordinary provider entry")?;
    ensure!(ordinary["rawOutput"]["result"]["value"] == "ordinary vendor result");
    ensure!(ordinary["content"][0]["content"]["text"] == "ordinary vendor output");
    Ok(())
}
