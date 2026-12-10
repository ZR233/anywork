pub(crate) use pl_studio_config::credential_commit::CredentialIntents;

#[cfg(test)]
mod tests {
    use super::CredentialIntents;
    use crate::config::{ConfigPaths, ConfigRuntime, ConfigRuntimeError, ConfigStore};
    use crate::mode::ThreadModeManager;
    use pl_studio_protocol::AccountAuthenticationIntent;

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
}
