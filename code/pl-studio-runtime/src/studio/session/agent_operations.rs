//! Runtime membership reacts to the Session's existing collaboration job owner.
use super::SessionRuntime;
use anyhow::Result;
pub use pl_studio_session::collaboration::ReviewDispatcher;

impl SessionRuntime {
    /// One dispatcher per session generation, independent of shared Studio service leases.
    pub(crate) fn review_dispatcher(&self) -> ReviewDispatcher {
        self.0.state().session.dispatch.clone()
    }

    pub(crate) fn operation_close_purpose(
        &self,
        id: &str,
        requested: super::ClosePurpose,
    ) -> super::ClosePurpose {
        if requested == super::ClosePurpose::Delete || self.review_dispatcher().is_deleting(id) {
            super::ClosePurpose::Delete
        } else {
            super::ClosePurpose::Preserve
        }
    }
    pub(crate) fn begin_operation_close(&self, id: &str, purpose: super::ClosePurpose) {
        if purpose == super::ClosePurpose::Delete {
            self.review_dispatcher().begin_deletion(id);
            if let Ok(Some(acp)) = self.resident_acp(id) {
                acp.request_delete();
            }
            self.0.changed.notify_waiters();
        }
    }
    pub(crate) async fn join_root_operations(&self, root: &str) -> Result<()> {
        self.review_dispatcher().join_root(root).await
    }
    pub(crate) async fn close_agent_operations(&self) -> Result<()> {
        self.review_dispatcher().close().await
    }
}

#[cfg(test)]
mod session_scope_tests {
    use anyhow::Context;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn closing_session_keeps_another_sessions_dispatcher_and_admitted_job_alive() {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let sessions = crate::session::SessionTable::new();
            let left = sessions
                .materialize(&crate::SessionId::new("left").unwrap())
                .unwrap();
            let right = sessions
                .materialize(&crate::SessionId::new("right").unwrap())
                .unwrap();
            let (entered, started) = oneshot::channel();
            let (release, resume) = oneshot::channel();
            let running = {
                let dispatcher = right.review_dispatcher();
                tokio::spawn(async move {
                    dispatcher
                        .run("right-root".into(), "held".into(), || Ok(()), async move {
                            entered.send(()).unwrap();
                            resume.await.context("held operation release")?;
                            Ok(())
                        })
                        .await
                })
            };
            started.await.unwrap();
            assert!(left.close_session().await.is_empty());
            assert_eq!(left.phase(), crate::session::SessionPhase::Closed);
            assert_eq!(right.phase(), crate::session::SessionPhase::Open);
            assert!(!running.is_finished());
            let value = right
                .review_dispatcher()
                .run("right-root".into(), "next".into(), || Ok(()), async {
                    Ok(7u8)
                })
                .await
                .unwrap();
            assert_eq!(value, 7);
            release.send(()).unwrap();
            running.await.unwrap().unwrap();
            assert!(right.close_session().await.is_empty());
            assert_eq!(right.phase(), crate::session::SessionPhase::Closed);
        })
        .await
        .unwrap();
    }
}
