use std::collections::VecDeque;
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use pl_acp::session::PermissionId;
use tokio_util::sync::CancellationToken;

use crate::InteractionStatus;

const MAX_TERMINAL_PERMISSIONS: usize = 256;

#[derive(Clone, PartialEq, Eq)]
pub(in crate::studio::runtime) struct PermissionDecision {
    pub approved: bool,
    pub reason: Option<String>,
}

pub(super) enum TerminalPermission {
    Resolved(PermissionDecision),
    Cancelled,
}

pub(super) struct PermissionDecisions {
    closed: CancellationToken,
    entries: Mutex<VecDeque<(PermissionId, TerminalPermission)>>,
}

impl PermissionDecisions {
    pub(super) fn new(closed: CancellationToken) -> Self {
        Self {
            closed,
            entries: Mutex::default(),
        }
    }

    // Called at the SDK's retirement boundary. Never call back into the SDK
    // while holding this lock.
    pub(super) fn record(&self, id: PermissionId, terminal: TerminalPermission) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.closed.is_cancelled() {
            return;
        }
        if entries.len() == MAX_TERMINAL_PERMISSIONS {
            entries.pop_front();
        }
        entries.push_back((id, terminal));
    }

    pub(super) fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    pub(super) fn replay(
        &self,
        id: PermissionId,
        decision: Option<&PermissionDecision>,
    ) -> Result<InteractionStatus> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_, terminal) = entries
            .iter()
            .find(|(key, _)| *key == id)
            .context("interaction is not pending")?;
        match terminal {
            TerminalPermission::Resolved(original) if Some(original) == decision => {
                Ok(InteractionStatus::Resolved)
            }
            TerminalPermission::Resolved(_) => {
                bail!("interaction conflict: already resolved with a different decision")
            }
            TerminalPermission::Cancelled => bail!("interaction conflict: already cancelled"),
        }
    }
}
