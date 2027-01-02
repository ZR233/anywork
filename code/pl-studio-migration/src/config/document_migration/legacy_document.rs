//! 历史主文档到当前文档的显式转换。
//!
//! 旧全局 `runtime.openai_compaction_mode` 只在历史 schema 边界读取一次：用户明确选择过
//! 文本压缩（旧值 `local`）时，为迁移时已存在的适用 OpenAI/Responses 账号保留关闭意愿；
//! 旧值缺失或 `remote_v2` 时所有账号保持缺省 Auto。账号级策略的取值语义由 `pl_model`
//! 拥有，本模块只决定迁移时是否写入账号级覆盖。
//!
//! 版本链注册、启动维护与备份由 `pl-studio-migration` 持有。

use pl_model::config::{AccountConfig, RemoteCompactionPolicy};
use pl_model::protocol::WireApi;
use pl_protocol::Result;

use pl_studio_config::current_document::main::MainDocument;
use pl_studio_config::document_wire::{
    CurrentMainWire, CurrentRuntimeConfig, LegacyOpenAiCompactionMode, MainWire, Models,
};

/// 旧全局选择迁移后的账号级策略。
///
/// 旧值 `remote_v2` 与缺省都不产生账号级覆盖；旧值 `local` 只为承载 OpenAI Responses
/// 路由的账号保留关闭意愿，其他账号保持缺省 Auto。
pub fn legacy_account_policy(
    legacy_mode: LegacyOpenAiCompactionMode,
    account: &AccountConfig,
) -> Result<RemoteCompactionPolicy> {
    match legacy_mode {
        LegacyOpenAiCompactionMode::RemoteV2 => Ok(RemoteCompactionPolicy::default()),
        LegacyOpenAiCompactionMode::Local => {
            if account.uses_chatgpt_subscription() || account_uses_responses(account)? {
                Ok(RemoteCompactionPolicy::Disabled)
            } else {
                Ok(RemoteCompactionPolicy::default())
            }
        }
    }
}

/// 账号是否承载 OpenAI Responses 路由。
///
/// 旧全局字段只作用于 OpenAI 压缩协议；没有 Responses 路由的账号（旧值对其无效）不产生
/// 账号级覆盖。
pub fn account_uses_responses(account: &AccountConfig) -> Result<bool> {
    Ok(account
        .effective_catalog(None)?
        .iter()
        .any(|entry| entry.model.spec.binding.api() == WireApi::Responses))
}

/// 把 schema <= 36 的冻结主文档转换为当前文档。
///
/// 账号 ID、凭据关联、OAuth 注册身份、模型目录与其余配置原样保留；只有旧全局压缩选择被
/// 翻译为账号级覆盖。
pub fn migrate_legacy_main(legacy: MainWire<AccountConfig>) -> Result<MainDocument> {
    let legacy_mode = legacy.runtime.openai_compaction_mode;
    let mut accounts = legacy.models.accounts;
    for account in accounts.values_mut() {
        // 已有账号级选择优先，迁移不覆盖。
        if account.remote_compaction_policy != RemoteCompactionPolicy::default() {
            continue;
        }
        let policy = legacy_account_policy(legacy_mode, account)?;
        if policy != RemoteCompactionPolicy::default() {
            account.remote_compaction_policy = policy;
        }
    }
    Ok(MainDocument(CurrentMainWire {
        models: Models {
            accounts,
            routes: legacy.models.routes,
        },
        delegation: legacy.delegation,
        mode_model_routes: legacy.mode_model_routes,
        disabled_system_agents: legacy.disabled_system_agents,
        web_search: legacy.web_search,
        deepseek_web_search: legacy.deepseek_web_search,
        runtime: CurrentRuntimeConfig {
            remote_mount_enabled: None,
            permission_mode: legacy.runtime.permission_mode,
            tool_capabilities: legacy.runtime.tool_capabilities,
            active_skills: legacy.runtime.active_skills,
        },
        instructions: legacy.instructions,
        skills: legacy.skills,
        ui: legacy.ui.into(),
    }))
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::Path;

    use super::*;
    use pl_model::config::{AccountId, ModelCatalogId};
    use pl_studio_config::current_document::LegacyDocument;
    use pl_studio_config::current_document::main::{decode_main, main_from_config};
    use pl_studio_config::desired::StudioConfig;
    use pl_studio_config::document_wire::{
        DeepSeekWebSearchConfig, DelegationSettings, InstructionsConfig, LegacyRuntimeConfig,
        SkillsConfigCurrent, StudioUiConfig, WebSearchConfig,
    };

    const RESPONSES_ACCOUNT: &str = "openai-account";
    const CHAT_ACCOUNT: &str = "zhipu-account";

    fn responses_account() -> AccountConfig {
        AccountConfig::from_bundled_catalog(
            pl_model::protocol::providers::openai::endpoint(None),
            ModelCatalogId::new("openai").expect("static model catalog id"),
            Vec::new(),
        )
    }

    fn chat_account() -> AccountConfig {
        AccountConfig::from_bundled_catalog(
            pl_model::protocol::providers::glm::endpoint(None),
            ModelCatalogId::new("zhipu").expect("static model catalog id"),
            Vec::new(),
        )
    }

    fn legacy_wire(
        accounts: BTreeMap<String, AccountConfig>,
        mode: LegacyOpenAiCompactionMode,
    ) -> MainWire<AccountConfig> {
        MainWire {
            models: Models {
                accounts,
                routes: BTreeMap::new(),
            },
            delegation: DelegationSettings::default(),
            mode_model_routes: BTreeMap::new(),
            disabled_system_agents: BTreeSet::new(),
            web_search: WebSearchConfig::default(),
            deepseek_web_search: DeepSeekWebSearchConfig::default(),
            runtime: LegacyRuntimeConfig {
                openai_compaction_mode: mode,
                ..LegacyRuntimeConfig::default()
            },
            instructions: InstructionsConfig::default(),
            skills: SkillsConfigCurrent::default(),
            ui: StudioUiConfig::default(),
        }
    }

    fn legacy_accounts() -> BTreeMap<String, AccountConfig> {
        BTreeMap::from([
            (RESPONSES_ACCOUNT.to_string(), responses_account()),
            (CHAT_ACCOUNT.to_string(), chat_account()),
        ])
    }

    /// A historical document that already uses the current account shape.
    ///
    /// Schema 34 and 35 differ from 36 in the account wire, not in the runtime section;
    /// the account shape conversion belongs to the version chain.
    fn legacy_toml(version: u32, mode: Option<&str>) -> String {
        let runtime = match mode {
            Some(value) => format!("\n[runtime]\nopenai_compaction_mode = \"{value}\"\n"),
            None => String::new(),
        };
        let text = format!(
            "schema_version = {version}\n\
             \n\
             [models.accounts.{RESPONSES_ACCOUNT}]\n\
             name = \"OpenAI\"\n\
             base_url = \"https://api.openai.com/v1\"\n\
             protocol = \"open_ai\"\n\
             \n\
             [models.accounts.{RESPONSES_ACCOUNT}.catalog]\n\
             source = \"bundled\"\n\
             catalog = \"openai\"\n\
             \n\
             [models.accounts.{CHAT_ACCOUNT}]\n\
             name = \"Zhipu\"\n\
             base_url = \"https://open.bigmodel.cn/api/paas/v4\"\n\
             protocol = \"open_ai_compatible\"\n\
             \n\
             [models.accounts.{CHAT_ACCOUNT}.catalog]\n\
             source = \"bundled\"\n\
             catalog = \"zhipu\"\n\
             {runtime}"
        );
        if version >= 40 {
            text.replace("source = \"bundled\"\ncatalog = ", "bundled = ")
        } else {
            text
        }
    }

    fn decode_legacy(content: &str) -> MainWire<AccountConfig> {
        let mut table: toml::Table = toml::from_str(content).expect("historical document parses");
        table.remove("schema_version");
        let mut value = serde_json::to_value(table).unwrap();
        for account in value["models"]["accounts"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            super::super::catalog::upgrade_account(account).unwrap();
        }
        serde_json::from_value(value).expect("historical document decodes with the frozen wire")
    }

    #[test]
    fn local_legacy_mode_disables_only_responses_accounts() {
        let legacy = legacy_wire(legacy_accounts(), LegacyOpenAiCompactionMode::Local);
        let migrated = migrate_legacy_main(legacy).expect("historical document migrates");
        let accounts = &migrated.0.models.accounts;
        assert_eq!(
            accounts[RESPONSES_ACCOUNT].remote_compaction_policy,
            RemoteCompactionPolicy::Disabled
        );
        assert_eq!(
            accounts[CHAT_ACCOUNT].remote_compaction_policy,
            RemoteCompactionPolicy::Auto
        );
    }

    #[test]
    fn remote_v2_legacy_mode_keeps_every_account_auto() {
        let legacy = legacy_wire(legacy_accounts(), LegacyOpenAiCompactionMode::RemoteV2);
        let migrated = migrate_legacy_main(legacy).expect("historical document migrates");
        for account in migrated.0.models.accounts.values() {
            assert_eq!(
                account.remote_compaction_policy,
                RemoteCompactionPolicy::Auto
            );
        }
    }

    #[test]
    fn every_maintained_historical_version_shares_the_conversion() {
        for version in [34u32, 35, 36] {
            let legacy = decode_legacy(&legacy_toml(version, Some("local")));
            let migrated = migrate_legacy_main(legacy).expect("historical document migrates");
            let accounts = &migrated.0.models.accounts;
            assert_eq!(
                accounts[RESPONSES_ACCOUNT].remote_compaction_policy,
                RemoteCompactionPolicy::Disabled,
                "schema {version}"
            );
            assert_eq!(
                accounts[CHAT_ACCOUNT].remote_compaction_policy,
                RemoteCompactionPolicy::Auto,
                "schema {version}"
            );
        }
    }

    #[test]
    fn migrated_document_keeps_identity_and_drops_the_global_field() {
        let legacy = decode_legacy(&legacy_toml(36, Some("local")));
        let migrated = migrate_legacy_main(legacy).expect("historical document migrates");
        let encoded = migrated.encode().expect("current document encodes");
        assert!(!encoded.contains("openai_compaction_mode"), "{encoded}");
        assert!(
            encoded.contains("remote_compaction_policy = \"disabled\""),
            "{encoded}"
        );
        assert_eq!(
            encoded.matches("remote_compaction_policy").count(),
            1,
            "{encoded}"
        );
        assert!(encoded.contains(RESPONSES_ACCOUNT), "{encoded}");
        assert!(encoded.contains(CHAT_ACCOUNT), "{encoded}");

        // The migrated document decodes as the current schema and stays stable.
        let current = decode_main(Path::new("config.toml"), &encoded)
            .expect("migrated document decodes as the current schema");
        assert_eq!(current, migrated);
        let again = decode_main(Path::new("config.toml"), &encoded)
            .expect("migrated document decodes again");
        assert_eq!(again, current);

        // The desired configuration keeps the account level policy.
        let mut value = toml::Value::try_from(&migrated).expect("current document serializes");
        value
            .as_table_mut()
            .expect("current document is a table")
            .insert(
                "schema_version".into(),
                i64::from(pl_studio_config::STUDIO_CONFIG_SCHEMA_VERSION).into(),
            );
        let desired: StudioConfig = value
            .try_into()
            .expect("current document decodes as the desired configuration");
        let responses_id = AccountId::new(RESPONSES_ACCOUNT).expect("valid account id");
        let chat_id = AccountId::new(CHAT_ACCOUNT).expect("valid account id");
        assert_eq!(
            desired.models.accounts[&responses_id].remote_compaction_policy,
            RemoteCompactionPolicy::Disabled
        );
        assert_eq!(
            desired.models.accounts[&chat_id].remote_compaction_policy,
            RemoteCompactionPolicy::Auto
        );
    }

    #[test]
    fn current_schema_rejects_the_legacy_global_field() {
        let error = decode_main(
            Path::new("config.toml"),
            &legacy_toml(
                pl_studio_config::STUDIO_CONFIG_SCHEMA_VERSION,
                Some("local"),
            ),
        )
        .expect_err("the current schema rejects the legacy global field");
        let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error.as_ref());
        let mut rejected = false;
        while let Some(current) = cause {
            if current.to_string().contains("openai_compaction_mode") {
                rejected = true;
                break;
            }
            cause = current.source();
        }
        assert!(rejected, "{error:?}");
    }

    #[test]
    fn current_schema_admits_only_its_own_version() {
        let path = Path::new("config.toml");
        let current = pl_studio_config::STUDIO_CONFIG_SCHEMA_VERSION;
        decode_main(path, &legacy_toml(current, None)).expect("the current schema is admitted");

        let historical = decode_main(path, &legacy_toml(36, None))
            .expect_err("a historical schema needs maintenance");
        assert!(historical.is::<LegacyDocument>(), "{historical:?}");

        let future = decode_main(path, &legacy_toml(current + 1, None))
            .expect_err("a future schema is rejected");
        assert!(
            future.is::<pl_studio_config::toml_schema::DocumentMigrationFailed>(),
            "{future:?}"
        );
    }

    #[test]
    fn new_accounts_default_to_auto() {
        let config = StudioConfig::default_config().expect("default config");
        let document = main_from_config(&config).expect("current document");
        for account in document.0.models.accounts.values() {
            assert_eq!(
                account.remote_compaction_policy,
                RemoteCompactionPolicy::Auto
            );
        }
        let encoded = document.encode().expect("current document encodes");
        assert!(!encoded.contains("remote_compaction_policy"), "{encoded}");
    }
}
