use crate::acp_schema::{
    SessionConfigKind, SessionConfigOptionCategory, SessionConfigSelect, SessionConfigSelectOption,
    SessionConfigSelectOptions,
};
use crate::config::AcpServiceDefinition;

use super::config_cache::ConfigurationObservation;
use super::strategy::AcpAgentStrategy;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AcpModelChoice {
    /// The exact observation from which this choice was selected.
    pub(crate) observation_id: uuid::Uuid,
    /// The current account connection revision, including after cache restore.
    pub(crate) connection_revision: u64,
    pub(crate) model_id: String,
    pub(crate) display_name: String,
    pub(crate) model_config_id: String,
    pub(crate) effort_config_id: Option<String>,
    pub(crate) reasoning_efforts: Vec<String>,
}

pub(crate) fn is_agy_account(definition: &AcpServiceDefinition) -> bool {
    matches!(
        AcpAgentStrategy::for_definition(definition),
        AcpAgentStrategy::AgyCli
    )
}

pub(super) fn choices(observation: &ConfigurationObservation, agy: bool) -> Vec<AcpModelChoice> {
    let config = observation
        .snapshot
        .config_options
        .as_deref()
        .unwrap_or_default();
    let legacy_models = observation
        .legacy_available_models
        .as_deref()
        .unwrap_or_default();
    let mut models = config.iter().filter_map(|option| {
        let SessionConfigKind::Select(select) = &option.kind else {
            return None;
        };
        (option.category == Some(SessionConfigOptionCategory::Model)).then_some((option, select))
    });
    let Some((model_option, models_select)) = models.next() else {
        return Vec::new();
    };
    // `modelSelection` identifies a model, not an arbitrary ACP config option.
    // Multiple model controls are ambiguous and cannot be delegated safely.
    if models.next().is_some() {
        return Vec::new();
    }
    let agy = agy && model_option.id.to_string() == "model";
    let mut efforts = config.iter().filter_map(|option| {
        let SessionConfigKind::Select(select) = &option.kind else {
            return None;
        };
        let matches = if agy {
            option.id.to_string() == "thought_level"
        } else {
            option.category == Some(SessionConfigOptionCategory::ThoughtLevel)
        };
        matches.then_some((option, select))
    });
    let live_effort = efforts.next().filter(|_| efforts.next().is_none());

    values(models_select)
        .into_iter()
        .filter(|value| !value.value.to_string().is_empty())
        .map(|value| {
            let model_id = value.value.to_string();
            let (effort_config_id, reasoning_efforts) =
                if value.value == models_select.current_value {
                    live_effort.map_or_else(
                        || (None, Vec::new()),
                        |(option, select)| (Some(option.id.to_string()), value_ids(select)),
                    )
                } else if agy {
                    // Only relate confirmed legacy IDs to a base value actually
                    // offered by this session, and only for the known agy vocabulary.
                    // Never copy the currently selected model's options to its peers.
                    let levels: Vec<_> = ["low", "medium", "high", "xhigh"]
                        .into_iter()
                        .filter(|level| {
                            let legacy_id = format!("{model_id}-{level}");
                            legacy_models.contains(&legacy_id)
                        })
                        .map(str::to_owned)
                        .collect();
                    ((!levels.is_empty()).then(|| "thought_level".into()), levels)
                } else {
                    (None, Vec::new())
                };
            AcpModelChoice {
                observation_id: observation.observation_id,
                connection_revision: observation.snapshot.connection_revision,
                model_id,
                display_name: value.name.clone(),
                model_config_id: model_option.id.to_string(),
                effort_config_id,
                reasoning_efforts,
            }
        })
        .collect()
}

fn value_ids(select: &SessionConfigSelect) -> Vec<String> {
    values(select)
        .into_iter()
        .map(|value| value.value.to_string())
        .filter(|id| !id.is_empty())
        .collect()
}

fn values(select: &SessionConfigSelect) -> Vec<&SessionConfigSelectOption> {
    match &select.options {
        SessionConfigSelectOptions::Ungrouped(options) => options.iter().collect(),
        SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| group.options.iter())
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use crate::acp_schema::SessionConfigOption;

    use super::*;

    #[test]
    fn model_efforts_are_bound_to_observed_model_ids() -> anyhow::Result<()> {
        let config: Vec<SessionConfigOption> = serde_json::from_value(serde_json::json!([
            {
                "id": "model", "name": "Model", "category": "model", "type": "select",
                "currentValue": "gemini-4-neon", "options": [
                    {"group": "available", "name": "Available", "options": [
                        {"value": "gemini-4-neon", "name": "Neon"},
                        {"value": "gemini-4-carbon", "name": "Carbon"},
                        {"value": "gemini-pro-orchestrator", "name": "Pro Orchestrator"},
                        {"value": "unrecognized", "name": "Unknown"}
                    ]}
                ]
            },
            {
                "id": "thought_level", "name": "Effort", "category": "thought_level",
                "type": "select", "currentValue": "medium",
                "options": [{"value": "medium", "name": "Medium"}, {"value": "xhigh", "name": "Extra high"}]
            }
        ]))?;
        let legacy = [
            "gemini-4-carbon-low",
            "gemini-4-carbon-high",
            "gemini-4-neon-low", // Current model's live declaration is authoritative.
            "gemini-pro-orchestrator",
            "unrecognized-typo",
            "not-an-official-model-xhigh",
        ]
        .map(str::to_owned);
        let observation_id = uuid::Uuid::new_v4();
        let mut observation = ConfigurationObservation {
            observation_id,
            snapshot: crate::AcpConfigSnapshot {
                account_id: "account".into(),
                connection_revision: 42,
                server_version: Some("1.6.4".into()),
                fetched_at: 1_780_000_000,
                capabilities: None,
                config_options: Some(config),
                modes: None,
            },
            probe_generation: Some(43),
            legacy_available_models: Some(legacy.into()),
        };
        let agy = choices(&observation, true);
        assert_eq!(
            agy.iter()
                .map(|model| model.model_id.as_str())
                .collect::<Vec<_>>(),
            [
                "gemini-4-neon",
                "gemini-4-carbon",
                "gemini-pro-orchestrator",
                "unrecognized"
            ]
        );
        assert_eq!(agy[0].display_name, "Neon");
        assert_eq!(agy[0].model_config_id, "model");
        assert!(
            agy.iter()
                .all(|model| model.observation_id == observation_id
                    && model.connection_revision == 42)
        );
        assert_eq!(agy[0].reasoning_efforts, ["medium", "xhigh"]);
        assert_eq!(agy[1].effort_config_id.as_deref(), Some("thought_level"));
        assert_eq!(agy[1].reasoning_efforts, ["low", "high"]);
        assert!(agy[2..].iter().all(|choice| {
            choice.effort_config_id.is_none() && choice.reasoning_efforts.is_empty()
        }));
        let generic = choices(&observation, false);
        assert_eq!(generic[0].reasoning_efforts, ["medium", "xhigh"]);
        assert!(
            generic[1..]
                .iter()
                .all(|choice| choice.reasoning_efforts.is_empty())
        );
        observation
            .snapshot
            .config_options
            .as_mut()
            .expect("fixture config")
            .remove(0);
        assert!(choices(&observation, true).is_empty());
        Ok(())
    }
}
