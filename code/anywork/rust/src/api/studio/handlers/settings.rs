use crate::api::studio::bridge_runtime::{active_bridge, installed_bridge};
use crate::api::studio::convert::billing::policy_intent;
use crate::api::studio::convert::commands::settings_command_reply;
use crate::api::studio::convert::settings::{account_settings_request, bridge_settings_snapshot};
use crate::api::studio::types::billing::BridgeBillingPolicy;
use crate::api::studio::types::{
    AccountSettingsInput, BridgeAccountCatalogSnapshot, BridgeError, BridgeSettingsCommandReply,
    BridgeSettingsStateResponse, RemoveAccountInput, SettingsFieldInput,
};
// ── Settings ──

pub fn load_account_catalog() -> Result<BridgeAccountCatalogSnapshot, BridgeError> {
    Ok(installed_bridge()?.studio.accounts().load_catalog()?.into())
}

/// Applies one typed settings field/resource mutation. Sibling values are
/// resolved by the runtime from its canonical desired configuration.
pub async fn apply_settings_field(
    operation_id: String,
    input: SettingsFieldInput,
) -> Result<BridgeSettingsCommandReply, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(settings_command_reply(
        bridge
            .studio
            .settings()
            .apply_field(pl_studio_runtime::UpdateSettingsFieldRequest {
                operation_id,
                update: input.into(),
            })
            .await?,
    ))
}

pub async fn read_settings_state() -> Result<BridgeSettingsStateResponse, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge_settings_snapshot(bridge.studio.settings().read()?))
}

pub async fn remove_account_model(
    operation_id: String,
    expected_settings_revision: u64,
    account_id: String,
    model_id: String,
) -> Result<BridgeSettingsCommandReply, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(settings_command_reply(
        bridge
            .studio
            .accounts()
            .remove_model(pl_studio_runtime::RemoveAccountModelRequest {
                operation_id,
                expected_revision: expected_settings_revision,
                account_id,
                model_id,
            })?,
    ))
}

/// Changes only the unified enabled field of one exact catalog member.
pub async fn set_account_model_enabled(
    operation_id: String,
    account_id: String,
    model_id: String,
    enabled: bool,
) -> Result<BridgeSettingsCommandReply, BridgeError> {
    Ok(settings_command_reply(
        active_bridge().await?.studio.accounts().set_model_enabled(
            pl_studio_runtime::SetAccountModelEnabledRequest {
                operation_id,
                account_id,
                model_id,
                enabled,
            },
        )?,
    ))
}

/// `None` explicitly clears the override; explicit Unknown is a distinct intent.
pub async fn set_account_billing_policy(
    operation_id: String,
    account_id: String,
    billing_policy: Option<BridgeBillingPolicy>,
) -> Result<BridgeSettingsCommandReply, BridgeError> {
    let billing_policy = policy_intent(billing_policy)?;
    Ok(settings_command_reply(
        active_bridge()
            .await?
            .studio
            .accounts()
            .set_billing_policy(pl_studio_runtime::SetAccountBillingPolicyRequest {
                operation_id,
                account_id,
                billing_policy,
            })?,
    ))
}

pub async fn save_runtime_permission_mode(
    operation_id: String,
    mode: String,
) -> Result<BridgeSettingsCommandReply, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(settings_command_reply(
        bridge.studio.settings().save_permission(
            pl_studio_runtime::UpdatePermissionSettingsRequest { operation_id, mode },
        )?,
    ))
}

pub async fn create_account(
    operation_id: String,
    expected_settings_revision: u64,
    input: AccountSettingsInput,
) -> Result<BridgeSettingsCommandReply, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(settings_command_reply(
        bridge
            .studio
            .accounts()
            .create(account_settings_request(
                operation_id,
                expected_settings_revision,
                input,
            )?)
            .await?,
    ))
}

pub async fn set_default_account(
    operation_id: String,
    expected_settings_revision: u64,
    account_id: String,
) -> Result<BridgeSettingsCommandReply, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(settings_command_reply(
        bridge
            .studio
            .accounts()
            .set_default(pl_studio_runtime::SetDefaultAccountRequest {
                operation_id,
                expected_revision: expected_settings_revision,
                account_id,
            })?,
    ))
}

pub async fn remove_account(
    operation_id: String,
    expected_settings_revision: u64,
    account_id: String,
    input: RemoveAccountInput,
) -> Result<BridgeSettingsCommandReply, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(settings_command_reply(
        bridge
            .studio
            .accounts()
            .remove(pl_studio_runtime::RemoveAccountRequest {
                operation_id,
                expected_revision: expected_settings_revision,
                account_id,
                replacement_account_id: input.replacement_account_id,
            })
            .await?,
    ))
}
