//! OpenAI Responses events shared by SSE and WebSocket fixture replies.

use pl_model_openai_schema::stream::{StreamEvent, kind};
use serde::Serialize;
use serde_json::Value;

use super::value;
use crate::RealtimeToolCall;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Commentary,
    FinalAnswer,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Assistant,
}

#[derive(Clone, Copy, Serialize)]
enum PartKind {
    #[serde(rename = "output_text")]
    Output,
    #[serde(rename = "summary_text")]
    Summary,
    #[serde(rename = "reasoning_text")]
    Reasoning,
}

#[derive(Clone, Copy, Serialize)]
pub struct Part<'a> {
    #[serde(rename = "type")]
    kind: PartKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<&'a str>,
    pub text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<&'a [Value]>,
}

impl<'a> Part<'a> {
    pub fn text(text: &'a str) -> Self {
        Self::new(PartKind::Output, text)
    }

    pub fn summary(text: &'a str) -> Self {
        Self::new(PartKind::Summary, text)
    }

    pub fn reasoning(text: &'a str) -> Self {
        Self::new(PartKind::Reasoning, text)
    }

    pub fn with_id(mut self, id: &'a str) -> Self {
        self.id = Some(id);
        self
    }

    fn new(kind: PartKind, text: &'a str) -> Self {
        Self {
            kind,
            id: None,
            text,
            annotations: None,
        }
    }
}

#[derive(Serialize)]
pub struct Item<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Status>,
    #[serde(flatten)]
    body: ItemBody<'a>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ItemBody<'a> {
    Message {
        role: Role,
        #[serde(skip_serializing_if = "Option::is_none")]
        phase: Option<Phase>,
        content: &'a [Part<'a>],
    },
    Reasoning {
        #[serde(skip_serializing_if = "Option::is_none")]
        summary: Option<&'a [Part<'a>]>,
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<&'a [Part<'a>]>,
        #[serde(skip_serializing_if = "Option::is_none")]
        encrypted_content: Option<&'a str>,
    },
    FunctionCall {
        call_id: &'a str,
        name: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        arguments: Option<&'a str>,
    },
    Compaction {
        encrypted_content: &'a str,
    },
}

impl<'a> Item<'a> {
    pub fn message(id: Option<&'a str>, phase: Option<Phase>, content: &'a [Part<'a>]) -> Self {
        Self::new(
            id,
            ItemBody::Message {
                role: Role::Assistant,
                phase,
                content,
            },
        )
    }

    pub fn reasoning(
        id: &'a str,
        summary: Option<&'a [Part<'a>]>,
        content: Option<&'a [Part<'a>]>,
        encrypted_content: Option<&'a str>,
    ) -> Self {
        Self::new(
            Some(id),
            ItemBody::Reasoning {
                summary,
                content,
                encrypted_content,
            },
        )
    }

    pub fn tool_call(call: &'a RealtimeToolCall<'_>, arguments: Option<&'a str>) -> Self {
        Self::new(
            Some(call.item_id),
            ItemBody::FunctionCall {
                call_id: call.call_id,
                name: call.name,
                arguments,
            },
        )
    }

    pub fn compaction(encrypted_content: &'a str) -> Self {
        Self::new(None, ItemBody::Compaction { encrypted_content })
    }

    pub fn json(self) -> Value {
        value(self)
    }

    fn new(id: Option<&'a str>, body: ItemBody<'a>) -> Self {
        Self {
            id,
            status: None,
            body,
        }
    }
}

pub type Usage = super::usage::Usage<false>;

#[derive(Serialize)]
struct Response<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<&'a [Value]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<pl_model_openai_schema::error::ErrorFields>,
}

#[derive(Serialize)]
struct Completion<'a> {
    object: Object,
    status: Status,
    #[serde(flatten)]
    response: Response<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Object {
    Response,
}

type Event<'a, I = Item<'a>> =
    StreamEvent<&'a str, Response<'a>, I, Part<'a>, (), (), usize, usize>;

pub fn completion(id: &str, model: &str, output: &[Value], usage: Usage) -> Value {
    value(Completion {
        object: Object::Response,
        status: Status::Completed,
        response: Response {
            id: Some(id),
            model: Some(model),
            output: Some(output),
            usage: Some(usage),
            error: None,
        },
    })
}

pub fn created(id: &str, model: Option<&str>) -> Value {
    response_event(
        kind::CREATED,
        Response {
            id: Some(id),
            model,
            output: None,
            usage: None,
            error: None,
        },
    )
}

pub fn completed(
    id: &str,
    model: Option<&str>,
    output: Option<&[Value]>,
    usage: Option<Usage>,
) -> Value {
    response_event(
        kind::COMPLETED,
        Response {
            id: Some(id),
            model,
            output,
            usage,
            error: None,
        },
    )
}

pub fn failed(id: Option<&str>, code: &str, message: &str) -> Value {
    response_event(
        kind::FAILED,
        Response {
            id,
            model: None,
            output: None,
            usage: None,
            error: Some(super::error_fields(code, message)),
        },
    )
}

pub fn added(output_index: Option<usize>, item: impl Serialize) -> Value {
    item_event(kind::OUTPUT_ITEM_ADDED, output_index, item)
}

pub fn done(output_index: Option<usize>, item: impl Serialize) -> Value {
    item_event(kind::OUTPUT_ITEM_DONE, output_index, item)
}

pub fn text_delta(
    item_id: &str,
    output_index: Option<usize>,
    content_index: Option<usize>,
    delta: &str,
) -> Value {
    value(Event::<Item<'_>> {
        kind: kind::OUTPUT_TEXT_DELTA.into(),
        output_index,
        item_id: Some(item_id),
        content_index,
        delta: Some(delta),
        ..Default::default()
    })
}

pub fn summary_delta(
    item_id: &str,
    output_index: Option<usize>,
    summary_index: usize,
    delta: &str,
) -> Value {
    value(Event::<Item<'_>> {
        kind: kind::REASONING_SUMMARY_DELTA.into(),
        output_index,
        item_id: Some(item_id),
        summary_index: Some(summary_index),
        delta: Some(delta),
        ..Default::default()
    })
}

pub fn reasoning_delta(
    item_id: &str,
    output_index: Option<usize>,
    content_index: usize,
    delta: &str,
) -> Value {
    value(Event::<Item<'_>> {
        kind: kind::REASONING_DELTA.into(),
        output_index,
        item_id: Some(item_id),
        content_index: Some(content_index),
        delta: Some(delta),
        ..Default::default()
    })
}

pub fn arguments_delta(
    item_id: &str,
    output_index: Option<usize>,
    call_id: Option<&str>,
    delta: &str,
) -> Value {
    value(Event::<Item<'_>> {
        kind: kind::FUNCTION_ARGUMENTS_DELTA.into(),
        output_index,
        item_id: Some(item_id),
        call_id,
        delta: Some(delta),
        ..Default::default()
    })
}

pub fn part_added(
    item_id: &str,
    output_index: usize,
    content_index: usize,
    part: Part<'_>,
) -> Value {
    part_event(
        kind::CONTENT_PART_ADDED,
        item_id,
        output_index,
        content_index,
        part,
    )
}

pub fn part_done(
    item_id: &str,
    output_index: usize,
    content_index: usize,
    part: Part<'_>,
) -> Value {
    part_event(
        kind::CONTENT_PART_DONE,
        item_id,
        output_index,
        content_index,
        part,
    )
}

fn response_event(kind: &str, response: Response<'_>) -> Value {
    value(Event::<Item<'_>> {
        kind: kind.into(),
        response: Some(response),
        ..Default::default()
    })
}

fn item_event(kind: &str, output_index: Option<usize>, item: impl Serialize) -> Value {
    value(Event {
        kind: kind.into(),
        output_index,
        item: Some(item),
        ..Default::default()
    })
}

fn part_event(
    kind: &str,
    item_id: &str,
    output_index: usize,
    content_index: usize,
    part: Part<'_>,
) -> Value {
    value(Event::<Item<'_>> {
        kind: kind.into(),
        output_index: Some(output_index),
        item_id: Some(item_id),
        content_index: Some(content_index),
        part: Some(part),
        ..Default::default()
    })
}

/// Add, stream and complete each call in output order.
pub fn tool_call_events(
    first_index: usize,
    calls: &[RealtimeToolCall<'_>],
) -> impl Iterator<Item = Value> {
    calls.iter().enumerate().flat_map(move |(offset, call)| {
        let index = Some(first_index + offset);
        [
            added(index, Item::tool_call(call, None)),
            arguments_delta(call.item_id, index, Some(call.call_id), &call.arguments),
            done(index, Item::tool_call(call, Some(&call.arguments))),
        ]
    })
}
