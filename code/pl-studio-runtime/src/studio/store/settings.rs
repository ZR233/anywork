//! Product setting API over the storage-owned document.
use super::StudioStore;
use anyhow::Result;
#[cfg(test)]
use pl_studio_storage::settings::SettingsStore;
pub(in crate::studio) use pl_studio_storage::settings::payload;

impl StudioStore {
    pub async fn save_setting(&self, key: &str, value: &str) -> Result<()> {
        self.product().settings_store().put(key, value).await
    }

    pub async fn load_setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self.product().settings_store().get(key))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use pl_studio_config::toml_schema;
    use pl_studio_migration::settings::migration::load_document;
    use std::path::Path;

    const LEGACY_V2: &str = r#"{"state":{"kind":"ready","data":{"revision":19,"updatedAt":22,"lastCheckedAt":22,"value":{"configFingerprint":"legacy-inputs","usages":[{"accountId":"legacy-balance","revision":9,"updatedAt":22,"lastOperationId":"legacy-check","state":{"kind":"ready","data":{"data":{"kind":"deepSeekBalance","data":{"is_available":true,"balances":[{"currency":"USD","total_balance":"1.000001","granted_balance":"0.000001","topped_up_balance":"1.000000"},{"currency":"CNY","total_balance":"7.25","granted_balance":"2.00","topped_up_balance":"5.25"}]}}}}}]}}}}"#;

    const LEGACY_V3: &str = r#"{"formatVersion":3,"revision":5,"updatedAt":77,"accounts":[{"queryIdentity":"identity-a","observation":{"accountId":"acct-1","queryRevision":2,"revision":3,"phase":"succeeded","operationId":null,"checkedAt":76,"failure":null,"lastGood":null}}],"legacyUnbound":null}"#;

    fn v1_content(value: &str) -> String {
        format!(
            "schemaVersion = 1\nrevision = 7\n\n[[entries]]\nkey = 'observed:accountUsage:v2'\nvalue = '{value}'\nupdatedAt = 42\n\n[[entries]]\nkey = 'unrelated.setting'\nvalue = 'keep me exactly'\nupdatedAt = 43\n"
        )
    }

    fn read_table(path: &Path) -> toml::Table {
        let content = std::fs::read_to_string(path).expect("settings file is readable");
        toml::from_str(&content).expect("settings file is valid TOML")
    }

    #[tokio::test]
    async fn loads_v2_account_usage_with_float_quotas_without_rewriting() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("settings.toml");
        let content = r#"schemaVersion = 2
revision = 7

[[entries]]
key = "observed:accountUsage:v2"
updatedAt = 76
value = '''
{"revision":5,"updatedAt":76,"accounts":[{"queryIdentity":"identity-a","observation":{"accountId":"acct-1","queryRevision":2,"revision":3,"phase":"succeeded","checkedAt":76,"lastGood":{"checkedAt":76,"value":{"kind":"subscription","level":"Plus","quotas":[{"window":{"kind":"fiveHour"},"percentage":12.5,"used":0.5,"total":4.0,"remaining":3.5,"details":[{"name":"requests","percentage":12.5}]}]}}}}]}
'''
"#;
        std::fs::write(&path, content)?;

        let store = SettingsStore::load(path.clone(), load_document).await?;
        let saved = store.get(payload::KEY).context("account usage survives")?;
        let parsed = payload::parse_current(&saved)?;
        let last_good = parsed.accounts[0].observation.last_good.as_ref().unwrap();
        let crate::AccountUsageValue::Subscription { quotas, .. } = &last_good.value else {
            panic!("expected a subscription quota");
        };
        assert_eq!(quotas[0].percentage, 12.5);
        assert_eq!(quotas[0].remaining, Some(3.5));
        assert_eq!(quotas[0].details[0].percentage, Some(12.5));
        assert_eq!(std::fs::read_to_string(path)?, content);
        Ok(())
    }

    #[tokio::test]
    async fn historical_payload_failure_keeps_its_typed_source() {
        let Err(error) = load_document(Path::new("settings.toml"), &v1_content("invalid json"))
        else {
            panic!("invalid nested JSON must fail before committing");
        };
        assert!(error.is::<toml_schema::DocumentMigrationFailed>());
        assert!(error.chain().any(|cause| cause.is::<serde_json::Error>()));
    }

    #[tokio::test]
    async fn fresh_install_persists_current_document() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("settings.toml");
        let store = SettingsStore::load(path.clone(), load_document).await?;
        store.persist_if_absent().await?;
        let table = read_table(&path);
        assert_eq!(table["schemaVersion"].as_integer(), Some(2));
        assert_eq!(table["revision"].as_integer(), Some(1));
        match table.get("entries") {
            None => {}
            Some(value) => assert!(value.as_array().is_some_and(Vec::is_empty)),
        }
        Ok(())
    }

    #[tokio::test]
    async fn migrates_v1_once_preserving_revisions_and_unknown_entries() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("settings.toml");
        std::fs::write(&path, v1_content(LEGACY_V2))?;

        let store = SettingsStore::load(path.clone(), load_document).await?;
        let table = read_table(&path);
        assert_eq!(table["schemaVersion"].as_integer(), Some(2));
        assert_eq!(table["revision"].as_integer(), Some(7));
        let entries = table["entries"].as_array().expect("entries survive");
        assert_eq!(entries.len(), 2);
        let usage = entries[0].as_table().expect("usage entry");
        assert_eq!(usage["key"].as_str(), Some(payload::KEY));
        assert_eq!(usage["updatedAt"].as_integer(), Some(42));
        let migrated = payload::parse_current(usage["value"].as_str().expect("value survives"))
            .expect("known key holds the current payload");
        assert_eq!(migrated.revision, 19);
        assert_eq!(migrated.updated_at, 22);
        assert!(migrated.accounts.is_empty());
        assert_eq!(migrated.legacy_unbound.as_deref(), Some(LEGACY_V2));
        let unrelated = entries[1].as_table().expect("unrelated entry");
        assert_eq!(unrelated["key"].as_str(), Some("unrelated.setting"));
        assert_eq!(unrelated["value"].as_str(), Some("keep me exactly"));
        assert_eq!(unrelated["updatedAt"].as_integer(), Some(43));
        assert_eq!(
            store.get(payload::KEY).as_deref(),
            Some(usage["value"].as_str().expect("value survives"))
        );

        // The persisted current document reopens as a pure read without rewriting.
        let before = std::fs::read(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let original = std::fs::metadata(temp.path())?.permissions();
            let mut readonly = original.clone();
            readonly.set_mode(0o555);
            std::fs::set_permissions(temp.path(), readonly)?;
            let reopened = SettingsStore::load(path.clone(), load_document).await;
            std::fs::set_permissions(temp.path(), original)?;
            reopened?;
        }
        #[cfg(not(unix))]
        {
            SettingsStore::load(path.clone(), load_document).await?;
        }
        assert_eq!(std::fs::read(&path)?, before);
        Ok(())
    }

    #[tokio::test]
    async fn migrates_v3_payload_without_its_embedded_version() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("settings.toml");
        std::fs::write(&path, v1_content(LEGACY_V3))?;
        let store = SettingsStore::load(path.clone(), load_document).await?;
        let table = read_table(&path);
        assert_eq!(table["schemaVersion"].as_integer(), Some(2));
        let value = table["entries"][0]["value"]
            .as_str()
            .expect("value survives");
        let payload = payload::parse_current(value).expect("current payload");
        assert_eq!(payload.revision, 5);
        assert_eq!(payload.updated_at, 77);
        assert_eq!(payload.accounts.len(), 1);
        assert_eq!(payload.accounts[0].query_identity, "identity-a");
        assert_eq!(payload.accounts[0].observation.account_id, "acct-1");
        assert_eq!(payload.legacy_unbound, None);
        assert_eq!(store.get(payload::KEY).as_deref(), Some(value));
        Ok(())
    }

    #[tokio::test]
    async fn failing_candidates_preserve_the_original_bytes() -> Result<()> {
        let candidates: Vec<String> = vec![
            "schemaVersion = 9\nrevision = 7\nentries = []\n".to_string(),
            v1_content(r#"{"formatVersion":999,"futurePayload":"preserve exactly"}"#),
            v1_content(
                r#"{"formatVersion":3,"revision":5,"updatedAt":77,"accounts":[{"queryIdentity":"a","observation":{"accountId":"dup","queryRevision":1,"revision":1,"phase":"unchecked","operationId":null,"checkedAt":null,"failure":null,"lastGood":null}},{"queryIdentity":"b","observation":{"accountId":"dup","queryRevision":1,"revision":1,"phase":"unchecked","operationId":null,"checkedAt":null,"failure":null,"lastGood":null}}],"legacyUnbound":null}"#,
            ),
            "schemaVersion = 1\nrevision = 0\nentries = []\n".to_owned(),
            "schemaVersion = 1\nrevision = 7\n\n[[entries]]\nkey = ''\nvalue = 'x'\nupdatedAt = 1\n"
                .to_owned(),
        ];
        for content in candidates {
            let temp = tempfile::tempdir()?;
            let path = temp.path().join("settings.toml");
            std::fs::write(&path, &content)?;
            let error = match SettingsStore::load(path.clone(), load_document).await {
                Ok(_) => panic!("invalid candidate must fail the whole document"),
                Err(error) => error,
            };
            assert!(
                error
                    .chain()
                    .any(|cause| cause
                        .is::<pl_studio_config::toml_schema::DocumentMigrationFailed>()),
                "expected a typed migration failure, got: {error:#}"
            );
            assert_eq!(std::fs::read(&path)?, content.as_bytes());
        }
        Ok(())
    }

    #[tokio::test]
    async fn put_validates_the_known_key_payload_boundary() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("settings.toml");
        let store = SettingsStore::load(path.clone(), load_document).await?;
        assert!(store.put(payload::KEY, LEGACY_V3).await.is_err());
        assert!(store.put(payload::KEY, "invalid json").await.is_err());
        assert!(!path.exists(), "rejected puts must not touch the document");
        let current = r#"{"revision":1,"updatedAt":9,"accounts":[]}"#;
        store.put(payload::KEY, current).await?;
        let first = std::fs::read_to_string(&path)?;
        let table = toml::from_str::<toml::Table>(&first).expect("valid TOML");
        assert_eq!(table["schemaVersion"].as_integer(), Some(2));
        assert_eq!(table["revision"].as_integer(), Some(2));
        assert_eq!(store.get(payload::KEY).as_deref(), Some(current));
        // Idempotent no-op: same value does not bump the revision or rewrite the file.
        store.put(payload::KEY, current).await?;
        assert_eq!(std::fs::read_to_string(&path)?, first);
        Ok(())
    }
}
