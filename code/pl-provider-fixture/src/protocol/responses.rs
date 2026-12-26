//! OpenAI Responses events shared by SSE and WebSocket fixture replies.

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

#[derive(Clone, Copy, Serialize)]
pub struct Usage {
    pub input_tokens: usize,
    pub output_tokens: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    input_tokens_details: Option<InputTokens>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_tokens_details: Option<OutputTokens>,
}

#[derive(Clone, Copy, Serialize)]
struct InputTokens {
    cached_tokens: usize,
}

#[derive(Clone, Copy, Serialize)]
struct OutputTokens {
    reasoning_tokens: usize,
}

impl Usage {
    pub fn new(input_tokens: usize, output_tokens: usize) -> Self {
        Self {
            input_tokens,
            output_tokens,
            total_tokens: None,
            input_tokens_details: None,
            output_tokens_details: None,
        }
    }

    pub fn cached(mut self, cached_tokens: usize) -> Self {
        self.input_tokens_details = Some(InputTokens { cached_tokens });
        self
    }

    pub fn reasoning(mut self, reasoning_tokens: usize) -> Self {
        self.output_tokens_details = Some(OutputTokens { reasoning_tokens });
        self
    }

    pub fn with_total(mut self) -> Self {
        self.total_tokens = Some(self.input_tokens + self.output_tokens);
        self
    }
}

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
    error: Option<Error<'a>>,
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

#[derive(Serialize)]
pub(super) struct Error<'a> {
    pub(super) code: &'a str,
    pub(super) message: &'a str,
}

#[derive(Serialize)]
#[serde(tag = "type")]
enum Event<'a, I = Item<'a>> {
    #[serde(rename = "response.created")]
    Created { response: Response<'a> },
    #[serde(rename = "response.completed")]
    Completed { response: Response<'a> },
    #[serde(rename = "response.failed")]
    Failed { response: Response<'a> },
    #[serde(rename = "response.output_item.added")]
    ItemAdded {
        #[serde(skip_serializing_if = "Option::is_none")]
        output_index: Option<usize>,
        item: I,
    },
    #[serde(rename = "response.output_item.done")]
    ItemDone {
        #[serde(skip_serializing_if = "Option::is_none")]
        output_index: Option<usize>,
        item: I,
    },
    #[serde(rename = "response.output_text.delta")]
    TextDelta {
        #[serde(skip_serializing_if = "Option::is_none")]
        output_index: Option<usize>,
        item_id: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        content_index: Option<usize>,
        delta: &'a str,
    },
    #[serde(rename = "response.reasoning_summary_text.delta")]
    SummaryDelta {
        #[serde(skip_serializing_if = "Option::is_none")]
        output_index: Option<usize>,
        item_id: &'a str,
        summary_index: usize,
        delta: &'a str,
    },
    #[serde(rename = "response.reasoning_text.delta")]
    ReasoningDelta {
        #[serde(skip_serializing_if = "Option::is_none")]
        output_index: Option<usize>,
        item_id: &'a str,
        content_index: usize,
        delta: &'a str,
    },
    #[serde(rename = "response.function_call_arguments.delta")]
    ArgumentsDelta {
        #[serde(skip_serializing_if = "Option::is_none")]
        output_index: Option<usize>,
        item_id: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        call_id: Option<&'a str>,
        delta: &'a str,
    },
    #[serde(rename = "response.content_part.added")]
    PartAdded {
        #[serde(flatten)]
        part: ContentPart<'a>,
    },
    #[serde(rename = "response.content_part.done")]
    PartDone {
        #[serde(flatten)]
        part: ContentPart<'a>,
    },
}

#[derive(Serialize)]
struct ContentPart<'a> {
    output_index: usize,
    item_id: &'a str,
    content_index: usize,
    part: Part<'a>,
}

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
    value(Event::<Item<'_>>::Created {
        response: Response {
            id: Some(id),
            model,
            output: None,
            usage: None,
            error: None,
        },
    })
}

pub fn completed(
    id: &str,
    model: Option<&str>,
    output: Option<&[Value]>,
    usage: Option<Usage>,
) -> Value {
    value(Event::<Item<'_>>::Completed {
        response: Response {
            id: Some(id),
            model,
            output,
            usage,
            error: None,
        },
    })
}

pub fn failed(id: Option<&str>, code: &str, message: &str) -> Value {
    value(Event::<Item<'_>>::Failed {
        response: Response {
            id,
            model: None,
            output: None,
            usage: None,
            error: Some(Error { code, message }),
        },
    })
}

pub fn added(output_index: Option<usize>, item: impl Serialize) -> Value {
    value(Event::ItemAdded { output_index, item })
}

pub fn done(output_index: Option<usize>, item: impl Serialize) -> Value {
    value(Event::ItemDone { output_index, item })
}

pub fn text_delta(
    item_id: &str,
    output_index: Option<usize>,
    content_index: Option<usize>,
    delta: &str,
) -> Value {
    value(Event::<Item<'_>>::TextDelta {
        output_index,
        item_id,
        content_index,
        delta,
    })
}

pub fn summary_delta(
    item_id: &str,
    output_index: Option<usize>,
    summary_index: usize,
    delta: &str,
) -> Value {
    value(Event::<Item<'_>>::SummaryDelta {
        output_index,
        item_id,
        summary_index,
        delta,
    })
}

pub fn reasoning_delta(
    item_id: &str,
    output_index: Option<usize>,
    content_index: usize,
    delta: &str,
) -> Value {
    value(Event::<Item<'_>>::ReasoningDelta {
        output_index,
        item_id,
        content_index,
        delta,
    })
}

pub fn arguments_delta(
    item_id: &str,
    output_index: Option<usize>,
    call_id: Option<&str>,
    delta: &str,
) -> Value {
    value(Event::<Item<'_>>::ArgumentsDelta {
        output_index,
        item_id,
        call_id,
        delta,
    })
}

pub fn part_added(
    item_id: &str,
    output_index: usize,
    content_index: usize,
    part: Part<'_>,
) -> Value {
    value(Event::<Item<'_>>::PartAdded {
        part: ContentPart {
            output_index,
            item_id,
            content_index,
            part,
        },
    })
}

pub fn part_done(
    item_id: &str,
    output_index: usize,
    content_index: usize,
    part: Part<'_>,
) -> Value {
    value(Event::<Item<'_>>::PartDone {
        part: ContentPart {
            output_index,
            item_id,
            content_index,
            part,
        },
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
