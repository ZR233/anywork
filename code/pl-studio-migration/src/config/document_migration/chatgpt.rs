//! Retired authentication and protected credential wire. Never consulted by current reads.
use std::collections::BTreeMap;

use anyhow::{Context as _, Result, ensure};
use pl_model::protocol::chatgpt::RESOURCE as PUBLIC_RESOURCE;
use pl_studio_protocol::ChatGptAccountInfo;
use serde::Deserialize;
use serde_json::{Value, json};

use super::account::ChatGptAccountInfo30;

const FIXED_CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const ISSUER: &str = "https://auth.openai.com";
const LEGACY_RESOURCE: &str = "https://chatgpt.com/backend-api/codex";

fn is_retired(identity: &ChatGptAccountInfo30) -> Result<bool> {
    ensure!(
        identity.issuer == ISSUER
            && !identity.subject.trim().is_empty()
            && !identity.client_id.is_empty()
            && identity.client_id == identity.client_id.trim()
            && identity.client_id != "dynamic_agent_client",
        "invalid historical ChatGPT identity"
    );
    match (&identity.codex, identity.client_id.as_str() == FIXED_CLIENT) {
        (Some(metadata), true) if !metadata.account_id.trim().is_empty() => Ok(true),
        (None, false) => Ok(false),
        _ => anyhow::bail!("conflicting historical ChatGPT client and registration metadata"),
    }
}

pub(super) fn migrate_account(account: &mut Value) -> Result<()> {
    let account = account
        .as_object_mut()
        .context("invalid historical account")?;
    let identity: Option<ChatGptAccountInfo30> = account
        .remove("chatgpt_account")
        .map(serde_json::from_value)
        .transpose()?;
    if account.get("authentication").and_then(Value::as_str) != Some("chatGpt") {
        ensure!(
            identity.is_none(),
            "API account contains historical OAuth metadata"
        );
        return Ok(());
    }
    let identity = identity.context("missing historical ChatGPT registration metadata")?;
    let retired = is_retired(&identity)?;
    let resource = account.get("base_url").and_then(Value::as_str);
    if retired {
        // Classification is by credential evidence, not URL. Refuse an inconsistent input.
        ensure!(
            resource == Some(LEGACY_RESOURCE),
            "invalid retired ChatGPT resource"
        );
        account.insert("chatgpt_needs_migration".into(), json!(true));
        account.insert("base_url".into(), json!(PUBLIC_RESOURCE));
    } else {
        ensure!(
            resource == Some(PUBLIC_RESOURCE),
            "invalid historical SIWC resource"
        );
    }
    // Keep non-secret identity hints, not the retired client ID or the historical grant flag.
    // Full, current scopes come only from the protected record after startup hydration.
    account.insert(
        "chatgpt_account".into(),
        serde_json::to_value(identity_hint(identity, retired, Vec::new()))?,
    );
    if account
        .get("remote_compaction_policy")
        .and_then(Value::as_str)
        == Some("enabled")
    {
        account.insert("remote_compaction_policy".into(), json!("auto"));
    }
    Ok(())
}

fn identity_hint(
    old: ChatGptAccountInfo30,
    retired: bool,
    granted_scopes: Vec<String>,
) -> ChatGptAccountInfo {
    ChatGptAccountInfo {
        issuer: old.issuer,
        subject: old.subject,
        issued_client_id: if retired {
            String::new()
        } else {
            old.client_id
        },
        email: old.email,
        granted_scopes,
    }
}

/// The complete historical document has already been decoded and validated before this
/// extracts which protected aliases its authentication declarations actually own.
pub(crate) fn registrations(content: &str) -> Result<BTreeMap<String, ChatGptAccountInfo30>> {
    let document: toml::Table = toml::from_str(content)?;
    document
        .get("models")
        .and_then(|models| models.get("accounts"))
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
        .filter(|(_, account)| {
            account.get("authentication").and_then(toml::Value::as_str) == Some("chatGpt")
        })
        .map(|(id, account)| {
            let identity = account
                .get("chatgpt_account")
                .cloned()
                .context("missing historical ChatGPT registration metadata")?
                .try_into()?;
            Ok((id.clone(), identity))
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordV1 {
    schema_version: u32,
    registration_id: String,
    account: ChatGptAccountInfo30,
    ext_agent_host_id: String,
    access_token: String,
    refresh_token: String,
    id_token: String,
    scopes: Vec<String>,
    expires_at: i64,
    earliest_refresh_at: Option<i64>,
    refresh_in_flight: bool,
}

/// Retires only a record whose verified registration matches the historical config.
/// Unrecognized material is never deleted or overwritten. Errors omit the payload.
pub(crate) fn migrate_protected(
    expected: &ChatGptAccountInfo30,
    payload: Option<&str>,
) -> Result<Option<String>> {
    let Some(payload) = payload else {
        return Ok(None);
    };
    let invalid = || {
        anyhow::anyhow!("historical ChatGPT protected record is invalid or conflicts with config")
    };
    let old: RecordV1 = serde_json::from_str(payload).map_err(|_| invalid())?;
    let retired = is_retired(expected)?;
    ensure!(
        old.schema_version == 1
            && !old.registration_id.is_empty()
            && old.account.issuer == expected.issuer
            && old.account.subject == expected.subject
            && old.account.client_id == expected.client_id
            && is_retired(&old.account)? == retired
            && old.account.codex.as_ref().map(|info| &info.account_id)
                == expected.codex.as_ref().map(|info| &info.account_id),
        invalid(),
    );
    if retired {
        return Ok(None);
    }
    // Absence of the direct grant is not filled from the old convenience flag.
    let connected = !old.access_token.is_empty() && !old.id_token.is_empty() && old.expires_at > 0;
    let account = identity_hint(old.account, false, old.scopes);
    let record = json!({
        "schemaVersion": 2,
        "credentialGeneration": old.registration_id,
        "issuedClientId": account.issued_client_id,
        "account": account,
        "state": if connected { "connected" } else { "reauthorizationRequired" },
        "extAgentHostId": old.ext_agent_host_id,
        "accessToken": connected.then_some(old.access_token),
        "refreshToken": (connected && !old.refresh_token.is_empty()).then_some(old.refresh_token),
        "idToken": (!old.id_token.is_empty()).then_some(old.id_token),
        "expiresAt": connected.then_some(old.expires_at),
        "earliestRefreshAt": old.earliest_refresh_at.filter(|_| connected),
        "refreshInFlight": connected && old.refresh_in_flight,
    });
    Ok(Some(serde_json::to_string(&record).map_err(|_| invalid())?))
}
