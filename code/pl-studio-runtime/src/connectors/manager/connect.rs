use super::config::{BotConfigFile, BotPlatformConfig};
use super::owner::{ConnectorManager, ManagedBot, RuntimeInboundHost};
use crate::BotConnectionState;
use crate::connectors::platforms::feishu::connection::FeishuConnector;
use crate::connectors::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use crate::connectors::port::{InboundHost, PlatformConnector, publish_connection_state};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub struct BotConnectionOwner {
    operations: Mutex<()>,
    cancel: Mutex<CancellationToken>,
    task: Mutex<Option<JoinHandle<()>>>,
    state: watch::Sender<BotConnectionState>,
    sealed: AtomicBool,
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
        let joined = super::join_owned_task(&mut slot).await;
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

impl ConnectorManager {
    pub(crate) async fn start_connection(
        &self,
        managed: &Arc<ManagedBot>,
        config: BotConfigFile,
        secret: String,
    ) -> Result<(), FeishuError> {
        let expected = {
            let _admission = managed.admission.lock().await;
            self.reject_closed_admission(managed)?;
            let current = managed.config.lock().await.clone();
            if current != config {
                return Err(FeishuError::new(
                    FeishuErrorKind::Conflict,
                    "connection start was superseded by a newer bot config",
                    true,
                    None,
                ));
            }
            if !current.enabled {
                return Err(FeishuError::new(
                    FeishuErrorKind::Unavailable,
                    "bot is disabled",
                    true,
                    None,
                ));
            }
            managed.generation.fetch_add(1, Ordering::AcqRel) + 1
        };
        let host = RuntimeInboundHost {
            runtime: self.clone(),
            current: managed.generation.clone(),
            expected,
        };
        if !host.is_current() {
            return Err(FeishuError::new(
                FeishuErrorKind::Conflict,
                "connection start was superseded before launch",
                true,
                None,
            ));
        }
        let bot_id = config.id;
        match config.platform {
            BotPlatformConfig::FeishuChina(config) => {
                managed
                    .connection
                    .start(
                        FeishuConnector {
                            bot_id,
                            http: self.inner.http.clone(),
                            config,
                            secret,
                            token: managed.token.clone(),
                        },
                        host,
                    )
                    .await
            }
        }
    }

    pub(crate) async fn token(
        &self,
        managed: &ManagedBot,
        config: &BotConfigFile,
    ) -> Result<String, FeishuError> {
        managed.reject_if_deleting()?;
        self.inner
            .http
            .policy()
            .require_synthetic_app(&config.feishu().app_id)?;
        if managed
            .token
            .identity_matches(&config.feishu().app_id)
            .await
        {
            return managed.token.access_token().await;
        }
        let owner = self.ensure_record(&config.id).await?;
        owner.read_selected_secret(config).await?;
        managed.token.access_token().await
    }
}

pub(crate) struct WatchSlot {
    cancel: CancellationToken,
    handle: Option<JoinHandle<()>>,
}

impl WatchSlot {
    pub(super) fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
            handle: None,
        }
    }

    pub(super) async fn join(&mut self) -> Result<(), FeishuError> {
        self.cancel.cancel();
        super::join_owned_task(&mut self.handle).await.map_err(|_| {
            FeishuError::new(
                FeishuErrorKind::Unavailable,
                "bot connection watch join failed",
                true,
                None,
            )
        })
    }
}

impl ConnectorManager {
    pub(crate) async fn spawn_connection_watch(&self, managed: &Arc<ManagedBot>) {
        if self.management_sealed() {
            return;
        }
        let bot_id = managed.config.lock().await.id.clone();
        let slot = {
            let records = self.inner.bots.lock().await;
            let Some(record) = records.get(&bot_id) else {
                return;
            };
            record.watch.clone()
        };
        let mut guard = slot.lock().await;
        if self.management_sealed() {
            return;
        }
        if let Err(error) = guard.join().await {
            tracing::warn!(bot_id, %error, "previous bot connection watch join failed");
        }
        if self.management_sealed() {
            return;
        }
        guard.cancel = CancellationToken::new();
        let cancel = guard.cancel.clone();
        let mut rx = managed.connection.subscribe();
        let runtime = self.clone();
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    changed = rx.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        runtime.request_publish();
                    }
                }
            }
        });
        if self.management_sealed() {
            guard.cancel.cancel();
            guard.handle = Some(handle);
            let _ = guard.join().await;
            return;
        }
        guard.handle = Some(handle);
    }

    pub(crate) async fn close_connection_watches(&self) -> Result<(), FeishuError> {
        let records = self.inner.bots.lock().await;
        let slots = records
            .values()
            .map(|record| record.watch.clone())
            .collect::<Vec<_>>();
        drop(records);
        for slot in slots {
            let mut guard = slot.lock().await;
            if let Err(error) = guard.join().await {
                // 及时上报已观察错误：不再 await 其他 slot，剩余句柄保持登记可重试。
                return Err(FeishuError::new(
                    FeishuErrorKind::Unavailable,
                    format!("bot connection watch join failed: {error}"),
                    true,
                    None,
                ));
            }
        }
        Ok(())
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
