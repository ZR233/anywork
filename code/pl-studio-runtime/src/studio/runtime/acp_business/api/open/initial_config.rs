use pl_acp::session::{self, schema::*};

use crate::studio::DraftAcpSelection;

pub(super) async fn apply(
    session: &session::Session,
    selections: &[DraftAcpSelection],
    textual_config: &[(String, String)],
    legacy_mode: Option<SessionModeId>,
) -> Result<(), session::Error> {
    if let Some(mode) = &legacy_mode {
        let snapshot = session.snapshot().await?;
        if snapshot.config_options.is_some()
            || !snapshot
                .modes
                .is_some_and(|modes| modes.available_modes.iter().any(|item| item.id == *mode))
        {
            return Err(session::Error::InvalidOption);
        }
        session.set_mode(mode.clone()).await?;
    }

    enum Requested<'a> {
        Typed(&'a SessionConfigOptionValue),
        Text(&'a str),
    }
    let mut pending: Vec<_> = if textual_config.is_empty() {
        selections
            .iter()
            .map(|selection| (selection.id.clone(), Requested::Typed(&selection.value)))
            .collect()
    } else {
        textual_config
            .iter()
            .map(|(id, value)| (SessionConfigId::new(id.clone()), Requested::Text(value)))
            .collect()
    };
    let mut applied = std::collections::HashMap::new();
    while !pending.is_empty() {
        let snapshot = session.snapshot().await?;
        let options = snapshot
            .config_options
            .ok_or(session::Error::InvalidOption)?;
        let (index, option) = if textual_config.is_empty() {
            pending
                .iter()
                .enumerate()
                .filter_map(|(index, (id, _))| {
                    options
                        .iter()
                        .enumerate()
                        .find(|(_, option)| option.id == *id)
                        .map(|(order, option)| (index, order, option))
                })
                .min_by_key(|(_, order, option)| (priority(option.category.as_ref()), *order))
                .map(|(index, _, option)| (index, option))
        } else {
            // Command-line assignments keep their explicit order and may repeat an ID.
            options
                .iter()
                .find(|option| option.id == pending[0].0)
                .map(|option| (0, option))
        }
        .ok_or(session::Error::InvalidOption)?;
        let (id, requested) = pending.remove(index);
        let value = match requested {
            Requested::Typed(value) => value.clone(),
            Requested::Text(value) => match (&option.kind, value) {
                (SessionConfigKind::Boolean(_), "true") => SessionConfigOptionValue::boolean(true),
                (SessionConfigKind::Boolean(_), "false") => {
                    SessionConfigOptionValue::boolean(false)
                }
                (SessionConfigKind::Select(_), value) => {
                    SessionConfigOptionValue::value_id(value.to_owned())
                }
                _ => return Err(session::Error::InvalidOption),
            },
        };
        if !supports(option, &value) {
            return Err(session::Error::InvalidOption);
        }
        session.set_config(id.clone(), value.clone()).await?;
        if !session
            .snapshot()
            .await?
            .config_options
            .is_some_and(|options| {
                options
                    .iter()
                    .any(|option| option.id == id && current_matches(option, &value))
            })
        {
            return Err(session::Error::InvalidOption);
        }
        applied.insert(id, value);
    }

    if !applied.is_empty() || legacy_mode.is_some() {
        let confirmed = session.snapshot().await?;
        if let Some(mode) = legacy_mode
            && !confirmed
                .modes
                .is_some_and(|modes| modes.current_mode_id == mode)
        {
            return Err(session::Error::InvalidOption);
        }
        if applied.iter().any(|(id, value)| {
            !confirmed.config_options.as_ref().is_some_and(|options| {
                options
                    .iter()
                    .any(|option| option.id == *id && current_matches(option, value))
            })
        }) {
            return Err(session::Error::InvalidOption);
        }
    }
    Ok(())
}

pub(super) struct AppliedSavedConfig {
    pub(super) selections: Vec<DraftAcpSelection>,
    pub(super) legacy_mode: Option<SessionModeId>,
}

/// Replays previously saved dynamic session configuration on Load/Resume/Recover or child activation.
/// Only applies options that the peer currently supports and whose value differs from the peer's
/// current state. Unsupported or stale options are skipped so reopening an older session never fails.
pub(super) async fn apply_saved(
    session: &session::Session,
    selections: &[DraftAcpSelection],
    legacy_mode: Option<SessionModeId>,
) -> AppliedSavedConfig {
    let mut applied = AppliedSavedConfig {
        selections: Vec::new(),
        legacy_mode: None,
    };
    let Ok(snapshot) = session.snapshot().await else {
        return applied;
    };
    if let Some(mode) = legacy_mode
        && snapshot.config_options.is_none()
        && let Some(modes) = snapshot.modes.as_ref()
        && modes.available_modes.iter().any(|item| item.id == mode)
    {
        if modes.current_mode_id == mode {
            applied.legacy_mode = Some(mode);
        } else {
            match session.set_mode(mode.clone()).await {
                Ok(()) => applied.legacy_mode = Some(mode),
                Err(error) => {
                    tracing::warn!(%error, "failed to restore saved ACP legacy mode");
                }
            }
        }
    }

    let mut pending: Vec<_> = selections.iter().collect();
    while !pending.is_empty() {
        let Ok(snapshot) = session.snapshot().await else {
            break;
        };
        let Some(options) = snapshot.config_options else {
            break;
        };
        let Some((index, option)) = pending
            .iter()
            .enumerate()
            .filter_map(|(index, selection)| {
                options
                    .iter()
                    .enumerate()
                    .find(|(_, option)| option.id == selection.id)
                    .map(|(order, option)| (index, order, option))
            })
            .min_by_key(|(_, order, option)| (priority(option.category.as_ref()), *order))
            .map(|(index, _, option)| (index, option))
        else {
            break;
        };
        let selection = pending.remove(index);
        if !supports(option, &selection.value) {
            tracing::debug!(
                config_id = %selection.id.0,
                "skipping saved ACP config option no longer supported by peer"
            );
            continue;
        }
        if current_matches(option, &selection.value) {
            applied.selections.push(selection.clone());
            continue;
        }
        match session
            .set_config(selection.id.clone(), selection.value.clone())
            .await
        {
            Ok(()) => applied.selections.push(selection.clone()),
            Err(error) => {
                tracing::warn!(
                    config_id = %selection.id.0,
                    %error,
                    "failed to restore saved ACP config option"
                );
            }
        }
    }
    applied
}

fn priority(category: Option<&SessionConfigOptionCategory>) -> u8 {
    match category {
        Some(SessionConfigOptionCategory::Mode) => 0,
        Some(SessionConfigOptionCategory::Model) => 1,
        Some(
            SessionConfigOptionCategory::ModelConfig | SessionConfigOptionCategory::ThoughtLevel,
        ) => 2,
        _ => 3,
    }
}

fn supports(option: &SessionConfigOption, value: &SessionConfigOptionValue) -> bool {
    match (&option.kind, value) {
        (SessionConfigKind::Boolean(_), SessionConfigOptionValue::Boolean { .. }) => true,
        (SessionConfigKind::Select(select), SessionConfigOptionValue::ValueId { value }) => {
            match &select.options {
                SessionConfigSelectOptions::Ungrouped(items) => {
                    items.iter().any(|item| item.value == *value)
                }
                SessionConfigSelectOptions::Grouped(groups) => groups
                    .iter()
                    .flat_map(|group| &group.options)
                    .any(|item| item.value == *value),
                _ => false,
            }
        }
        _ => false,
    }
}

fn current_matches(option: &SessionConfigOption, value: &SessionConfigOptionValue) -> bool {
    match (&option.kind, value) {
        (SessionConfigKind::Boolean(boolean), SessionConfigOptionValue::Boolean { value }) => {
            boolean.current_value == *value
        }
        (SessionConfigKind::Select(select), SessionConfigOptionValue::ValueId { value }) => {
            select.current_value == *value
                && supports(option, &SessionConfigOptionValue::value_id(value.clone()))
        }
        _ => false,
    }
}
