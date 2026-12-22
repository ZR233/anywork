//! Deterministic regression tests for PR #968 item 4:
//! explicit per-thread `legacy_usage_carry` provenance, lossless V1/V2/V3 rebuild,
//! residual lower bounds, idempotency, and unconditional thread-delete retraction.

use pl_model_types::usage::CoverageReason;
use pl_studio_statistics::{
    Completeness, Evidence, ObservationUnit, Outcome, RunCorrelation, Source, TerminalObservation,
    TimingObservation, UsageContribution, UsageCosts, UsageCounters, UsageReportStatus,
};

fn summary_with(
    input: u64,
    output: u64,
    cache_read: u64,
    calls: u64,
) -> any_agent::thread::UsageSummary {
    let mut summary = any_agent::thread::UsageSummary::default();
    summary.totals.prompt_tokens = input;
    summary.totals.completion_tokens = output;
    summary.totals.cached_prompt_tokens = cache_read;
    summary.totals.inference_count = calls;
    summary
}

fn native_obs(record_id: &str, input: u64, output: u64, cache_read: u64) -> TerminalObservation {
    TerminalObservation {
        record_id: record_id.into(),
        unit: ObservationUnit::ApiAttempt,
        source: Source::NativeApi,
        outcome: Outcome::Succeeded,
        completed_at: 1_700_000_000,
        purpose: Some("turn".into()),
        account_id: Some("acct".into()),
        account_name: Some("Account".into()),
        configured_model: Some("model".into()),
        sent_model: Some("model".into()),
        reported_model: Some("model".into()),
        effort: None,
        requested_service_tier: None,
        correlation: RunCorrelation {
            turn_id: Some("t1".into()),
            run_id: Some("r1".into()),
        },
        call_count: None,
        usage: UsageCounters {
            input_tokens: Some(input),
            output_tokens: Some(output),
            cache_read_tokens: Some(cache_read),
            cache_write_tokens: Some(0),
            reasoning_tokens: Some(0),
            total_tokens: Some(input + output),
        },
        timing: TimingObservation {
            ttft_millis: Some(10),
            decode_millis: Some(20),
            response_millis: Some(30),
            first_output_source: pl_protocol::FirstOutputSource::Incremental,
        },
        usage_status: UsageReportStatus::Reported,
        evidence: Evidence::Measured,
        costs: UsageCosts::default(),
        acp_cost_scope: None,
        field_issues: Vec::new(),
    }
}

#[test]
fn from_legacy_summary_never_fabricates_verified_calls_or_complete_status() {
    let summary = summary_with(500, 120, 40, 3);
    let carry = UsageContribution::from_legacy_summary(&summary);
    assert_eq!(carry.native_inference_calls.sum, 3);
    assert_eq!(carry.native_inference_calls.reported, 0);
    assert_eq!(carry.native_inference_calls.legacy_unknown, 1);
    assert_eq!(carry.native_api_attempts.succeeded, 0);
    assert_eq!(carry.native_api_attempts.failed, 0);
    assert_eq!(carry.native_api_attempts.cancelled, 0);
    assert_eq!(carry.native_api_attempts.unknown, 0);

    let mut acc = pl_studio_statistics::AgentUsageAccumulator::default();
    acc.apply_change(None, Some(&carry)).unwrap();
    let (totals, overflow) = acc.snapshot();
    assert!(!overflow);
    assert_eq!(totals.measured.input_tokens.known, 500);
    assert_eq!(
        totals.measured.input_tokens.completeness,
        Completeness::Partial
    );
    assert!(
        totals
            .measured
            .input_tokens
            .reasons
            .contains(CoverageReason::LegacyUnknown)
    );
    assert_eq!(totals.measured.output_tokens.known, 120);
    assert_eq!(totals.measured.cache_read_tokens.known, 40);
    assert_eq!(totals.native_inference_calls.known, 3);
    assert_eq!(
        totals.native_inference_calls.completeness,
        Completeness::Partial
    );
    assert!(
        totals
            .native_inference_calls
            .reasons
            .contains(CoverageReason::LegacyUnknown)
    );
}

#[test]
fn legacy_residual_preserves_lower_bound_without_double_counting_or_false_complete() {
    let raw = UsageContribution::from_terminal(&native_obs("raw-1", 100, 30, 10), Some(true));
    // Old summary has higher input (250 vs 100) and calls (3 vs 1), lower output (20 vs 30).
    let old = summary_with(250, 20, 10, 3);
    let carry = UsageContribution::legacy_residual(&raw, &old, false)
        .expect("residual required when old exceeds raw");
    assert_eq!(carry.measured.input.sum, 150);
    assert_eq!(carry.measured.input.legacy_unknown, 1);
    // Numeric lower bound (old output 20 <= raw output 30) does NOT prove the 2 uncertain legacy
    // calls reported output: carry.sum is 0, yet legacy_unknown MUST be 1!
    assert_eq!(carry.measured.output.sum, 0);
    assert_eq!(carry.measured.output.legacy_unknown, 1);
    assert_eq!(carry.native_inference_calls.sum, 2);
    assert_eq!(carry.native_inference_calls.reported, 0);
    assert_eq!(carry.native_inference_calls.legacy_unknown, 1);

    let mut acc = pl_studio_statistics::AgentUsageAccumulator::default();
    acc.apply_change(None, Some(&raw)).unwrap();
    acc.apply_change(None, Some(&carry)).unwrap();
    let (totals, _) = acc.snapshot();
    // input == max(250, 100) = 250 (Partial + LegacyUnknown)
    assert_eq!(totals.measured.input_tokens.known, 250);
    assert_eq!(
        totals.measured.input_tokens.completeness,
        Completeness::Partial
    );
    assert!(
        totals
            .measured
            .input_tokens
            .reasons
            .contains(CoverageReason::LegacyUnknown)
    );
    // output == max(20, 30) = 30 (Partial + LegacyUnknown, NOT Complete!)
    assert_eq!(totals.measured.output_tokens.known, 30);
    assert_eq!(
        totals.measured.output_tokens.completeness,
        Completeness::Partial
    );
    assert!(
        totals
            .measured
            .output_tokens
            .reasons
            .contains(CoverageReason::LegacyUnknown)
    );
    // calls == max(3, 1) = 3 (Partial + LegacyUnknown, never fabricated verified calls!)
    assert_eq!(totals.native_inference_calls.known, 3);
    assert_eq!(
        totals.native_inference_calls.completeness,
        Completeness::Partial
    );

    // Positive case: when raw fully covers ALL historical calls AND fields with zero undecodable
    // rows, no carry is emitted and verified fields remain Complete.
    assert!(UsageContribution::legacy_residual(&raw, &summary_with(80, 20, 5, 1), false).is_none());
    let mut complete_acc = pl_studio_statistics::AgentUsageAccumulator::default();
    complete_acc.apply_change(None, Some(&raw)).unwrap();
    let (complete_totals, _) = complete_acc.snapshot();
    assert_eq!(
        complete_totals.measured.output_tokens.completeness,
        Completeness::Complete
    );
    assert_eq!(
        complete_totals.native_inference_calls.completeness,
        Completeness::Complete
    );

    // When undecodable raw exists, carry is still emitted with legacy_unknown even if raw >= old.
    let undec = UsageContribution::legacy_residual(&raw, &summary_with(80, 20, 5, 1), true)
        .expect("undecodable raw must preserve LegacyUnknown");
    assert_eq!(undec.native_inference_calls.legacy_unknown, 1);
    assert_eq!(undec.measured.output.legacy_unknown, 1);
}
