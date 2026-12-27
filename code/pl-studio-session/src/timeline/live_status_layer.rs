//! Pure RAM Live Status state machine (`Idle` / `Working` / `StreamingText` / `Compacting` / `Reconnecting` / `Stopping`).
//!
//! Never reads SQLite. Reuses `HistoryTimelineRole` semantics:
//! - `Hidden` controls lifecycle (`TurnStarted` -> `Working`, `TurnEnded`/`RunEnded` -> `Idle`).
//! - `Work` and ephemeral reasoning/tool progress accumulate in the current `Working` container.
//! - `Boundary` and ephemeral display transitions (`TextStream*`, `CompactionStarted`,
//!   `ModelRecovery`, `Stopping`) immediately switch phase and reset the working container,
//!   naturally segmenting work groups in sync with `TimelineDataLayer`.

use std::{
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use any_agent::model::{
    AggregateChannel, ModelRecoveryPhase, ModelRecoveryStatus, ObservedPartIdentity,
    ObservedPartKind, ToolProgress,
};
use any_agent::thread::{CoreLiveEvent, ExecutionPhase, ThreadLifecycle, ThreadSnapshot};

use crate::history::{HistoryEventKind, HistoryEventRecord, HistoryTimelineRole};

use super::member_decoder::{decode_work_group_member, merge_work_group_member};
use super::models::{LiveStatusPhase, LiveStatusSnapshot, WorkGroupMember};
use crate::history::public_event;

pub const STREAMING_TEXT_COALESCE_INTERVAL: Duration = Duration::from_millis(16);
const REASONING_PREVIEW_LIMIT: usize = 240;
const TOOL_PROGRESS_TAIL_BYTES: usize = 2048;

#[derive(Debug, Clone)]
struct LiveReasoningBuffer {
    attempt_id: String,
    item_id: String,
    work_item_id: String,
    summary_text: String,
    body_text: String,
    started_at_ms: i64,
    settled: bool,
}

impl LiveReasoningBuffer {
    fn preview(&self) -> Option<String> {
        latest_reasoning_summary_preview(&self.summary_text)
            .or_else(|| latest_reasoning_summary_preview(&self.body_text))
    }
}

#[derive(Debug, Default)]
struct State {
    revision: u64,
    phase: Option<LiveStatusPhase>,
    // Published phases share the unmodified prefix with the next revision.
    working_items: imbl::Vector<WorkGroupMember>,
    positions: std::collections::HashMap<String, usize>,
    reasoning_preview: Option<String>,
    reasoning_buffers: Vec<LiveReasoningBuffer>,
    reasoning_dirty: bool,
    working_started_at_ms: Option<i64>,
    waiting_api_attempt_id: Option<String>,
    waiting_api_started_at_ms: Option<i64>,
    stream_text: String,
    stream_attempt_id: Option<String>,
    stream_item_id: Option<String>,
    stream_started_at_ms: Option<i64>,
    stream_dirty: bool,
    model_generation: u32,
    coalesce_deadline: Option<tokio::time::Instant>,
    turn_active: bool,
    execution: Option<any_agent::thread::ActiveExecution>,
    owner_activity_observed: bool,
    ended_executions: std::collections::VecDeque<String>,
    stopped_turns: std::collections::VecDeque<String>,
    // A question boundary clears the working container before its Program completes.
}

impl State {
    fn current_phase(&self) -> &LiveStatusPhase {
        self.phase.as_ref().unwrap_or(&LiveStatusPhase::Idle)
    }

    fn snapshot(&self) -> LiveStatusSnapshot {
        LiveStatusSnapshot {
            revision: self.revision,
            phase: self.current_phase().clone(),
        }
    }

    fn arm_coalesce_deadline(&mut self) {
        if self.coalesce_deadline.is_none() {
            self.coalesce_deadline =
                Some(tokio::time::Instant::now() + STREAMING_TEXT_COALESCE_INTERVAL);
        }
    }

    fn sync_coalesce_deadline(&mut self) {
        if !self.stream_dirty && !self.reasoning_dirty {
            self.coalesce_deadline = None;
        }
    }

    fn clear_working_container(&mut self) {
        self.working_items.clear();
        self.positions.clear();
        self.reasoning_preview = None;
        self.reasoning_buffers.clear();
        self.reasoning_dirty = false;
        self.working_started_at_ms = None;
        self.waiting_api_attempt_id = None;
        self.waiting_api_started_at_ms = None;
        self.sync_coalesce_deadline();
    }

    fn clear_stream_buffer(&mut self) {
        self.stream_text.clear();
        self.stream_attempt_id = None;
        self.stream_item_id = None;
        self.stream_started_at_ms = None;
        self.stream_dirty = false;
        self.sync_coalesce_deadline();
    }

    fn enter_working(&mut self, now_ms: i64) {
        if self.working_started_at_ms.is_none() {
            self.working_started_at_ms = Some(now_ms);
        }
        self.phase = Some(LiveStatusPhase::Working {
            items: self.working_items.clone(),
            waiting_for_event: self
                .execution
                .as_ref()
                .is_some_and(|run| run.phase == ExecutionPhase::Waiting),
            reasoning_preview: self.reasoning_preview.clone(),
            started_at_ms: self.working_started_at_ms,
            waiting_api_started_at_ms: self.waiting_api_started_at_ms,
        });
    }

    fn enter_fresh_working(&mut self, now_ms: i64) {
        self.clear_working_container();
        self.enter_working(now_ms);
    }

    fn stopping(&self) -> bool {
        self.execution
            .as_ref()
            .is_some_and(|run| run.phase == ExecutionPhase::Stopping)
    }

    fn enter_stopping(&mut self, now_ms: i64) {
        self.clear_working_container();
        self.clear_stream_buffer();
        self.model_generation = 0;
        let started = match self.phase {
            Some(LiveStatusPhase::Stopping { started_at_ms }) => started_at_ms.or(Some(now_ms)),
            _ => Some(now_ms),
        };
        self.phase = Some(LiveStatusPhase::Stopping {
            started_at_ms: started,
        });
    }

    fn enter_idle(&mut self) {
        self.phase = Some(LiveStatusPhase::Idle);
        self.clear_working_container();
        self.clear_stream_buffer();
        self.model_generation = 0;
        self.turn_active = false;
    }

    fn record_execution_ended(&mut self, run: any_agent::thread::ActiveExecution) {
        if run.phase == ExecutionPhase::Stopping
            && let Some(turn_id) = run.turn_id
        {
            self.stopped_turns.push_back(turn_id);
            if self.stopped_turns.len() > 32 {
                self.stopped_turns.pop_front();
            }
        }
        self.ended_executions.push_back(run.id);
        if self.ended_executions.len() > 32 {
            self.ended_executions.pop_front();
        }
    }

    fn apply_execution_ended(&mut self, execution_id: &str) -> bool {
        if !self
            .execution
            .as_ref()
            .is_some_and(|run| run.id == execution_id)
        {
            return false;
        }
        let run = self.execution.take().expect("matched live execution");
        self.record_execution_ended(run);
        self.enter_idle();
        true
    }

    fn apply_run_activity(
        &mut self,
        exec: &any_agent::thread::ActiveExecution,
        now_ms: i64,
    ) -> bool {
        self.owner_activity_observed = true;
        if self.ended_executions.contains(&exec.id) {
            return false;
        }
        let same = self
            .execution
            .as_ref()
            .is_some_and(|current| current.id == exec.id);
        if same && self.stopping() && exec.phase != ExecutionPhase::Stopping {
            return false;
        }
        let already_stopping = same && self.stopping();
        if !same && let Some(previous) = self.execution.take() {
            self.record_execution_ended(previous);
            self.clear_stream_buffer();
            self.clear_working_container();
            self.model_generation = 0;
        }
        self.execution = Some(exec.clone());
        if exec.phase == ExecutionPhase::Stopping {
            self.turn_active = true;
            if already_stopping {
                return false;
            }
            self.enter_stopping(now_ms);
            true
        } else if exec.phase == ExecutionPhase::AwaitingStorage {
            // Storage-paused execution must not enter or restart `Working` ("思考中").
            if matches!(self.current_phase(), LiveStatusPhase::Idle) && !self.turn_active {
                return false;
            }
            self.enter_idle();
            true
        } else if !same || matches!(self.current_phase(), LiveStatusPhase::Idle) {
            self.turn_active = true;
            self.clear_stream_buffer();
            self.enter_fresh_working(now_ms);
            true
        } else {
            self.turn_active = true;
            if let Some(LiveStatusPhase::Working {
                waiting_for_event, ..
            }) = &mut self.phase
            {
                let waiting = exec.phase == ExecutionPhase::Waiting;
                if *waiting_for_event != waiting {
                    *waiting_for_event = waiting;
                    return true;
                }
            }
            false
        }
    }

    fn apply_model_recovery(
        &mut self,
        attempt_id: &str,
        status: &ModelRecoveryStatus,
        now_ms: i64,
    ) -> bool {
        match status.phase {
            ModelRecoveryPhase::Repairing
            | ModelRecoveryPhase::Waiting
            | ModelRecoveryPhase::Retrying => {
                let prev_started = match &self.phase {
                    Some(LiveStatusPhase::Reconnecting { started_at_ms, .. }) => *started_at_ms,
                    _ => None,
                };
                let next_phase = LiveStatusPhase::Reconnecting {
                    attempt_id: attempt_id.to_owned(),
                    message: status.message.clone().unwrap_or_default(),
                    retry_after_ms: status.retry_after_ms,
                    attempt: status.retry,
                    max_attempts: status.max_retries,
                    transport: status.transport.clone(),
                    fallback_transport: status.fallback_transport.clone(),
                    reason_kind: status.reason_kind.map(|kind| kind.as_str().to_owned()),
                    started_at_ms: status.started_at_ms.or(prev_started).or(Some(now_ms)),
                };
                if self.phase.as_ref() == Some(&next_phase) {
                    return false;
                }
                self.clear_stream_buffer();
                self.clear_working_container();
                self.phase = Some(next_phase);
                true
            }
            ModelRecoveryPhase::Recovered
            | ModelRecoveryPhase::Exhausted
            | ModelRecoveryPhase::Failed
            | ModelRecoveryPhase::Cancelled => {
                self.clear_stream_buffer();
                if self.turn_active {
                    self.enter_fresh_working(now_ms);
                } else {
                    self.enter_idle();
                }
                true
            }
        }
    }

    fn clear_reconnecting(&mut self, now_ms: i64) -> bool {
        if matches!(self.phase, Some(LiveStatusPhase::Reconnecting { .. })) {
            if self.turn_active {
                self.enter_fresh_working(now_ms);
            } else {
                self.enter_idle();
            }
            return true;
        }
        false
    }

    fn apply_tool_progress_entry(
        &mut self,
        call_id: &str,
        tool_id: &str,
        progress: &ToolProgress,
        now_ms: i64,
    ) -> bool {
        if !matches!(self.phase, Some(LiveStatusPhase::Working { .. })) {
            return false;
        }
        let tail = tool_progress_tail(progress);
        let observed_execution = progress.execution();
        let index = self.working_items.iter().position(|member| {
            matches!(member, WorkGroupMember::ToolCall { call_id: existing, .. } if existing == call_id)
        });
        let mut changed = false;
        if let Some(WorkGroupMember::ToolCall {
            result_preview,
            execution,
            ..
        }) = index.and_then(|index| self.working_items.get_mut(index))
        {
            if execution.is_none()
                && let Some(observed_execution) = observed_execution
            {
                *execution = Some(Box::new(observed_execution.clone()));
                changed = true;
            }
            if let Some(tail) = tail
                && result_preview.as_deref() != Some(tail.as_str())
            {
                *result_preview = Some(tail);
                changed = true;
            }
        } else {
            self.push_member(WorkGroupMember::ToolCall {
                id: format!("call:{call_id}"),
                seq: 0,
                call_id: call_id.to_owned(),
                turn_id: None,
                tool_name: tool_id.to_owned(),
                presentation_contract: None,
                execution: observed_execution.cloned().map(Box::new),
                status: "running".into(),
                summary: tool_id.to_owned(),
                arguments: None,
                result_preview: tail,
                payload_json: String::new(),
                wait_json: None,
                started_at_ms: Some(now_ms),
                finished_at_ms: None,
            });
            changed = true;
        }
        if changed {
            self.enter_working(now_ms);
        }
        changed
    }

    fn apply_reasoning_content(
        &mut self,
        attempt_id: &str,
        item_id: &str,
        text: &str,
        replace: bool,
        is_summary: bool,
        now_ms: i64,
    ) -> (bool, bool) {
        let idx = if let Some(existing_idx) = self
            .reasoning_buffers
            .iter()
            .position(|b| b.attempt_id == attempt_id && b.item_id == item_id && !b.settled)
        {
            existing_idx
        } else {
            let work_item_id = format!("reasoning:{attempt_id}:{item_id}");
            self.reasoning_buffers.push(LiveReasoningBuffer {
                attempt_id: attempt_id.to_owned(),
                item_id: item_id.to_owned(),
                work_item_id,
                summary_text: String::new(),
                body_text: String::new(),
                started_at_ms: now_ms,
                settled: false,
            });
            self.reasoning_buffers.len() - 1
        };

        let (content_changed, work_item_id, started_at_ms, body_text, summary_preview) = {
            let buf = &mut self.reasoning_buffers[idx];
            let target = if is_summary {
                &mut buf.summary_text
            } else {
                &mut buf.body_text
            };
            let content_changed = if replace {
                if *target != text {
                    *target = text.to_owned();
                    true
                } else {
                    false
                }
            } else if !text.is_empty() {
                target.push_str(text);
                true
            } else {
                false
            };
            (
                content_changed,
                buf.work_item_id.clone(),
                buf.started_at_ms,
                buf.body_text.clone(),
                buf.preview(),
            )
        };

        if !content_changed && replace {
            return (false, false);
        }

        if let Some(active_preview) = self.latest_active_reasoning_preview() {
            self.reasoning_preview = Some(active_preview);
        }
        self.turn_active = true;

        self.upsert_work_member(WorkGroupMember::Reasoning {
            id: work_item_id,
            seq: 0,
            text: body_text,
            summary: summary_preview.unwrap_or_default(),
            content_ref: None,
            payload_json: "{}".into(),
            outcome: "running".into(),
            started_at_ms: Some(started_at_ms),
            finished_at_ms: None,
        });

        if !matches!(self.phase, Some(LiveStatusPhase::Working { .. })) {
            self.reasoning_dirty = false;
            self.sync_coalesce_deadline();
            self.enter_working(now_ms);
            (true, true)
        } else {
            self.reasoning_dirty = true;
            self.arm_coalesce_deadline();
            (true, false)
        }
    }

    fn push_member(&mut self, member: WorkGroupMember) {
        self.positions
            .insert(member.id().to_owned(), self.working_items.len());
        self.working_items.push_back(member);
    }

    fn upsert_work_member(&mut self, member: WorkGroupMember) {
        if let Some(&index) = self.positions.get(member.id()) {
            merge_work_group_member(&mut self.working_items[index], member);
        } else {
            self.push_member(member);
        }
    }

    fn latest_active_reasoning_preview(&self) -> Option<String> {
        self.reasoning_buffers
            .iter()
            .rev()
            .filter(|buf| !buf.settled)
            .find_map(LiveReasoningBuffer::preview)
    }

    fn upsert_reasoning_completed(&mut self, mut decoded: WorkGroupMember, now_ms: i64) {
        let entity_id = decoded.id().to_owned();
        let prefixed_id = format!("reasoning:{entity_id}");
        let idx = self
            .working_items
            .iter()
            .position(|item| {
                matches!(
                    item,
                    WorkGroupMember::Reasoning { id, .. }
                        if id == &entity_id || id == &prefixed_id
                )
            })
            .or_else(|| {
                self.working_items.iter().position(|item| {
                    matches!(
                        item,
                        WorkGroupMember::Reasoning {
                            outcome,
                            finished_at_ms,
                            ..
                        } if outcome == "running" && finished_at_ms.is_none()
                    )
                })
            });

        if let Some(idx) = idx {
            let (old_id, old_started) = match &self.working_items[idx] {
                WorkGroupMember::Reasoning {
                    id, started_at_ms, ..
                } => (id.clone(), *started_at_ms),
                _ => unreachable!(),
            };
            if let WorkGroupMember::Reasoning {
                started_at_ms,
                finished_at_ms,
                ..
            } = &mut decoded
            {
                if started_at_ms.is_none() {
                    *started_at_ms = old_started.or(Some(now_ms));
                }
                if finished_at_ms.is_none() {
                    *finished_at_ms = Some(now_ms);
                }
            }
            self.reasoning_buffers
                .retain(|buf| buf.work_item_id != old_id);
            if old_id != decoded.id() {
                self.positions.remove(&old_id);
                self.positions.insert(decoded.id().to_owned(), idx);
            }
            self.working_items[idx] = decoded.clone();
        } else {
            if let WorkGroupMember::Reasoning {
                started_at_ms,
                finished_at_ms,
                ..
            } = &mut decoded
            {
                if started_at_ms.is_none() {
                    *started_at_ms = Some(now_ms);
                }
                if finished_at_ms.is_none() {
                    *finished_at_ms = Some(now_ms);
                }
            }
            self.push_member(decoded.clone());
        }

        let completed_preview = match &decoded {
            WorkGroupMember::Reasoning { summary, text, .. } => {
                latest_reasoning_summary_preview(summary)
                    .or_else(|| latest_reasoning_summary_preview(text))
            }
            _ => None,
        };
        // A terminal item can carry no text even after streaming a useful heading.
        // Only a new preview or a work-group boundary should replace that heading.
        if let Some(preview) = self.latest_active_reasoning_preview().or(completed_preview) {
            self.reasoning_preview = Some(preview);
        }
    }
}

/// Internal pairing for feed delivery; identity never becomes a second wire
/// source or a control target.
pub(super) struct LiveStatusCut {
    pub(super) status: LiveStatusSnapshot,
    pub(super) execution_id: Option<String>,
}

#[derive(Debug, Default)]
pub struct LiveStatusDataLayer {
    state: Mutex<State>,
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Extracts the latest single-line reasoning summary preview without concatenating older
/// `**Heading**` sections or truncating from the left into broken Markdown markers.
#[must_use]
pub fn latest_reasoning_summary_preview(text: &str) -> Option<String> {
    let line = text
        .rsplit(['\n', '\r'])
        .map(str::trim)
        .find(|line| !line.is_empty() && !is_markdown_structural_noise(line))?;
    let segment = extract_latest_bold_segment(line).trim();
    if segment.is_empty() {
        return None;
    }
    if segment.chars().count() <= REASONING_PREVIEW_LIMIT {
        return Some(segment.to_owned());
    }

    let head_limit = REASONING_PREVIEW_LIMIT.saturating_sub(1);
    let head_with_ellipsis: String = segment.chars().take(head_limit).collect();
    let needs_closing_bold =
        segment.starts_with("**") && head_with_ellipsis.matches("**").count() % 2 == 1;
    if needs_closing_bold {
        let mut head: String = segment
            .chars()
            .take(REASONING_PREVIEW_LIMIT.saturating_sub(3))
            .collect();
        if head.ends_with('*') && !head.ends_with("**") {
            head.pop();
        }
        Some(format!("{head}…**"))
    } else {
        let mut head = head_with_ellipsis;
        if segment.starts_with("**") && head.ends_with('*') && !head.ends_with("**") {
            head.pop();
        }
        Some(format!("{head}…"))
    }
}

fn is_markdown_structural_noise(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return true;
    }

    for fence in ['`', '~'] {
        let count = trimmed.chars().take_while(|&ch| ch == fence).count();
        if count >= 3 {
            let rest = &trimmed[count..];
            if !rest.contains(fence) {
                return true;
            }
        }
    }

    let non_ws: String = trimmed.chars().filter(|ch| !ch.is_whitespace()).collect();
    if non_ws.chars().count() >= 3
        && let Some(first) = non_ws.chars().next()
        && matches!(first, '-' | '*' | '_')
        && non_ws.chars().all(|ch| ch == first)
    {
        return true;
    }

    let without_quotes = trimmed.trim_start_matches(['>', ' ', '\t']);
    if without_quotes.is_empty() || matches!(without_quotes, "-" | "*" | "+") {
        return true;
    }

    if let Some(prefix) = without_quotes.strip_suffix('.')
        && !prefix.is_empty()
        && prefix.chars().all(|ch| ch.is_ascii_digit())
    {
        return true;
    }

    false
}

fn has_meaningful_content(slice: &str) -> bool {
    slice.chars().any(|ch| ch != '*' && !ch.is_whitespace())
}

fn extract_latest_bold_segment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_bold = false;
    let mut saw_quad_boundary = false;
    let mut last_quad_start: Option<usize> = None;
    let mut open_positions: Vec<usize> = Vec::new();

    while i < bytes.len() {
        if bytes[i..].starts_with(b"****") {
            let candidate = i + 2;
            if has_meaningful_content(&line[candidate..]) {
                saw_quad_boundary = true;
                last_quad_start = Some(candidate);
                open_positions.push(candidate);
            }
            in_bold = true;
            i += 4;
            continue;
        }
        if bytes[i..].starts_with(b"**") {
            if !in_bold {
                in_bold = true;
                if has_meaningful_content(&line[i..]) {
                    open_positions.push(i);
                }
            } else {
                in_bold = false;
            }
            i += 2;
            continue;
        }
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    if saw_quad_boundary || open_positions.len() >= 2 {
        let start = last_quad_start
            .into_iter()
            .chain(open_positions.last().copied())
            .max()
            .unwrap_or(0);
        return &line[start..];
    }

    if let Some(&open_pos) = open_positions.last()
        && open_pos > 0
        && !line[..open_pos].ends_with(char::is_whitespace)
    {
        return &line[open_pos..];
    }

    line
}

pub fn tool_progress_tail(progress: &ToolProgress) -> Option<String> {
    let part = progress.parts().iter().rev().find(|p| !p.is_empty())?;
    let block = part.content();
    let len = block.len();
    if len == 0 {
        return None;
    }
    let start = len.saturating_sub(TOOL_PROGRESS_TAIL_BYTES);
    for offset in 0..4 {
        let candidate = start.saturating_add(offset);
        if candidate > len {
            break;
        }
        if let Some(text) = block.suffix_since(candidate) {
            let trimmed = text.trim();
            return (!trimmed.is_empty()).then(|| trimmed.to_owned());
        }
    }
    None
}

impl LiveStatusDataLayer {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn snapshot(&self) -> LiveStatusSnapshot {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot()
    }

    pub(super) fn publication_cut(&self, snapshot: LiveStatusSnapshot) -> LiveStatusCut {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        LiveStatusCut {
            // Reuse the notification's owned snapshot unless a concurrent
            // History observation has already advanced the layer.
            status: if state.revision == snapshot.revision {
                snapshot
            } else {
                state.snapshot()
            },
            execution_id: state.execution.as_ref().map(|run| run.id.clone()),
        }
    }

    /// Returns the one-shot deadline for pending coalesced text/reasoning updates, or `None`
    /// when idle (no polling timer should be armed when `None`).
    #[must_use]
    pub fn next_flush_deadline(&self) -> Option<tokio::time::Instant> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.stopping() || (!state.stream_dirty && !state.reasoning_dirty) {
            return None;
        }
        state.coalesce_deadline
    }

    /// Projects the authoritative `ThreadSnapshot` directly into the live status state machine.
    ///
    /// Replaces delta accumulation for all ephemeral live overlays (`execution`,
    /// `active_context_compaction`, `model_progress`, and `tool_progress`), making lag recovery
    /// and steady-state updates follow the exact same single path.
    pub fn update_from_snapshot(&self, snapshot: &ThreadSnapshot) -> Option<LiveStatusSnapshot> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now_ms = now_millis();
        let mut changed = false;

        match snapshot.execution.as_ref() {
            Some(exec) => {
                changed |= state.apply_run_activity(exec, now_ms);
            }
            None => {
                if let Some(run) = state.execution.take() {
                    state.owner_activity_observed = true;
                    state.record_execution_ended(run);
                    state.enter_idle();
                    changed = true;
                } else if snapshot.lifecycle == ThreadLifecycle::Closed
                    && (!matches!(state.current_phase(), LiveStatusPhase::Idle)
                        || state.turn_active
                        || state.stream_dirty
                        || state.reasoning_dirty)
                {
                    state.enter_idle();
                    changed = true;
                }
            }
        }

        if state.stopping()
            || snapshot
                .execution
                .as_ref()
                .is_some_and(|run| run.phase == ExecutionPhase::AwaitingStorage)
        {
            state.sync_coalesce_deadline();
            if changed {
                state.revision += 1;
                return Some(state.snapshot());
            }
            return None;
        }

        if let Some(compaction) = snapshot.active_context_compaction.as_ref() {
            let manual = compaction.turn_id.is_none();
            if !matches!(
                state.phase,
                Some(LiveStatusPhase::Compacting { manual: current, .. }) if current == manual
            ) {
                state.clear_working_container();
                state.clear_stream_buffer();
                state.phase = Some(LiveStatusPhase::Compacting {
                    manual,
                    started_at_ms: Some(now_ms),
                });
                changed = true;
            }
            state.sync_coalesce_deadline();
            if changed {
                state.revision += 1;
                return Some(state.snapshot());
            }
            return None;
        } else if matches!(state.phase, Some(LiveStatusPhase::Compacting { .. })) {
            if state.turn_active {
                state.enter_fresh_working(now_ms);
            } else {
                state.enter_idle();
            }
            changed = true;
        }

        let foreground_model = snapshot.model_progress.as_ref().filter(|active| {
            let Some(active_turn) = snapshot
                .execution
                .as_ref()
                .and_then(|run| run.turn_id.as_ref())
            else {
                return true;
            };
            match snapshot
                .attempts
                .iter()
                .rev()
                .find(|attempt| attempt.attempt_id == active.attempt_id)
            {
                Some(attempt) => &attempt.turn_id == active_turn,
                None => true,
            }
        });

        if let Some(active) = foreground_model {
            let attempt_id = active.attempt_id.as_str();
            let generation = active.progress.observation().generation;
            if state
                .stream_attempt_id
                .as_deref()
                .is_some_and(|id| id != attempt_id)
                || (generation != state.model_generation && state.stream_item_id.is_some())
            {
                state.clear_stream_buffer();
                state.reasoning_buffers.clear();
                state.reasoning_dirty = false;
                if state.turn_active {
                    state.enter_fresh_working(now_ms);
                } else {
                    state.enter_idle();
                }
                changed = true;
            }
            state.model_generation = generation;

            if let Some(recovery) = active.progress.observation().recovery.as_ref() {
                changed |= state.apply_model_recovery(attempt_id, recovery, now_ms);
                if matches!(state.phase, Some(LiveStatusPhase::Reconnecting { .. })) {
                    state.sync_coalesce_deadline();
                    if changed {
                        state.revision += 1;
                        return Some(state.snapshot());
                    }
                    return None;
                }
            } else {
                changed |= state.clear_reconnecting(now_ms);
            }

            let mut active_text_keys = std::collections::BTreeMap::<String, String>::new();
            let mut reasoning_parts = Vec::<(String, String, bool)>::new();
            for part in active.progress.streaming_parts() {
                match part.identity() {
                    ObservedPartIdentity::Aggregate {
                        channel: AggregateChannel::Text,
                    } => {
                        active_text_keys.insert("aggregate:text".to_owned(), part.text());
                    }
                    ObservedPartIdentity::Aggregate {
                        channel: AggregateChannel::Reasoning,
                    } => {
                        reasoning_parts.push((
                            "aggregate:reasoning".to_owned(),
                            part.text(),
                            false,
                        ));
                    }
                    ObservedPartIdentity::Provider(identity) => match identity.part {
                        ObservedPartKind::OutputText => {
                            let key = format!("{}:{}", identity.item_id, identity.content_index);
                            active_text_keys.insert(key, part.text());
                        }
                        ObservedPartKind::ReasoningText | ObservedPartKind::SummaryText => {
                            let item_id =
                                format!("{}:{}", identity.item_id, identity.content_index);
                            let is_summary = matches!(identity.part, ObservedPartKind::SummaryText);
                            reasoning_parts.push((item_id, part.text(), is_summary));
                        }
                    },
                }
            }

            let active_text_part = if let Some(existing_item) = state.stream_item_id.as_deref()
                && let Some(text) = active_text_keys.get(existing_item)
            {
                Some((existing_item.to_owned(), text.clone()))
            } else {
                active_text_keys.into_iter().next_back()
            };

            if let Some((item_id, text)) = active_text_part {
                let same_stream = state.stream_attempt_id.as_deref() == Some(attempt_id)
                    && state.stream_item_id.as_deref() == Some(item_id.as_str())
                    && matches!(state.phase, Some(LiveStatusPhase::StreamingText { .. }));
                state.turn_active = true;
                if !same_stream {
                    state.clear_working_container();
                    state.stream_attempt_id = Some(attempt_id.to_owned());
                    state.stream_item_id = Some(item_id.clone());
                    state.stream_text = text.clone();
                    state.stream_started_at_ms = Some(now_ms);
                    state.stream_dirty = false;
                    state.sync_coalesce_deadline();
                    state.phase = Some(LiveStatusPhase::StreamingText {
                        attempt_id: attempt_id.to_owned(),
                        item_id,
                        text,
                        started_at_ms: state.stream_started_at_ms,
                    });
                    changed = true;
                } else if state.stream_text != text {
                    state.stream_text = text;
                    state.stream_dirty = true;
                    state.arm_coalesce_deadline();
                }
            } else {
                // Retire the previous text before applying reasoning from this same snapshot.
                if state.stream_attempt_id.is_some() {
                    state.clear_stream_buffer();
                    if state.turn_active {
                        state.enter_fresh_working(now_ms);
                    } else {
                        state.enter_idle();
                    }
                    changed = true;
                }
                for (item_id, text, is_summary) in reasoning_parts {
                    let (updated, immediate) = state.apply_reasoning_content(
                        attempt_id, &item_id, &text, true, is_summary, now_ms,
                    );
                    if immediate {
                        changed |= updated;
                    }
                }
            }
        } else {
            changed |= state.clear_reconnecting(now_ms);
            if state.stream_attempt_id.is_some() {
                state.clear_stream_buffer();
                if state.turn_active {
                    state.enter_fresh_working(now_ms);
                } else {
                    state.enter_idle();
                }
                changed = true;
            }
        }

        let running_attempt_id = snapshot
            .execution
            .as_ref()
            .and_then(|run| run.turn_id.as_deref())
            .and_then(|turn_id| {
                snapshot
                    .attempts
                    .iter()
                    .rev()
                    .find(|attempt| attempt.turn_id == turn_id)
            })
            .filter(|attempt| matches!(&attempt.status, any_agent::thread::AttemptStatus::Running))
            .map(|attempt| attempt.attempt_id.clone());
        let model_wait_running = snapshot
            .model_execution
            .map_or(running_attempt_id.is_some(), |phase| {
                phase == any_agent::thread::ModelExecutionPhase::Running
            });
        let waiting_api_attempt_id = model_wait_running.then(|| {
            running_attempt_id.unwrap_or_else(|| {
                snapshot
                    .execution
                    .as_ref()
                    .and_then(|run| run.turn_id.as_deref())
                    .map_or_else(
                        || "running-model-call".to_owned(),
                        |turn| format!("turn:{turn}"),
                    )
            })
        });
        if waiting_api_attempt_id != state.waiting_api_attempt_id {
            state.waiting_api_attempt_id = waiting_api_attempt_id.clone();
            state.waiting_api_started_at_ms = waiting_api_attempt_id.map(|_| now_ms);
            let waiting_api_started_at_ms = state.waiting_api_started_at_ms;
            if let Some(LiveStatusPhase::Working {
                waiting_api_started_at_ms: phase_started_at_ms,
                ..
            }) = state.phase.as_mut()
            {
                *phase_started_at_ms = waiting_api_started_at_ms;
            }
            changed = true;
        }

        if matches!(state.phase, Some(LiveStatusPhase::Working { .. })) {
            for (task_id, progress) in &snapshot.tool_progress {
                if let Some(task) = snapshot.tasks.get(task_id) {
                    changed |= state.apply_tool_progress_entry(
                        &task.call_id,
                        &task.tool_id,
                        progress,
                        now_ms,
                    );
                }
            }
        }

        state.sync_coalesce_deadline();
        if changed {
            state.revision += 1;
            Some(state.snapshot())
        } else {
            None
        }
    }

    /// Applies an ephemeral `CoreLiveEvent`. Returns `Some(snapshot)` if listeners should be
    /// notified immediately (`None` when a delta was buffered for 16ms coalescing).
    pub fn on_live_event(&self, event: &CoreLiveEvent) -> Option<LiveStatusSnapshot> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now_ms = now_millis();

        match event {
            CoreLiveEvent::RunActivity {
                execution: Some(exec),
            } => {
                if state.apply_run_activity(exec, now_ms) {
                    state.revision += 1;
                    return Some(state.snapshot());
                }
                return None;
            }
            // An empty baseline is not evidence that a currently tracked execution ended.
            CoreLiveEvent::RunActivity { execution: None } => {
                state.owner_activity_observed = true;
                return None;
            }
            CoreLiveEvent::ExecutionEnded { execution_id } => {
                if state.apply_execution_ended(execution_id) {
                    state.revision += 1;
                    return Some(state.snapshot());
                }
                return None;
            }
            _ => {}
        }

        if state.stopping() {
            return None;
        }

        match event {
            CoreLiveEvent::TextStreamStarted {
                attempt_id,
                item_id,
                ..
            } => {
                state.clear_working_container();
                state.stream_attempt_id = Some(attempt_id.clone());
                state.stream_item_id = Some(item_id.clone());
                state.stream_text.clear();
                state.stream_started_at_ms = Some(now_ms);
                state.stream_dirty = false;
                state.sync_coalesce_deadline();
                state.turn_active = true;
                state.phase = Some(LiveStatusPhase::StreamingText {
                    attempt_id: attempt_id.clone(),
                    item_id: item_id.clone(),
                    text: String::new(),
                    started_at_ms: state.stream_started_at_ms,
                });
                state.revision += 1;
                Some(state.snapshot())
            }
            CoreLiveEvent::TextStreamDelta {
                attempt_id,
                item_id,
                text,
                replace,
                ..
            } => {
                if *replace {
                    state.stream_text = text.clone();
                } else {
                    state.stream_text.push_str(text);
                }
                state.stream_attempt_id = Some(attempt_id.clone());
                state.stream_item_id = Some(item_id.clone());
                if state.stream_started_at_ms.is_none() {
                    state.stream_started_at_ms = Some(now_ms);
                }
                let need_immediate_transition =
                    !matches!(state.phase, Some(LiveStatusPhase::StreamingText { .. }));
                state.turn_active = true;
                if need_immediate_transition {
                    state.clear_working_container();
                    let full = state.stream_text.clone();
                    let started = state.stream_started_at_ms;
                    state.phase = Some(LiveStatusPhase::StreamingText {
                        attempt_id: attempt_id.clone(),
                        item_id: item_id.clone(),
                        text: full,
                        started_at_ms: started,
                    });
                    state.stream_dirty = false;
                    state.sync_coalesce_deadline();
                    state.revision += 1;
                    Some(state.snapshot())
                } else {
                    state.stream_dirty = true;
                    state.arm_coalesce_deadline();
                    None
                }
            }
            CoreLiveEvent::TextStreamEnded { .. } => {
                state.clear_stream_buffer();
                if state.turn_active {
                    state.enter_fresh_working(now_ms);
                } else {
                    state.enter_idle();
                }
                state.revision += 1;
                Some(state.snapshot())
            }
            CoreLiveEvent::ReasoningDelta {
                attempt_id,
                item_id,
                text,
                replace,
                is_summary,
                ..
            } => {
                let (updated, immediate) = state.apply_reasoning_content(
                    attempt_id,
                    item_id,
                    text,
                    *replace,
                    *is_summary,
                    now_ms,
                );
                if updated && immediate {
                    state.revision += 1;
                    Some(state.snapshot())
                } else {
                    None
                }
            }
            CoreLiveEvent::ToolProgress {
                call_id,
                tool_id,
                progress,
                ..
            } => {
                if state.apply_tool_progress_entry(call_id, tool_id, progress, now_ms) {
                    state.revision += 1;
                    Some(state.snapshot())
                } else {
                    None
                }
            }
            CoreLiveEvent::CompactionStarted { manual, .. } => {
                state.clear_working_container();
                state.clear_stream_buffer();
                state.phase = Some(LiveStatusPhase::Compacting {
                    manual: *manual,
                    started_at_ms: Some(now_ms),
                });
                state.revision += 1;
                Some(state.snapshot())
            }
            CoreLiveEvent::ModelRecovery { attempt_id, status } => {
                if state.apply_model_recovery(attempt_id, status, now_ms) {
                    state.revision += 1;
                    Some(state.snapshot())
                } else {
                    None
                }
            }
            CoreLiveEvent::ModelRecoveryCleared { .. } => {
                if state.clear_reconnecting(now_ms) {
                    state.revision += 1;
                    Some(state.snapshot())
                } else {
                    None
                }
            }
            CoreLiveEvent::RunActivity { .. } | CoreLiveEvent::ExecutionEnded { .. } => {
                unreachable!()
            }
        }
    }

    /// Flushes coalesced `StreamingText` and `ReasoningDelta` updates when the one-shot
    /// deadline fires. Clears the deadline once flushed so idle loops never wake.
    pub fn flush_coalesced(&self) -> Option<LiveStatusSnapshot> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.stopping() {
            state.stream_dirty = false;
            state.reasoning_dirty = false;
            state.coalesce_deadline = None;
            return None;
        }
        let mut changed = false;
        if state.stream_dirty {
            state.stream_dirty = false;
            if let (Some(attempt_id), Some(item_id)) = (
                state.stream_attempt_id.clone(),
                state.stream_item_id.clone(),
            ) {
                let text = state.stream_text.clone();
                let started_at_ms = state.stream_started_at_ms;
                state.phase = Some(LiveStatusPhase::StreamingText {
                    attempt_id,
                    item_id,
                    text,
                    started_at_ms,
                });
                changed = true;
            }
        }
        if state.reasoning_dirty {
            state.reasoning_dirty = false;
            if matches!(state.phase, Some(LiveStatusPhase::Working { .. })) {
                let now_ms = state.working_started_at_ms.unwrap_or_else(now_millis);
                state.enter_working(now_ms);
                changed = true;
            }
        }
        state.coalesce_deadline = None;
        if changed {
            state.revision += 1;
            return Some(state.snapshot());
        }
        None
    }

    /// Updates state machine transitions triggered by durable `HistoryEventRecord` emissions.
    pub fn on_history_record(&self, record: &HistoryEventRecord) -> Option<LiveStatusSnapshot> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let now_ms = record
            .occurred_at
            .or(Some(record.recorded_at))
            .unwrap_or_else(now_millis);

        if record
            .turn_id
            .as_ref()
            .is_some_and(|turn| state.stopped_turns.contains(turn))
        {
            return None;
        }
        // A physical execution ends only after the owner has finished its cleanup. History may
        // be delivered much later or seal a Turn before its execution relinquishes the scope.
        if let Some(execution) = &state.execution {
            if matches!(
                record.kind,
                HistoryEventKind::TurnStarted
                    | HistoryEventKind::TurnEnded
                    | HistoryEventKind::RunEnded
                    | HistoryEventKind::TurnReceiptRecorded
            ) {
                return None;
            }
            if let (Some(current), Some(turn)) = (&execution.turn_id, &record.turn_id)
                && current != turn
                && record.timeline_role != HistoryTimelineRole::Work
            {
                return None;
            }
        }
        // 1. Hidden lifecycle events own turn boundaries when no live execution was observed.
        match &record.kind {
            HistoryEventKind::TurnStarted => {
                if state.owner_activity_observed {
                    return None;
                }
                state.turn_active = true;
                if matches!(state.current_phase(), LiveStatusPhase::Idle) {
                    state.enter_fresh_working(now_ms);
                    state.revision += 1;
                    return Some(state.snapshot());
                }
                return None;
            }
            HistoryEventKind::TurnEnded | HistoryEventKind::RunEnded => {
                if matches!(state.current_phase(), LiveStatusPhase::Idle)
                    && !state.turn_active
                    && !state.stopping()
                {
                    return None;
                }
                state.enter_idle();
                state.revision += 1;
                return Some(state.snapshot());
            }
            _ => {}
        }

        if state.stopping() {
            return None;
        }

        // 2. Work vs Boundary directly mirrors persistence `timeline_role`.
        match record.timeline_role {
            HistoryTimelineRole::Hidden => None,
            HistoryTimelineRole::Work => {
                let is_terminal = matches!(
                    record.kind,
                    HistoryEventKind::ToolCompleted
                        | HistoryEventKind::ToolBackgrounded
                        | HistoryEventKind::ReasoningCompleted
                        | HistoryEventKind::AgentCompleted
                        | HistoryEventKind::ItemRecorded
                );
                if matches!(state.current_phase(), LiveStatusPhase::Idle)
                    && !state.turn_active
                    && is_terminal
                {
                    return None;
                }

                match &record.kind {
                    HistoryEventKind::ReasoningCompleted => {
                        let member = decode_work_group_member(record)?;
                        if !matches!(member, WorkGroupMember::Reasoning { .. }) {
                            return None;
                        }
                        state.turn_active = true;
                        state.upsert_reasoning_completed(member, now_ms);
                    }
                    HistoryEventKind::ToolCalled
                    | HistoryEventKind::ToolWaitingApproval
                    | HistoryEventKind::ToolBackgrounded
                    | HistoryEventKind::ToolCancelRequested
                    | HistoryEventKind::ToolCompleted => {
                        let public_record = public_event(record.clone()).ok()?;
                        let mut member = decode_work_group_member(&public_record)?;
                        if let WorkGroupMember::ToolCall {
                            status,
                            started_at_ms,
                            finished_at_ms,
                            ..
                        } = &mut member
                        {
                            if started_at_ms.is_none() {
                                *started_at_ms = Some(now_ms);
                            }
                            let is_done = matches!(
                                status.as_str(),
                                "completed"
                                    | "succeeded"
                                    | "failed"
                                    | "denied"
                                    | "cancelled"
                                    | "interrupted"
                                    | "backgrounded"
                            );
                            if is_done && finished_at_ms.is_none() {
                                *finished_at_ms = Some(now_ms);
                            }
                        }
                        state.turn_active = true;
                        state.upsert_work_member(member);
                    }
                    HistoryEventKind::AgentSpawned
                    | HistoryEventKind::AgentCompleted
                    | HistoryEventKind::ItemRecorded => {
                        let mut member = decode_work_group_member(record)?;
                        if let WorkGroupMember::Agent {
                            status,
                            started_at_ms,
                            finished_at_ms,
                            ..
                        } = &mut member
                        {
                            if started_at_ms.is_none() {
                                *started_at_ms = Some(now_ms);
                            }
                            let is_done = record.kind == HistoryEventKind::AgentCompleted
                                || matches!(status.as_str(), "completed" | "failed" | "cancelled");
                            if is_done && finished_at_ms.is_none() {
                                *finished_at_ms = Some(now_ms);
                            }
                        }
                        state.turn_active = true;
                        state.upsert_work_member(member);
                    }
                    _ => return None,
                }

                if !matches!(
                    state.current_phase(),
                    LiveStatusPhase::StreamingText { .. }
                        | LiveStatusPhase::Compacting { .. }
                        | LiveStatusPhase::Reconnecting { .. }
                ) {
                    state.enter_working(now_ms);
                    state.revision += 1;
                    return Some(state.snapshot());
                }
                None
            }
            HistoryTimelineRole::Boundary => {
                // Any Boundary item naturally segments the current work group.
                match &record.kind {
                    HistoryEventKind::InputAccepted | HistoryEventKind::InboxMessageReceived => {
                        if state.owner_activity_observed {
                            // Only the owner can interrupt sampling. Input acceptance alone leaves the stream active.
                            return None;
                        }
                        state.turn_active = true;
                        state.clear_stream_buffer();
                        let keep_empty_working = matches!(
                            state.phase,
                            Some(LiveStatusPhase::Working { ref items, .. }) if items.is_empty()
                        );
                        if !keep_empty_working {
                            state.enter_fresh_working(now_ms);
                            state.revision += 1;
                            return Some(state.snapshot());
                        }
                        None
                    }
                    HistoryEventKind::TurnReceiptRecorded => {
                        state.enter_idle();
                        state.revision += 1;
                        Some(state.snapshot())
                    }
                    HistoryEventKind::ConnectionDisconnected => {
                        state.clear_working_container();
                        state.clear_stream_buffer();
                        if matches!(state.current_phase(), LiveStatusPhase::Reconnecting { .. })
                            || matches!(state.current_phase(), LiveStatusPhase::Idle)
                        {
                            None
                        } else {
                            state.enter_idle();
                            state.revision += 1;
                            Some(state.snapshot())
                        }
                    }
                    HistoryEventKind::CompactionCompleted => {
                        state.clear_working_container();
                        state.clear_stream_buffer();
                        if state.turn_active {
                            state.enter_fresh_working(now_ms);
                        } else {
                            state.enter_idle();
                        }
                        state.revision += 1;
                        Some(state.snapshot())
                    }
                    _ => {
                        let had_work_items = !state.working_items.is_empty();
                        let was_streaming =
                            matches!(state.current_phase(), LiveStatusPhase::StreamingText { .. });
                        state.clear_working_container();
                        state.clear_stream_buffer();
                        if matches!(state.current_phase(), LiveStatusPhase::Reconnecting { .. }) {
                            return None;
                        }
                        if state.turn_active {
                            if had_work_items || was_streaming {
                                state.enter_fresh_working(now_ms);
                                state.revision += 1;
                                return Some(state.snapshot());
                            }
                            None
                        } else {
                            if !matches!(state.current_phase(), LiveStatusPhase::Idle) {
                                state.enter_idle();
                                state.revision += 1;
                                return Some(state.snapshot());
                            }
                            None
                        }
                    }
                }
            }
        }
    }
}
