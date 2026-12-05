//! Private ACP admission and supervisor slot state.

use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use pl_lifecycle::TaskCompletion;
use tokio::task::JoinHandle;

use crate::{AcpAuthMethod, AcpAuthMethodKind, StudioError, StudioErrorCode};

/// Canonical snapshot plus whether this command changed domain facts.
pub(super) struct TopicAcceptance<S> {
    pub snapshot: S,
    pub changed: bool,
}

/// Retained command identities. Full ledgers reject new ids; they never evict.
pub(super) const COMMAND_LEDGER_MAX: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LedgerError {
    Conflict,
    Overloaded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LedgerCheck<I> {
    Fresh,
    Replay(I),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CommandLedger<I> {
    entries: BTreeMap<String, I>,
}

impl<I> Default for CommandLedger<I> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }
}

impl<I: Clone + PartialEq> CommandLedger<I> {
    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(super) fn get(&self, id: &str) -> Option<&I> {
        self.entries.get(id)
    }

    /// Identity only. Capacity stays at [`Self::ensure_capacity`] so earlier
    /// domain errors keep their existing priority.
    pub(super) fn check_or_replay(
        &self,
        id: &str,
        intent: &I,
    ) -> Result<LedgerCheck<I>, LedgerError> {
        match self.entries.get(id) {
            Some(recorded) if recorded == intent => Ok(LedgerCheck::Replay(recorded.clone())),
            Some(_) => Err(LedgerError::Conflict),
            None => Ok(LedgerCheck::Fresh),
        }
    }

    pub(super) fn ensure_capacity(&self) -> Result<(), LedgerError> {
        if self.entries.len() >= COMMAND_LEDGER_MAX {
            Err(LedgerError::Overloaded)
        } else {
            Ok(())
        }
    }

    /// Insert a fresh identity. A same-intent replay is a no-op and does not evict.
    pub(super) fn record(&mut self, id: String, intent: I) -> Result<(), LedgerError> {
        match self.check_or_replay(&id, &intent)? {
            LedgerCheck::Replay(_) => Ok(()),
            LedgerCheck::Fresh => {
                self.ensure_capacity()?;
                self.entries.insert(id, intent);
                Ok(())
            }
        }
    }
}

pub(super) fn studio_error(
    code: StudioErrorCode,
    message: impl Into<String>,
    retryable: bool,
) -> anyhow::Error {
    StudioError::new(code, message, retryable).into()
}

pub(super) fn ledger_error(error: LedgerError, conflict: &str, overloaded: &str) -> anyhow::Error {
    match error {
        LedgerError::Conflict => studio_error(StudioErrorCode::Conflict, conflict, false),
        LedgerError::Overloaded => studio_error(StudioErrorCode::Overloaded, overloaded, true),
    }
}

pub(super) fn map_auth_methods(methods: Vec<pl_acp::auth::AuthMethod>) -> Vec<AcpAuthMethod> {
    methods
        .into_iter()
        .map(|method| AcpAuthMethod {
            id: method.id,
            name: method.name,
            description: method.description,
            kind: match method.kind {
                pl_acp::auth::AuthMethodKind::Agent => AcpAuthMethodKind::Agent,
                pl_acp::auth::AuthMethodKind::Terminal => AcpAuthMethodKind::Terminal,
                pl_acp::auth::AuthMethodKind::Unsupported => AcpAuthMethodKind::Unsupported,
            },
        })
        .collect()
}

impl From<crate::config::AcpProvider> for crate::AcpProvider {
    fn from(provider: crate::config::AcpProvider) -> Self {
        match provider {
            crate::config::AcpProvider::Antigravity => Self::Antigravity,
        }
    }
}

impl From<crate::AcpProvider> for crate::config::AcpProvider {
    fn from(provider: crate::AcpProvider) -> Self {
        match provider {
            crate::AcpProvider::Antigravity => Self::Antigravity,
        }
    }
}

/// An ACP owner is created before its supervisor can be spawned.
#[derive(Default)]
pub(super) struct AcpTaskSlot {
    completion: OnceLock<TaskCompletion<()>>,
    observed: AtomicBool,
}

impl AcpTaskSlot {
    /// Install once under the admitting owner's gate.
    pub(super) fn install(&self, handle: JoinHandle<()>) {
        assert!(
            self.completion
                .set(TaskCompletion::from_join_handle(handle))
                .is_ok(),
            "ACP supervisor is installed only once"
        );
    }

    pub(super) fn completion(&self) -> Option<&TaskCompletion<()>> {
        self.completion.get()
    }

    /// Call only after seeing a terminal join, to claim a one-time domain action.
    /// Every waiter can still read the original result from `completion`.
    pub(super) fn claim_observation(&self) -> bool {
        !self.observed.swap(true, Ordering::SeqCst)
    }

    /// Whether the owner has already observed the terminal join.
    pub(super) fn was_observed(&self) -> bool {
        self.observed.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_replays_same_intent_and_rejects_conflict_without_eviction() {
        let mut ledger = CommandLedger::default();
        assert_eq!(
            ledger.check_or_replay("op", &"start").unwrap(),
            LedgerCheck::Fresh
        );
        ledger.record("op".into(), "start").unwrap();
        assert_eq!(
            ledger.check_or_replay("op", &"start").unwrap(),
            LedgerCheck::Replay("start")
        );
        assert_eq!(
            ledger.check_or_replay("op", &"cancel"),
            Err(LedgerError::Conflict)
        );
        assert_eq!(ledger.get("op"), Some(&"start"));
        assert_eq!(ledger.len(), 1);
    }

    #[test]
    fn full_ledger_rejects_a_new_identity_and_keeps_existing_ones() {
        let mut ledger = CommandLedger::default();
        for index in 0..COMMAND_LEDGER_MAX {
            ledger.record(index.to_string(), index).unwrap();
        }
        assert_eq!(ledger.ensure_capacity(), Err(LedgerError::Overloaded));
        assert_eq!(
            ledger.record(COMMAND_LEDGER_MAX.to_string(), 0),
            Err(LedgerError::Overloaded)
        );
        assert_eq!(ledger.len(), COMMAND_LEDGER_MAX);
        assert_eq!(
            ledger.check_or_replay("0", &0).unwrap(),
            LedgerCheck::Replay(0)
        );
        ledger.record("0".into(), 0).unwrap();
        assert_eq!(ledger.len(), COMMAND_LEDGER_MAX);
    }
}
