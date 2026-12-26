//! OpenAI Chat Completions replies and streaming chunks.

use serde::Serialize;
use serde_json::Value;

use pl_model_openai_schema::stream::{
    ChatChoice, ChatDelta, ChatFunctionDelta, ChatToolCallDelta, StreamEvent,
};

use super::value;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Finish {
    Stop,
    ToolCalls,
}

pub type Usage = super::usage::Usage<true>;

#[derive(Clone, Copy)]
pub struct ToolCall<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub arguments: &'a str,
}

#[derive(Default)]
pub struct Answer<'a> {
    pub assistant_role: bool,
    pub content: Option<&'a str>,
    pub reasoning_content: Option<&'a str>,
    pub tool_calls: Vec<ToolCall<'a>>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Label {
    Assistant,
    Function,
}

type Message<'a> = ChatDelta<&'a str, Label>;
type Chunk<'a> = StreamEvent<&'a str, Value, Value, Value, Vec<DeltaChoice<'a>>, Usage>;
type DeltaChoice<'a> = ChatChoice<&'a str, Label, usize, Finish>;

fn message<'a>(answer: &Answer<'a>, streaming: bool) -> Message<'a> {
    Message {
        role: (!streaming || answer.assistant_role).then_some(Label::Assistant),
        content: answer.content,
        reasoning_content: answer.reasoning_content,
        tool_calls: (!answer.tool_calls.is_empty()).then(|| {
            answer
                .tool_calls
                .iter()
                .enumerate()
                .map(|(index, call)| ChatToolCallDelta {
                    index: streaming.then_some(index),
                    id: Some(call.id),
                    kind: Some(Label::Function),
                    function: Some(ChatFunctionDelta {
                        name: Some(call.name),
                        arguments: Some(call.arguments),
                    }),
                    custom: None,
                })
                .collect()
        }),
    }
}

#[derive(Clone, Copy, Serialize)]
enum Object {
    #[serde(rename = "chat.completion")]
    Completion,
}

#[derive(Serialize)]
struct CompletionChoice<'a> {
    index: usize,
    message: Message<'a>,
    finish_reason: Finish,
}

#[derive(Serialize)]
struct Completion<'a> {
    id: &'a str,
    object: Object,
    model: &'a str,
    choices: [CompletionChoice<'a>; 1],
    usage: Usage,
}

pub fn completion(id: &str, model: &str, answer: &Answer<'_>, usage: Usage) -> Value {
    value(Completion {
        id,
        object: Object::Completion,
        model,
        choices: [CompletionChoice {
            index: 0,
            message: message(answer, false),
            finish_reason: if answer.tool_calls.is_empty() {
                Finish::Stop
            } else {
                Finish::ToolCalls
            },
        }],
        usage,
    })
}

/// Encode the assistant message used as a replay expectation.
pub fn assistant_message(answer: &Answer<'_>) -> Value {
    value(message(answer, false))
}

pub fn chunk(id: &str, model: Option<&str>, index: Option<usize>, answer: &Answer<'_>) -> Value {
    delta_chunk(id, model, index, answer, None)
}

pub fn finish(id: &str, model: Option<&str>, index: Option<usize>, reason: Finish) -> Value {
    delta_chunk(id, model, index, &Answer::default(), Some(reason))
}

pub fn usage_chunk(id: &str, model: Option<&str>, usage: Usage) -> Value {
    value(Chunk {
        id: Some(id),
        model,
        choices: Some(Vec::new()),
        usage: Some(usage),
        ..Default::default()
    })
}

/// Stream a reasoning delta and a text delta, then stop and report usage.
pub fn reasoning_text(text: &str, model: &str) -> Vec<Value> {
    let id = "chat-1";
    let usage = Usage::new(17, 7).cached(3).reasoning(2);
    let model = Some(model);
    vec![
        chunk(
            id,
            model,
            None,
            &Answer {
                reasoning_content: Some("thinking "),
                ..Default::default()
            },
        ),
        chunk(
            id,
            model,
            None,
            &Answer {
                content: Some(text),
                ..Default::default()
            },
        ),
        finish(id, model, None, Finish::Stop),
        usage_chunk(id, model, usage),
    ]
}

fn delta_chunk(
    id: &str,
    model: Option<&str>,
    index: Option<usize>,
    answer: &Answer<'_>,
    finish_reason: Option<Finish>,
) -> Value {
    value(Chunk {
        id: Some(id),
        model,
        choices: Some(vec![DeltaChoice {
            index,
            delta: message(answer, true),
            finish_reason,
        }]),
        ..Default::default()
    })
}
