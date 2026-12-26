use crate::{
    GUI_MODE_EDITOR_PROMPTS, Protocol, RealtimeScript, RealtimeToolCall, Reply, RequestMatch, Step,
    TOOL_EXEC_NAME, realtime_exec_arguments, responses_reasoning_text,
    responses_reasoning_tool_calls, responses_text, responses_tool_calls, session_title_prompt,
};
use serde_json::json;

/// Exact GUI input for the opt-in SSH execution-domain observation.
pub const GUI_EXECUTION_DOMAINS_PROMPT: &str = "Probe SSH workspace and host execution domains";

/// Read the prepared SSH marker, apply one patch in each physical domain, and
/// read both files back. Every step waits for its own real tool result.
pub fn gui_execution_domains_script() -> Vec<Step> {
    let mut script = RealtimeScript::new();
    let title = session_title_prompt(GUI_EXECUTION_DOMAINS_PROMPT);
    let protocol = Protocol::ResponsesHttp;
    script.optional_title(&title);

    let calls = [
        (
            "domains-workspace-probe",
            TOOL_EXEC_NAME,
            json!({"purpose":"检查工作区路径与文件隔离","command":"pwd -P && test ! -e issue-228-workspace.txt && cat -- domain-probe.txt"}),
            "workspace-only",
        ),
        (
            "domains-host-probe",
            TOOL_EXEC_NAME,
            json!({
                "domain":"host",
                "purpose":"检查执行域路径与文件隔离", "command":"pwd -P && test ! -e domain-probe.txt && test ! -e temp/issue-228-host.txt && printf '%s\\n' host-root-isolated"
            }),
            "host-root-isolated",
        ),
        (
            "domains-workspace-patch",
            "apply_patch",
            json!(
                "*** Begin Patch\n*** Add File: issue-228-workspace.txt\n+issue-228-workspace-patch\n*** End Patch"
            ),
            r#""added":["issue-228-workspace.txt"]"#,
        ),
        (
            "domains-host-patch",
            "apply_patch",
            json!(
                "*** Begin Patch\n*** Domain: host\n*** Add File: temp/issue-228-host.txt\n+issue-228-host-patch\n*** End Patch"
            ),
            r#""added":["temp/issue-228-host.txt"]"#,
        ),
        (
            "domains-workspace-readback",
            TOOL_EXEC_NAME,
            json!({
                "domain":"workspace",
                "purpose":"检查执行域路径与文件隔离", "command":"pwd -P && test ! -e temp/issue-228-host.txt && cat -- issue-228-workspace.txt"
            }),
            "issue-228-workspace-patch",
        ),
        (
            "domains-host-readback",
            TOOL_EXEC_NAME,
            json!({
                "domain":"host",
                "cwd":"temp",
                "purpose":"检查执行域路径与文件隔离", "command":"pwd -P && test ! -e ../issue-228-workspace.txt && cat -- issue-228-host.txt"
            }),
            "issue-228-host-patch",
        ),
    ];
    let mut previous = None;
    for (id, name, input, expected) in calls {
        let reply = Reply::Sse(responses_tool_calls(
            id,
            "fixture-model",
            &[RealtimeToolCall {
                item_id: id,
                call_id: id,
                name,
                arguments: input.to_string(),
            }
            .program(name)],
        ));
        script.add(|step| match previous {
            None => Step::prompt(protocol, GUI_EXECUTION_DOMAINS_PROMPT, step, reply),
            Some((call_id, marker)) => Step::tool_output(protocol, call_id, marker, step, reply),
        });
        previous = Some((id, expected));
    }
    let (call_id, expected) = previous.expect("execution-domain script has tool calls");
    script.add(|step| {
        Step::tool_output(
            protocol,
            call_id,
            expected,
            step,
            Reply::Sse(responses_text(
                "The workspace and host patch files were read back from their respective domains.",
                "domains-complete",
                "fixture-model",
            )),
        )
    });
    script.optional_title(&title);
    script.finish()
}

/// Original tool arguments shared by the scripted replies and the native Driver's independent
/// input manifest. The dialect describes the execution workspace, not the Driver host.
pub fn gui_tool_scroll_expected_arguments(
    powershell: bool,
) -> std::collections::BTreeMap<&'static str, String> {
    let padding = "argument ".repeat(12_000 / 9);
    let command = if powershell {
        format!(
            "1..12 | ForEach-Object {{ Write-Output ('line-' + $_ + ' tool output') }} # {padding}"
        )
    } else {
        format!(
            "i=1; while [ \"$i\" -le 12 ]; do printf 'line-%s tool output\\n' \"$i\"; i=$((i+1)); done # {padding}"
        )
    };
    std::collections::BTreeMap::from([(
        "scroll-call-arguments",
        json!({"purpose":"观察长参数命令的输出","command":command}).to_string(),
    )])
}

/// Real shell reads and a long shell argument for observing tool expansion.
/// Each prompt is followed by enough text to put its tools inside the timeline.
/// `powershell` selects the workspace's command dialect, independently of this host.
pub fn gui_tool_scroll_script(powershell: bool, resource_lifecycle: bool) -> Vec<Step> {
    let mut script = RealtimeScript::new();
    let expected_arguments = gui_tool_scroll_expected_arguments(powershell);
    let title = session_title_prompt("Tool scroll short");
    script.optional_title(&title);
    let identities = [
        ("scroll-item-short", "scroll-call-short"),
        ("scroll-item-read-second", "scroll-call-read-second"),
        ("scroll-item-medium", "scroll-call-medium"),
        ("scroll-item-long", "scroll-call-long"),
        ("scroll-item-arguments", "scroll-call-arguments"),
        ("scroll-item-a", "scroll-call-a"),
        ("scroll-item-b", "scroll-call-b"),
        ("scroll-item-c", "scroll-call-c"),
        ("scroll-item-failed", "scroll-call-failed"),
    ];
    // Counts consume identities in exact order: short/read-second, medium, long,
    // arguments, a/b/c, failed.
    let prompts = [
        ("Tool scroll short", 2),
        ("Tool scroll medium", 1),
        ("Tool scroll long", 1),
        ("Tool scroll arguments", 1),
        ("Tool scroll multiple", 3),
        ("Tool scroll failed", 1),
    ];
    assert_eq!(
        prompts.iter().map(|(_, count)| *count).sum::<usize>(),
        identities.len(),
        "prompt counts must consume each declared tool identity exactly once"
    );
    let mut next_identity = 0;
    for (prompt, count) in prompts {
        let calls = identities[next_identity..next_identity + count]
            .iter()
            .map(|&(item_id, call_id)| {
                if matches!(item_id, "scroll-item-a" | "scroll-item-b" | "scroll-item-c") {
                    // An authorized image binding is callable before discovery.
                    return RealtimeToolCall {
                        item_id,
                        call_id,
                        name: "view_image",
                        arguments: json!({"path": "tool-image.png"}).to_string(),
                    }.program("view_image");
                }
                if matches!(item_id, "scroll-item-short" | "scroll-item-read-second") {
                    let path = if item_id == "scroll-item-short" {
                            "scroll-fixture/entry-000.txt"
                        } else {
                            "scroll-fixture/entry-001.txt"
                    };
                    let command = if powershell {
                        format!("[Console]::Out.Write([IO.File]::ReadAllText('{path}'))")
                    } else {
                        format!("cat -- '{path}'")
                    };
                    return RealtimeToolCall {
                        item_id,
                        call_id,
                        name: TOOL_EXEC_NAME,
                        arguments: realtime_exec_arguments(&format!("读取 {path}"), &command, None),
                    }.program("exec");
                }
                if item_id == "scroll-item-medium" {
                    return RealtimeToolCall {
                        item_id,
                        call_id,
                        name: TOOL_EXEC_NAME,
                        arguments: realtime_exec_arguments("读取 long-read.txt 开头内容", if powershell {
                                "[Console]::Out.Write(((Get-Content -LiteralPath 'scroll-fixture/long-read.txt' -TotalCount 12) -join \"`n\") + \"`n\")"
                        } else {
                            "head -n 12 -- 'scroll-fixture/long-read.txt'"
                        }, None),
                    }.program("exec");
                }
                if item_id == "scroll-item-long" {
                    return RealtimeToolCall {
                        item_id,
                        call_id,
                        name: TOOL_EXEC_NAME,
                        arguments: json!({"purpose":"读取 long-read.txt 完整内容","command": if powershell {
                            "[Console]::Out.Write([IO.File]::ReadAllText('scroll-fixture/long-read.txt'))"
                        } else {
                            "cat -- 'scroll-fixture/long-read.txt'"
                        }, "maxOutputBytes": 40000}).to_string(),
                    }.program("exec");
                }
                if item_id == "scroll-item-failed" {
                    return RealtimeToolCall {
                        item_id,
                        call_id,
                        name: TOOL_EXEC_NAME,
                        arguments: realtime_exec_arguments("读取 missing.txt", if powershell {
                            "Get-Content -LiteralPath 'scroll-fixture/missing.txt' -ErrorAction Stop"
                        } else {
                            "cat -- 'scroll-fixture/missing.txt'"
                        }, None),
                    }.program("exec");
                }
                if let Some(arguments) = expected_arguments.get(call_id) {
                    return RealtimeToolCall {
                        item_id,
                        call_id,
                        name: TOOL_EXEC_NAME,
                        arguments: arguments.clone(),
                    }.program("exec");
                }
                unreachable!("all tool scroll calls are defined above")
            })
            .collect::<Vec<_>>();
        next_identity += count;
        script.add(|step| {
            Step::prompt(
                Protocol::ResponsesHttp,
                prompt,
                step,
                Reply::Sse(responses_reasoning_tool_calls(
                    &["Inspect the fixture before using tools."],
                    "scroll-tools",
                    "fixture-model",
                    &calls,
                )),
            )
        });
        let tail = (0..45)
            .map(|line| format!("{prompt} following paragraph {line}.\n\n"))
            .collect::<String>();
        script.add(|step| Step {
            protocol: Protocol::ResponsesHttp,
            request: RequestMatch::ToolScrollCompletion {
                call_ids: calls.iter().map(|call| call.call_id.to_owned()).collect(),
                step,
            },
            reply: Reply::Sse(if prompt == "Tool scroll medium" {
                responses_reasoning_text(
                    &["Check the tool result before replying."],
                    &[&tail],
                    "scroll-tail",
                    "fixture-model",
                )
            } else {
                responses_text(&tail, "scroll-tail", "fixture-model")
            }),
            optional: false,
        });
        script.optional_title(&title);
    }
    // More than one page of independent tool items exercises the latest small-page
    // baseline after an explicit return to Live, without grouping canonical identities.
    let identities: Vec<_> = (0..40)
        .map(|index| {
            (
                format!("compact-item-{index}"),
                format!("compact-call-{index}"),
            )
        })
        .collect();
    let calls: Vec<_> = identities
        .iter()
        .map(|(item_id, call_id)| {
            RealtimeToolCall {
                item_id,
                call_id,
                name: "stat_path",
                arguments: json!({"path":"scroll-fixture/entry-000.txt"}).to_string(),
            }
            .program("stat_path")
        })
        .collect();
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            "Tool scroll compact",
            step,
            Reply::Sse(responses_tool_calls(
                "compact-tools",
                "fixture-model",
                &calls,
            )),
        )
    });
    script.add(|step| Step {
        protocol: Protocol::ResponsesHttp,
        request: RequestMatch::ToolOutputs {
            outputs: calls
                .iter()
                .map(|call| (call.call_id.to_owned(), "".to_owned()))
                .collect(),
            step,
        },
        reply: Reply::Sse(responses_text(
            "compact tail complete",
            "compact-tail",
            "fixture-model",
        )),
        optional: false,
    });
    script.optional_title(&title);
    if resource_lifecycle {
        script.add(|step| {
            Step::prompt(
                Protocol::ResponsesHttp,
                "Resource lifecycle task",
                step,
                Reply::Sse(responses_tool_calls(
                    "resource-workflow",
                    "fixture-model",
                    &[RealtimeToolCall {
                        item_id: "resource-workflow-item",
                        call_id: "resource-workflow-current",
                        name: "workflow_current",
                        arguments: "{}".into(),
                    }
                    .program("workflow_current")],
                )),
            )
        });
        script.add(|step| {
            Step::tool_output(
                Protocol::ResponsesHttp,
                "resource-workflow-current",
                "",
                step,
                Reply::Sse(responses_text(
                    "Resource lifecycle task following paragraph 44.",
                    "resource-workflow-tail",
                    "fixture-model",
                )),
            )
        });
        script.optional_title(&title);
    }
    script.finish()
}

/// One setup turn starts a background command while the Thread prepares MCP/LSP.
pub const GUI_SHUTDOWN_PROMPT: &str = "Local GUI shutdown resource fixture";

/// Strict script for the native Mode-editor and saved-snapshot acceptance.
///
/// Every root prompt first calls the production `workflow_graph` reader. The
/// matching tool-output request then completes the turn with deterministic text.
/// Steps 0 and 3 delay their first SSE frame by 30 seconds so the Driver can save
/// and then delete the definition while the real Turn is genuinely in flight.
pub fn gui_mode_editor_script() -> Vec<Step> {
    const ANSWERS: [&str; 5] = [
        "Mode editor first turn completed",
        "Mode editor graph update completed",
        "Mode editor prompt update completed",
        "Mode editor delete while running completed",
        "Mode editor restored snapshot completed",
    ];
    let mut script = RealtimeScript::new();
    // One persistent session owns one asynchronous title job. It may acquire
    // its provider slot before or after any root request, including tool output.
    let title = session_title_prompt(GUI_MODE_EDITOR_PROMPTS[0]);
    for (index, prompt) in GUI_MODE_EDITOR_PROMPTS.iter().enumerate() {
        script.optional_title(&title);
        let call_id = format!("mode-editor-graph-{index}");
        let item_id = format!("mode-editor-graph-item-{index}");
        let events = responses_tool_calls(
            &format!("mode-editor-graph-response-{index}"),
            "fixture-model",
            &[RealtimeToolCall {
                item_id: &item_id,
                call_id: &call_id,
                name: "workflow_graph",
                arguments: "{}".to_string(),
            }
            .program("workflow_graph")],
        );
        script.add(|step| {
            Step::prompt(
                Protocol::ResponsesHttp,
                *prompt,
                step,
                if matches!(index, 0 | 3) {
                    Reply::PacedEvents {
                        initial_delay_ms: 30_000,
                        step_millis: 0,
                        events: events.clone(),
                    }
                } else {
                    Reply::Sse(events.clone())
                },
            )
        });
        script.optional_title(&title);
        script.add(|step| {
            Step::tool_output(
                Protocol::ResponsesHttp,
                &call_id,
                "",
                step,
                Reply::Sse(responses_text(
                    ANSWERS[index],
                    &format!("mode-editor-answer-{index}"),
                    "fixture-model",
                )),
            )
        });
    }
    script.optional_title(&title);
    script.finish()
}

/// Prepare one live background command; shutdown checks only native exit and leftovers.
pub fn gui_shutdown_script() -> Vec<Step> {
    let mut script = RealtimeScript::new();
    let title = session_title_prompt(GUI_SHUTDOWN_PROMPT);
    script.optional_title(&title);
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_SHUTDOWN_PROMPT,
            step,
            Reply::Sse(responses_tool_calls(
                "shutdown-resource-setup",
                "fixture-model",
                &[RealtimeToolCall {
                    item_id: "shutdown-tool-item",
                    call_id: "shutdown-tool-call",
                    name: "run_code",
                    arguments: json!({"input": format!("--! wake_ms=-1\n{}", crate::source_with_args("return {pid=tools.exec(args)}", &json!({"purpose":"观察关闭时的进程回收","command": shutdown_tool_command(), "timeoutMs": 600000})))}).to_string(),
                }],
            )),
        )
    });
    // The command's receipt allows this turn to finish while its process stays live.
    script.add(|step| {
        Step::tool_output(
            Protocol::ResponsesHttp,
            "shutdown-tool-call",
            "\"pid\"",
            step,
            Reply::Sse(responses_text(
                "shutdown setup ready",
                "shutdown-ready",
                "fixture-model",
            )),
        )
    });
    script.optional_title(&title);
    script.finish()
}

pub(crate) fn shutdown_tool_command() -> String {
    std::env::var("ANYWORK_SHUTDOWN_TOOL_COMMAND").expect("shutdown tool command")
}
