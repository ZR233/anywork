use crate::{
    GUI_PROMPT, Protocol, Reply, RequestMatch, Step, gui_script, responses_text,
    session_title_prompt,
};

pub const GUI_STRESS_PROMPT: &str = "Stream the local GUI stress fixture";
pub const STRESS_EVENT_COUNT: usize = 20_000;
pub const STRESS_TOKENS_PER_SECOND: u64 = 5_000;
pub const GUI_STRESS_SESSION_COUNT: usize = 16;
pub const GUI_STRESS_FOLLOWUP_PROMPT_PREFIX: &str = "Local GUI stress session";
/// The first multi-item stress session replies with one message whose body is
/// `Long body 1: ` followed by `content ` repeated this many times. The complete
/// body exceeds the product preview budget, so acceptance checks its bounded
/// preview separately from the explicit detail viewer and complete clipboard copy.
pub const GUI_STRESS_LARGE_SESSION_REPEATS: usize = 16_384;
pub const GUI_STRESS_LARGE_SESSION_CHARACTERS: usize =
    "Long body 1: ".len() + GUI_STRESS_LARGE_SESSION_REPEATS * "content ".len();
pub const GUI_STATISTICS_FAST_PROMPT: &str = "Local statistics fast response";
pub const GUI_STATISTICS_PACED_PROMPT: &str = "Local statistics paced response";
pub const GUI_STATISTICS_PACED_EVENTS: usize = 25;
/// Long-body stress prompt. The reply appends every increment to one stable
/// item/part, so it is recorded separately from the multi-item stress script.
pub const GUI_STRESS_BODY_PROMPT: &str = "Stream the local GUI stress body fixture";
/// Large-body stress prompt.
///
/// The reply keeps the same single stable item/part and event count as
/// [`GUI_STRESS_BODY_PROMPT`], but uses wider markers and separately chosen pacing.
/// Both variants exceed the product preview budget; this full field also exceeds
/// the core per-item preview cap. Neither requires an inline full-body upgrade.
pub const GUI_STRESS_BODY_LARGE_PROMPT: &str = "Stream the local GUI stress body large fixture";
/// Extra `W` marker characters appended to every large-body increment.
pub const GUI_STRESS_BODY_LARGE_PAD: usize = 20;
/// UTF-8 bytes of one large-body increment: `body-%05d ` plus the pad plus a
/// trailing space. Equal to `"body-00000 ".len()` + pad + 1.
pub const GUI_STRESS_BODY_LARGE_UNIT_BYTES: usize =
    "body-00000 ".len() + GUI_STRESS_BODY_LARGE_PAD + 1;
/// Full large delivered body in bytes: `STRESS_EVENT_COUNT` increments, chosen to
/// exceed the 256KiB native timeline body window.
pub const GUI_STRESS_BODY_LARGE_CHARACTERS: usize =
    STRESS_EVENT_COUNT * GUI_STRESS_BODY_LARGE_UNIT_BYTES;
/// Nominal rate for the large-body load.
///
/// Slower than the default body so the window above the 256KiB threshold
/// (`GUI_STRESS_BODY_LARGE_UNIT_BYTES * STRESS_EVENT_COUNT` bytes at
/// [`GUI_STRESS_BODY_LARGE_TOKENS_PER_SECOND`] tokens/s) stays open long enough
/// to sample at least two growing frames while the stream is still generating.
/// This changes only the large scenario; the default `stress-body` keeps its
/// 5,000 token/s, 4s baseline.
pub const GUI_STRESS_BODY_LARGE_TOKENS_PER_SECOND: u64 = 2_500;

/// One paced turn shared by the stress fixture's sessions.
pub(crate) fn gui_paced_turn_script() -> Vec<Step> {
    let mut steps = gui_script();
    for step in &mut steps {
        if matches!(&step.request, RequestMatch::Prompt { text, .. } if text == GUI_PROMPT) {
            step.request = RequestMatch::Prompt {
                text: GUI_STRESS_PROMPT.into(),
                step: 1,
            };
            step.reply = Reply::PacedSse {
                events: STRESS_EVENT_COUNT,
                tokens_per_second: STRESS_TOKENS_PER_SECOND,
            };
        } else if let RequestMatch::Prompt { text, .. } = &mut step.request {
            *text = text.replace(GUI_PROMPT, GUI_STRESS_PROMPT);
        }
    }
    steps
}

pub fn gui_stress_script() -> Vec<Step> {
    let mut steps = gui_paced_turn_script();
    for ordinal in 1..=GUI_STRESS_SESSION_COUNT {
        let prompt = format!("{GUI_STRESS_FOLLOWUP_PROMPT_PREFIX} {ordinal}");
        let title_prompt = session_title_prompt(&prompt);
        let first = steps.len();
        steps.push(
            Step::prompt(
                Protocol::ResponsesHttp,
                title_prompt.clone(),
                first,
                Reply::Sse(responses_text(
                    &format!("Fixture Session {ordinal}"),
                    &format!("title-{ordinal}"),
                    "fixture-model",
                )),
            )
            .optional(),
        );
        let text = if ordinal == 1 {
            format!(
                "Long body {ordinal}: {}",
                "content ".repeat(GUI_STRESS_LARGE_SESSION_REPEATS)
            )
        } else {
            format!("fixture session {ordinal} ready")
        };
        steps.push(Step::prompt(
            Protocol::ResponsesHttp,
            prompt,
            first + 1,
            Reply::Sse(responses_text(
                &text,
                &format!("session-{ordinal}"),
                "fixture-model",
            )),
        ));
        steps.push(
            Step::prompt(
                Protocol::ResponsesHttp,
                title_prompt,
                first + 2,
                Reply::Sse(responses_text(
                    &format!("Fixture Session {ordinal}"),
                    &format!("title-{ordinal}"),
                    "fixture-model",
                )),
            )
            .optional(),
        );
    }
    steps
}

/// Long-body stress script: one stable item/part appended by paced deltas.
///
/// It reuses the same event count and nominal rate as [`gui_stress_script`] so
/// the single-part load stays comparable, but keeps a single identity so the
/// two long-body loads are recorded separately.
pub fn gui_stress_body_script() -> Vec<Step> {
    gui_stress_body_script_with(GUI_STRESS_BODY_PROMPT, 0, STRESS_TOKENS_PER_SECOND)
}

/// Large-body variant of [`gui_stress_body_script`].
///
/// Same single stable item/part and the same event count, but each increment is
/// padded so the delivered body exceeds both the product preview budget and the
/// core per-item budget. The paced rate is slowed only for this scenario so the
/// live phase above the preview budget permits multiple real growth samples
/// before the interaction journey enters History. The default `stress-body`
/// keeps its 5,000 token/s, 4s baseline. The title and follow-up sessions are
/// identical, so the same interaction journey (session switch and reopening the
/// latest page) applies.
pub fn gui_stress_body_large_script() -> Vec<Step> {
    gui_stress_body_script_with(
        GUI_STRESS_BODY_LARGE_PROMPT,
        GUI_STRESS_BODY_LARGE_PAD,
        GUI_STRESS_BODY_LARGE_TOKENS_PER_SECOND,
    )
}

pub(crate) fn gui_stress_body_script_with(
    prompt: &str,
    pad: usize,
    tokens_per_second: u64,
) -> Vec<Step> {
    let title_prompt = session_title_prompt(prompt);
    // One strict follow-up session, mirroring the multi-item stress sessions, so
    // the body journey can switch conversations after reading into the long
    // reply and then switch back to check the latest page without pixel restoration.
    let followup_prompt = format!("{GUI_STRESS_FOLLOWUP_PROMPT_PREFIX} 1");
    let followup_title = session_title_prompt(&followup_prompt);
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
            prompt,
            1,
            Reply::PacedBody {
                events: STRESS_EVENT_COUNT,
                tokens_per_second,
                initial_delay_ms: 0,
                pad,
            },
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
            followup_title.clone(),
            3,
            Reply::Sse(responses_text(
                "Fixture Session 1",
                "title-1",
                "fixture-model",
            )),
        )
        .optional(),
        Step::prompt(
            Protocol::ResponsesHttp,
            followup_prompt,
            4,
            Reply::Sse(responses_text(
                "fixture session 1 ready",
                "session-1",
                "fixture-model",
            )),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            followup_title,
            5,
            Reply::Sse(responses_text(
                "Fixture Session 1",
                "title-1",
                "fixture-model",
            )),
        )
        .optional(),
    ]
}

pub fn gui_statistics_script() -> Vec<Step> {
    let mut steps = Vec::new();
    for (prompt, reply) in [
        (
            GUI_STATISTICS_FAST_PROMPT,
            Reply::Sse(responses_text(
                "fixture fast ready",
                "stats-fast",
                "fixture-model",
            )),
        ),
        (
            GUI_STATISTICS_PACED_PROMPT,
            Reply::PacedSse {
                events: GUI_STATISTICS_PACED_EVENTS,
                tokens_per_second: 25,
            },
        ),
    ] {
        let title = session_title_prompt(prompt);
        let index = steps.len();
        steps.push(
            Step::prompt(
                Protocol::ResponsesHttp,
                title.clone(),
                index,
                Reply::Sse(responses_text(
                    "Fixture Session",
                    "stats-title",
                    "fixture-model",
                )),
            )
            .optional(),
        );
        steps.push(Step::prompt(
            Protocol::ResponsesHttp,
            prompt,
            index + 1,
            reply,
        ));
        steps.push(
            Step::prompt(
                Protocol::ResponsesHttp,
                title,
                index + 2,
                Reply::Sse(responses_text(
                    "Fixture Session",
                    "stats-title",
                    "fixture-model",
                )),
            )
            .optional(),
        );
    }
    steps
}
