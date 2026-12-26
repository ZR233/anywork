use crate::{
    Protocol, RealtimeScript, RealtimeToolCall, Reply, Step, TOOL_EXEC_NAME,
    realtime_exec_arguments, responses_reasoning_text, responses_reasoning_tool_calls,
    responses_text, session_title_prompt,
};

/// History-writer lock acceptance prompt.
///
/// One paced stream. The coordinator holds the real per-session `history.sqlite`
/// write lock while this reply streams, so the acceptance can show the live
/// content still arriving while the durable writer cannot commit, and that the
/// durable history contains the answer exactly once after the lock is released.
pub const GUI_HISTORY_LOCK_PROMPT: &str = "Local GUI history lock fixture";

/// Priming prompt for the history-writer lock acceptance.
///
/// It is a short, ordinary turn: the journey durably settles it first so the
/// per-session `history.sqlite` really exists before the coordinator locks it.
/// Locking a library that was never created would prove nothing.
pub const GUI_HISTORY_LOCK_PRIME_PROMPT: &str = "Local GUI history lock prime";

/// Reasoning lines paced before the answer while the history writer is locked.
///
/// At [`GUI_HISTORY_LOCK_STEP_MILLIS`] per line the live "Thinking" content keeps
/// growing across the whole lock window, so the journey proves realtime delivery
/// is independent of durable history rather than racing a finished stream.
///
/// Deliberately sized to stay inside the runtime's retryable-conflict window
/// (`RETRYABLE_BUSY_WINDOW`, 30s): the acceptance demonstrates ordinary SQLite
/// blocking plus a real lock/release catch-up, and records that a typed fault was
/// therefore *not* produced. A pause past that window is the separate
/// retry/resume stage, which needs the pending runtime bridge rather than a
/// longer sleep here.
pub const GUI_HISTORY_LOCK_LINES: [&str; 12] = [
    "history lock reasoning 01",
    "history lock reasoning 02",
    "history lock reasoning 03",
    "history lock reasoning 04",
    "history lock reasoning 05",
    "history lock reasoning 06",
    "history lock reasoning 07",
    "history lock reasoning 08",
    "history lock reasoning 09",
    "history lock reasoning 10",
    "history lock reasoning 11",
    "history lock reasoning 12",
];

/// Milliseconds between paced reasoning frames while the writer is locked.
pub const GUI_HISTORY_LOCK_STEP_MILLIS: u64 = 1_000;

/// The exact final answer text the history-lock journey requires exactly once.
///
/// It is the concatenation of the answer chunks passed to
/// [`responses_reasoning_text`] by [`gui_history_lock_script`].
pub const GUI_HISTORY_LOCK_ANSWER: &str = "history lock answer complete";

/// Non-optional steps in the history-lock fixture script.
///
/// The fixture verifies only after every one of them is consumed, so a passing
/// run has accepted at least this many requests and a short script cannot pass.
/// Two: the priming turn that materializes `history.sqlite`, then the turn
/// streamed while the coordinator holds the write lock.
pub const HISTORY_LOCK_REQUIRED_STEPS: usize = 2;

/// History-writer fault/retry/resume acceptance prompt.
///
/// One paced reply that outlives the runtime's retryable-conflict window while
/// the coordinator holds the real per-session `history.sqlite` write lock, so the
/// durable writer must surface a typed `writeFailed` fault instead of absorbing
/// ordinary SQLite blocking. The reply ends with a single safe `exec` call that
/// only prints a marker, so the acceptance can show the fault reaching its safe
/// boundary *before* that call is ever started, and that only the explicit
/// retry-then-resume path ever runs it.
pub const GUI_HISTORY_FAULT_PROMPT: &str = "Local GUI history fault fixture";

/// Priming prompt for the history-writer fault acceptance.
///
/// A short, ordinary turn: this journey durably settles it first so the real
/// per-session `history.sqlite` exists before the coordinator locks it. Locking a
/// library that was never created would prove nothing.
pub const GUI_HISTORY_FAULT_PRIME_PROMPT: &str = "Local GUI history fault prime";

/// Reasoning lines paced before the tool call while the writer is locked.
///
/// The stream must outlive the writer's retryable-conflict window
/// (`thread_writer.rs` `RETRYABLE_BUSY_WINDOW`, 30s) *plus* the bounded SQLite
/// busy timeout each write attempt absorbs before it reports
/// (`history.rs` `busy_timeout` 5s × `HISTORY_WRITE_RETRIES`+1 attempts), so the
/// model response only completes after the typed fault already exists. At
/// [`GUI_HISTORY_FAULT_STEP_MILLIS`] per line the live "Thinking" content keeps
/// growing across that whole window, and reaches the trailing tool call last.
///
/// This is deliberate human-acceptance pacing, not a performance figure; the
/// fault-borne pause is bounded by the runtime's own retry window rather than by
/// a sleep here.
pub const GUI_HISTORY_FAULT_LINES: [&str; 25] = [
    "history fault reasoning 01",
    "history fault reasoning 02",
    "history fault reasoning 03",
    "history fault reasoning 04",
    "history fault reasoning 05",
    "history fault reasoning 06",
    "history fault reasoning 07",
    "history fault reasoning 08",
    "history fault reasoning 09",
    "history fault reasoning 10",
    "history fault reasoning 11",
    "history fault reasoning 12",
    "history fault reasoning 13",
    "history fault reasoning 14",
    "history fault reasoning 15",
    "history fault reasoning 16",
    "history fault reasoning 17",
    "history fault reasoning 18",
    "history fault reasoning 19",
    "history fault reasoning 20",
    "history fault reasoning 21",
    "history fault reasoning 22",
    "history fault reasoning 23",
    "history fault reasoning 24",
    "history fault reasoning 25",
];

/// Milliseconds between paced reasoning frames of the fault turn.
pub const GUI_HISTORY_FAULT_STEP_MILLIS: u64 = 3_000;

/// The exact final answer text the history-fault journey requires exactly once.
pub const GUI_HISTORY_FAULT_ANSWER: &str = "history fault answer complete";

/// Fixed identity of the safe `exec` call the fault-turn model schedules.
pub const GUI_HISTORY_FAULT_TOOL_ITEM_ID: &str = "history-fault-item";
pub const GUI_HISTORY_FAULT_TOOL_CALL_ID: &str = "history-fault-call";

/// The only thing the safe `exec` command prints.
///
/// It only appends a receipt in the isolated project and prints this marker.
/// The strict script matches the delivered result by call id and output.
pub const GUI_HISTORY_FAULT_TOOL_MARKER: &str = "history-fault-tool-marker";

/// Project-relative receipt proving the deferred tool's physical execution count.
pub const GUI_HISTORY_FAULT_EXECUTIONS_FILE: &str = "history-fault-executions.log";

/// Non-optional steps in the history-fault fixture script.
///
/// The fixture verifies only after every one of them is consumed, so a passing
/// run has accepted at least this many requests and a short script cannot pass.
/// Three: the priming turn that materializes `history.sqlite`, the fault turn
/// streamed while the lock is held (which schedules the safe exec but must not
/// run it), then the post-resume turn that carries the committed tool output.
pub const HISTORY_FAULT_REQUIRED_STEPS: usize = 3;

/// Strict state script for the history-writer lock acceptance journey.
///
/// One user prompt. While the reply streams, the coordinator holds the real
/// per-session `history.sqlite` write lock, so the journey proves the live
/// content still grows and the current activity stays visible while the durable
/// writer is paused, and that the durable history then contains the answer
/// exactly once after the lock is released. The script never tolerates an
/// unknown request, exactly like the realtime script.
pub fn gui_history_lock_script() -> Vec<Step> {
    let title = session_title_prompt(GUI_HISTORY_LOCK_PRIME_PROMPT);
    let mut script = RealtimeScript::new();
    script.optional_title(&title);
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_HISTORY_LOCK_PRIME_PROMPT,
            step,
            Reply::Sse(responses_text(
                "history lock prime ready",
                "history-lock-prime",
                "fixture-model",
            )),
        )
    });
    script.optional_title(&title);
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_HISTORY_LOCK_PROMPT,
            step,
            Reply::PacedEvents {
                initial_delay_ms: 0,
                step_millis: GUI_HISTORY_LOCK_STEP_MILLIS,
                events: responses_reasoning_text(
                    &GUI_HISTORY_LOCK_LINES,
                    &["history ", "lock ", "answer ", "complete"],
                    "history-lock",
                    "fixture-model",
                ),
            },
        )
    });
    script.optional_title(&title);
    script.finish()
}

/// Strict state script for the history-writer fault/retry/resume acceptance.
///
/// The coordinator holds the real per-session `history.sqlite` write lock while
/// the fault turn streams, and keeps it past the runtime's retryable-conflict
/// window, so the durable writer must surface a typed `writeFailed` fault instead
/// of absorbing ordinary SQLite blocking. The fault turn ends with one safe
/// `exec` call; the safe boundary must arrive *before* that call starts, and only
/// the explicit retry-then-resume path may run it. The script never tolerates an
/// unknown request, exactly like the realtime script.
pub fn gui_history_fault_script() -> Vec<Step> {
    let title = session_title_prompt(GUI_HISTORY_FAULT_PRIME_PROMPT);
    let mut script = RealtimeScript::new();
    script.optional_title(&title);
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_HISTORY_FAULT_PRIME_PROMPT,
            step,
            Reply::Sse(responses_text(
                "history fault prime ready",
                "history-fault-prime",
                "fixture-model",
            )),
        )
    });
    script.optional_title(&title);
    // Fault turn: paced reasoning that outlives the writer's retryable window,
    // then the safe exec call. While the tool is scheduled the persistence fault
    // must already block its start, so this step can only be followed by the
    // post-resume step below.
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_HISTORY_FAULT_PROMPT,
            step,
            Reply::PacedEvents {
                initial_delay_ms: 0,
                step_millis: GUI_HISTORY_FAULT_STEP_MILLIS,
                events: responses_reasoning_tool_calls(
                    &GUI_HISTORY_FAULT_LINES,
                    "history-fault",
                    "fixture-model",
                    &[RealtimeToolCall {
                        item_id: GUI_HISTORY_FAULT_TOOL_ITEM_ID,
                        call_id: GUI_HISTORY_FAULT_TOOL_CALL_ID,
                        name: TOOL_EXEC_NAME,
                        // No `cwd`: the safe tool runs in the session's isolated
                        // project workspace, so it needs no host-workspace
                        // approval and never competes with the storage fault gate
                        // (the fault must hold it back, not an approval prompt).
                        arguments: realtime_exec_arguments(
                            "观察存储故障恢复后的输出",
                            &history_fault_command(),
                            None,
                        ),
                    }
                    .program("exec")],
                ),
            },
        )
    });
    script.optional_title(&title);
    // Only after the explicit continue released the fault latch does the safe
    // exec run and commit its result, so the continuation carries the measured
    // Program's successful completion with a ProcessResult. A request issued
    // before the tool ever ran (the original prompt alone) cannot satisfy it.
    script.add(|step| {
        Step::tool_output(
            Protocol::ResponsesHttp,
            GUI_HISTORY_FAULT_TOOL_CALL_ID,
            GUI_HISTORY_FAULT_TOOL_MARKER,
            step,
            Reply::Sse(responses_text(
                GUI_HISTORY_FAULT_ANSWER,
                "history-fault-done",
                "fixture-model",
            )),
        )
    });
    script.finish()
}

pub(crate) fn history_fault_command() -> String {
    if cfg!(windows) {
        format!(
            "Add-Content -LiteralPath '{}' -Value '{}' -Encoding ascii -ErrorAction Stop; Write-Output '{}'",
            GUI_HISTORY_FAULT_EXECUTIONS_FILE,
            GUI_HISTORY_FAULT_TOOL_MARKER,
            GUI_HISTORY_FAULT_TOOL_MARKER
        )
    } else {
        format!(
            "printf '%s\\n' '{}' >> '{}' && printf '%s\\n' '{}'",
            GUI_HISTORY_FAULT_TOOL_MARKER,
            GUI_HISTORY_FAULT_EXECUTIONS_FILE,
            GUI_HISTORY_FAULT_TOOL_MARKER
        )
    }
}
