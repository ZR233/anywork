//! Scripted models select missing tools on a separate response, then consume
//! the real next-step declarations/selection receipt without advancing the script.
use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::{RealtimeToolCall, Reply, lua, responses_tool_calls};

/// Prepare only the model's outgoing calls. No catalog entry is synthesized.
/// Protocol-only fixtures without a discovery declaration retain their wire data.
pub(crate) fn prepare(reply: &mut Reply, body: &Value, scope: &str) -> Result<Option<Reply>> {
    if !lua::declarations(body).any(|tool| tool["name"] == "discover_tools") {
        return Ok(None);
    }
    let mut calls = BTreeMap::new();
    for frame in frames(reply) {
        if frame["type"] == "response.output_item.done" {
            let item = &frame["item"];
            if item["type"] == "function_call" {
                let id = item["id"].as_str().context("fixture tool item id")?;
                let name = item["name"].as_str().context("fixture tool name")?;
                let input = item["arguments"]
                    .as_str()
                    .context("fixture tool arguments")?;
                calls.insert(
                    id.to_owned(),
                    (name.to_owned(), serde_json::from_str::<Value>(input)?),
                );
            }
        }
    }
    let names = calls
        .values()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    if let Some(selection) = select_missing(body, &names, scope)? {
        return Ok(Some(match reply {
            Reply::WebSocket(_) | Reply::WebSocketScript(_) => match selection {
                Reply::Sse(events) => Reply::WebSocket(events),
                _ => unreachable!("selection uses SSE"),
            },
            _ => selection,
        }));
    }
    let mapped = calls
        .into_iter()
        .map(|(id, (name, input))| {
            let (name, input) = lua::invocation(body, &name, &input);
            let custom = lua::declarations(body)
                .any(|tool| tool["name"] == name && tool["type"] == "custom");
            (id, (name, input, custom))
        })
        .collect::<BTreeMap<_, _>>();
    for frame in frames(reply) {
        rewrite(frame, &mapped);
    }
    Ok(None)
}

pub(crate) fn select_missing(body: &Value, names: &[&str], scope: &str) -> Result<Option<Reply>> {
    let available = lua::catalogue(body);
    let mut missing = names
        .iter()
        .filter(|name| !available.iter().any(|id| id == **name))
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    missing.sort();
    missing.dedup();
    if !missing.is_empty() {
        let id = format!("fixture-select-{scope}-{}", missing.join("-"));
        ensure!(
            crate::observed_tool_output(body, &id).is_none(),
            "exact selection did not make requested tools callable: {missing:?}"
        );
        let arguments = json!({"ids":missing}).to_string();
        let events = responses_tool_calls(
            &id,
            "fixture-model",
            &[RealtimeToolCall {
                item_id: &id,
                call_id: &id,
                name: "discover_tools",
                arguments,
            }],
        );
        return Ok(Some(Reply::Sse(events)));
    }
    Ok(None)
}

fn frames(reply: &mut Reply) -> Vec<&mut Value> {
    match reply {
        Reply::Sse(events)
        | Reply::WebSocket(events)
        | Reply::PacedEvents { events, .. }
        | Reply::HangingSse(events) => events.iter_mut().collect(),
        Reply::GatedSse { before, after, .. } => before.iter_mut().chain(after).collect(),
        Reply::SegmentedSse { segments, .. } => segments.iter_mut().flatten().collect(),
        Reply::WebSocketScript(actions) => actions
            .iter_mut()
            .filter_map(|action| match action {
                crate::WebSocketAction::Event(frame) => Some(frame),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn rewrite(frame: &mut Value, calls: &BTreeMap<String, (String, String, bool)>) {
    if let Some(item) = frame.get_mut("item")
        && let Some((name, input, custom)) = item["id"].as_str().and_then(|id| calls.get(id))
    {
        item["name"] = name.clone().into();
        if *custom {
            item["type"] = "custom_tool_call".into();
        }
        if item.get("arguments").is_some() {
            item.as_object_mut().unwrap().remove("arguments");
            item[if *custom { "input" } else { "arguments" }] = input.clone().into();
        }
    }
    if let Some((_, input, custom)) = frame["item_id"].as_str().and_then(|id| calls.get(id)) {
        let delta = frame["type"] == "response.function_call_arguments.delta";
        let done = frame["type"] == "response.function_call_arguments.done";
        if delta || done {
            if *custom {
                frame["type"] = if delta {
                    "response.custom_tool_call_input.delta"
                } else {
                    "response.custom_tool_call_input.done"
                }
                .into();
            }
            frame[if delta {
                "delta"
            } else if *custom {
                "input"
            } else {
                "arguments"
            }] = input.clone().into();
            if done && *custom {
                frame.as_object_mut().unwrap().remove("arguments");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(name: &str, input: Value) -> Reply {
        Reply::Sse(responses_tool_calls(
            "r",
            "fixture-model",
            &[RealtimeToolCall {
                item_id: "item",
                call_id: "call",
                name,
                arguments: input.to_string(),
            }],
        ))
    }

    #[test]
    fn selection_is_exclusive_and_does_not_emit_business_calls_early() -> Result<()> {
        let body = json!({"tools":[{"name":"run_code"},{"name":"discover_tools"}]});
        let mut business = reply("lsp_query", json!({"operation":"hover"}));
        let mut selection = prepare(&mut business, &body, "0")?.context("selection response")?;
        let calls = frames(&mut selection)
            .into_iter()
            .filter(|frame| frame["type"] == "response.output_item.done")
            .map(|frame| frame["item"].clone())
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["name"], "discover_tools");
        assert_eq!(
            serde_json::from_str::<Value>(calls[0]["arguments"].as_str().unwrap())?,
            json!({"ids":["lsp_query"]})
        );
        Ok(())
    }

    #[test]
    fn next_request_uses_custom_patch_declaration_without_json_quoting() -> Result<()> {
        let patch = "*** Begin Patch\n*** Add File: a.sh\n+echo `pwd` $HOME $(date)\n*** End Patch";
        let body =
            json!({"tools":[{"name":"discover_tools"},{"type":"custom","name":"apply_patch"}]});
        let mut business = reply("apply_patch", json!(patch));
        assert!(prepare(&mut business, &body, "0")?.is_none());
        for frame in frames(&mut business) {
            if frame["type"] == "response.output_item.done" {
                assert_eq!(frame["item"]["type"], "custom_tool_call");
                assert_eq!(frame["item"]["input"], patch);
                assert!(frame["item"].get("arguments").is_none());
            }
            if frame["type"] == "response.custom_tool_call_input.delta" {
                assert_eq!(frame["delta"], patch);
            }
        }
        Ok(())
    }

    #[test]
    fn task_controls_use_the_original_receipt_instead_of_predicting_its_id() {
        let body = json!({"input":[{"type":"function_call_output","call_id":"start","output":json!({"status":"running","toolName":"exec_command","taskId":"task:attempt-7:original-command"}).to_string()}]});
        for name in ["write_stdin", "get_tool_task", "cancel_tool_task", "wait"] {
            let input = if name == "wait" {
                json!({"taskIds":["task:start"]})
            } else {
                json!({"taskId":"task:start"})
            };
            let mut control = reply(name, input);
            crate::bind_reply_task_receipts(&mut control, &body);
            let call = frames(&mut control)
                .into_iter()
                .find(|frame| frame["type"] == "response.output_item.done")
                .unwrap();
            let input: Value =
                serde_json::from_str(call["item"]["arguments"].as_str().unwrap()).unwrap();
            assert_eq!(
                if name == "wait" {
                    &input["taskIds"][0]
                } else {
                    &input["taskId"]
                },
                "task:attempt-7:original-command",
                "{name}"
            );
        }
    }

    #[test]
    fn native_background_completion_matches_both_the_tool_and_opaque_task() {
        let mut body = json!({"input":[
            {"type":"function_call","name":"exec_command","call_id":"start","arguments":"{}"},
            {"type":"function_call_output","call_id":"start","output":json!({"status":"running","toolName":"exec_command","taskId":"command-attempt-7"}).to_string()},
            {"role":"user","content":[{"type":"input_text","text":"Task command-attempt-7 for tool exec finished: Succeeded."},{"type":"input_text","text":"all done"}]},
            {"role":"user","content":[{"type":"input_text","text":"Task other-command for tool exec_command finished: Succeeded."},{"type":"input_text","text":"all done"}]}
        ]});
        let outputs = [("start".into(), "all done".into())];
        assert_eq!(
            crate::pending_programs(&body, &outputs),
            Some(vec!["command-attempt-7".into()])
        );
        assert_ne!(
            crate::observed_tool_output(&body, "start").as_deref(),
            Some("all done")
        );
        body["input"].as_array_mut().unwrap().push(json!({"role":"user","content":[{"type":"input_text","text":"Task command-attempt-7 for tool exec_command finished: Succeeded."},{"type":"input_text","text":"all done"}]}));
        assert_eq!(crate::pending_programs(&body, &outputs), Some(Vec::new()));
        assert_eq!(
            crate::observed_tool_output(&body, "start").as_deref(),
            Some("all done")
        );
    }

    #[tokio::test]
    async fn discovery_preserves_an_optional_script_step_and_its_business_history() -> Result<()> {
        use crate::{FixtureServer, Protocol, Step};
        let server = FixtureServer::start(vec![
            Step::prompt(
                Protocol::ResponsesHttp,
                "inspect",
                0,
                reply("lsp_query", json!({"operation":"hover"})),
            )
            .optional(),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "call",
                "fixture hover",
                1,
                Reply::Sse(crate::responses_text("done", "done", "fixture-model")),
            ),
        ])
        .await?;
        let result = async {
            let client = reqwest::Client::new();
            let mut body = json!({"stream":true,"tools":[{"type":"function","name":"discover_tools"},{"type":"function","name":"run_code"}],"input":[{"role":"user","content":"inspect"}]});
            let send = |body: Value| client.post(format!("{}/responses", server.base_url())).json(&body).send();
            let first = send(body.clone()).await?.error_for_status()?.text().await?;
            ensure!(first.contains("discover_tools") && !first.contains("tools["));
            let id = "fixture-select-0-lsp_query";
            body["input"].as_array_mut().unwrap().extend([
                json!({"type":"function_call","name":"discover_tools","call_id":id,"arguments":json!({"ids":["lsp_query"]}).to_string()}),
                json!({"type":"function_call_output","call_id":id,"output":json!({"tools":[{"id":"lsp_query","topLevel":false,"lua":{"call":"tools.lsp_query(args)"}}],"unavailableIds":[]}).to_string()}),
            ]);
            let second = send(body.clone()).await?.error_for_status()?.text().await?;
            ensure!(second.contains("lsp_query") && second.contains("hover") && second.contains("run_code"));
            body["input"].as_array_mut().unwrap().extend([
                json!({"type":"function_call","name":"run_code","call_id":"call","arguments":lua::arguments("lsp_query", &json!({"operation":"hover"})).to_string()}),
                json!({"type":"function_call_output","call_id":"call","output":"fixture hover"}),
            ]);
            let third = send(body).await?.error_for_status()?.text().await?;
            ensure!(third.contains("done"));
            ensure!(server.recorded().len() == 3);
            Ok(())
        }.await;
        let finished = server.finish().await;
        result?;
        finished.map(|_| ())
    }
}
