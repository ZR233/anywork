//! Host-provided protected storage for the model-owned ChatGPT session.
use crate::credential::CredentialStore;
use crate::credential_commit::{self, CredentialDocument, same_chatgpt_identity};
use pl_model_auth::chatgpt::{
    ChatGptAuthError, ChatGptCredentialRecord, ChatGptCredentialState, ChatGptCredentialStorage,
    ChatGptSession,
};
use pl_protocol::{PureError, Result};
use std::path::PathBuf;
use std::sync::Arc;

struct AccountStorage {
    account_id: String,
    credentials: Arc<dyn CredentialStore>,
    pending_path: PathBuf,
}

impl ChatGptCredentialStorage for AccountStorage {
    fn load(&self) -> std::result::Result<ChatGptCredentialRecord, ChatGptAuthError> {
        credential_commit::ensure_available(&self.pending_path)
            .map_err(|_| ChatGptAuthError::RecoveryRequired)?;
        let payload = self
            .credentials
            .load_strict(&self.account_id)
            .map_err(|_| ChatGptAuthError::Storage)?
            .ok_or(ChatGptAuthError::Revoked)?;
        let record: ChatGptCredentialRecord =
            serde_json::from_str(&payload).map_err(|_| ChatGptAuthError::Storage)?;
        record.validate()?;
        if record.account.is_none() {
            return Err(ChatGptAuthError::Storage);
        }
        Ok(record)
    }

    fn persist(
        &self,
        expected_registration: &str,
        record: &ChatGptCredentialRecord,
    ) -> std::result::Result<(), ChatGptAuthError> {
        let current = self.load()?;
        record.validate()?;
        if current.credential_generation != expected_registration
            || record.credential_generation != expected_registration
            || !current
                .account
                .as_ref()
                .zip(record.account.as_ref())
                .is_some_and(|(a, b)| same_chatgpt_identity(a, b))
        {
            return Err(ChatGptAuthError::Revoked);
        }
        if (current.state.sign_out_result().is_some() && current != *record)
            || (current.state == ChatGptCredentialState::SigningOut
                && record.state.sign_out_result().is_none())
        {
            return Err(ChatGptAuthError::Revoked);
        }
        let payload = serde_json::to_string(record).map_err(|_| ChatGptAuthError::Storage)?;
        self.credentials
            .save_strict(&self.account_id, &payload)
            .map_err(|_| ChatGptAuthError::Storage)?;
        if self.load()? != *record {
            return Err(ChatGptAuthError::Storage);
        }
        Ok(())
    }
}

impl CredentialDocument {
    /// Local pending slot for an account; the editor owner controls which operation can
    /// read, resume or discard the registration. It never reads or writes the canonical alias.
    pub fn load_chatgpt_pending_registration(
        &self,
        account_id: &str,
    ) -> Result<Option<ChatGptCredentialRecord>> {
        let files = self.files();
        let _lock = files.lock_accounts([account_id.to_owned()])?;
        files.ensure_credential_available(account_id)?;
        self.read_pending(&pending_alias(account_id))
    }

    pub fn save_chatgpt_pending_registration(
        &self,
        account_id: &str,
        record: &ChatGptCredentialRecord,
    ) -> Result<()> {
        self.ensure_writable()?;
        validate_pending(record)?;
        let files = self.files();
        let _lock = files.lock_accounts([account_id.to_owned()])?;
        files.ensure_credential_available(account_id)?;
        let alias = pending_alias(account_id);
        match self.read_pending(&alias)? {
            Some(current) if current == *record => return Ok(()),
            Some(_) => return Err(pending_conflict()),
            None => {}
        }
        let payload = serde_json::to_string(record).map_err(|_| pending_conflict())?;
        self.credentials.write_transaction(&alias, &payload)?;
        if self.read_pending(&alias)?.as_ref() != Some(record) {
            return Err(pending_conflict());
        }
        Ok(())
    }

    /// Only discard the observed generation; a late cancellation cannot clear another attempt.
    pub fn discard_chatgpt_pending_registration(
        &self,
        account_id: &str,
        expected_generation: &str,
    ) -> Result<()> {
        self.ensure_writable()?;
        let files = self.files();
        let _lock = files.lock_accounts([account_id.to_owned()])?;
        files.ensure_credential_available(account_id)?;
        let alias = pending_alias(account_id);
        if let Some(current) = self.read_pending(&alias)? {
            if current.credential_generation != expected_generation {
                return Err(pending_conflict());
            }
            self.credentials.delete_transaction(&alias)?;
            if self.read_pending(&alias)?.is_some() {
                return Err(pending_conflict());
            }
        }
        Ok(())
    }

    fn read_pending(&self, alias: &str) -> Result<Option<ChatGptCredentialRecord>> {
        self.credentials
            .read_transaction(alias)?
            .map(|payload| {
                let record = serde_json::from_str(&payload).map_err(|_| pending_conflict())?;
                validate_pending(&record)?;
                Ok(record)
            })
            .transpose()
    }

    pub fn chatgpt_session(
        &self,
        account_id: &str,
        record: &ChatGptCredentialRecord,
    ) -> Result<ChatGptSession> {
        let path = self.files().lock_path(account_id)?;
        std::fs::create_dir_all(path.parent().expect("credential lock has a directory"))?;
        ChatGptSession::new(
            record,
            Arc::new(self.chatgpt_account_storage(account_id, &path)),
            path,
        )
        .map_err(|error| PureError::ConfigError(error.to_string()))
    }

    /// Refresh only the existing registration's in-memory projection. This is not a
    /// credential commit: the strict store remains the only writer of rotated secrets.
    pub(crate) fn project_chatgpt_credentials(
        &self,
        account_id: &str,
        account: &mut pl_model::config::AccountConfig,
    ) -> Result<()> {
        if !account.uses_chatgpt_subscription() || account.chatgpt_needs_migration {
            return Ok(());
        }
        let Some(expected) = account.chatgpt_credentials.as_ref() else {
            return Ok(());
        };
        let files = self.files();
        let _lock = files.lock_accounts([account_id.to_owned()])?;
        let path = files.lock_path(account_id)?;
        let mut record = self
            .chatgpt_account_storage(account_id, &path)
            .load()
            .map_err(|error| PureError::ConfigError(error.to_string()))?;
        if record.credential_generation != expected.credential_generation
            || !record
                .account
                .as_ref()
                .zip(expected.account.as_ref())
                .is_some_and(|(a, b)| same_chatgpt_identity(a, b))
        {
            return Err(PureError::ConfigError(
                "ChatGPT registration changed; reload configuration before checking login".into(),
            ));
        }
        record.redact_signing_out();
        if (record.state == ChatGptCredentialState::SigningOut
            || record.state.sign_out_result().is_some())
            && let Some(session) = account.chatgpt_session.take()
        {
            session.revoke_local();
        }
        account.chatgpt_account = record.account.clone();
        account.chatgpt_credentials = Some(record);
        Ok(())
    }

    /// Check the stored generation before opening a browser from a possibly stale config
    /// snapshot. The caller must omit the ID-token hint when the durable state is signed out.
    pub fn chatgpt_login_state(
        &self,
        account_id: &str,
        generation: &str,
    ) -> Result<ChatGptCredentialState> {
        let files = self.files();
        let _lock = files.lock_accounts([account_id.to_owned()])?;
        let path = files.lock_path(account_id)?;
        let record = self
            .chatgpt_account_storage(account_id, &path)
            .load()
            .map_err(|error| PureError::ConfigError(error.to_string()))?;
        if record.credential_generation != generation {
            return Err(PureError::ConfigError(
                "ChatGPT registration changed; reload configuration before signing in".into(),
            ));
        }
        if record.state == ChatGptCredentialState::SigningOut {
            return Err(PureError::ConfigError(
                "ChatGPT sign-out is unfinished; retry sign-out or reload configuration before signing in".into(),
            ));
        }
        Ok(record.state)
    }

    fn chatgpt_account_storage(
        &self,
        account_id: &str,
        lock_path: &std::path::Path,
    ) -> AccountStorage {
        AccountStorage {
            account_id: account_id.into(),
            credentials: self.credentials.clone(),
            pending_path: lock_path.with_extension("pending.json"),
        }
    }

    pub fn chatgpt_host_id(&self) -> Result<String> {
        use fs4::FileExt;
        let directory = self.home().join("data");
        std::fs::create_dir_all(&directory)?;
        let path = directory.join("chatgpt-host.toml");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(directory.join("chatgpt-host.lock"))?;
        FileExt::try_lock(&lock)
            .map_err(|_| PureError::ConfigError("ChatGPT host identity is busy".into()))?;
        #[derive(serde::Serialize, serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Host {
            schema_version: u32,
            ext_agent_host_id: String,
        }
        let read = || -> Result<Option<String>> {
            let metadata = match std::fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.into()),
            };
            if !metadata.is_file() || pl_tool::workspace::path_safety::is_link_or_reparse(&metadata)
            {
                return Err(PureError::ConfigError(
                    "ChatGPT host identity is invalid".into(),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o077 != 0 {
                    return Err(PureError::ConfigError(
                        "ChatGPT host identity must be owner-only".into(),
                    ));
                }
            }
            let host: Host = toml::from_str(&std::fs::read_to_string(&path)?)
                .map_err(|_| PureError::ConfigError("ChatGPT host identity is invalid".into()))?;
            if host.schema_version != 1
                || host
                    .ext_agent_host_id
                    .strip_prefix("urn:uuid:")
                    .and_then(|id| uuid::Uuid::parse_str(id).ok())
                    .is_none_or(|id| id.get_version() != Some(uuid::Version::Random))
            {
                return Err(PureError::ConfigError(
                    "ChatGPT host identity is invalid".into(),
                ));
            }
            Ok(Some(host.ext_agent_host_id))
        };
        if let Some(host_id) = read()? {
            return Ok(host_id);
        }
        let host = Host {
            schema_version: 1,
            ext_agent_host_id: format!("urn:uuid:{}", uuid::Uuid::new_v4()),
        };
        let payload = toml::to_string(&host)
            .map_err(|_| PureError::ConfigError("ChatGPT host identity encoding failed".into()))?;
        // Existing platform adapter uses private tempfile permissions, atomic replacement
        // and platform-specific directory synchronization (no Windows directory File::open).
        pl_tool::workspace::write_file_atomically(&path, payload.as_bytes())?;
        if read()?.as_deref() != Some(&host.ext_agent_host_id) {
            return Err(PureError::ConfigError(
                "ChatGPT host identity write verification failed".into(),
            ));
        }
        Ok(host.ext_agent_host_id)
    }
}

fn pending_alias(account_id: &str) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "chatgpt-pending:{}",
        hex::encode(Sha256::digest(account_id.as_bytes()))
    )
}

fn pending_conflict() -> PureError {
    PureError::ConfigError("pending ChatGPT registration changed or is invalid".into())
}

fn validate_pending(record: &ChatGptCredentialRecord) -> Result<()> {
    record.validate().map_err(|_| pending_conflict())?;
    if record.state != ChatGptCredentialState::PendingVerification {
        return Err(pending_conflict());
    }
    Ok(())
}
