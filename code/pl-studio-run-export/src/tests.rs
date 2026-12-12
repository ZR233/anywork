mod queue;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use any_agent::context::ResourceReference;
use any_agent::thread::{UsageSummary, current::RuntimeEpoch};
use anyhow::{Context, Result, ensure};
use pl_model::completion::InferenceBillingRecord;
use pl_model::model::{
    CostAssessment, CostEvidence, CostUnknownReason, CostValue, Currency, InferenceAccounting,
    Money, UsageCosts, UsageReport, ZeroCostReason, parse_decimal,
};
use pl_studio_protocol::history::{
    HistoryCut, HistoryEntityState, HistoryEventKind, HistoryEventMeta, HistoryEventRecord,
    HistoryOriginalInfo, HistorySingleVisibility, HistoryTimelineRole,
};
use pl_studio_protocol::prelude::{
    ChatAtomKind, ChatClassFilter, ChatDeliveryKind, ChatSourceId, ChatTerminalOutcome,
    ThreadTextChannel,
};
use pl_studio_protocol::run_capture::{
    CanonicalOriginal, CanonicalResource, CaptureFuture, CapturedHistory, LedgerFact,
    LedgerPosition, LiveEffect, MissingObligation, OriginalBytes, OriginalResource, OriginalsPage,
    RunCapture, RunHistoryWindow, RunLedgerSource, RunMembership, RunSettlement,
    UnsettledRunMember,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::Mutex;

use super::blob_sink::FsContentBlobSink;
use super::manifest::{validate_output_dir_preflight, write_run_manifest};
use super::reader::export_history_originals_window;
use super::types::{
    ChatItemHeaderExportV4, EventBodyV4, EventSourceV4, EventV4, ExportedBlobV4, ExportedContentV4,
    ManifestConfiguration, RunExportOptions, RunManifestV4, UsageCoverage, UsageMetricKey,
};
use super::usage::UsageAccumulator;
use super::{NewMemberRegistration, RetiredThreadCut, RunExporter};

const EVENT_SCHEMA: &str = "anywork.event/3";

fn frozen_settlement(run_id: &str) -> RunSettlement {
    RunSettlement {
        run_id: run_id.to_owned(),
        membership: RunMembership::Frozen,
        unsettled_members: Vec::new(),
    }
}

fn unconfirmed_settlement(run_id: &str, thread_id: &str) -> RunSettlement {
    RunSettlement {
        run_id: run_id.to_owned(),
        membership: RunMembership::Unconfirmed,
        unsettled_members: vec![UnsettledRunMember {
            thread_id: thread_id.to_owned(),
            obligations: vec![MissingObligation::FinalCut],
        }],
    }
}

/// Canonical input at the port boundary. Storage behavior is covered separately
/// by the real History owner and the CLI against SQLite.
struct FixtureHistory {
    thread_id: Arc<str>,
    signer: uuid::Uuid,
    rows: Arc<Mutex<Vec<CanonicalOriginal>>>,
}

impl FixtureHistory {
    fn new(thread_id: &str) -> Arc<Self> {
        Arc::new(Self {
            thread_id: Arc::from(thread_id),
            signer: uuid::Uuid::new_v4(),
            rows: Default::default(),
        })
    }

    fn append(&self, entries: Vec<CanonicalOriginal>) {
        self.rows.lock().unwrap().extend(entries);
    }

    fn another_reader(&self) -> Arc<Self> {
        Arc::new(Self {
            thread_id: self.thread_id.clone(),
            signer: uuid::Uuid::new_v4(),
            rows: self.rows.clone(),
        })
    }

    fn token(&self, sequence: u64) -> String {
        format!("{}:{sequence}", self.signer)
    }

    fn head(&self) -> u64 {
        self.rows
            .lock()
            .unwrap()
            .last()
            .map_or(0, |row| row.event.seq)
    }

    fn issue_window(self: &Arc<Self>) -> Arc<dyn RunHistoryWindow> {
        let sequence = self.head();
        Arc::new(FixtureWindow {
            source: self.clone(),
            position: CapturedHistory {
                cut: HistoryCut {
                    token: self.token(sequence),
                },
                sequence,
            },
        })
    }

    fn read_issued_position(
        &self,
        position: &CapturedHistory,
        pivot: u64,
    ) -> Result<OriginalsPage> {
        ensure!(
            position.cut.token == self.token(position.sequence),
            "cut belongs to a different reader or sequence"
        );
        let entries = self.rows.lock().unwrap();
        let mut rows = entries
            .iter()
            .filter(|row| (pivot + 1..=position.sequence).contains(&row.event.seq));
        let records = rows.by_ref().take(128).cloned().collect();
        Ok(OriginalsPage {
            records,
            has_more: rows.next().is_some(),
        })
    }
}

async fn admit_live_effect(
    capture: &dyn RunCapture,
    thread_id: &str,
    reader: Arc<dyn RunHistoryWindow>,
) -> Result<UsageSummary> {
    let usage = UsageSummary {
        applied_sequence: 1,
        ..Default::default()
    };
    let issued_receipt = reader.position().clone();
    ensure!(
        issued_receipt.sequence > 0,
        "live effect needs a History receipt"
    );
    capture
        .admit_live_handoff(LiveEffect {
            thread_id,
            sequence: 1,
            lifecycle: Ok(Vec::new()),
            usage: &usage,
            current_owner_id: "fixture-current-owner",
            current_revision: 1,
            history: Ok(reader.clone()),
        })
        .await;
    ensure!(
        reader.position().sequence == issued_receipt.sequence
            && reader.position().cut.token == issued_receipt.cut.token,
        "final cut must retain the exact History receipt admitted with the live effect"
    );
    Ok(usage)
}

struct FixtureWindow {
    source: Arc<FixtureHistory>,
    position: CapturedHistory,
}

impl RunHistoryWindow for FixtureWindow {
    fn thread_id(&self) -> &str {
        &self.source.thread_id
    }
    fn position(&self) -> &CapturedHistory {
        &self.position
    }
    fn head(&self) -> CaptureFuture<'_, Result<u64>> {
        Box::pin(async { Ok(self.source.head()) })
    }
    fn originals(&self, pivot: u64) -> CaptureFuture<'_, Result<OriginalsPage>> {
        Box::pin(async move { self.source.read_issued_position(&self.position, pivot) })
    }
}

struct FixtureResource {
    reference: ResourceReference,
    bytes: Arc<[u8]>,
}

impl FixtureResource {
    fn new(bytes: &[u8]) -> Result<Arc<Self>> {
        Ok(Arc::new(Self {
            reference: ResourceReference::new(
                format!("res-{}", uuid::Uuid::new_v4()),
                bytes.len() as u64,
                "text/plain".into(),
            )?,
            bytes: Arc::from(bytes),
        }))
    }
}

impl CanonicalResource for FixtureResource {
    fn reference(&self) -> &ResourceReference {
        &self.reference
    }

    fn open(&self) -> CaptureFuture<'_, Result<Box<dyn OriginalBytes>>> {
        Box::pin(async move {
            Ok(Box::new(FixtureBytes(std::io::Cursor::new(self.bytes.clone()))) as Box<_>)
        })
    }
}

struct FixtureBytes(std::io::Cursor<Arc<[u8]>>);

impl OriginalBytes for FixtureBytes {
    fn read<'a>(&'a mut self, buffer: &'a mut [u8]) -> CaptureFuture<'a, Result<usize>> {
        Box::pin(async move { Ok(std::io::Read::read(&mut self.0, buffer)?) })
    }
}

#[derive(Default)]
struct FixtureLedger(Vec<pl_model::runtime::ModelSubAttemptReceipt>);

impl RunLedgerSource for FixtureLedger {
    fn has_statistics_gap(&self) -> bool {
        false
    }
    fn committed_ticket(&self) -> Option<u64> {
        // Synthetic positive Calls persistence target for complete exporter fixtures.
        Some(1)
    }
    fn read_page<'a>(
        &'a self,
        _thread_id: &'a str,
        _run_id: &'a str,
        after: Option<&'a LedgerPosition>,
        _summary: &'a mut UsageSummary,
    ) -> CaptureFuture<'a, Result<Vec<LedgerFact>>> {
        Box::pin(async move {
            let start = match after {
                Some(pos) => {
                    self.0
                        .iter()
                        .position(|item| item.billing.inference_id == pos.inference_id)
                        .context("unrecognized ledger cursor")?
                        + 1
                }
                None => 0,
            };
            // One record per page exercises pagination even in small test runs.
            Ok(self
                .0
                .iter()
                .skip(start)
                .take(1)
                .map(|item| {
                    let billing = item.billing.clone();
                    let status = match billing.attempt.as_ref().unwrap().outcome {
                        pl_model::completion::InferenceAttemptOutcome::Succeeded => "committed",
                        pl_model::completion::InferenceAttemptOutcome::Failed => "failed",
                        pl_model::completion::InferenceAttemptOutcome::Cancelled => "cancelled",
                    };
                    LedgerFact {
                        position: LedgerPosition {
                            recorded_at: billing.recorded_at,
                            inference_id: billing.inference_id.clone(),
                        },
                        turn_id: item.turn_id.clone(),
                        billing,
                        status,
                    }
                })
                .collect())
        })
    }
}

fn export_options(
    cwd: &std::path::Path,
    studio_home: PathBuf,
    output_dir: PathBuf,
) -> RunExportOptions {
    RunExportOptions {
        configuration: ManifestConfiguration::User {
            config_file: studio_home.join("config.toml"),
            agents_dir: studio_home.join("agents"),
            acp_dir: studio_home.join("acp"),
            modes_dir: studio_home.join("modes"),
            mcp_host_dir: studio_home.join("mcp/host"),
        },
        output_dir,
        run_id: uuid::Uuid::new_v4().to_string(),
        cwd: cwd.to_path_buf(),
        studio_home,
        account_id: None,
        model_id: None,
        reasoning_effort: None,
        mode: None,
        max_model_steps: None,
        prompt_sha256: "a".repeat(64),
        skill_search: Default::default(),
    }
}

fn read_contents_manifest(
    root: &std::path::Path,
    manifest: &ExportedBlobV4,
) -> Result<Vec<ExportedContentV4>> {
    let bytes = std::fs::read(root.join(&manifest.path))?;
    ensure!(
        bytes.len() as u64 == manifest.byte_length,
        "contents manifest length mismatch"
    );
    ensure!(
        super::sha256_hex(&bytes) == manifest.sha256,
        "contents manifest hash mismatch"
    );
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let records = bytes
        .strip_suffix(b"\n")
        .context("contents manifest does not end with LF")?;
    records
        .split(|byte| *byte == b'\n')
        .map(|line| serde_json::from_slice(line).map_err(Into::into))
        .collect()
}

fn text_original(index: u64, channel: ThreadTextChannel, text: &str) -> Result<CanonicalOriginal> {
    let entity_id = format!("msg-{index}");
    let turn_id = format!("turn-{index}");
    let meta = HistoryEventMeta {
        entity_id: entity_id.clone(),
        entity_kind: ChatAtomKind::Text,
        delivery: ChatDeliveryKind::Foreground,
        state: HistoryEntityState::KnownTerminal {
            outcome: ChatTerminalOutcome::Completed,
        },
        started_at: None,
        finished_at: None,
        text_channel: Some(channel),
        model_recovery: None,
        single_visibility: Some(HistorySingleVisibility::Content),
        presentation_contract: None,
        source_order: None,
        content_present: Some(true),
        wait: None,
        tool: None,
    };
    let event = HistoryEventRecord {
        seq: index,
        event_id: format!("event-{index}"),
        kind: HistoryEventKind::TextCompleted,
        timeline_role: HistoryTimelineRole::Boundary,
        occurred_at: Some(index as i64),
        recorded_at: index as i64,
        run_id: Some("fixture-runtime".into()),
        turn_id: Some(turn_id.clone()),
        attempt_id: None,
        call_id: None,
        entity_id: Some(entity_id),
        message_id: Some(format!("om_{index}")),
        tool_name: None,
        source: Some(ChatSourceId::InboxMessage {
            source_id: "om".into(),
            message_id: format!("om_{index}"),
        }),
        original: Some(HistoryOriginalInfo {
            query_class: serde_json::to_string(&ChatClassFilter::All {})?,
            parent_id: None,
            original_kind: ChatAtomKind::Text,
            tool_name: None,
        }),
        row_scope: None,
        row_key: None,
        payload_schema: EVENT_SCHEMA.into(),
        payload_json: serde_json::to_string(&json!({
            "contract": EVENT_SCHEMA, "type": "text", "meta": meta, "turnId": turn_id,
            "data": { "channel": channel, "inputId": format!("bot:fixture:dm:om_{index}") },
            "text": text,
        }))?,
    };
    Ok(CanonicalOriginal {
        event,
        meta,
        resources: Vec::new(),
    })
}

#[test]
fn event_v4_writer_reader_is_independent_of_object_field_order() -> Result<()> {
    let history = text_original(1, ThreadTextChannel::Final, "original")?;
    let record = history.event;
    let event = EventV4 {
        schema_version: super::types::EVENTS_SCHEMA_VERSION,
        run_id: "field-order-run".into(),
        event_seq: 1,
        body: EventBodyV4::Completion {
            header: Box::new(ChatItemHeaderExportV4::from_history(&record)),
            atom: Box::new(history.meta),
            payload: ExportedBlobV4 {
                path: "contents/payload.bin".into(),
                byte_length: 7,
                sha256: "payload-sha".into(),
                media_type: Some("application/json".into()),
                encoding: "utf-8".into(),
            },
            contents_manifest: ExportedBlobV4 {
                path: "contents/manifest.bin".into(),
                byte_length: 8,
                sha256: "manifest-sha".into(),
                media_type: Some("application/x-ndjson".into()),
                encoding: "utf-8".into(),
            },
        },
        emitted_at: "2026-11-13T15:00:00.020Z".into(),
        thread_id: Some("thread-root".into()),
        source: EventSourceV4 {
            history_event_id: Some("event-1".into()),
            history_event_seq: Some(1),
            effect_seq: None,
            turn_id: Some("turn-1".into()),
            attempt_id: None,
            tool_call_id: None,
            current_owner_id: None,
            current_revision: None,
        },
    };
    let encoded = serde_json::to_string(&event)?;
    assert_eq!(serde_json::from_str::<EventV4>(&encoded)?, event);

    let body_first = r#"{"schemaVersion":4,"runId":"order-run","eventSeq":1,"type":"runStarted","data":{"runId":"order-run","build":{"version":"1.0.0","gitCommit":null,"target":"test"},"manifestSha256":"manifest"},"emittedAt":"2026-11-13T15:00:00.010Z","threadId":null,"source":{"historyEventId":null,"historyEventSeq":null,"effectSeq":null,"turnId":null,"attemptId":null,"toolCallId":null,"currentOwnerId":null,"currentRevision":null}}"#;
    let metadata_first = r#"{"emittedAt":"2026-11-13T15:00:00.010Z","source":{"historyEventId":null,"historyEventSeq":null,"effectSeq":null,"turnId":null,"attemptId":null,"toolCallId":null,"currentOwnerId":null,"currentRevision":null},"threadId":null,"data":{"manifestSha256":"manifest","build":{"target":"test","gitCommit":null,"version":"1.0.0"},"runId":"order-run"},"type":"runStarted","eventSeq":1,"runId":"order-run","schemaVersion":4}"#;
    let decoded_body_first: EventV4 = serde_json::from_str(body_first)?;
    let decoded_metadata_first: EventV4 = serde_json::from_str(metadata_first)?;
    assert_eq!(decoded_body_first, decoded_metadata_first);
    Ok(())
}

#[tokio::test]
async fn history_export_streams_body_directories_larger_than_one_page() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let reader = FixtureHistory::new("paged");
    let mut event = text_original(1, ThreadTextChannel::Final, "manifest original")?;
    let mut document: serde_json::Value = serde_json::from_str(&event.event.payload_json)?;
    let content = FixtureResource::new(b"x")?;
    let reference = content.reference();
    document["content"] = serde_json::to_value(
        (0..260)
            .map(|i| (format!("part.outputText.{i}"), &reference))
            .collect::<std::collections::BTreeMap<_, _>>(),
    )?;
    event.event.payload_json = serde_json::to_string(&document)?;
    event.resources = (0..260)
        .map(|i| OriginalResource {
            json_pointer: format!("/content/part.outputText.{i}"),
            content: content.clone(),
        })
        .collect();
    reader.append(vec![event]);
    let window = reader.issue_window();
    let mut sink = FsContentBlobSink::new(temp.path().join("manifest-export"));
    let page = export_history_originals_window(window.as_ref(), 0, &mut sink).await?;
    assert_eq!(page.records.len(), 1);
    assert!(!page.has_more);
    let manifest = read_contents_manifest(
        &temp.path().join("manifest-export"),
        &page.records[0].contents_manifest,
    )?;
    assert_eq!(manifest.len(), 260);
    assert!(
        manifest
            .iter()
            .all(|entry| &entry.resource_ref == reference && entry.byte_length == 1)
    );
    assert!(!manifest.iter().any(|entry| entry.json_pointer == "/text"));
    assert!(
        manifest
            .iter()
            .any(|entry| entry.json_pointer == "/content/part.outputText.259")
    );
    assert!(!window.position().cut.token.is_empty());
    Ok(())
}

fn aggregate(
    receipts: &[pl_model::runtime::ModelSubAttemptReceipt],
) -> super::usage::BuiltUsageExport {
    let mut acc = UsageAccumulator::default();
    for receipt in receipts {
        acc.record(&receipt.billing);
    }
    acc.finish(true, None, &[])
}

fn no_charge() -> UsageCosts {
    UsageCosts {
        standard: CostAssessment::unknown(CostUnknownReason::MissingPrice),
        actual: CostAssessment {
            value: CostValue::Zero {
                currency: None,
                reason: ZeroCostReason::NoCharge,
                evidence: CostEvidence::BillingPolicy,
            },
            tariff_snapshot: None,
            breakdown: None,
        },
    }
}

fn known_standard(currency: &str, amount: &str) -> CostAssessment {
    CostAssessment {
        value: CostValue::Known {
            amount: Money {
                currency: Currency::new(currency).unwrap(),
                amount: parse_decimal(amount).unwrap(),
            },
            evidence: CostEvidence::OfficialTariff,
        },
        tariff_snapshot: None,
        breakdown: None,
    }
}

fn aux_effect(
    sequence: u64,
    inference_id: &str,
    account_id: &str,
    model_id: Option<&str>,
    usage: UsageReport,
    costs: UsageCosts,
) -> Result<pl_model::runtime::ModelSubAttemptReceipt> {
    aux_accounting_effect(
        sequence,
        inference_id,
        account_id,
        model_id,
        InferenceAccounting {
            usage,
            costs,
            request_started_at: Some(1_763_000_000_000),
        },
        pl_model::completion::InferenceAttemptOutcome::Succeeded,
    )
}

fn aux_accounting_effect(
    sequence: u64,
    inference_id: &str,
    account_id: &str,
    model_id: Option<&str>,
    accounting: InferenceAccounting,
    outcome: pl_model::completion::InferenceAttemptOutcome,
) -> Result<pl_model::runtime::ModelSubAttemptReceipt> {
    use pl_model::completion::InferenceAttemptMetadata;
    Ok(pl_model::runtime::ModelSubAttemptReceipt {
        turn_id: None,
        attempt_id: inference_id.into(),
        logical_request_id: inference_id.into(),
        generation: 0,
        retry: 0,
        provider_failure: None,
        message: None,
        billing: InferenceBillingRecord {
            billing_context: None,
            legacy_accounting: None,
            attempt: Some(InferenceAttemptMetadata {
                logical_request_id: inference_id.into(),
                core_attempt_id: inference_id.into(),
                generation: 0,
                stage: pl_protocol::ProviderFailureStage::Stream,
                outcome,
                usage_is_terminal: true,
            }),
            inference_id: pl_model::runtime::model_sub_attempt_id(inference_id, 0),
            purpose: Some("title".to_string()),
            account_id: account_id.to_string(),
            account_display_name: None,
            model_id: model_id.map(str::to_string),
            model_observation: None,
            effort: None,
            requested_service_tier: None,
            context_window: None,
            accounting,
            prompt_generation: None,
            prompt_cache_policy: None,
            prefix_changed_reason: None,
            orchestration: Default::default(),
            timing: None,
            recorded_at: 1_763_000_000_100 + sequence as i64,
        },
    })
}

#[tokio::test]
async fn export_reads_all_ledger_pages_and_preserves_retry_outcomes() -> Result<()> {
    use pl_model::completion::InferenceAttemptOutcome;

    let dir = tempfile::tempdir()?;
    let history = FixtureHistory::new("t-idem");
    let exporter = RunExporter::start(export_options(
        dir.path(),
        dir.path().join("home"),
        dir.path().join("export"),
    ))
    .await?;
    let coordinator = exporter.capture_port();
    coordinator.enroll_root("t-idem");
    coordinator
        .register_member(NewMemberRegistration {
            root_thread_id: "t-idem".into(),
            thread_id: "t-idem".into(),
            agent_id: "agent".into(),
            parent_agent_id: None,
            parent_thread_id: None,
            role: None,
            workspace_id: "workspace".into(),
            spawn_tool_call_id: None,
            initial_effect_seq: 0,
            history: Ok(history.issue_window()),
        })
        .await;
    history.append(vec![text_original(
        1,
        ThreadTextChannel::ParentAgent,
        "live effect history receipt",
    )?]);
    let final_window = history.issue_window();
    let summary = admit_live_effect(coordinator.as_ref(), "t-idem", final_window.clone()).await?;
    // Replaying the accepted effect cannot require a replacement for its original lease.
    coordinator
        .admit_live_handoff(LiveEffect {
            thread_id: "t-idem",
            sequence: 1,
            lifecycle: Ok(Vec::new()),
            usage: &summary,
            current_owner_id: "fixture-current-owner",
            current_revision: 1,
            history: Err(anyhow::anyhow!("History lease already retired")),
        })
        .await;
    // Synthetic positive owner receipts: this fixture has no real Current/Directory writers.
    let runtime_epoch = RuntimeEpoch::new();
    coordinator.bind_member_epoch("t-idem", runtime_epoch);
    coordinator.record_thread_final_cut(RetiredThreadCut {
        run_id: coordinator.run_id().to_owned(),
        thread_id: "t-idem".into(),
        runtime_epoch,
        current_revision: Some(1),
        directory_ticket: 1,
        through_effect_seq: 1,
        history: final_window,
        summary,
        status: Some("closed".into()),
        aborted: false,
        error: None,
    });

    let receipt = |id, output, outcome| {
        aux_accounting_effect(
            1,
            id,
            "account",
            Some("model"),
            InferenceAccounting {
                usage: UsageReport {
                    input_tokens: Some(2),
                    output_tokens: Some(output),
                    ..Default::default()
                },
                costs: no_charge(),
                ..Default::default()
            },
            outcome,
        )
    };
    let calls = Arc::new(FixtureLedger(vec![
        receipt("failed", 2, InferenceAttemptOutcome::Failed)?,
        receipt("success", 3, InferenceAttemptOutcome::Succeeded)?,
    ]));
    let finalized = coordinator
        .finalize_run(frozen_settlement(coordinator.run_id()), calls, None)
        .await;
    assert!(finalized.is_released(), "{finalized:?}");
    let report = exporter.finish_report().await;
    assert!(report.trace_complete, "{:?}", report.artifacts);
    assert_eq!(
        report.settlement.status,
        super::types::CoverageStatus::Complete
    );
    let usage = report.usage.context("run did not export usage")?;
    assert_eq!(usage.totals.inference_count, Some(2));
    assert_eq!(usage.totals.output_tokens, Some(5));
    let events = std::fs::read_to_string(exporter.output_dir().join("events.jsonl"))?;
    let statuses = events
        .lines()
        .map(serde_json::from_str::<EventV4>)
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .filter_map(|event| match event.body {
            EventBodyV4::InferenceFinished { status, .. } => Some(status),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(statuses, ["failed", "committed"]);
    Ok(())
}

#[test]
fn unknown_usage_and_no_charge_preserve_frozen_model_identity() -> Result<()> {
    let r1 = aux_effect(
        1,
        "inf-1",
        "acct-a",
        Some("vendor/m1"),
        UsageReport {
            input_tokens: Some(100),
            output_tokens: None,
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
            reasoning_tokens: Some(0),
            total_tokens: Some(100),
        },
        UsageCosts {
            standard: CostAssessment::unknown(CostUnknownReason::MissingPrice),
            actual: CostAssessment::unknown(CostUnknownReason::UnknownBillingPolicy),
        },
    )?;
    let r2 = aux_effect(
        2,
        "inf-2",
        "acct-a",
        Some("vendor/m2"),
        UsageReport {
            input_tokens: Some(0),
            output_tokens: Some(0),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
            reasoning_tokens: Some(0),
            total_tokens: Some(0),
        },
        no_charge(),
    )?;
    let receipts = vec![r1, r2];
    let built = aggregate(&receipts);
    assert!(built.reconciled);
    assert!(!built.usage_complete);
    assert!(!built.cost_complete);
    assert_eq!(built.export.coverage, UsageCoverage::Complete);
    assert!(built.export.has_unknown_values);
    assert_eq!(built.export.totals.inference_count, Some(2));
    assert_eq!(built.export.totals.input_tokens, Some(100));
    assert_eq!(built.export.totals.output_tokens, None);
    assert_eq!(built.export.known_totals.output_tokens, 0);
    assert_eq!(built.export.costs.standard.unknown_calls, 2);
    assert_eq!(built.export.costs.actual.unknown_calls, 1);
    assert_eq!(built.export.costs.actual.zero_calls, 1);
    assert_eq!(built.export.by_model.len(), 2);
    // Model 2 (vendor/m2) retains frozen identity & NoCharge proves actual zero without assigning a currency.
    let m2 = built
        .export
        .by_model
        .iter()
        .find(|m| m.model_id.as_deref() == Some("vendor/m2"))
        .expect("vendor/m2 entry");
    assert_eq!(m2.totals.output_tokens, Some(0));
    assert_eq!(m2.costs.actual.zero_calls, 1);
    assert!(!m2.costs.actual.incomplete);
    assert!(m2.costs.actual.estimated_costs.is_empty());
    assert!(m2.unknown_fields.is_empty());
    let m1 = built
        .export
        .by_model
        .iter()
        .find(|m| m.model_id.as_deref() == Some("vendor/m1"))
        .expect("vendor/m1 entry");
    assert!(m1.unknown_fields.contains(&UsageMetricKey::OutputTokens));
    assert!(m1.costs.standard.incomplete);
    Ok(())
}

#[test]
fn export_preserves_non_usd_and_decimal_precision() -> Result<()> {
    let r_eur = aux_effect(
        1,
        "inf-eur",
        "acct-eur",
        Some("eu/model"),
        UsageReport {
            input_tokens: Some(10),
            output_tokens: Some(5),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
            reasoning_tokens: Some(0),
            total_tokens: Some(15),
        },
        UsageCosts {
            standard: known_standard("EUR", "0.1234567890123456789012345678"),
            ..no_charge()
        },
    )?;
    let built_eur = aggregate(&[r_eur]);
    assert!(built_eur.reconciled);
    assert!(built_eur.usage_complete);
    assert!(built_eur.cost_complete);
    let wire = serde_json::to_value(&built_eur.export)?;
    let known = &wire["costs"]["standard"]["estimatedCosts"][0];
    assert_eq!(known["currency"], "EUR");
    assert_eq!(known["amount"], "0.1234567890123456789012345678");
    assert!(wire["totals"].get("estimatedCostUsd").is_none());
    Ok(())
}

#[test]
fn contradictory_explicit_total_makes_usage_incomplete() -> Result<()> {
    let r_contradict = aux_effect(
        1,
        "inf-contradict",
        "acct-c",
        Some("m-c"),
        UsageReport {
            input_tokens: Some(10),
            output_tokens: Some(5),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
            reasoning_tokens: Some(0),
            total_tokens: Some(999),
        },
        no_charge(),
    )?;
    let built_contradict = aggregate(&[r_contradict]);
    assert!(built_contradict.reconciled);
    assert!(!built_contradict.usage_complete);
    assert_eq!(built_contradict.export.totals.total_tokens, None);
    Ok(())
}

#[test]
fn token_overflow_does_not_invalidate_known_cost() -> Result<()> {
    let r_big1 = aux_effect(
        1,
        "inf-b1",
        "acct-o",
        Some("m-o"),
        UsageReport {
            input_tokens: Some(u64::MAX),
            output_tokens: Some(0),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
            reasoning_tokens: Some(0),
            total_tokens: Some(u64::MAX),
        },
        no_charge(),
    )?;
    let r_big2 = aux_effect(
        2,
        "inf-b2",
        "acct-o",
        Some("m-o"),
        UsageReport {
            input_tokens: Some(1),
            output_tokens: Some(0),
            cache_read_tokens: Some(0),
            cache_write_tokens: Some(0),
            reasoning_tokens: Some(0),
            total_tokens: Some(1),
        },
        no_charge(),
    )?;
    let built_big = aggregate(&[r_big1, r_big2]);
    assert!(built_big.reconciled);
    assert!(!built_big.usage_complete);
    assert!(
        !built_big.export.costs.actual.incomplete,
        "token overflow must not invalidate known actual zero"
    );
    assert_eq!(built_big.export.totals.input_tokens, None);
    Ok(())
}

#[test]
fn empty_run_has_complete_zero_totals() -> Result<()> {
    let built_empty = aggregate(&[]);
    assert!(built_empty.reconciled);
    assert!(built_empty.usage_complete);
    assert!(built_empty.cost_complete);
    assert_eq!(built_empty.export.totals.inference_count, Some(0));
    assert_eq!(built_empty.export.costs.actual.zero_calls, 0);
    assert!(built_empty.export.costs.actual.estimated_costs.is_empty());
    Ok(())
}

#[tokio::test]
async fn conflicting_blobs_cannot_be_sealed() -> Result<()> {
    use super::blob_sink::{BlobChunkWriter, ContentBlobSink};
    let dir = tempfile::tempdir()?;
    let mut sink = FsContentBlobSink::new(dir.path().to_path_buf());
    let mut writer = sink.begin_blob().await?;
    writer.write_chunk(b"safe").await?;
    let target = dir
        .path()
        .join(format!("contents/{}.bin", super::sha256_hex(b"safe")));
    std::fs::write(&target, b"evil")?;
    assert!(writer.finish(None, "utf-8".into()).await.is_err());
    assert_eq!(
        std::fs::read(&target)?,
        b"evil",
        "never overwrite a conflicting hash target"
    );
    assert_eq!(
        std::fs::read_dir(dir.path().join("contents"))?.count(),
        1,
        "failed blob temporaries must be removed"
    );

    #[cfg(unix)]
    {
        let linked = tempfile::tempdir()?;
        let external = tempfile::tempdir()?;
        std::os::unix::fs::symlink(external.path(), linked.path().join("contents"))?;
        let mut sink = FsContentBlobSink::new(linked.path().to_path_buf());
        assert!(sink.begin_blob().await.is_err());
        assert_eq!(std::fs::read_dir(external.path())?.count(), 0);
    }
    Ok(())
}

#[tokio::test]
async fn frozen_membership_and_ledger_receipt_seal_complete_run_capture() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let history = FixtureHistory::new("t-independent-drain");
    let exporter = RunExporter::start(export_options(
        dir.path(),
        dir.path().join("home"),
        dir.path().join("export"),
    ))
    .await?;
    let capture = exporter.capture_port();
    capture.enroll_root("t-independent-drain");
    capture
        .register_member(NewMemberRegistration {
            root_thread_id: "t-independent-drain".into(),
            thread_id: "t-independent-drain".into(),
            agent_id: "agent-independent-drain".into(),
            parent_agent_id: None,
            parent_thread_id: None,
            role: Some("root".into()),
            workspace_id: "workspace".into(),
            spawn_tool_call_id: None,
            initial_effect_seq: 0,
            history: Ok(history.issue_window()),
        })
        .await;
    history.append(vec![text_original(
        1,
        ThreadTextChannel::ParentAgent,
        "live effect history receipt",
    )?]);
    let final_window = history.issue_window();
    let summary = admit_live_effect(
        capture.as_ref(),
        "t-independent-drain",
        final_window.clone(),
    )
    .await?;
    // Synthetic positive owner receipts: this fixture has no real Current/Directory writers.
    let runtime_epoch = RuntimeEpoch::new();
    capture.bind_member_epoch("t-independent-drain", runtime_epoch);
    capture.record_thread_final_cut(RetiredThreadCut {
        run_id: capture.run_id().to_owned(),
        thread_id: "t-independent-drain".into(),
        runtime_epoch,
        current_revision: Some(1),
        directory_ticket: 1,
        through_effect_seq: 1,
        history: final_window,
        summary,
        status: Some("closed".into()),
        aborted: false,
        error: None,
    });

    let receipt = aux_accounting_effect(
        1,
        "independent-run-receipt",
        "account",
        Some("model"),
        InferenceAccounting {
            usage: UsageReport {
                input_tokens: Some(1),
                output_tokens: Some(2),
                ..Default::default()
            },
            costs: no_charge(),
            ..Default::default()
        },
        pl_model::completion::InferenceAttemptOutcome::Succeeded,
    )?;
    let finalized = capture
        .finalize_run(
            frozen_settlement(capture.run_id()),
            Arc::new(FixtureLedger(vec![receipt])),
            None,
        )
        .await;
    assert!(finalized.is_released(), "{finalized:?}");
    let report = exporter.finish_report().await;
    assert!(
        report.trace_complete,
        "frozen membership, the final cut and the committed ledger receipt must seal the run: {:?}",
        report.artifacts
    );
    assert_eq!(
        report.settlement.status,
        super::types::CoverageStatus::Complete
    );
    assert_eq!(
        report
            .usage
            .as_ref()
            .context("run has no usage")?
            .totals
            .inference_count,
        Some(1)
    );
    assert!(report.trace.sealed);
    let events = std::fs::read_to_string(exporter.output_dir().join("events.jsonl"))?;
    let last: EventV4 = serde_json::from_str(
        events
            .lines()
            .last()
            .context("export has no terminal event")?,
    )?;
    assert!(matches!(last.body, EventBodyV4::RunSealed { .. }));
    Ok(())
}

#[tokio::test]
async fn unconfirmed_membership_reclaims_writer_and_retained_history() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let history = FixtureHistory::new("t-idem");
    let retained = Arc::downgrade(&history);
    let exporter = RunExporter::start(export_options(
        dir.path(),
        dir.path().join("home"),
        dir.path().join("export"),
    ))
    .await?;
    let coordinator = exporter.capture_port();
    coordinator.enroll_root("t-idem");
    coordinator
        .register_member(NewMemberRegistration {
            root_thread_id: "t-idem".into(),
            thread_id: "t-idem".into(),
            agent_id: "agent-idem".into(),
            parent_agent_id: None,
            parent_thread_id: None,
            role: Some("root".into()),
            workspace_id: "ws-1".into(),
            spawn_tool_call_id: None,
            initial_effect_seq: 0,
            history: Ok(history.issue_window()),
        })
        .await;
    drop(history);
    assert!(retained.upgrade().is_some());
    let finalized = coordinator
        .finalize_run(
            unconfirmed_settlement(coordinator.run_id(), "t-idem"),
            Arc::new(FixtureLedger::default()),
            Some(std::time::Instant::now() + Duration::from_secs(5)),
        )
        .await;
    assert!(finalized.is_released(), "{finalized:?}");
    let report = exporter.finish_report().await;
    assert!(!report.trace_complete);
    assert!(!report.trace.sealed);
    assert_eq!(
        report.settlement.status,
        super::types::CoverageStatus::Partial
    );
    assert!(report.artifacts.coverage_reasons.iter().any(|reason| {
        reason.code == super::types::CoverageReasonCode::MemberSettlement
            && reason.thread_id.as_deref() == Some("t-idem")
    }));
    assert!(
        !exporter.cancellation().is_cancelled(),
        "missing member settlement is a partial coverage fact, not an exporter I/O failure"
    );
    assert!(
        retained.upgrade().is_none(),
        "writer stopped and dropped the session lease"
    );
    Ok(())
}

#[test]
fn manifest_preflight_redaction_and_readonly_toml_fallback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let existing_empty = dir.path().join("empty-dir");
    std::fs::create_dir_all(&existing_empty)?;
    validate_output_dir_preflight(&existing_empty)?;

    let not_created = dir.path().join("brand-new/sub");
    validate_output_dir_preflight(&not_created)?;
    assert!(
        !not_created.exists(),
        "preflight must remain read-only without creating output_dir"
    );

    let non_empty = dir.path().join("non-empty");
    std::fs::create_dir_all(&non_empty)?;
    std::fs::write(non_empty.join("sentinel.txt"), b"keep")?;
    assert!(validate_output_dir_preflight(&non_empty).is_err());

    let regular_file = dir.path().join("plain-file");
    std::fs::write(&regular_file, b"keep")?;
    assert!(validate_output_dir_preflight(&regular_file).is_err());

    #[cfg(unix)]
    {
        let symlink_target = dir.path().join("sym-target");
        std::fs::create_dir_all(&symlink_target)?;
        let symlink_out = dir.path().join("sym-out");
        std::os::unix::fs::symlink(&symlink_target, &symlink_out)?;
        assert!(validate_output_dir_preflight(&symlink_out).is_err());
    }

    let home = dir.path().join("studio-home");
    std::fs::create_dir_all(&home)?;
    std::fs::write(
        home.join("config.toml"),
        r#"
[skills]
enabled = false
external_dirs = ["/opt/ext-skills"]

[skills.system]
enabled = false

[models.accounts.acct1]
bearer_token_env = "ANYWK_SAFE_ENV_NAME"
bearer_token = "inline-secret-token-should-disappear"
http_headers = { "Authorization" = "Bearer secret", "X-Custom" = "val" }
"#,
    )?;
    let out = dir.path().join("manifest-out");
    std::fs::create_dir_all(&out)?;
    let mut options = export_options(dir.path(), home, out);
    options.account_id = Some("acct1".into());
    options.model_id = Some("m1".into());
    options.mode = Some("mode.simple".into());
    let (manifest, _sha) = write_run_manifest(&options)?;
    assert_eq!(manifest.invocation.max_model_steps, None);
    assert!(!manifest.skill_search.skills_enabled);
    assert!(!manifest.skill_search.system_enabled);
    assert_eq!(manifest.skill_search.external_dirs, vec!["/opt/ext-skills"]);
    let manifest_text = serde_json::to_string(&manifest)?;
    assert!(!manifest_text.contains("inline-secret-token-should-disappear"));
    assert!(!manifest_text.contains("Bearer secret"));
    assert!(
        manifest
            .config_inputs
            .iter()
            .all(|entry| entry.redacted_summary.is_none())
    );
    let config_entry = &manifest.config_inputs[0];
    assert_eq!(
        config_entry.sha256.as_deref(),
        Some(
            super::sha256_hex(&std::fs::read(
                manifest.invocation.studio_home.clone() + "/config.toml"
            )?)
            .as_str()
        )
    );
    Ok(())
}

#[tokio::test]
async fn retired_child_backfills_with_the_final_reader_and_frozen_cut() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let studio_home = dir.path().join("home");
    std::fs::create_dir_all(&studio_home)?;
    let workspace = dir.path().join("task");
    std::fs::create_dir_all(&workspace)?;

    let root_thread_id = "parent-thread";
    let child_thread_id = "closed-child-thread";
    let root_history = FixtureHistory::new(root_thread_id);
    let history_reader = FixtureHistory::new(child_thread_id);
    let exporter = RunExporter::start(export_options(
        &workspace,
        studio_home,
        dir.path().join("export"),
    ))
    .await?;
    let coord = exporter.capture_port();
    coord.enroll_root(root_thread_id);
    coord
        .register_member(NewMemberRegistration {
            root_thread_id: root_thread_id.into(),
            thread_id: root_thread_id.into(),
            agent_id: "parent".into(),
            parent_agent_id: None,
            parent_thread_id: None,
            role: Some("root".into()),
            workspace_id: "ws-root".into(),
            spawn_tool_call_id: None,
            initial_effect_seq: 0,
            history: Ok(root_history.issue_window()),
        })
        .await;
    let root_epoch = RuntimeEpoch::new();
    coord.bind_member_epoch(root_thread_id, root_epoch);
    assert_eq!(
        coord.record_thread_final_cut(RetiredThreadCut {
            run_id: coord.run_id().to_owned(),
            thread_id: root_thread_id.into(),
            runtime_epoch: root_epoch,
            current_revision: Some(0),
            directory_ticket: 0,
            through_effect_seq: 0,
            history: root_history.issue_window(),
            summary: UsageSummary::default(),
            status: Some("closed".into()),
            aborted: false,
            error: None,
        }),
        super::CutAdmission::Accepted
    );
    coord
        .register_member(NewMemberRegistration {
            root_thread_id: root_thread_id.into(),
            thread_id: child_thread_id.into(),
            agent_id: "child-agent".into(),
            parent_agent_id: Some("parent".into()),
            parent_thread_id: Some("parent-thread".into()),
            role: Some("child".into()),
            workspace_id: "ws-closed".into(),
            spawn_tool_call_id: Some("spawn".into()),
            initial_effect_seq: 0,
            history: Ok(history_reader.issue_window()),
        })
        .await;
    let huge_text = "中".repeat(320 * 1024);
    let mut events = Vec::new();
    for idx in 1..=257u64 {
        let content = if idx == 257 {
            huge_text.clone()
        } else {
            format!("message-{idx}")
        };
        let mut event = text_original(idx, ThreadTextChannel::ParentAgent, &content)?;
        if idx == 257 {
            let content = FixtureResource::new(content.as_bytes())?;
            let mut document: serde_json::Value = serde_json::from_str(&event.event.payload_json)?;
            document["text"] = serde_json::to_value(content.reference())?;
            event.event.payload_json = serde_json::to_string(&document)?;
            event.resources.push(OriginalResource {
                json_pointer: "/text".into(),
                content,
            });
        }
        events.push(event);
    }
    let expected_receipt = br#"{"body":"private original tool result"}"#;
    let receipt_content = FixtureResource::new(expected_receipt)?;
    let receipt = receipt_content.reference().clone();
    let mut tool = text_original(258, ThreadTextChannel::Final, "public tool result")?;
    tool.event.kind = HistoryEventKind::ToolCompleted;
    tool.event.timeline_role = HistoryTimelineRole::Work;
    tool.event.call_id = Some("export-tool".into());
    tool.event.tool_name = Some("probe".into());
    let original = tool.event.original.as_mut().expect("original fixture");
    original.original_kind = ChatAtomKind::ToolCall;
    original.tool_name = tool.event.tool_name.clone();
    tool.meta.entity_kind = ChatAtomKind::ToolCall;
    tool.meta.text_channel = None;
    tool.meta.single_visibility = None;
    tool.event.payload_json = serde_json::to_string(&json!({
        "contract": EVENT_SCHEMA, "type": "tool", "meta": tool.meta, "receiptRef": receipt,
        "result": "public tool result",
    }))?;
    tool.resources.push(OriginalResource {
        json_pointer: "/receiptRef".into(),
        content: receipt_content,
    });
    let tool_event_id = tool.event.event_id.clone();
    let expected_payload = tool.event.payload_json.clone();
    events.push(tool);
    history_reader.append(events);
    let final_reader = history_reader.another_reader();
    let final_window = final_reader.issue_window();
    assert!(
        history_reader
            .read_issued_position(final_window.position(), 0)
            .is_err(),
        "the registration reader must reject a terminal reader's cut"
    );
    final_reader.append(vec![text_original(
        259,
        ThreadTextChannel::Final,
        "after final cut",
    )?]);
    assert_eq!(final_window.head().await?, 259);
    let final_token = final_window.position().cut.clone();
    let summary = admit_live_effect(coord.as_ref(), child_thread_id, final_window.clone()).await?;
    // Synthetic positive owner receipts: this fixture has no real Current/Directory writers.
    let runtime_epoch = RuntimeEpoch::new();
    coord.bind_member_epoch(child_thread_id, runtime_epoch);
    assert_eq!(
        coord.record_thread_final_cut(RetiredThreadCut {
            run_id: coord.run_id().to_owned(),
            thread_id: child_thread_id.into(),
            runtime_epoch,
            current_revision: Some(1),
            directory_ticket: 1,
            through_effect_seq: 1,
            history: final_window,
            summary,
            status: Some("closed".into()),
            aborted: false,
            error: None,
        }),
        super::CutAdmission::Accepted
    );
    let expected_hash = hex::encode(Sha256::digest(huge_text.as_bytes()));
    let finalized = coord
        .finalize_run(
            frozen_settlement(coord.run_id()),
            Arc::new(FixtureLedger::default()),
            None,
        )
        .await;
    assert!(finalized.is_released(), "{finalized:?}");
    let report = exporter.finish_report().await;
    assert!(report.trace_complete, "{:?}", report.artifacts);
    assert_eq!(
        report.settlement.status,
        super::types::CoverageStatus::Complete
    );
    let out_dir = exporter.output_dir().to_path_buf();
    let exported: Vec<EventV4> = std::fs::read_to_string(out_dir.join("events.jsonl"))?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    let Some(EventBodyV4::RunSealed { members, .. }) = exported.last().map(|event| &event.body)
    else {
        anyhow::bail!("archive did not end with RunSealed");
    };
    assert_eq!(members.len(), 2);
    let child_cut = members
        .iter()
        .find(|member| member.thread_id == child_thread_id)
        .context("sealed child is missing")?;
    assert_eq!(child_cut.history_cut.cut, final_token);
    assert_eq!(child_cut.history_cut.history_seq, 258);
    assert!(
        exported
            .iter()
            .all(|event| event.source.history_event_seq.is_none_or(|seq| seq <= 258))
    );
    let completions = exported
        .iter()
        .filter_map(|event| match &event.body {
            EventBodyV4::Completion {
                atom,
                payload,
                contents_manifest,
                ..
            } => Some((event, atom, payload, contents_manifest)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(completions.len(), 258);
    assert!(
        completions
            .iter()
            .filter(|(event, ..)| event.source.history_event_id.as_deref() != Some(&tool_event_id))
            .all(|(event, atom, ..)| event.source.history_event_id.is_some()
                && event.source.history_event_seq.is_some()
                && atom.entity_kind == ChatAtomKind::Text
                && atom.started_at.is_none()
                && atom.finished_at.is_none())
    );
    let (_, _, payload, contents_manifest) = completions
        .iter()
        .find(|(_, _, _, manifest)| {
            read_contents_manifest(&out_dir, manifest).is_ok_and(|contents| {
                contents
                    .iter()
                    .any(|content| content.sha256 == expected_hash)
            })
        })
        .context("huge original was not exported")?;
    let contents = read_contents_manifest(&out_dir, contents_manifest)?;
    let blob_path = out_dir.join(format!("contents/{expected_hash}.bin"));
    let exported_bytes = std::fs::read(&blob_path)?;
    assert_eq!(exported_bytes.len(), huge_text.len());
    assert_eq!(exported_bytes, huge_text.as_bytes());
    assert!(
        contents
            .iter()
            .any(|content| content.sha256 == expected_hash
                && content.byte_length == huge_text.len() as u64
                && content.encoding == "utf-8")
    );
    let payload_bytes = std::fs::read(out_dir.join(&payload.path))?;
    let payload: serde_json::Value = serde_json::from_slice(&payload_bytes)?;
    assert_eq!(payload["contract"], EVENT_SCHEMA);
    let text: ResourceReference = serde_json::from_value(payload["text"].clone())?;
    assert!(
        contents
            .iter()
            .any(|content| { content.json_pointer == "/text" && content.resource_ref == text })
    );
    let (event, atom, payload, manifest) = completions
        .iter()
        .find(|(event, ..)| event.source.history_event_id.as_deref() == Some(&tool_event_id))
        .context("completed tool original was not exported")?;
    assert_eq!(event.source.history_event_seq, Some(258));
    assert_eq!(atom.entity_kind, ChatAtomKind::ToolCall);
    let payload_bytes = std::fs::read(out_dir.join(&payload.path))?;
    assert_eq!(payload_bytes, expected_payload.as_bytes());
    let document: serde_json::Value = serde_json::from_slice(&payload_bytes)?;
    let entries = read_contents_manifest(&out_dir, manifest)?;
    let entry = entries
        .iter()
        .find(|entry| entry.json_pointer == "/receiptRef")
        .context("tool receipt is missing from the contents manifest")?;
    assert_eq!(document.pointer(&entry.json_pointer), Some(&json!(receipt)));
    assert_eq!(entry.resource_ref, receipt);
    let receipt_bytes = std::fs::read(out_dir.join(&entry.path))?;
    assert_eq!(receipt_bytes, expected_receipt);
    assert_eq!(entry.byte_length, receipt_bytes.len() as u64);
    assert_eq!(entry.sha256, super::sha256_hex(&receipt_bytes));
    Ok(())
}

#[test]
fn golden_fixtures_roundtrip_and_sha256_integrity() -> Result<()> {
    let fixture_root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/run-export/v4");
    let run_bytes = std::fs::read(fixture_root.join("run.json"))?;
    let manifest: RunManifestV4 = serde_json::from_slice(&run_bytes)?;
    assert_eq!(manifest.schema_version, 4);
    let expected_manifest_sha = hex::encode(Sha256::digest(&run_bytes));

    let events_bytes = std::fs::read(fixture_root.join("events.jsonl"))?;
    let expected_events_sha = hex::encode(Sha256::digest(&events_bytes));
    let events_text = String::from_utf8(events_bytes)?;
    let events: Vec<EventV4> = events_text
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<Vec<_>, _>>()?;
    assert!(!events.is_empty());
    for (idx, event) in events.iter().enumerate() {
        assert_eq!(event.event_seq, idx as u64 + 1);
    }

    match &events[0].body {
        super::types::EventBodyV4::RunStarted {
            manifest_sha256, ..
        } => assert_eq!(manifest_sha256, &expected_manifest_sha),
        other => anyhow::bail!("expected runStarted first, got {other:?}"),
    }

    // Verify all referenced payload + content blobs exist with matching SHA-256 and byte length.
    for event in &events {
        if let super::types::EventBodyV4::Completion {
            payload,
            contents_manifest,
            ..
        } = &event.body
        {
            let p_bytes = std::fs::read(fixture_root.join(&payload.path))?;
            assert_eq!(p_bytes.len() as u64, payload.byte_length);
            assert_eq!(hex::encode(Sha256::digest(&p_bytes)), payload.sha256);
            let document: serde_json::Value = serde_json::from_slice(&p_bytes)?;
            assert_eq!(document["contract"], EVENT_SCHEMA);
            let contents = read_contents_manifest(&fixture_root, contents_manifest)?;
            assert!(!contents.is_empty());
            for content in contents {
                assert_eq!(
                    document.pointer(&content.json_pointer),
                    Some(&serde_json::to_value(&content.resource_ref)?)
                );
                let c_bytes = std::fs::read(fixture_root.join(&content.path))?;
                assert_eq!(c_bytes.len() as u64, content.byte_length);
                assert_eq!(hex::encode(Sha256::digest(&c_bytes)), content.sha256);
            }
        }
    }

    // This checked-in result is a historical v4 fixture. Keep its v4 wire shape
    // instead of deserializing it into the current v5 result type.
    let result: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture_root.join("result.json"))?)?;
    assert_eq!(result["schemaVersion"], 4);
    assert_eq!(result["traceComplete"], true);
    assert_eq!(result["usageComplete"], true);
    assert_eq!(result["costComplete"], true);
    assert_eq!(result["trace"]["eventsSha256"], expected_events_sha);
    assert_eq!(result["trace"]["eventCount"], events.len() as u64);
    Ok(())
}
