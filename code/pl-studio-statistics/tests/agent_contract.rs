use std::collections::HashSet;

use pl_protocol::FirstOutputSource;
use pl_studio_statistics::{
    AcpCostObservation, AcpMeasurement, AgentCostSummary, AgentExecutionKey, AgentId, AgentKey,
    AgentStatisticsRecord, AgentStatisticsSnapshot, AgentUsageTotals, Completeness,
    CostObservation, CostSource, DEFAULT_HISTORY_LIMIT, Evidence, HistoryCursor, HistoryQuery,
    MAX_HISTORY_LIMIT, MeasurementWindow, ObservationUnit, Outcome, PerformancePopulation,
    RunCorrelation, SessionId, Source, StatisticsAdmissionError, StatisticsError,
    StatisticsGapKind, StatisticsHealth, StatisticsInput, StatisticsPhase, StatisticsRecordKind,
    TerminalObservation, ThreadId, TimingObservation, UsageCounters, UsageReportStatus,
    performance_population, terminal_throughput_sample,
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
        cost: None,
    }
}

fn measurement(record_id: &str, account_id: &str) -> AcpMeasurement {
    AcpMeasurement {
        record_id: record_id.into(),
        run_id: "run-3".into(),
        window: MeasurementWindow {
            started_at_millis: 1,
            finished_at_millis: 2,
        },
        agent: agent_key(),
        account_id: account_id.into(),
        conversation_id: "conversation-uuid".into(),
        prompt_index: 3,
        output_tokens: 120,
        response_millis: 1_000,
        calls: 3,
        reported_model: Some("gemini-4-neon".into()),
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
    assert!(snapshot.cost.currencies.is_empty());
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
        StatisticsInput::Terminal(Box::new(blank)).validate(),
        Err(StatisticsAdmissionError::Invalid {
            reason: "terminal record id is empty",
        })
    );
    assert_eq!(
        StatisticsInput::Terminal(Box::new(acp_prompt("acp:7:3"))).validate(),
        Ok(())
    );
    assert_eq!(StatisticsInput::ExecutionEnded.validate(), Ok(()));

    for (cost, reason) in [
        (
            CostObservation {
                amount: Some(-0.1),
                currency: "USD".into(),
                source: CostSource::PriceEstimate,
            },
            "cost amount must be finite and non-negative",
        ),
        (
            CostObservation {
                amount: Some(f64::NAN),
                currency: "USD".into(),
                source: CostSource::PriceEstimate,
            },
            "cost amount must be finite and non-negative",
        ),
        (
            CostObservation {
                amount: Some(f64::INFINITY),
                currency: "USD".into(),
                source: CostSource::PriceEstimate,
            },
            "cost amount must be finite and non-negative",
        ),
        (
            CostObservation {
                amount: Some(0.0),
                currency: "USD".into(),
                source: CostSource::Unpriced,
            },
            "an unpriced cost cannot carry an amount",
        ),
        (
            CostObservation {
                amount: None,
                currency: "USD".into(),
                source: CostSource::PriceEstimate,
            },
            "a priced cost source requires an amount",
        ),
        (
            CostObservation {
                amount: None,
                currency: " ".into(),
                source: CostSource::Unpriced,
            },
            "cost currency is empty",
        ),
    ] {
        assert_eq!(
            StatisticsInput::Terminal(Box::new(TerminalObservation {
                cost: Some(cost),
                ..acp_prompt("acp:7:3")
            }))
            .validate(),
            Err(StatisticsAdmissionError::Invalid { reason })
        );
    }
    for source in [
        CostSource::PriceEstimate,
        CostSource::NoCharge,
        CostSource::LegacyUnknown,
    ] {
        assert_eq!(
            CostObservation {
                amount: Some(0.0),
                currency: "USD".into(),
                source,
            }
            .validate(),
            Ok(())
        );
    }
    for source in [
        CostSource::Unpriced,
        CostSource::Disabled,
        CostSource::LegacyUnknown,
    ] {
        assert_eq!(
            CostObservation {
                amount: None,
                currency: "USD".into(),
                source,
            }
            .validate(),
            Ok(())
        );
    }

    let mut zero_window = measurement("acp:7:3", "account");
    zero_window.response_millis = 0;
    assert_eq!(
        StatisticsInput::AcpMeasurement(zero_window).validate(),
        Err(StatisticsAdmissionError::Invalid {
            reason: "measurement response time must be positive",
        })
    );

    for reported_amount in [-1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(
            StatisticsInput::AcpCost(AcpCostObservation {
                account_id: "account".into(),
                external_session_id: "remote".into(),
                currency: "USD".into(),
                reported_amount,
                first_report: false,
                instance_id: "instance".into(),
                source_sequence: 2,
                observed_at: 1_700_000_000,
            })
            .validate(),
            Err(StatisticsAdmissionError::Invalid {
                reason: "reported cost amount must be finite and non-negative",
            })
        );
    }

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
fn measurement_upgrades_only_its_own_terminal_as_one_group() {
    let estimate = acp_prompt("acp:7:3");
    assert_eq!(
        performance_population(&estimate),
        Some(PerformancePopulation::Estimated)
    );
    let upgraded = measurement("acp:7:3", "account")
        .upgrade(&estimate)
        .unwrap();
    assert_eq!(
        (upgraded.source, upgraded.evidence),
        (Source::AgYLog, Evidence::Measured)
    );
    assert_eq!(
        upgraded.usage,
        UsageCounters {
            output_tokens: Some(120),
            ..Default::default()
        },
        "input, cache and total tokens stay unknown"
    );
    assert_eq!(
        upgraded.timing,
        TimingObservation {
            ttft_millis: None,
            decode_millis: None,
            response_millis: Some(1_000),
            first_output_source: estimate.timing.first_output_source,
        },
        "tokens and response time change as one group; ttft is not guessed"
    );
    assert_eq!(
        (upgraded.call_count, upgraded.usage_status),
        (Some(3), UsageReportStatus::Partial)
    );
    assert_eq!(upgraded.configured_model, estimate.configured_model);
    assert_eq!(upgraded.reported_model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(upgraded.sent_model, estimate.sent_model);
    assert_eq!(upgraded.correlation, estimate.correlation);
    assert_eq!(upgraded.cost, None);
    assert_eq!(
        performance_population(&upgraded),
        Some(PerformancePopulation::Measured)
    );
    assert_eq!(
        terminal_throughput_sample(&upgraded)
            .unwrap()
            .tokens_per_second(),
        120.0
    );

    let mut other_record = acp_prompt("acp:7:4");
    assert_eq!(
        measurement("acp:7:3", "account").upgrade(&other_record),
        Err(StatisticsAdmissionError::Conflict {
            reason: "measurement record id differs from the terminal",
        })
    );
    other_record.record_id = "acp:7:3".into();
    other_record.account_id = Some("other-account".into());
    assert_eq!(
        measurement("acp:7:3", "account").upgrade(&other_record),
        Err(StatisticsAdmissionError::Conflict {
            reason: "measurement account differs from the terminal",
        })
    );
}

#[test]
fn cost_keeps_currencies_apart_and_lifetime_out_of_the_total() {
    let mut summary = AgentCostSummary::default();
    for amount in [0.25, 0.5] {
        summary
            .record_terminal(Some(&CostObservation {
                amount: Some(amount),
                currency: "USD".into(),
                source: CostSource::PriceEstimate,
            }))
            .unwrap();
    }
    summary
        .record_terminal(Some(&CostObservation {
            amount: Some(1.0),
            currency: "EUR".into(),
            source: CostSource::PriceEstimate,
        }))
        .unwrap();
    summary
        .record_terminal(Some(&CostObservation {
            amount: None,
            currency: "EUR".into(),
            source: CostSource::Unpriced,
        }))
        .unwrap();
    summary
        .record_terminal(Some(&CostObservation {
            amount: Some(0.0),
            currency: "JPY".into(),
            source: CostSource::NoCharge,
        }))
        .unwrap();
    summary.record_acp_attributed("USD", 0.35, 99.0).unwrap();
    summary.record_terminal(None).unwrap();

    let currencies: Vec<_> = summary
        .currencies
        .iter()
        .map(|entry| entry.currency.as_str())
        .collect();
    assert_eq!(currencies, ["EUR", "JPY", "USD"], "sorted, never merged");
    let usd = &summary.currencies[2];
    assert_eq!(usd.native_estimated, Some(0.75));
    assert_eq!(usd.reported_acp_attributed, Some(0.35));
    assert_eq!(usd.reported_acp_lifetime, Some(99.0));
    assert!((usd.known_attributed_total.unwrap() - 1.1).abs() < 1e-9);
    assert_eq!(usd.completeness, Completeness::Complete);
    let eur = &summary.currencies[0];
    assert_eq!(eur.known_attributed_total, Some(1.0));
    assert_eq!(eur.completeness, Completeness::Partial);
    let jpy = &summary.currencies[1];
    assert_eq!(jpy.native_estimated, Some(0.0), "no charge is a real zero");
    assert_eq!(jpy.completeness, Completeness::Complete);
    assert_eq!(summary.observations_without_cost, 1);

    summary.mark_partial("JPY");
    assert_eq!(summary.currencies[1].completeness, Completeness::Partial);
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
                limit
            }
            .validate(),
            Err(StatisticsError::InvalidPageLimit)
        );
    }
    for limit in [1, 128] {
        assert_eq!(
            HistoryQuery {
                cursor: None,
                limit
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
        serde_json::to_value(CostSource::PriceEstimate).unwrap(),
        "priceEstimate"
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
    // The box is representation only: the wire shape of a terminal is unchanged.
    let terminal =
        serde_json::to_value(StatisticsInput::Terminal(Box::new(acp_prompt("acp:7:3")))).unwrap();
    assert_eq!(terminal["terminal"]["recordId"], "acp:7:3");
    assert_eq!(terminal["terminal"]["correlation"]["runId"], "run-3");
    assert_eq!(
        serde_json::from_value::<StatisticsInput>(terminal).unwrap(),
        StatisticsInput::Terminal(Box::new(acp_prompt("acp:7:3")))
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
