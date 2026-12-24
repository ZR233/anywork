use std::collections::HashSet;

use pl_protocol::FirstOutputSource;

use pl_studio_statistics::{
    AcpGeneration, AgentExecutionKey, AgentId, AgentKey, AgentStatisticsRecord,
    AgentStatisticsSnapshot, AgentUsageTotals, Completeness, CostAssessment, CostCompleteness,
    CostEvidence, CostValue, Currency, DEFAULT_HISTORY_LIMIT, Decimal, Evidence, HistoryCursor,
    HistoryQuery, MAX_HISTORY_LIMIT, Money, ObservationUnit, Outcome, RunCorrelation, SessionId,
    Source, StatisticsAdmissionError, StatisticsError, StatisticsFact, StatisticsGapKind,
    StatisticsHealth, StatisticsInput, StatisticsPhase, StatisticsRecordKind, TerminalObservation,
    ThreadId, TimingObservation, UsageCosts, UsageCounters, UsageReportStatus,
};

fn agent_key() -> AgentKey {
    AgentKey {
        session_id: SessionId::new("same").unwrap(),
        agent_id: AgentId::new("same").unwrap(),
    }
}

fn acp_prompt(record_id: &str) -> TerminalObservation {
    TerminalObservation {
        record_id: record_id.into(),
        unit: ObservationUnit::AcpPrompt,
        source: Source::AcpTextEstimate,
        outcome: Outcome::Succeeded,
        completed_at: 1_700_000_000,
        purpose: None,
        account_id: Some("account".into()),
        account_name: None,
        configured_model: Some("configured".into()),
        sent_model: None,
        reported_model: None,
        effort: None,
        requested_service_tier: None,
        correlation: RunCorrelation {
            turn_id: Some("turn".into()),
            run_id: Some("run-3".into()),
        },
        call_count: None,
        usage: UsageCounters {
            output_tokens: Some(80),
            ..Default::default()
        },
        timing: TimingObservation {
            ttft_millis: None,
            decode_millis: None,
            response_millis: Some(2_000),
            first_output_source: FirstOutputSource::Incremental,
        },
        usage_status: UsageReportStatus::Missing,
        evidence: Evidence::Estimated,
        costs: UsageCosts::default(),
        acp_cost_scope: None,
        field_issues: Vec::new(),
    }
}

fn generation(record_id: &str, account_id: &str) -> AcpGeneration {
    let conversation_id = "conversation-uuid".to_owned();
    AcpGeneration {
        record_id: record_id.into(),
        prompt_record_id: "acp:7:3".into(),
        run_id: "run-3".into(),
        agent: agent_key(),
        account_id: account_id.into(),
        account_name: None,
        conversation_id,
        generation_index: 0,
        prompt_index: 3,
        completed_at: 1_700_000_000,
        costs: Default::default(),
        usage: UsageCounters {
            output_tokens: Some(120),
            ..Default::default()
        },
        timing: TimingObservation {
            ttft_millis: None,
            decode_millis: None,
            response_millis: Some(1_000),
            first_output_source: FirstOutputSource::Unobserved,
        },
        reported_model: Some("gemini-4-neon".into()),
        configured_model: Some("configured".into()),
        effort: None,
    }
}

#[test]
fn agent_identity_round_trips_and_keeps_the_id_types_apart() {
    let key = agent_key();
    assert_eq!(
        serde_json::to_value(&key).unwrap(),
        serde_json::json!({"sessionId": "same", "agentId": "same"})
    );
    let execution = AgentExecutionKey {
        agent: key.clone(),
        thread_id: ThreadId::new("same").unwrap(),
        instance_id: "exec-7f3a".into(),
    };
    let json = serde_json::to_value(&execution).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "agent": {"sessionId": "same", "agentId": "same"},
            "threadId": "same",
            "instanceId": "exec-7f3a",
        })
    );
    assert_eq!(
        serde_json::from_value::<AgentExecutionKey>(json).unwrap(),
        execution
    );
    // Equal bytes in another identity type are another key, never the same one.
    let child = AgentKey {
        session_id: SessionId::new("same").unwrap(),
        agent_id: AgentId::new("child").unwrap(),
    };
    assert_ne!(key, child);
    let mut keys = HashSet::new();
    keys.insert(key.clone());
    keys.insert(child.clone());
    keys.insert(key.clone());
    assert_eq!(keys.len(), 2);
    assert!(serde_json::from_value::<AgentKey>(serde_json::json!({"sessionId": "same"})).is_err());
}

#[test]
fn empty_snapshot_reports_unknown_instead_of_zero_consumption() {
    let snapshot = AgentStatisticsSnapshot::empty(agent_key(), "owner-1", 42);
    assert_eq!(snapshot.totals, AgentUsageTotals::default());
    assert_eq!(
        snapshot.totals.measured.output_tokens.completeness,
        Completeness::Unknown
    );
    assert_eq!(
        snapshot.costs.standard.completeness,
        CostCompleteness::Empty
    );
    assert_eq!(snapshot.costs.actual.completeness, CostCompleteness::Empty);
    assert_eq!(snapshot.health, StatisticsHealth::default());
    assert!(snapshot.active.is_none() && snapshot.last_completed.is_none());

    let json = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(json["agent"]["sessionId"], "same");
    assert_eq!(
        json["totals"]["measured"]["outputTokens"]["completeness"],
        "unknown"
    );
    assert_eq!(json["health"]["statisticsGap"], false);
    assert_eq!(
        serde_json::from_value::<AgentStatisticsSnapshot>(json).unwrap(),
        snapshot
    );
}

#[test]
fn invalid_facts_are_rejected_before_admission() {
    let mut blank = acp_prompt("acp:7:3");
    blank.record_id = "  ".into();
    assert_eq!(
        StatisticsFact::AcpTerminal(Box::new(blank)).validate(),
        Err(StatisticsAdmissionError::Invalid {
            reason: "terminal record id is empty",
        })
    );
    assert_eq!(
        StatisticsFact::AcpTerminal(Box::new(acp_prompt("acp:7:3"))).validate(),
        Ok(())
    );
    assert_eq!(StatisticsInput::ExecutionEnded.validate(), Ok(()));

    let mut negative = acp_prompt("acp:7:3");
    negative.costs.actual = CostAssessment {
        value: CostValue::Known {
            amount: Money {
                currency: Currency::new("USD").unwrap(),
                amount: Decimal::NEGATIVE_ONE,
            },
            evidence: CostEvidence::ProviderConfirmed,
        },
        ..CostAssessment::default()
    };
    assert_eq!(
        negative.validate(),
        Err(StatisticsAdmissionError::Invalid {
            reason: "cost amount must be non-negative",
        })
    );

    // 生成明细：身份为空、输出为零、计时无法与输出配对都在受理前拒绝。
    let mut blank_identity = generation("agy:account:conversation-uuid:0", "account");
    blank_identity.record_id = "  ".into();
    assert_eq!(
        StatisticsFact::AcpGeneration(Box::new(blank_identity)).validate(),
        Err(StatisticsAdmissionError::Invalid {
            reason: "generation identity is empty",
        })
    );
    let mut zero_output = generation("agy:account:conversation-uuid:0", "account");
    zero_output.usage.output_tokens = Some(0);
    assert_eq!(
        StatisticsFact::AcpGeneration(Box::new(zero_output)).validate(),
        Err(StatisticsAdmissionError::Invalid {
            reason: "generation output tokens must be positive",
        })
    );
    let mut unpaired = generation("agy:account:conversation-uuid:0", "account");
    unpaired.timing.response_millis = Some(0);
    assert_eq!(
        StatisticsFact::AcpGeneration(Box::new(unpaired)).validate(),
        Err(StatisticsAdmissionError::Invalid {
            reason: "generation timing cannot pair with its output tokens",
        })
    );
    assert_eq!(
        StatisticsFact::AcpGeneration(Box::new(generation(
            "agy:account:conversation-uuid:0",
            "account"
        )))
        .validate(),
        Ok(())
    );

    let mut over_full_context = pl_studio_statistics::LiveObservation {
        instance_id: "instance".into(),
        run_id: "run".into(),
        turn_id: None,
        purpose: None,
        transport_attempt: 0,
        source_sequence: 1,
        elapsed_ms: 0,
        output_tokens: None,
        context_used_tokens: Some(200_001),
        context_size_tokens: Some(200_000),
        phase: StatisticsPhase::Running,
        usage_status: UsageReportStatus::Partial,
        evidence: Evidence::Estimated,
    };
    assert_eq!(
        StatisticsInput::Live(over_full_context.clone()).validate(),
        Err(StatisticsAdmissionError::Invalid {
            reason: "live context usage exceeds its size",
        })
    );
    over_full_context.context_used_tokens = Some(200_000);
    assert_eq!(StatisticsInput::Live(over_full_context).validate(), Ok(()));
}

#[test]
fn a_generation_keeps_its_own_row_and_never_replaces_its_prompt() {
    let prompt = acp_prompt("acp:7:3");
    let generation = generation("agy:account:conversation-uuid:0", "account");
    let observation = generation.observation().expect("valid generation");
    assert_eq!(observation.unit, ObservationUnit::AcpGeneration);
    assert_eq!(observation.source, Source::AgYLog);
    assert_eq!(observation.evidence, Evidence::Measured);
    assert_eq!(observation.record_id, generation.record_id);
    assert_eq!(
        observation.correlation.run_id.as_deref(),
        Some(generation.run_id.as_str())
    );
    assert!(observation.acp_cost_scope.is_none(), "明细不携带费用范围");
    // 明细从不替换轮次终态：轮次保持自己的记录与估算身份。
    assert_eq!(prompt.record_id, "acp:7:3");
    assert_eq!(prompt.unit, ObservationUnit::AcpPrompt);
    assert_eq!(prompt.evidence, Evidence::Estimated);

    // 归属与身份只能由证据派生。
    let mut foreign = generation.clone();
    foreign.agent = AgentKey {
        session_id: SessionId::new("other").unwrap(),
        agent_id: AgentId::new("other").unwrap(),
    };
    assert_ne!(foreign.agent, generation.agent);
}

#[test]
fn a_generation_counts_one_internal_call_and_never_a_prompt() {
    let observation = generation("agy:account:conversation-uuid:0", "account")
        .observation()
        .expect("valid generation");
    let mut totals = AgentUsageTotals::default();
    totals
        .record(&observation)
        .expect("generation contribution");
    assert_eq!(totals.measured.output_tokens.known, 120);
    assert_eq!(totals.known_internal_api_calls.known, 1);
    assert_eq!(totals.acp_prompts.succeeded, 0);
    assert_eq!(totals.acp_prompts.failed, 0);
    assert_eq!(totals.estimated.output_tokens.known, 0);
}

#[test]
fn history_query_is_keyset_only_and_bounded() {
    let query = HistoryQuery::default();
    assert_eq!(
        (query.limit, query.cursor.is_none()),
        (DEFAULT_HISTORY_LIMIT, true)
    );
    assert_eq!(DEFAULT_HISTORY_LIMIT, 64);
    assert_eq!(MAX_HISTORY_LIMIT, 128);
    for limit in [0, 129, u32::MAX] {
        assert_eq!(
            HistoryQuery {
                cursor: None,
                limit,
                ..Default::default()
            }
            .validate(),
            Err(StatisticsError::InvalidPageLimit)
        );
    }
    for limit in [1, 128] {
        assert_eq!(
            HistoryQuery {
                cursor: None,
                limit,
                ..Default::default()
            }
            .validate(),
            Ok(())
        );
    }

    let record = AgentStatisticsRecord {
        recorded_at: 10,
        kind: StatisticsRecordKind::Native,
        observation: acp_prompt("acp:7:3"),
    };
    assert_eq!(
        record.cost_summary().standard.completeness,
        CostCompleteness::Unknown
    );
    assert_eq!(
        record.cost_summary().actual.completeness,
        CostCompleteness::Unknown
    );
    let cursor = record.cursor();
    assert_eq!(
        cursor,
        HistoryCursor {
            recorded_at: 10,
            kind: StatisticsRecordKind::Native,
            record_id: "acp:7:3".into(),
        }
    );
    assert_eq!(
        HistoryQuery {
            cursor: Some(cursor.clone()),
            limit: 64,
            ..Default::default()
        }
        .validate(),
        Ok(())
    );
    assert_eq!(
        HistoryQuery {
            cursor: Some(HistoryCursor {
                record_id: " ".into(),
                ..cursor
            }),
            limit: 64,
            ..Default::default()
        }
        .validate(),
        Err(StatisticsError::InvalidReference)
    );

    let mut kinds = [
        StatisticsRecordKind::Native,
        StatisticsRecordKind::LegacyEstimate,
        StatisticsRecordKind::Acp,
    ];
    kinds.sort();
    let labels: Vec<_> = kinds.into_iter().map(StatisticsRecordKind::label).collect();
    assert_eq!(labels, ["acp", "legacy", "native"]);
    let page = pl_studio_statistics::AgentStatisticsPage {
        items: vec![record.clone()],
        next_cursor: Some(cursor),
    };
    let json = serde_json::to_value(&page).unwrap();
    assert_eq!(json["items"][0]["recordedAt"], 10);
    assert_eq!(json["items"][0]["kind"], "native");
    assert_eq!(json["items"][0]["observation"]["usageStatus"], "missing");
    assert_eq!(json["nextCursor"]["recordId"], "acp:7:3");
    assert!(json.get("offset").is_none());
}

#[test]
fn health_flags_are_independent_and_permanent_gaps_are_known() {
    let mut health = StatisticsHealth::default();
    for kind in [
        StatisticsGapKind::LiveGap,
        StatisticsGapKind::StatisticsPending,
        StatisticsGapKind::ReadFailed,
        StatisticsGapKind::MeasurementUnavailable,
    ] {
        assert!(!kind.is_permanent());
        health.mark(kind);
        assert!(health.is_marked(kind));
    }
    assert_eq!(
        health,
        StatisticsHealth {
            live_gap: true,
            statistics_pending: true,
            statistics_gap: false,
            read_failed: true,
            measurement_unavailable: true,
            gaps_stale: false,
            admission_gaps: Vec::new(),
        }
    );
    for kind in [
        StatisticsGapKind::StatisticsGap,
        StatisticsGapKind::AdmissionFailed,
        StatisticsGapKind::Conflict,
        StatisticsGapKind::Overflow,
    ] {
        assert!(kind.is_permanent());
        let mut only = StatisticsHealth::default();
        only.mark(kind);
        assert_eq!(
            only,
            StatisticsHealth {
                statistics_gap: true,
                ..Default::default()
            }
        );
    }
    let json = serde_json::to_value(health).unwrap();
    assert_eq!(json["liveGap"], true);
    assert_eq!(json["measurementUnavailable"], true);
}

#[test]
fn statistics_enums_keep_their_stable_camel_case_labels() {
    for (source, label) in [
        (Source::NativeApi, "nativeApi"),
        (Source::AcpProtocol, "acpProtocol"),
        (Source::AcpTextEstimate, "acpTextEstimate"),
        (Source::AgYLog, "agYLog"),
        (Source::LegacyUnknown, "legacyUnknown"),
    ] {
        assert_eq!(serde_json::to_value(source).unwrap(), label);
    }
    assert_eq!(
        serde_json::to_value(Outcome::Cancelled).unwrap(),
        "cancelled"
    );
    assert_eq!(
        serde_json::to_value(ObservationUnit::AcpPrompt).unwrap(),
        "acpPrompt"
    );
    assert_eq!(
        serde_json::to_value(Evidence::Measured).unwrap(),
        "measured"
    );
    assert_eq!(
        serde_json::to_value(UsageReportStatus::LegacyUnknown).unwrap(),
        "legacyUnknown"
    );
    assert_eq!(
        serde_json::to_value(StatisticsInput::ExecutionEnded).unwrap(),
        "executionEnded"
    );
    let live = serde_json::to_value(StatisticsInput::Live(
        pl_studio_statistics::LiveObservation {
            instance_id: "instance".into(),
            run_id: "run".into(),
            turn_id: None,
            purpose: None,
            transport_attempt: 0,
            source_sequence: 1,
            elapsed_ms: 0,
            output_tokens: None,
            context_used_tokens: None,
            context_size_tokens: None,
            phase: StatisticsPhase::Running,
            usage_status: UsageReportStatus::Partial,
            evidence: Evidence::Estimated,
        },
    ))
    .unwrap();
    assert_eq!(live["live"]["instanceId"], "instance");
    assert_eq!(live["live"]["outputTokens"], serde_json::Value::Null);
    let terminal = serde_json::to_value(acp_prompt("acp:7:3")).unwrap();
    assert_eq!(terminal["recordId"], "acp:7:3");
    assert_eq!(terminal["costs"]["standard"]["value"]["kind"], "unknown");
    assert_eq!(terminal["costs"]["actual"]["value"]["kind"], "unknown");
    assert_eq!(terminal["correlation"]["runId"], "run-3");
    assert_eq!(
        serde_json::from_value::<TerminalObservation>(terminal).unwrap(),
        acp_prompt("acp:7:3")
    );
    assert_eq!(
        serde_json::to_value(TerminalObservation {
            usage: UsageCounters {
                output_tokens: Some(0),
                ..Default::default()
            },
            ..acp_prompt("acp:7:3")
        })
        .unwrap()["usage"]["outputTokens"],
        0,
        "a reported zero is serialized as zero, not null"
    );
}
