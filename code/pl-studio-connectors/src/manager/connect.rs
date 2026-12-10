use super::config::BotConfigFile;
use super::owner::{ConnectorManager, ManagedBot, RuntimeInboundHost};
use crate::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use crate::port::InboundHost;
use std::sync::Arc;
use std::sync::atomic::Ordering;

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
        crate::connection_owner::start_bot_connection(
            &managed.connection,
            config,
            secret,
            self.inner.http.clone(),
            managed.token.clone(),
            host,
        )
        .await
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
        let runtime = self.clone();
        guard
            .start(
                &bot_id,
                managed.connection.subscribe(),
                || self.management_sealed(),
                move || runtime.request_publish(),
            )
            .await;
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
    use crate::connection_owner::join_owned_task;

    #[tokio::test]
    async fn cancelled_join_waiter_keeps_the_task_handle_owned() {
        let (started, has_started) = tokio::sync::oneshot::channel();
        let mut slot = Some(tokio::spawn(async move {
            started.send(()).unwrap();
            std::future::pending::<()>().await;
        }));
        has_started.await.unwrap();

        {
            let join = join_owned_task(&mut slot);
            tokio::pin!(join);
            tokio::select! {
                result = &mut join => panic!("join completed unexpectedly: {result:?}"),
                () = tokio::task::yield_now() => {}
            }
        }

        assert!(
            slot.is_some(),
            "dropping the waiter must not drop the owned task"
        );
        slot.take().unwrap().abort();
    }
}
