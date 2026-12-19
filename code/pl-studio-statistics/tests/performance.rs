use pl_protocol::FirstOutputSource;
use pl_studio_statistics::{
    Evidence, MetricAvailability, ModelMatchState, ObservationUnit, PerformanceSampleRow,
    PerformanceSummaryRow, Source, UsageReportStatus, performance_sample, summary_snapshots,
};

fn summary_row(account: &str, model: &str, effort: Option<&str>) -> PerformanceSummaryRow {
    PerformanceSummaryRow {
        account_id: account.into(),
        account_display_name: "Shared label".into(),
        model_id: model.into(),
        effort: effort.map(str::to_owned),
        requested_service_tier: None,
        sample_count: 1,
        completion_tokens: 20,
        total_ttft_millis: 0,
        ttft_sample_count: 1,
        total_response_millis: 100,
    }
}

#[test]
fn sorted_summary_groups_preserve_identity_order_and_weighted_metrics() {
    let mut unknown_effort = summary_row("account-a", "model-a", None);
    unknown_effort.account_display_name.clear();
    let mut high = summary_row("account-a", "model-a", Some("high"));
    high.completion_tokens = 4;
    high.total_response_millis = 900;
    high.ttft_sample_count = 0;
    let rows = [
        unknown_effort,
        high,
        summary_row("account-a", "model-b", Some("low")),
        summary_row("account-b", "model-a", None),
    ];
    let summaries = summary_snapshots(&rows);
    assert_eq!(
        summaries
            .iter()
            .map(|row| (row.account_id.as_str(), row.model_id.as_str()))
            .collect::<Vec<_>>(),
        [
            ("account-a", "model-a"),
            ("account-a", "model-b"),
            ("account-b", "model-a")
        ]
    );
    let first = &summaries[0];
    assert_eq!(first.account_display_name, "Shared label");
    assert_eq!(first.sample_count, 2);
    assert_eq!(first.completion_tokens, 24);
    assert_eq!(first.tokens_per_second, 24.0);
    assert_eq!(first.average_response_millis, 500.0);
    assert_eq!(first.ttft_sample_count, 1);
    assert_eq!(first.average_ttft_millis, Some(0.0));
    assert_eq!(
        first
            .effort_breakdowns
            .iter()
            .map(|row| row.effort.as_deref())
            .collect::<Vec<_>>(),
        [None, Some("high")]
    );
    assert_eq!(first.effort_breakdowns[1].average_ttft_millis, None);
    assert!(summary_snapshots(&[]).is_empty());
}

fn sample_row() -> PerformanceSampleRow {
    PerformanceSampleRow {
        thread_id: "thread".into(),
        call_id: "call".into(),
        purpose: None,
        completed_at: 1_780_000_000,
        account_id: "account".into(),
        account_display_name: "Account".into(),
        model_id: Some("model".into()),
        sent_model: "wire-model".into(),
        reported_model: Some("wire-model".into()),
        effort: None,
        requested_service_tier: None,
        completion_tokens: Some(100),
        usage_status: UsageReportStatus::Reported,
        first_output_source: FirstOutputSource::Incremental,
        ttft_millis: Some(20),
        decode_millis: Some(80),
        response_millis: Some(100),
        has_throughput_sample: true,
        session_id: Some("session".into()),
        agent_id: Some("agent".into()),
        source: Source::NativeApi,
        evidence: Evidence::Measured,
        unit: Some(ObservationUnit::ApiAttempt),
        call_count: None,
        usage: None,
    }
}

/// Every reason a metric may be unavailable stays distinguishable; a missing measurement is
/// never folded into a zero latency or a zero rate.
#[test]
fn sample_projection_keeps_metric_reasons_and_measured_speed() {
    let available = performance_sample(&sample_row());
    assert_eq!(available.ttft_availability, MetricAvailability::Available);
    assert_eq!(
        available.throughput_availability,
        MetricAvailability::Available
    );
    assert_eq!(available.tokens_per_second, Some(1_000.0));
    assert_eq!(available.model_match_state, ModelMatchState::Matched);
    assert_eq!(available.sent_model.as_deref(), Some("wire-model"));
    assert!(available.agent.is_some());

    type MetricCase = (
        &'static str,
        Box<dyn Fn(&mut PerformanceSampleRow)>,
        MetricAvailability,
        MetricAvailability,
    );
    let cases: [MetricCase; 8] = [
        (
            "text estimate never reports a first token",
            Box::new(|row| row.source = Source::AcpTextEstimate),
            MetricAvailability::NotCollected,
            MetricAvailability::Available,
        ),
        (
            "legacy timing without a first-token boundary",
            Box::new(|row| {
                row.ttft_millis = None;
                row.decode_millis = None;
                row.first_output_source = FirstOutputSource::LegacyUnknown;
            }),
            MetricAvailability::LegacyUnknown,
            MetricAvailability::Available,
        ),
        (
            "no timing at all",
            Box::new(|row| {
                row.ttft_millis = None;
                row.decode_millis = None;
                row.response_millis = None;
            }),
            MetricAvailability::NotCollected,
            MetricAvailability::NotCollected,
        ),
        (
            "response without visible output",
            Box::new(|row| {
                row.ttft_millis = None;
                row.decode_millis = None;
            }),
            MetricAvailability::NoVisibleOutput,
            MetricAvailability::Available,
        ),
        (
            "inconsistent first-token boundary",
            Box::new(|row| row.decode_millis = Some(81)),
            MetricAvailability::InvalidTiming,
            MetricAvailability::Available,
        ),
        (
            "legacy usage status",
            Box::new(|row| row.usage_status = UsageReportStatus::LegacyUnknown),
            MetricAvailability::Available,
            MetricAvailability::LegacyUnknown,
        ),
        (
            "invalid usage status",
            Box::new(|row| row.usage_status = UsageReportStatus::Invalid),
            MetricAvailability::Available,
            MetricAvailability::InvalidUsage,
        ),
        (
            "zero output tokens",
            Box::new(|row| row.completion_tokens = Some(0)),
            MetricAvailability::Available,
            MetricAvailability::ZeroOutput,
        ),
    ];
    for (label, mutate, ttft, throughput) in cases {
        let mut row = sample_row();
        mutate(&mut row);
        let sample = performance_sample(&row);
        assert_eq!(sample.ttft_availability, ttft, "{label}");
        assert_eq!(sample.throughput_availability, throughput, "{label}");
    }

    let mut missing_output = sample_row();
    missing_output.completion_tokens = None;
    assert_eq!(
        performance_sample(&missing_output).throughput_availability,
        MetricAvailability::MissingOutput
    );

    let mut unpaired = sample_row();
    unpaired.has_throughput_sample = false;
    let unpaired = performance_sample(&unpaired);
    assert_eq!(
        unpaired.throughput_availability,
        MetricAvailability::InvalidTiming
    );
    assert_eq!(unpaired.tokens_per_second, None);
}

/// 缺失发送证据（存储层把 NULL 读成空串）时既不投影空发送身份，也不用配置模型冒充，
/// 更不误标为不匹配；真实发送与报告不一致仍是不匹配。
#[test]
fn sample_projection_never_invents_a_sent_identity_or_a_mismatch() {
    // 实测核对：model_id = reported_model = gemini-4-neon，sent_model 为 NULL。
    let mut no_sent = sample_row();
    no_sent.model_id = Some("gemini-4-neon".into());
    no_sent.sent_model = String::new();
    no_sent.reported_model = Some("gemini-4-neon".into());
    let sample = performance_sample(&no_sent);
    assert_eq!(sample.sent_model, None, "空串不是发送证据");
    assert_eq!(sample.model_id.as_deref(), Some("gemini-4-neon"));
    assert_eq!(sample.reported_model.as_deref(), Some("gemini-4-neon"));
    assert_eq!(sample.model_match_state, ModelMatchState::LegacyUnknown);
    assert_ne!(sample.model_match_state, ModelMatchState::Mismatched);

    // 空白串同样没有发送证据，报告不同也不构成不匹配。
    let mut blank = sample_row();
    blank.sent_model = "   ".into();
    blank.reported_model = Some("other-model".into());
    let sample = performance_sample(&blank);
    assert_eq!(sample.sent_model, None);
    assert_eq!(sample.model_match_state, ModelMatchState::LegacyUnknown);

    // 无发送证据且未报告：仍按原契约是未报告。
    let mut unreported = sample_row();
    unreported.sent_model = String::new();
    unreported.reported_model = None;
    let sample = performance_sample(&unreported);
    assert_eq!(sample.sent_model, None);
    assert_eq!(sample.model_match_state, ModelMatchState::Unreported);

    // 反例保护：真实发送与报告不一致仍是不匹配。
    let mut real = sample_row();
    real.sent_model = "sent-model".into();
    real.reported_model = Some("other-model".into());
    let sample = performance_sample(&real);
    assert_eq!(sample.sent_model.as_deref(), Some("sent-model"));
    assert_eq!(sample.model_match_state, ModelMatchState::Mismatched);

    // 未配置模型仍不投影发送身份；实测来源保留报告模型。
    let mut unconfigured = sample_row();
    unconfigured.model_id = None;
    unconfigured.sent_model = String::new();
    unconfigured.reported_model = Some("gemini-4-neon".into());
    unconfigured.source = Source::AgYLog;
    let sample = performance_sample(&unconfigured);
    assert_eq!(sample.sent_model, None);
    assert_eq!(sample.model_match_state, ModelMatchState::LegacyUnknown);
    assert_eq!(sample.reported_model.as_deref(), Some("gemini-4-neon"));
}

/// An unconfigured model stays unknown; a verified AGY measurement still keeps its reported
/// model, and the wire identities never repair the configured model.
#[test]
fn sample_projection_keeps_unknown_configured_model_and_reported_identity() {
    let mut unconfigured = sample_row();
    unconfigured.model_id = None;
    unconfigured.session_id = None;
    let sample = performance_sample(&unconfigured);
    assert_eq!(sample.model_match_state, ModelMatchState::LegacyUnknown);
    assert_eq!(sample.sent_model, None);
    assert_eq!(sample.reported_model, None);
    assert!(sample.agent.is_none());

    let mut agy = sample_row();
    agy.model_id = None;
    agy.source = Source::AgYLog;
    let sample = performance_sample(&agy);
    assert_eq!(sample.model_match_state, ModelMatchState::LegacyUnknown);
    assert_eq!(sample.reported_model.as_deref(), Some("wire-model"));

    let mut mismatched = sample_row();
    mismatched.reported_model = Some("other-model".into());
    assert_eq!(
        performance_sample(&mismatched).model_match_state,
        ModelMatchState::Mismatched
    );

    let mut unreported = sample_row();
    unreported.reported_model = None;
    let sample = performance_sample(&unreported);
    assert_eq!(sample.model_match_state, ModelMatchState::Unreported);
    assert_eq!(sample.reported_model, None);
}
