//! Product read model of the most recent comparable transport usage samples.

use crate::{ThreadRuntimeLiveUsage, ThreadRuntimeUsageState};
use any_agent::{
    thread::{ApiStatsBatch, ApiStatsObservation, AttemptStatus, ExecutionPhase, ThreadSnapshot},
    usage::{UsageStatus, analyze_usage},
};
use std::sync::Arc;

#[derive(Debug, Default)]
pub(super) struct LiveTelemetry {
    attempt: Option<Attempt>,
}

#[derive(Debug)]
struct Attempt {
    request_id: Arc<str>,
    turn_id: Arc<str>,
    generation: u32,
    previous: Option<(u64, u64)>, // cumulative output tokens, then elapsed milliseconds
    interval: Option<(u64, u64)>,
    context_tokens: Option<u64>,
    sequence: u64,
}

impl LiveTelemetry {
    pub(super) fn observe(&mut self, batch: &ApiStatsBatch) {
        if self.attempt.as_ref().is_none_or(|attempt| {
            attempt.request_id != batch.request_id || attempt.generation != batch.transport_attempt
        }) {
            self.attempt = Some(Attempt {
                request_id: Arc::clone(&batch.request_id),
                turn_id: Arc::clone(&batch.turn_id),
                generation: batch.transport_attempt,
                previous: None,
                interval: None,
                context_tokens: None,
                sequence: batch.api_seq,
            });
        }
        let attempt = self.attempt.as_mut().unwrap();
        match &batch.observation {
            ApiStatsObservation::Usage {
                totals,
                terminal: false,
            } => {
                let analysis = analyze_usage(totals);
                if analysis.status == UsageStatus::Invalid {
                    return;
                }
                attempt.context_tokens = analysis.total_tokens.or(attempt.context_tokens);
                if let Some(tokens) = totals.output_tokens {
                    if let Some((previous_tokens, previous_time)) = attempt.previous {
                        if tokens <= previous_tokens || batch.elapsed_ms <= previous_time {
                            return;
                        }
                        attempt.interval =
                            Some((tokens - previous_tokens, batch.elapsed_ms - previous_time));
                    }
                    attempt.previous = Some((tokens, batch.elapsed_ms));
                }
                attempt.sequence = batch.api_seq;
            }
            ApiStatsObservation::Finished(_) => {
                self.attempt = None;
            }
            _ => {}
        }
    }

    pub(super) fn project(&self, snapshot: &ThreadSnapshot) -> Option<ThreadRuntimeLiveUsage> {
        let attempt = self.attempt.as_ref()?;
        let active = snapshot.attempts.last()?;
        if active.attempt_id != attempt.request_id.as_ref()
            || active.turn_id != attempt.turn_id.as_ref()
            || active.status != AttemptStatus::Running
            || snapshot
                .execution
                .as_ref()
                .is_some_and(|execution| execution.phase == ExecutionPhase::Stopping)
        {
            return None;
        }
        Some(ThreadRuntimeLiveUsage {
            turn_id: attempt.turn_id.to_string(),
            attempt_id: attempt.request_id.to_string(),
            completion_tokens: attempt.interval.map(|(tokens, _)| tokens),
            response_millis: attempt.interval.map(|(_, millis)| millis),
            latest_context_tokens: attempt.context_tokens,
            state: ThreadRuntimeUsageState::Live,
            observation_sequence: attempt.sequence,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::{model::ModelUsage, thread::current::RuntimeEpoch};

    #[test]
    fn live_rate_uses_two_samples_from_the_same_transport_attempt() {
        let mut telemetry = LiveTelemetry::default();
        let mut sequence = 0_u64;
        let mut usage = |transport_attempt, elapsed_ms, tokens, terminal| {
            sequence += 1;
            ApiStatsBatch {
                thread_id: Arc::from("thread"),
                turn_id: Arc::from("turn"),
                request_id: Arc::from("request"),
                runtime_epoch: RuntimeEpoch::new(),
                api_seq: sequence,
                transport_attempt,
                elapsed_ms,
                observation: ApiStatsObservation::Usage {
                    totals: ModelUsage {
                        output_tokens: Some(tokens),
                        ..Default::default()
                    },
                    terminal,
                },
            }
        };
        telemetry.observe(&usage(0, 1_000, 12, false));
        assert_eq!(telemetry.attempt.as_ref().unwrap().interval, None);
        telemetry.observe(&usage(0, 1_500, 12, false));
        telemetry.observe(&usage(0, 2_000, 36, false));
        assert_eq!(
            telemetry.attempt.as_ref().unwrap().interval,
            Some((24, 1_000))
        );

        telemetry.observe(&usage(1, 140, 8, true));
        assert_eq!(telemetry.attempt.unwrap().interval, None);
    }
}
