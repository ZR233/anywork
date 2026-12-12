//! Admission for physical inference requests shared by the host's native model routes.
use std::{
    num::{NonZeroU32, NonZeroU64},
    time::Instant,
};
use tokio::sync::watch;

/// A shared limit for one host invocation, including child threads, retries and compaction.
/// The host awaits [`Self::exhausted`] alongside its normal cancellation path so tools
/// and waiting threads are stopped by their existing owners.
#[derive(Debug, Clone)]
pub struct RunBudget {
    account: watch::Sender<Account>,
}

#[derive(Debug)]
struct Account {
    deadline: Option<Instant>,
    remaining_inferences: Option<u32>,
    remaining_output: Option<u64>,
    refusal: Option<RunBudgetExceeded>,
}

/// The first limit that denied further work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RunBudgetExceeded {
    #[error("run deadline reached")]
    Deadline,
    #[error("run inference limit reached")]
    Inferences,
    #[error("run output token limit reached or remaining allowance unknown")]
    OutputTokens,
}

impl Account {
    fn exceeded(&self) -> Option<RunBudgetExceeded> {
        self.refusal.or_else(|| {
            self.deadline
                .is_some_and(|at| Instant::now() >= at)
                .then_some(RunBudgetExceeded::Deadline)
        })
    }
}

impl RunBudget {
    pub fn new(max_inferences: Option<NonZeroU32>, deadline: Option<Instant>) -> Self {
        Self {
            account: watch::Sender::new(Account {
                deadline,
                remaining_inferences: max_inferences.map(NonZeroU32::get),
                remaining_output: None,
                refusal: None,
            }),
        }
    }

    /// Limit subsequent submissions using settled provider usage. Concurrent streams
    /// already sent can collectively exceed the threshold before their receipts arrive.
    pub fn with_max_output_tokens(self, limit: NonZeroU64) -> Self {
        self.account.send_modify(|account| {
            let remaining = account.remaining_output.get_or_insert(limit.get());
            *remaining = (*remaining).min(limit.get());
        });
        self
    }

    /// The final allowed call may complete. Exhaustion of a counter is observed
    /// only when the next send would exceed the limit.
    pub fn exceeded(&self) -> Option<RunBudgetExceeded> {
        self.account.borrow().exceeded()
    }

    /// Cancellation safe, including when the refusal preceded subscription.
    pub async fn exhausted(&self) -> RunBudgetExceeded {
        let mut receiver = self.account.subscribe();
        let refused = async {
            loop {
                if let Some(reason) = receiver.borrow_and_update().refusal {
                    return reason;
                }
                receiver.changed().await.expect("budget owns the sender");
            }
        };
        let deadline = self.account.borrow().deadline;
        match deadline {
            Some(deadline) => tokio::select! {
                biased;
                reason = refused => reason,
                _ = tokio::time::sleep_until(deadline.into()) => RunBudgetExceeded::Deadline,
            },
            None => refused.await,
        }
    }

    // The check and charge share one short synchronous write. No I/O or callback
    // takes place while holding the account, and only the first refusal wakes waiters.
    pub(super) fn admit(&self) -> Result<(), RunBudgetExceeded> {
        let mut result = Ok(());
        self.account.send_if_modified(|account| {
            let reason = if let Some(reason) = account.exceeded() {
                reason
            } else if account.remaining_inferences == Some(0) {
                RunBudgetExceeded::Inferences
            } else if account.remaining_output == Some(0) {
                RunBudgetExceeded::OutputTokens
            } else {
                if let Some(remaining) = &mut account.remaining_inferences {
                    *remaining -= 1;
                }
                return false;
            };
            result = Err(reason);
            account.refusal.replace(reason).is_none()
        });
        result
    }

    pub(super) fn settle_output(&self, output: Option<u64>) {
        self.account.send_if_modified(|account| {
            if let Some(remaining) = &mut account.remaining_output {
                *remaining = output.map_or(0, |used| remaining.saturating_sub(used));
            }
            false
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn cloned_routes_share_one_last_send_and_a_latched_refusal() {
        let budget = RunBudget::new(NonZeroU32::new(1), None);
        let barrier = std::sync::Barrier::new(2);
        let reserve = || {
            barrier.wait();
            budget.admit()
        };
        let accepted = std::thread::scope(|scope| {
            let child = scope.spawn(reserve);
            let parent = reserve();
            [parent, child.join().unwrap()]
        });
        assert_eq!(accepted.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(budget.exhausted().await, RunBudgetExceeded::Inferences);
    }

    #[tokio::test]
    async fn deadline_wakes_an_idle_run_without_provider_activity() {
        let budget = RunBudget::new(None, Some(Instant::now()));
        assert_eq!(budget.exhausted().await, RunBudgetExceeded::Deadline);
        assert_eq!(budget.admit(), Err(RunBudgetExceeded::Deadline));
    }

    #[tokio::test]
    async fn children_charge_one_output_allowance_and_unknown_usage_stops_admission() {
        for last in [Some(4), Some(6), None] {
            let budget = RunBudget::new(None, Some(Instant::now() + Duration::from_secs(20)))
                .with_max_output_tokens(NonZeroU64::new(10).unwrap());
            let child = budget.clone();
            budget.admit().unwrap();
            budget.settle_output(Some(6));
            child.admit().unwrap();
            child.settle_output(last);
            assert_eq!(budget.admit(), Err(RunBudgetExceeded::OutputTokens));
            assert_eq!(child.exhausted().await, RunBudgetExceeded::OutputTokens);
        }
    }
}
