use crate::protocol::responses;
use crate::{
    Protocol, RealtimeScript, RealtimeToolCall, Reply, ReplyStage, Step, TOOL_EXEC_NAME,
    empty_model_events, responses_reasoning_text, responses_reasoning_tool_calls, responses_text,
    responses_text_chunks, responses_tool_calls, session_title_prompt,
};
use serde_json::{Value, json};

/// Realtime acceptance prompts. Each prompt drives one deterministic state of the
/// realtime journey; the tool follow-up steps reuse the same prompt text so the
/// strict script can tell the original request from the post-tool continuation.
pub const GUI_REALTIME_DELAYED_PROMPT: &str = "Realtime delayed first token";
pub const GUI_REALTIME_REASONING_PROMPT: &str = "Realtime reasoning then answer";
pub const GUI_REALTIME_LONG_COMMAND_PROMPT: &str = "Realtime long command";
pub const GUI_REALTIME_PARALLEL_PROMPT: &str = "Realtime parallel tools";
pub const GUI_REALTIME_HOST_CWD_PROMPT: &str = "Realtime host cwd command";
pub const GUI_REALTIME_ERROR_PROMPT: &str = "Realtime provider error";
pub const GUI_REALTIME_CANCEL_PROMPT: &str = "Realtime cancellable stream";
pub const GUI_REALTIME_RESUME_PROMPT: &str = "Realtime continue after cancel";
/// Milliseconds the delayed-first-token step holds before its first SSE frame.
pub const GUI_REALTIME_FIRST_DELAY_MILLIS: u64 = 1_500;
/// Milliseconds between paced SSE frames for the delayed text stream.
pub const GUI_REALTIME_STREAM_STEP_MILLIS: u64 = 300;
/// Milliseconds between paced SSE frames for the reasoning stream.
///
/// This is deliberate human-acceptance pacing, not a performance figure: the
/// live activity bar is only observable while reasoning streams, and the
/// acceptance driver expands the details, records wide/narrow layout geometry and
/// collapses it again inside that window.
pub const GUI_REALTIME_REASONING_STEP_MILLIS: u64 = 1_000;
/// Reasoning summary lines streamed before the answer.
///
/// The live "Thinking" activity is only observable while reasoning is streaming,
/// and the acceptance driver expands, holds and collapses its details inside that
/// window. The window must be long enough for the driver to expand, observe a
/// genuine revision change before the window resize, capture narrow/wide layout
/// geometry, collapse and cross-identity reset — all real interactions, not
/// sleeps. Twenty-four paced lines at 1s each keep that window open for 24s while
/// the driver still proceeds as soon as each real condition is met.
pub const GUI_REALTIME_REASONING_LINES: [&str; 24] = [
    "reasoning line 01",
    "reasoning line 02",
    "reasoning line 03",
    "reasoning line 04",
    "reasoning line 05",
    "reasoning line 06",
    "reasoning line 07",
    "reasoning line 08",
    "reasoning line 09",
    "reasoning line 10",
    "reasoning line 11",
    "reasoning line 12",
    "reasoning line 13",
    "reasoning line 14",
    "reasoning line 15",
    "reasoning line 16",
    "reasoning line 17",
    "reasoning line 18",
    "reasoning line 19",
    "reasoning line 20",
    "reasoning line 21",
    "reasoning line 22",
    "reasoning line 23",
    "reasoning line 24",
];
/// `echo`/`Write-Output` lines the long-command tool prints while it runs.
pub const GUI_REALTIME_LONG_OUTPUT_LINES: usize = 7;
/// Milliseconds between long-command output lines (each step is a real `sleep`).
///
/// The paced command gives the acceptance driver time to observe multiple
/// nonterminal stdout updates on the same Process identity.
pub const GUI_REALTIME_LONG_OUTPUT_STEP_MILLIS: u64 = 1_000;
/// Output lines the shorter of the two parallel commands prints while it runs.
pub const GUI_REALTIME_PARALLEL_A_OUTPUT_LINES: usize = 5;
/// Output lines the longer parallel command prints while it runs.
///
/// Distinct durations make A's completion arrive while B is still running.
pub const GUI_REALTIME_PARALLEL_B_OUTPUT_LINES: usize = 7;
/// Milliseconds between parallel-tool output lines.
pub const GUI_REALTIME_PARALLEL_OUTPUT_STEP_MILLIS: u64 = 800;
/// Prefix of the host-cwd command's first line: the working directory the real
/// host shell reports at execution time.
///
/// The value after the prefix is produced by the shell that runs the command,
/// never by the scripted model, so the acceptance compares the delivered output
/// with the requested `cwd` instead of trusting the request.
pub const GUI_REALTIME_HOST_CWD_ACTUAL_PREFIX: &str = "realtime-host-cwd-actual:";
/// Paced `echo`/`Write-Output` lines the host-cwd command prints after that line.
pub const GUI_REALTIME_HOST_CWD_OUTPUT_LINES: usize = 3;
/// Milliseconds between host-cwd output lines (each step is a real `sleep`).
pub const GUI_REALTIME_HOST_CWD_OUTPUT_STEP_MILLIS: u64 = 900;
/// How long the long-command tool keeps running, so the GUI can be observed mid-run.
pub const GUI_REALTIME_LONG_RUNTIME_MILLIS: u64 =
    GUI_REALTIME_LONG_OUTPUT_LINES as u64 * GUI_REALTIME_LONG_OUTPUT_STEP_MILLIS;
/// How long the longer parallel tool keeps running, so concurrency stays observable.
pub const GUI_REALTIME_PARALLEL_RUNTIME_MILLIS: u64 =
    GUI_REALTIME_PARALLEL_B_OUTPUT_LINES as u64 * GUI_REALTIME_PARALLEL_OUTPUT_STEP_MILLIS;

pub const GUI_REALTIME_LONG_DONE_TEXT: &str = "realtime long command complete";
pub const GUI_REALTIME_PARALLEL_DONE_TEXT: &str = "realtime parallel tools complete";
pub const GUI_REALTIME_HOST_CWD_DONE_TEXT: &str = "realtime host cwd complete";
/// Output prefix of the paced host-cwd lines; the answer keeps its own wording.
pub const GUI_REALTIME_HOST_CWD_OUTPUT_PREFIX: &str = "realtime-host-cwd-line";

/// Observation stages for the independent native realtime journey.
#[derive(Debug)]
pub struct RealtimeObservers<'a> {
    pub first_token: &'a ReplyStage,
    pub readable_text: &'a ReplyStage,
    pub parallel: &'a ReplyStage,
    pub background_result: &'a ReplyStage,
    pub host_cwd: &'a ReplyStage,
}

pub const REALTIME_STOP_BACKGROUND_REQUIRED_STEPS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RealtimeScope {
    Full,
    StopBackground,
}

/// Strict state script for the realtime native GUI acceptance journey.
///
/// Script continuations consume real Program completion events. Each command
/// is a Process observed inside its Program with `proc.wait`.
///
/// `host_cwd` is the existing absolute host directory outside the session
/// project that the host-cwd command runs in. The caller owns it and keeps it
/// alive for the whole run; the command reports the directory it really runs in,
/// so the delivered output never depends on this argument alone.
///
/// `observers` holds the first token and its original live body until the native
/// observer has rendered them. Without it, manual observation keeps its pacing.
/// The parallel stage holds the two parallel calls behind a completed reasoning
/// prefix so the desktop observer can mount the original member window before
/// the calls begin their foreground lifetime. The background-result stage holds
/// real foreground reasoning after the first independent result is delivered;
/// it does not hold either command's exit or its terminal publication. The
/// host-cwd stage prepares the same observation boundary for the host-cwd call.
pub fn gui_realtime_script(
    host_cwd: &str,
    observers: Option<RealtimeObservers<'_>>,
    scope: RealtimeScope,
) -> Vec<Step> {
    let title = session_title_prompt(match scope {
        RealtimeScope::Full => GUI_REALTIME_DELAYED_PROMPT,
        RealtimeScope::StopBackground => GUI_REALTIME_PARALLEL_PROMPT,
    });
    let mut script = RealtimeScript::new();
    script.optional_title(&title);
    if scope == RealtimeScope::Full {
        script.add(|step| {
            let events = responses_text_chunks(
                &["realtime ", "delayed ", "first ", "token"],
                "realtime-delayed",
                "fixture-model",
            );
            let reply = if let Some(stages) = &observers {
                let readable_end = events
                    .iter()
                    .position(|event| event["type"] == "response.output_text.delta")
                    .expect("delayed text fixture must contain its first token")
                    + 1;
                ReplyStage::staged(
                    vec![
                        events[..1].to_vec(),
                        events[1..readable_end].to_vec(),
                        events[readable_end..].to_vec(),
                    ],
                    &[stages.first_token, stages.readable_text],
                )
            } else {
                Reply::PacedEvents {
                    initial_delay_ms: GUI_REALTIME_FIRST_DELAY_MILLIS,
                    step_millis: GUI_REALTIME_STREAM_STEP_MILLIS,
                    events,
                }
            };
            Step::prompt(
                Protocol::ResponsesHttp,
                GUI_REALTIME_DELAYED_PROMPT,
                step,
                reply,
            )
        });
        script.optional_title(&title);
        script.add(|step| {
            Step::prompt(
                Protocol::ResponsesHttp,
                GUI_REALTIME_REASONING_PROMPT,
                step,
                Reply::PacedEvents {
                    initial_delay_ms: 0,
                    step_millis: GUI_REALTIME_REASONING_STEP_MILLIS,
                    events: responses_reasoning_text(
                        &GUI_REALTIME_REASONING_LINES,
                        &["realtime ", "reasoning ", "answer"],
                        "realtime-reasoning",
                        "fixture-model",
                    ),
                },
            )
        });
        script.add(|step| {
            Step::prompt(
                Protocol::ResponsesHttp,
                GUI_REALTIME_LONG_COMMAND_PROMPT,
                step,
                Reply::Sse(responses_tool_calls(
                    "realtime-long",
                    "fixture-model",
                    &[RealtimeToolCall {
                        item_id: "realtime-long-item",
                        call_id: "realtime-long-call",
                        name: TOOL_EXEC_NAME,
                        arguments: realtime_exec_arguments(
                            "观察持续输出的后台命令",
                            &realtime_long_command(),
                            None,
                        ),
                    }
                    .program("exec")],
                )),
            )
        });
        script.add(|step| {
            Step::tool_output(
                Protocol::ResponsesHttp,
                "realtime-long-call",
                "\"code\":0",
                step,
                Reply::Sse(responses_text(
                    GUI_REALTIME_LONG_DONE_TEXT,
                    "realtime-long-done",
                    "fixture-model",
                )),
            )
        });
    }
    script.add(|step| {
        let calls = [
            RealtimeToolCall {
                item_id: "realtime-parallel-item-a",
                call_id: "realtime-parallel-call-a",
                name: TOOL_EXEC_NAME,
                arguments: realtime_exec_arguments(
                    "观察并行任务 A 的输出",
                    &realtime_parallel_command("a", GUI_REALTIME_PARALLEL_A_OUTPUT_LINES),
                    None,
                ),
            }
            .program("exec"),
            RealtimeToolCall {
                item_id: "realtime-parallel-item-b",
                call_id: "realtime-parallel-call-b",
                name: TOOL_EXEC_NAME,
                arguments: realtime_exec_arguments(
                    "观察并行任务 B 的输出",
                    &realtime_parallel_command("b", GUI_REALTIME_PARALLEL_B_OUTPUT_LINES),
                    None,
                ),
            }
            .program("exec"),
        ];
        let reply = if let Some(stages) = &observers {
            // Prepare the real group window before either command is issued.
            // The original foreground lifetime begins only after the observer
            // releases this prefix; command durations and receipts stay exact.
            let events = responses_reasoning_tool_calls(
                &["realtime parallel observers ready"],
                "realtime-parallel",
                "fixture-model",
                &calls,
            );
            let tool_start = events
                .iter()
                .position(|event| {
                    event["type"] == "response.output_item.added"
                        && event["item"]["type"] == "function_call"
                })
                .expect("parallel fixture must contain its original exec calls");
            stages
                .parallel
                .gated(events[..tool_start].to_vec(), events[tool_start..].to_vec())
        } else {
            Reply::Sse(responses_tool_calls(
                "realtime-parallel",
                "fixture-model",
                &calls,
            ))
        };
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_REALTIME_PARALLEL_PROMPT,
            step,
            reply,
        )
    });
    if scope == RealtimeScope::StopBackground {
        script.optional_title(&title);
    }
    // The first Process result starts a reasoning-only model step while B runs.
    script.add(|step| {
        let reply = if let Some(stages) = &observers {
            let events = responses_reasoning_tool_calls(
                &["realtime background A delivered; foreground reasoning remains active"],
                "realtime-parallel-observed-a",
                "fixture-model",
                &[],
            );
            let terminal = events
                .iter()
                .position(|event| {
                    event["type"] == "response.output_item.done"
                        && event["item"]["type"] == "reasoning"
                })
                .expect("background observer requires a real reasoning terminal");
            stages
                .background_result
                .gated(events[..terminal].to_vec(), events[terminal..].to_vec())
        } else {
            Reply::Sse(empty_model_events(
                "realtime-parallel-observed-a",
                "fixture-model",
            ))
        };
        Step::tool_output(
            Protocol::ResponsesHttp,
            "realtime-parallel-call-a",
            "\"code\":0",
            step,
            reply,
        )
    });
    // B's own Program delivery completes the parallel observation.
    script.add(|step| {
        Step::tool_output(
            Protocol::ResponsesHttp,
            "realtime-parallel-call-b",
            "\"code\":0",
            step,
            Reply::Sse(responses_text(
                GUI_REALTIME_PARALLEL_DONE_TEXT,
                "realtime-parallel-done",
                "fixture-model",
            )),
        )
    });
    if scope == RealtimeScope::Full {
        script.add(|step| {
            let calls = [RealtimeToolCall {
                item_id: "realtime-host-cwd-item",
                call_id: "realtime-host-cwd-call",
                name: TOOL_EXEC_NAME,
                arguments:
                    json!({"purpose":"确认宿主工作目录","command":realtime_host_cwd_command(),"domain":"host","cwd":host_cwd})
                        .to_string(),
            }
            .program("exec")];
            let reply = if let Some(stages) = &observers {
                let events = responses_reasoning_tool_calls(
                    &["realtime host cwd observers ready"],
                    "realtime-host-cwd",
                    "fixture-model",
                    &calls,
                );
                let tool_start = events
                    .iter()
                    .position(|event| {
                        event["type"] == "response.output_item.added"
                            && event["item"]["type"] == "function_call"
                    })
                    .expect("host-cwd fixture must contain its original exec call");
                stages
                    .host_cwd
                    .gated(events[..tool_start].to_vec(), events[tool_start..].to_vec())
            } else {
                Reply::Sse(responses_tool_calls(
                    "realtime-host-cwd",
                    "fixture-model",
                    &calls,
                ))
            };
            Step::prompt(
                Protocol::ResponsesHttp,
                GUI_REALTIME_HOST_CWD_PROMPT,
                step,
                reply,
            )
        });
        // Only the committed result of the host-cwd command reaches this step.
        script.add(|step| {
            Step::tool_output(
                Protocol::ResponsesHttp,
                "realtime-host-cwd-call",
                "\"code\":0",
                step,
                Reply::Sse(responses_text(
                    GUI_REALTIME_HOST_CWD_DONE_TEXT,
                    "realtime-host-cwd-done",
                    "fixture-model",
                )),
            )
        });
        script.add(|step| {
            Step::prompt(
                Protocol::ResponsesHttp,
                GUI_REALTIME_ERROR_PROMPT,
                step,
                Reply::HttpError {
                    status: 400,
                    code: "invalid_request_error".into(),
                    message: "realtime fixture provider error".into(),
                },
            )
        });
    }
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_REALTIME_CANCEL_PROMPT,
            step,
            Reply::HangingSse(realtime_hanging_events()),
        )
    });
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_REALTIME_RESUME_PROMPT,
            step,
            Reply::Sse(responses_text(
                "realtime continued after cancel",
                "realtime-resume",
                "fixture-model",
            )),
        )
    });
    script.finish()
}

pub(crate) fn realtime_exec_arguments(purpose: &str, command: &str, cwd: Option<&str>) -> String {
    match cwd {
        Some(cwd) => json!({"purpose":purpose,"command": command, "cwd": cwd}).to_string(),
        None => json!({"purpose":purpose,"command": command}).to_string(),
    }
}

/// Long-command tool script. Prints one line per `sleep`, so the tool stays in a
/// running state for `GUI_REALTIME_LONG_RUNTIME_MILLIS` with real (non-faked) output.
pub(crate) fn realtime_long_command() -> String {
    let mut steps = String::new();
    for line in 1..=GUI_REALTIME_LONG_OUTPUT_LINES {
        if !steps.is_empty() {
            steps.push_str("; ");
        }
        steps.push_str(&realtime_echo_step(
            &format!("realtime-long-output-line-{line:02}"),
            GUI_REALTIME_LONG_OUTPUT_STEP_MILLIS,
        ));
    }
    steps
}

/// Parallel-tool script. Each tool prints its own `<tag>` lines while running,
/// so both tools stay running concurrently for the observation window. The two
/// tags print a different number of lines, which keeps the first background
/// completion deterministic while still overlapping.
pub(crate) fn realtime_parallel_command(tag: &str, lines: usize) -> String {
    let mut steps = String::new();
    for line in 1..=lines {
        if !steps.is_empty() {
            steps.push_str("; ");
        }
        steps.push_str(&realtime_echo_step(
            &format!("realtime-parallel-{tag}-line-{line:02}"),
            GUI_REALTIME_PARALLEL_OUTPUT_STEP_MILLIS,
        ));
    }
    steps
}

/// Host-cwd script. Its first line is the working directory the real host shell
/// reports at execution time, so the delivered output proves where the command
/// actually ran; the paced lines that follow keep the command running past the
/// explicit background handoff, which keeps its receipt
/// and delivered result deterministic.
pub(crate) fn realtime_host_cwd_command() -> String {
    let mut steps = if cfg!(windows) {
        format!("Write-Output ('{GUI_REALTIME_HOST_CWD_ACTUAL_PREFIX}' + (Get-Location).Path)")
    } else {
        format!("printf '{GUI_REALTIME_HOST_CWD_ACTUAL_PREFIX}%s\\n' \"$(pwd -P)\"")
    };
    for line in 1..=GUI_REALTIME_HOST_CWD_OUTPUT_LINES {
        steps.push_str("; ");
        steps.push_str(&realtime_echo_step(
            &format!("{GUI_REALTIME_HOST_CWD_OUTPUT_PREFIX}-{line:02}"),
            GUI_REALTIME_HOST_CWD_OUTPUT_STEP_MILLIS,
        ));
    }
    steps
}

/// One print-then-wait shell fragment for the host's real interactive shell.
///
/// PowerShell (the preferred Windows shell) and POSIX `sh`/`bash` are the
/// dialects the local execution environment resolves by default.
pub(crate) fn realtime_echo_step(label: &str, delay_millis: u64) -> String {
    if cfg!(windows) {
        format!("Write-Output '{label}'; Start-Sleep -Milliseconds {delay_millis}")
    } else {
        format!("echo {label}; sleep {:.1}", delay_millis as f64 / 1000.0)
    }
}

pub(crate) fn realtime_hanging_events() -> Vec<Value> {
    vec![
        responses::created("realtime-cancel", Some("fixture-model")),
        responses::added(
            Some(0),
            responses::Item::message(Some("realtime-cancel-item"), None, &[]),
        ),
        responses::text_delta(
            "realtime-cancel-item",
            Some(0),
            Some(0),
            "realtime stream awaiting cancel ",
        ),
    ]
}
