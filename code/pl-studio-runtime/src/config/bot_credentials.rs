#[cfg(test)]
pub(super) mod test_support;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::credential::MemoryCredentialStore;
    use pl_studio_config::bot_credentials::{
        BotCredentialCapability, BotCredentialRef, BotProtectedPayload, BotSecretVersion,
    };
    use pl_studio_protocol::BotCredentialAvailability;

    fn encode_bot_payload(payload: &BotProtectedPayload) -> String {
        serde_json::to_string(payload).unwrap()
    }

    #[test]
    fn inspect_none_ref_does_not_revive_legacy_system_value() {
        let store = MemoryCredentialStore::default();
        store
            .persist_bot_protected(
                "bot-a",
                &encode_bot_payload(&BotProtectedPayload {
                    schema_version: BotProtectedPayload::default().schema_version,
                    versions: vec![BotSecretVersion {
                        id: "v1".into(),
                        bot_id: "bot-a".into(),
                        app_id: "cli_old".into(),
                        secret: "legacy".into(),
                    }],
                })
                .unwrap(),
            )
            .unwrap();
        let capability = BotCredentialCapability::new(std::sync::Arc::new(store));
        let selected = capability
            .inspect_selected("bot-a", "cli_old", None)
            .unwrap();
        assert_eq!(selected.availability, BotCredentialAvailability::Missing);
        assert!(selected.secret.is_none());
    }

    #[test]
    fn stored_requires_system_payload_and_matching_version() {
        let store = MemoryCredentialStore::default();
        let payload = BotProtectedPayload {
            schema_version: BotProtectedPayload::default().schema_version,
            versions: vec![BotSecretVersion {
                id: "v1".into(),
                bot_id: "bot-a".into(),
                app_id: "cli_a".into(),
                secret: "secret-a".into(),
            }],
        };
        store
            .persist_bot_protected("bot-a", &encode_bot_payload(&payload).unwrap())
            .unwrap();
        let capability = BotCredentialCapability::new(std::sync::Arc::new(store));
        let selected = capability
            .inspect_selected("bot-a", "cli_a", Some(&BotCredentialRef::system("v1")))
            .unwrap();
        assert_eq!(selected.availability, BotCredentialAvailability::Stored);
        assert_eq!(selected.secret.as_deref(), Some("secret-a"));
    }

    #[test]
    fn session_ref_reads_lease_even_when_system_has_another_version() {
        let store = MemoryCredentialStore::default();
        store
            .persist_bot_protected(
                "bot-a",
                &encode_bot_payload(&BotProtectedPayload {
                    schema_version: BotProtectedPayload::default().schema_version,
                    versions: vec![BotSecretVersion {
                        id: "sys".into(),
                        bot_id: "bot-a".into(),
                        app_id: "cli_a".into(),
                        secret: "system-secret".into(),
                    }],
                })
                .unwrap(),
            )
            .unwrap();
        store
            .lease_bot_protected(
                "bot-a",
                &encode_bot_payload(&BotProtectedPayload {
                    schema_version: BotProtectedPayload::default().schema_version,
                    versions: vec![BotSecretVersion {
                        id: "lease".into(),
                        bot_id: "bot-a".into(),
                        app_id: "cli_a".into(),
                        secret: "lease-secret".into(),
                    }],
                })
                .unwrap(),
            )
            .unwrap();
        let capability = BotCredentialCapability::new(std::sync::Arc::new(store));
        let selected = capability
            .inspect_selected("bot-a", "cli_a", Some(&BotCredentialRef::session("lease")))
            .unwrap();
        assert_eq!(
            selected.availability,
            BotCredentialAvailability::SessionOnly
        );
        assert_eq!(selected.secret.as_deref(), Some("lease-secret"));
    }

    #[test]
    fn system_unavailable_without_matching_lease_is_unavailable() {
        let (capability, store) = test_support::faulting_bot_capability();
        capability
            .persist_system(
                "bot-a",
                &BotProtectedPayload {
                    schema_version: BotProtectedPayload::default().schema_version,
                    versions: vec![BotSecretVersion {
                        id: "v1".into(),
                        bot_id: "bot-a".into(),
                        app_id: "cli_a".into(),
                        secret: "secret-a".into(),
                    }],
                },
            )
            .unwrap();
        store.set_system_unavailable(true);
        let selected = capability
            .inspect_selected("bot-a", "cli_a", Some(&BotCredentialRef::system("v1")))
            .unwrap();
        assert_eq!(
            selected.availability,
            BotCredentialAvailability::Unavailable
        );
        assert!(selected.secret.is_none());

        let (independent, _) = test_support::faulting_bot_capability();
        let absent = independent
            .inspect_selected("bot-a", "cli_a", Some(&BotCredentialRef::system("v1")))
            .unwrap();
        assert_eq!(absent.availability, BotCredentialAvailability::Missing);
        assert!(absent.secret.is_none());
    }
}
