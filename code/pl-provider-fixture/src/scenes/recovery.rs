use crate::protocol::responses;
use crate::{
    Protocol, RealtimeScript, RealtimeToolCall, Reply, RequestMatch, Step, responses_text,
    responses_tool_calls, session_title_prompt,
};
use serde_json::json;

/// Native compaction exhausts its budget, then a fresh input succeeds and waits
/// in a real agent tool. Cancellation must not issue that tool's next model step.
pub fn gui_call_lifecycle_recovery_script() -> Vec<Step> {
    let mut script = RealtimeScript::new();
    let title = session_title_prompt("Lifecycle seed");
    script.optional_title(&title);
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            "Lifecycle seed",
            step,
            Reply::Sse(responses_text(
                "Lifecycle seed answer",
                "seed",
                "fixture-model",
            )),
        )
    });
    script.optional_title(&title);
    for _ in 0..6 {
        script.add(|step| {
            let mut request = Step::prompt(
                Protocol::ResponsesHttp,
                "Lifecycle seed",
                step,
                Reply::HttpError {
                    status: 503,
                    code: "server_error".into(),
                    message: "compaction unavailable".into(),
                },
            );
            request.request = RequestMatch::Compaction {
                marker: "Lifecycle seed".into(),
                step,
            };
            request
        });
    }
    for (previous, prompt, waiting) in [
        ("Lifecycle seed", "Lifecycle wait", true),
        ("Lifecycle wait", "Lifecycle next", false),
    ] {
        script.add(|step| {
            let mut request = Step::prompt(
                Protocol::ResponsesHttp,
                previous,
                step,
                Reply::Sse(vec![
                    responses::done(
                        None,
                        responses::Item::compaction(&format!("checkpoint-{prompt}")),
                    ),
                    responses::completed(
                        &format!("compact-{prompt}"),
                        None,
                        None,
                        Some(responses::Usage::new(2, 1)),
                    ),
                ]),
            );
            request.request = RequestMatch::Compaction {
                marker: previous.into(),
                step,
            };
            request
        });
        script.add(|step| {
            Step::prompt(
                Protocol::ResponsesHttp,
                // Preparation failed before admission. The original input remains
                // queued and is admitted with the new input after recovery.
                if waiting { "Lifecycle failed" } else { prompt },
                step,
                Reply::Sse(if waiting {
                    responses_tool_calls(
                        "waiting",
                        "fixture-model",
                        &[RealtimeToolCall {
                            item_id: "wait-item",
                            call_id: "wait-call",
                            name: "run_code",
                            arguments:
                                json!({"input": format!("--! wake_ms=-1\n{}", "sleep(300000)")})
                                    .to_string(),
                        }],
                    )
                } else {
                    responses_text("Lifecycle next answer", "next", "fixture-model")
                }),
            )
        });
        script.optional_title(&title);
    }
    script.finish()
}

/// Real WS interruption, recovery and a separate cancellable retry window.
pub fn gui_websocket_recovery_script() -> Vec<Step> {
    let title = session_title_prompt("WebSocket recover");
    let mut script = RealtimeScript::new();
    for (prompt, text, response_id, retry_after_ms) in [
        (
            "WebSocket recover",
            "WS abandoned fragment",
            "ws-abandoned",
            Some(8000),
        ),
        (
            "WebSocket recover",
            "WS abandoned second fragment",
            "ws-abandoned-second",
            Some(8000),
        ),
        (
            "WebSocket recover",
            "WS recovered answer",
            "ws-success",
            None,
        ),
        (
            "WebSocket cancel",
            "WS cancelled fragment",
            "ws-cancelled",
            Some(30000),
        ),
        ("WebSocket next", "WS next turn answer", "ws-next", None),
    ] {
        // The production policy retries WS once, then keeps HTTP for this session.
        let protocol = if matches!(response_id, "ws-abandoned" | "ws-abandoned-second") {
            Protocol::ResponsesWebSocket
        } else {
            Protocol::ResponsesHttp
        };
        script.add(|index| {
            Step::prompt(
                Protocol::ResponsesWebSocket,
                title.clone(),
                index,
                Reply::WebSocket(responses_text(
                    "WebSocket Recovery",
                    "ws-title",
                    "fixture-model",
                )),
            )
            .optional()
        });
        let mut events = responses_text(text, response_id, "fixture-model");
        if let Some(retry_after_ms) = retry_after_ms {
            events.pop();
            events.push(json!({"type":"error","error":{"code":"server_error","message":"manual WS interruption","retry_after_ms":retry_after_ms}}));
        }
        script.add(|index| {
            Step::prompt(
                protocol,
                prompt,
                index,
                match protocol {
                    Protocol::ResponsesWebSocket => Reply::WebSocket(events),
                    _ => Reply::Sse(events),
                },
            )
        });
    }
    script.finish()
}

/// Plan-recovery acceptance prompt for the Approve branch.
///
/// The first session suspends its Program at Plan confirmation. The operator
/// uses the same prompt with the `activate` suffix to explicitly start new work
/// in that session and with the `live` suffix to approve in a separate session.
pub const GUI_PLAN_RECOVERY_APPROVE_PROMPT: &str = "Local GUI plan recovery approve fixture";

/// Plan-recovery acceptance prompt for the Revise branch.
pub const GUI_PLAN_RECOVERY_REVISE_PROMPT: &str = "Local GUI plan recovery revise fixture";

/// The Plan shown by both the suspended and live approval scenarios.
pub const GUI_PLAN_RECOVERY_APPROVE_PLAN: &str = "# Plan Recovery Approve Blueprint\n\n\
     ## Goal\n\n\
     Exercise cold interruption and live approval of a Plan.\n\n\
     ## Steps\n\n\
     1. Leave a Plan pending and restore its checkpoint in the original session.\n\
     2. Start a fresh input in that session after inspecting its saved history.\n\
     3. Approve a new Plan in a separate live session and complete it once.";

/// The first Plan the Revise branch submits.
pub const GUI_PLAN_RECOVERY_REVISE_PLAN: &str = "# Plan Recovery Revision Blueprint\n\n\
     ## Goal\n\n\
     Exercise the Revise path in the Plan's live session.\n\n\
     ## Steps\n\n\
     1. Open the live pending Plan.\n\
     2. Request a revision with concrete feedback.\n\
     3. Approve the rewritten Plan and finish the continuation.";

/// The rewritten Plan the Revise branch's model submits after the user asked for
/// a revision; only the step list changes, so the two bodies stay comparable.
pub const GUI_PLAN_RECOVERY_REVISED_PLAN: &str = "# Plan Recovery Revision Blueprint\n\n\
     ## Goal\n\n\
     Exercise the Revise path in the Plan's live session.\n\n\
     ## Revised Steps\n\n\
     1. Open the live pending Plan.\n\
     2. Request a revision with concrete feedback that tightens the wording.\n\
     3. Approve the rewritten Plan and finish the continuation exactly once.";

/// Final answers of the two plan-recovery continuations.
pub const GUI_PLAN_RECOVERY_APPROVE_ANSWER: &str = "plan recovery approve answer complete";
pub const GUI_PLAN_RECOVERY_REVISE_ANSWER: &str = "plan recovery revise answer complete";

/// Required steps include the suspended Plan, explicit cold activation, and
/// the five live approval/revision steps.
pub const PLAN_RECOVERY_REQUIRED_STEPS: usize = 7;

/// Cold activation starts new user work. The approval and revision decisions
/// are returned only to the Programs in their original live owners.
pub fn gui_plan_recovery_script() -> Vec<Step> {
    let cold_title = session_title_prompt(GUI_PLAN_RECOVERY_APPROVE_PROMPT);
    let activate_prompt = format!("{GUI_PLAN_RECOVERY_APPROVE_PROMPT} activate");
    let approve_prompt = format!("{GUI_PLAN_RECOVERY_APPROVE_PROMPT} live");
    let approve_title = session_title_prompt(&approve_prompt);
    let revise_title = session_title_prompt(GUI_PLAN_RECOVERY_REVISE_PROMPT);
    let mut script = RealtimeScript::new();
    script.optional_title(&cold_title);
    script.optional_plan_summary();
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_PLAN_RECOVERY_APPROVE_PROMPT,
            step,
            Reply::Sse(responses_tool_calls(
                "plan-recovery-cold",
                "fixture-model",
                &[RealtimeToolCall {
                    item_id: "plan-recovery-cold-item",
                    call_id: "plan-recovery-cold-call",
                    name: "plan_transition",
                    arguments: json!({
                        "targetState": "awaitingConfirmation",
                        "expectedRevision": 0,
                        "content": GUI_PLAN_RECOVERY_APPROVE_PLAN,
                    })
                    .to_string(),
                }
                .program("plan_transition")],
            )),
        )
    });
    script.optional_title(&cold_title);
    script.optional_plan_summary();
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            activate_prompt,
            step,
            Reply::Sse(responses_text(
                "plan recovery fresh input complete",
                "plan-recovery-activated",
                "fixture-model",
            )),
        )
    });
    script.optional_title(&approve_title);
    script.optional_plan_summary();
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            approve_prompt,
            step,
            Reply::Sse(responses_tool_calls(
                "plan-recovery-approve",
                "fixture-model",
                &[RealtimeToolCall {
                    item_id: "plan-recovery-approve-item",
                    call_id: "plan-recovery-approve-call",
                    name: "plan_transition",
                    arguments: json!({
                        "targetState": "awaitingConfirmation",
                        "expectedRevision": 0,
                        "content": GUI_PLAN_RECOVERY_APPROVE_PLAN,
                    })
                    .to_string(),
                }
                .program("plan_transition")],
            )),
        )
    });
    script.optional_title(&approve_title);
    script.optional_plan_summary();
    // Approval resolves the Program that submitted the Plan.
    script.add(|step| {
        let mut continuation = Step::prompt(
            Protocol::ResponsesHttp,
            GUI_PLAN_RECOVERY_APPROVE_PLAN,
            step,
            Reply::Sse(responses_text(
                GUI_PLAN_RECOVERY_APPROVE_ANSWER,
                "plan-recovery-approve-done",
                "fixture-model",
            )),
        );
        continuation.request = RequestMatch::PlanDecision {
            call_id: "plan-recovery-approve-call".into(),
            revise: false,
            step,
        };
        continuation
    });
    // The live approval session can generate its title after its decision reply.
    script.optional_title(&approve_title);
    // The revision session submits its initial live Plan.
    script.optional_title(&revise_title);
    script.optional_plan_summary();
    script.add(|step| {
        Step::prompt(
            Protocol::ResponsesHttp,
            GUI_PLAN_RECOVERY_REVISE_PROMPT,
            step,
            Reply::Sse(responses_tool_calls(
                "plan-recovery-revise",
                "fixture-model",
                &[RealtimeToolCall {
                    item_id: "plan-recovery-revise-item",
                    call_id: "plan-recovery-revise-call",
                    name: "plan_transition",
                    arguments: json!({
                        "targetState": "awaitingConfirmation",
                        "expectedRevision": 0,
                        "content": GUI_PLAN_RECOVERY_REVISE_PLAN,
                    })
                    .to_string(),
                }
                .program("plan_transition")],
            )),
        )
    });
    script.optional_title(&revise_title);
    script.optional_plan_summary();
    // Revision advances the Plan CAS from the submitted revision to revision 2.
    script.add(|step| {
        let mut continuation = Step::prompt(
            Protocol::ResponsesHttp,
            GUI_PLAN_RECOVERY_REVISE_PLAN,
            step,
            Reply::Sse(responses_tool_calls(
                "plan-recovery-revised",
                "fixture-model",
                &[RealtimeToolCall {
                    item_id: "plan-recovery-revised-item",
                    call_id: "plan-recovery-revised-call",
                    name: "plan_transition",
                    arguments: json!({
                        "targetState": "awaitingConfirmation",
                        "expectedRevision": 2,
                        "content": GUI_PLAN_RECOVERY_REVISED_PLAN,
                    })
                    .to_string(),
                }
                .program("plan_transition")],
            )),
        );
        continuation.request = RequestMatch::PlanDecision {
            call_id: "plan-recovery-revise-call".into(),
            revise: true,
            step,
        };
        continuation
    });
    script.optional_title(&revise_title);
    script.optional_plan_summary();
    // Approve continuation of the rewritten Plan.
    script.add(|step| {
        let mut continuation = Step::prompt(
            Protocol::ResponsesHttp,
            GUI_PLAN_RECOVERY_REVISED_PLAN,
            step,
            Reply::Sse(responses_text(
                GUI_PLAN_RECOVERY_REVISE_ANSWER,
                "plan-recovery-revise-done",
                "fixture-model",
            )),
        );
        continuation.request = RequestMatch::PlanDecision {
            call_id: "plan-recovery-revised-call".into(),
            revise: false,
            step,
        };
        continuation
    });
    script.optional_title(&revise_title);
    script.optional_plan_summary();
    script.finish()
}
