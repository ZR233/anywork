//! The live Program catalog inputs shared by Native and ACP. Only the service
//! owners decide what constitutes a generation or a change in readiness.
use tokio::sync::watch;

#[derive(Clone, Default)]
pub(super) struct CatalogSources {
    pub mcp: Option<watch::Receiver<u64>>,
    pub lsp: Option<watch::Receiver<(u64, bool)>>,
    pub acp_definitions: Option<watch::Receiver<u64>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ServiceRevision {
    mcp: Option<u64>,
    lsp: Option<(u64, bool)>,
    acp_definitions: Option<u64>,
}

pub(super) async fn changed_if_subscribed<T>(receiver: &mut Option<watch::Receiver<T>>) -> bool {
    match receiver {
        Some(updates) => updates.changed().await.is_ok(),
        None => std::future::pending().await,
    }
}

impl CatalogSources {
    pub fn current(&self) -> ServiceRevision {
        ServiceRevision {
            mcp: self.mcp.as_ref().map(|rx| *rx.borrow()),
            lsp: self.lsp.as_ref().map(|rx| *rx.borrow()),
            acp_definitions: self.acp_definitions.as_ref().map(|rx| *rx.borrow()),
        }
    }

    pub fn read_and_mark(&mut self) -> ServiceRevision {
        ServiceRevision {
            mcp: self.mcp.as_mut().map(|rx| *rx.borrow_and_update()),
            lsp: self.lsp.as_mut().map(|rx| *rx.borrow_and_update()),
            acp_definitions: self
                .acp_definitions
                .as_mut()
                .map(|rx| *rx.borrow_and_update()),
        }
    }

    pub async fn changed(&mut self) -> bool {
        tokio::select! {
            active = changed_if_subscribed(&mut self.mcp) => active,
            active = changed_if_subscribed(&mut self.acp_definitions) => active,
            active = changed_if_subscribed(&mut self.lsp) => {
                // A released directory must not terminate other subscriptions or spin.
                if !active {
                    self.lsp = None;
                }
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn lsp_without_mcp_and_changes_during_assembly_are_observable() {
        let (lsp, rx) = watch::channel((0, false));
        let mut sources = CatalogSources {
            lsp: Some(rx),
            ..Default::default()
        };
        let initial = sources.current();
        lsp.send_replace((1, true));
        assert!(sources.changed().await);
        let ready = sources.read_and_mark();
        assert!(ready != initial);
        let (mcp, rx) = watch::channel(5);
        sources.mcp = Some(rx);
        let building = sources.read_and_mark();
        lsp.send_replace((2, false));
        mcp.send_replace(6);
        assert!(building != sources.current());
        assert!(sources.changed().await);
        let latest = sources.read_and_mark();
        assert_eq!(latest.lsp, Some((2, false)));
        assert_eq!(latest.mcp, Some(6));
        drop(lsp);
        assert!(sources.changed().await);
        assert!(sources.lsp.is_none());
        mcp.send_replace(7);
        assert!(sources.changed().await);
        assert_eq!(sources.read_and_mark().mcp, Some(7));
    }
}
