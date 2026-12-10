use super::*;

impl BotStateStore {
    /// 只读发送记录：首次认领的权威判定在准入内用它区分“首次”与“已持久同操作”。当前
    /// 库没有该操作时回看旧版账本保留的原结果。
    pub(crate) async fn load_send(
        &self,
        operation_id: &str,
    ) -> Result<Option<SendRecord>, FeishuError> {
        if let Some(record) = self.ledger().await?.load_send(operation_id).await? {
            return Ok(Some(record));
        }
        let Some(legacy) = self.legacy().await?.filter(|state| state.sends) else {
            return Ok(None);
        };
        legacy.send_receipts().load_send(operation_id).await
    }

    /// 该操作是否已有持久记录：只读存在性，不解码整条事实、不跨后续等待保留材料。
    pub(crate) async fn send_exists(&self, operation_id: &str) -> Result<bool, FeishuError> {
        self.ledger().await?.send_exists(operation_id).await
    }

    /// 首次认领由账本 owner 在单事务内判定“首次”还是“已持久同操作”。
    pub async fn claim_send(&self, record: &SendRecord) -> Result<Option<SendRecord>, FeishuError> {
        self.ledger().await?.claim_send(record).await
    }

    /// 身份核对与 upsert 由账本 owner 放在同一事务快照内完成。
    pub async fn save_send(&self, record: &SendRecord) -> Result<(), FeishuError> {
        self.ledger().await?.save_send(record).await
    }
}

#[cfg(test)]
mod tests;
