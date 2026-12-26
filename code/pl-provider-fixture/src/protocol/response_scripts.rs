//! Common scripted OpenAI Responses sequences.

use serde_json::Value;

use super::responses::{self, Item, Part, Phase, Usage};
use crate::RealtimeToolCall;

const MESSAGE: &str = "message-1";
const COMMENTARY: &str = "commentary-1";
const REASONING: &str = "reasoning-1";

/// A completed text message with cached input and reasoning usage.
pub fn responses_text(text: &str, id: &str, model: &str) -> Vec<Value> {
    text_reply(
        &[text],
        id,
        model,
        TextMessage::new(MESSAGE, None, None),
        Usage::new(11, 5).cached(2).reasoning(1),
    )
}

/// Responses text delivered as one delta per chunk.
pub fn responses_text_chunks(chunks: &[&str], id: &str, model: &str) -> Vec<Value> {
    text_reply(
        chunks,
        id,
        model,
        TextMessage::new(MESSAGE, Some(0), None),
        Usage::new(11, 5).reasoning(1),
    )
}

/// Reasoning summary lines arrive before the answer, with newlines between lines.
pub fn responses_reasoning_text(
    reasoning_lines: &[&str],
    answer_chunks: &[&str],
    id: &str,
    model: &str,
) -> Vec<Value> {
    let message = TextMessage::new(MESSAGE, Some(1), None);
    let answer = answer_chunks.concat();
    let mut events = with_reasoning(reasoning_lines, id, model);
    events.extend(message.stream(answer_chunks, &answer));
    events.push(finish_text(
        id,
        model,
        message,
        &answer,
        Usage::new(11, 5).reasoning(3),
    ));
    events
}

/// Reasoning and the first answer delta precede the SSE gate.
pub fn responses_reasoning_text_staged(
    reasoning_lines: &[&str],
    head: &str,
    tail: &str,
    id: &str,
    model: &str,
) -> (Vec<Value>, Vec<Value>) {
    let message = TextMessage::new(MESSAGE, Some(1), None);
    let answer = format!("{head}{tail}");
    let mut before = with_reasoning(reasoning_lines, id, model);
    before.extend(message.start(head));
    let after = vec![
        message.delta(tail),
        message.done(&answer),
        finish_text(id, model, message, &answer, Usage::new(11, 5).reasoning(3)),
    ];
    (before, after)
}

/// Stream the preview, then replace it with authoritative text, including empty text.
pub fn responses_authoritative_final(
    prefix: &str,
    final_text: &str,
    id: &str,
    model: &str,
) -> (Vec<Value>, Vec<Value>) {
    let message = TextMessage::new(MESSAGE, Some(0), None);
    let mut before = vec![responses::created(id, Some(model))];
    before.extend(message.start(prefix));
    let after = vec![
        message.done(final_text),
        finish_text(
            id,
            model,
            message,
            final_text,
            Usage::new(11, 5).reasoning(0),
        ),
    ];
    (before, after)
}

/// Stream reasoning, then request tools as the last output of the attempt.
pub fn responses_reasoning_tool_calls(
    reasoning_lines: &[&str],
    id: &str,
    model: &str,
    calls: &[RealtimeToolCall<'_>],
) -> Vec<Value> {
    let mut events = with_reasoning(reasoning_lines, id, model);
    events.extend(tool_reply_tail(1, id, model, calls, 3));
    events
}

/// Text followed by tool calls within the same response.
pub fn responses_text_and_tool_calls(
    text: &str,
    id: &str,
    model: &str,
    calls: &[RealtimeToolCall<'_>],
) -> Vec<Value> {
    let (mut before, after) = responses_text_and_tool_calls_staged(text, id, model, calls);
    before.extend(after);
    before
}

/// A preview arrives before the gate. The item closes and tool calls arrive after it.
pub fn responses_text_and_tool_calls_staged(
    text: &str,
    id: &str,
    model: &str,
    calls: &[RealtimeToolCall<'_>],
) -> (Vec<Value>, Vec<Value>) {
    let message = TextMessage::new(MESSAGE, Some(0), None);
    let mut before = vec![responses::created(id, Some(model))];
    before.extend(message.start(text));
    let mut after = vec![message.done(text)];
    after.extend(tool_reply_tail(1, id, model, calls, 4));
    (before, after)
}

/// A turn consisting of tool calls.
pub fn responses_tool_calls(id: &str, model: &str, calls: &[RealtimeToolCall<'_>]) -> Vec<Value> {
    let mut events = vec![responses::created(id, Some(model))];
    events.extend(tool_reply_tail(0, id, model, calls, 3));
    events
}

/// Four segments separate the initial answer, last delta, item done, and response completion.
///
/// A segmented SSE reply can hold the attempt after all text has arrived and
/// before either terminal event.
pub fn responses_reasoning_commentary_text_segments(
    reasoning_lines: &[&str],
    commentary_lines: &[&str],
    head: &str,
    tail: &str,
    id: &str,
    model: &str,
) -> Vec<Vec<Value>> {
    let commentary = commentary_lines.join("\n");
    let answer = format!("{head}{tail}");
    let commentary_message = TextMessage::new(COMMENTARY, Some(1), Some(Phase::Commentary));
    let final_message = TextMessage::new(MESSAGE, Some(2), None);
    let mut prefix = with_reasoning(reasoning_lines, id, model);
    if !commentary.is_empty() {
        prefix.extend(commentary_message.stream(&[&commentary], &commentary));
    }
    prefix.extend(final_message.start(head));
    vec![
        prefix,
        vec![final_message.delta(tail)],
        vec![final_message.done(&answer)],
        vec![responses::completed(
            id,
            Some(model),
            Some(&[
                commentary_message.output(&commentary),
                final_message.output(&answer),
            ]),
            Some(Usage::new(11, 5).reasoning(3)),
        )],
    ]
}

fn with_reasoning(lines: &[&str], id: &str, model: &str) -> Vec<Value> {
    let index = Some(0);
    let mut events = vec![
        responses::created(id, Some(model)),
        responses::added(
            index,
            Item::reasoning(REASONING, Some(&[]), Some(&[]), None),
        ),
    ];
    for (ordinal, line) in lines.iter().enumerate() {
        let delta = if ordinal + 1 < lines.len() {
            format!("{line}\n")
        } else {
            (*line).into()
        };
        events.push(responses::summary_delta(REASONING, index, 0, &delta));
    }
    let summary = lines.join("\n");
    let part = Part::summary(&summary).with_id("reasoning-1-part");
    events.push(responses::done(
        index,
        Item::reasoning(REASONING, Some(&[part]), None, None),
    ));
    events
}

fn text_reply(
    chunks: &[&str],
    id: &str,
    model: &str,
    message: TextMessage<'_>,
    usage: Usage,
) -> Vec<Value> {
    let text = chunks.concat();
    let mut events = vec![responses::created(id, Some(model))];
    events.extend(message.stream(chunks, &text));
    events.push(finish_text(id, model, message, &text, usage));
    events
}

fn finish_text(id: &str, model: &str, message: TextMessage<'_>, text: &str, usage: Usage) -> Value {
    responses::completed(id, Some(model), Some(&[message.output(text)]), Some(usage))
}

fn tool_reply_tail<'a>(
    first_index: usize,
    id: &str,
    model: &str,
    calls: &'a [RealtimeToolCall<'a>],
    output_tokens: usize,
) -> impl Iterator<Item = Value> + 'a {
    responses::tool_call_events(first_index, calls).chain(std::iter::once(responses::completed(
        id,
        Some(model),
        None,
        Some(Usage::new(11, output_tokens)),
    )))
}

#[derive(Clone, Copy)]
struct TextMessage<'a> {
    id: &'a str,
    index: Option<usize>,
    phase: Option<Phase>,
}

impl<'a> TextMessage<'a> {
    fn new(id: &'a str, index: Option<usize>, phase: Option<Phase>) -> Self {
        Self { id, index, phase }
    }

    fn stream(self, chunks: &[&str], text: &str) -> Vec<Value> {
        let mut events = vec![self.added()];
        events.extend(chunks.iter().map(|chunk| self.delta(chunk)));
        events.push(self.done(text));
        events
    }

    fn start(self, text: &str) -> [Value; 2] {
        [self.added(), self.delta(text)]
    }

    fn added(self) -> Value {
        responses::added(self.index, Item::message(Some(self.id), self.phase, &[]))
    }

    fn delta(self, text: &str) -> Value {
        responses::text_delta(self.id, self.index, self.index.map(|_| 0), text)
    }

    fn done(self, text: &str) -> Value {
        responses::done(
            self.index,
            Item::message(Some(self.id), self.phase, &[Part::text(text)]),
        )
    }

    fn output(self, text: &str) -> Value {
        Item::message(None, self.phase, &[Part::text(text)]).json()
    }
}
