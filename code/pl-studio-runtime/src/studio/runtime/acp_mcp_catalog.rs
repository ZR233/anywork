//! One catalog installer per physical ACP member.

use std::sync::Arc;

use any_agent::thread::AgentHost;
use tokio_util::sync::CancellationToken;

use crate::studio::runtime::acp_workspace_tools::{AcpMcpCatalogSnapshot, WorkspaceTools};
use crate::studio::thread_factory::mcp::ThreadMcpOwner;
use crate::thread_assembler::StudioAgentHost;

/// Retry delays after a failed catalog build or install, in order.
///
/// The sequence is bounded so a persistently broken server cannot spin the installer, and every
/// wait is cancellable so a close or a newer target never waits for it.
const CATALOG_RETRY_BACKOFF: [std::time::Duration; 5] = [
    std::time::Duration::from_millis(200),
    std::time::Duration::from_millis(500),
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(4),
];

/// Why the installer woke up.
enum Wake {
    /// A new MCP generation or configuration change published a new target.
    Target,
    /// The bounded retry timer fired for the target that already failed.
    Retry,
}

/// Delay before the next attempt after `failures` consecutive failures.
///
/// `None` means a target that never failed (wait for a new target) or a spent budget: the
/// sequence is bounded so a persistently broken server cannot spin the installer.
fn retry_backoff(failures: usize) -> Option<std::time::Duration> {
    failures
        .checked_sub(1)
        .and_then(|index| CATALOG_RETRY_BACKOFF.get(index))
        .copied()
}

/// Folds one wake into the retry budget: the observed catalog version plus how many failures it
/// may still spend.
///
/// A `Wake::Target` always starts a full budget. A retry timer that won the `select` while a
/// publish landed is also a new target, which is why the reason alone is never trusted: any
/// advanced version resets the budget for the target it describes.
fn adopt_wake(wake: &Wake, observed: u64, last_observed: u64, failures: usize) -> (u64, usize) {
    if matches!(wake, Wake::Target) || observed != last_observed {
        (observed, 0)
    } else {
        (last_observed, failures)
    }
}

/// Reinstalls a member's whole Program catalog when its MCP generation changes.
///
/// Exactly one of these runs per physical instance. It holds no resources, publication or
/// Program lock while it builds a catalog, and it rechecks the physical incarnation and the
/// close state immediately before the atomic replacement.
pub(super) struct AcpCatalogInstaller {
    workspace: Arc<WorkspaceTools>,
    host: Arc<StudioAgentHost>,
    has_children: bool,
    program_owner: AgentHost,
    owner: Arc<ThreadMcpOwner>,
    cancellation: CancellationToken,
}

impl AcpCatalogInstaller {
    pub(super) fn new(
        workspace: Arc<WorkspaceTools>,
        catalog: AcpMcpCatalogSnapshot,
        host: Arc<StudioAgentHost>,
        has_children: bool,
        program_owner: AgentHost,
        cancellation: CancellationToken,
    ) -> Self {
        Self {
            workspace,
            host,
            has_children,
            program_owner,
            owner: catalog.owner,
            cancellation,
        }
    }

    /// The receiver was subscribed by the caller before the first lease was read.
    pub(super) fn spawn(
        self,
        changes: tokio::sync::watch::Receiver<u64>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(self.run(changes))
    }

    /// Whether this installer may still install for the same physical instance.
    fn admits(&self) -> bool {
        !self.cancellation.is_cancelled()
            && !self.owner.cancellation().is_cancelled()
            && self.owner.is_current_incarnation()
    }

    /// Waits until this installer may (re)install something.
    ///
    /// `None` stops the installer: the member is closing, or the catalog signal is gone. A new
    /// target always wins over a pending retry wait and starts a fresh retry budget.
    ///
    /// The reason reported here is not proof by itself: `run` confirms it against the watch
    /// version it consumes, because a publish that lands while this select is polling Pending is
    /// still a coalesced new target even when the timer branch wins.
    async fn wait(
        &self,
        changes: &mut tokio::sync::watch::Receiver<u64>,
        failures: usize,
    ) -> Option<Wake> {
        let Some(backoff) = retry_backoff(failures) else {
            // No failure yet, or the bounded retries are exhausted: the retained error and the
            // last successfully installed catalog stay until a new target arrives.
            return tokio::select! {
                biased;
                () = self.cancellation.cancelled() => None,
                changed = changes.changed() => changed.ok().map(|()| Wake::Target),
            };
        };
        let wait = tokio::time::sleep(backoff);
        tokio::pin!(wait);
        tokio::select! {
            biased;
            () = self.cancellation.cancelled() => None,
            // A newer target supersedes the pending retry and installs without waiting it out.
            changed = changes.changed() => changed.ok().map(|()| Wake::Target),
            () = &mut wait => self.admits().then_some(Wake::Retry),
        }
    }

    async fn run(self, mut changes: tokio::sync::watch::Receiver<u64>) {
        let mut retained: Option<String> = None;
        let mut failures: usize = 0;
        // Catalog signal version consumed by the last install attempt. It starts at the version
        // this installer was subscribed with: `HostMcp::launch` already built the initial catalog
        // from the lease, while anything announced afterwards stays unobserved here and still
        // wakes the first `wait`.
        let mut last_observed = *changes.borrow();
        loop {
            let Some(wake) = self.wait(&mut changes, failures).await else {
                break;
            };
            // One atomic read decides whether a new target arrived. `changes()` can be polled as
            // Pending immediately before a concurrent publish, and the already running backoff
            // timer can then win that race; the observed version closes the window that the wake
            // reason alone leaves open, so a coalesced target is never marked as seen while still
            // being treated as a retry of the failed one.
            let observed = *changes.borrow_and_update();
            // A new target owns a full retry budget: what a previous target spent says nothing
            // about it. The lease read below still resolves the latest desired state, so coalesced
            // wakes cannot lose the final target.
            (last_observed, failures) = adopt_wake(&wake, observed, last_observed, failures);
            if !self.admits() {
                break;
            }
            let lease = match self.owner.catalog_lease().await {
                Ok(lease) => lease,
                Err(_) => {
                    // A worker still settling is not a lost update: the next published frame
                    // wakes this same installer again.
                    if !self.admits() {
                        break;
                    }
                    continue;
                }
            };
            if !self.workspace.install_mcp_lease(&self.owner, lease) || !self.admits() {
                break;
            }
            // Building the catalog awaits without holding any resource or publication lock.
            let catalog = crate::studio::runtime::acp_host_mcp::program_catalog(
                self.host.clone(),
                self.has_children,
                Some(&self.workspace),
            )
            .await;
            let catalog = match catalog {
                Ok(catalog) => catalog,
                Err(error) => {
                    // The target stays pending: the bounded retry below reinstalls it without
                    // requiring another MCP or configuration change.
                    retained = Some(error.to_string());
                    failures = failures.saturating_add(1);
                    tracing::warn!(
                        thread_id = %self.owner.thread_id,
                        %error,
                        failures,
                        "failed to build the ACP Program catalog"
                    );
                    continue;
                }
            };
            // The atomic replacement describes the member that still owns this catalog only.
            if !self.admits() {
                break;
            }
            match self.program_owner.register_tools(catalog).await {
                Ok(()) => {
                    retained = None;
                    failures = 0;
                }
                Err(error) => {
                    // The previous generation stays installed and dispatchable; the bounded retry
                    // installs the retained target with this failure still observable.
                    retained = Some(error.to_string());
                    failures = failures.saturating_add(1);
                    tracing::warn!(
                        thread_id = %self.owner.thread_id,
                        %error,
                        failures,
                        "failed to install the ACP Program catalog"
                    );
                }
            }
        }
        if let Some(error) = retained {
            // Never reset to success: the close path keeps the real install failure visible.
            tracing::warn!(
                thread_id = %self.owner.thread_id,
                %error,
                "ACP catalog installer stopped with a retained failure"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{CATALOG_RETRY_BACKOFF, Wake, adopt_wake, retry_backoff};

    /// A failed target is retried on this exact bounded sequence and then stops on its own.
    #[test]
    fn a_failed_target_is_retried_on_a_bounded_backoff_sequence() {
        assert_eq!(
            retry_backoff(0),
            None,
            "a target that never failed waits for a new target instead of retrying"
        );
        let expected = [
            Duration::from_millis(200),
            Duration::from_millis(500),
            Duration::from_secs(1),
            Duration::from_secs(2),
            Duration::from_secs(4),
        ];
        for (index, delay) in expected.into_iter().enumerate() {
            assert_eq!(
                retry_backoff(index + 1),
                Some(delay),
                "failure {} must wait {delay:?}",
                index + 1
            );
        }
        for spent in CATALOG_RETRY_BACKOFF.len() + 1..=CATALOG_RETRY_BACKOFF.len() + 3 {
            assert_eq!(
                retry_backoff(spent),
                None,
                "the budget is bounded: failure {spent} must not schedule another attempt"
            );
        }
        assert_eq!(retry_backoff(usize::MAX), None);
    }

    /// The retry timer and a new target can land together; the advanced version, not the wake
    /// reason, decides whether the current target still spends its budget.
    #[test]
    fn a_coalesced_new_target_restores_the_retry_budget_after_a_timer_wake() {
        assert_eq!(
            adopt_wake(&Wake::Retry, 7, 7, 4),
            (7, 4),
            "a timer that fired with no new announce continues the same target's budget"
        );
        assert_eq!(
            adopt_wake(&Wake::Retry, 8, 7, 4),
            (8, 0),
            "a publish that lands while the timer wins must reset the budget for the new target"
        );
        assert_eq!(
            adopt_wake(&Wake::Target, 9, 9, 3),
            (9, 0),
            "an explicit target wake always installs with a full budget"
        );
    }

    /// An exhausted budget stays exhausted until a new target arrives, and that target then gets
    /// the whole sequence rather than the leftover of its predecessor.
    #[test]
    fn an_exhausted_budget_is_restored_only_by_a_new_target() {
        let exhausted = CATALOG_RETRY_BACKOFF.len() + 1;
        assert_eq!(retry_backoff(exhausted), None);
        assert_eq!(
            adopt_wake(&Wake::Retry, 11, 11, exhausted),
            (11, exhausted),
            "a retry wake without a new target keeps the spent budget"
        );
        assert_eq!(
            adopt_wake(&Wake::Target, 12, 11, exhausted),
            (12, 0),
            "a new target owns a full retry budget"
        );
        assert_eq!(
            retry_backoff(1),
            Some(Duration::from_millis(200)),
            "the restored budget starts over at the first delay"
        );
    }
}
