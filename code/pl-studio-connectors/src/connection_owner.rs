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
