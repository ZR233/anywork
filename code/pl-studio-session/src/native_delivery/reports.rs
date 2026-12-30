//! Adapter from a prepared Native projection to the Session report owner.

use crate::Thread;
pub(super) use crate::native_report::native_terminal_settlement;
use crate::native_report::{FrozenReviewBinding, NativeTurnReport, freeze_terminal};
use crate::thread_projection::{TurnResult, order::message_id};
use any_agent::thread::{ThreadSnapshot, TurnRecord, current::RuntimeEpoch, inbox::ThreadMessage};
use anyhow::Result;

#[cfg(test)]
use crate::native_report::{summarize_turn, trigger_message_sequence};
#[cfg(test)]
use any_agent::{
    context::{ContextContent, OpaquePayload},
    thread::TurnState,
};
#[cfg(test)]
use pl_tool::finish_turn::ReviewDisposition;

pub(super) fn terminal_message(
    thread: &Thread,
    snapshot: &ThreadSnapshot,
    turn: &TurnRecord,
    run_id: RuntimeEpoch,
    sequence: u64,
    result: &TurnResult,
) -> Result<ThreadMessage> {
    let assignment = crate::workspace_receipt::from_snapshot(snapshot)?;
    let profile = crate::model_route::saved_profile(snapshot)?.map(|(profile, _)| profile);
    let final_text = result.final_text();
    let message_ids = result
        .identities()
        .collect::<std::collections::BTreeSet<_>>();
    freeze_terminal(
        NativeTurnReport {
            child_id: &thread.id,
            parent_id: thread.parent_thread_id.as_deref(),
            snapshot,
            turn,
            run_id,
            sequence,
            final_text: final_text.as_deref(),
            last_tool: result.last_tool(),
            finish: result.finish.as_ref(),
            review: FrozenReviewBinding {
                assignment_is_review: assignment
                    .as_ref()
                    .is_some_and(|item| item.mode == pl_protocol::AgentWorkspaceMode::Review),
                profile_is_review: profile.as_ref().is_some_and(|item| {
                    item.workspace_mode == pl_protocol::AgentWorkspaceMode::Review
                }),
                target: assignment
                    .as_ref()
                    .and_then(|item| item.review_target.as_ref()),
            },
        },
        |id| message_ids.contains(message_id(id).as_str()),
        || result.commentary(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(turn_id: &str, input_id: Option<&str>) -> TurnRecord {
        TurnRecord {
            elapsed_ms: Some(1),
            input_id: input_id.map(str::to_owned),
            turn_id: turn_id.into(),
            state: TurnState::Failed {
                description: "controlled failure".into(),
                model_failure: None,
            },
            model_steps: 0,
        }
    }

    #[test]
    fn only_a_message_woken_turn_owns_an_inbox_trigger_watermark() {
        assert_eq!(
            trigger_message_sequence(&turn(
                "message:12:6d1c6a3e-1d3f-4c31-9f0e-2d0f0f0f0f0f",
                None
            )),
            Some(12)
        );
        assert_eq!(
            trigger_message_sequence(&turn(
                "input:input-7:9a35a4c8-6dd0-4a44-8a1b-6f2a0a0a0a0a",
                Some("input-7")
            )),
            None,
            "an admitted-input Turn owns no inbox delivery"
        );
        assert_eq!(
            trigger_message_sequence(&turn("turn", None)),
            None,
            "a host-named Turn makes no delivery claim"
        );
        assert_eq!(
            trigger_message_sequence(&turn("message:not-a-sequence:6d1c6a3e", None)),
            None
        );
    }

    #[test]
    fn failed_turn_settles_its_message_trigger_before_any_inbox_message_was_consumed() {
        let snapshot = ThreadSnapshot {
            consumed_messages: 0,
            ..Default::default()
        };
        let turn = turn("message:12:6d1c6a3e-1d3f-4c31-9f0e-2d0f0f0f0f0f", None);

        assert_eq!(
            native_terminal_settlement(&snapshot, &turn),
            crate::wake_leases::NativeTerminalSettlement::new(12),
            "a model failure before context delivery still settles only the message that started its Turn"
        );
    }

    use any_agent::model::{ModelFailureFacts, ModelFailureKind};

    #[test]
    fn parent_turn_summary_omits_large_provider_payload_with_failure_identity_intact() -> Result<()>
    {
        let turn = TurnRecord {
            elapsed_ms: Some(100),
            input_id: None,
            turn_id: "child-turn".into(),
            state: TurnState::Failed {
                description: "Provider could not run the model".into(),
                model_failure: Some(Box::new(ModelFailureFacts {
                    kind: ModelFailureKind::Unavailable,
                    details: Some(Box::new(OpaquePayload::new(
                        "provider.failure",
                        1,
                        "x".repeat(70_000),
                    )?)),
                    usage: Default::default(),
                    repair: None,
                })),
            },
            model_steps: 1,
        };
        let summary = serde_json::to_value(summarize_turn(&turn))?;
        assert_eq!(summary["turnId"], "child-turn");
        assert_eq!(summary["state"]["kind"], "failed");
        assert_eq!(
            summary["state"]["value"]["description"],
            "Provider could not run the model"
        );
        assert_eq!(
            summary["state"]["value"]["modelFailure"]["kind"],
            "unavailable"
        );
        assert!(summary["state"]["value"]["modelFailure"]["details"].is_null());
        assert!(serde_json::to_vec(&turn)?.len() > 64 * 1024);
        assert!(serde_json::to_vec(&summary)?.len() < 1024);
        Ok(())
    }

    #[test]
    fn ordinary_report_context_is_plain_text_with_raw_markdown_and_keeps_v3_payload() -> Result<()>
    {
        let mut thread = Thread::placeholder("child-1");
        thread.id = "child-1".into();
        let turn = TurnRecord {
            turn_id: "turn-42".into(),
            input_id: None,
            state: TurnState::Finished(any_agent::thread::TurnOutcome::Completed),
            model_steps: 2,
            elapsed_ms: Some(1200),
        };
        let snapshot = ThreadSnapshot::default();
        let markdown =
            "# 分析结果\n\n- 关键文件：`src/lib.rs`\n- 结论：**完成**\n\n```rust\nfn ok() {}\n```";
        let mut result = TurnResult::default();
        result.observe_for_test(&crate::ExecutionItem::new(
            "item-1".into(),
            crate::ItemStamp {
                thread_id: "child-1".into(),
                turn_id: "turn-42".into(),
                ordinal: 1,
                revision: 1,
                created_at: 10,
                updated_at: 10,
            },
            crate::ExecutionShape::Text(crate::ThreadTextItem::new(
                crate::ThreadTextChannel::Final,
                markdown.into(),
                Vec::new(),
                crate::ThreadContentLifecycle::completed(1),
            )),
        ));

        let msg = terminal_message(&thread, &snapshot, &turn, RuntimeEpoch::new(), 9, &result)?;
        assert_eq!(msg.payload.format(), "pl.studio.turn-report");
        assert_eq!(msg.payload.version(), 3);
        let payload_json: serde_json::Value = serde_json::from_str(msg.payload.content())?;
        assert_eq!(payload_json["childId"], "child-1");
        assert_eq!(payload_json["commitSequence"], 9);
        assert_eq!(payload_json["message"], markdown);

        let ContextContent::Text { text } = &msg.context[0] else {
            panic!("expected text context");
        };
        assert_eq!(
            text.as_ref(),
            format!(
                "[child_report] childId=child-1 outcome=completed contentState=complete\nreportRef={}\nturnId=turn-42 status=completed\nhistory: read_agent_session target=child-1 turnId=turn-42\n\n{markdown}",
                msg.id
            )
        );
        assert!(!text.starts_with('{'));
        assert!(!text.contains("runningTasks"));
        Ok(())
    }

    #[test]
    fn abnormal_report_omits_debug_turn_and_surfaces_nonempty_alerts() -> Result<()> {
        let thread = Thread::placeholder("child-a1");
        let turn = TurnRecord {
            turn_id: "turn-fail".into(),
            input_id: Some("inp-3".into()),
            state: TurnState::Failed {
                description: "upstream\ntimeout".into(),
                model_failure: None,
            },
            model_steps: 1,
            elapsed_ms: Some(500),
        };
        let mut snapshot = ThreadSnapshot::default();
        snapshot.tasks.insert(
            "task:call-7".into(),
            any_agent::thread::task::TaskRecord {
                id: "task:call-7".into(),
                kind: Default::default(),
                lifetime_owner: Default::default(),
                origin_program_id: None,
                process_domain: None,
                wake_interval: None,
                started_at_ms: None,
                finished_at_ms: None,
                parent_call_id: None,
                invocation: None,
                call_id: "call-7".into(),
                tool_id: "exec_command".into(),
                turn_id: "turn-fail".into(),
                revision: 1,
                status: any_agent::thread::task::TaskStatus::Running,
                cancel_requested: false,
                acknowledgement: None,
                external_epoch: None,
                started_sequence: None,
            },
        );
        snapshot.permissions.insert(
            "perm-1".into(),
            any_agent::thread::permissions::PermissionRecord {
                created_at: 1,
                updated_at: 1,
                response: None,
                id: "perm-1".into(),
                task_id: "task:call-7".into(),
                call_id: "call-7".into(),
                turn_id: "turn-fail".into(),
                tool_id: "exec_command".into(),
                revision: 1,
                payload: OpaquePayload::text("{}"),
                state: any_agent::thread::permissions::PermissionState::Denied,
            },
        );
        let mut result = TurnResult::default();
        result.observe_for_test(&crate::ExecutionItem::new(
            "c1".into(),
            crate::ItemStamp {
                thread_id: "child-a1".into(),
                turn_id: "turn-fail".into(),
                ordinal: 0,
                revision: 1,
                created_at: 5,
                updated_at: 5,
            },
            crate::ExecutionShape::Text(crate::ThreadTextItem::new(
                crate::ThreadTextChannel::Commentary,
                "准备运行命令".into(),
                Vec::new(),
                crate::ThreadContentLifecycle::completed(1),
            )),
        ));
        result.observe_for_test(&crate::ExecutionItem::new(
            "tool:call-7".into(),
            crate::ItemStamp {
                thread_id: "child-a1".into(),
                turn_id: "turn-fail".into(),
                ordinal: 1,
                revision: 1,
                created_at: 6,
                updated_at: 6,
            },
            crate::ExecutionShape::Tool(crate::ThreadToolItem::new(
                crate::ThreadToolInvocation::new(
                    "call-7".into(),
                    "exec_command".into(),
                    "{}".into(),
                ),
                crate::ThreadToolState::Failed(crate::FailedThreadTool::new(
                    6,
                    crate::ThreadToolFailure::new(
                        crate::ThreadToolFailureKind::Execution,
                        "denied".into(),
                    ),
                    None,
                )),
            )),
        ));
        let msg = terminal_message(&thread, &snapshot, &turn, RuntimeEpoch::new(), 3, &result)?;
        let ContextContent::Text { text } = &msg.context[0] else {
            panic!("expected text context");
        };
        assert!(
            !text.contains("TurnRecord"),
            "must not leak Rust Debug format: {text}"
        );
        assert!(text.starts_with(&format!(
            "[child_report] childId=child-a1 outcome=failed contentState=empty\nreportRef={}\n",
            msg.id
        )));
        assert!(text.contains("turnId=turn-fail inputId=inp-3 status=failed(upstream timeout)"));
        assert!(text.contains("runningTasks=1"));
        assert!(text.contains("本轮未提交最终报告。"));
        for process in ["task:call-7", "permissions=", "lastTool=", "准备运行命令"] {
            assert!(!text.contains(process), "{text}");
        }
        let payload: serde_json::Value = serde_json::from_str(msg.payload.content())?;
        assert!(
            payload["message"]
                .as_str()
                .unwrap()
                .contains("准备运行命令")
        );
        assert!(payload["lastTool"].is_object());
        Ok(())
    }

    #[test]
    fn review_report_context_delivers_full_findings_once_with_frozen_binding() -> Result<()> {
        let thread = Thread::placeholder("rev-1");
        let turn = TurnRecord {
            turn_id: "turn-9".into(),
            input_id: None,
            state: TurnState::Finished(any_agent::thread::TurnOutcome::Completed),
            model_steps: 2,
            elapsed_ms: None,
        };
        let mut snapshot = ThreadSnapshot::default();
        let assignment = pl_protocol::AgentWorkspaceAssignmentSnapshot {
            mode: pl_protocol::AgentWorkspaceMode::Review,
            project_root: "/tmp/ws".into(),
            root: "/tmp/ws".into(),
            writable_paths: None,
            worktree: None,
            review_target: Some(pl_protocol::AgentReviewTargetSnapshot {
                agent_id: "exec-1".into(),
                baseline: Some(pl_protocol::AgentReviewBaseline {
                    turn_id: "t-1".into(),
                    input_id: None,
                    terminal_sequence: 1,
                    commit_sequence: 1,
                    input_ordinal: 1,
                    message_sequence: 0,
                    consumed_messages: 0,
                    wake_messages_through: 0,
                    execution_sequence: 1,
                    continuation_id: None,
                }),
                feedback: None,
            }),
        };
        snapshot.extensions.insert(
            crate::workspace_receipt::EXTENSION.into(),
            any_agent::thread::extensions::ExtensionRecord {
                revision: 1,
                payload: crate::workspace_receipt::to_payload(&assignment)?,
            },
        );
        let profile = crate::AgentProfileSnapshot {
            profile_id: "reviewer".into(),
            display_name: "Reviewer".into(),
            description: "review".into(),
            when_to_use: "review".into(),
            system_instructions: String::new(),
            account_id: "acct-1".into(),
            model_id: "model-1".into(),
            effort: None,
            source: "builtin".into(),
            revision: "1".into(),
            content_hash: "d".into(),
            system: true,
            enabled: true,
            workspace_mode: pl_protocol::AgentWorkspaceMode::Review,
        };
        snapshot.extensions.insert(
            crate::model_route::AGENT_PROFILE_EXTENSION.into(),
            any_agent::thread::extensions::ExtensionRecord {
                revision: 1,
                payload: crate::model_route::encode_profile(&profile)?,
            },
        );
        let mut result = TurnResult::default();
        result.finish = Some(pl_tool::finish_turn::SavedFinishTurn {
            message: "FULL_REVIEW_FINDINGS".into(),
            review: Some(pl_tool::finish_turn::ReviewResult {
                disposition: ReviewDisposition::NeedsChanges,
                summary: "发现 2 处边界问题".into(),
                reviewed_version: "abc1234".into(),
            }),
            feedback_message: None,
        });
        let msg = terminal_message(&thread, &snapshot, &turn, RuntimeEpoch::new(), 5, &result)?;
        let ContextContent::Text { text } = &msg.context[0] else {
            panic!("expected text context");
        };
        assert_eq!(text.matches("FULL_REVIEW_FINDINGS").count(), 1);
        assert!(text.contains(
            "[review_report] childId=rev-1 turnId=turn-9 target=exec-1 targetTurnId=t-1 disposition=needsChanges status=completed"
        ));
        assert!(text.contains("reviewedVersion=abc1234"));
        assert!(!text.contains("发现 2 处边界问题"));
        assert!(text.contains("history: read_agent_session target=rev-1 turnId=turn-9"));
        Ok(())
    }
}
