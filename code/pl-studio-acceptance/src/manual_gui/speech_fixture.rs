//! Isolated DeepSeek API-key account for manual GUI speech acceptance.

use anyhow::{Context, Result, ensure};
use pl_model::config::{AccountAuthenticationMethod, AccountId, builtin_account_catalog};
use pl_model::protocol::providers::deepseek;
use pl_provider_fixture::providers::{self, ProviderServer, ProviderSet};
use pl_studio_runtime::config::StudioConfig;
use std::{fs, path::Path, process::Command};
use tokio::runtime::{Builder, Runtime};

const ACCOUNT_ID: &str = "gui-inspect-speech";
const TOKEN_ENV: &str = "ANYWORK_MANUAL_GUI_SPEECH_FIXTURE_KEY";

pub(super) struct SpeechFixture {
    server: ProviderServer,
    runtime: Runtime,
}

pub(super) fn start(home: &Path, command: &mut Command) -> Result<SpeechFixture> {
    let runtime = Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    let inventory = ProviderSet::new([providers::speech_fixture_provider()])?;
    let server = runtime.block_on(ProviderServer::start(inventory, None))?;
    ensure!(
        server.address().ip().is_loopback(),
        "expected a local provider"
    );
    let endpoint = server
        .endpoint(providers::SPEECH_FIXTURE_PROVIDER_ID)
        .context("missing speech fixture endpoint")?;
    configure_account(home, &endpoint)?;
    command.env(TOKEN_ENV, providers::TOKEN);
    Ok(SpeechFixture { server, runtime })
}

/// Add one selectable speech account to the already-isolated gui inspect home.
///
/// It does not change any chat route or set either speech-service selection.
fn configure_account(home: &Path, base_url: &str) -> Result<()> {
    let config_path = home.join("config.toml");
    let mut config: StudioConfig =
        toml::from_str(&fs::read_to_string(&config_path).with_context(|| {
            format!("failed to read isolated config: {}", config_path.display())
        })?)?;
    let catalog = builtin_account_catalog()?;
    let template = catalog
        .templates
        .iter()
        .find(|template| {
            template.account.protocol == deepseek::ID
                && template.account.authentication == AccountAuthenticationMethod::ApiKey
        })
        .context("built-in DeepSeek account template is missing")?;
    let mut account = template.account.clone();
    account.name = "Local speech fixture".into();
    account.enabled = true;
    account.base_url = base_url.trim_end_matches('/').to_owned();
    account.bearer_token = None;
    account.bearer_token_env = Some(TOKEN_ENV.into());
    config
        .models
        .accounts
        .insert(AccountId::new(ACCOUNT_ID)?, account);
    config.validate_declarations(|| {
        pl_studio_runtime::config::system_profile_ids(&pl_studio_runtime::config::BuiltinAgentIds)
    })?;
    fs::write(&config_path, toml::to_string_pretty(&config)?)
        .with_context(|| format!("failed to write isolated config: {}", config_path.display()))
}

impl SpeechFixture {
    pub(super) fn finish(self, output: &Path) -> Result<()> {
        let report = self.runtime.block_on(self.server.shutdown())?;
        fs::write(
            output.join("speech-report.json"),
            serde_json::to_vec_pretty(&report)?,
        )?;
        report.verify()
    }
}
