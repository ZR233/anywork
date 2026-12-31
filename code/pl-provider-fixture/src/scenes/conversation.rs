use crate::{
    Protocol, RealtimeScript, RealtimeToolCall, Reply, RequestMatch, Step, responses_text,
    responses_text_chunks, responses_tool_calls, session_title_prompt,
};
use serde_json::json;

/// The GUI script accepts exactly this user prompt for its sole completion step.
pub const GUI_PROMPT: &str = "Reply with exactly: fixture ready";

/// Second fixed GUI prompt: a Markdown sample streamed slowly enough for a
/// human/Driver screenshot of the generating state.
///
/// It renders local native Markdown only. It says nothing about Feishu client
/// rendering or about the CardKit wire, which the bots observation proves
/// separately.
pub const GUI_MARKDOWN_PROMPT: &str = "Reply with the fixture Markdown sample";
/// Explicit opt-in journey using real files in the selected repository workspace.
pub const GUI_FILES_PROMPT: &str = "Show the local file display sample";

/// Ordered Markdown chunks of [`GUI_MARKDOWN_PROMPT`]'s answer: Chinese heading,
/// list, bold/inline code/link, fenced code block and a small table.
pub const GUI_MARKDOWN_CHUNKS: [&str; 6] = [
    "# 本地 Markdown 样例\n\n",
    "这是**粗体**、`inline code` 与 [飞书开放平台](https://open.feishu.cn) 的组合。\n\n",
    "- 第一项\n- 第二项\n\n",
    "```rust\nlet markdown = true;\n```\n\n",
    "| 列 A | 列 B |\n| --- | --- |\n| 1 | 2 |\n\n",
    "生成完成，可以截图终态。\n",
];

/// Concatenation of [`GUI_MARKDOWN_CHUNKS`]; the exact expected local answer.
pub fn gui_markdown_answer() -> String {
    GUI_MARKDOWN_CHUNKS.concat()
}

/// Scenario names the fixture CLI accepts and the manual-GUI coordinator must
/// agree on.
///
/// The coordinator's ready-file check, the fixture CLI parser and the script
/// selection all read this single list, so a scenario can no longer be accepted
/// by one of them and rejected by another.
///
/// `delegation-*` scenes keep the generic step script empty, but the dedicated
/// delegation fixture still serves its controlled synthetic responses and the
/// control/observation routes, and it verifies the real requests against them.
/// The GUI side is driven by the operator runbook. `--delegation-driver`
/// only records an optional script path in evidence; the harness does not launch it.
pub const GUI_SCENARIOS: [&str; 38] = [
    "gui",
    "markdown-layout",
    "storage-compaction",
    "skill-activity",
    "stress",
    "stress-body",
    "stress-body-large",
    "statistics",
    "realtime",
    "realtime-presentation",
    "message-submission",
    "timeline-concept",
    "timeline-boundary",
    "media-handoff",
    "history-lock",
    "history-fault",
    "plan-recovery",
    "mode-editor",
    "context-replay-recovery",
    "tool-scroll",
    "websocket-recovery",
    "call-lifecycle-recovery",
    "question-history",
    "web-search",
    "shutdown",
    "provider-usage",
    "timeline-history",
    "timeline-history-20k",
    "wait-events",
    "conversation-read-work",
    "sidebar-profile-load",
    "delegation-routing",
    "delegation-lifecycle",
    "delegation-window",
    "delegation-enablement",
    "delegation-recovery",
    "delegation-review-feedback",
    "delegation-worktree",
];

/// Five independent, paced streams. A one-agent run consumes just the first
/// prompt, while the five-agent run consumes every prompt in order.
pub fn sidebar_profile_script() -> Vec<Step> {
    let chunks = vec!["Sidebar profile stream. "; 1_300];
    (1..=5)
        .map(|index| {
            Step::prompt(
                Protocol::ResponsesHttp,
                format!("Sidebar profile agent {index}"),
                index - 1,
                Reply::PacedEvents {
                    initial_delay_ms: 0,
                    step_millis: 200,
                    events: responses_text_chunks(
                        &chunks,
                        &format!("sidebar-profile-{index}"),
                        "fixture-model",
                    ),
                },
            )
            .optional()
        })
        .collect()
}

/// Root prompts consumed by the native Mode editor acceptance, in order.
///
/// The first four are submitted by the first GUI lifecycle. The fifth is sent
/// after reopening the Thread whose Mode definition was deleted while running.
pub const GUI_MODE_EDITOR_PROMPTS: [&str; 5] = [
    "Workflow editor first turn",
    "Workflow editor graph update",
    "Workflow editor prompt update",
    "Workflow editor delete while running",
    "Workflow editor restored snapshot",
];

/// Native storage acceptance: later Turns compress before adding the new user input.
/// The GUI keeps every original message and answer even after two replacements.
pub fn gui_storage_compaction_script() -> Vec<Step> {
    let mut script = RealtimeScript::new();
    let title = session_title_prompt("Storage compaction first");
    for (round, prompt) in [
        (1, "Storage compaction first"),
        (2, "Storage compaction second"),
        (3, "Storage compaction third"),
    ] {
        script.optional_title(&title);
        if round > 1 {
            script.add(|step| {
                Step::prompt(
                    Protocol::ResponsesHttp,
                    "请根据以上完整上下文生成压缩摘要。",
                    step,
                    Reply::Sse(responses_text(
                        &format!("storage summary {round}"),
                        &format!("storage-compact-{round}"),
                        "fixture-model",
                    )),
                )
            });
            script.optional_title(&title);
        }
        script.add(|step| {
            Step::prompt(
                Protocol::ResponsesHttp,
                prompt,
                step,
                Reply::Sse(responses_text(
                    &format!("storage answer {round}"),
                    &format!("storage-answer-{round}"),
                    "fixture-model",
                )),
            )
        });
        script.optional_title(&title);
    }
    script.finish()
}

pub fn gui_script() -> Vec<Step> {
    let title_prompt = session_title_prompt(GUI_PROMPT);
    vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            title_prompt.clone(),
            0,
            Reply::Sse(responses_text(
                "Fixture Session",
                "title-response",
                "fixture-model",
            )),
        )
        .optional(),
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_PROMPT,
            1,
            Reply::Sse(responses_text(
                "fixture ready",
                "gui-response",
                "fixture-model",
            )),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            title_prompt,
            2,
            Reply::Sse(responses_text(
                "Fixture Session",
                "title-response",
                "fixture-model",
            )),
        )
        .optional(),
        // A second turn for Markdown observation. The title request of that turn
        // is optional and precedes the paced answer, so a skipped title can
        // never occupy the answer slot.
        Step::prompt(
            Protocol::ResponsesHttp,
            session_title_prompt(GUI_MARKDOWN_PROMPT),
            3,
            Reply::Sse(responses_text(
                "Fixture Markdown Session",
                "title-response",
                "fixture-model",
            )),
        )
        .optional(),
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_MARKDOWN_PROMPT,
            4,
            Reply::PacedEvents {
                initial_delay_ms: 4_000,
                step_millis: 1_200,
                events: responses_text_chunks(
                    &GUI_MARKDOWN_CHUNKS,
                    "gui-markdown",
                    "fixture-model",
                ),
            },
        )
        // Optional: existing GUI scenarios that never send this prompt keep
        // their strict two-request script unchanged.
        .optional(),
        // The title request of that turn may arrive after the answer request;
        // an optional trailing step keeps both orders matching.
        Step::prompt(
            Protocol::ResponsesHttp,
            session_title_prompt(GUI_MARKDOWN_PROMPT),
            5,
            Reply::Sse(responses_text(
                "Fixture Markdown Session",
                "title-response",
                "fixture-model",
            )),
        )
        .optional(),
        Step::prompt(
            Protocol::ResponsesHttp,
            session_title_prompt(GUI_FILES_PROMPT),
            6,
            Reply::Sse(responses_text(
                "文件展示",
                "file-display-title",
                "fixture-model",
            )),
        )
        .optional(),
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_FILES_PROMPT,
            7,
            Reply::Sse(responses_tool_calls(
                "file-display-response",
                "fixture-model",
                &[RealtimeToolCall {
                    item_id: "file-display-item",
                    call_id: "file-display-call",
                    name: "run_code",
                    // Include a browser-associated file alongside text, config and previews.
                    arguments: json!({"input": format!("--! wake_ms=-1\n{}", crate::source_with_args(
                        "local result = tools.show_files(args); assert(#result.files == 5); \
                         assert(result.files[1].status == 'ready' and result.files[2].status == 'ready'); \
                         for i, name in ipairs({'index.html', 'Cargo.toml', 'CMakeLists.txt'}) do \
                           local file = result.files[i + 2]; \
                           assert(file.filename == name and (file.status == 'ready' or file.status == 'deferred')); \
                         end; return result",
                        &json!({"caption": "设计说明、界面素材与项目配置",
                        "files": [
                            {"kind": "workspace", "path": "design/09-tool-runtime.md"},
                            {"kind": "workspace", "path": "code/anywork/assets/branding/anywork-startup-cat.png"},
                            {"kind": "workspace", "path": "design/prototypes/index.html"},
                            {"kind": "workspace", "path": "Cargo.toml"},
                            {"kind": "workspace", "path": "code/anywork/windows/CMakeLists.txt"}
                        ]})))}).to_string(),
                }],
            )),
        )
        .optional(),
        Step {
            protocol: Protocol::ResponsesHttp,
            request: RequestMatch::ToolCompletion {
                call_id: "file-display-call".into(),
                tool_id: "show_files".into(),
                marker: "设计说明、界面素材与项目配置".into(),
                step: 8,
            },
            reply: Reply::Sse(responses_text(
                "文件展示请求已处理。打开[工具运行时设计](design/09-tool-runtime.md)查看关联章节，或使用文件菜单保存原件。\n\n![项目图标](code/anywork/assets/branding/anywork-startup-cat.png)",
                "file-display-answer",
                "fixture-model",
            )),
            optional: true,
        },
        Step::prompt(
            Protocol::ResponsesHttp,
            session_title_prompt(GUI_FILES_PROMPT),
            9,
            Reply::Sse(responses_text(
                "文件展示",
                "file-display-title",
                "fixture-model",
            )),
        )
        .optional(),
    ]
}
