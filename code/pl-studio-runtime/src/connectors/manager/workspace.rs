//! Bot-owned execution roots; historical session storage retains its canonical identity.
use super::{ConnectorManager, config::BotConfigFile};
use crate::connectors::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};

#[cfg(test)]
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreatedWorkspace {
    schema_version: u32,
    thread_id: String,
}

#[cfg(test)]
fn completion_matches(
    text: &str,
    thread_id: &str,
    source: &std::path::Path,
) -> std::io::Result<bool> {
    // Compare recorded path components without accessing a source that may already be offline.
    if dunce::simplified(std::path::Path::new(text)) == dunce::simplified(source) {
        return Ok(true);
    }
    let created: CreatedWorkspace = serde_json::from_str(text).map_err(std::io::Error::other)?;
    Ok(created.schema_version == 1 && created.thread_id == thread_id)
}

impl ConnectorManager {
    #[cfg(test)]
    pub(crate) fn workspace_root(&self, config: &BotConfigFile) -> std::path::PathBuf {
        self.inner.paths.bot_dir(&config.id).join("workspace")
    }
    #[cfg(test)]
    pub(crate) async fn workspace_migration_complete(
        &self,
        config: &BotConfigFile,
        thread_id: &str,
        old_root: &str,
    ) -> Result<bool, FeishuError> {
        let files = pl_tool::workspace::SessionFiles::new(thread_id);
        let target = self.workspace_root(config).join(files.root());
        let marker = target.join(".migration-complete");
        pl_tool::workspace::path_safety::validate_path_for_write_async(
            &self.inner.paths.bot_dir(&config.id),
            &marker,
        )
        .await
        .map_err(workspace_error)?;
        match tokio::fs::read_to_string(&marker).await {
            Ok(source) => {
                pl_tool::workspace::path_safety::validate_existing_path_async(
                    &self.inner.paths.bot_dir(&config.id),
                    &marker,
                )
                .await
                .map_err(workspace_error)?;
                if !completion_matches(
                    &source,
                    thread_id,
                    &std::path::Path::new(old_root).join(files.root()),
                )
                .map_err(workspace_error)?
                {
                    return Err(workspace_error(
                        "workspace migration completion belongs to a different source",
                    ));
                }
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(workspace_error(error)),
        }
    }
    pub(crate) fn model_selector(
        &self,
        config: &BotConfigFile,
    ) -> Result<pl_model::config::ModelRouteConfig, FeishuError> {
        let route = match &config.model_route {
            Some(route) => route.clone(),
            None => self.default_model_route()?,
        };
        Ok(pl_model::config::ModelRouteConfig {
            account_id: pl_model::config::AccountId::new(route.account_id)
                .map_err(workspace_error)?,
            model_id: route.model_id,
            effort: route.effort.map(pl_model::config::ReasoningEffort::new),
        })
    }
}

fn workspace_error(error: impl std::fmt::Display) -> FeishuError {
    FeishuError::new(
        FeishuErrorKind::Unavailable,
        format!("bot workspace: {error}"),
        true,
        None,
    )
}
