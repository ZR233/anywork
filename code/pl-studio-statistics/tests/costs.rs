use pl_studio_statistics::{
    AcpCostClassification, AcpCostCoverageScope, AcpCostDelta, AcpCostGap, AcpCostInterval,
    AcpCostObservation, AcpCostSessionOrigin, AcpMeasurement, AcpPromptCostScope, AcpRemoteSession,
    AgentExecutionKey, AgentId, AgentKey, CommittedCosts, CostAssessment, CostCompleteness,
    CostEvidence, CostGroupBy, CostGroupKey, CostQuery, CostReducer, CostScope, CostTotals,
    CostValue, Currency, Decimal, Evidence, LiveObservation, MeasurementWindow, Money,
    ObservationUnit, Outcome, ReportedCostKind, RunCorrelation, SessionId, Source,
    StatisticsAdmissionError, StatisticsInput, StatisticsPhase, TerminalObservation, ThreadId,
    UsageCosts, UsageCounters, UsageReportStatus, ZeroCostReason,
};

use AcpCostCoverageScope::{LocalInterval, Unspecified};
use AcpCostSessionOrigin::{Adopted, Fresh};
use CostCompleteness::{Complete, CompleteZero, Empty, Partial, Unknown};
use ReportedCostKind::{Actual, Standard, Unclassified};

fn exact(amount: &str) -> Decimal {
    Decimal::from_str_exact(amount).unwrap()
}

fn execution(agent: &str, instance: &str) -> AgentExecutionKey {
    AgentExecutionKey {
        agent: AgentKey {
            session_id: SessionId::new("local-session").unwrap(),
            agent_id: AgentId::new(agent).unwrap(),
        },
        thread_id: ThreadId::new("local-thread").unwrap(),
        instance_id: instance.into(),
    }
}

fn remote() -> AcpRemoteSession {
    AcpRemoteSession {
        account_id: "account".into(),
        external_session_id: "external".into(),
    }
}

fn known(currency: &str, amount: Decimal, evidence: CostEvidence) -> CostAssessment {
    CostAssessment {
        value: CostValue::Known {
            amount: Money {
                currency: Currency::new(currency).unwrap(),
                amount,
            },
            evidence,
        },
        ..CostAssessment::default()
    }
}

fn estimate(currency: &str, amount: &str) -> CostAssessment {
    known(currency, exact(amount), CostEvidence::OfficialTariff)
}

fn zero() -> CostAssessment {
    CostAssessment {
        value: CostValue::Zero {
            currency: None,
            reason: ZeroCostReason::SubscriptionIncluded,
            evidence: CostEvidence::BillingPolicy,
        },
        ..CostAssessment::default()
    }
}

fn terminal(id: &str, costs: UsageCosts) -> TerminalObservation {
    TerminalObservation {
        record_id: id.into(),
        unit: ObservationUnit::ApiAttempt,
        source: Source::NativeApi,
        outcome: Outcome::Succeeded,
        completed_at: 5,
        purpose: Some("work".into()),
        account_id: Some("account".into()),
        account_name: None,
        configured_model: Some("model".into()),
        sent_model: None,
        reported_model: Some("model".into()),
        effort: None,
        requested_service_tier: None,
        correlation: RunCorrelation {
            run_id: Some("run".into()),
            ..Default::default()
        },
        call_count: None,
        usage: Default::default(),
        timing: Default::default(),
        usage_status: UsageReportStatus::Missing,
        evidence: Evidence::Estimated,
        costs,
        acp_cost_scope: None,
    }
}

fn prompt(id: &str, span: Option<AcpCostInterval>, costs: UsageCosts) -> TerminalObservation {
    TerminalObservation {
        unit: ObservationUnit::AcpPrompt,
        source: Source::AcpTextEstimate,
        acp_cost_scope: Some(AcpPromptCostScope {
            session: remote(),
            interval: span,
        }),
        ..terminal(id, costs)
    }
}

fn report(
    lease: &AgentExecutionKey,
    kind: ReportedCostKind,
    sequence: u64,
    amount: &str,
) -> AcpCostObservation {
    AcpCostObservation {
        session: remote(),
        currency: Currency::new("usd").unwrap(),
        kind,
        reported_amount: exact(amount),
        coverage_scope: LocalInterval(AcpCostInterval {
            start: 0,
            end: sequence,
        }),
        classification: AcpCostClassification {
            source: "peer".into(),
            basis: kind.classified().map(|_| "documented contract".into()),
            evidence: CostEvidence::ProviderConfirmed,
        },
        origin: Fresh,
        instance_id: lease.instance_id.clone(),
        source_sequence: sequence,
        observed_at: i64::try_from(sequence).unwrap() * 10,
    }
}

fn submit(
    reducer: &mut CostReducer,
    lease: &AgentExecutionKey,
    terminal: TerminalObservation,
) -> bool {
    reducer
        .apply(lease, StatisticsInput::Terminal(Box::new(terminal)))
        .unwrap()
}

fn accept(
    reducer: &mut CostReducer,
    lease: &AgentExecutionKey,
    report: AcpCostObservation,
) -> bool {
    reducer
        .apply(lease, StatisticsInput::AcpCost(report))
        .unwrap()
}

fn amount(totals: &CostTotals, currency: &str) -> Option<Decimal> {
    totals
        .amounts
        .iter()
        .find(|total| total.currency.as_str() == currency)
        .map(|total| total.known_amount)
}

#[test]
fn independent_dimensions_distinguish_partial_known_zero_unknown_and_empty() {
    for reverse in [false, true] {
        let lease = execution("agent", "first");
        let mut reducer = CostReducer::default();
        reducer.bind_execution(lease.clone()).unwrap();
        let empty = reducer.agent_snapshot(&lease.agent);
        assert_eq!(empty.costs.standard.completeness, Empty);
        assert_eq!(empty.costs.actual.completeness, Empty);
        for (id, variable) in [
            ("1", CostAssessment::default()),
            ("2", estimate("USD", "0.01")),
        ] {
            let costs = if reverse {
                UsageCosts {
                    standard: zero(),
                    actual: variable,
                }
            } else {
                UsageCosts {
                    standard: variable,
                    actual: zero(),
                }
            };
            submit(&mut reducer, &lease, terminal(id, costs));
            if id == "1" {
                let costs = reducer.agent_snapshot(&lease.agent).costs;
                let unknown = if reverse {
                    costs.actual
                } else {
                    costs.standard
                };
                assert_eq!(unknown.completeness, Unknown);
                assert!(unknown.amounts.is_empty());
            }
        }
        let costs = reducer.agent_snapshot(&lease.agent).costs;
        let (var, free) = if reverse {
            (costs.actual, costs.standard)
        } else {
            (costs.standard, costs.actual)
        };
        assert_eq!(var.completeness, Partial);
        assert_eq!(var.coverage.known_nonzero_records, 1);
        assert_eq!(var.coverage.unknown_records, 1);
        assert_eq!(var.coverage.native_attempts.estimated_records, 1);
        assert_eq!(var.coverage.acp_prompts.estimated_records, 0);
        assert_eq!(free.completeness, CompleteZero);
        assert_eq!(free.coverage.zero_cost_records, 2);
        assert_eq!(free.coverage.native_attempts.confirmed_records, 2);
        assert!(free.amounts.is_empty(), "no invented currency for zero");
    }
}

#[test]
fn currencies_and_exact_wire_totals_are_independent_and_overflow_is_a_gap() {
    let lease = execution("agent", "first");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(lease.clone()).unwrap();
    for (id, currency, amount, evidence) in [
        ("1", "usd", Decimal::MAX, CostEvidence::OfficialTariff),
        (
            "2",
            "USD",
            exact("0.0000000000000000000000000001"),
            CostEvidence::ProviderConfirmed,
        ),
        ("3", "EUR", exact("1.2300"), CostEvidence::ProviderConfirmed),
    ] {
        submit(
            &mut reducer,
            &lease,
            terminal(
                id,
                UsageCosts {
                    standard: known(currency, amount, evidence),
                    actual: zero(),
                },
            ),
        );
    }
    let snapshot = reducer.agent_snapshot(&lease.agent);
    assert!(snapshot.health.statistics_gap);
    assert_eq!(snapshot.costs.standard.completeness, Partial);
    assert_eq!(snapshot.costs.actual.completeness, CompleteZero);
    assert!(snapshot.costs.standard.coverage.arithmetic_gap);
    assert_eq!(snapshot.costs.standard.coverage.unknown_records, 0);
    assert_eq!(snapshot.costs.standard.coverage.known_nonzero_records, 3);
    assert_eq!(snapshot.costs.standard.amounts.len(), 1);
    let wire = serde_json::to_value(&snapshot).unwrap();
    assert_eq!(
        wire["costs"]["standard"]["amounts"][0],
        serde_json::json!({
            "currency": "EUR", "knownAmount": "1.23", "confirmedAmount": "1.23", "estimatedAmount": null,
        })
    );
    assert_eq!(
        serde_json::from_value::<pl_studio_statistics::AgentCostSnapshot>(wire).unwrap(),
        snapshot
    );
}

#[test]
fn live_and_terminal_replays_do_not_advance_cost_ledger() {
    let lease = execution("agent", "first");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(lease.clone()).unwrap();
    let original = terminal(
        "call",
        UsageCosts {
            standard: estimate("USD", "0.1"),
            actual: zero(),
        },
    );
    assert!(submit(&mut reducer, &lease, original.clone()));
    let before = reducer.agent_snapshot(&lease.agent);
    for source_sequence in 0..100 {
        assert!(!submit(&mut reducer, &lease, original.clone()));
        assert!(
            !reducer
                .apply(
                    &lease,
                    StatisticsInput::Live(LiveObservation {
                        instance_id: lease.instance_id.clone(),
                        run_id: "run".into(),
                        turn_id: None,
                        purpose: None,
                        transport_attempt: 1,
                        source_sequence,
                        elapsed_ms: source_sequence,
                        output_tokens: Some(source_sequence),
                        context_used_tokens: None,
                        context_size_tokens: None,
                        phase: StatisticsPhase::Running,
                        usage_status: UsageReportStatus::Partial,
                        evidence: Evidence::Estimated,
                    })
                )
                .unwrap()
        );
    }
    assert_eq!(reducer.agent_snapshot(&lease.agent), before);
    assert_eq!(before.costs.standard.coverage.known_nonzero_records, 1);

    let mut contradictory = original.clone();
    contradictory.costs.standard = estimate("USD", "0.9");
    assert!(matches!(
        reducer.apply(&lease, StatisticsInput::Terminal(Box::new(contradictory))),
        Err(StatisticsAdmissionError::Conflict { .. })
    ));
    assert_eq!(
        reducer.original_terminal(&lease.agent, ObservationUnit::ApiAttempt, "call"),
        Some(&original)
    );
    let after = reducer.agent_snapshot(&lease.agent);
    assert_eq!(after.revision, before.revision + 1);
    assert_eq!(amount(&after.costs.standard, "USD"), Some(exact("0.1")));
    assert!(after.health.statistics_gap);
}

#[test]
fn measurement_replaces_estimate_without_overwriting_original_or_other_dimension() {
    let lease = execution("agent", "first");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(lease.clone()).unwrap();
    let original = prompt(
        "prompt",
        None,
        UsageCosts {
            actual: estimate("USD", "0.3"),
            standard: zero(),
        },
    );
    submit(&mut reducer, &lease, original.clone());
    let mut measurement = AcpMeasurement {
        record_id: "prompt".into(),
        run_id: "run".into(),
        window: MeasurementWindow {
            started_at_millis: 1,
            finished_at_millis: 5,
        },
        agent: lease.agent.clone(),
        account_id: "account".into(),
        conversation_id: "log".into(),
        prompt_index: 1,
        usage: UsageCounters {
            output_tokens: Some(42),
            ..UsageCounters::default()
        },
        response_millis: 5,
        calls: 1,
        reported_model: None,
        costs: None,
    };
    // Usage can settle before charge evidence is available.
    assert!(
        reducer
            .apply(&lease, StatisticsInput::AcpMeasurement(measurement.clone()))
            .unwrap()
    );
    let estimate_revision = reducer.revision();
    measurement.costs = Some(Box::new(UsageCosts {
        standard: CostAssessment::default(),
        actual: known("USD", exact("0.25"), CostEvidence::ProviderConfirmed),
    }));
    assert!(
        reducer
            .apply(&lease, StatisticsInput::AcpMeasurement(measurement.clone()))
            .unwrap()
    );
    assert!(
        !reducer
            .apply(&lease, StatisticsInput::AcpMeasurement(measurement.clone()))
            .unwrap()
    );
    let snapshot = reducer.agent_snapshot(&lease.agent);
    assert_eq!(snapshot.revision, estimate_revision + 1);
    assert_eq!(snapshot.costs.actual.amounts[0].known_amount, exact("0.25"));
    assert_eq!(snapshot.costs.actual.amounts[0].estimated_amount, None);
    assert_eq!(
        snapshot.costs.actual.amounts[0].confirmed_amount,
        Some(exact("0.25"))
    );
    assert_eq!(
        snapshot.costs.actual.coverage.acp_prompts.confirmed_records,
        1
    );
    assert_eq!(
        snapshot
            .costs
            .actual
            .coverage
            .native_attempts
            .confirmed_records,
        0
    );
    assert_eq!(snapshot.costs.standard.completeness, CompleteZero);
    assert_eq!(
        reducer.original_terminal(&lease.agent, ObservationUnit::AcpPrompt, "prompt"),
        Some(&original)
    );
    let effective = reducer
        .effective_terminal(&lease.agent, ObservationUnit::AcpPrompt, "prompt")
        .unwrap();
    assert_eq!(effective.record_id, original.record_id);
    assert_eq!(effective.usage.output_tokens, Some(42));
    assert_eq!(effective.usage.input_tokens, None);

    measurement.costs.as_mut().unwrap().actual =
        known("USD", exact("0.5"), CostEvidence::ProviderConfirmed);
    assert!(
        reducer
            .apply(&lease, StatisticsInput::AcpMeasurement(measurement))
            .is_err()
    );
    let conflict = reducer.agent_snapshot(&lease.agent);
    assert!(conflict.health.statistics_gap);
    assert_eq!(conflict.costs.standard.completeness, CompleteZero);
    assert_eq!(conflict.costs.actual.completeness, Partial);
    assert_eq!(amount(&conflict.costs.actual, "USD"), Some(exact("0.25")));
}

#[test]
fn fresh_and_adopted_deltas_are_exact_and_windowed_by_report_time() {
    for (origin, expected, completeness) in [(Fresh, "0.35", Complete), (Adopted, "0.15", Partial)]
    {
        let lease = execution("agent", "first");
        let mut reducer = CostReducer::default();
        reducer.bind_execution(lease.clone()).unwrap();
        let mut observations = Vec::new();
        for (sequence, value, endpoint) in [(1, "0.20", 1), (2, "0.20", 1), (3, "0.35", 3)] {
            let mut input = report(&lease, Standard, sequence, value);
            input.origin = origin;
            input.coverage_scope = LocalInterval(AcpCostInterval {
                start: if origin == Adopted { 1 } else { 0 },
                end: endpoint,
            });
            assert_eq!(accept(&mut reducer, &lease, input.clone()), sequence != 2);
            observations.push(input);
        }
        let now = reducer.agent_snapshot(&lease.agent);
        assert_eq!(amount(&now.costs.standard, "USD"), Some(exact(expected)));
        assert_eq!(now.costs.standard.completeness, completeness);
        assert_eq!(now.costs.standard.coverage.known_nonzero_records, 0);
        assert_eq!(now.costs.actual.completeness, Empty);
        let stream = reducer.acp_streams(&lease.agent).next().unwrap();
        assert_eq!(
            stream.report.reported_amount,
            exact("0.35"),
            "remote lifetime is diagnostic"
        );
        assert_eq!(
            stream.baseline,
            if origin == Adopted {
                exact("0.20")
            } else {
                Decimal::ZERO
            }
        );
        assert_eq!(stream.deltas.len(), if origin == Adopted { 1 } else { 2 });
        assert_eq!(
            stream.deltas.last(),
            Some(&AcpCostDelta {
                observed_at: 30,
                amount: exact("0.15")
            })
        );
        let selected = reducer.query(&CostQuery {
            time_range: Some(20..31),
            ..Default::default()
        });
        assert_eq!(amount(&selected.costs.standard, "USD"), Some(exact("0.15")));
        let excluded = reducer.query(&CostQuery {
            time_range: Some(20..30),
            ..Default::default()
        });
        assert_eq!(amount(&excluded.costs.standard, "USD"), None);

        // Cold reconstruction from the same committed facts is identical.
        let mut recovered = CostReducer::default();
        recovered.bind_execution(lease.clone()).unwrap();
        for input in observations {
            accept(&mut recovered, &lease, input);
        }
        assert_eq!(recovered.agent_snapshot(&lease.agent), now);
    }
}

#[test]
fn acp_reconnect_streams_preserve_ownership_currency_ordering_and_classification() {
    let first = execution("agent", "first");
    let second = execution("agent", "reconnected");
    let stranger = execution("other", "other");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(first.clone()).unwrap();
    accept(&mut reducer, &first, report(&first, Standard, 1, "0.20"));
    let mut actual = report(&first, Actual, 1, "0.80");
    actual.currency = Currency::new("EUR").unwrap();
    accept(&mut reducer, &first, actual);
    let diagnostic = report(&first, Unclassified, 1, "90");
    accept(&mut reducer, &first, diagnostic.clone());
    assert_eq!(reducer.acp_streams(&first.agent).count(), 3);
    let diagnostic_stream = reducer
        .acp_streams(&first.agent)
        .find(|stream| stream.report.kind == Unclassified)
        .unwrap();
    assert_eq!(diagnostic_stream.report, diagnostic);
    assert!(diagnostic_stream.deltas.is_empty());
    let mut eur = report(&first, Standard, 2, "0.6");
    eur.currency = Currency::new("EUR").unwrap();
    for input in [
        report(&first, Standard, 2, "0.10"),
        eur,
        report(&first, Standard, 1, "0.21"),
    ] {
        assert!(
            reducer
                .apply(&first, StatisticsInput::AcpCost(input))
                .is_err()
        );
    }
    reducer
        .apply(&first, StatisticsInput::ExecutionEnded)
        .unwrap();
    reducer.bind_execution(second.clone()).unwrap();
    assert!(reducer.bind_execution(first.clone()).is_err());
    assert!(
        reducer
            .apply(
                &first,
                StatisticsInput::AcpCost(report(&first, Standard, 8, "1.0"))
            )
            .is_err()
    );
    let mut reconnect = report(&second, Standard, 1, "0.35");
    reconnect.origin = Adopted; // reconnect must not recapture a fresh baseline
    reconnect.observed_at = 40;
    reconnect.coverage_scope = LocalInterval(AcpCostInterval { start: 0, end: 4 });
    accept(&mut reducer, &second, reconnect);
    reducer.bind_execution(stranger.clone()).unwrap();
    assert!(
        reducer
            .apply(
                &stranger,
                StatisticsInput::AcpCost(report(&stranger, Actual, 2, "9"))
            )
            .is_err()
    );
    let costs = reducer.agent_snapshot(&first.agent);
    assert!(costs.health.statistics_gap);
    assert_eq!(amount(&costs.costs.standard, "USD"), Some(exact("0.35")));
    assert_eq!(amount(&costs.costs.standard, "EUR"), None);
    assert_eq!(amount(&costs.costs.actual, "EUR"), Some(exact("0.8")));
    let stream = reducer
        .acp_streams(&first.agent)
        .find(|stream| stream.report.kind == Standard && stream.report.currency.as_str() == "USD")
        .unwrap();
    for reason in [
        AcpCostGap::CurrencyChanged,
        AcpCostGap::Regression,
        AcpCostGap::Conflict,
        AcpCostGap::StaleExecution,
    ] {
        assert!(stream.gaps.contains(&reason), "{reason:?}");
    }
    let alternate = reducer
        .acp_streams(&first.agent)
        .find(|stream| stream.report.kind == Standard && stream.report.currency.as_str() == "EUR")
        .unwrap();
    assert_eq!(alternate.report.reported_amount, exact("0.6"));
    assert!(alternate.gaps.contains(&AcpCostGap::CurrencyChanged));
    let other = reducer.agent_snapshot(&stranger.agent);
    assert!(other.health.statistics_gap);
    assert_eq!(other.costs.actual.completeness, Unknown);
    assert!(other.costs.actual.amounts.is_empty());
    let session = reducer.query(&CostQuery {
        scope: CostScope::Session(&first.agent.session_id),
        ..Default::default()
    });
    assert_eq!(amount(&session.costs.actual, "EUR"), Some(exact("0.8")));
}

#[test]
fn authority_replaces_overlapping_prompts_and_moves_model_and_purpose_rankings() {
    let lease = execution("agent", "first");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(lease.clone()).unwrap();
    let original = prompt(
        "inside",
        Some(AcpCostInterval { start: 0, end: 2 }),
        UsageCosts {
            standard: estimate("USD", "0.30"),
            actual: zero(),
        },
    );
    submit(&mut reducer, &lease, original.clone());
    let mut report = report(&lease, Standard, 2, "0.35");
    report.coverage_scope = Unspecified;
    accept(&mut reducer, &lease, report.clone());
    let before = reducer.agent_snapshot(&lease.agent);
    assert_eq!(amount(&before.costs.standard, "USD"), Some(exact("0.30")));
    assert_eq!(before.costs.standard.completeness, Partial);
    report.source_sequence = 3;
    report.observed_at = 30;
    report.coverage_scope = LocalInterval(AcpCostInterval { start: 0, end: 2 });
    accept(&mut reducer, &lease, report.clone());
    let replaced = reducer.agent_snapshot(&lease.agent);
    assert_eq!(replaced.revision, before.revision + 1);
    assert_eq!(amount(&replaced.costs.standard, "USD"), Some(exact("0.35")));
    assert_eq!(replaced.costs.standard.completeness, Complete);
    assert_eq!(replaced.costs.actual.completeness, CompleteZero);
    assert_eq!(
        replaced
            .costs
            .standard
            .coverage
            .acp_prompts
            .covered_by_session_report,
        1
    );
    assert_eq!(
        replaced
            .costs
            .standard
            .coverage
            .acp_prompts
            .confirmed_records,
        0
    );
    assert_eq!(
        replaced.costs.standard.coverage.session_reports[0].confirmed_reports,
        1
    );
    assert_eq!(
        reducer.original_terminal(&lease.agent, ObservationUnit::AcpPrompt, "inside"),
        Some(&original)
    );

    for (group_by, key) in [
        (CostGroupBy::Model, CostGroupKey::Model("model".into())),
        (CostGroupBy::Purpose, CostGroupKey::Purpose("work".into())),
    ] {
        let report = reducer.query(&CostQuery {
            group_by: Some(group_by),
            ..Default::default()
        });
        let own = report.groups.iter().find(|g| g.key == key).unwrap();
        assert!(own.costs.standard.amounts.is_empty());
        assert_eq!(own.costs.actual.completeness, CompleteZero);
        let unattributed = report
            .groups
            .iter()
            .find(|g| g.key == CostGroupKey::Unattributed)
            .unwrap();
        assert_eq!(
            amount(&unattributed.costs.standard, "USD"),
            Some(exact("0.35"))
        );
    }
    let by_prompt_time = reducer.query(&CostQuery {
        time_range: Some(5..6),
        ..Default::default()
    });
    assert!(
        by_prompt_time.costs.standard.amounts.is_empty(),
        "source selection precedes time slicing"
    );

    submit(
        &mut reducer,
        &lease,
        prompt(
            "outside",
            Some(AcpCostInterval { start: 2, end: 3 }),
            UsageCosts {
                standard: estimate("USD", "0.10"),
                actual: zero(),
            },
        ),
    );
    let disjoint = reducer.agent_snapshot(&lease.agent);
    assert_eq!(amount(&disjoint.costs.standard, "USD"), Some(exact("0.45")));
    assert_eq!(
        disjoint
            .costs
            .standard
            .coverage
            .acp_prompts
            .known_nonzero_records,
        1
    );

    // A later report no longer attests the covered range. Its delta remains diagnostic.
    report.source_sequence = 4;
    report.observed_at = 40;
    report.coverage_scope = Unspecified;
    accept(&mut reducer, &lease, report);
    let removed = reducer.agent_snapshot(&lease.agent);
    assert_eq!(amount(&removed.costs.standard, "USD"), Some(exact("0.40")));
    assert_eq!(removed.costs.standard.completeness, Partial);
    assert_eq!(
        removed
            .costs
            .standard
            .coverage
            .acp_prompts
            .covered_by_session_report,
        0
    );
}

#[test]
fn partial_intersection_or_missing_placement_never_proves_disjointness() {
    for span in [Some(AcpCostInterval { start: 1, end: 3 }), None] {
        let lease = execution("agent", "first");
        let mut reducer = CostReducer::default();
        reducer.bind_execution(lease.clone()).unwrap();
        accept(&mut reducer, &lease, report(&lease, Standard, 2, "0.35"));
        let original = prompt(
            "ambiguous",
            span,
            UsageCosts {
                standard: estimate("USD", "0.30"),
                ..Default::default()
            },
        );
        submit(&mut reducer, &lease, original);
        let projection = reducer.agent_snapshot(&lease.agent);
        assert_eq!(
            amount(&projection.costs.standard, "USD"),
            Some(exact("0.30"))
        );
        assert_eq!(projection.costs.standard.completeness, Partial);
        assert_eq!(
            projection.costs.standard.coverage.session_reports[0].covered_scope,
            None
        );
        assert!(
            projection.costs.standard.coverage.session_reports[0]
                .unresolved_scope
                .contains(&AcpCostGap::AmbiguousOverlap)
        );
    }
}

#[test]
fn cumulative_subtraction_cannot_round_a_scale_overflow() {
    let lease = execution("agent", "first");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(lease.clone()).unwrap();
    let mut baseline = report(&lease, Actual, 1, "0.0000000000000000000000000001");
    baseline.origin = Adopted;
    accept(&mut reducer, &lease, baseline);
    let mut over = report(&lease, Actual, 2, "1");
    over.reported_amount = Decimal::MAX;
    over.coverage_scope = LocalInterval(AcpCostInterval { start: 1, end: 2 });
    assert!(
        reducer
            .apply(&lease, StatisticsInput::AcpCost(over))
            .is_err()
    );
    let snapshot = reducer.agent_snapshot(&lease.agent);
    assert_eq!(snapshot.costs.actual.completeness, Unknown);
    assert!(snapshot.health.statistics_gap);
    assert!(snapshot.costs.actual.amounts.is_empty());
    let stream = reducer.acp_streams(&lease.agent).next().unwrap();
    assert!(stream.deltas.is_empty());
    assert!(stream.gaps.contains(&AcpCostGap::Arithmetic));
}

#[test]
fn acp_report_wire_rejects_numeric_amounts_and_requires_classification_basis() {
    let lease = execution("agent", "first");
    let mut report = report(&lease, Standard, 2, "0.3500");
    let mut json = serde_json::to_value(&report).unwrap();
    assert_eq!(json["reportedAmount"], "0.35");
    assert_eq!(json["currency"], "USD");
    assert_eq!(json["externalSessionId"], "external");
    assert_eq!(
        serde_json::from_value::<AcpCostObservation>(json.clone()).unwrap(),
        report
    );
    json["reportedAmount"] = serde_json::json!(0.35);
    assert!(serde_json::from_value::<AcpCostObservation>(json).is_err());
    report.classification.basis = None;
    assert!(report.validate().is_err());
    report.classification.basis = Some("documented".into());
    report.reported_amount = Decimal::NEGATIVE_ONE;
    assert!(report.validate().is_err());
}

#[test]
fn cumulative_confirmation_replaces_the_unconfirmed_bucket_and_same_rank_cannot_overwrite() {
    let lease = execution("agent", "first");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(lease.clone()).unwrap();
    let mut input = report(&lease, Actual, 1, "0.35");
    input.classification.evidence = CostEvidence::ProviderReported;
    accept(&mut reducer, &lease, input.clone());
    let before = reducer.agent_snapshot(&lease.agent);
    assert_eq!(
        before.costs.actual.amounts[0].estimated_amount,
        Some(exact("0.35"))
    );
    assert_eq!(before.costs.actual.amounts[0].confirmed_amount, None);

    input.source_sequence += 1;
    input.observed_at += 10;
    input.classification.evidence = CostEvidence::ProviderConfirmed;
    accept(&mut reducer, &lease, input.clone());
    let confirmed = reducer.agent_snapshot(&lease.agent);
    assert_eq!(confirmed.revision, before.revision + 1);
    assert_eq!(confirmed.costs.actual.amounts[0].estimated_amount, None);
    assert_eq!(
        confirmed.costs.actual.amounts[0].confirmed_amount,
        Some(exact("0.35"))
    );
    assert_eq!(
        confirmed.costs.actual.coverage.session_reports[0].confirmed_reports,
        1
    );

    input.source_sequence += 1;
    input.observed_at += 10;
    input.reported_amount = exact("0.36");
    assert!(
        reducer
            .apply(&lease, StatisticsInput::AcpCost(input))
            .is_err()
    );
    let after = reducer.agent_snapshot(&lease.agent);
    assert_eq!(amount(&after.costs.actual, "USD"), Some(exact("0.35")));
    assert_eq!(after.costs.actual.completeness, Partial);
    assert_eq!(after.costs.standard.completeness, Empty);
}

#[test]
fn zero_authority_keeps_its_report_time_after_later_positive_deltas() {
    let lease = execution("agent", "first");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(lease.clone()).unwrap();
    accept(&mut reducer, &lease, report(&lease, Standard, 1, "0"));
    let mut later = report(&lease, Standard, 2, "0.03");
    later.observed_at = 86_405;
    accept(&mut reducer, &lease, later);
    let first_day = reducer.query(&CostQuery {
        time_range: Some(0..86_400),
        group_by: Some(CostGroupBy::UtcDay),
        ..Default::default()
    });
    assert_eq!(first_day.costs.standard.completeness, CompleteZero);
    assert_eq!(first_day.groups.len(), 1);
    assert_eq!(first_day.groups[0].key, CostGroupKey::Day(0));
    assert_eq!(
        first_day.groups[0].costs.standard.amounts[0].known_amount,
        Decimal::ZERO
    );
}

#[test]
fn a_second_owner_gap_is_also_visible_in_the_global_dimension() {
    let owner = execution("owner", "first");
    let other = execution("other", "second");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(owner.clone()).unwrap();
    reducer.bind_execution(other.clone()).unwrap();
    accept(&mut reducer, &owner, report(&owner, Actual, 1, "0.1"));
    assert!(
        reducer
            .apply(
                &other,
                StatisticsInput::AcpCost(report(&other, Actual, 2, "0.2"))
            )
            .is_err()
    );
    assert_eq!(
        reducer
            .agent_snapshot(&owner.agent)
            .costs
            .actual
            .completeness,
        Complete
    );
    let global = reducer.query(&CostQuery::default());
    assert_eq!(global.costs.actual.completeness, Partial);
    assert_eq!(global.costs.actual.amounts[0].known_amount, exact("0.1"));
    assert!(
        global.costs.actual.coverage.session_reports[0]
            .unresolved_scope
            .contains(&AcpCostGap::Conflict)
    );
    assert!(global.health.statistics_gap);
}

#[test]
fn selected_costs_replace_only_the_changed_prompt_or_report_group() {
    let lease = execution("agent", "first");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(lease.clone()).unwrap();
    let prompt = prompt(
        "turn-1",
        Some(AcpCostInterval { start: 0, end: 1 }),
        UsageCosts {
            standard: estimate("USD", "1.30"),
            actual: zero(),
        },
    );
    submit(&mut reducer, &lease, prompt);
    let before = reducer.select_query(&CostQuery {
        scope: CostScope::Agent(&lease.agent),
        ..Default::default()
    });
    let mut state = CommittedCosts::default();
    state.replace(None, Some(&before.overall)).unwrap();
    assert_eq!(state.snapshot(), reducer.agent_snapshot(&lease.agent).costs);

    accept(&mut reducer, &lease, report(&lease, Standard, 1, "0.90"));
    let after = reducer.select_query(&CostQuery {
        scope: CostScope::Agent(&lease.agent),
        ..Default::default()
    });
    state
        .replace(Some(&before.overall), Some(&after.overall))
        .unwrap();
    let mut oracle = reducer.agent_snapshot(&lease.agent).costs;
    assert_eq!(
        oracle.standard.coverage.session_reports,
        after.overall.standard.coverage.session_reports
    );
    oracle.standard.coverage.session_reports.clear();
    assert_eq!(state.snapshot(), oracle);

    state.replace(Some(&after.overall), None).unwrap();
    assert_eq!(state, CommittedCosts::default());
}

#[test]
fn restored_report_head_keeps_movements_and_order_without_the_report_history() {
    let lease = execution("agent", "first");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(lease.clone()).unwrap();
    accept(&mut reducer, &lease, report(&lease, Actual, 1, "0.10"));
    accept(&mut reducer, &lease, report(&lease, Actual, 2, "0.25"));
    let before = reducer.selected_reports(&lease.agent, Default::default());
    let encoded = serde_json::to_string(&reducer.report_head(&lease.agent, &remote())).unwrap();
    let head = serde_json::from_str(&encoded).unwrap();
    let mut reopened = CostReducer::from_report_head(&lease.agent, &remote(), head).unwrap();
    assert_eq!(
        reopened.selected_reports(&lease.agent, Default::default()),
        before
    );
    let next = report(&lease, Actual, 3, "0.40");
    assert!(
        reopened
            .apply_report_with_lease(&lease, next.clone(), true)
            .unwrap()
    );
    accept(&mut reducer, &lease, next.clone());
    assert_eq!(
        reopened.selected_reports(&lease.agent, Default::default()),
        reducer.selected_reports(&lease.agent, Default::default())
    );
    let movement = reopened.report_mutation(&next).unwrap();
    assert_eq!(movement.total_movements, 3);
    assert_eq!(movement.new_movements[0].amount, exact("0.15"));
    assert_eq!(movement.new_movements.len(), 1);
    assert!(
        reopened
            .apply_report_with_lease(&lease, report(&lease, Actual, 2, "0.30"), true)
            .is_err()
    );
}

#[test]
fn unbound_prompts_can_block_remote_coverage_without_adding_their_amount_to_it() {
    let lease = execution("agent", "first");
    let mut reducer = CostReducer::default();
    reducer.bind_execution(lease.clone()).unwrap();
    let mut blocker = prompt(
        "unbound",
        None,
        UsageCosts {
            standard: estimate("USD", "0.50"),
            actual: zero(),
        },
    );
    blocker.acp_cost_scope = None;
    submit(&mut reducer, &lease, blocker.clone());
    accept(&mut reducer, &lease, report(&lease, Standard, 1, "2.00"));
    let blocked = reducer
        .prompt_coverage()
        .into_iter()
        .filter_map(|rule| {
            (rule.classify(&remote(), &blocker) == pl_studio_statistics::AcpPromptMatch::Ambiguous)
                .then_some(rule.kind)
        })
        .collect();
    let selected = reducer.selected_reports(&lease.agent, blocked);
    assert_eq!(
        selected.standard.coverage.acp_prompts.known_nonzero_records,
        0
    );
    assert_eq!(
        selected.standard.coverage.session_reports[0].unresolved_scope,
        [AcpCostGap::AmbiguousOverlap]
    );
    let (amounts, gap) = selected.standard.amounts.snapshot();
    assert!(amounts.is_empty());
    assert!(!gap);
    assert_eq!(
        amount(&reducer.agent_snapshot(&lease.agent).costs.standard, "USD"),
        Some(exact("0.50"))
    );
}
