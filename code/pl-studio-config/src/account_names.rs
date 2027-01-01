//! Shared user-level display-name admission, independent of routing identities.
use crate::{AcpDefinitionsSnapshot, AcpServiceDefinition, ConfigRuntimeError, StudioConfig};

/// Called while the configuration owner's command lock is held, before any durable work.
pub(crate) fn validate_native_names(
    previous: &StudioConfig,
    config: &StudioConfig,
    acp: &AcpDefinitionsSnapshot,
) -> Result<(), ConfigRuntimeError> {
    for (id, account) in &config.models.accounts {
        if previous
            .models
            .accounts
            .get(id)
            .is_some_and(|old| old.name == account.name)
        {
            continue;
        }
        let name = account.name.trim();
        if config
            .models
            .accounts
            .iter()
            .any(|(other_id, other)| other_id != id && other.name.trim() == name)
            || acp
                .definitions
                .values()
                .any(|entry| entry.definition.display_name.trim() == name)
        {
            return Err(ConfigRuntimeError::DuplicateAccountName);
        }
    }
    Ok(())
}

/// Only the same ACP key is self; a Native account with that key is still a competitor.
pub(crate) fn validate_acp_name(
    definition: &AcpServiceDefinition,
    config: &StudioConfig,
    acp: &AcpDefinitionsSnapshot,
) -> Result<(), ConfigRuntimeError> {
    if acp
        .definitions
        .get(&definition.id)
        .is_some_and(|entry| entry.definition.display_name == definition.display_name)
    {
        return Ok(());
    }
    let name = definition.display_name.trim();
    if config
        .models
        .accounts
        .values()
        .any(|account| account.name.trim() == name)
        || acp
            .definitions
            .iter()
            .any(|(id, entry)| id != &definition.id && entry.definition.display_name.trim() == name)
    {
        return Err(ConfigRuntimeError::DuplicateAccountName);
    }
    Ok(())
}

/// Preserve formatting and trailing comments on a string value when replacing only its name.
pub(crate) fn replace_name_value(item: &mut toml_edit::Item, name: &str) {
    let mut value = toml_edit::Value::from(name);
    if let Some(previous) = item.as_value() {
        *value.decor_mut() = previous.decor().clone();
    }
    *item = toml_edit::Item::Value(value);
}
