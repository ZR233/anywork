//! Runtime assembly of the connector occupancy task owner.
use super::owner::ConnectorManager;
use crate::connectors::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
pub(crate) use pl_studio_connectors::occupancy::{
    OCCUPANCY_TEXT_BYTES, OccupancyBudget, OccupancyTasks, counted_text_bytes, freeze_budget_error,
};
use std::future::Future;
use std::sync::atomic::Ordering;

impl ConnectorManager {
    /// 提交一个占用任务并等待其业务结果。调用方被取消只是不再等待回执，
    /// 已受理的事务与其本地接续仍由本 owner 完成。
    pub(crate) async fn submit_occupancy<T, F, Fut>(
        &self,
        text_bytes: usize,
        work: F,
    ) -> Result<T, FeishuError>
    where
        T: Send + 'static,
        F: FnOnce(OccupancyBudget) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, FeishuError>> + Send + 'static,
    {
        if text_bytes > OCCUPANCY_TEXT_BYTES {
            return Err(freeze_budget_error());
        }
        let Ok(text_bytes) = u32::try_from(text_bytes) else {
            return Err(freeze_budget_error());
        };
        let result = self
            .inner
            .occupancy
            .register(
                || self.inner.sealed.load(Ordering::SeqCst) != 0,
                {
                    let owner = self.clone();
                    move || owner.request_publish()
                },
                text_bytes,
                work,
            )
            .await?;
        result.await.unwrap_or_else(|_| {
            Err(FeishuError::new(
                FeishuErrorKind::Unavailable,
                "bot occupancy task ended without a result",
                true,
                None,
            ))
        })
    }

    /// 关闭时先收束占用任务，再经既有 `publish_gate` 做一次真实重建发布，
    /// 最后无额外等待地消费异常事实。不依赖关闭末尾的发布：
    /// 中间关闭步骤失败会提前返回。
    pub(crate) async fn drain_occupancy(&self) -> Result<(), FeishuError> {
        self.inner.occupancy.drain().await;
        self.publish().await;
        self.inner.occupancy.take_abnormal()
    }
}
