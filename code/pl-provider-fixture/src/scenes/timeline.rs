use crate::protocol::responses::{self, Item, Part, Phase, Usage};
use crate::{Protocol, Reply, Step, responses_text, session_title_prompt};
use std::num::NonZeroUsize;

/// Prompts the single `timeline-history` completion.
///
/// The reply reuses the [`Reply::PacedSse`] stream the multi-item stress script
/// already produces: [`GUI_TIMELINE_HISTORY_ITEMS`] independently identified
/// items in one response, so the native timeline can be judged on real persisted
/// history entries instead of on one body streamed as many deltas.
pub const GUI_TIMELINE_HISTORY_PROMPT: &str = "Generate the local timeline history fixture";
/// Timeline items one `timeline-history` reply delivers.
pub const GUI_TIMELINE_HISTORY_ITEMS: usize = 2_000;
/// Public-model single-response output baseline; see design/24-testing.md §24.6.
/// The fixed `" a"` payload is audited with the named o200k_base reference encoding.
pub const GUI_STREAMING_OUTPUT_REFERENCE_TOKENS: usize = 128_000;
/// A second, single-item output lets native paging overlap real provider work
/// without treating unfinished text as already-completed history.
pub const GUI_TIMELINE_STREAM_PROMPT: &str = "Stream the local timeline reading fixture";
/// Seed batches in the Linux-only cumulative history scenario.
pub const GUI_TIMELINE_HISTORY_20K_SEED_BATCHES: usize = 10;
/// Independently completed text items in each seed batch.
pub const GUI_TIMELINE_HISTORY_20K_SEED_ITEMS: usize = 2_000;
/// Growth batches appended after the three process-cold observations.
pub const GUI_TIMELINE_HISTORY_20K_GROWTH_BATCHES: usize = 20;
/// Independently completed text items in each growth batch.
pub const GUI_TIMELINE_HISTORY_20K_GROWTH_ITEMS: usize = 100;
/// Exact UTF-8 body carried by every cumulative-history text item.
pub const GUI_TIMELINE_HISTORY_20K_TEXT: &str = " a a a a a a a a a a a a a a a a";
/// Milliseconds between growth response events.
pub const GUI_TIMELINE_HISTORY_20K_GROWTH_STEP_MILLIS: u64 = 5;
/// Bounded fixture-only request capacity for cumulative context replay.
pub const GUI_TIMELINE_HISTORY_20K_REQUEST_BODY_BYTES: NonZeroUsize =
    NonZeroUsize::new(16 * 1024 * 1024).expect("16 MiB is nonzero");

/// Prompt for one seed batch. The batch number is one-based and part of the
/// strict request identity.
pub fn gui_timeline_history_20k_seed_prompt(batch: usize) -> String {
    format!("Seed timeline history batch {batch:02} of {GUI_TIMELINE_HISTORY_20K_SEED_BATCHES}")
}

/// Prompt for one growth batch. The batch number is one-based and part of the
/// strict request identity.
pub fn gui_timeline_history_20k_growth_prompt(batch: usize) -> String {
    format!("Grow timeline history batch {batch:02} of {GUI_TIMELINE_HISTORY_20K_GROWTH_BATCHES}")
}

/// Normal provider turns used only to prepare the untimed native read profile.
pub const GUI_TIMELINE_READ_PROFILE_SEED_BATCHES: usize = 200;
/// Independently completed model text items in each read-profile turn.
pub const GUI_TIMELINE_READ_PROFILE_SEED_ITEMS: usize = 100;
/// Model text inventory, excluding user inputs, titles and compaction summaries.
pub const GUI_TIMELINE_READ_PROFILE_MODEL_TEXT_ITEMS: usize =
    GUI_TIMELINE_READ_PROFILE_SEED_BATCHES * GUI_TIMELINE_READ_PROFILE_SEED_ITEMS;

/// Strict one-based identity for an untimed read-profile seed turn.
pub fn gui_timeline_read_profile_seed_prompt(batch: usize) -> String {
    format!(
        "Seed timeline read profile batch {batch:03} of {GUI_TIMELINE_READ_PROFILE_SEED_BATCHES}"
    )
}

/// Two finite calls: a realistic completed-history seed, then one long body
/// during independent paging. Each call stays within the same public output
/// baseline; the original 20k stress script is not a delivery gate.
pub fn gui_timeline_history_script() -> Vec<Step> {
    let title_prompt = session_title_prompt(GUI_TIMELINE_HISTORY_PROMPT);
    vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            title_prompt.clone(),
            0,
            Reply::Sse(responses_text(
                "Fixture Session",
                "title-response",
                "fixture-model",
            )),
        )
        .optional(),
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_TIMELINE_HISTORY_PROMPT,
            1,
            gui_streaming_output_reply(GUI_TIMELINE_HISTORY_ITEMS, 1),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            title_prompt,
            2,
            Reply::Sse(responses_text(
                "Fixture Session",
                "title-response",
                "fixture-model",
            )),
        )
        .optional(),
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_TIMELINE_STREAM_PROMPT,
            3,
            gui_streaming_output_reply(1, 15),
        ),
    ]
}

/// Strict seed-only portion of the cumulative-history fixture.
///
/// Ten normal provider turns produce 20,000 independently completed text items.
/// Optional title requests retain the same matching and ordering as the full
/// scenario; callers do not copy or truncate its individual protocol steps.
pub fn gui_timeline_history_20k_seed_script() -> Vec<Step> {
    let mut steps = Vec::new();
    for batch in 1..=GUI_TIMELINE_HISTORY_20K_SEED_BATCHES {
        push_timeline_history_20k_batch(
            &mut steps,
            "seed",
            batch,
            gui_timeline_history_20k_seed_prompt(batch),
            GUI_TIMELINE_HISTORY_20K_SEED_ITEMS,
            0,
        );
    }
    steps
}

/// Independent untimed read-profile preparation, not the cumulative stress seed.
///
/// All 200 normal turns are required and each completes 100 distinct 32-byte
/// model text items without event delay. Title ordering and exact optional
/// inter-turn text compaction reuse the cumulative fixture's private assembly.
pub fn gui_timeline_read_profile_seed_script() -> Vec<Step> {
    read_profile_seed_script_with(
        GUI_TIMELINE_READ_PROFILE_SEED_BATCHES,
        GUI_TIMELINE_READ_PROFILE_SEED_ITEMS,
    )
}

pub(crate) fn read_profile_seed_script_with(batches: usize, items_per_batch: usize) -> Vec<Step> {
    let mut steps = Vec::new();
    for batch in 1..=batches {
        push_timeline_history_20k_batch(
            &mut steps,
            "read-profile-seed",
            batch,
            gui_timeline_read_profile_seed_prompt(batch),
            items_per_batch,
            0,
        );
    }
    steps
}

#[cfg(test)]
pub(crate) fn timeline_history_seed_script_with(
    batches: usize,
    items_per_batch: usize,
) -> Vec<Step> {
    let mut steps = Vec::new();
    for batch in 1..=batches {
        push_timeline_history_20k_batch(
            &mut steps,
            "seed",
            batch,
            gui_timeline_history_20k_seed_prompt(batch),
            items_per_batch,
            0,
        );
    }
    steps
}

/// Thirty normal provider turns for the Linux cumulative-history acceptance.
///
/// The first ten turns seed 20,000 independently completed text items. The
/// following twenty turns append 2,000 more items while the Driver separately
/// observes Live and History windows. Optional title requests remain normal
/// product traffic, but only the batch prompts create the measured output.
pub fn gui_timeline_history_20k_script() -> Vec<Step> {
    let mut steps = gui_timeline_history_20k_seed_script();
    push_timeline_history_20k_batch(
        &mut steps,
        "switch",
        1,
        "Prepare timeline switch reference session".into(),
        1,
        0,
    );
    for batch in 1..=GUI_TIMELINE_HISTORY_20K_GROWTH_BATCHES {
        push_timeline_history_20k_batch(
            &mut steps,
            "growth",
            batch,
            gui_timeline_history_20k_growth_prompt(batch),
            GUI_TIMELINE_HISTORY_20K_GROWTH_ITEMS,
            GUI_TIMELINE_HISTORY_20K_GROWTH_STEP_MILLIS,
        );
    }
    steps
}

pub(crate) fn push_timeline_history_20k_batch(
    steps: &mut Vec<Step>,
    phase: &str,
    batch: usize,
    prompt: String,
    item_count: usize,
    step_millis: u64,
) {
    if (matches!(phase, "seed" | "read-profile-seed") && batch > 1) || phase == "growth" {
        let completed_seed_batches = if phase == "growth" {
            GUI_TIMELINE_HISTORY_20K_SEED_BATCHES
        } else {
            batch - 1
        };
        let completed_growth_batches = if phase == "growth" { batch - 1 } else { 0 };
        let summary = if phase == "read-profile-seed" {
            format!(
                "Timeline read profile fixture: {completed_seed_batches} seed batches of \
                 {GUI_TIMELINE_READ_PROFILE_SEED_ITEMS} model text items completed \
                 ({} model text items). Continue according to the next explicit batch prompt.",
                completed_seed_batches * GUI_TIMELINE_READ_PROFILE_SEED_ITEMS
            )
        } else {
            format!(
                "Timeline history fixture: {completed_seed_batches} seed batches and \
                 {completed_growth_batches} growth batches completed. \
                 Continue according to the next explicit batch prompt."
            )
        };
        let compaction_step = steps.len();
        steps.push(
            Step::prompt(
                Protocol::ResponsesHttp,
                "请根据以上完整上下文生成压缩摘要。",
                compaction_step,
                Reply::Sse(responses_text(
                    &summary,
                    &format!("timeline-history-20k-{phase}-{batch:02}-compaction"),
                    "fixture-model",
                )),
            )
            .optional(),
        );
    }
    let title_step = steps.len();
    steps.push(
        Step::prompt(
            Protocol::ResponsesHttp,
            session_title_prompt(&prompt),
            title_step,
            Reply::Sse(responses_text(
                "Fixture Session",
                &format!("timeline-history-20k-{phase}-{batch:02}-title"),
                "fixture-model",
            )),
        )
        .optional(),
    );
    let response_step = steps.len();
    steps.push(Step::prompt(
        Protocol::ResponsesHttp,
        prompt.clone(),
        response_step,
        gui_timeline_history_20k_reply(phase, batch, item_count, step_millis),
    ));
    let trailing_title_step = steps.len();
    steps.push(
        Step::prompt(
            Protocol::ResponsesHttp,
            session_title_prompt(&prompt),
            trailing_title_step,
            Reply::Sse(responses_text(
                "Fixture Session",
                &format!("timeline-history-20k-{phase}-{batch:02}-title"),
                "fixture-model",
            )),
        )
        .optional(),
    );
}

pub(crate) fn gui_timeline_history_20k_reply(
    phase: &str,
    batch: usize,
    item_count: usize,
    step_millis: u64,
) -> Reply {
    assert!(item_count > 0);
    assert_eq!(GUI_TIMELINE_HISTORY_20K_TEXT.len(), 32);
    let response_id = format!("timeline-history-20k-{phase}-{batch:02}-response");
    let mut events = Vec::with_capacity(item_count * 3 + 2);
    events.push(responses::created(&response_id, Some("fixture-model")));
    for ordinal in 0..item_count {
        let item_id = format!("timeline-history-20k-{phase}-{batch:02}-item-{ordinal:04}");
        let part_id = format!("timeline-history-20k-{phase}-{batch:02}-part-{ordinal:04}");
        let phase = Some(Phase::FinalAnswer);
        let index = Some(ordinal);
        let part = Part::text(GUI_TIMELINE_HISTORY_20K_TEXT).with_id(&part_id);
        events.extend([
            responses::added(index, Item::message(Some(&item_id), phase, &[])),
            responses::text_delta(&item_id, index, Some(0), GUI_TIMELINE_HISTORY_20K_TEXT),
            responses::done(index, Item::message(Some(&item_id), phase, &[part])),
        ]);
    }
    // Fixture usage is synthetic rather than a tokenizer measurement.
    events.push(responses::completed(
        &response_id,
        Some("fixture-model"),
        None,
        Some(Usage::new(1, item_count * 16).with_total()),
    ));
    Reply::PacedEvents {
        initial_delay_ms: 0,
        step_millis,
        events,
    }
}

/// Deterministic output-limit load over the existing paced SSE fixture transport.
/// Each response has exactly the reference payload token total, independently
/// from the number of items or wire envelopes. It is not a tokenizer for providers.
pub fn gui_streaming_output_reply(item_count: usize, step_millis: u64) -> Reply {
    const CHUNK_TOKENS: usize = 64;
    assert!(item_count > 0 && GUI_STREAMING_OUTPUT_REFERENCE_TOKENS.is_multiple_of(item_count));
    let per_item = GUI_STREAMING_OUTPUT_REFERENCE_TOKENS / item_count;
    assert!(per_item.is_multiple_of(CHUNK_TOKENS));
    let text = " a".repeat(per_item);
    let delta = " a".repeat(CHUNK_TOKENS);
    let mut events = vec![responses::created(
        "realistic-output",
        Some("fixture-model"),
    )];
    for ordinal in 0..item_count {
        let item_id = format!("realistic-item-{ordinal}");
        let part_id = format!("realistic-part-{ordinal}");
        let index = Some(ordinal);
        let phase = match ordinal % 4 {
            0 => Some(Phase::FinalAnswer),
            1 => Some(Phase::Commentary),
            _ => None,
        };
        let initial_item = if phase.is_some() {
            Item::message(Some(&item_id), phase, &[])
        } else {
            Item::reasoning(&item_id, Some(&[]), Some(&[]), None)
        };
        events.push(responses::added(index, initial_item));
        for _ in 0..per_item / CHUNK_TOKENS {
            events.push(match ordinal % 4 {
                0 | 1 => responses::text_delta(&item_id, index, Some(0), &delta),
                2 => responses::summary_delta(&item_id, index, 0, &delta),
                _ => responses::reasoning_delta(&item_id, index, 0, &delta),
            });
        }
        let parts = [match ordinal % 4 {
            0 | 1 => Part::text(&text),
            2 => Part::summary(&text),
            _ => Part::reasoning(&text),
        }
        .with_id(&part_id)];
        let item = match ordinal % 4 {
            0 | 1 => Item::message(Some(&item_id), phase, &parts),
            2 => Item::reasoning(&item_id, Some(&parts), None, None),
            _ => Item::reasoning(&item_id, None, Some(&parts), None),
        };
        events.push(responses::done(index, item));
    }
    events.push(responses::completed(
        "realistic-output",
        Some("fixture-model"),
        None,
        Some(Usage::new(1, GUI_STREAMING_OUTPUT_REFERENCE_TOKENS).with_total()),
    ));
    Reply::PacedEvents {
        initial_delay_ms: 0,
        step_millis,
        events,
    }
}
