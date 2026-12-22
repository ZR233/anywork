use pl_model::config::{AccountAuthenticationMethod, AccountConfig};
use pl_model_auth::chatgpt::{
    CHATGPT_ISSUER, CHATGPT_RESOURCE, ChatGptAccountInfo, ChatGptAuthError,
    ChatGptCredentialRecord, ChatGptCredentialState, ChatGptCredentialStorage, ChatGptSession,
};
use std::{path::Path, sync::Arc};

struct Storage(ChatGptCredentialRecord);
impl ChatGptCredentialStorage for Storage {
    fn load(&self) -> Result<ChatGptCredentialRecord, ChatGptAuthError> {
        Ok(self.0.clone())
    }

    fn persist(&self, _: &str, _: &ChatGptCredentialRecord) -> Result<(), ChatGptAuthError> {
        panic!("binding and catalog identity must not refresh credentials")
    }
}

pub(super) fn account(
    path: &Path,
    issued_client_id: &str,
    credential_generation: &str,
) -> AccountConfig {
    let identity = ChatGptAccountInfo {
        issuer: CHATGPT_ISSUER.into(),
        subject: "fixture-sub".into(),
        issued_client_id: issued_client_id.into(),
        email: None,
        granted_scopes: vec!["chatgpt.tokens.use.direct".into()],
    };
    let record = ChatGptCredentialRecord {
        schema_version: 2,
        issued_client_id: issued_client_id.into(),
        credential_generation: credential_generation.into(),
        account: Some(identity.clone()),
        state: ChatGptCredentialState::Connected,
        ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
        access_token: Some("test-access".into()),
        refresh_token: None,
        id_token: Some("test-verified".into()),
        expires_at: Some(i64::MAX),
        earliest_refresh_at: None,
        refresh_in_flight: false,
    };
    let mut account = pl_model::config::builtin_account_catalog()
        .unwrap()
        .templates
        .into_iter()
        .find(|template| template.id.as_str() == "openai")
        .unwrap()
        .account;
    account.authentication = AccountAuthenticationMethod::ChatGpt;
    account.base_url = CHATGPT_RESOURCE.into();
    account.bearer_token_env = None;
    account.chatgpt_account = Some(identity);
    account.chatgpt_session =
        Some(ChatGptSession::new(&record, Arc::new(Storage(record.clone())), path.into()).unwrap());
    account
}
