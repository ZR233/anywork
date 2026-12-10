//! The connector lane the manager owns; the host installs its resident state once.
use super::backend::ConnectorLaneHost;
use crate::conversation_lanes::ConversationState;
use anyhow::Result;
use std::future::Future;

/// One lane's resident-state slot. The host installs its state on the lane's first turn.
#[derive(Default)]
pub(crate) struct ConnectorLane {
    host: Option<Box<dyn ConnectorLaneHost>>,
}

impl ConnectorLane {
    pub(crate) fn is_installed(&self) -> bool {
        self.host.is_some()
    }

    /// Install the host state. The first installer owns the lane for its lifetime.
    pub(crate) fn install(&mut self, host: Box<dyn ConnectorLaneHost>) {
        if self.host.is_none() {
            self.host = Some(host);
        }
    }

    pub(crate) fn host_mut(&mut self) -> Option<&mut (dyn ConnectorLaneHost + 'static)> {
        self.host.as_deref_mut()
    }
}

impl ConversationState for ConnectorLane {
    fn retire(&mut self) -> impl Future<Output = Result<()>> + Send {
        async move {
            match self.host.as_mut() {
                Some(host) => host.retire().await,
                None => Ok(()),
            }
        }
    }
}
