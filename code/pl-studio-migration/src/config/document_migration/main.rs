use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use version_migrate::{IntoDomain, MigratesTo, Migrator, Versioned};

use super::account::{Account, Account36};
use super::billing;
use super::wire::ModelDeclaration34;
use crate::toml_schema::{self, LoadedDocument};
use pl_model::config::AccountConfig;
use pl_studio_config::current_document::{MainDocument, VERSION_KEY, main_schema_version};
use pl_studio_config::document_wire::{MainWire, Models};

const ENTITY: &str = "studio-config";
/// The last schema that already used the current account shape and the current prices.
const SCHEMA_36: u32 = 36;

macro_rules! version {
    ($name:ident, $version:literal, $body:ty) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Versioned)]
        #[versioned(version = $version)]
        #[serde(transparent)]
        struct $name($body);
    };
}

version!(MainV34, "34.0.0", MainWire<Account<ModelDeclaration34>>);

version!(MainV35, "35.0.0", MainWire<Account<ModelDeclaration34>>);

version!(MainV36, "36.0.0", MainWire<Account36>);

impl MigratesTo<MainV35> for MainV34 {
    fn migrate(self) -> MainV35 {
        let mut doc = self.0;
        let simple = doc.mode_model_routes.remove("mode.simple");
        let task = doc.mode_model_routes.remove("mode.task");
        if !doc.mode_model_routes.contains_key("mode.auto")
            && let Some(route) = task.or(simple)
        {
            doc.mode_model_routes.insert("mode.auto".into(), route);
        }
        MainV35(doc)
    }
}

impl IntoDomain<MainV35> for MainV35 {
    fn into_domain(self) -> Self {
        self
    }
}

impl MainV35 {
    // The version-migrate chain has infallible steps. Validate legacy numbers
    // and account evidence in the resource's fallible final conversion.
    fn upgrade_billing(self) -> Result<MainWire<AccountConfig>> {
        use pl_model::config::{BillingKind, migrate_legacy_account_billing};
        use pl_model::model::TariffSourceKind;
        use serde_json::{Value, to_value};

        let mut document = to_value(self)?;
        for account in document["models"]["accounts"]
            .as_object_mut()
            .context("invalid legacy account collection")?
            .values_mut()
        {
            let fields = account.as_object_mut().context("invalid legacy account")?;
            let kind: Option<BillingKind> = fields
                .remove("billing_kind")
                .map(serde_json::from_value)
                .transpose()?;
            let catalog = fields
                .get_mut("catalog")
                .context("missing legacy catalog")?;
            for list in ["models", "additional_models"] {
                for model in catalog
                    .get_mut(list)
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    if let Some(extra) = model.get_mut("extra").and_then(Value::as_object_mut) {
                        billing::migrate_model_price(
                            extra,
                            TariffSourceKind::AccountConfiguration,
                        )?;
                    }
                }
            }
            let mut current: AccountConfig = serde_json::from_value(account.clone())?;
            // Model declarations do not attest to a single tariff for all routes.
            // In particular, do not promote an inherited official fallback to account-wide pricing.
            current.billing_policy = migrate_legacy_account_billing(&current, kind, None)?;
            *account = to_value(current)?;
        }
        Ok(serde_json::from_value(document)?)
    }
}

fn migrator() -> Result<&'static Migrator> {
    static MIGRATOR: OnceLock<Migrator> = OnceLock::new();
    if let Some(migrator) = MIGRATOR.get() {
        return Ok(migrator);
    }
    main_schema_version()?;
    let mut migrator = Migrator::new();
    migrator
        .register(
            Migrator::define(ENTITY)
                .with_keys(VERSION_KEY, "data")
                .from::<MainV34>()
                .step::<MainV35>()
                .into::<MainV35>(),
        )
        .map_err(|error| toml_schema::chain_error(ENTITY, error))?;
    Ok(MIGRATOR.get_or_init(|| migrator))
}

pub fn load_main(path: &Path, content: &str) -> Result<LoadedDocument<MainDocument>> {
    let target = main_schema_version()?;
    let mut table = toml_schema::parse(path, content, ENTITY, target)?;
    let source = toml_schema::integer_header(&table, VERSION_KEY);
    if source == Some(target) {
        return Ok(LoadedDocument {
            document: toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)?,
            source_version: target,
            migrated: false,
        });
    }
    if !source.is_some_and(|source| {
        (pl_studio_config::current_document::main::FIRST_MAINTAINED_SCHEMA..target)
            .contains(&source)
    }) {
        return Err(toml_schema::migration_error(
            path,
            ENTITY,
            source,
            target,
            "admit",
            anyhow::anyhow!("unsupported document schema"),
        ));
    }
    let (legacy, source_version) = match source {
        // Schema 36 already used the current account shape and the current prices. It
        // needs the frozen wire only; the 34/35 billing upgrade does not apply to it.
        Some(SCHEMA_36) => {
            let document: MainV36 =
                toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)?;
            let legacy = current_accounts(document.0).map_err(|error| {
                toml_schema::migration_error(
                    path,
                    ENTITY,
                    source,
                    target,
                    "migrate account shape",
                    error,
                )
            })?;
            (legacy, SCHEMA_36)
        }
        _ => {
            let exact_content = billing::exact_price_tokens(content).map_err(|error| {
                toml_schema::migration_error(
                    path,
                    ENTITY,
                    source,
                    target,
                    "read historical rates",
                    error,
                )
            })?;
            table = toml_schema::parse(path, &exact_content, ENTITY, target)?;
            let old = toml_schema::load_table::<MainV34, MainV35>(
                path,
                table,
                migrator()?,
                ENTITY,
                VERSION_KEY,
            )?;
            let legacy = old.document.upgrade_billing().map_err(|error| {
                toml_schema::migration_error(
                    path,
                    ENTITY,
                    source,
                    target,
                    "migrate billing policy",
                    error,
                )
            })?;
            (legacy, old.source_version)
        }
    };
    let document =
        pl_studio_config::legacy_document::migrate_legacy_main(legacy).map_err(|error| {
            toml_schema::migration_error(
                path,
                ENTITY,
                source,
                target,
                "migrate account compaction policy",
                error,
            )
        })?;
    Ok(LoadedDocument {
        document,
        source_version,
        migrated: true,
    })
}

/// The frozen schema 36 account wire converted into the current account shape.
///
/// The conversion is the migration boundary: the frozen wire states the historical
/// fields, and only here do they become the current account type.
fn current_accounts(document: MainWire<Account36>) -> Result<MainWire<AccountConfig>> {
    let accounts = document
        .models
        .accounts
        .into_iter()
        .map(|(id, account)| {
            let current: AccountConfig = serde_json::from_value(serde_json::to_value(&account)?)?;
            Ok((id, current))
        })
        .collect::<Result<BTreeMap<String, AccountConfig>>>()?;
    Ok(MainWire {
        models: Models {
            accounts,
            routes: document.models.routes,
        },
        delegation: document.delegation,
        mode_model_routes: document.mode_model_routes,
        disabled_system_agents: document.disabled_system_agents,
        web_search: document.web_search,
        deepseek_web_search: document.deepseek_web_search,
        runtime: document.runtime,
        instructions: document.instructions,
        skills: document.skills,
        ui: document.ui,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_model::config::RemoteCompactionPolicy;

    const RESPONSES_ACCOUNT: &str = "openai-account";
    const CHAT_ACCOUNT: &str = "zhipu-account";
    const LOCAL_SELECTION: &str = "[runtime]\nopenai_compaction_mode = \"local\"\n";

    /// A schema 36 document: the current account shape without the account level policy.
    ///
    /// The disabled account carries a field the frozen 34/35 account wire does not know,
    /// so the document also proves that schema 36 does not travel the 34/35 path.
    fn schema_36_document(runtime: &str) -> String {
        format!(
            "schema_version = 36\n\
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
             enabled = false\n\
             \n\
             [models.accounts.{CHAT_ACCOUNT}.catalog]\n\
             source = \"bundled\"\n\
             catalog = \"zhipu\"\n\
             {runtime}"
        )
    }

    /// A schema 34 or 35 document: the frozen account wire of the first maintained schemas.
    fn schema_34_document(version: u32, runtime: &str) -> String {
        format!(
            "schema_version = {version}\n\
             \n\
             [models.accounts.{RESPONSES_ACCOUNT}]\n\
             name = \"OpenAI\"\n\
             base_url = \"https://api.openai.com/v1\"\n\
             protocol = \"open_ai\"\n\
             authentication = \"apiKey\"\n\
             \n\
             [models.accounts.{RESPONSES_ACCOUNT}.catalog]\n\
             source = \"bundled\"\n             catalog = \"openai\"\n\
             \n\
             [models.accounts.{CHAT_ACCOUNT}]\n\
             name = \"Zhipu\"\n\
             base_url = \"https://open.bigmodel.cn/api/paas/v4\"\n\
             protocol = \"open_ai_compatible\"\n\
             authentication = \"apiKey\"\n\
             \n\
             [models.accounts.{CHAT_ACCOUNT}.catalog]\n\
             source = \"bundled\"\n\
             catalog = \"zhipu\"\n\
             {runtime}"
        )
    }

    fn error_mentions(error: &anyhow::Error, needle: &str) -> bool {
        let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error.as_ref());
        while let Some(current) = cause {
            if current.to_string().contains(needle) {
                return true;
            }
            cause = current.source();
        }
        false
    }

    #[test]
    fn migration_chain_is_memoized() -> Result<()> {
        assert!(std::ptr::eq(migrator()?, migrator()?));
        Ok(())
    }

    #[test]
    fn load_main_rejects_retired_and_invalid_headers_fail_closed() {
        for raw in [
            "schema_version = 0
",
            "schema_version = 18
",
            "schema_version = 33
",
            "schema_version = 38
",
            "schema_version = -1
",
            "schema_version = 4294967296
",
            "schema_version = '34'
",
            "schema_version = 34.0
",
        ] {
            let error = load_main(Path::new("saved.toml"), raw).err().unwrap();
            assert!(error.is::<toml_schema::DocumentMigrationFailed>(), "{raw}");
        }
    }

    #[test]
    fn schema_36_local_selection_keeps_the_user_disable_intent() -> Result<()> {
        let loaded = load_main(
            Path::new("saved.toml"),
            &schema_36_document(LOCAL_SELECTION),
        )?;
        assert_eq!(loaded.source_version, 36);
        assert!(loaded.migrated);
        let accounts = &loaded.document.0.models.accounts;
        assert_eq!(
            accounts[RESPONSES_ACCOUNT].remote_compaction_policy,
            RemoteCompactionPolicy::Disabled
        );
        assert_eq!(
            accounts[CHAT_ACCOUNT].remote_compaction_policy,
            RemoteCompactionPolicy::Auto
        );
        // The account identity and its other declarations survive the migration.
        assert_eq!(accounts[RESPONSES_ACCOUNT].name, "OpenAI");
        assert_eq!(
            accounts[RESPONSES_ACCOUNT].base_url,
            "https://api.openai.com/v1"
        );
        assert!(!accounts[CHAT_ACCOUNT].enabled);
        // The global selection is gone from the current document.
        let encoded = loaded.document.encode()?;
        assert!(!encoded.contains("openai_compaction_mode"), "{encoded}");
        assert!(
            encoded.contains("remote_compaction_policy = \"disabled\""),
            "{encoded}"
        );
        Ok(())
    }

    #[test]
    fn schema_36_without_the_global_selection_keeps_every_account_auto() -> Result<()> {
        let loaded = load_main(Path::new("saved.toml"), &schema_36_document(""))?;
        for account in loaded.document.0.models.accounts.values() {
            assert_eq!(
                account.remote_compaction_policy,
                RemoteCompactionPolicy::Auto
            );
        }
        let encoded = loaded.document.encode()?;
        assert!(!encoded.contains("remote_compaction_policy"), "{encoded}");
        Ok(())
    }

    /// A schema 36 document that uses every persisted account field of that schema.
    fn schema_36_full_account_document() -> String {
        format!(
            "schema_version = 36\n\
             \n\
             [models.accounts.{RESPONSES_ACCOUNT}]\n\
             name = \"OpenAI\"\n\
             base_url = \"https://api.openai.com/v1\"\n\
             protocol = \"open_ai\"\n\
             authentication = \"apiKey\"\n\
             enabled = false\n\
             bearer_token_env = \"OPENAI_API_KEY\"\n\
             tool_wire_policy = \"native_custom_tools\"\n\
             apply_patch_tool_type = \"freeform\"\n\
             model_enabled_overrides = {{ gpt-5 = false }}\n\
             \n\
             [models.accounts.{RESPONSES_ACCOUNT}.http_headers]\n\
             X-Team = \"core\"\n\
             \n\
             [models.accounts.{RESPONSES_ACCOUNT}.capabilities]\n\
             source = \"template_defaults\"\n\
             \n\
             [models.accounts.{RESPONSES_ACCOUNT}.catalog]\n\
             source = \"bundled\"\n\
             catalog = \"openai\"\n\
             \n\
             [models.accounts.codex-account]\n\
             name = \"Codex\"\n\
             base_url = \"https://chatgpt.com/backend-api/codex\"\n\
             protocol = \"open_ai\"\n\
             authentication = \"chatGpt\"\n\
             \n\
             [models.accounts.codex-account.chatgpt_account]\n\
             issuer = \"https://auth.openai.com\"\n\
             subject = \"subject-1\"\n\
             clientId = \"client-1\"\n\
             email = \"user@example.test\"\n\
             planUsageEnabled = true\n\
             \n\
             [models.accounts.codex-account.catalog]\n\
             source = \"bundled\"\n\
             catalog = \"openai\"\n"
        )
    }

    #[test]
    fn schema_36_keeps_every_persisted_account_field() -> Result<()> {
        let loaded = load_main(Path::new("saved.toml"), &schema_36_full_account_document())?;
        let accounts = &loaded.document.0.models.accounts;
        let api = serde_json::to_value(&accounts[RESPONSES_ACCOUNT])?;
        assert_eq!(api["name"], "OpenAI");
        assert_eq!(api["base_url"], "https://api.openai.com/v1");
        assert_eq!(api["protocol"], "open_ai");
        assert_eq!(api["authentication"], "apiKey");
        assert_eq!(api["enabled"], false);
        assert_eq!(api["bearer_token_env"], "OPENAI_API_KEY");
        assert_eq!(api["http_headers"]["X-Team"], "core");
        assert_eq!(api["tool_wire_policy"], "native_custom_tools");
        assert_eq!(api["apply_patch_tool_type"], "freeform");
        assert_eq!(api["model_enabled_overrides"]["gpt-5"], false);
        assert_eq!(api["capabilities"]["source"], "template_defaults");
        assert_eq!(api["catalog"]["source"], "bundled");
        assert_eq!(api["catalog"]["catalog"], "openai");
        assert!(api.get("remote_compaction_policy").is_none());

        let codex = serde_json::to_value(&accounts["codex-account"])?;
        assert_eq!(codex["authentication"], "chatGpt");
        assert_eq!(
            codex["chatgpt_account"]["issuer"],
            "https://auth.openai.com"
        );
        assert_eq!(codex["chatgpt_account"]["clientId"], "client-1");
        assert_eq!(codex["chatgpt_account"]["planUsageEnabled"], true);
        assert!(codex.get("remote_compaction_policy").is_none());
        Ok(())
    }

    #[test]
    fn schema_36_rejects_the_account_level_policy() {
        let document = schema_36_document("").replace(
            "protocol = \"open_ai\"\n",
            "protocol = \"open_ai\"\nremote_compaction_policy = \"enabled\"\n",
        );
        let error = load_main(Path::new("saved.toml"), &document)
            .err()
            .expect("the frozen account wire rejects the account level policy");
        assert!(
            error_mentions(&error, "remote_compaction_policy"),
            "{error:?}"
        );
    }

    #[test]
    fn schema_34_and_35_documents_keep_the_billing_upgrade_and_the_policy_conversion() -> Result<()>
    {
        for version in [34u32, 35] {
            let loaded = load_main(
                Path::new("saved.toml"),
                &schema_34_document(version, LOCAL_SELECTION),
            )?;
            assert_eq!(loaded.source_version, version);
            assert!(loaded.migrated);
            let accounts = &loaded.document.0.models.accounts;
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
            let encoded = loaded.document.encode()?;
            assert!(!encoded.contains("openai_compaction_mode"), "{encoded}");
        }
        Ok(())
    }

    #[test]
    fn migrated_documents_reload_as_the_current_schema() -> Result<()> {
        let loaded = load_main(
            Path::new("saved.toml"),
            &schema_36_document(LOCAL_SELECTION),
        )?;
        let encoded = loaded.document.encode()?;
        let again = load_main(Path::new("saved.toml"), &encoded)?;
        assert!(!again.migrated);
        assert_eq!(again.source_version, 37);
        assert_eq!(again.document, loaded.document);
        Ok(())
    }
}
