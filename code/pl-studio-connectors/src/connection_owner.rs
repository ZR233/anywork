//! Physical connection task lifetime, independent of the product registry and credentials.

use crate::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use crate::port::{InboundHost, PlatformConnector, publish_connection_state};
use pl_studio_protocol::BotConnectionState;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// The only owner of one bot connection task and its published connection facts.
pub struct BotConnectionOwner {
    operations: Mutex<()>,
    cancel: Mutex<CancellationToken>,
    task: Mutex<Option<JoinHandle<()>>>,
    state: watch::Sender<BotConnectionState>,
    sealed: AtomicBool,
}

impl Default for BotConnectionOwner {
    fn default() -> Self {
        Self::new()
    }
}

impl BotConnectionOwner {
    pub fn new() -> Self {
        Self {
            operations: Mutex::new(()),
            cancel: Mutex::new(CancellationToken::new()),
            task: Mutex::new(None),
            state: watch::channel(BotConnectionState::Disabled).0,
            sealed: AtomicBool::new(false),
        }
    }

    pub fn snapshot(&self) -> BotConnectionState {
        self.state.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<BotConnectionState> {
        self.state.subscribe()
    }

    pub async fn close(&self) -> Result<(), FeishuError> {
        let _operation = self.operations.lock().await;
        self.sealed.store(true, Ordering::SeqCst);
        self.join_inner().await?;
        publish_connection_state(&self.state, BotConnectionState::Disabled);
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), FeishuError> {
        let _operation = self.operations.lock().await;
        self.join_inner().await?;
        publish_connection_state(&self.state, BotConnectionState::Disabled);
        Ok(())
    }

    pub async fn start(
        &self,
        connector: impl PlatformConnector,
        host: impl InboundHost,
    ) -> Result<(), FeishuError> {
        let _operation = self.operations.lock().await;
        if self.sealed.load(Ordering::SeqCst) {
            return Err(FeishuError::new(
                FeishuErrorKind::Unavailable,
                "bot connection is sealed",
                false,
                None,
            ));
        }
        self.join_inner().await?;
        if !host.is_current() {
            return Err(FeishuError::new(
                FeishuErrorKind::Conflict,
                "connection start was superseded before launch",
                true,
                None,
            ));
        }
        let cancel = CancellationToken::new();
        *self.cancel.lock().await = cancel.clone();
        publish_connection_state(&self.state, BotConnectionState::Connecting);
        {
            let mut slot = self.task.lock().await;
            let task = tokio::spawn(connector.run_connection(host, self.state.clone(), cancel));
            *slot = Some(task);
        }
        Ok(())
    }

    async fn join_inner(&self) -> Result<(), FeishuError> {
        self.cancel.lock().await.cancel();
        let mut slot = self.task.lock().await;
        if slot.is_none() {
            return Ok(());
        }
        let joined = join_owned_task(&mut slot).await;
        drop(slot);
        *self.cancel.lock().await = CancellationToken::new();
        joined.map_err(|_| {
            FeishuError::new(
                FeishuErrorKind::Unavailable,
                "bot connection join failed",
                true,
                None,
            )
        })
    }
}

/// Start the configured platform on the existing physical connection owner.
/// Admission, generation and credential selection are completed by the manager first.
pub async fn start_bot_connection(
    connection: &BotConnectionOwner,
    config: crate::bot_config::BotConfigFile,
    secret: String,
    http: crate::platforms::feishu::protocol::http::FeishuHttp,
    token: std::sync::Arc<crate::platforms::feishu::protocol::token::TokenLease>,
    host: impl InboundHost,
) -> Result<(), FeishuError> {
    match config.platform {
        crate::bot_config::BotPlatformConfig::FeishuChina(platform) => {
            connection
                .start(
                    crate::platforms::feishu::connection::FeishuConnector {
                        bot_id: config.id,
                        http,
                        config: platform,
                        secret,
                        token,
                    },
                    host,
                )
                .await
        }
    }
}

/// Borrow the handle while waiting so cancellation of the waiter leaves it in the owner's slot.
pub async fn join_owned_task(
    slot: &mut Option<tokio::task::JoinHandle<()>>,
) -> Result<(), tokio::task::JoinError> {
    let Some(handle) = slot.as_mut() else {
        return Ok(());
    };
    let joined = handle.await;
    *slot = None;
    match joined {
        Err(error) if error.is_cancelled() => Ok(()),
        result => result,
    }
}

/// One bot's retained connection-state observation task. The caller serializes
/// access to this slot with the same registry lock used by close and deletion.
pub struct ConnectionWatch {
    cancel: CancellationToken,
    handle: Option<JoinHandle<()>>,
}

impl Default for ConnectionWatch {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectionWatch {
    pub fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
            handle: None,
        }
    }

    pub async fn join(&mut self) -> Result<(), FeishuError> {
        self.cancel.cancel();
        join_owned_task(&mut self.handle).await.map_err(|_| {
            FeishuError::new(
                FeishuErrorKind::Unavailable,
                "bot connection watch join failed",
                true,
                None,
            )
        })
    }

    /// Replaces the original watcher only after its retained task joins; cancellation
    /// of this call never drops the old handle or an installed replacement.
    pub async fn start<S, P>(
        &mut self,
        bot_id: &str,
        mut states: watch::Receiver<BotConnectionState>,
        is_sealed: S,
        publish: P,
    ) where
        S: Fn() -> bool,
        P: Fn() + Send + 'static,
    {
        if is_sealed() {
            return;
        }
        if let Err(error) = self.join().await {
            tracing::warn!(bot_id, %error, "previous bot connection watch join failed");
        }
        if is_sealed() {
            return;
        }
        self.cancel = CancellationToken::new();
        let cancel = self.cancel.clone();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    changed = states.changed() => {
                        if changed.is_err() { return; }
                        publish();
                    }
                }
            }
        });
        if is_sealed() {
            self.cancel.cancel();
            self.handle = Some(handle);
            let _ = self.join().await;
            return;
        }
        self.handle = Some(handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn cancelled_close_waiter_keeps_original_task_and_failed_join_keeps_state()
    -> anyhow::Result<()> {
        let owner = BotConnectionOwner::new();
        let (cancelled, observed_cancel) = oneshot::channel();
        let (fail, fail_now) = oneshot::channel();
        let cancel = owner.cancel.lock().await.clone();
        publish_connection_state(&owner.state, BotConnectionState::Connected);
        *owner.task.lock().await = Some(tokio::spawn(async move {
            cancel.cancelled().await;
            cancelled.send(()).unwrap();
            fail_now.await.unwrap();
            panic!("injected connector failure");
        }));
        {
            let close = owner.close();
            tokio::pin!(close);
            tokio::select! {
                result = &mut close => anyhow::bail!("close returned before join: {result:?}"),
                observed = observed_cancel => observed?,
            }
        }
        assert!(owner.task.lock().await.is_some());
        assert_eq!(owner.snapshot(), BotConnectionState::Connected);
        fail.send(()).unwrap();
        assert!(owner.close().await.is_err());
        assert_eq!(owner.snapshot(), BotConnectionState::Connected);
        owner.close().await?;
        let observer = owner.subscribe();
        assert_eq!(*observer.borrow(), BotConnectionState::Disabled);
        owner.stop().await?;
        owner.close().await?;
        assert!(!observer.has_changed()?);
        Ok(())
    }
}
