use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use version_migrate::{IntoDomain, MigratesTo, Migrator, Versioned};

use super::account::{Account, Account36, Account37, Account38, Account39};
use super::billing;
use super::chatgpt;
use super::wire::ModelDeclaration34;
use crate::toml_schema::{self, LoadedDocument};
use pl_model::config::AccountConfig;
use pl_studio_config::current_document::{MainDocument, VERSION_KEY, main_schema_version};
use pl_studio_config::document_wire::{CurrentMainWire, MainWire, Models};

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

version!(MainV37, "37.0.0", CurrentMainWire<Account37>);

version!(MainV39, "39.0.0", CurrentMainWire<Account39>);
version!(MainV38, "38.0.0", CurrentMainWire<Account38>);

// The subscription upgrade is fallible: refuse invalid identity evidence.
impl MainV37 {
    fn migrate_subscriptions(self) -> Result<MainV38> {
        let mut document = serde_json::to_value(self.0)?;
        for account in document["models"]["accounts"]
            .as_object_mut()
            .context("invalid legacy account collection")?
            .values_mut()
        {
            chatgpt::migrate_account(account)?;
        }
        Ok(MainV38(serde_json::from_value(document)?))
    }
}

impl MainV38 {
    fn migrate_response_idle_timeout(self) -> Result<MainDocument> {
        let mut document = serde_json::to_value(self.0)?;
        for account in document["models"]["accounts"]
            .as_object_mut()
            .context("invalid legacy account collection")?
            .values_mut()
        {
            super::catalog::upgrade_account(account)?;
        }
        Ok(serde_json::from_value(document)?)
    }
}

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
            chatgpt::migrate_account(account)?;
            super::catalog::upgrade_account(account)?;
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
    if source == Some(39) {
        let frozen: MainV39 = toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)?;
        let mut document = serde_json::to_value(frozen.0)?;
        for account in document["models"]["accounts"]
            .as_object_mut()
            .context("invalid legacy accounts")?
            .values_mut()
        {
            super::catalog::upgrade_account(account).map_err(|error| {
                toml_schema::migration_error(
                    path,
                    ENTITY,
                    source,
                    target,
                    "migrate account model catalog",
                    error,
                )
            })?;
        }
        return Ok(LoadedDocument {
            document: serde_json::from_value(document)?,
            source_version: 39,
            migrated: true,
        });
    }
    if let Some(source_version @ (37 | 38)) = source {
        let frozen: MainV38 = if source_version == 37 {
            let old: MainV37 = toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)?;
            old.migrate_subscriptions().map_err(|error| {
                toml_schema::migration_error(
                    path,
                    ENTITY,
                    source,
                    target,
                    "migrate subscription bindings",
                    error,
                )
            })?
        } else {
            toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)?
        };
        let document = frozen.migrate_response_idle_timeout().map_err(|error| {
            toml_schema::migration_error(
                path,
                ENTITY,
                source,
                target,
                "migrate account response idle timeout",
                error,
            )
        })?;
        return Ok(LoadedDocument {
            document,
            source_version,
            migrated: true,
        });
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
    let document = super::legacy_document::migrate_legacy_main(legacy).map_err(|error| {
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
            let mut account = serde_json::to_value(&account)?;
            chatgpt::migrate_account(&mut account)?;
            super::catalog::upgrade_account(&mut account)?;
            let current: AccountConfig = serde_json::from_value(account)?;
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

    #[test]
    fn schema_38_preserves_account_fields_and_schema_39_round_trips_timeout() -> Result<()> {
        let path = Path::new("main.toml");
        let original = schema_36_document("")
            .replace("schema_version = 36", "schema_version = 38")
            .replace(
                "enabled = false",
                "enabled = false\nremote_compaction_policy = \"disabled\"",
            );
        let loaded = load_main(path, &original)?;
        assert_eq!(loaded.source_version, 38);
        assert!(loaded.migrated);
        let accounts = &loaded.document.0.models.accounts;
        assert_eq!(accounts[RESPONSES_ACCOUNT].name, "OpenAI");
        assert!(!accounts[CHAT_ACCOUNT].enabled);
        assert_eq!(
            accounts[CHAT_ACCOUNT].remote_compaction_policy,
            RemoteCompactionPolicy::Disabled
        );
        assert!(
            accounts
                .values()
                .all(|account| account.response_idle_timeout_secs.is_none())
        );
        let encoded = loaded.document.encode()?;
        assert!(encoded.contains("schema_version = 40"));
        assert!(!encoded.contains("response_idle_timeout_secs"));
        assert_eq!(load_main(path, &encoded)?.document, loaded.document);

        let configured = original.replace(
            "enabled = false",
            "enabled = false\nresponse_idle_timeout_secs = 45",
        );
        assert!(
            load_main(path, &configured).is_err(),
            "schema 38 must reject future fields"
        );
        let current = load_main(
            path,
            &configured.replace("schema_version = 38", "schema_version = 39"),
        )?;
        assert!(current.migrated);
        assert_eq!(
            current.document.0.models.accounts[CHAT_ACCOUNT].response_idle_timeout_secs,
            Some(45)
        );
        assert!(
            current
                .document
                .encode()?
                .contains("response_idle_timeout_secs = 45")
        );
        Ok(())
    }

    #[test]
    fn schema_39_combines_model_edits_and_keeps_open_effort_strings() -> Result<()> {
        let path = Path::new("main.toml");
        let original = schema_36_document("")
            .replace("schema_version = 36", "schema_version = 39")
            .replace("enabled = false", "enabled = false\nmodel_enabled_overrides = { future = false }")
            + r#"
connection_overrides = { future = "http" }
auto_compact_overrides = { future = 12000 }
[[models.accounts.ACCOUNT.catalog.additional_models]]
base = { slug = "future", supported_reasoning_levels = [{effort = "Ultra-vNext"}], default_reasoning_level = "Ultra-vNext", context_window = 16000 }
extra = { max_output_tokens = 1024 }
reference_usd_per_mtok = { input = "0.2", output = "0.8" }
"#.replace("ACCOUNT",CHAT_ACCOUNT).as_str();
        let loaded = load_main(path, &original)?;
        let account = &loaded.document.0.models.accounts[CHAT_ACCOUNT];
        let patch = &account.catalog.models["future"];
        assert!(patch.manual && patch.reference_usd_per_mtok.is_some());
        assert_eq!(patch.enabled, Some(false));
        assert!(patch.connection.is_some());
        assert_eq!(patch.auto_compact_limit, Some(12000));
        let model = account
            .editable_models()?
            .into_iter()
            .find(|m| m.spec.metadata.model_id == "future")
            .unwrap();
        let effort = model.effort_parameter().unwrap();
        assert_eq!(effort.default.as_deref(), Some("Ultra-vNext"));
        let assignment = &effort.wire["Ultra-vNext"].set[0];
        assert_eq!(assignment.path, "reasoning_effort");
        assert_eq!(assignment.value, "Ultra-vNext");
        let encoded = loaded.document.encode()?;
        assert!(
            !encoded.contains("model_enabled_overrides") && !encoded.contains("additional_models")
        );
        assert_eq!(load_main(path, &encoded)?.document, loaded.document);
        assert!(
            load_main(
                path,
                &original.replace("schema_version = 39", "schema_version = 40")
            )
            .is_err()
        );
        Ok(())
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
    fn load_main_rejects_retired_and_invalid_headers_fail_closed() {
        let future = format!(
            "schema_version = {}\n",
            pl_studio_config::STUDIO_CONFIG_SCHEMA_VERSION + 1
        );
        for raw in [
            "schema_version = 0
",
            "schema_version = 18
",
            "schema_version = 33
",
            future.as_str(),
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
             clientId = \"app_EMoamEEZ73f0CkXaXp7hrann\"\n\
             email = \"user@example.test\"\n\
             planUsageEnabled = true\n\
             \n\
             [models.accounts.codex-account.chatgpt_account.codex]\n\
             accountId = \"old-workspace\"\n\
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
        assert_eq!(api["catalog"]["models"]["gpt-5"]["enabled"], false);
        assert_eq!(api["capabilities"]["source"], "template_defaults");
        assert!(api["catalog"].get("source").is_none());
        assert_eq!(api["catalog"]["bundled"], "openai");
        assert!(api.get("remote_compaction_policy").is_none());

        let codex = serde_json::to_value(&accounts["codex-account"])?;
        assert_eq!(codex["authentication"], "chatGpt");
        assert_eq!(
            codex["chatgpt_account"]["issuer"],
            "https://auth.openai.com"
        );
        assert_eq!(codex["chatgpt_account"]["issuedClientId"], "");
        assert_eq!(codex["chatgpt_account"]["subject"], "subject-1");
        assert_eq!(codex["chatgpt_needs_migration"], true);
        assert!(codex["chatgpt_account"].get("codex").is_none());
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
        assert_eq!(
            again.source_version,
            pl_studio_config::STUDIO_CONFIG_SCHEMA_VERSION
        );
        assert_eq!(again.document, loaded.document);
        Ok(())
    }

    const SCHEMA_37: &str = r#"
schema_version = 37

[mode_model_routes."mode.auto"]
account_id = "old"
model_id = "retained-model"

[runtime]
remote_mount_enabled = false

[models.accounts.api]
name = "Custom API"
base_url = "https://api.example.test/v1"
protocol = "open_ai"
authentication = "apiKey"
bearer_token_env = "CUSTOM_API_KEY"
remote_compaction_policy = "enabled"

[models.accounts.api.catalog]
source = "bundled"
catalog = "openai"

[models.accounts.siwc]
name = "Existing SIWC"
template = "openai"
base_url = "https://api.openai.com/v1"
protocol = "open_ai"
authentication = "chatGpt"
remote_compaction_policy = "enabled"

[models.accounts.siwc.catalog]
source = "bundled"
catalog = "openai"

[models.accounts.siwc.chatgpt_account]
issuer = "https://auth.openai.com"
subject = "siwc-subject"
clientId = "issued-siwc-id"
email = "siwc@example.test"
planUsageEnabled = true

[models.accounts.old]
name = "Old connection"
template = "openai"
base_url = "https://chatgpt.com/backend-api/codex"
protocol = "open_ai"
authentication = "chatGpt"
remote_compaction_policy = "enabled"

[models.accounts.old.catalog]
source = "bundled"
catalog = "openai"

[models.accounts.old.chatgpt_account]
issuer = "https://auth.openai.com"
subject = "old-subject"
clientId = "app_EMoamEEZ73f0CkXaXp7hrann"
email = "old@example.test"
planUsageEnabled = true

[models.accounts.old.chatgpt_account.codex]
accountId = "old-workspace"
"#;

    // The display/route slug was deliberately different from the provider's request
    // model ID. This was valid before SIWC required exact official slugs.
    const RETIRED_MODEL_ALIAS: &str = r#"
[[models.accounts.old.catalog.additional_models]]
base.slug = "retained-model"
extra.binding.request.api_model = "official-old-slug"
extra.binding.request.headers.X-Account-Id = "old-workspace"
"#;

    fn assert_retired_alias_preserved(account: &AccountConfig) -> Result<()> {
        let declaration = &account.catalog.models["retained-model"];
        assert_eq!(declaration.api_model.as_deref(), Some("official-old-slug"));
        assert_eq!(
            declaration.headers.as_ref().unwrap()["X-Account-Id"],
            "old-workspace"
        );
        assert!(account.selectable_catalog(None)?.is_empty());
        Ok(())
    }

    #[test]
    fn schema_37_preserves_references_without_admitting_retired_models() -> Result<()> {
        let path = Path::new("saved.toml");
        // Keep the unavailable override in this regression. The protected credential
        // test below exercises a different failure after document validation succeeds.
        let source = format!(
            "{SCHEMA_37}{RETIRED_MODEL_ALIAS}\n[models.accounts.old.model_enabled_overrides]\nwithdrawn-model = true\n"
        );
        let loaded = load_main(path, &source)?;
        assert_eq!(loaded.source_version, 37);
        assert!(loaded.migrated);
        let accounts = &loaded.document.0.models.accounts;
        assert_eq!(accounts["api"].base_url, "https://api.example.test/v1");
        assert_eq!(
            accounts["api"].bearer_token_env.as_deref(),
            Some("CUSTOM_API_KEY")
        );
        assert_eq!(
            accounts["api"].remote_compaction_policy,
            RemoteCompactionPolicy::Enabled
        );
        for id in ["siwc", "old"] {
            assert!(accounts[id].uses_chatgpt_subscription());
            assert_eq!(
                accounts[id].remote_compaction_policy,
                RemoteCompactionPolicy::Enabled
            );
        }
        let siwc = accounts["siwc"].chatgpt_account.as_ref().unwrap();
        assert_eq!(siwc.issuer, "https://auth.openai.com");
        assert_eq!(siwc.subject, "siwc-subject");
        assert_eq!(siwc.issued_client_id, "issued-siwc-id");
        assert!(siwc.granted_scopes.is_empty());
        assert!(!accounts["siwc"].chatgpt_needs_migration);
        let old = &accounts["old"];
        assert_eq!(old.name, "Old connection");
        assert_eq!(old.chatgpt_account.as_ref().unwrap().subject, "old-subject");
        assert_eq!(old.base_url, "https://api.openai.com/v1");
        assert!(old.chatgpt_needs_migration);
        assert!(old.discovery_profile()?.is_none());
        assert_retired_alias_preserved(old)?;
        assert_eq!(
            serde_json::to_value(old)?["catalog"]["models"]["withdrawn-model"]["enabled"],
            true
        );
        let config = loaded
            .document
            .clone()
            .into_desired_config(|| Ok(Default::default()))?;
        let route = config.mode_model_routes.values().next().unwrap();
        assert_eq!(route.account_id.as_str(), "old");
        assert_eq!(route.model_id, "retained-model");
        assert!(matches!(
            config.models.route_availability(route)?,
            pl_model::config::ModelRouteAvailability::ModelUnavailable { .. }
        ));
        assert_eq!(config.runtime.remote_mount_enabled, Some(false));
        let encoded = loaded.document.encode()?;
        assert!(!encoded.contains("accountId ="));
        assert!(encoded.contains("official-old-slug"));
        assert!(!encoded.contains("app_EMoamEEZ73f0CkXaXp7hrann"));
        let again = load_main(path, &encoded)?;
        assert_eq!(again.source_version, 40);
        assert!(!again.migrated);
        assert_eq!(again.document, loaded.document);
        Ok(())
    }

    #[test]
    fn schema_37_does_not_infer_authentication_from_subscription_url() {
        let path = Path::new("saved.toml");
        let inconsistent = SCHEMA_37.replace("issued-siwc-id", "app_EMoamEEZ73f0CkXaXp7hrann");
        let error = load_main(path, &inconsistent)
            .err()
            .expect("reject fixed client without metadata");
        assert!(error_mentions(
            &error,
            "conflicting historical ChatGPT client"
        ));
        let inconsistent =
            SCHEMA_37.replace("https://api.openai.com/v1", "https://api.example.test/v1");
        let error = load_main(path, &inconsistent)
            .err()
            .expect("reject non-public SIWC resource");
        assert!(error_mentions(&error, "invalid historical SIWC resource"));
    }

    #[test]
    fn schema_37_migrates_only_owned_protected_credentials_in_the_same_commit() -> Result<()> {
        use crate::config::schema_migration::{prepare_for_startup, resume_for_startup};
        use pl_studio_config::ConfigPaths;
        use pl_studio_config::credential::{CredentialStore, MemoryCredentialStore};
        use pl_studio_config::ports::{AgentDefinitionCatalog, BuiltinChildAgent};
        use std::collections::BTreeSet;
        use std::fs;

        struct EmptyAgents;
        impl AgentDefinitionCatalog for EmptyAgents {
            fn validate_startup_entries(&self) -> Result<()> {
                Ok(())
            }
            fn child_ids(&self) -> pl_protocol::Result<BTreeSet<String>> {
                Ok(BTreeSet::new())
            }
            fn children(&self) -> pl_protocol::Result<Vec<BuiltinChildAgent>> {
                Ok(Vec::new())
            }
            fn child(&self, _: &str) -> pl_protocol::Result<Option<BuiltinChildAgent>> {
                Ok(None)
            }
            fn is_root_definition_id(&self, _: &str) -> bool {
                false
            }
        }

        let home = tempfile::tempdir()?;
        let paths = ConfigPaths::from_config_dir(home.path());
        let source = format!("{SCHEMA_37}{RETIRED_MODEL_ALIAS}");
        let original = source.as_bytes();
        fs::write(paths.config_file(), original)?;
        let credentials = MemoryCredentialStore::default();
        let registrations = chatgpt::registrations(&source)?;
        let make_record = |id: &str| -> Result<String> {
            Ok(serde_json::json!({
                "schemaVersion": 1,
                "registrationId": format!("old-generation-{id}"),
                "account": registrations[id],
                "extAgentHostId": "urn:uuid:00000000-0000-4000-8000-000000000001",
                "accessToken": "synthetic-old-access",
                "refreshToken": "synthetic-old-refresh",
                "idToken": "synthetic-old-id",
                "scopes": ["chatgpt.tokens.use.direct"],
                "expiresAt": 4102444800_i64,
                "earliestRefreshAt": 4102444700_i64,
                "refreshInFlight": id == "siwc",
            })
            .to_string())
        };
        let siwc = make_record("siwc")?;
        let old = make_record("old")?;
        credentials.save_strict("api", "synthetic-api-key")?;
        credentials.save_strict("siwc", &siwc)?;
        credentials.save_strict("old", "unknown-material")?;

        let write = |path: &Path, bytes: &[u8]| {
            pl_tool::workspace::write_file_atomically(path, bytes).map_err(Into::into)
        };
        let error = prepare_for_startup(&paths, &credentials, Some(original), &write, &EmptyAgents)
            .expect_err("unknown material must stop the operation");
        assert!(
            error_mentions(&error, "historical ChatGPT protected record"),
            "{error:#}"
        );
        assert_eq!(fs::read(paths.config_file())?, original);
        assert_eq!(
            credentials.load_strict("old")?.as_deref(),
            Some("unknown-material")
        );
        assert_eq!(
            credentials.load_strict("siwc")?.as_deref(),
            Some(siwc.as_str())
        );

        credentials.save_strict("old", &siwc)?;
        let error = resume_for_startup(&paths, &credentials, &EmptyAgents)
            .expect_err("a recognized record belonging to another registration must be preserved");
        assert!(
            error_mentions(&error, "historical ChatGPT protected record"),
            "{error:#}"
        );
        assert_eq!(fs::read(paths.config_file())?, original);
        assert_eq!(
            credentials.load_strict("old")?.as_deref(),
            Some(siwc.as_str())
        );
        assert_eq!(
            credentials.load_strict("siwc")?.as_deref(),
            Some(siwc.as_str())
        );

        credentials.save_strict("old", &old)?;
        resume_for_startup(&paths, &credentials, &EmptyAgents)?;
        let candidate = fs::read_to_string(paths.config_file())?;
        let current = load_main(paths.config_file(), &candidate)?;
        assert_eq!(current.source_version, 40);
        assert_retired_alias_preserved(&current.document.0.models.accounts["old"])?;
        let route = &current.document.0.mode_model_routes["mode.auto"];
        assert_eq!(route.account_id, "old");
        assert_eq!(route.model_id, "retained-model");
        assert!(credentials.load_strict("old")?.is_none());
        assert_eq!(
            credentials.load_strict("api")?.as_deref(),
            Some("synthetic-api-key")
        );
        let retained: serde_json::Value =
            serde_json::from_str(&credentials.load_strict("siwc")?.unwrap())?;
        assert_eq!(retained["schemaVersion"], 2);
        assert_eq!(retained["issuedClientId"], "issued-siwc-id");
        assert_eq!(retained["credentialGeneration"], "old-generation-siwc");
        assert_eq!(retained["accessToken"], "synthetic-old-access");
        assert_eq!(retained["expiresAt"], 4102444800_i64);
        assert_eq!(retained["refreshInFlight"], true);
        resume_for_startup(&paths, &credentials, &EmptyAgents)?;
        prepare_for_startup(
            &paths,
            &credentials,
            Some(candidate.as_bytes()),
            &write,
            &EmptyAgents,
        )?;
        assert_eq!(fs::read(paths.config_file())?, candidate.as_bytes());
        assert!(credentials.load_strict("old")?.is_none());
        Ok(())
    }
}
