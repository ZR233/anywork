//! Native OpenAI authentication. OAuth credentials never cross this boundary.

use serde::{Deserialize, Serialize};

use crate::ChatGptAccountInfo;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AccountAuthenticationIntent {
    #[default]
    Keep,
    ApiKey,
    ChatGpt {
        login_id: String,
        editor_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartChatGptLoginRequest {
    /// Stable idempotency identity allocated before dispatch.
    pub login_id: String,
    pub editor_id: String,
    /// The editor allocates the stable account ID before creating an account.
    pub account_id: String,
    /// Explicit workspace rebind for a migrated connection; never inferred from the old identity.
    #[serde(default)]
    pub confirm_legacy_rebind: bool,
    /// Explicitly request consent when enabling a previously declined permission.
    #[serde(default)]
    pub request_plan_consent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CancelChatGptLoginRequest {
    pub login_id: String,
    pub editor_id: String,
    pub account_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatGptLoginPhase {
    Preparing,
    AwaitingBrowser,
    ExchangingCode,
    Succeeded,
    Cancelled,
    Failed,
}

impl ChatGptLoginPhase {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Cancelled | Self::Failed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatGptLoginFailureCode {
    Network,
    AuthorizationDenied,
    InvalidCallback,
    InvalidIdentity,
    InvalidClient,
    BrowserUnavailable,
    Expired,
    Storage,
    TaskFailed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatGptLoginFailure {
    pub code: ChatGptLoginFailureCode,
    pub retryable: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatGptLoginSnapshot {
    pub login_id: String,
    pub editor_id: String,
    pub account_id: String,
    pub revision: u64,
    pub phase: ChatGptLoginPhase,
    /// Unverified registration, not the active account identity.
    pub pending_issued_client_id: Option<String>,
    pub expires_at: Option<i64>,
    pub account: Option<ChatGptAccountInfo>,
    pub failure: Option<ChatGptLoginFailure>,
}

/// Command and observation deliveries use the same owner clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatGptLoginCommandReply {
    pub stamp: super::ResourceStamp,
    pub snapshot: ChatGptLoginSnapshot,
}

impl std::fmt::Debug for ChatGptLoginSnapshot {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChatGptLoginSnapshot")
            .field("login_id", &self.login_id)
            .field("phase", &self.phase)
            .field("revision", &self.revision)
            .field("failure", &self.failure)
            .finish_non_exhaustive()
    }
}

/// Derived from the protected registration and session; not configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatGptConnectionState {
    Unregistered,
    PendingVerification,
    ConnectedWithoutSubscription,
    ConnectedWithSubscription,
    ReauthorizationRequired,
    SignedOut,
    NeedsMigration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatGptSignOutResult {
    RemoteConfirmed,
    /// Local credentials are gone. Ask the user to disconnect in ChatGPT settings.
    LocalOnly,
}
