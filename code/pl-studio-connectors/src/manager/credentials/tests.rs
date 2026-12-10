use pl_studio_config::bot_credentials::{
    BotCredentialCapability, BotCredentialRef, BotCredentialRefKind, BotProtectedPayload,
    BotSecretVersion,
};
use pl_studio_config::credential::MemoryCredentialStore;
use std::sync::Arc;

#[test]
fn selected_system_secret_is_available_only_for_its_bot_and_app_identity() {
    let capability = BotCredentialCapability::new(Arc::new(MemoryCredentialStore::default()));
    let mut payload = BotProtectedPayload::default();
    payload
        .upsert(BotSecretVersion {
            id: "version-1".into(),
            bot_id: "bot-1".into(),
            app_id: "app-1".into(),
            secret: "secret-value".into(),
        })
        .unwrap();
    capability.persist_system("bot-1", &payload).unwrap();

    let selected = BotCredentialRef {
        kind: BotCredentialRefKind::System,
        version: "version-1".into(),
    };
    assert_eq!(
        capability
            .inspect_selected("bot-1", "app-1", Some(&selected))
            .unwrap()
            .secret
            .as_deref(),
        Some("secret-value")
    );
    assert!(
        capability
            .inspect_selected("bot-1", "different-app", Some(&selected))
            .is_err(),
        "a stored credential must not be returned for a different app identity"
    );
}

#[test]
fn missing_selected_reference_does_not_reveal_unselected_secret() {
    let capability = BotCredentialCapability::new(Arc::new(MemoryCredentialStore::default()));
    let mut payload = BotProtectedPayload::default();
    payload
        .upsert(BotSecretVersion {
            id: "version-1".into(),
            bot_id: "bot-1".into(),
            app_id: "app-1".into(),
            secret: "secret-value".into(),
        })
        .unwrap();
    capability.persist_system("bot-1", &payload).unwrap();

    let selected = BotCredentialRef::system("missing-version");
    let result = capability
        .inspect_selected("bot-1", "app-1", Some(&selected))
        .unwrap();
    assert_eq!(result.secret, None);
}
