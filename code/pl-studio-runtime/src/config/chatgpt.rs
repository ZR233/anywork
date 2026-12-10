#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ConfigPaths, ConfigStore};
    use std::sync::Arc;

    #[test]
    fn chatgpt_protected_store_lock_identity_is_shared_across_configuration_homes() {
        use super::super::ConfigPaths;
        use super::super::credential::{MemoryCredentialStore, SystemCredentialStore};
        let home = tempfile::tempdir().unwrap();
        let first_paths = ConfigPaths::from_config_dir(home.path().join("first"));
        let second_paths = ConfigPaths::from_config_dir(home.path().join("second"));
        let system = Arc::new(SystemCredentialStore::default());
        let first = ConfigStore::with_credential_store(first_paths.clone(), system.clone());
        let second = ConfigStore::with_credential_store(second_paths.clone(), system);
        let first_lock = first.chatgpt_lock_path("same-protected-account").unwrap();
        let second_lock = second.chatgpt_lock_path("same-protected-account").unwrap();
        assert_eq!(first_lock, second_lock);
        assert!(
            first_lock.starts_with(
                dirs::data_local_dir()
                    .unwrap()
                    .join("anywork/credential-locks")
            )
        );
        assert!(!first_lock.starts_with(home.path()));
        assert_ne!(
            first_lock,
            second
                .chatgpt_lock_path("another-protected-account")
                .unwrap()
        );
        // No system keyring IO or writes to the real user data root. The isolated protected
        // store follows the same owner-level namespace and proves actual file-lock exclusion.
        let memory = Arc::new(MemoryCredentialStore::default());
        let first = ConfigStore::with_credential_store(first_paths, memory.clone());
        let second = ConfigStore::with_credential_store(second_paths, memory);
        let first_path = first.chatgpt_lock_path("same-protected-account").unwrap();
        let second_path = second.chatgpt_lock_path("same-protected-account").unwrap();
        assert_eq!(first_path, second_path);
        std::fs::create_dir_all(first_path.parent().unwrap()).unwrap();
        let open = |path| {
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(path)
                .unwrap()
        };
        let first = open(&first_path);
        let second = open(&second_path);
        fs4::FileExt::try_lock(&first).unwrap();
        assert!(matches!(
            fs4::FileExt::try_lock(&second),
            Err(fs4::TryLockError::WouldBlock)
        ));
        drop(first);
        fs4::FileExt::try_lock(&second).unwrap();
    }

    #[test]
    fn chatgpt_host_identity_is_stable_protected_and_invalid_data_is_not_replaced() {
        let home = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(
            super::super::ConfigPaths::from_config_dir(home.path()),
            crate::config::test_config_environment(),
        );
        let first = store.chatgpt_host_id().unwrap();
        assert!(uuid::Uuid::parse_str(first.strip_prefix("urn:uuid:").unwrap()).is_ok());
        let restarted = ConfigStore::new(
            super::super::ConfigPaths::from_config_dir(home.path()),
            crate::config::test_config_environment(),
        );
        assert_eq!(restarted.chatgpt_host_id().unwrap(), first);
        let file = home.path().join("data/chatgpt-host.toml");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let malformed = "schema_version = 1\next_agent_host_id = 'urn:uuid:not-a-uuid'\n";
        std::fs::write(&file, malformed).unwrap();
        assert!(restarted.chatgpt_host_id().is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), malformed);
    }
}
