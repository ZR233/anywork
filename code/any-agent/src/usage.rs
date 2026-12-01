//! Accumulates model usage in the Agent-owned execution history.
pub use pl_model_types::usage::*;

use crate::model::ModelUsage;

impl crate::thread::UsageSummary {
    pub fn has_incomplete_usage(&self) -> bool {
        self.diagnostics.legacy_incomplete
            || self.diagnostics.incomplete_calls != 0
            || self.diagnostics.counts_overflowed
    }

    /// Add one terminal invocation. The caller owns effect-sequence idempotence and validates
    /// invocation identity before calling. Overflow retains representable existing totals, marks
    /// the contribution incomplete and never prevents reliable execution history from being saved.
    pub fn add_usage(
        &mut self,
        usage: &ModelUsage,
        source: UsageSource,
        primary: bool,
        throughput: Option<UsageThroughputSample>,
    ) {
        self.add_usage_sample(usage, source, primary, throughput, None);
    }

    /// Accounts for known counters while retaining whether the producer reported a terminal sample.
    /// Legacy records without sample provenance retain the counter-based analysis.
    pub fn add_usage_sample(
        &mut self,
        usage: &ModelUsage,
        source: UsageSource,
        primary: bool,
        throughput: Option<UsageThroughputSample>,
        terminal: Option<bool>,
    ) {
        let analysis = analyze_usage(usage);
        let mut issues = analysis.issues;
        let mut status = analysis.status;
        if terminal == Some(false) {
            issues.push(UsageIssue {
                field: UsageField::Total,
                reason: UsageIssueReason::NonTerminalSample,
            });
            if status == UsageStatus::Reported {
                status = UsageStatus::Partial;
            }
            self.cache.incomplete = true;
        }
        for (current, value, field) in [
            (
                &mut self.totals.inference_count,
                Some(1),
                UsageField::InferenceCount,
            ),
            (
                &mut self.totals.prompt_tokens,
                usage.input_tokens,
                UsageField::Input,
            ),
            (
                &mut self.totals.completion_tokens,
                usage.output_tokens,
                UsageField::Output,
            ),
            (
                &mut self.totals.cached_prompt_tokens,
                usage.cache_read_tokens,
                UsageField::CacheRead,
            ),
            (
                &mut self.totals.cache_write_tokens,
                usage.cache_write_tokens,
                UsageField::CacheWrite,
            ),
            (
                &mut self.totals.reasoning_tokens,
                usage.reasoning_tokens,
                UsageField::Reasoning,
            ),
            (
                &mut self.totals.total_tokens,
                analysis.total_tokens,
                UsageField::Total,
            ),
        ] {
            if let Some(value) = value {
                if let Some(next) = current.checked_add(value) {
                    *current = next;
                } else {
                    push_overflow(&mut issues, field);
                }
            }
        }
        if let Some((input, read)) = analysis.cache_sample {
            match (
                self.cache.input_tokens.checked_add(input),
                self.cache.read_tokens.checked_add(read),
                self.cache.sample_count.checked_add(1),
            ) {
                (Some(input), Some(read), Some(samples)) => {
                    self.cache.input_tokens = input;
                    self.cache.read_tokens = read;
                    self.cache.sample_count = samples;
                }
                _ => {
                    self.cache.incomplete = true;
                    push_overflow(&mut issues, UsageField::CachePair);
                }
            }
        } else {
            self.cache.incomplete = true;
        }
        let mut observation = UsageObservation {
            source,
            status,
            usage: usage.clone(),
            issues,
        };
        if primary {
            self.observe_context(analysis.context_tokens, &mut observation, throughput);
        }
        self.diagnostics.record(observation);
    }

    /// Publishes context and throughput when Core commits an already counted attempt.
    pub fn observe_committed_usage(
        &mut self,
        usage: &ModelUsage,
        source: UsageSource,
        throughput: Option<UsageThroughputSample>,
    ) {
        let analysis = analyze_usage(usage);
        let mut observation = UsageObservation {
            source,
            status: analysis.status,
            usage: usage.clone(),
            issues: analysis.issues,
        };
        self.observe_context(analysis.context_tokens, &mut observation, throughput);
    }

    fn observe_context(
        &mut self,
        context_tokens: Option<u64>,
        observation: &mut UsageObservation,
        throughput: Option<UsageThroughputSample>,
    ) {
        if let Some(tokens) = context_tokens {
            self.context.tokens = tokens;
        }
        if let Some(sample) = throughput
            && observation.source.outcome == UsageOutcome::Succeeded
            && sample.output_tokens > 0
            && sample.response_millis > 0
            && let Some(turn_id) = observation.source.turn_id.as_deref()
        {
            let previous = if self.throughput.turn_id == turn_id {
                self.throughput.clone()
            } else {
                UsageThroughputSummary::default()
            };
            match (
                previous.completion_tokens.checked_add(sample.output_tokens),
                previous.response_millis.checked_add(sample.response_millis),
            ) {
                (Some(tokens), Some(millis)) => {
                    self.throughput = UsageThroughputSummary {
                        turn_id: turn_id.to_owned(),
                        completion_tokens: tokens,
                        response_millis: millis,
                    };
                }
                _ => push_overflow(&mut observation.issues, UsageField::ThroughputPair),
            }
        }
        self.context.latest_call = Some(observation.clone());
    }
}

fn push_overflow(issues: &mut Vec<UsageIssue>, field: UsageField) {
    let issue = UsageIssue {
        field,
        reason: UsageIssueReason::Overflow,
    };
    if !issues.contains(&issue) {
        issues.push(issue);
    }
}
