pub(crate) use pl_studio_config::credential_commit::CredentialIntents;

#[cfg(test)]
mod tests {
    use super::CredentialIntents;
    use crate::config::credential::{CredentialStore, MemoryCredentialStore};
    use crate::config::{ConfigPaths, ConfigRuntime, ConfigRuntimeError, ConfigStore};
    use crate::mode::ThreadModeManager;
    use pl_studio_protocol::AccountAuthenticationIntent;
    use std::sync::Arc;

    #[test]
    fn stale_credential_aware_commit_preserves_the_latest_configuration() {
        let home = tempfile::tempdir().unwrap();
        let runtime = ConfigRuntime::initialize_current_for_test(
            ConfigStore::new(
                ConfigPaths::from_config_dir(home.path()),
                crate::config::test_config_environment(),
            ),
            crate::config::test_thread_mode_registry(ThreadModeManager::default()),
        )
        .unwrap();
        let baseline = runtime.read().unwrap();

        let committed = runtime
            .update_with_credential_intents(
                baseline.revision,
                CredentialIntents::for_account("openai", &AccountAuthenticationIntent::Keep),
                |desired, _| {
                    let mut updated = desired.clone();
                    updated.instructions.user = "latest committed instructions".into();
                    Ok(updated)
                },
            )
            .unwrap();

        let stale = runtime.update_with_credential_intents(
            baseline.revision,
            CredentialIntents::for_account("openai", &AccountAuthenticationIntent::Keep),
            |desired, _| {
                let mut updated = desired.clone();
                updated.instructions.user = "must not overwrite latest".into();
                Ok(updated)
            },
        );
        assert!(matches!(
            stale,
            Err(ConfigRuntimeError::StaleRevision {
                expected,
                actual
            }) if expected == baseline.revision && actual == committed.revision
        ));

        let current = runtime.read().unwrap();
        assert_eq!(current.revision, committed.revision);
        assert_eq!(
            current.canonical_config().instructions.user,
            "latest committed instructions"
        );
    }

    #[test]
    fn failed_settings_replace_restores_the_previously_stored_api_credential() {
        let home = tempfile::tempdir().unwrap();
        let paths = ConfigPaths::from_config_dir(home.path());
        let credentials = Arc::new(MemoryCredentialStore::default());
        let store = ConfigStore::with_credential_store(
            paths.clone(),
            credentials.clone(),
            crate::config::test_config_environment(),
        );
        let mut initial = crate::config::StudioConfig::default_config().unwrap();
        let mut account = pl_model::config::builtin_account_catalog()
            .unwrap()
            .templates
            .into_iter()
            .find(|entry| entry.id.as_str() == "openai")
            .unwrap()
            .account;
        account.bearer_token = Some("synthetic-old-api-token".into());
        account.bearer_token_env = None;
        let account_id = pl_model::config::AccountId::new("rollback-test").unwrap();
        initial.models.accounts.insert(account_id.clone(), account);
        store.save(&initial).unwrap();

        let runtime = ConfigRuntime::initialize_current_for_test(
            store,
            crate::config::test_thread_mode_registry(ThreadModeManager::default()),
        )
        .unwrap();
        let baseline = runtime.read().unwrap();
        let config_file = paths.config_file();
        std::fs::remove_file(&config_file).unwrap();
        std::fs::create_dir(&config_file).unwrap();

        let result = runtime.update(baseline.revision, |desired| {
            let mut candidate = desired.clone();
            candidate
                .models
                .accounts
                .get_mut(&account_id)
                .unwrap()
                .bearer_token = Some("synthetic-new-api-token".into());
            Ok(candidate)
        });

        assert!(result.is_err(), "a directory cannot replace config.toml");
        assert_eq!(
            credentials.load(account_id.as_str()).unwrap().as_deref(),
            Some("synthetic-old-api-token")
        );
        let current = runtime.read().unwrap();
        assert_eq!(current.revision, baseline.revision);
        assert_eq!(
            current.canonical_config().models.accounts[&account_id]
                .bearer_token
                .as_deref(),
            Some("synthetic-old-api-token")
        );
    }
}
