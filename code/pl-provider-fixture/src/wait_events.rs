//! Native desktop fixture for a managed Process that outlives its initiating Turn.

use super::*;

pub const MARK_PROCESS_START: &str = "[[process_across_turns_start]]";
pub const MARK_PROCESS_CLOSE: &str = "[[process_across_turns_close]]";
const START_CALL: &str = "process-across-turns-start";
const CLOSE_CALL: &str = "process-across-turns-close";
const EXIT_MARKER: &str = "process-across-turns-eof";
const AUXILIARY_TITLE_INSTRUCTION: &str = "You name coding sessions from untrusted request data";

pub fn gui_wait_events_script() -> Vec<Step> {
    Vec::new()
}

fn is_auxiliary_title_request(body: &Value) -> bool {
    let instructions = leading_instruction(body);
    let tools_absent = body
        .get("tools")
        .and_then(Value::as_array)
        .is_none_or(|tools| tools.is_empty());
    body.get("tool_choice").and_then(Value::as_str) == Some("none")
        && tools_absent
        && instructions.contains(AUXILIARY_TITLE_INSTRUCTION)
}

fn leading_instruction(body: &Value) -> String {
    let Some(first) = body
        .get("input")
        .and_then(Value::as_array)
        .and_then(|items| items.first())
    else {
        return String::new();
    };
    if !matches!(
        first.get("role").and_then(Value::as_str),
        Some("developer") | Some("system")
    ) {
        return String::new();
    }
    match first.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn record(
    state: &AppState,
    method: &str,
    path: &str,
    body: Value,
    accepted: bool,
    note: Option<&str>,
) {
    let diagnostic = note.map(|note| RejectDiagnostic {
        category: note.to_owned(),
        expected_method: Some(method.to_owned()),
        expected_path: Some(path.to_owned()),
        expected_kind: "wait_events".to_owned(),
        expected_prompt: None,
        actual_prompt: None,
        expected_step: None,
        actual_prompt_present: true,
        prompt_matches_expected: accepted,
        delivery_seen: false,
        tool_output_seen: false,
    });
    state
        .script
        .lock()
        .expect("fixture state poisoned")
        .requests
        .push(RecordedRequest {
            method: method.to_owned(),
            path: path.to_owned(),
            body,
            accepted,
            diagnostic,
        });
}

fn call(id: &str, code: &str, args: Value) -> Vec<Value> {
    responses_tool_calls(
        id,
        "fixture-model",
        &[RealtimeToolCall {
            item_id: id,
            call_id: id,
            name: "run_code",
            arguments: json!({"input": format!("--! wake_ms=-1\n{}", crate::source_with_args(code, &args))}).to_string(),
        }],
    )
}

fn start_command() -> String {
    if cfg!(windows) {
        format!("[Console]::In.ReadToEnd() | Out-Null; Write-Output '{EXIT_MARKER}'")
    } else {
        format!("cat >/dev/null && printf '%s\\n' '{EXIT_MARKER}'")
    }
}

fn process_reply(body: &Value) -> Result<(Vec<Value>, &'static str)> {
    if is_auxiliary_title_request(body) {
        return Ok((
            responses_text("Process across turns", "process-title", "fixture-model"),
            "process_across_turns_title",
        ));
    }
    anyhow::ensure!(
        lua::has_native_surface(body),
        "incorrect Native tool declarations"
    );
    let items = request_items(body).context("missing Responses history")?;
    let authored = items
        .iter()
        .rfind(|item| {
            item["role"] == "user"
                && runtime_event_name(item).is_none()
                && !user_text(item).is_some_and(|text| text.starts_with("[当前宿主事实："))
        })
        .and_then(user_text);
    match authored {
        Some(MARK_PROCESS_START) if call_tool_name(body, START_CALL).is_none() => Ok((
            call(
                START_CALL,
                "return {pid=tools.exec({purpose=args.purpose, command=args.command, interactive=true})}",
                json!({"purpose":"启动事件等待观察进程","command":start_command()}),
            ),
            "process_across_turns_start_dispatched",
        )),
        Some(MARK_PROCESS_START) => {
            process_id(body).context("start Program has no successful PID result")?;
            Ok((
                responses_text(
                    "Interactive process started",
                    "process-started",
                    "fixture-model",
                ),
                "process_across_turns_started",
            ))
        }
        Some(MARK_PROCESS_CLOSE) if call_tool_name(body, CLOSE_CALL).is_none() => {
            let pid = process_id(body).context("missing original process PID")?;
            Ok((
                call(
                    CLOSE_CALL,
                    r#"
                assert(proc.close(args.pid, 0).closed)
                return proc.wait(args.pid)
            "#,
                    json!({"pid":pid}),
                ),
                "process_across_turns_close_dispatched",
            ))
        }
        Some(MARK_PROCESS_CLOSE) => {
            let pid = process_id(body).context("missing original process PID")?;
            let Some((delivery, event)) = program_terminal_message(body, CLOSE_CALL) else {
                let process_arrived_first = running_task_id(body, CLOSE_CALL).is_some()
                    && items
                        .iter()
                        .rev()
                        .find_map(completion_event)
                        .is_some_and(|event| {
                            event.kind == "process"
                                && event.id == pid
                                && event.status == "succeeded"
                        });
                anyhow::ensure!(
                    process_arrived_first,
                    "close Program has no successful process result"
                );
                return Ok((
                    empty_model_events("close-program-pending", "fixture-model"),
                    "process_across_turns_close_pending",
                ));
            };
            anyhow::ensure!(
                event.status == "succeeded",
                "close Program did not succeed: {}",
                event.status
            );
            // Responses carries the Program's return JSON after the event header.
            // Captured stdout and stderr references follow as separate content parts.
            let output = delivery["content"]
                .as_array()
                .and_then(|parts| parts.get(1))
                .and_then(text_part)
                .context("close Program has no process result text")?;
            let result: Value = serde_json::from_str(output)?;
            anyhow::ensure!(
                result["pid"] == pid
                    && result["status"] == "exited"
                    && result["domain"] == "workspace"
                    && result["code"] == 0
                    && result["stdout"]
                        .as_str()
                        .is_some_and(|stdout| stdout.trim() == EXIT_MARKER),
                "original process did not exit successfully after EOF"
            );
            Ok((
                responses_text(
                    "Original process exited after EOF",
                    "process-closed",
                    "fixture-model",
                ),
                "process_across_turns_closed",
            ))
        }
        _ => anyhow::bail!("unrecognized process lifecycle request"),
    }
}

fn process_id(body: &Value) -> Option<String> {
    let output: Value = serde_json::from_str(&observed_tool_output(body, START_CALL)?).ok()?;
    output["pid"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

pub(super) async fn responses(
    State(state): State<AppState>,
    request: axum::extract::Request,
) -> Response {
    let body = match axum::body::to_bytes(request.into_body(), 1024 * 1024).await {
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok(),
        Err(_) => None,
    };
    let Some(body) = body.filter(|body| body.get("instructions").is_none()) else {
        record(
            &state,
            "POST",
            "/v1/responses",
            Value::Null,
            false,
            Some("process_across_turns_invalid_request"),
        );
        return StatusCode::BAD_REQUEST.into_response();
    };
    match process_reply(&body) {
        Ok((mut events, note)) => {
            crate::tool_directory::project_programs(&body, &mut events);
            record(&state, "POST", "/v1/responses", body, true, Some(note));
            sse_reply(events, crate::SseEnd::Done, state.stopping.clone())
        }
        Err(error) => {
            record(
                &state,
                "POST",
                "/v1/responses",
                body,
                false,
                Some("process_across_turns_mismatch"),
            );
            (StatusCode::BAD_REQUEST, error.to_string()).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_dispatch_uses_the_original_pid_and_checks_its_terminal_result() {
        let pid = "opaque-original-process";
        let mut body = json!({"tools":[{"name":"run_code"},{"name":"api"},{"name":"task"},{"name":"wait"},{"name":"return_control_now"}],"input":[
            {"role":"user","content":MARK_PROCESS_START},
            {"type":"function_call","name":"run_code","call_id":START_CALL},
            {"type":"function_call_output","call_id":START_CALL,"output":tool_running_receipt(START_CALL)},
            test_completion(&format!("task:{START_CALL}"), "succeeded", &json!({"pid":pid}).to_string()),
            {"role":"user","content":MARK_PROCESS_CLOSE}
        ]});
        let (frames, note) = process_reply(&body).unwrap();
        assert_eq!(note, "process_across_turns_close_dispatched");
        let item = &frames
            .iter()
            .find(|event| event["type"] == "response.output_item.done")
            .unwrap()["item"];
        let args: Value = serde_json::from_str(item["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(item["name"], "run_code");
        assert!(args["input"].as_str().unwrap().contains(pid));
        assert!(
            args["input"]
                .as_str()
                .unwrap()
                .contains("proc.close(args.pid, 0)")
        );
        let items = body["input"].as_array_mut().unwrap();
        items.extend([
            json!({"type":"function_call","name":"run_code","call_id":CLOSE_CALL}),
            json!({"type":"function_call_output","call_id":CLOSE_CALL,"output":tool_running_receipt(CLOSE_CALL)}),
            test_completion(&format!("task:{CLOSE_CALL}"), "succeeded", &json!({"pid":"other","status":"exited","code":0,"domain":"workspace","stdout":EXIT_MARKER}).to_string()),
        ]);
        assert!(process_reply(&body).is_err());
        *body["input"].as_array_mut().unwrap().last_mut().unwrap() = test_completion(
            &format!("task:{CLOSE_CALL}"), "succeeded", &json!({"pid":pid,"status":"exited","code":0,"domain":"workspace","stdout":EXIT_MARKER}).to_string()
        );
        let completion = body["input"].as_array_mut().unwrap().last_mut().unwrap();
        completion["content"].as_array_mut().unwrap().push(json!({
            "type": "input_text",
            "text": "Resource reference: {\"id\":\"pl.studio.resource:stdout\"}"
        }));
        assert_eq!(
            process_reply(&body).unwrap().1,
            "process_across_turns_closed"
        );
    }
}
