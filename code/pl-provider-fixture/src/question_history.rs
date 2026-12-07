//! 普通问答历史的 GUI 人工验收样本。
//!
//! 场景先让脚本模型发起一次真正的 `request_user_input`，再由验收操作者在真实 GUI 里作答；
//! 收束步骤严格匹配 用户回答后 Program 返回的实际答案 JSON，因此「历史里的问答回执」
//! 只能来自用户真实提交的那一份答案，不能靠工具成功状态伪造。
use super::*;

/// 验收操作者必须在输入框原样发送的提问文本。
pub const GUI_QUESTION_HISTORY_PROMPT: &str =
    "Local GUI question history fixture: confirm the release note wording";

/// 三题的稳定身份；服务端按 question ID 关联答案，顺序仍由请求里的问题顺序决定。
pub const GUI_QUESTION_HISTORY_STYLE_ID: &str = "style";
pub const GUI_QUESTION_HISTORY_NOTES_ID: &str = "notes";
pub const GUI_QUESTION_HISTORY_LABEL_ID: &str = "label";

/// 第一题的选项标签：操作者勾选后答案即该标签。
pub const GUI_QUESTION_HISTORY_STYLE_ANSWER: &str = "轻量回执";
/// 第二题的自由文本：保留换行，用来核对窄窗口换行与选择复制。
pub const GUI_QUESTION_HISTORY_NOTES_ANSWER: &str =
    "第一行：发布说明保留两句结论与一条风险提示。\n第二行：这一段用来核对自由文本的换行与复制。";
/// 第三题的自定义回答。
pub const GUI_QUESTION_HISTORY_LABEL_ANSWER: &str = "question-history-label";

/// Program 完成事件中实际答案的严格匹配文本。
///
/// runtime 按 `BTreeMap` 序列化答案映射，因此这里用同一容器重建，键顺序与编码都由权威
/// 结构决定，而不是由本文件的手写顺序决定。
pub fn gui_question_history_answers_json() -> String {
    let answers = std::collections::BTreeMap::from([
        (
            GUI_QUESTION_HISTORY_NOTES_ID,
            GUI_QUESTION_HISTORY_NOTES_ANSWER,
        ),
        (
            GUI_QUESTION_HISTORY_STYLE_ID,
            GUI_QUESTION_HISTORY_STYLE_ANSWER,
        ),
        (
            GUI_QUESTION_HISTORY_LABEL_ID,
            GUI_QUESTION_HISTORY_LABEL_ANSWER,
        ),
    ]);
    let encoded = answers
        .into_iter()
        .map(|(id, answer)| (id, json!({ "answers": [answer] })))
        .collect::<std::collections::BTreeMap<_, _>>();
    json!({ "answers": encoded }).to_string()
}

/// The decision identity is assigned by the client, not by the fixture. Reject
/// missing identities, extra fields and any difference in the accepted answers.
pub(super) fn matches_answers(actual: Option<&str>, expected: &str) -> bool {
    let Some(Value::Object(mut actual)) = actual.and_then(|value| serde_json::from_str(value).ok())
    else {
        return false;
    };
    let Some(Value::String(operation_id)) = actual.remove("operationId") else {
        return false;
    };
    !operation_id.trim().is_empty()
        && serde_json::from_str::<Value>(expected)
            .is_ok_and(|expected| Value::Object(actual) == expected)
}

fn question_history_arguments() -> String {
    // This ordinary question exceeds the inline history directory budget. Keep
    // the first two questions short so the same receipt also exercises the visible-page boundary.
    let options: Vec<_> = (1..=36)
        .map(|index| {
            json!({
                "label": format!("扩展选项 {index:02}"),
                "description": if index == 36 {
                    "此选项保留原始说明，交付时由项目维护者核对内容与顺序。".repeat(12)
                } else {
                    "其他发布标签候选".into()
                },
            })
        })
        .collect();
    json!({
        "questions": [
            {
                "id": GUI_QUESTION_HISTORY_STYLE_ID,
                "header": "展示风格",
                "question": "这次时间线里的问答回执，你更想要哪种展示？",
                "options": [
                    {
                        "label": GUI_QUESTION_HISTORY_STYLE_ANSWER,
                        "description": "只有状态、题数与答案，默认折叠"
                    },
                    {
                        "label": "表单卡片",
                        "description": "每题一个独立输入区"
                    }
                ]
            },
            {
                "id": GUI_QUESTION_HISTORY_NOTES_ID,
                "header": "交付说明",
                "question": "还有哪些交付说明需要我记住？",
                "options": null
            },
            {
                "id": GUI_QUESTION_HISTORY_LABEL_ID,
                "header": "发布标签",
                "question": "请输入这次验收的发布标签。",
                "options": options
            }
        ]
    })
    .to_string()
}

/// 一次真实的三题问答，再用用户答案的 Program 完成事件收束这一轮。
pub fn gui_question_history_script() -> Vec<Step> {
    script(None)
}

pub(super) fn script(gate: Option<&ReplyStage>) -> Vec<Step> {
    let mut script = RealtimeScript::new();
    let title = session_title_prompt(GUI_QUESTION_HISTORY_PROMPT);
    script.optional_title(&title);
    script.add(|step| {
        let events = responses_tool_calls(
            "question-history",
            "fixture-model",
            &[RealtimeToolCall {
                item_id: "question-history-call",
                call_id: "question-history-call",
                name: "request_user_input",
                arguments: question_history_arguments(),
            }
            .program("request_user_input")],
        );
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_QUESTION_HISTORY_PROMPT,
            step,
            match gate {
                Some(stage) => stage.gated(events[..1].to_vec(), events[1..].to_vec()),
                None => Reply::Sse(events),
            },
        )
    });
    script.optional_title(&title);
    script.add(|step| Step {
        protocol: Protocol::ResponsesHttp,
        request: RequestMatch::InteractionAnswers {
            call_id: "question-history-call".into(),
            text: gui_question_history_answers_json(),
            step,
        },
        reply: Reply::Sse(responses_text(
            "收到：按轻量回执整理发布说明，风险提示单独成句。",
            "question-history-close",
            "fixture-model",
        )),
        optional: false,
    });
    script.optional_title(&title);
    script.finish()
}
