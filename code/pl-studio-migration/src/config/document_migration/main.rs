use std::path::Path;
use std::sync::OnceLock;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use version_migrate::{IntoDomain, MigratesTo, Migrator, Versioned};

use super::account::Account;
use super::billing;
use super::wire::ModelDeclaration34;
use crate::toml_schema::{self, LoadedDocument};
use pl_studio_config::current_document::{MainDocument, VERSION_KEY, main_schema_version};
use pl_studio_config::document_wire::MainWire;

const ENTITY: &str = "studio-config";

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
    fn upgrade_billing(self) -> Result<MainDocument> {
        use pl_model::config::{AccountConfig, BillingKind, migrate_legacy_account_billing};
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
    let exact_content = billing::exact_price_tokens(content).map_err(|error| {
        toml_schema::migration_error(path, ENTITY, source, target, "read historical rates", error)
    })?;
    table = toml_schema::parse(path, &exact_content, ENTITY, target)?;
    let old =
        toml_schema::load_table::<MainV34, MainV35>(path, table, migrator()?, ENTITY, VERSION_KEY)?;
    let document = old.document.upgrade_billing().map_err(|error| {
        toml_schema::migration_error(
            path,
            ENTITY,
            source,
            target,
            "migrate billing policy",
            error,
        )
    })?;
    Ok(LoadedDocument {
        document,
        source_version: old.source_version,
        migrated: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "schema_version = 37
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
}
