use anyhow::Result;
use pl_core::{
    context::{AgentMessageKind, OpaquePayload, ResourceAccess},
    thread::{inbox::ThreadMessage, input::InputState},
};
use pl_studio_runtime::{
    NativeSessionHost, NativeSessionImport, NativeSessionOptions, NativeSessionStart,
    history::{
        HistoryBodyRole, HistoryBusinessRowHead, HistoryDemand, HistoryEventKind,
        HistoryEventsQuery, HistoryLegacyAttemptCoverage, HistoryLegacyAttemptOutcome,
        HistoryLimits, HistoryStore, HistoryTimelineRole, HistoryTurnState, decode_event_envelope,
        read_event_body_bytes,
    },
};
use serde_json::Value;
use std::sync::Arc;

use pl_core::context::{ResourceReadError, ResourceReader, ResourceReference};
use tokio_util::sync::CancellationToken;

const ID: &str = "00000000-0000-0000-0000-000000000123";
const SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const CHECKPOINT: &[u8] = include_bytes!("fixtures/native-session-import/checkpoint.json");
const RESOURCE: &[u8] = b"external fixture resource\0\xff";

// 夹具由旧 PL ThreadHandle 和 SQLite writer 写入，再用旧 typed API 导出。
fn effects() -> Vec<Vec<u8>> {
    serde_json::from_slice::<Vec<Value>>(include_bytes!(
        "fixtures/native-session-import/effects.json"
    ))
    .unwrap()
    .into_iter()
    .map(|effect| serde_json::to_vec(&effect).unwrap())
    .collect()
}

#[derive(Debug)]
struct ResourceFixture(&'static [u8]);

impl ResourceReader for ResourceFixture {
    async fn read(
        &self,
        _reference: ResourceReference,
        _cancellation: CancellationToken,
    ) -> Result<Arc<[u8]>, ResourceReadError> {
        Ok(self.0.into())
    }
}

#[tokio::test]
async fn native_session_import_reopens_real_legacy_current_and_history() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("session");
    let effects = effects();
    let job = || NativeSessionImport {
        directory: &path,
        thread_id: ID,
        source_sha256: SHA256,
        checkpoint: CHECKPOINT,
        effects: &effects,
        resources: Some(ResourceAccess::new(ResourceFixture(RESOURCE))),
    };
    let receipt = job().run().await?;
    assert_eq!(
        (
            receipt.effect_count,
            receipt.pending_input_count,
            receipt.resource_count,
            receipt.turn_count
        ),
        (14, 1, 1, 2)
    );
    assert_eq!(receipt.attempts_without_billing, 1);
    assert_eq!(receipt.billing.len(), 1);
    let cost = &receipt.billing[0].accounting.estimated_costs()[0];
    assert_eq!((&*cost.currency, cost.amount), ("USD", 0.0012));
    assert!(job().run().await.is_err());
    assert!(path.join("current.json").is_file());
    assert!(path.join("history.sqlite").is_file());
    let calls = temp.path().join("calls");
    std::fs::create_dir(&calls)?;
    let host = NativeSessionHost::open(&calls).await?;
    let native = host
        .open_session(NativeSessionOptions {
            thread_id: ID.into(),
            root_thread_id: ID.into(),
            directory: path,
            start: NativeSessionStart::Restore,
            resources: Some(ResourceAccess::new(ResourceFixture(RESOURCE))),
        })
        .await?;
    assert!(native.restored());
    let snapshot = native.thread().snapshot();
    assert_eq!(snapshot.inputs[0].input.id, "pending-input");
    assert_eq!(snapshot.inbox.len(), 1);
    let reader = native.history();
    let turns = reader
        .turns_page(None, None, HistoryDemand::default())
        .await?;
    assert_eq!(turns.entries.len(), 2);
    let heads = turns
        .entries
        .iter()
        .map(|turn| {
            let HistoryBusinessRowHead::Turn(head) = &turn.head else {
                panic!("错误的 Turn head")
            };
            head
        })
        .collect::<Vec<_>>();
    for (id, input, terminal) in [
        ("completed-turn", None, 4),
        ("input:review-input:6", Some("review-input"), 10),
    ] {
        let head = heads
            .iter()
            .copied()
            .find(|head| head.turn_id == id)
            .unwrap();
        assert_eq!(
            (head.input_id.as_deref(), head.state),
            (input, HistoryTurnState::Completed)
        );
        let event = reader
            .read_event(
                head.detail_event_id.clone().unwrap(),
                HistoryDemand::default(),
            )
            .await?;
        let bytes = read_event_body_bytes(&reader, &event, "turn_detail", None)
            .await?
            .unwrap();
        let turn: pl_studio_runtime::Turn = serde_json::from_slice(&bytes)?;
        assert_eq!(
            (
                turn.thread_id.as_str(),
                turn.id.as_str(),
                turn.input_id.as_deref(),
                turn.revision
            ),
            (ID, id, input, terminal)
        );
    }
    let original = reader.inbox_receipt("legacy-child-report").await?.unwrap();
    assert_eq!(
        (original.sequence, original.source_id.as_str()),
        (1, "fixture-child")
    );
    original.verify_message(&ThreadMessage {
        id: "legacy-child-report".into(),
        source_id: "fixture-child".into(),
        kind: AgentMessageKind::Report,
        payload: OpaquePayload::text("原报告"),
        context: vec![],
    })?;
    assert_eq!(
        reader
            .inbox_receipt("legacy-pending-message")
            .await?
            .unwrap()
            .sequence,
        2
    );
    assert!(reader.inbox_receipt("legacy-child").await?.is_none());

    let input = reader
        .legacy_input_head("review-input", Some(turns.cut.clone()))
        .await?
        .unwrap();
    assert_eq!(
        (
            input.accepted_sequence,
            input.ordinal,
            input.admission_revision,
            input.revision
        ),
        (6, 1, 1, 2)
    );
    assert!(
        matches!(&input.state, InputState::Consumed { turn_id, .. } if turn_id == "input:review-input:6")
    );
    assert_eq!(
        reader
            .legacy_input_head("pending-input", None)
            .await?
            .unwrap()
            .accepted_sequence,
        12
    );
    assert!(reader.legacy_input_head("review", None).await?.is_none());

    let coverage_page = reader
        .legacy_attempt_accounting_page(
            "completed-turn",
            Some(turns.cut.clone()),
            None,
            HistoryDemand {
                max_rows: 1,
                ..HistoryDemand::default()
            },
        )
        .await?;
    assert!(coverage_page.entries.is_empty());
    assert_eq!(
        coverage_page.coverage,
        Some(HistoryLegacyAttemptCoverage {
            source_fence: 14,
            terminal_effect_sequence: Some(4),
            with_accounting: 1,
            without_accounting: 0,
            nonterminal: 0
        })
    );
    let paid = reader
        .legacy_attempt_accounting_page(
            "completed-turn",
            Some(coverage_page.cut.clone()),
            coverage_page.next.clone(),
            HistoryDemand::default(),
        )
        .await?;
    assert_eq!(paid.coverage, coverage_page.coverage);
    assert_eq!(paid.entries.len(), 1);
    assert_eq!(paid.entries[0].billing, receipt.billing[0]);
    assert_eq!(
        paid.entries[0].outcome,
        HistoryLegacyAttemptOutcome::Committed
    );
    assert!(paid.next.is_none());
    let mut prior_usage = pl_core::thread::UsageSummary::default();
    prior_usage.totals.inference_count = 2;
    prior_usage.totals.prompt_tokens = 1;
    let usage = reader
        .include_legacy_turn_usage(ID, "completed-turn", prior_usage)
        .await?;
    assert_eq!(usage.totals.inference_count, 2);
    assert_eq!(
        usage.totals.prompt_tokens,
        1 + receipt.billing[0].accounting.usage.input_tokens.unwrap()
    );
    assert_eq!(
        usage.pricing.estimated_costs[0].amount,
        receipt.billing[0].accounting.estimated_costs()[0].amount
    );
    assert!(usage.has_incomplete_usage());
    assert!(
        reader
            .legacy_attempt_accounting_page(
                "completed-turn-other",
                Some(coverage_page.cut.clone()),
                coverage_page.next,
                HistoryDemand::default()
            )
            .await
            .is_err()
    );
    let unbilled = reader
        .legacy_attempt_accounting_page(
            "input:review-input:6",
            None,
            None,
            HistoryDemand::default(),
        )
        .await?;
    assert!(unbilled.entries.is_empty());
    assert_eq!(
        unbilled.coverage,
        Some(HistoryLegacyAttemptCoverage {
            source_fence: 14,
            terminal_effect_sequence: Some(10),
            with_accounting: 0,
            without_accounting: 1,
            nonterminal: 0
        })
    );
    assert!(
        reader
            .legacy_attempt_accounting_page("completed", None, None, HistoryDemand::default())
            .await?
            .coverage
            .is_none()
    );
    assert!(
        host.call_ledger(pl_studio_runtime::NativeCallLedgerQuery {
            thread_id: ID,
            before: None
        })
        .await?
        .is_empty()
    );

    let page = reader
        .events_page(
            HistoryEventsQuery::Turn {
                turn_id: "completed-turn".into(),
            },
            Some(turns.cut),
            None,
            HistoryDemand::default(),
        )
        .await?;
    let mut text = Vec::new();
    for event in page
        .entries
        .iter()
        .rev()
        .filter(|event| event.timeline_role != HistoryTimelineRole::Hidden)
    {
        let envelope = decode_event_envelope(event)?;
        assert_eq!(envelope.turn_id.as_deref(), Some("completed-turn"));
        for body in envelope
            .bodies
            .iter()
            .filter(|body| body.role == HistoryBodyRole::Body.as_str())
        {
            let bytes = read_event_body_bytes(&reader, event, &body.key, None)
                .await?
                .unwrap();
            text.push(String::from_utf8(bytes)?);
        }
    }
    assert_eq!(text, ["已执行的输入", "旧 PL 已保存的回复"]);
    let costs = reader
        .costs_page(None, None, HistoryDemand::default())
        .await?;
    let [cost] = costs.entries.as_slice() else {
        panic!("应当恢复一笔可查询的旧费用")
    };
    let HistoryBusinessRowHead::Cost(head) = &cost.head else {
        panic!("错误的费用 head")
    };
    assert_eq!((&*head.currency, head.cost_total), ("USD", 0.0012));
    native.close().await?;
    host.close().await?;
    Ok(())
}

#[tokio::test]
async fn native_session_import_rejects_wrong_resource_and_effect_order() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("session");
    let input = effects();
    let job = |effects, bytes| NativeSessionImport {
        directory: &path,
        thread_id: ID,
        source_sha256: SHA256,
        checkpoint: CHECKPOINT,
        effects,
        resources: Some(ResourceAccess::new(ResourceFixture(bytes))),
    };
    assert!(job(&input, b"changed").run().await.is_err());
    assert!(!path.exists());
    let mut unordered = input.clone();
    unordered.swap(0, 1);
    assert!(job(&unordered, RESOURCE).run().await.is_err());
    assert!(!path.exists());
    for (offset, slot) in [
        (4_usize, "/inbox/0/sequence"),
        (5, "/inputs/0/value/acceptedSequence"),
    ] {
        let mut invalid = input.clone();
        let mut effect: Value = serde_json::from_slice(&input[offset])?;
        *effect.pointer_mut(slot).unwrap() = Value::from(99);
        invalid[offset] = serde_json::to_vec(&effect)?;
        let malformed = NativeSessionImport {
            directory: &path,
            thread_id: ID,
            source_sha256: SHA256,
            checkpoint: CHECKPOINT,
            effects: &invalid,
            resources: Some(ResourceAccess::new(ResourceFixture(RESOURCE))),
        };
        assert!(malformed.run().await.is_err());
        assert!(!path.exists());
    }
    Ok(())
}

// 旧 PL 8fd235ac 的 ThreadHandle 使用夹具模型与工具，正文经旧 SQLite typed API 导出。
#[tokio::test]
async fn native_session_import_projects_only_paired_legacy_tool_delivery() -> Result<()> {
    const TOOL_CHECKPOINT: &[u8] =
        include_bytes!("fixtures/native-session-import-tool/checkpoint.json");
    const TOOL_RESOURCE: &[u8] = b"retained stdout\0fixture\xff";
    const TURN: &str = "legacy-tool-turn";
    const CALL: &str = "legacy-original-call";
    let original: Vec<Value> = serde_json::from_slice(include_bytes!(
        "fixtures/native-session-import-tool/effects.json"
    ))?;
    let command: Value = serde_json::from_str(
        original[4]["deliveries"][0]["output"]["payload"]["content"]
            .as_str()
            .unwrap(),
    )?;
    let reference: ResourceReference = serde_json::from_value(command["stdoutResource"].clone())?;
    assert_eq!(original[4]["deliveries"][0]["callId"], CALL);

    let temp = tempfile::tempdir()?;
    let mut unmatched = original.clone();
    unmatched[4]["deliveries"][0]["callId"] = Value::from("unmatched-call");
    for (source, name) in [(&original, "paired"), (&unmatched, "unmatched")] {
        let effects = source
            .iter()
            .map(serde_json::to_vec)
            .collect::<Result<Vec<_>, _>>()?;
        let directory = temp.path().join(name);
        let resources = ResourceAccess::new(ResourceFixture(TOOL_RESOURCE));
        let receipt = NativeSessionImport {
            directory: &directory,
            thread_id: ID,
            source_sha256: SHA256,
            checkpoint: TOOL_CHECKPOINT,
            effects: &effects,
            resources: Some(resources.clone()),
        }
        .run()
        .await?;
        assert_eq!(receipt.resource_count, 1);
        let reader = HistoryStore::open_reader(
            directory.join("history.sqlite"),
            ID,
            HistoryLimits::default(),
        )
        .await?;
        let raw = reader
            .read_event("legacy:schema12:effect:5".into(), HistoryDemand::default())
            .await?;
        assert_eq!(raw.kind, HistoryEventKind::LegacyObserved);
        assert_eq!(
            read_event_body_bytes(&reader, &raw, "canonical_payload", None).await?,
            Some(effects[4].clone())
        );

        let events = reader
            .events_page(
                HistoryEventsQuery::Turn {
                    turn_id: TURN.into(),
                },
                None,
                None,
                HistoryDemand::default(),
            )
            .await?;
        let visible: Vec<_> = events
            .entries
            .iter()
            .rev()
            .filter(|event| event.timeline_role == HistoryTimelineRole::Boundary)
            .collect();
        let tools: Vec<_> = visible
            .iter()
            .copied()
            .filter(|event| event.kind == HistoryEventKind::ToolCompleted)
            .collect();
        if name == "unmatched" {
            assert!(tools.is_empty());
            reader.close().await;
            continue;
        }
        let [event] = tools.as_slice() else {
            panic!("缺少已配对的旧工具终态")
        };
        assert_eq!(
            (
                event.call_id.as_deref(),
                event.tool_name.as_deref(),
                event.turn_id.as_deref()
            ),
            (Some(CALL), Some("exec"), Some(TURN)),
        );
        assert_eq!(
            event.occurred_at,
            original[4]["committedAt"].as_i64().map(|at| at * 1000)
        );
        let kinds: Vec<_> = visible.iter().map(|event| &event.kind).collect();
        let tool_at = kinds
            .iter()
            .position(|kind| **kind == HistoryEventKind::ToolCompleted)
            .unwrap();
        assert!(kinds[..tool_at].contains(&&HistoryEventKind::ItemRecorded));
        assert!(kinds[tool_at + 1..].contains(&&HistoryEventKind::TextCompleted));

        assert!(matches!(
            pl_studio_runtime::timeline::decode_boundary_item(event),
            pl_studio_runtime::timeline::TimelineItem::StandaloneTool {
                call_id, tool_name, state, ..
            } if call_id == CALL && tool_name == "exec" && state == "succeeded"
        ));
        let envelope = decode_event_envelope(event)?;
        assert_eq!(envelope.data["state"]["kind"], "succeeded");
        assert_eq!(envelope.data["state"]["output"]["exitCode"], 17);
        for (role, expected) in [
            (HistoryBodyRole::ToolArguments, r#"{"operation":"fixture"}"#),
            (HistoryBodyRole::ToolOutput, "旧工具保存的正文"),
        ] {
            let body = envelope
                .bodies
                .iter()
                .find(|body| body.role == role.as_str())
                .unwrap();
            assert_eq!(
                read_event_body_bytes(&reader, event, &body.key, None)
                    .await?
                    .as_deref(),
                Some(expected.as_bytes())
            );
        }
        let artifacts = read_event_body_bytes(&reader, event, "tool.output-artifacts", None)
            .await?
            .unwrap();
        let artifacts: Vec<ResourceReference> = serde_json::from_slice(&artifacts)?;
        assert_eq!(artifacts, [reference.clone()]);
        assert_eq!(
            resources
                .read(&artifacts[0], CancellationToken::new())
                .await?
                .as_ref(),
            TOOL_RESOURCE
        );
        reader.close().await;
    }
    Ok(())
}
