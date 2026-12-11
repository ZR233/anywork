use anyhow::{Context, Result, ensure};
use pl_studio_runtime::history::{
    HISTORY_PROTOCOL_VERSION, HistoryDemand, HistoryEntityState, HistoryEventsQuery,
    decode_event_envelope,
};
use pl_studio_runtime::{ChatAtomKind, StudioRuntime, ThreadTextChannel, Turn};

const READ_ROWS: u32 = 128;
const READ_BYTES: u32 = 1024 * 1024;

fn demand() -> HistoryDemand {
    HistoryDemand {
        max_rows: READ_ROWS,
        max_bytes: READ_BYTES,
    }
}

/// Reads the canonical Final text from immutable History, in History order.
pub(super) async fn final_text(runtime: &StudioRuntime, turn: &Turn) -> Result<String> {
    let reader = runtime
        .sessions()
        .open_history_reader(&turn.thread_id, HISTORY_PROTOCOL_VERSION)
        .await?;
    let result = async {
        let (cut, _) = reader.capture_position().await?;
        let mut parts = Vec::new();
        let mut cursor = None;
        loop {
            let page = reader
                .events_page(
                    HistoryEventsQuery::Turn {
                        turn_id: turn.id.clone(),
                    },
                    Some(cut.clone()),
                    cursor.clone(),
                    demand(),
                )
                .await?;
            for detail in &page.entries {
                if detail.original.is_none()
                    || detail.payload_schema != pl_studio_runtime::history::EVENT_SCHEMA
                {
                    continue;
                }
                let envelope = decode_event_envelope(detail)?;
                let head = &envelope.meta;
                if head.entity_kind != ChatAtomKind::Text
                    || head.text_channel != Some(ThreadTextChannel::Final)
                    || !matches!(head.state, HistoryEntityState::KnownTerminal { .. })
                {
                    continue;
                }
                let text = match envelope.fields.get("text") {
                    Some(serde_json::Value::String(text)) => text.clone(),
                    Some(reference) => {
                        let reference: pl_studio_storage::resource_store::ResourceReference =
                            serde_json::from_value(reference.clone())?;
                        let mut text = String::new();
                        let mut offset = 0;
                        loop {
                            let window = runtime
                                .read_resource_window(
                                    &turn.thread_id,
                                    reference.id(),
                                    offset,
                                    64 * 1024,
                                )
                                .await?;
                            ensure!(
                                window.offset == offset
                                    && window.total_bytes == reference.byte_len(),
                                "canonical Final resource window differs from its reference"
                            );
                            let part = window
                                .text
                                .context("canonical Final resource is not UTF-8")?;
                            text.push_str(&part);
                            if window.eof {
                                break;
                            }
                            ensure!(
                                !part.is_empty(),
                                "canonical Final resource window did not advance"
                            );
                            offset += part.len() as u64;
                        }
                        text
                    }
                    None if head.content_present == Some(false) => continue,
                    None => anyhow::bail!("canonical Final omitted its text"),
                };
                parts.push(text);
            }
            let Some(next) = page.next else {
                break;
            };
            ensure!(
                cursor.as_deref() != Some(next.as_str()),
                "History event cursor did not advance"
            );
            cursor = Some(next);
        }
        Ok(parts.join("\n"))
    }
    .await;
    reader.close().await;
    result
}
