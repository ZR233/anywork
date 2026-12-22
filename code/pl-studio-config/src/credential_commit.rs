//! Credential participation in the configuration coordinator: frozen bindings, protected
//! snapshots and versioned recovery. No plaintext token payload enters filesystem journals.
use crate::credential::CredentialStore;
use crate::current_document::main::{parse_current_config, serialize_persisted_config};
use crate::desired::StudioConfig;
use crate::ports::AgentDefinitionCatalog;
use pl_model::config::AccountAuthenticationMethod;
use pl_model_auth::chatgpt::{
    ChatGptAccountInfo, ChatGptCredentialRecord, ChatGptCredentialState, validate_issued_client_id,
};
use pl_protocol::{PureError, Result};
use pl_studio_protocol::AccountAuthenticationIntent;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
pub fn recovery_required() -> PureError {
    PureError::ConfigError("RecoveryRequired: credential transaction requires recovery in its owning home; materials preserved".into())
}
fn stale() -> PureError {
    PureError::ConfigError("credential binding changed; reload configuration before saving".into())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OAuthIdentity {
    issuer: String,
    subject: String,
    issued_client_id: String,
}
impl From<&ChatGptAccountInfo> for OAuthIdentity {
    fn from(account: &ChatGptAccountInfo) -> Self {
        Self {
            issuer: account.issuer.clone(),
            subject: account.subject.clone(),
            issued_client_id: account.issued_client_id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Binding {
    Api(Option<String>),
    UnregisteredOAuth {
        hint: Option<OAuthIdentity>,
        needs_migration: bool,
    },
    OAuth {
        generation: String,
        identity: OAuthIdentity,
    },
}
impl Binding {
    fn api(payload: Option<&str>) -> Self {
        Self::Api(payload.map(|value| digest(value.as_bytes())))
    }
    fn oauth(record: &ChatGptCredentialRecord) -> Result<Self> {
        record.validate().map_err(|_| stale())?;
        let account = record.account.as_ref().ok_or_else(stale)?;
        Ok(Self::OAuth {
            generation: record.credential_generation.clone(),
            identity: account.into(),
        })
    }
    fn unregistered(account: &pl_model::config::AccountConfig) -> Self {
        Self::UnregisteredOAuth {
            hint: account.chatgpt_account.as_ref().map(Into::into),
            needs_migration: account.chatgpt_needs_migration,
        }
    }

    fn allows_oauth_replacement(&self, next: &Self) -> bool {
        let Self::OAuth { identity: next, .. } = next else {
            return false;
        };
        match self {
            Self::OAuth { identity, .. }
            | Self::UnregisteredOAuth {
                hint: Some(identity),
                needs_migration: false,
            } => next == identity,
            Self::Api(_) | Self::UnregisteredOAuth { .. } => true,
        }
    }

    fn matches(&self, payload: Option<&str>) -> bool {
        match self {
            Self::Api(_) => {
                !payload.is_some_and(is_protected_record) && self == &Self::api(payload)
            }
            Self::UnregisteredOAuth { .. } => payload.is_none(),
            Self::OAuth { .. } => payload
                .and_then(|value| serde_json::from_str::<ChatGptCredentialRecord>(value).ok())
                .and_then(|record| Self::oauth(&record).ok())
                .is_some_and(|binding| self == &binding),
        }
    }
}

// Never send a credential envelope as an API key, including unknown versions or corrupt
// records with valid JSON framing. No legacy credential format is decoded here.
fn is_protected_record(value: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(value)
        .is_ok_and(|value| value.get("schemaVersion").is_some() && value.get("account").is_some())
}

pub(crate) fn same_chatgpt_identity(a: &ChatGptAccountInfo, b: &ChatGptAccountInfo) -> bool {
    a.issuer == b.issuer && a.subject == b.subject && a.issued_client_id == b.issued_client_id
}

#[derive(Clone, Default)]
struct Baseline(BTreeMap<String, Binding>);
impl Baseline {
    fn from_config(config: &StudioConfig) -> Result<Self> {
        let mut bindings = BTreeMap::new();
        for (id, account) in &config.models.accounts {
            let binding = if account.authentication == AccountAuthenticationMethod::ChatGpt {
                match &account.chatgpt_credentials {
                    Some(record) => Binding::oauth(record)?,
                    None => Binding::unregistered(account),
                }
            } else {
                Binding::api(account.bearer_token.as_deref())
            };
            bindings.insert(id.to_string(), binding);
        }
        Ok(Self(bindings))
    }
}

/// Explicit authorization supplied by the successful login/selected authentication command.
/// Ordinary settings saves never infer a new OAuth registration from the current keyring value.
#[derive(Default)]
pub struct CredentialIntents {
    replacements: BTreeSet<String>,
}
impl CredentialIntents {
    pub fn for_account(id: &str, intent: &AccountAuthenticationIntent) -> Self {
        Self {
            replacements: if matches!(intent, AccountAuthenticationIntent::Keep) {
                BTreeSet::new()
            } else {
                [id.to_owned()].into_iter().collect()
            },
        }
    }
}

enum Intent {
    Keep,
    Replace(Option<String>),
    Delete,
}
struct Change {
    id: String,
    old: Option<String>,
    new: Option<String>,
    strict: bool,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Staged,
    Prepared,
    Committed,
    RolledBack,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    account_id: String,
    digest: String,
    old_hash: String,
    new_hash: String,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Journal {
    schema_version: u32,
    transaction_id: String,
    owner: PathBuf,
    phase: Phase,
    original_hash: Option<String>,
    candidate_hash: String,
    entries: Vec<Entry>,
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Marker {
    schema_version: u32,
    transaction_id: String,
    owner: PathBuf,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ProtectedSnapshot {
    schema_version: u32,
    payload: Option<String>,
}

fn encoded<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| recovery_required())
}
fn snapshot(value: &Option<String>) -> Result<String> {
    serde_json::to_string(&ProtectedSnapshot {
        schema_version: 1,
        payload: value.clone(),
    })
    .map_err(|_| recovery_required())
}
fn alias(journal: &Journal, entry: &Entry, side: &str) -> String {
    format!(
        "credential-transaction:{}:{}:{side}",
        journal.transaction_id, entry.digest
    )
}
fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    pl_tool::workspace::write_file_atomically(path, bytes).map_err(Into::into)
}
fn move_owned(source: &Path, target: &Path) -> Result<()> {
    pl_tool::workspace::move_owned_path(source, target).map_err(Into::into)
}
/// The existing platform IO primitives, kept injectable at the recovery boundary.
struct CleanupIo<'a> {
    journal_write: &'a dyn Fn(&Path, &[u8]) -> Result<()>,
    marker_move: &'a dyn Fn(&Path, &Path) -> Result<()>,
    release_write: &'a dyn Fn(&Path, &[u8]) -> Result<()>,
}
impl CleanupIo<'_> {
    fn platform() -> Self {
        Self {
            journal_write: &atomic,
            marker_move: &move_owned,
            release_write: &atomic,
        }
    }
}
fn file_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if bytes.is_none() && fs::symlink_metadata(path).is_ok() {
        return Err(recovery_required());
    }
    Ok(bytes)
}

/// Owns the single observed binding baseline and the protected store used by
/// current configuration, OAuth refresh and recovery. Clones share both.
#[derive(Clone)]
pub struct CredentialDocument {
    home: PathBuf,
    main_file: PathBuf,
    writable: bool,
    pub(crate) credentials: Arc<dyn CredentialStore>,
    observed: Arc<Mutex<Option<Baseline>>>,
    agents: Arc<dyn AgentDefinitionCatalog>,
    check_recovery_home: fn(&Path) -> Result<()>,
}

impl CredentialDocument {
    pub fn new(
        home: PathBuf,
        writable: bool,
        credentials: Arc<dyn CredentialStore>,
        agents: Arc<dyn AgentDefinitionCatalog>,
        check_recovery_home: fn(&Path) -> Result<()>,
    ) -> Self {
        Self {
            main_file: home.join(crate::STUDIO_CONFIG_FILE_NAME),
            home,
            writable,
            credentials,
            observed: Arc::new(Mutex::new(None)),
            agents,
            check_recovery_home,
        }
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    pub fn bot_credentials(&self) -> crate::bot_credentials::BotCredentialCapability {
        crate::bot_credentials::BotCredentialCapability::new(self.credentials.clone())
    }

    pub fn backend(&self) -> &Arc<dyn CredentialStore> {
        &self.credentials
    }

    pub fn config_absent(&self) -> Result<bool> {
        match fs::symlink_metadata(&self.main_file) {
            Ok(_) => Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(self.config_path_error(error.into())),
        }
    }

    /// 为配置文件错误附上 `config.toml` 路径以便定位。保持 `Io` 类别不变，只消化
    /// `PureError` 文本，不引入任何配置内容、token 或凭据。
    pub fn config_path_error(&self, error: PureError) -> PureError {
        match error {
            PureError::Io(error) => PureError::Io(std::io::Error::new(
                error.kind(),
                format!(
                    "failed to access Studio config {}: {error}",
                    self.main_file.display()
                ),
            )),
            PureError::ConfigError(message) => PureError::ConfigError(format!(
                "failed to load Studio config {}: {message}",
                self.main_file.display()
            )),
            other => other,
        }
    }

    pub fn save(&self, config: &StudioConfig) -> Result<()> {
        self.ensure_writable()?;
        self.save_observed_with(config, &atomic)
    }

    pub(crate) fn ensure_writable(&self) -> Result<()> {
        if self.writable {
            Ok(())
        } else {
            Err(PureError::ConfigError(
                "transient run configuration cannot be persisted".into(),
            ))
        }
    }

    fn save_observed_with(
        &self,
        config: &StudioConfig,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let baseline = self
            .observed
            .lock()
            .map_err(|_| recovery_required())?
            .clone();
        let baseline = match baseline {
            Some(value) => value,
            None if self.config_absent()? => Baseline::default(),
            None => {
                return Err(PureError::ConfigError(
                    "load configuration before saving its credential bindings".into(),
                ));
            }
        };
        self.commit_against(&baseline, config, &Default::default(), replace)
    }

    pub fn commit(
        &self,
        baseline: &StudioConfig,
        candidate: &StudioConfig,
        intents: &CredentialIntents,
    ) -> Result<()> {
        self.commit_config_with(baseline, candidate, intents, &atomic)
    }

    fn commit_config_with(
        &self,
        baseline: &StudioConfig,
        candidate: &StudioConfig,
        intents: &CredentialIntents,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let baseline = Baseline::from_config(baseline)?;
        self.commit_against(&baseline, candidate, intents, replace)
    }

    fn commit_against(
        &self,
        baseline: &Baseline,
        candidate: &StudioConfig,
        intents: &CredentialIntents,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let committed = Baseline::from_config(candidate)?;
        self.commit_credentials(baseline, candidate, intents, replace)?;
        self.remember_bindings(committed)
    }

    fn remember_bindings(&self, bindings: Baseline) -> Result<()> {
        *self.observed.lock().map_err(|_| recovery_required())? = Some(bindings);
        Ok(())
    }

    pub fn hydrate_credentials(&self, config: &mut StudioConfig) -> Result<()> {
        let files = self.files();
        let _locks = files.lock_accounts(config.models.accounts.keys().map(ToString::to_string))?;
        for (account_id, account) in &mut config.models.accounts {
            files.ensure_credential_available(account_id.as_str())?;
            if account.authentication == AccountAuthenticationMethod::ChatGpt {
                account.bearer_token = None;
                account.chatgpt_session = None;
                account.chatgpt_credentials = None;
                let payload = self.credentials.load_strict(account_id.as_str())?;
                if account.chatgpt_needs_migration {
                    // The verified migration wiped this alias. Never activate another record
                    // installed by a different configuration owner for the same account ID.
                    if payload.is_some() {
                        return Err(stale());
                    }
                    continue;
                }
                if let Some(identity) = &account.chatgpt_account {
                    validate_issued_client_id(&identity.issued_client_id)
                        .map_err(|error| PureError::ConfigError(error.to_string()))?;
                }
                let Some(payload) = payload else {
                    // A previously verified registration without a usable record still
                    // supplies an identity hint for reauthorization, not an OAuth lease.
                    if let Some(identity) = &mut account.chatgpt_account {
                        identity.granted_scopes.clear();
                    }
                    continue;
                };
                let mut record: ChatGptCredentialRecord = serde_json::from_str(&payload)
                    .map_err(|_| PureError::ConfigError("ChatGPT credential is invalid".into()))?;
                record
                    .validate()
                    .map_err(|error| PureError::ConfigError(error.to_string()))?;
                let identity = record.account.as_ref().ok_or_else(stale)?;
                if !account
                    .chatgpt_account
                    .as_ref()
                    .is_some_and(|configured| same_chatgpt_identity(configured, identity))
                {
                    return Err(PureError::ConfigError(
                        "ChatGPT credential identity conflicts with account".into(),
                    ));
                }
                account.chatgpt_account = Some(identity.clone());
                // The account lock spans the read and terminal write. A live revoke worker
                // holds it throughout its attempt, so an observed marker is interrupted.
                if record.state == ChatGptCredentialState::SigningOut {
                    if self.writable {
                        record
                            .end_interrupted_sign_out()
                            .map_err(|error| PureError::ConfigError(error.to_string()))?;
                        let terminal = serde_json::to_string(&record).map_err(|_| stale())?;
                        files.write_account(account_id.as_str(), Some(&terminal), true)?;
                    } else {
                        // A transient reader cannot settle another owner's credential.
                        record.redact_signing_out();
                    }
                }
                if record.state.sign_out_result().is_none()
                    && record.state != ChatGptCredentialState::SigningOut
                {
                    account.chatgpt_session =
                        Some(self.chatgpt_session(account_id.as_str(), &record)?);
                }
                account.chatgpt_credentials = Some(record);
            } else {
                let secret = self.credentials.load(account_id.as_str())?;
                if secret.as_deref().is_some_and(is_protected_record) {
                    return Err(PureError::ConfigError(
                        "protected credential authentication does not match the account".into(),
                    ));
                }
                account.bearer_token = secret;
            }
        }
        self.remember_bindings(Baseline::from_config(config)?)
    }

    /// `baseline` comes from the original canonical snapshot, never a just-in-time keyring read.
    fn commit_credentials(
        &self,
        baseline: &Baseline,
        candidate: &StudioConfig,
        intents: &CredentialIntents,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        self.ensure_writable()?;
        self.recover_credentials_with(replace)
            .map_err(|_| recovery_required())?;
        candidate.validate_declarations(|| self.agents.child_ids())?;
        let content = serialize_persisted_config(candidate)?.into_bytes();
        fs::create_dir_all(&self.home)?;
        let ids = baseline
            .0
            .keys()
            .cloned()
            .chain(candidate.models.accounts.keys().map(ToString::to_string))
            .collect::<BTreeSet<_>>();
        let _locks = self.files().lock_accounts(ids.iter().cloned())?;
        let mut changes = Vec::new();
        let mut needs_transaction = false;
        for id in ids {
            self.files().ensure_credential_available(&id)?;
            let expected = baseline.0.get(&id).cloned().unwrap_or(Binding::Api(None));
            let old_oauth = !matches!(expected, Binding::Api(_));
            let old = if old_oauth {
                self.credentials.load_strict(&id)?
            } else {
                self.credentials.load(&id)?
            };
            if !expected.matches(old.as_deref()) {
                return Err(stale());
            }
            let account = candidate
                .models
                .accounts
                .iter()
                .find(|(key, _)| key.as_str() == id)
                .map(|(_, value)| value);
            let new_oauth = account
                .is_some_and(|value| value.authentication == AccountAuthenticationMethod::ChatGpt);
            let intent = match account {
                None => Intent::Delete,
                Some(account) if new_oauth => match &account.chatgpt_credentials {
                    None if expected == Binding::unregistered(account) => Intent::Keep,
                    None => return Err(stale()),
                    Some(record) => {
                        let binding = Binding::oauth(record)?;
                        if account.chatgpt_needs_migration
                            || !account
                                .chatgpt_account
                                .as_ref()
                                .zip(record.account.as_ref())
                                .is_some_and(|(a, b)| same_chatgpt_identity(a, b))
                        {
                            return Err(stale());
                        }
                        if expected == binding {
                            Intent::Keep
                        } else if intents.replacements.contains(&id)
                            && expected.allows_oauth_replacement(&binding)
                        {
                            Intent::Replace(Some(
                                serde_json::to_string(record).map_err(|_| stale())?,
                            ))
                        } else {
                            return Err(stale());
                        }
                    }
                },
                Some(account) => {
                    if old_oauth && !intents.replacements.contains(&id) {
                        return Err(stale());
                    }
                    let new = account
                        .bearer_token
                        .clone()
                        .filter(|value| !value.trim().is_empty());
                    if new.as_deref().is_some_and(is_protected_record) {
                        return Err(PureError::ConfigError(
                            "OAuth credential material cannot be saved as an API key".into(),
                        ));
                    }
                    if !old_oauth && expected == Binding::api(new.as_deref()) {
                        Intent::Keep
                    } else {
                        Intent::Replace(new)
                    }
                }
            };
            let new = match intent {
                Intent::Keep => continue, // In particular, preserve latest same-generation refresh/in-flight state.
                Intent::Replace(value) => value,
                Intent::Delete => None,
            };
            if old_oauth
                && old.as_deref().is_some_and(|payload| {
                    serde_json::from_str::<ChatGptCredentialRecord>(payload)
                        .is_ok_and(|record| record.state == ChatGptCredentialState::SigningOut)
                })
            {
                return Err(PureError::ConfigError(
                    "ChatGPT sign-out is unfinished; reload configuration before replacing or deleting this account".into(),
                ));
            }
            if new == old {
                continue;
            }
            needs_transaction |= old_oauth || new_oauth;
            changes.push(Change {
                id,
                old,
                new,
                strict: old_oauth || new_oauth,
            });
        }
        if needs_transaction {
            // All changed aliases must be recoverable, including API siblings changed in the
            // same config command. A process lease is not a durable old snapshot.
            for change in &changes {
                if self.credentials.load_strict(&change.id)? != change.old {
                    return Err(PureError::ConfigError("durable credential snapshots are unavailable; authentication change was not saved".into()));
                }
            }
            let original = file_bytes(&self.main_file)?;
            if let Some(bytes) = &original {
                let text = std::str::from_utf8(bytes).map_err(|_| recovery_required())?;
                parse_current_config(text, || self.agents.child_ids())
                    .map_err(|_| recovery_required())?;
            }
            return self.files().recoverable_commit(
                &changes,
                original.as_deref(),
                &content,
                replace,
            );
        }
        // Pure API updates retain the established process-lease behavior.
        let mut previous = Vec::new();
        for change in changes {
            previous.push((change.id.clone(), change.old, change.strict));
            if let Err(error) =
                self.files()
                    .write_account(&change.id, change.new.as_deref(), change.strict)
            {
                self.files().restore_api(&previous)?;
                return Err(error);
            }
        }
        if let Err(error) = replace(&self.main_file, &content) {
            self.files().restore_api(&previous)?;
            return Err(error);
        }
        Ok(())
    }

    #[cfg(any(test, feature = "config-document-migration"))]
    pub fn recover_credentials(&self) -> Result<()> {
        if !self.writable {
            return Ok(());
        }
        self.recover_credentials_with(&atomic)
            .map_err(|_| recovery_required())
    }
    fn recover_credentials_with(
        &self,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        self.recover_credentials_with_io(replace, &CleanupIo::platform())
    }
    fn recover_credentials_with_io(
        &self,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
        cleanup_io: &CleanupIo<'_>,
    ) -> Result<()> {
        self.recover_credentials_checked(replace, cleanup_io, || Ok(()))
    }

    /// Ordinary reads must only replay current-format credentials. The exclusive
    /// startup maintainer can also recover an older credential transaction before
    /// converting its main document.
    pub fn recover_current_credentials<E: From<PureError>>(
        &self,
        admit: impl Fn() -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        self.recover_credentials_checked(&atomic, &CleanupIo::platform(), admit)
    }

    fn recover_credentials_checked<E: From<PureError>>(
        &self,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
        cleanup_io: &CleanupIo<'_>,
        admit: impl Fn() -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        (self.check_recovery_home)(&self.home)?;
        self.files()
            .recover_credentials_checked(replace, cleanup_io, admit)
    }

    pub(crate) fn files(&self) -> CredentialFiles<'_> {
        CredentialFiles {
            home: &self.home,
            main_file: &self.main_file,
            credentials: self.credentials.as_ref(),
        }
    }
}

pub(crate) struct CredentialFiles<'a> {
    home: &'a Path,
    main_file: &'a Path,
    credentials: &'a dyn CredentialStore,
}

impl CredentialFiles<'_> {
    fn transaction_root(&self) -> PathBuf {
        self.home.join("data/credential-transactions")
    }
    fn transaction_dir(&self, journal: &Journal) -> PathBuf {
        self.transaction_root().join(&journal.transaction_id)
    }
    pub(crate) fn lock_path(&self, id: &str) -> Result<PathBuf> {
        let directory = self.credentials.account_lock_directory(self.home)?;
        Ok(directory.join(format!("{}.lock", digest(id.as_bytes()))))
    }

    fn pending_path(&self, id: &str) -> Result<PathBuf> {
        Ok(self.lock_path(id)?.with_extension("pending.json"))
    }
    fn released_marker_path(&self, journal: &Journal, entry: &Entry) -> Result<PathBuf> {
        // A configured home and the OS credential owner may be on different filesystems.
        // Rename within the marker's own directory; never move it into the home journal.
        Ok(self
            .pending_path(&entry.account_id)?
            .with_file_name(format!(
                ".released-{}-{}.json",
                journal.transaction_id, entry.digest,
            )))
    }
    pub(crate) fn ensure_credential_available(&self, id: &str) -> Result<()> {
        ensure_available(&self.pending_path(id)?)
    }
    pub(crate) fn lock_accounts(
        &self,
        ids: impl IntoIterator<Item = String>,
    ) -> Result<Vec<fs::File>> {
        let ids = ids.into_iter().collect::<BTreeSet<_>>();
        let mut locks = Vec::new();
        for id in ids {
            let path = self.lock_path(&id)?;
            fs::create_dir_all(path.parent().ok_or_else(recovery_required)?)?;
            let file = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(path)?;
            fs4::FileExt::try_lock(&file).map_err(|_| {
                PureError::ConfigError("account credential transaction is busy".into())
            })?;
            locks.push(file);
        }
        Ok(locks)
    }

    fn write_account(&self, id: &str, value: Option<&str>, strict: bool) -> Result<()> {
        match (value, strict) {
            (Some(value), true) => self.credentials.save_strict(id, value)?,
            (Some(value), false) => self.credentials.save(id, value)?,
            (None, true) => self.credentials.delete_strict(id)?,
            (None, false) => self.credentials.delete(id)?,
        }
        let read = if strict {
            self.credentials.load_strict(id)?
        } else {
            self.credentials.load(id)?
        };
        if read.as_deref() != value {
            return Err(recovery_required());
        }
        Ok(())
    }
    fn restore_api(&self, previous: &[(String, Option<String>, bool)]) -> Result<()> {
        for (id, value, strict) in previous.iter().rev() {
            self.write_account(id, value.as_deref(), *strict)?;
        }
        Ok(())
    }

    fn recoverable_commit(
        &self,
        changes: &[Change],
        original: Option<&[u8]>,
        candidate: &[u8],
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let journal = self.stage(changes, original, candidate)?;
        // Failure here can include a post-rename error. Leave the durable staged record;
        // recovery only cleans preparation and never replays old canonical credentials.
        self.prepare(&journal).map_err(|_| recovery_required())?;
        let mut prepared = journal.clone();
        prepared.phase = Phase::Prepared;
        self.write_journal(&prepared)
            .map_err(|_| recovery_required())?;
        let committed = (|| {
            for change in changes {
                self.write_account(&change.id, change.new.as_deref(), true)?;
            }
            replace(self.main_file, candidate)?;
            if file_bytes(self.main_file)?.as_deref() != Some(candidate) {
                return Err(recovery_required());
            }
            for change in changes {
                if self.credentials.load_strict(&change.id)? != change.new {
                    return Err(recovery_required());
                }
            }
            Ok(())
        })();
        if let Err(error) = committed {
            self.rollback(&prepared, replace)
                .map_err(|_| recovery_required())?;
            return Err(error);
        }
        let mut terminal = prepared;
        terminal.phase = Phase::Committed;
        // An error may follow the terminal rename; never roll back from an in-memory
        // Prepared phase after attempting to publish a terminal journal.
        self.write_journal(&terminal)
            .map_err(|_| recovery_required())?;
        self.cleanup(&terminal).map_err(|_| recovery_required())
    }

    fn stage(
        &self,
        changes: &[Change],
        original: Option<&[u8]>,
        candidate: &[u8],
    ) -> Result<Journal> {
        if file_bytes(self.main_file)?.as_deref() != original {
            return Err(recovery_required());
        }
        let mut journal = Journal {
            schema_version: 1,
            transaction_id: uuid::Uuid::new_v4().to_string(),
            owner: self.home.canonicalize()?,
            phase: Phase::Staged,
            original_hash: original.map(digest),
            candidate_hash: digest(candidate),
            entries: Vec::new(),
        };
        for change in changes {
            journal.entries.push(Entry {
                account_id: change.id.clone(),
                digest: digest(change.id.as_bytes()),
                old_hash: digest(snapshot(&change.old)?.as_bytes()),
                new_hash: digest(snapshot(&change.new)?.as_bytes()),
            });
        }
        let root = self.transaction_root();
        fs::create_dir_all(&root)?;
        let staging = tempfile::Builder::new()
            .prefix(".staging-")
            .tempdir_in(&root)?;
        if let Some(original) = original {
            atomic(&staging.path().join("original.toml"), original)?;
        }
        atomic(&staging.path().join("candidate.toml"), candidate)?;
        atomic(&staging.path().join("journal.json"), &encoded(&journal)?)?;
        let staging = staging.keep();
        pl_tool::workspace::move_owned_path(&staging, &self.transaction_dir(&journal))?;
        // The staged journal is already discoverable if any protected write fails.
        for (entry, change) in journal.entries.iter().zip(changes) {
            self.credentials
                .write_transaction(&alias(&journal, entry, "old"), &snapshot(&change.old)?)?;
            self.credentials
                .write_transaction(&alias(&journal, entry, "new"), &snapshot(&change.new)?)?;
        }
        Ok(journal)
    }
    fn write_journal(&self, journal: &Journal) -> Result<()> {
        self.write_journal_with(journal, &atomic)
    }
    fn write_journal_with(
        &self,
        journal: &Journal,
        write: &dyn Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        write(
            &self.transaction_dir(journal).join("journal.json"),
            &encoded(journal)?,
        )
    }
    fn prepare(&self, journal: &Journal) -> Result<()> {
        for entry in &journal.entries {
            self.read_snapshot(journal, entry, "old", false)?;
            self.read_snapshot(journal, entry, "new", false)?;
            let path = self.pending_path(&entry.account_id)?;
            ensure_available(&path)?;
            atomic(
                &path,
                &encoded(&Marker {
                    schema_version: 1,
                    transaction_id: journal.transaction_id.clone(),
                    owner: journal.owner.clone(),
                })?,
            )?;
        }
        Ok(())
    }

    fn recover_credentials_checked<E: From<PureError>>(
        &self,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
        cleanup_io: &CleanupIo<'_>,
        admit: impl Fn() -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let home = self.home;
        for relative in [
            "v2/credential-transactions",
            "studio/v2/credential-transactions",
        ] {
            let legacy = home.join(relative);
            match fs::symlink_metadata(&legacy) {
                Ok(meta) => {
                    pl_tool::workspace::path_safety::validate_path_for_write(home, &legacy)
                        .map_err(|_| recovery_required())?;
                    if !meta.is_dir()
                        || pl_tool::workspace::path_safety::is_link_or_reparse(&meta)
                        || fs::read_dir(&legacy)
                            .map_err(|_| recovery_required())?
                            .next()
                            .is_some()
                    {
                        return Err(recovery_required().into());
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(recovery_required().into()),
            }
        }
        let root = self.transaction_root();
        let directories = match fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(recovery_required().into()),
        };
        for directory in directories {
            let directory = directory.map_err(|_| recovery_required())?;
            let name = directory.file_name().to_string_lossy().into_owned();
            if name.starts_with(".staging-") {
                continue;
            } // No canonical alias was touched before publication.
            if uuid::Uuid::parse_str(&name).is_err()
                || !directory.file_type().map_err(PureError::from)?.is_dir()
            {
                return Err(recovery_required().into());
            }
            let bytes = file_bytes(&directory.path().join("journal.json"))?;
            let Some(bytes) = bytes else {
                if fs::read_dir(directory.path())
                    .map_err(PureError::from)?
                    .next()
                    .is_none()
                {
                    continue;
                }
                return Err(recovery_required().into());
            };
            let journal: Journal =
                serde_json::from_slice(&bytes).map_err(|_| recovery_required())?;
            if journal.schema_version != 1
                || journal.transaction_id != name
                || journal.owner != self.home.canonicalize().map_err(PureError::from)?
                || journal.entries.is_empty()
            {
                return Err(recovery_required().into());
            }
            let mut seen = BTreeSet::new();
            for entry in &journal.entries {
                if entry.digest != digest(entry.account_id.as_bytes())
                    || !seen.insert(&entry.account_id)
                {
                    return Err(recovery_required().into());
                }
            }
            let _locks =
                self.lock_accounts(journal.entries.iter().map(|entry| entry.account_id.clone()))?;
            admit()?;
            match journal.phase {
                Phase::Prepared => self.rollback(&journal, replace)?,
                Phase::Staged | Phase::Committed | Phase::RolledBack => {
                    self.cleanup_with_io(&journal, cleanup_io)?;
                }
            }
        }
        Ok(())
    }
    fn read_snapshot(
        &self,
        journal: &Journal,
        entry: &Entry,
        side: &str,
        optional: bool,
    ) -> Result<Option<String>> {
        let Some(payload) = self
            .credentials
            .read_transaction(&alias(journal, entry, side))?
        else {
            if optional {
                return Ok(None);
            }
            return Err(recovery_required());
        };
        let expected = if side == "old" {
            &entry.old_hash
        } else {
            &entry.new_hash
        };
        if &digest(payload.as_bytes()) != expected {
            return Err(recovery_required());
        }
        let decoded: ProtectedSnapshot =
            serde_json::from_str(&payload).map_err(|_| recovery_required())?;
        if decoded.schema_version != 1 {
            return Err(recovery_required());
        }
        Ok(Some(payload))
    }
    fn snapshot_value(
        &self,
        journal: &Journal,
        entry: &Entry,
        side: &str,
    ) -> Result<Option<String>> {
        let bytes = self
            .read_snapshot(journal, entry, side, false)?
            .ok_or_else(recovery_required)?;
        let decoded: ProtectedSnapshot =
            serde_json::from_str(&bytes).map_err(|_| recovery_required())?;
        Ok(decoded.payload)
    }
    fn owned_marker(&self, journal: &Journal, entry: &Entry) -> Result<bool> {
        let Some(bytes) = file_bytes(&self.pending_path(&entry.account_id)?)? else {
            return Ok(false);
        };
        let marker: Marker = serde_json::from_slice(&bytes).map_err(|_| recovery_required())?;
        Ok(marker
            == Marker {
                schema_version: 1,
                transaction_id: journal.transaction_id.clone(),
                owner: journal.owner.clone(),
            })
    }
    fn owned_release_receipt(&self, journal: &Journal, path: &Path) -> Result<bool> {
        let Some(bytes) = file_bytes(path)? else {
            return Ok(false);
        };
        let marker: Marker = serde_json::from_slice(&bytes).map_err(|_| recovery_required())?;
        if marker
            != (Marker {
                schema_version: 1,
                transaction_id: journal.transaction_id.clone(),
                owner: journal.owner.clone(),
            })
        {
            return Err(recovery_required());
        }
        Ok(true)
    }
    fn confirm_marker_release(
        &self,
        journal: &Journal,
        entry: &Entry,
        io: &CleanupIo<'_>,
    ) -> Result<()> {
        if self.owned_marker(journal, entry)? {
            return Err(recovery_required());
        }
        let receipt = self.released_marker_path(journal, entry)?;
        self.owned_release_receipt(journal, &receipt)?;
        // A missing pending path or visible receipt is not a directory-sync ACK. Rewriting
        // our own receipt with the platform atomic writer confirms the current directory
        // entries in the actual credential owner filesystem. This also covers home-local
        // receipts and interrupted cleanup after an earlier receipt was unlinked.
        (io.release_write)(
            &receipt,
            &encoded(&Marker {
                schema_version: 1,
                transaction_id: journal.transaction_id.clone(),
                owner: journal.owner.clone(),
            })?,
        )?;
        if self.owned_marker(journal, entry)? || !self.owned_release_receipt(journal, &receipt)? {
            return Err(recovery_required());
        }
        Ok(())
    }
    fn verified_file(
        &self,
        journal: &Journal,
        name: &str,
        expected: Option<&str>,
        optional: bool,
    ) -> Result<Option<Vec<u8>>> {
        let bytes = file_bytes(&self.transaction_dir(journal).join(name))?;
        match (&bytes, expected) {
            (Some(bytes), Some(expected)) if digest(bytes) == expected => Ok(Some(bytes.clone())),
            (None, _) if optional => Ok(None),
            (None, None) => Ok(None),
            _ => Err(recovery_required()),
        }
    }
    fn rollback(
        &self,
        journal: &Journal,
        replace: &impl Fn(&Path, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let original = self.verified_file(
            journal,
            "original.toml",
            journal.original_hash.as_deref(),
            false,
        )?;
        self.verified_file(
            journal,
            "candidate.toml",
            Some(&journal.candidate_hash),
            false,
        )?;
        let current = file_bytes(self.main_file)?;
        let hash = current.as_deref().map(digest);
        if hash != journal.original_hash && hash.as_deref() != Some(&journal.candidate_hash) {
            return Err(recovery_required());
        }
        let mut old = Vec::new();
        for entry in &journal.entries {
            if !self.owned_marker(journal, entry)? {
                return Err(recovery_required());
            }
            let previous = self.snapshot_value(journal, entry, "old")?;
            let candidate = self.snapshot_value(journal, entry, "new")?;
            let current = self.credentials.load_strict(&entry.account_id)?;
            if current != previous && current != candidate {
                return Err(recovery_required());
            }
            old.push((entry.account_id.clone(), previous));
        }
        for (id, value) in &old {
            self.write_account(id, value.as_deref(), true)?;
        }
        match original {
            Some(bytes) => replace(self.main_file, &bytes)?,
            None if current.is_some() => {
                pl_tool::workspace::move_owned_path(
                    self.main_file,
                    &self.transaction_dir(journal).join("retired-config.toml"),
                )?;
            }
            None => {}
        }
        if file_bytes(self.main_file)?.as_deref().map(digest) != journal.original_hash {
            return Err(recovery_required());
        }
        for (id, value) in old {
            if self.credentials.load_strict(&id)? != value {
                return Err(recovery_required());
            }
        }
        let mut terminal = journal.clone();
        terminal.phase = Phase::RolledBack;
        self.write_journal(&terminal)?;
        self.cleanup(&terminal)
    }
    fn cleanup(&self, journal: &Journal) -> Result<()> {
        self.cleanup_with_io(journal, &CleanupIo::platform())
    }
    fn cleanup_with_io(&self, journal: &Journal, io: &CleanupIo<'_>) -> Result<()> {
        // Validate all of our own material before removing anything. Terminal cleanup never
        // inspects/replays canonical values: legitimate later refreshes/R2 remain untouched.
        let directory = self.transaction_dir(journal);
        let mut allowed = BTreeSet::from([
            "journal.json".to_owned(),
            "original.toml".into(),
            "candidate.toml".into(),
            "retired-config.toml".into(),
        ]);
        for entry in &journal.entries {
            allowed.insert(format!("released-{}.json", entry.digest));
        }
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            if !entry.file_type()?.is_file()
                || !allowed.contains(&entry.file_name().to_string_lossy().into_owned())
            {
                return Err(recovery_required());
            }
        }
        self.verified_file(
            journal,
            "original.toml",
            journal.original_hash.as_deref(),
            true,
        )?;
        self.verified_file(
            journal,
            "candidate.toml",
            Some(&journal.candidate_hash),
            true,
        )?;
        self.verified_file(
            journal,
            "retired-config.toml",
            Some(&journal.candidate_hash),
            true,
        )?;
        for entry in &journal.entries {
            for side in ["old", "new"] {
                self.read_snapshot(journal, entry, side, true)?;
            }
            // Also finish already-owned home-local receipts from an interrupted R2 cleanup.
            for released in [
                directory.join(format!("released-{}.json", entry.digest)),
                self.released_marker_path(journal, entry)?,
            ] {
                self.owned_release_receipt(journal, &released)?;
            }
        }
        if matches!(journal.phase, Phase::Committed | Phase::RolledBack) {
            // A terminal rename can have become visible before directory sync failed.
            // Re-observation is not a durability acknowledgement. Confirm the unchanged
            // terminal record with the platform's durable atomic writer BEFORE any release.
            let path = directory.join("journal.json");
            let visible = file_bytes(&path)?.ok_or_else(recovery_required)?;
            let visible: Journal =
                serde_json::from_slice(&visible).map_err(|_| recovery_required())?;
            if encoded(&visible)? != encoded(journal)? {
                return Err(recovery_required());
            }
            self.write_journal_with(journal, io.journal_write)?;
        }
        for entry in &journal.entries {
            if self.owned_marker(journal, entry)? {
                (io.marker_move)(
                    &self.pending_path(&entry.account_id)?,
                    &self.released_marker_path(journal, entry)?,
                )?;
            }
        }
        // This is a transaction-wide barrier, not a per-entry deletion condition. No secret
        // snapshot or journal is destroyed until EVERY released marker directory is durable,
        // including reentry after rename succeeded but its parent-directory sync failed.
        for entry in &journal.entries {
            self.confirm_marker_release(journal, entry, io)?;
        }
        for entry in &journal.entries {
            for side in ["old", "new"] {
                self.credentials
                    .delete_transaction(&alias(journal, entry, side))?;
            }
            let released = self.released_marker_path(journal, entry)?;
            if self.owned_release_receipt(journal, &released)? {
                fs::remove_file(released)?;
            }
        }
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            if entry.file_name() != "journal.json" {
                fs::remove_file(entry.path())?;
            }
        }
        fs::remove_file(directory.join("journal.json"))?;
        fs::remove_dir(directory)?;
        Ok(())
    }
}

pub(crate) fn ensure_available(path: &Path) -> Result<()> {
    if file_bytes(path)?.is_some() {
        return Err(recovery_required());
    }
    Ok(())
}

/// Exclusive startup maintenance has validated both documents and recovered any prior
/// credential journal. The migration crate owns historical decoding; this boundary only
/// owns the canonical compare, protected IO and durable file/credential transaction.
#[cfg(feature = "config-document-migration")]
pub fn commit_credential_schema_upgrade<'a>(
    paths: &crate::store::ConfigPaths,
    credentials: &dyn CredentialStore,
    original: &[u8],
    candidate: &[u8],
    accounts: impl IntoIterator<Item = &'a str>,
    migrate: impl Fn(&str, Option<&str>) -> Result<Option<String>>,
    replace: &dyn Fn(&Path, &[u8]) -> Result<()>,
) -> Result<()> {
    paths.ensure_user_configuration()?;
    let files = CredentialFiles {
        home: paths.config_dir(),
        main_file: paths.config_file(),
        credentials,
    };
    let ids: BTreeSet<_> = accounts.into_iter().collect();
    let _locks = files.lock_accounts(ids.iter().map(ToString::to_string))?;
    if file_bytes(files.main_file)?.as_deref() != Some(original) {
        return Err(recovery_required());
    }
    let mut changes = Vec::new();
    for id in ids {
        files.ensure_credential_available(id)?;
        let old = credentials.load_strict(id)?;
        let new = migrate(id, old.as_deref())?;
        if let Some(payload) = &new {
            let record: ChatGptCredentialRecord =
                serde_json::from_str(payload).map_err(|_| stale())?;
            Binding::oauth(&record)?;
        }
        if old != new {
            changes.push(Change {
                id: id.into(),
                old,
                new,
                strict: true,
            });
        }
    }
    if changes.is_empty() {
        replace(files.main_file, candidate)
    } else {
        files.recoverable_commit(&changes, Some(original), candidate, &replace)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        credential::MemoryCredentialStore,
        ports::{AgentDefinitionCatalog, BuiltinChildAgent},
    };
    use pl_model::config::{AccountAuthenticationMethod, AccountId};
    use pl_model_auth::chatgpt::{ChatGptAccountInfo, ChatGptCredentialRecord};
    use std::{collections::BTreeSet, path::Path, sync::Arc};

    struct EmptyAgents;

    impl AgentDefinitionCatalog for EmptyAgents {
        fn validate_startup_entries(&self) -> anyhow::Result<()> {
            Ok(())
        }

        fn child_ids(&self) -> Result<BTreeSet<String>> {
            Ok(BTreeSet::new())
        }

        fn children(&self) -> Result<Vec<BuiltinChildAgent>> {
            Ok(Vec::new())
        }

        fn child(&self, _agent_id: &str) -> Result<Option<BuiltinChildAgent>> {
            Ok(None)
        }

        fn is_root_definition_id(&self, _agent_id: &str) -> bool {
            false
        }
    }

    fn recovery_allowed(_path: &Path) -> Result<()> {
        Ok(())
    }

    fn record(generation: &str) -> ChatGptCredentialRecord {
        ChatGptCredentialRecord {
            schema_version: 2,
            credential_generation: generation.into(),
            issued_client_id: "synthetic-oauth-client".into(),
            account: Some(ChatGptAccountInfo {
                issuer: "https://auth.openai.com".into(),
                subject: "synthetic-oauth-subject".into(),
                issued_client_id: "synthetic-oauth-client".into(),
                email: None,
                granted_scopes: vec!["chatgpt.tokens.use.direct".into()],
            }),
            state: pl_model_auth::chatgpt::ChatGptCredentialState::Connected,
            ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
            access_token: Some(format!("synthetic-access-{generation}")),
            refresh_token: Some(format!("synthetic-refresh-{generation}")),
            id_token: Some(format!("synthetic-id-{generation}")),
            expires_at: Some(4_102_444_800),
            earliest_refresh_at: None,
            refresh_in_flight: false,
        }
    }

    fn owner(home: &Path, credentials: Arc<dyn CredentialStore>) -> CredentialDocument {
        CredentialDocument::new(
            home.to_path_buf(),
            true,
            credentials,
            Arc::new(EmptyAgents),
            recovery_allowed,
        )
    }

    fn persisted_config(generation: &str) -> Vec<u8> {
        let record = record(generation);
        let mut config = StudioConfig::default_config().expect("default config");
        let mut account = pl_model::config::builtin_account_catalog()
            .expect("builtin account catalog")
            .templates
            .into_iter()
            .find(|entry| entry.id.as_str() == "openai")
            .expect("OpenAI account template")
            .account;
        account.authentication = AccountAuthenticationMethod::ChatGpt;
        account.chatgpt_account = record.account.clone();
        account.chatgpt_credentials = Some(record);
        account.bearer_token = None;
        account.bearer_token_env = None;
        config
            .models
            .accounts
            .insert(AccountId::new("prepared-recovery-test").unwrap(), account);
        serialize_persisted_config(&config)
            .expect("serialize persisted config")
            .into_bytes()
    }

    #[test]
    fn pending_registration_survives_reopen_without_replacing_active_credential() {
        let home = tempfile::tempdir().unwrap();
        let credentials = Arc::new(MemoryCredentialStore::default());
        let first = owner(home.path(), credentials.clone());
        let id = "same-account";
        let active = serde_json::to_string(&record("active-generation")).unwrap();
        credentials.save_strict(id, &active).unwrap();
        let host = first.chatgpt_host_id().unwrap();
        let pending =
            ChatGptCredentialRecord::pending("new-issued-client".into(), host.clone()).unwrap();
        first
            .save_chatgpt_pending_registration(id, &pending)
            .unwrap();

        let reopened = owner(home.path(), credentials.clone());
        assert_eq!(reopened.chatgpt_host_id().unwrap(), host);
        assert_eq!(
            reopened.load_chatgpt_pending_registration(id).unwrap(),
            Some(pending.clone())
        );
        assert_eq!(
            credentials.load_strict(id).unwrap().as_deref(),
            Some(active.as_str())
        );
        assert!(
            reopened
                .discard_chatgpt_pending_registration(id, "stale-generation")
                .is_err()
        );
        reopened
            .discard_chatgpt_pending_registration(id, &pending.credential_generation)
            .unwrap();
        assert!(
            reopened
                .load_chatgpt_pending_registration(id)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            credentials.load_strict(id).unwrap().as_deref(),
            Some(active.as_str())
        );
    }

    #[test]
    fn legacy_client_id_cannot_be_saved_or_loaded_as_pending_registration() {
        let home = tempfile::tempdir().unwrap();
        let credentials = Arc::new(MemoryCredentialStore::default());
        let owner = owner(home.path(), credentials.clone());
        let id = "pending-legacy";
        let alias = format!("chatgpt-pending:{}", digest(id.as_bytes()));
        let host = owner.chatgpt_host_id().unwrap();
        let legacy = "app_EMoamEEZ73f0CkXaXp7hrann";
        assert!(ChatGptCredentialRecord::pending(legacy.into(), host.clone()).is_err());
        let mut pending = ChatGptCredentialRecord::pending("issued-client".into(), host).unwrap();
        pending.issued_client_id = legacy.into();
        assert!(
            owner
                .save_chatgpt_pending_registration(id, &pending)
                .is_err()
        );
        assert!(credentials.read_transaction(&alias).unwrap().is_none());

        credentials
            .write_transaction(&alias, &serde_json::to_string(&pending).unwrap())
            .unwrap();
        assert!(owner.load_chatgpt_pending_registration(id).is_err());
        assert!(credentials.load_strict(id).unwrap().is_none());
    }

    #[test]
    fn reopening_a_signing_out_account_cannot_publish_a_session_or_claim_remote_success() {
        use pl_model_auth::chatgpt::ChatGptSignOut;

        let home = tempfile::tempdir().unwrap();
        let credentials = Arc::new(MemoryCredentialStore::default());
        let id = "prepared-recovery-test";
        let key = AccountId::new(id).unwrap();
        let mut pending = record("same-generation");
        pending.state = ChatGptCredentialState::SigningOut;
        let bytes = persisted_config("same-generation");
        let parse = || {
            parse_current_config(std::str::from_utf8(&bytes).unwrap(), || {
                Ok(Default::default())
            })
            .unwrap()
        };
        let payload = serde_json::to_string(&pending).unwrap();
        credentials.save_strict(id, &payload).unwrap();

        let reader = CredentialDocument::new(
            home.path().to_owned(),
            false,
            credentials.clone(),
            Arc::new(EmptyAgents),
            recovery_allowed,
        );
        let mut read_only = parse();
        reader.hydrate_credentials(&mut read_only).unwrap();
        assert!(reader.chatgpt_login_state(id, "same-generation").is_err());
        let account = &read_only.models.accounts[&key];
        let projection = account.chatgpt_credentials.as_ref().unwrap();
        assert_eq!(projection.state, ChatGptCredentialState::SigningOut);
        assert!(projection.access_token.is_none());
        assert!(projection.refresh_token.is_none());
        assert!(projection.id_token.is_none());
        assert!(account.chatgpt_session.is_none());
        assert_eq!(credentials.load_strict(id).unwrap(), Some(payload));

        let mut writable = parse();
        let reopened = owner(home.path(), credentials.clone());
        reopened.hydrate_credentials(&mut writable).unwrap();
        assert_eq!(
            reopened
                .chatgpt_login_state(id, "same-generation")
                .unwrap()
                .sign_out_result(),
            Some(ChatGptSignOut::LocalOnly)
        );
        let saved: ChatGptCredentialRecord =
            serde_json::from_str(&credentials.load_strict(id).unwrap().unwrap()).unwrap();
        assert_eq!(
            saved.state.sign_out_result(),
            Some(ChatGptSignOut::LocalOnly)
        );
        assert_eq!(saved.credential_generation, pending.credential_generation);
        assert_eq!(saved.issued_client_id, pending.issued_client_id);
        assert_eq!(saved.ext_agent_host_id, pending.ext_agent_host_id);
        assert!(saved.access_token.is_none());
        assert!(saved.refresh_token.is_none());
        assert!(saved.id_token.is_none());
        let account = &writable.models.accounts[&key];
        assert_eq!(account.chatgpt_credentials.as_ref(), Some(&saved));
        assert!(account.chatgpt_session.is_none());
        assert!(pl_model::protocol::discovery::ModelCatalogQuery::for_account(account).is_err());

        // A completed and recorded confirmation is authoritative, even after a reopen.
        let confirmed = ChatGptCredentialRecord {
            state: ChatGptCredentialState::SignedOutRemoteConfirmed,
            ..saved
        };
        credentials
            .save_strict(id, &serde_json::to_string(&confirmed).unwrap())
            .unwrap();
        let mut writable = parse();
        reopened.hydrate_credentials(&mut writable).unwrap();
        assert_eq!(
            writable.models.accounts[&key].chatgpt_credentials,
            Some(confirmed)
        );
    }

    #[test]
    fn a_pending_sign_out_cannot_be_discarded_by_account_replacement_or_deletion() {
        let home = tempfile::tempdir().unwrap();
        let credentials = Arc::new(MemoryCredentialStore::default());
        let owner = owner(home.path(), credentials.clone());
        let id = "prepared-recovery-test";
        let key = AccountId::new(id).unwrap();
        let bytes = persisted_config("same-generation");
        atomic(&owner.main_file, &bytes).unwrap();
        let mut baseline = parse_current_config(std::str::from_utf8(&bytes).unwrap(), || {
            Ok(Default::default())
        })
        .unwrap();
        let record = record("same-generation");
        baseline
            .models
            .accounts
            .get_mut(&key)
            .unwrap()
            .chatgpt_credentials = Some(record.clone());
        let marked = ChatGptCredentialRecord {
            state: ChatGptCredentialState::SigningOut,
            ..record
        };
        let payload = serde_json::to_string(&marked).unwrap();
        credentials.save_strict(id, &payload).unwrap();

        let mut replaced = baseline.clone();
        replaced
            .models
            .accounts
            .get_mut(&key)
            .unwrap()
            .chatgpt_credentials
            .as_mut()
            .unwrap()
            .credential_generation = "fresh-login".into();
        let mut deleted = baseline.clone();
        deleted.models.accounts.remove(&key);
        let intent = CredentialIntents::for_account(
            id,
            &AccountAuthenticationIntent::ChatGpt {
                login_id: "login".into(),
                editor_id: "editor".into(),
            },
        );
        for candidate in [replaced, deleted] {
            let error = owner.commit(&baseline, &candidate, &intent).unwrap_err();
            assert!(
                error.to_string().contains("ChatGPT sign-out is unfinished"),
                "{error}"
            );
            assert_eq!(
                credentials.load_strict(id).unwrap().as_deref(),
                Some(payload.as_str())
            );
            assert_eq!(file_bytes(&owner.main_file).unwrap().unwrap(), bytes);
        }
    }

    #[test]
    fn even_an_explicit_login_cannot_replace_a_changed_credential_binding() {
        let home = tempfile::tempdir().unwrap();
        let credentials = Arc::new(MemoryCredentialStore::default());
        let owner = owner(home.path(), credentials.clone());
        let id = "prepared-recovery-test";
        let original = persisted_config("observed");
        atomic(&owner.main_file, &original).unwrap();
        let mut baseline = parse_current_config(std::str::from_utf8(&original).unwrap(), || {
            Ok(Default::default())
        })
        .unwrap();
        let key = AccountId::new(id).unwrap();
        baseline
            .models
            .accounts
            .get_mut(&key)
            .unwrap()
            .chatgpt_credentials = Some(record("observed"));
        let mut candidate = baseline.clone();
        candidate
            .models
            .accounts
            .get_mut(&key)
            .unwrap()
            .chatgpt_credentials = Some(record("new-login"));
        let later = serde_json::to_string(&record("other-owner")).unwrap();
        credentials.save_strict(id, &later).unwrap();
        let intent = CredentialIntents::for_account(
            id,
            &AccountAuthenticationIntent::ChatGpt {
                login_id: "login".into(),
                editor_id: "editor".into(),
            },
        );
        assert!(owner.commit(&baseline, &candidate, &intent).is_err());
        assert_eq!(file_bytes(&owner.main_file).unwrap().unwrap(), original);
        assert_eq!(credentials.load_strict(id).unwrap(), Some(later));
    }

    #[test]
    fn retaining_authentication_does_not_resurrect_a_signed_out_session() {
        let home = tempfile::tempdir().unwrap();
        let credentials = Arc::new(MemoryCredentialStore::default());
        let owner = owner(home.path(), credentials.clone());
        let id = "prepared-recovery-test";
        let key = AccountId::new(id).unwrap();
        let original = persisted_config("same-generation");
        atomic(&owner.main_file, &original).unwrap();
        let mut desired = parse_current_config(std::str::from_utf8(&original).unwrap(), || {
            Ok(Default::default())
        })
        .unwrap();
        let connected = record("same-generation");
        credentials
            .save_strict(id, &serde_json::to_string(&connected).unwrap())
            .unwrap();
        owner.hydrate_credentials(&mut desired).unwrap();

        let signed_out = ChatGptCredentialRecord {
            state: pl_model_auth::chatgpt::ChatGptCredentialState::SignedOut,
            access_token: None,
            refresh_token: None,
            id_token: None,
            expires_at: None,
            ..connected
        };
        let payload = serde_json::to_string(&signed_out).unwrap();
        credentials.save_strict(id, &payload).unwrap();
        let mut edited = desired.clone();
        edited.models.accounts.get_mut(&key).unwrap().name = "Renamed".into();
        owner
            .commit(&desired, &edited, &CredentialIntents::default())
            .unwrap();
        assert_eq!(credentials.load_strict(id).unwrap(), Some(payload));
        owner.hydrate_credentials(&mut edited).unwrap();
        assert_eq!(
            edited.models.accounts[&key].chatgpt_credentials,
            Some(signed_out)
        );
        assert!(
            pl_model::protocol::discovery::ModelCatalogQuery::for_account(
                &edited.models.accounts[&key]
            )
            .is_err()
        );
    }

    #[test]
    fn prepared_recovery_rolls_back_both_resources_and_rejects_external_conflicts() {
        const ACCOUNT_ID: &str = "prepared-recovery-test";

        let home = tempfile::tempdir().expect("temporary config home");
        let credentials = Arc::new(MemoryCredentialStore::default());
        let old = record("synthetic-old-generation");
        let old_payload = serde_json::to_string(&old).expect("serialize old OAuth record");
        credentials
            .save_strict(ACCOUNT_ID, &old_payload)
            .expect("seed old OAuth credential");
        let original_config = persisted_config("synthetic-old-generation");
        let candidate_config = persisted_config("synthetic-new-generation");
        let first_owner = owner(home.path(), credentials.clone());
        atomic(&first_owner.main_file, &original_config).expect("write original config");

        let changes = [Change {
            id: ACCOUNT_ID.into(),
            old: Some(old_payload),
            new: Some(
                serde_json::to_string(&record("synthetic-new-generation"))
                    .expect("serialize candidate OAuth record"),
            ),
            strict: true,
        }];
        let mut journal = first_owner
            .files()
            .stage(&changes, Some(&original_config), &candidate_config)
            .expect("stage credential transaction");
        first_owner
            .files()
            .prepare(&journal)
            .expect("prepare credential transaction");
        journal.phase = Phase::Prepared;
        first_owner
            .files()
            .write_journal(&journal)
            .expect("persist prepared transaction phase");
        first_owner
            .files()
            .write_account(ACCOUNT_ID, changes[0].new.as_deref(), true)
            .expect("write candidate OAuth credential");
        atomic(&first_owner.main_file, &candidate_config).expect("write candidate config");
        assert_eq!(
            credentials
                .load_strict(ACCOUNT_ID)
                .unwrap()
                .and_then(|payload| serde_json::from_str::<ChatGptCredentialRecord>(&payload).ok())
                .map(|record| record.credential_generation),
            Some("synthetic-new-generation".into()),
            "the failure case must start after the candidate OAuth record was installed"
        );

        let external_config =
            [candidate_config.as_slice(), b"\n# external modification\n"].concat();
        atomic(&first_owner.main_file, &external_config).expect("write external config change");
        let recovery_owner = owner(home.path(), credentials.clone());
        assert!(
            recovery_owner.recover_credentials().is_err(),
            "recovery must reject a config document changed by an external writer"
        );
        let retained: ChatGptCredentialRecord = serde_json::from_str(
            &credentials
                .load_strict(ACCOUNT_ID)
                .unwrap()
                .expect("candidate OAuth credential remains"),
        )
        .expect("parse retained candidate OAuth credential");
        assert_eq!(retained.credential_generation, "synthetic-new-generation");
        assert!(
            recovery_owner
                .files()
                .pending_path(ACCOUNT_ID)
                .unwrap()
                .exists()
        );
        assert_eq!(
            fs::read(&recovery_owner.main_file).unwrap(),
            external_config,
            "a conflicting external document must not be overwritten"
        );

        atomic(&recovery_owner.main_file, &candidate_config)
            .expect("restore the transaction's candidate document");
        let reopened_owner = owner(home.path(), credentials.clone());
        reopened_owner
            .recover_credentials()
            .expect("recover the prepared transaction");
        let rolled_back: ChatGptCredentialRecord = serde_json::from_str(
            &credentials
                .load_strict(ACCOUNT_ID)
                .unwrap()
                .expect("restored old OAuth credential"),
        )
        .expect("parse restored OAuth credential");
        assert_eq!(
            rolled_back.credential_generation,
            "synthetic-old-generation"
        );
        assert_eq!(
            fs::read(&reopened_owner.main_file).unwrap(),
            original_config
        );
        assert!(
            !reopened_owner
                .files()
                .pending_path(ACCOUNT_ID)
                .unwrap()
                .exists()
        );
    }

    #[test]
    fn chatgpt_protected_store_lock_identity_is_shared_across_configuration_homes() {
        use crate::credential::SystemCredentialStore;
        let home = tempfile::tempdir().unwrap();
        let first_paths = home.path().join("first");
        let second_paths = home.path().join("second");
        let system = Arc::new(SystemCredentialStore::default());
        let first = owner(&first_paths, system.clone());
        let second = owner(&second_paths, system);
        let first_lock = first.files().lock_path("same-protected-account").unwrap();
        let second_lock = second.files().lock_path("same-protected-account").unwrap();
        assert_eq!(first_lock, second_lock);
        assert!(
            first_lock.starts_with(
                dirs::data_local_dir()
                    .unwrap()
                    .join("anywork/credential-locks")
            )
        );
        assert!(!first_lock.starts_with(home.path()));
        assert_ne!(
            first_lock,
            second
                .files()
                .lock_path("another-protected-account")
                .unwrap()
        );
        // No system keyring IO or writes to the real user data root. The isolated protected
        // store follows the same owner-level namespace and proves actual file-lock exclusion.
        let memory = Arc::new(MemoryCredentialStore::default());
        let first = owner(&first_paths, memory.clone());
        let second = owner(&second_paths, memory);
        let first_path = first.files().lock_path("same-protected-account").unwrap();
        let second_path = second.files().lock_path("same-protected-account").unwrap();
        assert_eq!(first_path, second_path);
        std::fs::create_dir_all(first_path.parent().unwrap()).unwrap();
        let open = |path| {
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(path)
                .unwrap()
        };
        let first = open(&first_path);
        let second = open(&second_path);
        fs4::FileExt::try_lock(&first).unwrap();
        assert!(matches!(
            fs4::FileExt::try_lock(&second),
            Err(fs4::TryLockError::WouldBlock)
        ));
        drop(first);
        fs4::FileExt::try_lock(&second).unwrap();
    }

    #[test]
    fn chatgpt_host_identity_is_stable_protected_and_invalid_data_is_not_replaced() {
        let home = tempfile::tempdir().unwrap();
        let store = owner(home.path(), Arc::new(MemoryCredentialStore::default()));
        let first = store.chatgpt_host_id().unwrap();
        assert!(uuid::Uuid::parse_str(first.strip_prefix("urn:uuid:").unwrap()).is_ok());
        let restarted = owner(home.path(), Arc::new(MemoryCredentialStore::default()));
        assert_eq!(restarted.chatgpt_host_id().unwrap(), first);
        let file = home.path().join("data/chatgpt-host.toml");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let malformed = "schema_version = 1\next_agent_host_id = 'urn:uuid:not-a-uuid'\n";
        std::fs::write(&file, malformed).unwrap();
        assert!(restarted.chatgpt_host_id().is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), malformed);
    }
}
