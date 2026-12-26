//! One catalog installer per physical ACP member.

use std::sync::Arc;

use any_agent::thread::AgentHost;
use tokio_util::sync::CancellationToken;

use super::{acp_workspace_tools::WorkspaceTools, catalog_sources::CatalogSources};
use crate::session::StudioAgentHost;
use crate::studio::thread_factory::mcp::ThreadMcpOwner;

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
    /// An MCP generation or LSP readiness change published a new target.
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
fn adopt_wake<T: Eq>(wake: &Wake, observed: T, last_observed: T, failures: usize) -> (T, usize) {
    if matches!(wake, Wake::Target) || observed != last_observed {
        (observed, 0)
    } else {
        (last_observed, failures)
    }
}

/// Reinstalls a member's whole Program catalog on service changes and refreshes
/// derived automatic ACP entries when account definitions change.
///
/// Exactly one of these runs per physical instance. It holds no resources, publication or
/// Program lock while it builds a catalog, and it rechecks the physical incarnation and the
/// close state immediately before the atomic replacement.
pub(super) struct AcpCatalogInstaller {
    workspace: Arc<WorkspaceTools>,
    host: Arc<StudioAgentHost>,
    program_owner: AgentHost,
    owner: Option<Arc<ThreadMcpOwner>>,
    dispatch_config: Option<crate::config::ConfigRuntime>,
    cancellation: CancellationToken,
}

impl AcpCatalogInstaller {
    /// Subscribe before assembly so transitions racing the initial lease read are observed.
    pub(super) fn subscribe(
        workspace: &Arc<WorkspaceTools>,
        host: &Arc<StudioAgentHost>,
        program_owner: &AgentHost,
        cancellation: &CancellationToken,
        dispatch_config: Option<&crate::config::ConfigRuntime>,
    ) -> Option<(Self, CatalogSources)> {
        let mcp = workspace.mcp_catalog().map(|(catalog, _)| catalog);
        let lsp = workspace
            .binding
            .lsp
            .as_ref()
            .map(|lsp| lsp.lease.subscribe_tool_readiness());
        let acp_definitions =
            dispatch_config.map(crate::config::ConfigRuntime::subscribe_acp_definitions);
        if mcp.is_none() && lsp.is_none() && acp_definitions.is_none() {
            return None;
        }
        let changes = CatalogSources {
            mcp: mcp.as_ref().map(|c| c.changes.clone()),
            lsp,
            acp_definitions,
        };
        Some((
            Self {
                workspace: workspace.clone(),
                host: host.clone(),
                program_owner: program_owner.clone(),
                owner: mcp.map(|c| c.owner),
                dispatch_config: dispatch_config.cloned(),
                cancellation: cancellation.clone(),
            },
            changes,
        ))
    }

    /// Whether this installer may still install for the same physical instance.
    fn admits(&self) -> bool {
        !self.cancellation.is_cancelled()
            && !self.workspace.closed.is_cancelled()
            && self.owner.as_ref().is_none_or(|owner| {
                !owner.cancellation().is_cancelled() && owner.is_current_incarnation()
            })
    }

    /// Waits until this installer may (re)install something.
    ///
    /// `None` stops the installer: the member is closing, or the catalog signal is gone. A new
    /// target always wins over a pending retry wait and starts a fresh retry budget.
    ///
    /// The reason reported here is not proof by itself: `run` confirms it against the watch
    /// version it consumes, because a publish that lands while this select is polling Pending is
    /// still a coalesced new target even when the timer branch wins.
    async fn wait(&self, changes: &mut CatalogSources, failures: usize) -> Option<Wake> {
        let Some(backoff) = retry_backoff(failures) else {
            // No failure yet, or the bounded retries are exhausted: the retained error and the
            // last successfully installed catalog stay until a new target arrives.
            return tokio::select! {
                biased;
                () = self.cancellation.cancelled() => None,
                changed = changes.changed() => changed.then_some(Wake::Target),
            };
        };
        let wait = tokio::time::sleep(backoff);
        tokio::pin!(wait);
        tokio::select! {
            biased;
            () = self.cancellation.cancelled() => None,
            // A newer target supersedes the pending retry and installs without waiting it out.
            changed = changes.changed() => changed.then_some(Wake::Target),
            () = &mut wait => self.admits().then_some(Wake::Retry),
        }
    }

    pub(super) async fn run(self, mut changes: CatalogSources) {
        let mut retained: Option<String> = None;
        let mut failures: usize = 0;
        // Catalog signal version consumed by the last install attempt. It starts at the version
        // this installer was subscribed with: `HostMcp::launch` already built the initial catalog
        // from the lease, while anything announced afterwards stays unobserved here and still
        // wakes the first `wait`.
        let mut last_observed = changes.current();
        loop {
            let Some(wake) = self.wait(&mut changes, failures).await else {
                break;
            };
            // One atomic read decides whether a new target arrived. `changes()` can be polled as
            // Pending immediately before a concurrent publish, and the already running backoff
            // timer can then win that race; the observed version closes the window that the wake
            // reason alone leaves open, so a coalesced target is never marked as seen while still
            // being treated as a retry of the failed one.
            let observed = changes.read_and_mark();
            // A new target owns a full retry budget: what a previous target spent says nothing
            // about it. The lease read below still resolves the latest desired state, so coalesced
            // wakes cannot lose the final target.
            (last_observed, failures) = adopt_wake(&wake, observed, last_observed, failures);
            if !self.admits() {
                break;
            }
            if let Some(owner) = &self.owner {
                // A settling MCP worker can publish a fresh lease later. Its last frozen
                // generation must not block a change to unrelated LSP operations.
                if let Ok(lease) = owner.catalog_lease().await
                    && !self.workspace.install_mcp_lease(owner, lease)
                {
                    break;
                }
            }
            // Building the catalog awaits without holding any resource or publication lock.
            let catalog = async {
                let host = match &self.dispatch_config {
                    Some(config) => Arc::new(
                        self.host
                            .as_ref()
                            .clone()
                            .with_latest_automatic_acp(config)?,
                    ),
                    None => self.host.clone(),
                };
                crate::studio::runtime::acp_host_mcp::program_catalog(host, Some(&self.workspace))
                    .await
            }
            .await;
            if changes.current() != observed {
                continue;
            }
            let catalog = match catalog {
                Ok(catalog) => catalog,
                Err(error) => {
                    // The target stays pending: the bounded retry below reinstalls it without
                    // requiring another MCP or configuration change.
                    retained = Some(error.to_string());
                    failures = failures.saturating_add(1);
                    tracing::warn!(
                        thread_id = %self.host.identity.thread_id.as_str(),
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
                        thread_id = %self.host.identity.thread_id.as_str(),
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
                thread_id = %self.host.identity.thread_id.as_str(),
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
