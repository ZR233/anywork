use axum::body::{Body, Bytes};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use futures::{StreamExt, stream};
use serde_json::Value;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub(crate) enum SseEnd {
    Done,
    Eof,
    Hang,
}

pub(crate) fn sse_reply(events: Vec<Value>, end: SseEnd, stopping: CancellationToken) -> Response {
    let frames: Vec<Bytes> = events
        .into_iter()
        .map(|event| Bytes::from(format!("data: {event}\n\n")))
        .chain(matches!(end, SseEnd::Done).then(|| Bytes::from_static(b"data: [DONE]\n\n")))
        .collect();
    let items = stream::iter(frames.into_iter().map(Ok::<_, std::io::Error>));
    let body = if matches!(end, SseEnd::Hang) {
        Body::from_stream(items.chain(stream::once(async move {
            stopping.cancelled().await;
            Ok(Bytes::new())
        })))
    } else {
        Body::from_stream(items.boxed())
    };
    ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
}

/// Emits `before` frames, publishes `reached`, then holds `after` until
/// `release` (or fixture shutdown).
///
/// The handshake is a real ordering proof: the stage signal is only published
/// once the prefix was written to the response, and the response cannot finish
/// while the release is pending.
pub(crate) fn gated_sse_reply(
    before: Vec<Value>,
    after: Vec<Value>,
    reached: CancellationToken,
    release: CancellationToken,
    stopping: CancellationToken,
) -> Response {
    segmented_sse_reply(vec![before, after], vec![(reached, release)], stopping)
}

/// Emits ordered segments between explicit gates.
///
/// After segment `i` is written, gate `i` publishes `reached` and holds until
/// `release` or fixture shutdown. The final `[DONE]` follows the last segment.
pub(crate) fn segmented_sse_reply(
    segments: Vec<Vec<Value>>,
    gates: Vec<(CancellationToken, CancellationToken)>,
    stopping: CancellationToken,
) -> Response {
    enum Part {
        Event(Value),
        Gate(CancellationToken, CancellationToken),
        Done,
    }

    // Empty segments still own a gate. Indexing gates by frame count loses
    // consecutive pauses that have no intervening output.
    let mut gates = gates.into_iter();
    let parts = segments
        .into_iter()
        .flat_map(move |segment| {
            let gate = gates
                .next()
                .map(|(reached, release)| Part::Gate(reached, release));
            segment.into_iter().map(Part::Event).chain(gate)
        })
        .chain(std::iter::once(Part::Done))
        .peekable();

    let body = stream::unfold(parts, move |mut parts| {
        let stopping = stopping.clone();
        async move {
            while let Some(Part::Gate(reached, release)) = parts.peek() {
                reached.cancel();
                tokio::select! {
                    biased;
                    () = stopping.cancelled() => return None,
                    () = release.cancelled() => { parts.next(); }
                    () = tokio::time::sleep(Duration::from_secs(30)) => {
                        return Some((Ok(Bytes::from_static(b": keep-alive\n\n")), parts));
                    }
                }
            }
            let frame = match parts.next()? {
                Part::Event(event) => Bytes::from(format!("data: {event}\n\n")),
                Part::Done => Bytes::from_static(b"data: [DONE]\n\n"),
                Part::Gate(..) => unreachable!("all pending gates were consumed"),
            };
            Some((Ok::<_, std::io::Error>(frame), parts))
        }
    });
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(body),
    )
        .into_response()
}

/// Emits one frame per event, spaced by `step_millis`, after `initial_delay_ms`.
///
/// Each frame waits an absolute offset from the response start, so the observed
/// pacing is the enforced delay rather than an artifact of the SSE transport.
/// Cancelling the fixture stops the stream.
pub(crate) fn paced_events_reply(
    initial_delay_ms: u64,
    step_millis: u64,
    events: Vec<Value>,
    stopping: CancellationToken,
) -> Response {
    let mut frames: Vec<(u64, Bytes)> = Vec::with_capacity(events.len() + 1);
    let mut offset = initial_delay_ms;
    for event in events {
        frames.push((offset, Bytes::from(format!("data: {event}\n\n"))));
        offset = offset.saturating_add(step_millis);
    }
    frames.push((offset, Bytes::from_static(b"data: [DONE]\n\n")));
    let body = stream::unfold(
        (0usize, std::time::Instant::now()),
        move |(index, started)| {
            let stopping = stopping.clone();
            let frame = frames.get(index).cloned();
            async move {
                let (offset_ms, bytes) = frame?;
                tokio::select! {
                    () = tokio::time::sleep_until((started + Duration::from_millis(offset_ms)).into()) => {},
                    () = stopping.cancelled() => return None,
                }
                Some((Ok::<_, std::io::Error>(bytes), (index + 1, started)))
            }
        },
    );
    (
        [(header::CONTENT_TYPE, "text/event-stream")],
        Body::from_stream(body),
    )
        .into_response()
}
