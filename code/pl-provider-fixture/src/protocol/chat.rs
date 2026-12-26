//! OpenAI Chat Completions replies and streaming chunks.

use serde::Serialize;
use serde_json::Value;

use super::value;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Finish {
    Stop,
    ToolCalls,
}

#[derive(Clone, Copy, Serialize)]
pub struct Usage {
    prompt_tokens: usize,
    completion_tokens: usize,
    total_tokens: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_tokens_details: Option<PromptTokens>,
    #[serde(skip_serializing_if = "Option::is_none")]
    completion_tokens_details: Option<CompletionTokens>,
}

#[derive(Clone, Copy, Serialize)]
struct PromptTokens {
    cached_tokens: usize,
}

#[derive(Clone, Copy, Serialize)]
struct CompletionTokens {
    reasoning_tokens: usize,
}

impl Usage {
    pub fn new(prompt_tokens: usize, completion_tokens: usize) -> Self {
        Self {
            prompt_tokens,
            completion_tokens,
            total_tokens: prompt_tokens + completion_tokens,
            prompt_tokens_details: None,
            completion_tokens_details: None,
        }
    }

    pub fn cached(mut self, cached_tokens: usize) -> Self {
        self.prompt_tokens_details = Some(PromptTokens { cached_tokens });
        self
    }

    pub fn reasoning(mut self, reasoning_tokens: usize) -> Self {
        self.completion_tokens_details = Some(CompletionTokens { reasoning_tokens });
        self
    }
}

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

#[derive(Serialize)]
struct Message<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<Role>,
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<FunctionCall<'a>>,
}

impl<'a> Message<'a> {
    fn from_answer(answer: &Answer<'a>, streaming: bool) -> Self {
        Self {
            role: (!streaming || answer.assistant_role).then_some(Role::Assistant),
            content: answer.content,
            reasoning_content: answer.reasoning_content,
            tool_calls: answer
                .tool_calls
                .iter()
                .enumerate()
                .map(|(index, call)| FunctionCall {
                    index: streaming.then_some(index),
                    id: call.id,
                    kind: ToolKind::Function,
                    function: Function {
                        name: call.name,
                        arguments: call.arguments,
                    },
                })
                .collect(),
        }
    }
}

#[derive(Clone, Copy, Serialize)]
enum Object {
    #[serde(rename = "chat.completion")]
    Completion,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Assistant,
}

#[derive(Serialize)]
struct FunctionCall<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<usize>,
    id: &'a str,
    #[serde(rename = "type")]
    kind: ToolKind,
    function: Function<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum ToolKind {
    Function,
}

#[derive(Serialize)]
struct Function<'a> {
    name: &'a str,
    arguments: &'a str,
}

#[derive(Serialize)]
struct Choice<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    delta: Option<Message<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<Message<'a>>,
    finish_reason: Option<Finish>,
}

#[derive(Serialize)]
struct Completion<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    object: Option<Object>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    choices: Vec<Choice<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
}

pub fn completion(id: &str, model: &str, answer: &Answer<'_>, usage: Usage) -> Value {
    value(Completion {
        id,
        object: Some(Object::Completion),
        model: Some(model),
        choices: vec![Choice {
            index: Some(0),
            delta: None,
            message: Some(Message::from_answer(answer, false)),
            finish_reason: Some(if answer.tool_calls.is_empty() {
                Finish::Stop
            } else {
                Finish::ToolCalls
            }),
        }],
        usage: Some(usage),
    })
}

/// Encode the assistant message used as a replay expectation.
pub fn assistant_message(answer: &Answer<'_>) -> Value {
    value(Message::from_answer(answer, false))
}

pub fn chunk(id: &str, model: Option<&str>, index: Option<usize>, answer: &Answer<'_>) -> Value {
    delta_chunk(id, model, index, answer, None)
}

pub fn finish(id: &str, model: Option<&str>, index: Option<usize>, reason: Finish) -> Value {
    delta_chunk(id, model, index, &Answer::default(), Some(reason))
}

pub fn usage_chunk(id: &str, model: Option<&str>, usage: Usage) -> Value {
    value(Completion {
        id,
        object: None,
        model,
        choices: Vec::new(),
        usage: Some(usage),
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
    value(Completion {
        id,
        object: None,
        model,
        choices: vec![Choice {
            index,
            delta: Some(Message::from_answer(answer, true)),
            message: None,
            finish_reason,
        }],
        usage: None,
    })
}
