//! 已验证的账号身份；不包含凭据。
use serde::{Deserialize, Serialize};

/// Public, validated registration metadata, never a token or a billing guarantee.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatGptAccountInfo {
    pub issuer: String,
    pub subject: String,
    pub issued_client_id: String,
    pub email: Option<String>,
    pub granted_scopes: Vec<String>,
}

impl ChatGptAccountInfo {
    /// This is an OAuth grant, not a subscription or billing guarantee.
    pub fn plan_usage_enabled(&self) -> bool {
        self.granted_scopes
            .iter()
            .any(|scope| scope == super::DIRECT_SCOPE)
    }

    pub(super) fn same_registration(&self, other: &Self) -> bool {
        self.issuer == other.issuer
            && self.subject == other.subject
            && self.issued_client_id == other.issued_client_id
    }
}
