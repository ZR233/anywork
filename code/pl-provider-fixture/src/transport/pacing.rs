use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    body::{Body, Bytes},
    http::header,
    response::{IntoResponse, Response},
};
use futures::stream;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    StressProgress,
    protocol::responses::{self, Item, Part, Phase, Usage},
};

const MODEL: &str = "fixture-model";
const BODY_ID: &str = "stress-body-item";

/// Stream one stable item whose text grows with every paced delta.
pub(crate) fn paced_body_reply(
    events: usize,
    tokens_per_second: u64,
    initial_delay_ms: u64,
    pad: usize,
    stopping: CancellationToken,
    progress: Arc<Mutex<StressProgress>>,
) -> Response {
    paced_reply(
        StressOutput::GrowingText {
            initial_delay: Duration::from_millis(initial_delay_ms),
            pad,
            text: String::new(),
        },
        events,
        tokens_per_second,
        stopping,
        progress,
    )
}

/// Stream alternating message and reasoning items, with one paced start per item.
pub(crate) fn paced_sse_reply(
    events: usize,
    tokens_per_second: u64,
    stopping: CancellationToken,
    progress: Arc<Mutex<StressProgress>>,
) -> Response {
    paced_reply(
        StressOutput::Items,
        events,
        tokens_per_second,
        stopping,
        progress,
    )
}

fn paced_reply(
    output: StressOutput,
    events: usize,
    tokens_per_second: u64,
    stopping: CancellationToken,
    progress: Arc<Mutex<StressProgress>>,
) -> Response {
    let started = Instant::now();
    {
        let mut progress = progress.lock().expect("fixture stress state poisoned");
        progress.started = Some(started);
        progress.started_unix_millis = unix_millis();
    }
    let stream = stream::unfold(
        StressStream {
            output,
            events,
            tokens_per_second,
            stopping,
            progress,
            started,
            index: 0,
        },
        |mut state| async move {
            let frame = state.next().await?;
            Some((Ok::<_, std::io::Error>(frame), state))
        },
    );
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(stream),
    )
        .into_response()
}

struct StressStream {
    output: StressOutput,
    events: usize,
    tokens_per_second: u64,
    stopping: CancellationToken,
    progress: Arc<Mutex<StressProgress>>,
    started: Instant,
    index: usize,
}

impl StressStream {
    async fn next(&mut self) -> Option<Bytes> {
        let completed = self.output.completion_frame(self.events);
        if self.index > completed + 1 || self.stopping.is_cancelled() {
            return None;
        }
        let frame = if self.index == completed + 1 {
            self.finish()
        } else {
            self.wait_for_turn().await?;
            self.event_frame(completed)
        };
        self.index += 1;
        Some(frame)
    }

    async fn wait_for_turn(&self) -> Option<()> {
        let Some((ordinal, initial_delay)) = self.output.pacing(self.index, self.events) else {
            return Some(());
        };
        let offset = initial_delay.saturating_add(Duration::from_secs_f64(
            ordinal as f64 / self.tokens_per_second as f64,
        ));
        tokio::select! {
            () = tokio::time::sleep_until((self.started + offset).into()) => Some(()),
            () = self.stopping.cancelled() => None,
        }
    }

    fn event_frame(&mut self, completed: usize) -> Bytes {
        let id = self.output.response_id();
        let event = match self.index {
            0 => responses::created(id, Some(MODEL)),
            index if index == completed => {
                responses::completed(id, Some(MODEL), None, Some(Usage::new(11, self.events)))
            }
            index => {
                let (event, emitted_bytes) = self.output.content_frame(index, self.events);
                if let Some(bytes) = emitted_bytes {
                    let mut progress = self.progress.lock().expect("fixture stress state poisoned");
                    progress.emitted += 1;
                    progress.emitted_bytes += bytes;
                }
                event
            }
        };
        Bytes::from(format!("data: {event}\n\n"))
    }

    fn finish(&self) -> Bytes {
        let mut progress = self.progress.lock().expect("fixture stress state poisoned");
        progress.finished = Some(Instant::now());
        progress.finished_unix_millis = Some(unix_millis());
        Bytes::from_static(b"data: [DONE]\n\n")
    }
}

fn unix_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

enum StressOutput {
    GrowingText {
        initial_delay: Duration,
        pad: usize,
        text: String,
    },
    Items,
}

impl StressOutput {
    fn response_id(&self) -> &'static str {
        match self {
            Self::GrowingText { .. } => "stress-body-response",
            Self::Items => "stress-response",
        }
    }

    fn completion_frame(&self, events: usize) -> usize {
        match self {
            Self::GrowingText { .. } => events + 3,
            Self::Items => events * 3 + 1,
        }
    }

    fn pacing(&self, index: usize, events: usize) -> Option<(usize, Duration)> {
        match self {
            Self::GrowingText { initial_delay, .. } if (2..=events + 1).contains(&index) => {
                Some((index - 2, *initial_delay))
            }
            Self::Items if (1..=events * 3).contains(&index) && (index - 1).is_multiple_of(3) => {
                Some(((index - 1) / 3, Duration::ZERO))
            }
            _ => None,
        }
    }

    fn content_frame(&mut self, index: usize, events: usize) -> (Value, Option<usize>) {
        match self {
            Self::GrowingText { pad, text, .. } => growing_text_frame(index, events, *pad, text),
            Self::Items => {
                let ordinal = (index - 1) / 3;
                let frame = (index - 1) % 3;
                (stress_item_frame(ordinal, frame), (frame == 2).then_some(0))
            }
        }
    }
}

fn growing_text_frame(
    index: usize,
    events: usize,
    pad: usize,
    text: &mut String,
) -> (Value, Option<usize>) {
    match index {
        1 => (
            responses::added(
                Some(0),
                Item::message(Some(BODY_ID), Some(Phase::FinalAnswer), &[]),
            ),
            None,
        ),
        n if n == events + 2 => (
            responses::done(
                Some(0),
                Item::message(
                    Some(BODY_ID),
                    Some(Phase::FinalAnswer),
                    &[Part::text(text).with_id("stress-body-part")],
                ),
            ),
            None,
        ),
        n => {
            let ordinal = n - 2;
            // Padding widens each delta without changing the event count or rate.
            let delta = if pad == 0 {
                format!("body-{ordinal:05} ")
            } else {
                format!("body-{ordinal:05} {} ", "W".repeat(pad))
            };
            text.push_str(&delta);
            (
                responses::text_delta(BODY_ID, Some(0), Some(0), &delta),
                Some(delta.len()),
            )
        }
    }
}

fn stress_item_frame(ordinal: usize, frame: usize) -> Value {
    let index = Some(ordinal);
    let item_id = format!("stress-item-{ordinal}");
    let part_id = format!("stress-part-{ordinal}");
    let item_kind = ordinal % 4;
    let (label, phase) = match item_kind {
        0 => ("answer", Some(Phase::FinalAnswer)),
        1 => ("comment", Some(Phase::Commentary)),
        2 => ("note", None),
        _ => ("thought", None),
    };
    let text = format!("{label}-{ordinal} ");
    match (item_kind, frame) {
        (0 | 1, 0) => responses::added(index, Item::message(Some(&item_id), phase, &[])),
        (0 | 1, 1) => responses::text_delta(&item_id, index, Some(0), &text),
        (0 | 1, _) => responses::done(
            index,
            Item::message(
                Some(&item_id),
                phase,
                &[Part::text(&text).with_id(&part_id)],
            ),
        ),
        (_, 0) => responses::added(index, Item::reasoning(&item_id, Some(&[]), Some(&[]), None)),
        (2, 1) => responses::summary_delta(&item_id, index, 0, &text),
        (3, 1) => responses::reasoning_delta(&item_id, index, 0, &text),
        (2, _) => responses::done(
            index,
            Item::reasoning(
                &item_id,
                Some(&[Part::summary(&text).with_id(&part_id)]),
                None,
                None,
            ),
        ),
        _ => responses::done(
            index,
            Item::reasoning(
                &item_id,
                None,
                Some(&[Part::reasoning(&text).with_id(&part_id)]),
                None,
            ),
        ),
    }
}
