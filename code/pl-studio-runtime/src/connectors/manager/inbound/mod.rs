//! Old Studio reply host admission, retained until connector sessions take over.
use crate::connectors::platforms::feishu::protocol::error::FeishuError;
use crate::connectors::types::InboundDecision;

pub trait InboundHost: Send + Sync {
    fn is_current(&self) -> bool;
    fn admit(
        &self,
        bot_id: &str,
        decision: InboundDecision,
    ) -> impl std::future::Future<Output = Result<(), FeishuError>> + Send;
}

#[cfg(test)]
mod tests;
