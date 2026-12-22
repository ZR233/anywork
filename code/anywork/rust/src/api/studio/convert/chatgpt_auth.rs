use crate::api::studio::types::*;
use pl_studio_runtime as p;

pub(crate) fn bridge_chatgpt_login_reply(
    value: p::ChatGptLoginCommandReply,
) -> BridgeChatGptLoginCommandReply {
    BridgeChatGptLoginCommandReply {
        stamp: BridgeResourceStamp {
            resource_key: value.stamp.resource_key,
            owner_epoch: value.stamp.owner_epoch,
            revision: value.stamp.revision,
        },
        snapshot: bridge_chatgpt_login_snapshot(value.snapshot),
    }
}

impl From<p::AccountAuthenticationMethod> for BridgeAccountAuthenticationMethod {
    fn from(value: p::AccountAuthenticationMethod) -> Self {
        match value {
            p::AccountAuthenticationMethod::ApiKey => Self::ApiKey,
            p::AccountAuthenticationMethod::ChatGpt => Self::ChatGpt,
        }
    }
}

impl From<BridgeAccountAuthenticationIntent> for p::AccountAuthenticationIntent {
    fn from(value: BridgeAccountAuthenticationIntent) -> Self {
        match value {
            BridgeAccountAuthenticationIntent::Keep => Self::Keep,
            BridgeAccountAuthenticationIntent::ApiKey => Self::ApiKey,
            BridgeAccountAuthenticationIntent::ChatGpt {
                login_id,
                editor_id,
            } => Self::ChatGpt {
                login_id,
                editor_id,
            },
        }
    }
}

impl From<p::ChatGptAccountInfo> for BridgeChatGptAccountInfo {
    fn from(value: p::ChatGptAccountInfo) -> Self {
        Self {
            issuer: value.issuer,
            subject: value.subject,
            issued_client_id: value.issued_client_id,
            email: value.email,
            granted_scopes: value.granted_scopes,
        }
    }
}

pub(crate) fn bridge_chatgpt_login_snapshot(
    value: p::ChatGptLoginSnapshot,
) -> BridgeChatGptLoginSnapshot {
    BridgeChatGptLoginSnapshot {
        login_id: value.login_id,
        editor_id: value.editor_id,
        account_id: value.account_id,
        revision: value.revision,
        phase: match value.phase {
            p::ChatGptLoginPhase::Preparing => BridgeChatGptLoginPhase::Preparing,
            p::ChatGptLoginPhase::AwaitingBrowser => BridgeChatGptLoginPhase::AwaitingBrowser,
            p::ChatGptLoginPhase::ExchangingCode => BridgeChatGptLoginPhase::ExchangingCode,
            p::ChatGptLoginPhase::Succeeded => BridgeChatGptLoginPhase::Succeeded,
            p::ChatGptLoginPhase::Cancelled => BridgeChatGptLoginPhase::Cancelled,
            p::ChatGptLoginPhase::Failed => BridgeChatGptLoginPhase::Failed,
        },
        pending_issued_client_id: value.pending_issued_client_id,
        expires_at: value.expires_at,
        account: value.account.map(Into::into),
        failure: value.failure.map(|failure| BridgeChatGptLoginFailure {
            code: match failure.code {
                p::ChatGptLoginFailureCode::Network => BridgeChatGptLoginFailureCode::Network,
                p::ChatGptLoginFailureCode::AuthorizationDenied => {
                    BridgeChatGptLoginFailureCode::AuthorizationDenied
                }
                p::ChatGptLoginFailureCode::InvalidCallback => {
                    BridgeChatGptLoginFailureCode::InvalidCallback
                }
                p::ChatGptLoginFailureCode::InvalidIdentity => {
                    BridgeChatGptLoginFailureCode::InvalidIdentity
                }
                p::ChatGptLoginFailureCode::InvalidClient => {
                    BridgeChatGptLoginFailureCode::InvalidClient
                }
                p::ChatGptLoginFailureCode::BrowserUnavailable => {
                    BridgeChatGptLoginFailureCode::BrowserUnavailable
                }
                p::ChatGptLoginFailureCode::Expired => BridgeChatGptLoginFailureCode::Expired,
                p::ChatGptLoginFailureCode::Storage => BridgeChatGptLoginFailureCode::Storage,
                p::ChatGptLoginFailureCode::TaskFailed => BridgeChatGptLoginFailureCode::TaskFailed,
            },
            retryable: failure.retryable,
        }),
    }
}

impl From<p::ChatGptConnectionState> for BridgeChatGptConnectionState {
    fn from(state: p::ChatGptConnectionState) -> Self {
        use p::ChatGptConnectionState as State;
        match state {
            State::Unregistered => Self::Unregistered,
            State::PendingVerification => Self::PendingVerification,
            State::ConnectedWithoutSubscription => Self::ConnectedWithoutSubscription,
            State::ConnectedWithSubscription => Self::ConnectedWithSubscription,
            State::ReauthorizationRequired => Self::ReauthorizationRequired,
            State::SignedOut => Self::SignedOut,
            State::NeedsMigration => Self::NeedsMigration,
        }
    }
}

impl From<p::ChatGptSignOutResult> for BridgeChatGptSignOutResult {
    fn from(result: p::ChatGptSignOutResult) -> Self {
        match result {
            p::ChatGptSignOutResult::RemoteConfirmed => Self::RemoteConfirmed,
            p::ChatGptSignOutResult::LocalOnly => Self::LocalOnly,
        }
    }
}
