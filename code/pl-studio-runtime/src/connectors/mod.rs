//! Shared infrastructure for external conversation connectors.

pub(crate) use pl_studio_connectors::{platforms, port, types};
pub(crate) mod session;

/// The host-assembled inputs of the connector owner: bot directories, the credential
/// capability, the migration compatibility entry and the default model selection.
pub(crate) fn connector_assembly(
    paths: &crate::studio::paths::StudioPaths,
    config: &crate::config::ConfigRuntime,
) -> pl_studio_connectors::manager::ConnectorAssembly {
    use pl_studio_connectors::manager::{BotCompatibility, DefaultModelRoute};
    use pl_studio_connectors::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};

    let route_config = config.clone();
    let default_model_route: DefaultModelRoute = std::sync::Arc::new(move || {
        let settings = route_config.read().map_err(|error| {
            FeishuError::new(FeishuErrorKind::Unavailable, error.to_string(), false, None)
        })?;
        let route = settings
            .config
            .mode_model_route(&crate::mode::ThreadModeId::auto())
            .map_err(|error| {
                FeishuError::new(FeishuErrorKind::Rejected, error.to_string(), false, None)
            })?;
        Ok(pl_studio_protocol::BotModelRoute {
            account_id: route.account_id.as_str().into(),
            model_id: route.model_id.clone(),
            effort: route.effort.as_ref().map(|effort| effort.as_str().into()),
        })
    });
    pl_studio_connectors::manager::ConnectorAssembly {
        paths: pl_studio_connectors::bot_directories::BotDirectories::new(
            paths.home().to_owned(),
            paths.bots_dir(),
        ),
        credentials: config.bot_credentials(),
        compatibility: BotCompatibility::new(
            pl_studio_migration::bot_config::try_load_config,
            pl_studio_migration::bot_config::load_config,
            pl_studio_migration::bot_config::save_recognized_config,
            pl_studio_migration::bot_config::encode_config_snapshot,
            pl_studio_migration::bot_config::decode_config_snapshot_at,
            |path| {
                pl_studio_connectors::bot_store::BotStateStore::new(
                    path,
                    pl_studio_migration::bot_state::load_state,
                    pl_studio_migration::bot_state::load_ledger,
                    |error| {
                        crate::studio::startup::migration_error(
                            "connector send receipt",
                            "initialization",
                            error,
                        )
                    },
                )
            },
        ),
        default_model_route,
    }
}
#[cfg(test)]
pub(crate) mod test_support;
pub(crate) mod turn_backend;
