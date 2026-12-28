use crate::api::studio::types::{
    BridgeAccountQuotaRestriction, BridgeAccountQuotaRestrictionReason,
};
use pl_studio_runtime as p;

pub(crate) fn bridge_quota_restrictions(
    restrictions: Vec<p::AccountQuotaRestriction>,
) -> Vec<BridgeAccountQuotaRestriction> {
    restrictions
        .into_iter()
        .map(bridge_quota_restriction)
        .collect()
}

pub(crate) fn bridge_quota_restriction(
    restriction: p::AccountQuotaRestriction,
) -> BridgeAccountQuotaRestriction {
    BridgeAccountQuotaRestriction {
        reason: match restriction.reason {
            p::AccountQuotaRestrictionReason::Exhausted => {
                BridgeAccountQuotaRestrictionReason::Exhausted
            }
            p::AccountQuotaRestrictionReason::Expired => {
                BridgeAccountQuotaRestrictionReason::Expired
            }
            p::AccountQuotaRestrictionReason::InsufficientBalance => {
                BridgeAccountQuotaRestrictionReason::InsufficientBalance
            }
        },
        model_id: restriction.model_id,
        next_check_at: restriction.next_check_at,
        pending_verification: restriction.pending_verification,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::studio::types::{
        BridgeAcpAuthAccount, BridgeAcpAuthState, BridgeAcpConnectionState,
    };
    use serde_json::json;

    #[test]
    fn quota_restriction_serde_enforces_camel_case_and_rejects_invalid_shapes() {
        let round_trip: BridgeAccountQuotaRestriction = serde_json::from_value(json!({
            "reason": "insufficientBalance",
            "modelId": "model-x",
            "nextCheckAt": 1760000123,
            "pendingVerification": true
        }))
        .expect("decode valid restriction");
        assert_eq!(
            round_trip,
            BridgeAccountQuotaRestriction {
                reason: BridgeAccountQuotaRestrictionReason::InsufficientBalance,
                model_id: Some("model-x".into()),
                next_check_at: Some(1_760_000_123),
                pending_verification: true,
            }
        );
        assert_eq!(
            serde_json::to_value(&round_trip).expect("encode restriction"),
            json!({
                "reason": "insufficientBalance",
                "modelId": "model-x",
                "nextCheckAt": 1760000123,
                "pendingVerification": true
            })
        );

        assert!(
            serde_json::from_value::<BridgeAccountQuotaRestriction>(json!({
                "reason": "rateLimited",
                "modelId": null,
                "nextCheckAt": null,
                "pendingVerification": false
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<BridgeAccountQuotaRestriction>(json!({
                "reason": "exhausted",
                "modelId": null,
                "nextCheckAt": null
            }))
            .is_err()
        );
        assert!(
            serde_json::from_value::<BridgeAccountQuotaRestriction>(json!({
                "reason": "expired",
                "modelId": null,
                "nextCheckAt": null,
                "pendingVerification": false,
                "extra": 1
            }))
            .is_err()
        );
    }

    #[test]
    fn bridge_acp_auth_account_defaults_omitted_quota_restrictions_to_empty() {
        let account: BridgeAcpAuthAccount = serde_json::from_value(json!({
            "account_id": "acp-1",
            "connection_revision": 7,
            "connection": "Ready",
            "state": "Unchecked",
            "usage": null,
            "active_operation": null
        }))
        .expect("decode account without quota_restrictions");
        assert_eq!(account.connection, BridgeAcpConnectionState::Ready);
        assert_eq!(account.state, BridgeAcpAuthState::Unchecked);
        assert_eq!(account.last_successful_usage, None);
        assert!(account.quota_restrictions.is_empty());
    }
}
