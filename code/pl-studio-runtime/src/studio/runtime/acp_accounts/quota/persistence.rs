//! ACP 额度限制的持久化编码、严格校验与私有连接身份摘要。
//!
//! 复用现有 `SettingsStore` 的独立键 `observed:acpQuota:v1`，与 Native
//! `observed:accountUsage:v2` 及 `data/acp-config-cache/` 各自隔离；不落盘明文凭据、
//! 原始参数/环境变量、供应商原始错误体或任务句柄。

use std::collections::BTreeSet;

use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::AccountQuotaRestriction;
use crate::config::{AcpLaunch, AcpProvider, AcpServiceDefinition};

use super::super::registry::Registry;

pub(in crate::studio::runtime::acp_accounts) const STORAGE_KEY: &str = "observed:acpQuota:v1";
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio::runtime::acp_accounts) struct PersistedAcpQuotaPayload {
    pub(in crate::studio::runtime::acp_accounts) schema_version: u32,
    pub(in crate::studio::runtime::acp_accounts) accounts: Vec<PersistedAcpQuotaEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio::runtime::acp_accounts) struct PersistedAcpQuotaEntry {
    pub(in crate::studio::runtime::acp_accounts) account_id: String,
    /// 长度前缀 SHA-256 摘要，仅覆盖来源、账号 ID、启动定义与排序后的环境变量。
    pub(in crate::studio::runtime::acp_accounts) connection_identity: String,
    pub(in crate::studio::runtime::acp_accounts) observed_at: i64,
    pub(in crate::studio::runtime::acp_accounts) restrictions: Vec<AccountQuotaRestriction>,
    pub(in crate::studio::runtime::acp_accounts) next_attempt_at: Option<i64>,
    pub(in crate::studio::runtime::acp_accounts) backoff_attempts: u32,
    pub(in crate::studio::runtime::acp_accounts) paused: bool,
}

/// 计算 ACP 连接私有身份摘要。
///
/// 故意排除 `display_name`、`billing_policy` 与 `enabled`：改名、改计费覆盖或启停
/// 不会洗掉既有额度限制；`account_id`、`launch` 或 `env` 任一变化均产生新摘要。
pub(in crate::studio::runtime::acp_accounts) fn connection_identity(
    definition: &AcpServiceDefinition,
) -> String {
    fn feed(hash: &mut Sha256, value: &str) {
        hash.update((value.len() as u64).to_le_bytes());
        hash.update(value.as_bytes());
    }

    let mut hash = Sha256::new();
    feed(&mut hash, "acp-quota-v1");
    feed(&mut hash, "acp");
    feed(&mut hash, &definition.id);
    match &definition.launch {
        AcpLaunch::Template(provider) => {
            feed(&mut hash, "template");
            let label = match provider {
                AcpProvider::Antigravity => "antigravity",
            };
            feed(&mut hash, label);
        }
        AcpLaunch::Command { command, args } => {
            feed(&mut hash, "command");
            feed(&mut hash, command);
            hash.update((args.len() as u64).to_le_bytes());
            for arg in args {
                feed(&mut hash, arg);
            }
        }
    }
    hash.update((definition.env.len() as u64).to_le_bytes());
    for (key, value) in &definition.env {
        feed(&mut hash, key);
        feed(&mut hash, value);
    }
    hex::encode(hash.finalize())
}

pub(in crate::studio::runtime::acp_accounts) fn parse_persisted(
    raw: &str,
) -> Result<PersistedAcpQuotaPayload> {
    let payload: PersistedAcpQuotaPayload = serde_json::from_str(raw)?;
    ensure!(
        payload.schema_version == SCHEMA_VERSION,
        "unknown ACP quota state schema version: {}",
        payload.schema_version
    );
    let mut seen = BTreeSet::new();
    for entry in &payload.accounts {
        ensure!(
            !entry.account_id.trim().is_empty(),
            "ACP quota state accountId must not be empty"
        );
        ensure!(
            !entry.connection_identity.trim().is_empty(),
            "ACP quota state connectionIdentity must not be empty"
        );
        if !seen.insert(entry.account_id.as_str()) {
            bail!("duplicate ACP quota state account identity");
        }
    }
    Ok(payload)
}

pub(in crate::studio::runtime::acp_accounts) fn encode_persisted(
    registry: &Registry,
    now: i64,
) -> Result<String> {
    let accounts = registry
        .slots
        .iter()
        .filter(|(_, slot)| !slot.retired && !slot.quota_restrictions.is_empty())
        .map(|(account_id, slot)| PersistedAcpQuotaEntry {
            account_id: account_id.clone(),
            connection_identity: slot.quota_identity.clone(),
            observed_at: slot.quota_recovery.observed_at.unwrap_or(now),
            restrictions: slot.quota_restrictions.clone(),
            next_attempt_at: slot.quota_recovery.next_attempt_at,
            backoff_attempts: slot.quota_recovery.backoff_attempts,
            paused: slot.quota_recovery.paused,
        })
        .collect();
    Ok(serde_json::to_string(&PersistedAcpQuotaPayload {
        schema_version: SCHEMA_VERSION,
        accounts,
    })?)
}
