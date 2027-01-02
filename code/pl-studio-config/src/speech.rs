//! Admission for the two built-in speech services, independent of model routes/catalogs.

use pl_model::config::{AccountAuthenticationMethod, AccountConfig, AccountId};
use pl_model::protocol::{
    ProtocolEndpoint,
    providers::deepseek::{self, tools::ToolsClient},
};
use pl_protocol::{PureError, Result};
use pl_studio_protocol::StudioSpeechOption;

use crate::{StudioConfig, StudioUiConfig};

#[derive(Debug, Clone, Copy)]
pub enum SpeechService {
    Input,
    ReadAloud,
}

impl SpeechService {
    pub fn options(self, config: &StudioConfig) -> Vec<StudioSpeechOption> {
        config
            .models
            .accounts
            .iter()
            .filter(|(id, _)| self.validate_account(config, id).is_ok())
            .map(|(id, account)| StudioSpeechOption {
                account_id: id.to_string(),
                account_name: account.name.clone(),
            })
            .collect()
    }

    pub fn validate_changed_selection(self, old: &StudioConfig, next: &StudioConfig) -> Result<()> {
        // Account removal, credential changes and unrelated edits may leave a stale
        // selection. Only a new selection must be available when committed.
        if let Some(id) = self.selected_account(&next.ui)
            && Some(id) != self.selected_account(&old.ui)
        {
            self.validate_account(next, id)?;
        }
        Ok(())
    }

    pub fn validate_account(self, config: &StudioConfig, id: &AccountId) -> Result<()> {
        let endpoint = self.endpoint(self.account(config, id)?)?;
        ToolsClient::validate_endpoint(&endpoint)
            .map_err(|_| self.error("the DeepSeek Tools endpoint or credential is invalid"))
    }

    pub fn configured_client(self, config: &StudioConfig, requested: &str) -> Result<ToolsClient> {
        let id = self
            .selected_account(&config.ui)
            .ok_or_else(|| self.error("no account is selected"))?;
        if id.as_str() != requested {
            return Err(self.error("the account is not the saved selection"));
        }
        self.client(self.account(config, id)?)
    }

    fn selected_account(self, ui: &StudioUiConfig) -> Option<&AccountId> {
        match self {
            Self::Input => ui.speech_input_account_id.as_ref(),
            Self::ReadAloud => ui.read_aloud_account_id.as_ref(),
        }
    }

    fn account<'a>(self, config: &'a StudioConfig, id: &AccountId) -> Result<&'a AccountConfig> {
        config
            .models
            .accounts
            .get(id)
            .ok_or_else(|| self.error("the selected account no longer exists"))
    }

    fn client(self, account: &AccountConfig) -> Result<ToolsClient> {
        let endpoint = self.endpoint(account)?;
        // Both built-in speech services use the same provider Tools API validation.
        // Do not use the web-search planner: it may select a different account.
        ToolsClient::new(&endpoint, Default::default())
            .map_err(|_| self.error("the DeepSeek Tools endpoint or credential is invalid"))
    }

    fn endpoint(self, account: &AccountConfig) -> Result<ProtocolEndpoint> {
        if !account.enabled {
            return Err(self.error("the selected account is disabled"));
        }
        if account.protocol != deepseek::ID
            || account.authentication != AccountAuthenticationMethod::ApiKey
            || account.delegated_authorization.is_some()
        {
            return Err(self.error("the selected account is not a DeepSeek API-key account"));
        }
        // Use the same account credential resolution as native DeepSeek Search & Fetch.
        let endpoint = account
            .to_endpoint()
            .map_err(|_| self.error("the selected account configuration is invalid"))?;
        if endpoint.bearer_token.is_none() {
            return Err(self.error("the selected account needs a DeepSeek API key"));
        }
        Ok(endpoint)
    }

    fn error(self, reason: &str) -> PureError {
        let purpose = match self {
            Self::Input => "Speech input",
            Self::ReadAloud => "Read aloud",
        };
        PureError::ConfigError(format!("{purpose}: {reason}"))
    }
}
