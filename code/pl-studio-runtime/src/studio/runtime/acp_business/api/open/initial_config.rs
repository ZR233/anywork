//! Unified generic dynamic ACP session configuration coordinator.
//!
//! Handles both strict user-requested initial configuration (`ApplyMode::Strict`) and
//! best-effort saved/inherited replay (`ApplyMode::BestEffort`) through one convergence
//! loop:
//! - Resolves peer-declared option dependencies dynamically by selecting currently supported
//!   options first, re-reading `snapshot()` after each mutation, and retrying previously
//!   deferred options when an earlier change unlocks new options/values.
//! - Verifies `current_matches` immediately after every `set_config` / `set_mode` call and
//!   performs a final confirmation pass so reverted options are never falsely reported as applied.
//! - Keeps desired intent separate from peer-observed state (best-effort replay never erases
//!   saved user intent when the peer transiently omits or rejects an option).

use std::collections::HashMap;
use std::future::Future;

use pl_acp::session::{self, schema::*};

use crate::studio::DraftAcpSelection;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ApplyMode {
    /// Explicit user configuration on initial open: every requested option/mode must be
    /// supported, accepted, and confirmed in the final snapshot.
    Strict,
    /// Replay of saved desired config or inherited parent intent: skips unsupported options,
    /// records per-option outcomes, and never fails session open.
    BestEffort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum OptionApplyOutcome {
    Applied {
        id: SessionConfigId,
        value: SessionConfigOptionValue,
    },
    Unsupported {
        id: SessionConfigId,
    },
    Failed {
        id: SessionConfigId,
        error: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LegacyModeOutcome {
    Applied(SessionModeId),
    Unsupported(SessionModeId),
    Failed { mode: SessionModeId, error: String },
}

#[derive(Debug, Clone, Default)]
pub(super) struct ConfigApplyReport {
    pub(super) outcomes: Vec<OptionApplyOutcome>,
    pub(super) legacy_mode: Option<LegacyModeOutcome>,
    pub(super) applied_selections: Vec<DraftAcpSelection>,
    pub(super) applied_legacy_mode: Option<SessionModeId>,
}

/// Minimal session snapshot/mutation port so the unified convergence algorithm can be
/// tested deterministically without spawning an ACP subprocess.
pub(super) trait ConfigSessionPort {
    fn snapshot(&self) -> impl Future<Output = Result<ConfigSnapshotView, session::Error>> + Send;
    fn set_config(
        &self,
        id: SessionConfigId,
        value: SessionConfigOptionValue,
    ) -> impl Future<Output = Result<(), session::Error>> + Send;
    fn set_mode(
        &self,
        mode: SessionModeId,
    ) -> impl Future<Output = Result<(), session::Error>> + Send;
}

#[derive(Debug, Clone)]
pub(super) struct ConfigSnapshotView {
    pub(super) config_options: Option<Vec<SessionConfigOption>>,
    pub(super) modes: Option<SessionModeState>,
}

impl ConfigSessionPort for session::Session {
    async fn snapshot(&self) -> Result<ConfigSnapshotView, session::Error> {
        let snapshot = session::Session::snapshot(self).await?;
        Ok(ConfigSnapshotView {
            config_options: snapshot.config_options,
            modes: snapshot.modes,
        })
    }

    async fn set_config(
        &self,
        id: SessionConfigId,
        value: SessionConfigOptionValue,
    ) -> Result<(), session::Error> {
        session::Session::set_config(self, id, value).await
    }

    async fn set_mode(&self, mode: SessionModeId) -> Result<(), session::Error> {
        session::Session::set_mode(self, mode).await
    }
}

pub(super) async fn apply(
    session: &session::Session,
    selections: &[DraftAcpSelection],
    textual_config: &[(String, String)],
    legacy_mode: Option<SessionModeId>,
    mode: ApplyMode,
) -> Result<ConfigApplyReport, session::Error> {
    apply_with_port(session, selections, textual_config, legacy_mode, mode).await
}

async fn apply_with_port<P: ConfigSessionPort + Sync>(
    session: &P,
    selections: &[DraftAcpSelection],
    textual_config: &[(String, String)],
    legacy_mode: Option<SessionModeId>,
    mode: ApplyMode,
) -> Result<ConfigApplyReport, session::Error> {
    let mut report = ConfigApplyReport::default();

    // 1. Legacy mode (only when peer does not expose dynamic config_options).
    let mut requested_legacy_mode = None;
    if let Some(target_mode) = legacy_mode {
        let snapshot = match session.snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) if mode == ApplyMode::Strict => return Err(error),
            Err(error) => {
                report.legacy_mode = Some(LegacyModeOutcome::Failed {
                    mode: target_mode,
                    error: error.to_string(),
                });
                return Ok(report);
            }
        };
        let mode_supported = snapshot.config_options.is_none()
            && snapshot.modes.as_ref().is_some_and(|modes| {
                modes
                    .available_modes
                    .iter()
                    .any(|item| item.id == target_mode)
            });
        if !mode_supported {
            if mode == ApplyMode::Strict {
                return Err(session::Error::InvalidOption);
            }
            report.legacy_mode = Some(LegacyModeOutcome::Unsupported(target_mode));
        } else {
            let already_active = snapshot
                .modes
                .as_ref()
                .is_some_and(|modes| modes.current_mode_id == target_mode);
            if mode == ApplyMode::BestEffort && already_active {
                requested_legacy_mode = Some(target_mode.clone());
                report.legacy_mode = Some(LegacyModeOutcome::Applied(target_mode.clone()));
                report.applied_legacy_mode = Some(target_mode);
            } else {
                match session.set_mode(target_mode.clone()).await {
                    Ok(()) => {
                        let confirmed = session.snapshot().await;
                        let matched = confirmed.as_ref().is_ok_and(|snap| {
                            snap.modes
                                .as_ref()
                                .is_some_and(|modes| modes.current_mode_id == target_mode)
                        });
                        if matched {
                            requested_legacy_mode = Some(target_mode.clone());
                            report.legacy_mode =
                                Some(LegacyModeOutcome::Applied(target_mode.clone()));
                            report.applied_legacy_mode = Some(target_mode);
                        } else if mode == ApplyMode::Strict {
                            return Err(confirmed.err().unwrap_or(session::Error::InvalidOption));
                        } else {
                            let error = confirmed.err().map_or_else(
                                || "peer did not confirm requested legacy mode".to_owned(),
                                |err| err.to_string(),
                            );
                            tracing::warn!(
                                mode = %target_mode.0,
                                %error,
                                "failed to confirm restored ACP legacy mode"
                            );
                            report.legacy_mode = Some(LegacyModeOutcome::Failed {
                                mode: target_mode,
                                error,
                            });
                        }
                    }
                    Err(error) if mode == ApplyMode::Strict => return Err(error),
                    Err(error) => {
                        tracing::warn!(
                            mode = %target_mode.0,
                            %error,
                            "failed to restore saved ACP legacy mode"
                        );
                        report.legacy_mode = Some(LegacyModeOutcome::Failed {
                            mode: target_mode,
                            error: error.to_string(),
                        });
                    }
                }
            }
        }
    }

    // 2. Dynamic config options with multi-pass dependency convergence.
    let mut pending: Vec<_> = if textual_config.is_empty() {
        selections
            .iter()
            .map(|selection| {
                (
                    selection.id.clone(),
                    RequestedValue::Typed(&selection.value),
                )
            })
            .collect()
    } else {
        textual_config
            .iter()
            .map(|(id, value)| {
                (
                    SessionConfigId::new(id.clone()),
                    RequestedValue::Text(value),
                )
            })
            .collect()
    };

    let mut applied: HashMap<SessionConfigId, SessionConfigOptionValue> = HashMap::new();
    let mut applied_order: Vec<SessionConfigId> = Vec::new();

    while !pending.is_empty() {
        let snapshot = match session.snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) if mode == ApplyMode::Strict => return Err(error),
            Err(error) => {
                for (id, _) in pending.drain(..) {
                    report.outcomes.push(OptionApplyOutcome::Failed {
                        id,
                        error: error.to_string(),
                    });
                }
                break;
            }
        };
        let Some(options) = snapshot.config_options else {
            if mode == ApplyMode::Strict {
                return Err(session::Error::InvalidOption);
            }
            for (id, _) in pending.drain(..) {
                report.outcomes.push(OptionApplyOutcome::Unsupported { id });
            }
            break;
        };

        // Pick the next option that is currently present AND supported by the peer's latest
        // option catalog. Deferring currently-unsupported options allows a higher-priority
        // option (e.g. mode/model) to be applied first and unlock dependent options on the
        // next iteration.
        let next_candidate = if textual_config.is_empty() {
            pending
                .iter()
                .enumerate()
                .filter_map(|(index, (id, requested))| {
                    let (order, option) = options
                        .iter()
                        .enumerate()
                        .find(|(_, option)| option.id == *id)?;
                    let value = resolve_value(option, requested)?;
                    supports(option, &value).then_some((index, order, option, value))
                })
                .min_by_key(|(_, order, option, _)| (priority(option.category.as_ref()), *order))
                .map(|(index, _, option, value)| (index, option, value))
        } else {
            // Command-line assignments keep their explicit order and may repeat an ID.
            options
                .iter()
                .find(|option| option.id == pending[0].0)
                .and_then(|option| {
                    let value = resolve_value(option, &pending[0].1)?;
                    supports(option, &value).then_some((0, option, value))
                })
        };

        let Some((index, option, value)) = next_candidate else {
            if mode == ApplyMode::Strict {
                return Err(session::Error::InvalidOption);
            }
            for (id, _) in pending.drain(..) {
                tracing::debug!(
                    config_id = %id.0,
                    "skipping saved ACP config option not currently supported by peer"
                );
                report.outcomes.push(OptionApplyOutcome::Unsupported { id });
            }
            break;
        };

        let (id, _) = pending.remove(index);
        if mode == ApplyMode::BestEffort && current_matches(option, &value) {
            record_applied(&mut applied, &mut applied_order, id.clone(), value.clone());
            report
                .outcomes
                .push(OptionApplyOutcome::Applied { id, value });
            continue;
        }

        match session.set_config(id.clone(), value.clone()).await {
            Ok(()) => {
                let post_snapshot = session.snapshot().await;
                let confirmed = post_snapshot.as_ref().is_ok_and(|snap| {
                    snap.config_options.as_ref().is_some_and(|opts| {
                        opts.iter()
                            .any(|opt| opt.id == id && current_matches(opt, &value))
                    })
                });
                if confirmed {
                    record_applied(&mut applied, &mut applied_order, id.clone(), value.clone());
                    report
                        .outcomes
                        .push(OptionApplyOutcome::Applied { id, value });
                } else if mode == ApplyMode::Strict {
                    return Err(post_snapshot.err().unwrap_or(session::Error::InvalidOption));
                } else {
                    let error = post_snapshot.err().map_or_else(
                        || "peer did not confirm requested config option value".to_owned(),
                        |err| err.to_string(),
                    );
                    tracing::warn!(
                        config_id = %id.0,
                        %error,
                        "failed to confirm restored ACP config option"
                    );
                    report
                        .outcomes
                        .push(OptionApplyOutcome::Failed { id, error });
                }
            }
            Err(error) if mode == ApplyMode::Strict => return Err(error),
            Err(error) => {
                tracing::warn!(
                    config_id = %id.0,
                    %error,
                    "failed to restore saved ACP config option"
                );
                report.outcomes.push(OptionApplyOutcome::Failed {
                    id,
                    error: error.to_string(),
                });
            }
        }
    }

    // 3. Final confirmation pass: verify no earlier option/mode was reverted by a later change.
    if !applied.is_empty() || requested_legacy_mode.is_some() {
        let confirmed = match session.snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) if mode == ApplyMode::Strict => return Err(error),
            Err(error) => {
                tracing::warn!(%error, "failed to read final confirmation snapshot after ACP config replay");
                return Ok(report);
            }
        };
        if let Some(target_mode) = requested_legacy_mode {
            let mode_ok = confirmed
                .modes
                .as_ref()
                .is_some_and(|modes| modes.current_mode_id == target_mode);
            if !mode_ok {
                if mode == ApplyMode::Strict {
                    return Err(session::Error::InvalidOption);
                }
                report.applied_legacy_mode = None;
                report.legacy_mode = Some(LegacyModeOutcome::Failed {
                    mode: target_mode,
                    error: "legacy mode was reverted before final confirmation".to_owned(),
                });
            }
        }
        for id in applied_order {
            let Some(value) = applied.get(&id) else {
                continue;
            };
            let option_ok = confirmed.config_options.as_ref().is_some_and(|options| {
                options
                    .iter()
                    .any(|option| option.id == id && current_matches(option, value))
            });
            if option_ok {
                report.applied_selections.push(DraftAcpSelection {
                    id,
                    value: value.clone(),
                });
            } else if mode == ApplyMode::Strict {
                return Err(session::Error::InvalidOption);
            } else {
                if let Some(outcome) = report.outcomes.iter_mut().rev().find(|outcome| {
                    matches!(outcome, OptionApplyOutcome::Applied { id: item_id, .. } if *item_id == id)
                }) {
                    *outcome = OptionApplyOutcome::Failed {
                        id: id.clone(),
                        error: "config option was reverted by a subsequent change".to_owned(),
                    };
                }
            }
        }
    }

    Ok(report)
}

fn resolve_value(
    option: &SessionConfigOption,
    requested: &RequestedValue<'_>,
) -> Option<SessionConfigOptionValue> {
    match requested {
        RequestedValue::Typed(value) => Some((*value).clone()),
        RequestedValue::Text(value) => match (&option.kind, *value) {
            (SessionConfigKind::Boolean(_), "true") => {
                Some(SessionConfigOptionValue::boolean(true))
            }
            (SessionConfigKind::Boolean(_), "false") => {
                Some(SessionConfigOptionValue::boolean(false))
            }
            (SessionConfigKind::Select(_), value) => {
                Some(SessionConfigOptionValue::value_id(value.to_owned()))
            }
            _ => None,
        },
    }
}

enum RequestedValue<'a> {
    Typed(&'a SessionConfigOptionValue),
    Text(&'a str),
}

fn record_applied(
    applied: &mut HashMap<SessionConfigId, SessionConfigOptionValue>,
    order: &mut Vec<SessionConfigId>,
    id: SessionConfigId,
    value: SessionConfigOptionValue,
) {
    if !applied.contains_key(&id) {
        order.push(id.clone());
    }
    applied.insert(id, value);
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeConfigPort {
        state: Mutex<FakeState>,
    }

    struct FakeState {
        model: String,
        thought: String,
        fail_ids: Vec<String>,
        revert_on_set: Option<(String, String)>,
        set_calls: Vec<(String, SessionConfigOptionValue)>,
    }

    impl FakeConfigPort {
        fn new(model: &str, thought: &str) -> Self {
            Self {
                state: Mutex::new(FakeState {
                    model: model.to_owned(),
                    thought: thought.to_owned(),
                    fail_ids: Vec::new(),
                    revert_on_set: None,
                    set_calls: Vec::new(),
                }),
            }
        }

        fn options_for(state: &FakeState) -> Vec<SessionConfigOption> {
            let thought_choices: Vec<SessionConfigSelectOption> = if state.model == "pro" {
                vec![
                    SessionConfigSelectOption::new("low", "Low"),
                    SessionConfigSelectOption::new("high", "High"),
                    SessionConfigSelectOption::new("xhigh", "XHigh"),
                ]
            } else {
                vec![SessionConfigSelectOption::new("low", "Low")]
            };
            vec![
                SessionConfigOption::select(
                    "thought",
                    "Thought",
                    state.thought.clone(),
                    thought_choices,
                )
                .category(SessionConfigOptionCategory::ThoughtLevel),
                SessionConfigOption::select(
                    "model",
                    "Model",
                    state.model.clone(),
                    vec![
                        SessionConfigSelectOption::new("lite", "Lite"),
                        SessionConfigSelectOption::new("pro", "Pro"),
                    ],
                )
                .category(SessionConfigOptionCategory::Model),
            ]
        }
    }

    impl ConfigSessionPort for FakeConfigPort {
        async fn snapshot(&self) -> Result<ConfigSnapshotView, session::Error> {
            let state = self.state.lock().unwrap();
            Ok(ConfigSnapshotView {
                config_options: Some(Self::options_for(&state)),
                modes: None,
            })
        }

        async fn set_config(
            &self,
            id: SessionConfigId,
            value: SessionConfigOptionValue,
        ) -> Result<(), session::Error> {
            let mut state = self.state.lock().unwrap();
            state.set_calls.push((id.0.to_string(), value.clone()));
            if state.fail_ids.iter().any(|failed| failed == id.0.as_ref()) {
                return Err(session::Error::InvalidOption);
            }
            if let SessionConfigOptionValue::ValueId { value } = value {
                match id.0.as_ref() {
                    "model" => state.model = value.0.to_string(),
                    "thought" => {
                        state.thought = value.0.to_string();
                        if let Some((ref target, ref reverted)) = state.revert_on_set
                            && target == "model"
                        {
                            state.model = reverted.clone();
                        }
                    }
                    _ => return Err(session::Error::InvalidOption),
                }
            }
            Ok(())
        }

        async fn set_mode(&self, _mode: SessionModeId) -> Result<(), session::Error> {
            Err(session::Error::InvalidOption)
        }
    }

    #[tokio::test]
    async fn dependency_order_converges_when_earlier_option_unlocks_later_value() {
        let port = FakeConfigPort::new("lite", "low");
        // Request dependent option `thought=xhigh` before `model=pro`.
        // `xhigh` is NOT supported until `model=pro` is applied.
        let selections = vec![
            DraftAcpSelection {
                id: SessionConfigId::new("thought"),
                value: SessionConfigOptionValue::value_id("xhigh"),
            },
            DraftAcpSelection {
                id: SessionConfigId::new("model"),
                value: SessionConfigOptionValue::value_id("pro"),
            },
        ];

        let report = apply_with_port(&port, &selections, &[], None, ApplyMode::Strict)
            .await
            .expect("strict dependency convergence succeeds");
        assert_eq!(report.applied_selections.len(), 2);
        let calls = &port.state.lock().unwrap().set_calls;
        assert_eq!(calls[0].0, "model");
        assert_eq!(calls[1].0, "thought");
    }

    #[tokio::test]
    async fn best_effort_reports_unsupported_and_failed_without_aborting_remaining_options() {
        let port = FakeConfigPort::new("lite", "low");
        port.state.lock().unwrap().fail_ids.push("model".to_owned());
        let selections = vec![
            DraftAcpSelection {
                id: SessionConfigId::new("nonexistent"),
                value: SessionConfigOptionValue::value_id("v1"),
            },
            DraftAcpSelection {
                id: SessionConfigId::new("model"),
                value: SessionConfigOptionValue::value_id("pro"),
            },
            DraftAcpSelection {
                id: SessionConfigId::new("thought"),
                value: SessionConfigOptionValue::value_id("low"),
            },
        ];

        let report = apply_with_port(&port, &selections, &[], None, ApplyMode::BestEffort)
            .await
            .expect("best-effort never errors");
        assert!(report.outcomes.iter().any(|o| matches!(
            o,
            OptionApplyOutcome::Failed { id, .. } if id.0.as_ref() == "model"
        )));
        assert!(report.outcomes.iter().any(|o| matches!(
            o,
            OptionApplyOutcome::Applied { id, .. } if id.0.as_ref() == "thought"
        )));
        assert!(report.outcomes.iter().any(|o| matches!(
            o,
            OptionApplyOutcome::Unsupported { id } if id.0.as_ref() == "nonexistent"
        )));
        assert_eq!(report.applied_selections.len(), 1);
        assert_eq!(report.applied_selections[0].id.0.as_ref(), "thought");
    }

    #[tokio::test]
    async fn final_confirmation_pass_detects_reverted_earlier_option() {
        let port = FakeConfigPort::new("lite", "low");
        port.state.lock().unwrap().revert_on_set = Some(("model".to_owned(), "lite".to_owned()));
        let selections = vec![
            DraftAcpSelection {
                id: SessionConfigId::new("model"),
                value: SessionConfigOptionValue::value_id("pro"),
            },
            DraftAcpSelection {
                id: SessionConfigId::new("thought"),
                value: SessionConfigOptionValue::value_id("high"),
            },
        ];

        // Strict mode rejects the silent revert.
        let err = apply_with_port(&port, &selections, &[], None, ApplyMode::Strict)
            .await
            .expect_err("strict mode catches reverted earlier option");
        assert!(matches!(err, session::Error::InvalidOption));

        // Best-effort mode downgrades the reverted option instead of claiming it applied.
        let port2 = FakeConfigPort::new("lite", "low");
        port2.state.lock().unwrap().revert_on_set = Some(("model".to_owned(), "lite".to_owned()));
        let report = apply_with_port(&port2, &selections, &[], None, ApplyMode::BestEffort)
            .await
            .expect("best-effort returns report");
        assert!(report.outcomes.iter().any(|o| matches!(
            o,
            OptionApplyOutcome::Failed { id, .. } if id.0.as_ref() == "model"
        )));
        assert!(
            !report
                .applied_selections
                .iter()
                .any(|s| s.id.0.as_ref() == "model")
        );
    }
}
