use pl_protocol::FirstOutputSource;
use pl_studio_statistics::{
    AgentUsageAccumulator, AgentUsageTotals, CompletedStatistics, Completeness, CoverageReason,
    Evidence, KnownCounter, LiveIgnoredReason, LiveObservation, LiveRateReducer, LiveSampleOutcome,
    ObservationUnit, Outcome, PerformanceAggregate, PerformanceContribution, PerformancePopulation,
    RunCorrelation, Source, StatisticsArithmeticError, StatisticsCounter, StatisticsPhase,
    TerminalObservation, ThroughputSample, TimingObservation, UsageContribution, UsageCounters,
    UsageReportStatus, performance_population, terminal_throughput_sample,
};

const INSTANCE: &str = "instance-a";

#[test]
fn replacing_effective_usage_moves_evidence_and_restores_completeness() {
    let mut estimated_obs = terminal(
        "est",
        Source::AcpTextEstimate,
        Evidence::Estimated,
        Some(21),
        None,
        None,
    );
    estimated_obs.unit = ObservationUnit::AcpPrompt;
    let estimated = UsageContribution::from_terminal(&estimated_obs, None);

    let absent_obs = native("absent", None, None);
    let absent = UsageContribution::from_terminal(&absent_obs, Some(true));

    let mut measured_obs = terminal(
        "meas",
        Source::AcpProtocol,
        Evidence::Measured,
        Some(0),
        None,
        None,
    );
    measured_obs.unit = ObservationUnit::AcpPrompt;
    measured_obs.call_count = Some(3);
    let measured = UsageContribution::from_terminal(&measured_obs, None);

    let mut state = AgentUsageAccumulator::default();
    state.apply_change(None, Some(&estimated)).unwrap();
    state.apply_change(None, Some(&absent)).unwrap();
    state
        .apply_change(Some(&estimated), Some(&measured))
        .unwrap();
    let (result, overflowed) = state.snapshot();
    assert!(!overflowed);
    assert_eq!(result.measured.output_tokens.known, 0);
    assert_eq!(
        result.measured.output_tokens.completeness,
        Completeness::Partial
    );
    assert_eq!(result.measured.output_tokens.covered, 1);
    assert_eq!(result.measured.output_tokens.applicable, 2);
    assert!(
        result
            .measured
            .output_tokens
            .reasons
            .contains(CoverageReason::ProviderUnreported)
    );
    assert_eq!(
        result.estimated.output_tokens.completeness,
        Completeness::Unknown
    );
    assert_eq!(result.acp_prompts.succeeded, 1);
    assert_eq!(result.known_internal_api_calls.known, 3);
    assert_eq!(
        result.known_internal_api_calls.completeness,
        Completeness::Complete
    );

    let json = serde_json::to_string(&state).unwrap();
    let mut reopened: AgentUsageAccumulator = serde_json::from_str(&json).unwrap();
    reopened.apply_change(Some(&absent), None).unwrap();
    let (after_absent, overflowed) = reopened.snapshot();
    assert!(!overflowed);
    assert_eq!(after_absent.measured.output_tokens.known, 0);
    assert_eq!(
        after_absent.measured.output_tokens.completeness,
        Completeness::Complete
    );
    assert_eq!(after_absent.measured.output_tokens.covered, 1);
    assert_eq!(after_absent.measured.output_tokens.applicable, 1);
    assert_eq!(after_absent.known_internal_api_calls.known, 3);
    reopened.apply_change(Some(&measured), None).unwrap();
    assert_eq!(reopened.snapshot(), (AgentUsageTotals::default(), false));
}

#[test]
fn overflowing_usage_becomes_representable_again_after_retraction() {
    let contribution = |value| {
        let obs = native("overflow", Some(value), None);
        UsageContribution::from_terminal(&obs, Some(true))
    };
    let full = contribution(u64::MAX);
    let extra = contribution(1);
    let mut state = AgentUsageAccumulator::default();
    state.apply_change(None, Some(&full)).unwrap();
    state.apply_change(None, Some(&extra)).unwrap();
    let (snapshot, overflowed) = state.snapshot();
    assert!(overflowed);
    assert!(snapshot.measured.output_tokens.overflow);
    assert_eq!(snapshot.measured.output_tokens.known, 0);
    assert!(
        snapshot
            .measured
            .output_tokens
            .reasons
            .contains(CoverageReason::Overflow)
    );
    assert_eq!(
        snapshot.measured.output_tokens.completeness,
        Completeness::Partial
    );
    let serialized = serde_json::to_string(&state).unwrap();
    state = serde_json::from_str(&serialized).unwrap();
    state.apply_change(Some(&extra), None).unwrap();
    let (restored, overflowed) = state.snapshot();
    assert!(!overflowed);
    assert!(!restored.measured.output_tokens.overflow);
    assert_eq!(restored.measured.output_tokens.known, u64::MAX);
    assert_eq!(
        restored.measured.output_tokens.completeness,
        Completeness::Complete
    );
    state.apply_change(Some(&full), None).unwrap();
    assert!(matches!(
        state.apply_change(Some(&extra), None),
        Err(StatisticsArithmeticError::Underflow {
            counter: StatisticsCounter::InputTokens | StatisticsCounter::OutputTokens
        })
    ));
    assert_eq!(state.snapshot(), (AgentUsageTotals::default(), false));
}

fn live(
    run_id: &str,
    transport_attempt: u32,
    source_sequence: u64,
    elapsed_ms: u64,
    output_tokens: Option<u64>,
) -> LiveObservation {
    LiveObservation {
        instance_id: INSTANCE.into(),
        run_id: run_id.into(),
        turn_id: None,
        purpose: None,
        transport_attempt,
        source_sequence,
        elapsed_ms,
        output_tokens,
        context_used_tokens: None,
        context_size_tokens: None,
        phase: StatisticsPhase::Running,
        usage_status: UsageReportStatus::Reported,
        evidence: Evidence::Measured,
    }
}

fn terminal(
    record_id: &str,
    source: Source,
    evidence: Evidence,
    output_tokens: Option<u64>,
    response_millis: Option<u64>,
    ttft_millis: Option<u64>,
) -> TerminalObservation {
    TerminalObservation {
        record_id: record_id.into(),
        unit: ObservationUnit::ApiAttempt,
        source,
        outcome: Outcome::Succeeded,
        completed_at: 1_700_000_000,
        purpose: None,
        account_id: None,
        account_name: None,
        configured_model: None,
        sent_model: None,
        reported_model: None,
        effort: None,
        requested_service_tier: None,
        correlation: RunCorrelation::default(),
        call_count: None,
        usage: UsageCounters {
            output_tokens,
            ..Default::default()
        },
        timing: TimingObservation {
            ttft_millis,
            decode_millis: None,
            response_millis,
            first_output_source: FirstOutputSource::Incremental,
        },
        usage_status: UsageReportStatus::Reported,
        costs: Default::default(),
        acp_cost_scope: None,
        field_issues: Vec::new(),
        evidence,
    }
}

fn native(
    record_id: &str,
    output_tokens: Option<u64>,
    response_millis: Option<u64>,
) -> TerminalObservation {
    terminal(
        record_id,
        Source::NativeApi,
        Evidence::Measured,
        output_tokens,
        response_millis,
        None,
    )
}

fn live_rate(reducer: &LiveRateReducer) -> Option<(f64, u64, u64)> {
    reducer
        .active()
        .and_then(|active| active.live_rate)
        .map(|rate| {
            (
                rate.tokens_per_second,
                rate.interval_tokens,
                rate.interval_millis,
            )
        })
}

#[test]
fn live_rate_differences_monotonic_samples_of_one_attempt_only() {
    let mut reducer = LiveRateReducer::default();
    assert_eq!(
        reducer.observe(&live("request", 0, 1, 1_000, Some(12))),
        LiveSampleOutcome::Accepted
    );
    assert_eq!(live_rate(&reducer), None, "one sample is only a baseline");
    assert_eq!(
        reducer.observe(&live("request", 0, 2, 1_500, Some(12))),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::NonMonotonic),
        "a sample without growth is not a rate of zero"
    );
    assert_eq!(
        reducer.observe(&live("request", 0, 3, 2_000, Some(36))),
        LiveSampleOutcome::Accepted
    );
    let active = reducer.active().expect("foreground attempt");
    assert_eq!(
        active.live_rate.map(|rate| rate.tokens_per_second),
        Some(24.0)
    );
    assert_eq!(
        (active.source_sequence, active.elapsed_ms),
        (3, 2_000),
        "the ignored sample did not move the attempt"
    );

    // A sample that carries no output keeps the last valid rate and refreshes the context.
    let mut context = live("request", 0, 4, 2_100, None);
    context.context_used_tokens = Some(40_000);
    context.context_size_tokens = Some(200_000);
    assert_eq!(reducer.observe(&context), LiveSampleOutcome::Accepted);
    let active = reducer.active().unwrap();
    assert_eq!(
        active.live_rate.map(|rate| rate.tokens_per_second),
        Some(24.0)
    );
    assert_eq!(
        (active.context_used_tokens, active.context_size_tokens),
        (Some(40_000), Some(200_000))
    );

    // The next output sample is differenced against the last output sample, not the gap.
    assert_eq!(
        reducer.observe(&live("request", 0, 5, 3_000, Some(60))),
        LiveSampleOutcome::Accepted
    );
    assert_eq!(live_rate(&reducer), Some((24.0, 24, 1_000)));
    let mut later_context = live("request", 0, 6, 3_100, None);
    later_context.context_used_tokens = None;
    assert_eq!(reducer.observe(&later_context), LiveSampleOutcome::Accepted);
    assert_eq!(
        reducer.active().unwrap().context_used_tokens,
        Some(40_000),
        "a sample without usage_update keeps the last known context"
    );
}

#[test]
fn attempt_switch_stale_samples_lag_and_end_discard_the_baseline() {
    let mut reducer = LiveRateReducer::default();
    reducer.observe(&live("request", 0, 1, 1_000, Some(12)));
    reducer.observe(&live("request", 0, 2, 2_000, Some(36)));
    assert_eq!(live_rate(&reducer), Some((24.0, 24, 1_000)));

    // A retry is a new transport attempt: its first sample cannot use the old baseline.
    assert_eq!(
        reducer.observe(&live("request", 1, 3, 2_400, Some(48))),
        LiveSampleOutcome::Accepted
    );
    assert_eq!(reducer.active().unwrap().transport_attempt, 1);
    assert_eq!(live_rate(&reducer), None);
    assert_eq!(
        reducer.observe(&live("request", 1, 4, 2_500, Some(60))),
        LiveSampleOutcome::Accepted
    );
    assert_eq!(live_rate(&reducer), Some((120.0, 12, 100)));

    // A late sample of the replaced attempt is stale, not a new baseline.
    assert_eq!(
        reducer.observe(&live("request", 0, 2, 9_999, Some(1_000))),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::StaleSequence)
    );
    assert_eq!(
        reducer.observe(&live("request", 1, 4, 9_999, Some(1_000))),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::StaleSequence)
    );
    assert_eq!(live_rate(&reducer), Some((120.0, 12, 100)));

    // Lag drops the baseline only; the next two valid samples recompute the rate.
    reducer.mark_lag();
    assert_eq!(
        reducer.observe(&live("request", 1, 5, 2_600, Some(72))),
        LiveSampleOutcome::Accepted
    );
    assert_eq!(live_rate(&reducer), Some((120.0, 12, 100)));
    assert_eq!(
        reducer.observe(&live("request", 1, 6, 2_700, Some(84))),
        LiveSampleOutcome::Accepted
    );
    assert_eq!(live_rate(&reducer), Some((120.0, 12, 100)));

    // Invalid usage and auxiliary calls never touch the foreground attempt.
    let mut invalid = live("request", 1, 7, 2_800, Some(1));
    invalid.usage_status = UsageReportStatus::Invalid;
    assert_eq!(
        reducer.observe(&invalid),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::InvalidUsage)
    );
    let mut auxiliary = live("title", 0, 8, 2_850, Some(5));
    auxiliary.purpose = Some("title".into());
    assert_eq!(
        reducer.observe(&auxiliary),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::Auxiliary)
    );
    assert_eq!(reducer.active().unwrap().source_sequence, 6);

    // An auxiliary terminal never clears another run's live state; the run's own does.
    reducer.finish_attempt(INSTANCE, "title");
    assert!(reducer.active().is_some());
    reducer.finish_attempt(INSTANCE, "request");
    assert!(reducer.active().is_none());

    // After ExecutionEnded the instance stays closed to its late samples.
    reducer.observe(&live("request", 1, 9, 3_000, Some(96)));
    assert!(reducer.active().is_some());
    reducer.end_execution();
    assert!(reducer.active().is_none());
    assert_eq!(
        reducer.observe(&live("request", 1, 10, 3_100, Some(100))),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::ExecutionEnded)
    );

    // A new execution instance opens a new live state; the old instance is stale.
    reducer.start_execution("instance-b");
    let mut old_instance = live("request", 0, 11, 10, Some(1));
    old_instance.instance_id = INSTANCE.into();
    assert_eq!(
        reducer.observe(&old_instance),
        LiveSampleOutcome::Ignored(LiveIgnoredReason::StaleInstance)
    );
    let mut new_instance = live("request", 0, 1, 10, Some(1));
    new_instance.instance_id = "instance-b".into();
    assert_eq!(reducer.observe(&new_instance), LiveSampleOutcome::Accepted);
    assert_eq!(reducer.active().unwrap().instance_id, "instance-b");
}

#[test]
fn single_success_rate_needs_positive_time_valid_usage_and_total_response() {
    let sample = terminal(
        "call",
        Source::NativeApi,
        Evidence::Measured,
        Some(100),
        Some(1_000),
        Some(200),
    );
    // The denominator is the total response time including the 200 ms first-token wait.
    let mut sample = sample;
    sample.timing.decode_millis = Some(800);
    assert_eq!(
        terminal_throughput_sample(&sample),
        Some(ThroughputSample {
            output_tokens: 100,
            response_millis: 1_000,
        })
    );
    assert_eq!(
        terminal_throughput_sample(&sample)
            .unwrap()
            .tokens_per_second(),
        100.0
    );

    for (label, output_tokens, response_millis, ttft_millis) in [
        ("zero output", Some(0), Some(1_000), Some(0)),
        ("missing output", None, Some(1_000), None),
        ("zero time", Some(100), Some(0), None),
        ("missing time", Some(100), None, None),
    ] {
        let candidate = terminal(
            "call",
            Source::NativeApi,
            Evidence::Measured,
            output_tokens,
            response_millis,
            ttft_millis,
        );
        assert!(terminal_throughput_sample(&candidate).is_none(), "{label}");
    }

    // Decode time alone is never a throughput denominator, and an inconsistent
    // first-token boundary (known ttft, unknown decode) rejects the pair.
    let mut decode_only = native("call", Some(100), None);
    decode_only.timing.decode_millis = Some(900);
    assert!(terminal_throughput_sample(&decode_only).is_none());
    let mut inconsistent = native("call", Some(100), Some(1_000));
    inconsistent.timing.ttft_millis = Some(200);
    assert!(terminal_throughput_sample(&inconsistent).is_none());

    // Failed, cancelled, invalid and legacy-unknown reports are details, not samples.
    for (outcome, status, source, evidence) in [
        (
            Outcome::Failed,
            UsageReportStatus::Reported,
            Source::NativeApi,
            Evidence::Measured,
        ),
        (
            Outcome::Cancelled,
            UsageReportStatus::Reported,
            Source::NativeApi,
            Evidence::Measured,
        ),
        (
            Outcome::Succeeded,
            UsageReportStatus::Invalid,
            Source::NativeApi,
            Evidence::Measured,
        ),
        (
            Outcome::Succeeded,
            UsageReportStatus::LegacyUnknown,
            Source::NativeApi,
            Evidence::Measured,
        ),
        (
            Outcome::Succeeded,
            UsageReportStatus::Reported,
            Source::LegacyUnknown,
            Evidence::Unknown,
        ),
    ] {
        let mut candidate = native("call", Some(100), Some(1_000));
        candidate.outcome = outcome;
        candidate.usage_status = status;
        candidate.source = source;
        candidate.evidence = evidence;
        assert!(terminal_throughput_sample(&candidate).is_none());
    }
}

#[test]
fn aggregate_throughput_is_weighted_and_ttft_uses_known_samples_only() {
    let mut aggregate = PerformanceAggregate::new(PerformancePopulation::Measured);
    assert_eq!(aggregate.tokens_per_second(), None);
    assert_eq!(aggregate.average_ttft_millis(), None);

    let mut first = native("a", Some(100), Some(1_000));
    first.timing.ttft_millis = Some(100);
    first.timing.decode_millis = Some(900);
    assert_eq!(
        aggregate.record(&first).unwrap(),
        PerformanceContribution {
            throughput: true,
            first_token: true,
        }
    );
    let second = native("b", Some(300), Some(6_000));
    assert_eq!(
        aggregate.record(&second).unwrap(),
        PerformanceContribution {
            throughput: true,
            first_token: false,
        }
    );
    // (100 + 300) tokens over (1 + 6) seconds, not the mean of 100 t/s and 50 t/s.
    let expected = 400.0 * 1_000.0 / 7_000.0;
    assert!((aggregate.tokens_per_second().unwrap() - expected).abs() < 1e-9);
    assert!((expected - 57.14).abs() < 0.01);
    assert_eq!(aggregate.average_ttft_millis(), Some(100.0));
    assert_eq!(
        (
            aggregate.throughput_sample_count(),
            aggregate.first_token_sample_count()
        ),
        (2, 1)
    );

    // Zero output, invalid timing and failed calls stay out of the sums but are not errors.
    for excluded in [
        native("zero", Some(0), Some(1_000)),
        native("no-time", Some(50), None),
        native("zero-time", Some(50), Some(0)),
        native("no-output", None, Some(1_000)),
    ] {
        let mut failed = excluded.clone();
        failed.outcome = Outcome::Failed;
        assert_eq!(
            aggregate.record(&excluded).unwrap(),
            PerformanceContribution::NONE
        );
        assert_eq!(
            aggregate.record(&failed).unwrap(),
            PerformanceContribution::NONE
        );
    }
    assert_eq!(
        (
            aggregate.throughput_sample_count(),
            aggregate.first_token_sample_count()
        ),
        (2, 1)
    );
    assert!((aggregate.tokens_per_second().unwrap() - expected).abs() < 1e-9);

    // A sample with a known ttft but an unknown decode keeps the pair out of both sums.
    let mut half_boundary = native("c", Some(10), Some(1_000));
    half_boundary.timing.ttft_millis = Some(100);
    assert_eq!(
        aggregate.record(&half_boundary).unwrap(),
        PerformanceContribution::NONE
    );
    assert_eq!(aggregate.first_token_sample_count(), 1);
}

#[test]
fn estimates_never_enter_the_measured_population() {
    let mut measured = PerformanceAggregate::new(PerformancePopulation::Measured);
    let mut estimated = PerformanceAggregate::new(PerformancePopulation::Estimated);

    let mut text_estimate = terminal(
        "acp:1:1",
        Source::AcpTextEstimate,
        Evidence::Estimated,
        Some(80),
        Some(2_000),
        None,
    );
    assert_eq!(
        performance_population(&text_estimate),
        Some(PerformancePopulation::Estimated)
    );
    // A producer that labels a text estimate as measured still cannot reach the measured group.
    text_estimate.evidence = Evidence::Measured;
    assert_eq!(
        performance_population(&text_estimate),
        Some(PerformancePopulation::Estimated)
    );
    assert_eq!(
        measured.record(&text_estimate).unwrap(),
        PerformanceContribution::NONE
    );
    assert_eq!(measured.throughput_sample_count(), 0);

    text_estimate.evidence = Evidence::Estimated;
    assert!(estimated.record(&text_estimate).unwrap().throughput);
    assert_eq!(estimated.tokens_per_second(), Some(40.0));

    let mut protocol_estimate = terminal(
        "acp:1:2",
        Source::AcpProtocol,
        Evidence::Estimated,
        Some(80),
        Some(2_000),
        None,
    );
    assert_eq!(
        performance_population(&protocol_estimate),
        Some(PerformancePopulation::Estimated)
    );
    assert_eq!(
        measured.record(&protocol_estimate).unwrap(),
        PerformanceContribution::NONE
    );
    protocol_estimate.evidence = Evidence::Measured;
    protocol_estimate.source = Source::AgYLog;
    assert_eq!(
        performance_population(&protocol_estimate),
        Some(PerformancePopulation::Measured)
    );

    let legacy = terminal(
        "legacy",
        Source::LegacyUnknown,
        Evidence::Unknown,
        Some(10),
        Some(10),
        None,
    );
    assert_eq!(performance_population(&legacy), None);
    assert!(terminal_throughput_sample(&legacy).is_none());
}

#[test]
fn unknown_usage_stays_unknown_instead_of_becoming_zero() {
    let mut totals = AgentUsageTotals::default();
    assert_eq!(
        totals.measured.output_tokens.completeness,
        Completeness::Unknown
    );

    let mut failed = native("failed", None, None);
    failed.usage = UsageCounters::default();
    failed.usage_status = UsageReportStatus::Missing;
    failed.outcome = Outcome::Failed;
    totals.record(&failed).unwrap();
    assert_eq!(totals.measured.output_tokens.known, 0);
    assert_eq!(
        totals.measured.output_tokens.completeness,
        Completeness::Unknown,
        "a missing report is unknown, not a known zero"
    );
    assert_eq!(totals.measured.output_tokens.covered, 0);
    assert_eq!(totals.measured.output_tokens.applicable, 1);
    assert!(
        totals
            .measured
            .output_tokens
            .reasons
            .contains(CoverageReason::ProviderUnreported)
    );
    assert_eq!(totals.native_api_attempts.failed, 1);

    // A reported zero is a real zero.
    totals.record(&native("zero", Some(0), Some(10))).unwrap();
    assert_eq!(totals.measured.output_tokens.known, 0);
    assert_eq!(
        totals.measured.output_tokens.completeness,
        Completeness::Partial,
        "one reported zero among missing reports is a known part"
    );
    assert_eq!(totals.measured.output_tokens.covered, 1);
    assert_eq!(totals.measured.output_tokens.applicable, 2);
    assert!(
        totals
            .measured
            .output_tokens
            .reasons
            .contains(CoverageReason::ProviderUnreported)
    );
    assert_eq!(totals.native_api_attempts.succeeded, 1);

    let mut partial = native("partial", Some(5), Some(10));
    partial.usage.input_tokens = Some(50);
    totals.record(&partial).unwrap();
    assert_eq!(totals.measured.output_tokens.known, 5);
    assert_eq!(totals.measured.input_tokens.known, 50);
    assert_eq!(
        totals.measured.input_tokens.completeness,
        Completeness::Partial
    );
    assert_eq!(
        totals.measured.cache_read_tokens.completeness,
        Completeness::Unknown
    );

    // ACP prompts count separately; their verified calls stay unknown without a measurement,
    // and estimated tokens never mix into the measured counters.
    let mut prompt = terminal(
        "acp:1:1",
        Source::AcpTextEstimate,
        Evidence::Estimated,
        Some(80),
        Some(2_000),
        None,
    );
    prompt.unit = ObservationUnit::AcpPrompt;
    prompt.outcome = Outcome::Cancelled;
    totals.record(&prompt).unwrap();
    assert_eq!(totals.acp_prompts.cancelled, 1);
    assert_eq!(totals.native_api_attempts.succeeded, 2);
    assert_eq!(totals.estimated.output_tokens.known, 80);
    assert_eq!(totals.measured.output_tokens.known, 5);
    assert_eq!(
        totals.known_internal_api_calls.completeness,
        Completeness::Unknown
    );
    let mut measured_prompt = terminal(
        "acp:1:2",
        Source::AgYLog,
        Evidence::Measured,
        Some(120),
        Some(1_000),
        None,
    );
    measured_prompt.unit = ObservationUnit::AcpPrompt;
    measured_prompt.call_count = Some(3);
    totals.record(&measured_prompt).unwrap();
    assert_eq!(totals.measured.output_tokens.known, 125);
    assert_eq!(totals.acp_prompts.succeeded, 1);
    assert_eq!(totals.known_internal_api_calls.known, 3);
    assert_eq!(
        totals.known_internal_api_calls.completeness,
        Completeness::Partial,
        "the unmeasured prompt keeps the call count a known part"
    );
}

#[test]
fn overflow_is_rejected_without_saturating() {
    let mut totals = AgentUsageTotals::default();
    totals
        .record(&native("huge", Some(u64::MAX), Some(1)))
        .unwrap();
    let before = totals;
    assert_eq!(
        totals.record(&native("more", Some(1), Some(1))),
        Err(StatisticsArithmeticError::Overflow {
            counter: StatisticsCounter::OutputTokens,
        })
    );
    assert_eq!(totals, before, "a rejected fold changes no counter at all");

    let mut aggregate = PerformanceAggregate::new(PerformancePopulation::Measured);
    aggregate
        .record(&native("huge", Some(u64::MAX), Some(1_000)))
        .unwrap();
    assert_eq!(
        aggregate.record(&native("more", Some(1), Some(1_000))),
        Err(StatisticsArithmeticError::Overflow {
            counter: StatisticsCounter::ThroughputOutputTokens,
        })
    );
    assert_eq!(aggregate.throughput_sample_count(), 1);

    let mut counter = KnownCounter::new(u64::MAX - 1, Completeness::Complete);
    assert_eq!(
        counter.record(Some(2), StatisticsCounter::InternalApiCalls),
        Err(StatisticsArithmeticError::Overflow {
            counter: StatisticsCounter::InternalApiCalls,
        })
    );
    assert_eq!(counter.known, u64::MAX - 1);
    assert_eq!(
        counter.record(Some(1), StatisticsCounter::InternalApiCalls),
        Ok(())
    );
}

#[test]
fn last_completed_never_rolls_back_but_accepts_a_late_upgrade() {
    let mut first_sample = terminal(
        "a",
        Source::NativeApi,
        Evidence::Measured,
        Some(100),
        Some(1_000),
        Some(200),
    );
    first_sample.timing.decode_millis = Some(800);
    let first = CompletedStatistics::from_terminal(&first_sample);
    assert_eq!(first.tokens_per_second, Some(100.0));
    assert_eq!(
        (first.ttft_millis, first.response_millis),
        (Some(200), Some(1_000))
    );

    let mut older = native("old", Some(50), Some(1_000));
    older.completed_at -= 10;
    assert!(!first.superseded_by(&older));
    let mut newer = native("new", Some(50), Some(1_000));
    newer.completed_at += 10;
    assert!(first.superseded_by(&newer));

    let mut upgrade = terminal(
        "a",
        Source::AgYLog,
        Evidence::Measured,
        Some(120),
        Some(1_000),
        None,
    );
    upgrade.completed_at -= 10;
    assert!(
        first.superseded_by(&upgrade),
        "the same record upgrades in place"
    );
    let upgraded = CompletedStatistics::from_terminal(&upgrade);
    assert_eq!(upgraded.tokens_per_second, Some(120.0));
    assert_eq!(upgraded.ttft_millis, None, "unknown latency is not zero");
}
