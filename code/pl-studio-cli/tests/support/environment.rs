use super::config_store;
use anyhow::Result;
use pl_model::{
    config::{AccountConfig, AccountId, ModelRouteConfig},
    model::{ModelDefinition, ModelTransportProfile},
};
use pl_studio_runtime::{ConfigPaths, StudioConfig};
use std::{path::PathBuf, process::Stdio};
pub(crate) const MODEL: &str = "vendor/cli-fixture";
pub(crate) const PROMPT: &str = "CLI synthetic task";
pub(crate) struct Environment {
    pub(crate) temporary: tempfile::TempDir,
    pub(crate) home: PathBuf,
    pub(crate) task: PathBuf,
    pub(crate) account: AccountId,
}

impl Environment {
    pub(crate) fn new(endpoint: &str) -> Result<Self> {
        Self::new_with_config(endpoint, |_| Ok(()))
    }

    pub(crate) fn new_with_config(
        endpoint: &str,
        configure: impl FnOnce(&mut StudioConfig) -> Result<()>,
    ) -> Result<Self> {
        let temporary = tempfile::tempdir()?;
        let home = temporary.path().join("profile");
        let task = temporary.path().join("task");
        std::fs::create_dir_all(&task)?;
        let mut config = StudioConfig::default_config()?;
        config.models.accounts.clear();
        let mut model = ModelDefinition::compatible(MODEL);
        model
            .extra
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        let account_id = AccountId::new(format!("cli-fixture-{}", uuid::Uuid::new_v4()))?;
        config.models.accounts.insert(
            account_id.clone(),
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint("fixture", endpoint),
                vec![model],
            ),
        );
        let route = ModelRouteConfig {
            account_id: account_id.clone(),
            model_id: MODEL.into(),
            effort: None,
        };
        for value in config
            .models
            .routes
            .values_mut()
            .chain(config.mode_model_routes.values_mut())
        {
            *value = route.clone();
        }
        config.runtime.tool_capabilities.mcp = false;
        config.skills.auto_learn = false;
        config.skills.system.enabled = false;
        configure(&mut config)?;
        config_store(ConfigPaths::from_config_dir(&home))?.save(&config)?;
        std::fs::write(temporary.path().join("prompt.txt"), PROMPT)?;
        Ok(Self {
            temporary,
            home,
            task,
            account: account_id,
        })
    }

    pub(crate) fn command_for(&self, account: &str, model: &str) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_anywk"));
        command
            .current_dir(self.temporary.path())
            .args(["exec", "--studio-home", "profile", "--cwd"])
            .arg(self.task.file_name().expect("fixture task directory"))
            .args([
                "--account",
                account,
                "--model",
                model,
                "--prompt-file",
                "prompt.txt",
                "--no-default-user-skills",
            ]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }
}
