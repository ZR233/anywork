//! Bounded Native text windows over the existing immutable History reader.

use anyhow::{Context, Result, ensure};
use pl_studio_session::prompt_input::SessionReferenceCut;
use pl_studio_storage::{
    history::{
        EVENT_SCHEMA, HistoryDemand, HistoryEventKind, HistoryEventsQuery, HistoryReader,
        HistoryTimelineRole, decode_event_envelope,
    },
    resource_store::FileResourceStore,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::{Operation, Reader, turn::ActiveGrants};
use crate::{ChatSourceId, ThreadTextChannel};

const MAX_SCANS: usize = 32;
const MAX_HITS: usize = 8;
const LIST_PAGE_SIZE: usize = 16;
const MAX_CURSORS: usize = 128;
const SEARCH_BYTES: usize = 8 * 1024;
const READ_BYTES: usize = 16 * 1024;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ListArgs {
    cursor: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SearchArgs {
    query: String,
    thread_id: Option<String>,
    cursor: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ReadArgs {
    thread_id: String,
    hit: Option<String>,
    cursor: Option<String>,
}

#[derive(Clone, Default)]
struct Position {
    before: Option<u64>,
    offset: u64,
}

#[derive(Clone, Default)]
struct SearchPosition {
    source: usize,
    position: Position,
    overlap: String,
}

#[derive(Clone)]
enum Continuation {
    List {
        next: usize,
    },
    Search {
        query: String,
        thread: Option<String>,
        position: SearchPosition,
    },
    Match {
        thread: String,
        position: Position,
    },
    Read {
        thread: String,
        position: Position,
    },
}

pub(super) struct Ticket {
    id: String,
    turn: String,
    scope: String,
    continuation: Continuation,
}

pub(super) struct Page<'a> {
    pub value: Value,
    pub cuts: Vec<&'a SessionReferenceCut>,
}

impl Reader {
    fn issue(&self, grant: &ActiveGrants, scope: &str, continuation: Continuation) -> String {
        let ticket = Ticket {
            id: pl_studio_protocol::new_id("ref"),
            turn: grant.turn_id.clone(),
            scope: scope.to_owned(),
            continuation,
        };
        let id = ticket.id.clone();
        let mut tickets = self
            .cursors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tickets.retain(|entry| entry.turn == grant.turn_id && entry.scope == scope);
        if tickets.len() >= MAX_CURSORS {
            tickets.pop_front();
        }
        tickets.push_back(ticket);
        id
    }

    fn continuation(&self, token: &str, grant: &ActiveGrants, scope: &str) -> Result<Continuation> {
        self.cursors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|entry| entry.id == token && entry.turn == grant.turn_id && entry.scope == scope)
            .map(|entry| entry.continuation.clone())
            .context("invalid or expired session reference cursor")
    }

    pub(super) async fn run_authorized<'a>(
        &self,
        operation: Operation,
        input: &str,
        grant: &'a ActiveGrants,
        cancel: &CancellationToken,
    ) -> Result<Page<'a>> {
        ensure_live(cancel)?;
        let scope = grant.revision.to_string();
        match operation {
            Operation::List => {
                let args: ListArgs = serde_json::from_str(input)?;
                let start = match args.cursor {
                    None => 0,
                    Some(token) => match self.continuation(&token, grant, &scope)? {
                        Continuation::List { next } => next,
                        _ => anyhow::bail!("cursor belongs to another reference query"),
                    },
                };
                let end = (start + LIST_PAGE_SIZE).min(grant.cuts.len());
                let cuts = grant.cuts[start..end].iter().collect::<Vec<_>>();
                let references = cuts
                    .iter()
                    .map(|cut| model_reference(cut))
                    .collect::<Vec<_>>();
                let cursor = (end < grant.cuts.len())
                    .then(|| self.issue(grant, &scope, Continuation::List { next: end }));
                Ok(Page {
                    value: json!({"references": references, "complete": cursor.is_none(), "cursor": cursor}),
                    cuts,
                })
            }
            Operation::Search => {
                self.search(serde_json::from_str(input)?, grant, &scope, cancel)
                    .await
            }
            Operation::Read => {
                self.read(serde_json::from_str(input)?, grant, &scope, cancel)
                    .await
            }
        }
    }

    async fn search<'a>(
        &self,
        args: SearchArgs,
        grant: &'a ActiveGrants,
        scope: &str,
        cancel: &CancellationToken,
    ) -> Result<Page<'a>> {
        ensure!(
            !args.query.trim().is_empty() && args.query.chars().count() <= 200,
            "query must contain 1 to 200 characters"
        );
        let sources = if let Some(thread) = &args.thread_id {
            vec![permitted(grant, thread)?]
        } else {
            grant.cuts.iter().collect()
        };
        let mut scan = match &args.cursor {
            None => SearchPosition::default(),
            Some(token) => match self.continuation(token, grant, scope)? {
                Continuation::Search {
                    query,
                    thread,
                    position,
                } if query == args.query && thread == args.thread_id => position,
                _ => anyhow::bail!("cursor belongs to another reference query"),
            },
        };
        let needle = fold(&args.query);
        let mut hits = Vec::new();
        let mut budget = MAX_SCANS;
        let mut consulted = Vec::new();
        while let Some(cut) = sources
            .get(scan.source)
            .filter(|_| budget > 0 && hits.len() < MAX_HITS)
        {
            let (reader, files) = self.open(cut, cancel).await?;
            let result = async {
                while budget > 0 && hits.len() < MAX_HITS {
                    ensure_live(cancel)?;
                    budget -= 1;
                    let Some(row) =
                        cancellable_row(&reader, cut, &scan.position, &files, SEARCH_BYTES, cancel)
                            .await?
                    else {
                        return Ok::<_, anyhow::Error>(true);
                    };
                    let mut found = false;
                    if let Some(part) = row.body {
                        let search_start = part.start.saturating_sub(scan.overlap.len() as u64);
                        scan.overlap.push_str(&part.text);
                        if let Some((hit_offset, snippet)) = snippet(&scan.overlap, &needle) {
                            let position = Position {
                                before: Some(row.seq.saturating_add(1)),
                                offset: (search_start + hit_offset as u64).saturating_sub(320),
                            };
                            let hit = self.issue(
                                grant,
                                scope,
                                Continuation::Match {
                                    thread: cut.reference.thread_id.clone(),
                                    position,
                                },
                            );
                            hits.push(json!({
                                "reference": model_reference(cut), "messageId": row.event_id,
                                "role": part.role, "snippet": snippet, "hit": hit,
                            }));
                            found = true;
                        }
                        if !found && let Some(next) = part.next {
                            retain_overlap(
                                &mut scan.overlap,
                                needle.chars().count().saturating_sub(1) + 80,
                            );
                            scan.position = Position {
                                before: Some(row.seq.saturating_add(1)),
                                offset: next,
                            };
                            continue;
                        }
                    }
                    scan.overlap.clear();
                    if !row.more {
                        return Ok(true);
                    }
                    scan.position = Position {
                        before: Some(row.seq),
                        offset: 0,
                    };
                }
                Ok(false)
            }
            .await;
            reader.close().await;
            ensure_live(cancel)?;
            let source_done =
                result.map_err(|_| anyhow::anyhow!("referenced session history is unavailable"))?;
            consulted.push(*cut);
            if source_done {
                scan = SearchPosition {
                    source: scan.source + 1,
                    ..Default::default()
                };
            }
        }
        ensure_live(cancel)?;
        let complete = scan.source == sources.len();
        let cursor = (!complete).then(|| {
            self.issue(
                grant,
                scope,
                Continuation::Search {
                    query: args.query,
                    thread: args.thread_id,
                    position: scan,
                },
            )
        });
        Ok(Page {
            value: json!({"matches": hits, "complete": complete, "cursor": cursor}),
            cuts: consulted,
        })
    }

    async fn read<'a>(
        &self,
        args: ReadArgs,
        grant: &'a ActiveGrants,
        scope: &str,
        cancel: &CancellationToken,
    ) -> Result<Page<'a>> {
        let cut = permitted(grant, &args.thread_id)?;
        let mut position = match (args.hit, args.cursor) {
            (None, None) => Position::default(),
            (Some(hit), None) => match self.continuation(&hit, grant, scope)? {
                Continuation::Match { thread, position } if thread == args.thread_id => position,
                _ => anyhow::bail!("hit belongs to another reference"),
            },
            (None, Some(cursor)) => match self.continuation(&cursor, grant, scope)? {
                Continuation::Read { thread, position } if thread == args.thread_id => position,
                _ => anyhow::bail!("cursor belongs to another reference read"),
            },
            _ => anyhow::bail!("select a hit or a read cursor, not both"),
        };
        let (reader, files) = self.open(cut, cancel).await?;
        let result = async {
            for _ in 0..MAX_SCANS {
                ensure_live(cancel)?;
                let Some(row) =
                    cancellable_row(&reader, cut, &position, &files, READ_BYTES, cancel).await?
                else {
                    return Ok::<_, anyhow::Error>((None, None));
                };
                if let Some(part) = row.body {
                    let message = json!({
                        "messageId": row.event_id, "role": part.role, "text": part.text,
                        "offset": part.start, "messageComplete": part.next.is_none()
                    });
                    let next = part
                        .next
                        .map(|offset| Position {
                            before: Some(row.seq.saturating_add(1)),
                            offset,
                        })
                        .or_else(|| {
                            row.more.then_some(Position {
                                before: Some(row.seq),
                                offset: 0,
                            })
                        });
                    return Ok((Some(message), next));
                }
                if !row.more {
                    return Ok((None, None));
                }
                position = Position {
                    before: Some(row.seq),
                    offset: 0,
                };
            }
            Ok((None, Some(position)))
        }
        .await;
        reader.close().await;
        ensure_live(cancel)?;
        let (message, next) =
            result.map_err(|_| anyhow::anyhow!("referenced session history is unavailable"))?;
        let cursor = next.map(|position| {
            self.issue(
                grant,
                scope,
                Continuation::Read {
                    thread: args.thread_id,
                    position,
                },
            )
        });
        Ok(Page {
            value: json!({
                "reference": model_reference(cut), "messages": message.into_iter().collect::<Vec<_>>(),
                "complete": cursor.is_none(), "cursor": cursor,
            }),
            cuts: vec![cut],
        })
    }

    async fn open(
        &self,
        cut: &SessionReferenceCut,
        cancel: &CancellationToken,
    ) -> Result<(HistoryReader, FileResourceStore)> {
        self.host
            .revalidate_roots(&self.root, self.acp.is_some(), &[cut])?;
        let unavailable = |_| anyhow::anyhow!("referenced session history is unavailable");
        let files = self
            .host
            .store
            .product()
            .session_resources(&cut.reference.thread_id)
            .map_err(unavailable)?;
        let reader = tokio::select! {
            biased;
            () = cancel.cancelled() => anyhow::bail!("reference read cancelled"),
            reader = self.host.store.open_history_reader(&cut.reference.thread_id) => reader.map_err(unavailable)?,
        };
        if reader.database_id() != cut.database_id {
            reader.close().await;
            anyhow::bail!("referenced session history changed");
        }
        Ok((reader, files))
    }
}

fn model_reference(cut: &SessionReferenceCut) -> Value {
    let reference = &cut.reference;
    let title = &reference.title[..reference.title.floor_char_boundary(512)];
    json!({"threadId": reference.thread_id, "title": title, "workspaceId": reference.workspace_id})
}

fn permitted<'a>(grant: &'a ActiveGrants, thread: &str) -> Result<&'a SessionReferenceCut> {
    grant
        .cuts
        .iter()
        .find(|cut| cut.reference.thread_id == thread)
        .context("session is not a reference in the current Turn")
}

fn ensure_live(cancel: &CancellationToken) -> Result<()> {
    ensure!(!cancel.is_cancelled(), "reference read cancelled");
    Ok(())
}

struct Row {
    seq: u64,
    event_id: String,
    more: bool,
    body: Option<Body>,
}

struct Body {
    role: &'static str,
    text: String,
    start: u64,
    next: Option<u64>,
}

async fn cancellable_row(
    reader: &HistoryReader,
    cut: &SessionReferenceCut,
    position: &Position,
    files: &FileResourceStore,
    bytes: usize,
    cancel: &CancellationToken,
) -> Result<Option<Row>> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => anyhow::bail!("reference read cancelled"),
        row = next_row(reader, cut, position, files, bytes) => row,
    }
}

async fn next_row(
    reader: &HistoryReader,
    cut: &SessionReferenceCut,
    position: &Position,
    files: &FileResourceStore,
    bytes: usize,
) -> Result<Option<Row>> {
    let (_, mut rows, more) = reader
        .events_window(
            HistoryEventsQuery::TextOriginals,
            Some(cut.through),
            position.before,
            false,
            HistoryDemand {
                max_rows: 1,
                max_bytes: 1024 * 1024,
            },
        )
        .await?;
    let Some(event) = rows.pop() else {
        ensure!(!more, "history row exceeds reference budget");
        return Ok(None);
    };
    let mut row = Row {
        seq: event.seq,
        event_id: event.event_id.clone(),
        more,
        body: None,
    };
    if event.payload_schema != EVENT_SCHEMA || event.timeline_role == HistoryTimelineRole::Hidden {
        return Ok(Some(row));
    }
    let envelope = decode_event_envelope(&event)?;
    if envelope.item_type != "text" {
        return Ok(Some(row));
    }
    let role = match envelope.meta.text_channel {
        Some(ThreadTextChannel::User)
            if event.kind == HistoryEventKind::InputAccepted
                && matches!(event.source, Some(ChatSourceId::Input { .. })) =>
        {
            "user"
        }
        Some(ThreadTextChannel::Commentary | ThreadTextChannel::Final) => "assistant",
        _ => return Ok(Some(row)),
    };
    let Some(value) = envelope.fields.get("text").filter(|value| !value.is_null()) else {
        return Ok(Some(row));
    };
    let (start, text, eof) = if let Some(text) = value.as_str() {
        let start = text.floor_char_boundary(position.offset.min(text.len() as u64) as usize);
        let end = text.floor_char_boundary((start + bytes).min(text.len()));
        (start as u64, text[start..end].to_owned(), end == text.len())
    } else {
        // Only a `text` slot of a vetted visible original can reach this resource path.
        // There is no model-provided resource ID or access to attachment or receipt slots.
        let reference = serde_json::from_value(value.clone())?;
        let part = files.read_range(&reference, position.offset, bytes).await?;
        (
            part.offset,
            part.text.context("conversation text is not UTF-8")?,
            part.eof,
        )
    };
    if !text.is_empty() {
        row.body = Some(Body {
            role,
            start,
            next: (!eof).then_some(start + text.len() as u64),
            text,
        });
    }
    Ok(Some(row))
}

fn retain_overlap(text: &mut String, chars: usize) {
    let start = if chars == 0 {
        text.len()
    } else {
        text.char_indices()
            .rev()
            .nth(chars - 1)
            .map_or(0, |(start, _)| start)
    };
    text.drain(..start);
}

fn fold(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

fn snippet(text: &str, needle: &str) -> Option<(usize, String)> {
    // Fold only for matching. A folded code point can expand (e.g. İ), so use
    // original character boundaries for both the snippet and the hit position.
    let mut folded = String::with_capacity(text.len());
    let mut boundaries = Vec::new();
    for (original, character) in text.char_indices() {
        boundaries.push((folded.len(), original));
        folded.extend(character.to_lowercase());
    }
    boundaries.push((folded.len(), text.len()));
    let found = folded.find(needle)?;
    let start_index = boundaries.partition_point(|&(offset, _)| offset <= found) - 1;
    let offset = boundaries[start_index].1;
    let end_index = boundaries.partition_point(|&(offset, _)| offset < found + needle.len());
    let end = boundaries[end_index].1;
    let start = text[..offset]
        .char_indices()
        .rev()
        .nth(79)
        .map_or(0, |(start, _)| start);
    let after = text[end..]
        .char_indices()
        .nth(120)
        .map_or(text.len(), |(n, _)| end + n);
    Some((offset, text[start..after].to_owned()))
}

#[cfg(test)]
mod tests {
    use super::{fold, retain_overlap, snippet};

    #[test]
    fn folded_match_keeps_original_offsets_and_case_across_utf8_windows() {
        let needle = fold("i\u{307}审批Mix");
        let mut text = format!("{}前文İ审", "填".repeat(3000));
        assert!(snippet(&text, &needle).is_none());
        retain_overlap(&mut text, needle.chars().count() + 80);
        let original_offset = text.find('İ').unwrap();
        text.push_str("批MIX后的正文");
        let (offset, context) = snippet(&text, &needle).unwrap();
        assert_eq!(offset, original_offset);
        assert!(context.ends_with("前文İ审批MIX后的正文"), "{context}");

        // A match that starts inside the expansion still names the full
        // original character; it cannot slice a UTF-8 code point in half.
        assert_eq!(snippet("İ中文", "\u{307}中"), Some((0, "İ中文".into())));
    }
}
