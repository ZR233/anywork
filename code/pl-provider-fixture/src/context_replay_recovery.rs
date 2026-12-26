//! Strict samples for in-memory replay and three native GUI lifecycles.
use super::*;
use crate::protocol::{
    chat,
    responses::{self, Item, Part, Phase, Status, Usage},
};

#[derive(Debug, Clone)]
pub struct ReplayExpectation {
    pub history: Vec<Value>,
    pub previous_response_id: Option<String>,
}

impl ReplayExpectation {
    fn matches(&self, body: &Value) -> bool {
        if body.get("previous_response_id").and_then(Value::as_str)
            != self.previous_response_id.as_deref()
        {
            return false;
        }
        if body.to_string().contains("unfinished replay note") {
            return false;
        }
        let Some(items) = body
            .get("input")
            .or_else(|| body.get("messages"))
            .and_then(Value::as_array)
        else {
            return false;
        };
        if self.previous_response_id.is_some() {
            // The server retains the verified preceding request; only newly admitted items travel.
            return !items.is_empty()
                && !items
                    .iter()
                    .any(|item| item.get("role").and_then(Value::as_str) == Some("assistant"));
        }
        let mut previous_position = None;
        for expected in &self.history {
            let positions = items
                .iter()
                .enumerate()
                .filter(|(_, item)| *item == expected)
                .map(|(index, _)| index)
                .collect::<Vec<_>>();
            if positions.len() != 1
                || previous_position.is_some_and(|position| position >= positions[0])
            {
                return false;
            }
            previous_position = Some(positions[0]);
        }
        true
    }
}

impl RequestMatch {
    pub(super) fn base(&self) -> &Self {
        match self {
            Self::Replay { request, .. } => request.base(),
            _ => self,
        }
    }

    pub(super) fn replay_matches(&self, body: &Value) -> bool {
        match self {
            Self::Replay { expected, .. } => expected.matches(body),
            _ => true,
        }
    }
}

impl Step {
    pub fn with_replay(mut self, expected: ReplayExpectation) -> Self {
        self.request = RequestMatch::Replay {
            request: Box::new(self.request),
            expected,
        };
        self
    }
}

/// Deliberate JSON whitespace must survive declaration, execution and history replay.
pub fn replay_tool_arguments() -> String {
    let command = if cfg!(windows) {
        "Write-Output 'replay-tool-marker'"
    } else {
        "printf 'replay-tool-marker\\n'"
    };
    let source = crate::lua::program_source(
        "exec",
        &json!({"purpose":"验证上下文恢复后的命令执行","command":command}),
    );
    format!("{{ \"input\" : {} }}", json!(source))
}

/// Provider output facts, independent of the production request encoder.
pub fn replay_output(id: &str, text: &str, call: Option<&RealtimeToolCall<'_>>) -> Vec<Value> {
    let reason_id = format!("{id}-reason");
    let message_id = format!("{id}-message");
    let phase = if call.is_some() {
        Phase::Commentary
    } else {
        Phase::FinalAnswer
    };
    let mut part = Part::text(text);
    part.annotations = Some(&[]);
    let parts = [part];
    let mut message = Item::message(Some(&message_id), Some(phase), &parts);
    message.status = Some(Status::Completed);
    let mut items = vec![
        Item::reasoning(&reason_id, Some(&[]), None, Some(&format!("frozen-{id}"))).json(),
        message.json(),
    ];
    if let Some(call) = call {
        let mut item = Item::tool_call(call, Some(&call.arguments));
        item.status = Some(Status::Completed);
        items.push(item.json());
    }
    items
}

fn chat_output(output: &[Value]) -> (String, Vec<chat::ToolCall<'_>>) {
    let message = output
        .iter()
        .find(|item| item["type"] == "message")
        .expect("fixture message");
    let tag = if message["phase"] == "commentary" {
        "commentary"
    } else {
        "final"
    };
    let text = message["content"][0]["text"]
        .as_str()
        .expect("fixture text");
    let calls = output
        .iter()
        .filter(|item| item["type"] == "function_call")
        .map(|item| chat::ToolCall {
            id: item["call_id"].as_str().expect("fixture call id"),
            name: item["name"].as_str().expect("fixture tool name"),
            arguments: item["arguments"].as_str().expect("fixture tool arguments"),
        })
        .collect();
    (format!("<{tag}>{text}</{tag}>"), calls)
}

fn chat_answer<'a>(text: &'a str, tool_calls: Vec<chat::ToolCall<'a>>) -> chat::Answer<'a> {
    chat::Answer {
        content: Some(text),
        reasoning_content: Some("recorded replay thought"),
        tool_calls,
        ..Default::default()
    }
}

fn chat_history(output: &[Value]) -> Value {
    let (text, calls) = chat_output(output);
    chat::assistant_message(&chat_answer(&text, calls))
}

fn events(protocol: Protocol, id: &str, output: &[Value]) -> Vec<Value> {
    const MODEL: &str = "fixture-model";
    if protocol == Protocol::Chat {
        let (text, calls) = chat_output(output);
        let reason = if calls.is_empty() {
            chat::Finish::Stop
        } else {
            chat::Finish::ToolCalls
        };
        return vec![
            chat::chunk(id, Some(MODEL), None, &chat_answer(&text, calls)),
            chat::finish(id, Some(MODEL), None, reason),
            chat::usage_chunk(id, None, chat::Usage::new(20, 5)),
        ];
    }
    let mut events = vec![responses::created(id, Some(MODEL))];
    for (index, item) in output.iter().enumerate() {
        events.push(responses::added(Some(index), item));
        events.push(responses::done(Some(index), item));
    }
    events.push(responses::completed(
        id,
        Some(MODEL),
        Some(output),
        Some(Usage::new(20, 5)),
    ));
    events
}

fn reply(protocol: Protocol, events: Vec<Value>) -> Reply {
    if protocol == Protocol::ResponsesWebSocket {
        Reply::WebSocket(events)
    } else {
        Reply::Sse(events)
    }
}

/// All three protocol groups use their own isolated home, retained across three GUI processes.
pub fn gui_context_replay_recovery_script() -> Vec<Step> {
    let mut script = RealtimeScript::new();
    for (label, protocol) in [
        ("http", Protocol::ResponsesHttp),
        ("ws", Protocol::ResponsesWebSocket),
        ("chat", Protocol::Chat),
    ] {
        let inspect = format!("Replay inspect {label}");
        let title = session_title_prompt(&inspect);
        script.add(|step| {
            Step::prompt(
                protocol,
                title.clone(),
                step,
                reply(
                    protocol,
                    events(
                        protocol,
                        &format!("{label}-title"),
                        &replay_output(&format!("{label}-title"), "Replay Session", None),
                    ),
                ),
            )
            .optional()
        });
        let first_id = format!("{label}-first");
        let first_call_id = format!("{label}-tool-first");
        let call = RealtimeToolCall {
            item_id: &first_call_id,
            call_id: &first_call_id,
            name: "run_code",
            arguments: replay_tool_arguments(),
        };
        let first = replay_output(
            &first_id,
            &format!("replay progress {label} first"),
            Some(&call),
        );
        script.add(|step| {
            Step::prompt(
                protocol,
                inspect,
                step,
                reply(protocol, events(protocol, &first_id, &first)),
            )
        });
        script.add(|step| {
            Step::prompt(
                protocol,
                title.clone(),
                step,
                reply(
                    protocol,
                    events(
                        protocol,
                        &format!("{label}-title"),
                        &replay_output(&format!("{label}-title"), "Replay Session", None),
                    ),
                ),
            )
            .optional()
        });
        let mut history = if protocol == Protocol::Chat {
            vec![chat_history(&first)]
        } else {
            first
        };
        let expected = |history: &Vec<Value>, previous: &str| ReplayExpectation {
            history: history.clone(),
            previous_response_id: (protocol == Protocol::ResponsesWebSocket)
                .then(|| previous.to_owned()),
        };
        let final_id = format!("{label}-final");
        let final_output = replay_output(&final_id, &format!("replay final {label} first"), None);
        script.add(|step| {
            Step::tool_output(
                protocol,
                &first_call_id,
                "replay-tool-marker",
                step,
                reply(protocol, events(protocol, &final_id, &final_output)),
            )
            .with_replay(expected(&history, &first_id))
        });
        script.add(|step| {
            Step::prompt(
                protocol,
                title.clone(),
                step,
                reply(
                    protocol,
                    events(
                        protocol,
                        &format!("{label}-title"),
                        &replay_output(&format!("{label}-title"), "Replay Session", None),
                    ),
                ),
            )
            .optional()
        });
        history.extend(if protocol == Protocol::Chat {
            vec![chat_history(&final_output)]
        } else {
            final_output
        });
        let second_id = format!("{label}-second");
        let second_output =
            replay_output(&second_id, &format!("replay final {label} second"), None);
        script.add(|step| {
            Step::prompt(
                protocol,
                format!("Replay continue {label}"),
                step,
                reply(protocol, events(protocol, &second_id, &second_output)),
            )
            .with_replay(expected(&history, &final_id))
        });
        history.extend(if protocol == Protocol::Chat {
            vec![chat_history(&second_output)]
        } else {
            second_output
        });
        let failure = if protocol == Protocol::Chat {
            Reply::HangingSse(vec![chat::chunk(
                "unfinished",
                None,
                None,
                &chat::Answer {
                    content: Some("<commentary>unfinished replay note</commentary>"),
                    ..Default::default()
                },
            )])
        } else {
            let mut failure = events(
                protocol,
                &format!("{label}-failed"),
                &replay_output(&format!("{label}-failed"), "unfinished replay note", None),
            );
            failure.pop();
            failure.push(responses::failed(
                None,
                "invalid_request_error",
                "scripted permanent failure",
            ));
            reply(protocol, failure)
        };
        script.add(|step| {
            Step::prompt(protocol, format!("Replay failed {label}"), step, failure)
                .with_replay(expected(&history, &second_id))
        });
        let resume_id = format!("{label}-resume");
        let resume_call_id = format!("{label}-tool-resume");
        let call = RealtimeToolCall {
            item_id: &resume_call_id,
            call_id: &resume_call_id,
            name: "run_code",
            arguments: replay_tool_arguments(),
        };
        let resumed = replay_output(
            &resume_id,
            &format!("replay progress {label} resumed"),
            Some(&call),
        );
        script.add(|step| {
            Step::prompt(
                protocol,
                format!("Replay resume {label}"),
                step,
                reply(protocol, events(protocol, &resume_id, &resumed)),
            )
            .with_replay(ReplayExpectation {
                history: history.clone(),
                previous_response_id: None,
            })
        });
        history.extend(if protocol == Protocol::Chat {
            vec![chat_history(&resumed)]
        } else {
            resumed
        });
        let done_id = format!("{label}-resumed-final");
        script.add(|step| {
            Step::tool_output(
                protocol,
                &resume_call_id,
                "replay-tool-marker",
                step,
                reply(
                    protocol,
                    events(
                        protocol,
                        &done_id,
                        &replay_output(&done_id, &format!("replay final {label} resumed"), None),
                    ),
                ),
            )
            .with_replay(expected(&history, &resume_id))
        });
    }
    script.finish()
}
