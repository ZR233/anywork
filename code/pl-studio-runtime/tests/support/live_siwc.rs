//! Shared installed-account handling for opt-in Luna live integration tests.

use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use pl_model::config::{AccountCapabilitySelection, AccountConfig};
use pl_studio_config::{
    credential::SystemCredentialStore,
    credential_commit::{CredentialDocument, recovery_required},
    ports::AgentDefinitionCatalog,
};
use pl_studio_runtime::{AccountId, ConfigStore, StudioPaths, config::BuiltinAgentIds};

/// Read only the selected installed account and hydrate its credentials without recovery.
pub(super) fn installed_account(id: &AccountId) -> Result<AccountConfig> {
    let paths = StudioPaths::resolve(None)
        .ok()
        .context("resolve Studio home")?
        .config_paths();
    ConfigStore::check_schema_journal(&paths)
        .ok()
        .context("pending config migration")?;
    let path = paths.config_file();
    #[cfg(feature = "config-document-migration")]
    let document = pl_studio_migration::config::document_migration::load_main(
        path,
        &std::fs::read_to_string(path).context("read installed config")?,
    )
    .ok()
    .context("decode installed config in memory")?
    .document;
    #[cfg(not(feature = "config-document-migration"))]
    let document = pl_studio_config::current_document::store::read_current_main(path, false, true)
        .ok()
        .flatten()
        .context("read current installed config")?;
    let mut config = document
        .into_desired_config(|| BuiltinAgentIds.child_ids())
        .ok()
        .context("validate installed config")?;
    config.models.accounts.retain(|key, _| key == id);
    ensure!(
        config
            .models
            .accounts
            .get(id)
            .is_some_and(|account| account.enabled),
        "missing or disabled account"
    );
    CredentialDocument::new(
        paths.config_dir().to_owned(),
        false,
        Arc::new(SystemCredentialStore::default()),
        Arc::new(BuiltinAgentIds),
        |_| Err(recovery_required()),
    )
    .hydrate_credentials(&mut config)
    .ok()
    .context("read selected credentials without recovery")?;
    config
        .models
        .accounts
        .remove(id)
        .context("missing selected account")
}

/// Prepare only inference capabilities; subscription catalog discovery uses normal auth.
pub(super) async fn prepare_account(account: &mut AccountConfig) -> Result<()> {
    let mut services = account
        .service_capabilities()
        .ok()
        .context("read account capabilities")?;
    services.image_generation = None;
    account.capabilities = AccountCapabilitySelection::Explicit(services);
    if account.uses_chatgpt_subscription() {
        use pl_model::protocol::discovery::{ModelCatalogQuery, ModelCatalogQueryResult};
        let query = ModelCatalogQuery::for_account(account)
            .ok()
            .context("subscription catalog query")?;
        let ModelCatalogQueryResult::Updated {
            identity, models, ..
        } = query
            .execute(None)
            .await
            .ok()
            .context("subscription model discovery")?
        else {
            bail!("missing subscription inventory");
        };
        account.set_chatgpt_catalog_overlay(&identity, models)?;
    } else {
        ensure!(account.resolved_bearer_token().is_some(), "missing API key");
    }
    Ok(())
}
