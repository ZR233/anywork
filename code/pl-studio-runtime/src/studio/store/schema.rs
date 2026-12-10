//! Startup injects the old AgentClose codec into the canonical Storage schema.
use anyhow::Result;
use pl_studio_storage::studio_store::schema::LegacyAgentCloseUpgrade;
use sea_orm::ConnectionTrait;

pub(super) struct LegacyAgentCloseCodec;
impl LegacyAgentCloseUpgrade for LegacyAgentCloseCodec {
    async fn upgrade(db: &impl ConnectionTrait) -> Result<()> {
        super::agent_close::upgrade_bindings(db).await
    }
}

#[cfg(test)]
pub(super) async fn migrate(db: &sea_orm::DatabaseConnection) -> Result<()> {
    pl_studio_storage::studio_store::schema::migrate::<LegacyAgentCloseCodec>(db).await
}
