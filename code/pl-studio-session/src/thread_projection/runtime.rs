//! Usage and product state are decoded by their producers, never inferred from tool text.
use super::ProjectionError;
use crate::{CacheUsageSummary, ThreadRuntimeSnapshot, ThreadRuntimeUsage};
use any_agent::thread::ThreadSnapshot;

fn project_costs(
    pricing: &any_agent::thread::UsagePricingSummary,
) -> pl_studio_statistics::CostSummary {
    pl_studio_statistics::CostSummary {
        standard: project_cost_totals(&pricing.standard, pricing.legacy_unclassified.is_some()),
        actual: project_cost_totals(&pricing.actual, pricing.legacy_unclassified.is_some()),
    }
}

fn project_cost_totals(
    usage: &any_agent::thread::UsageCostSummary,
    legacy_unclassified: bool,
) -> pl_studio_statistics::CostTotals {
    use pl_model::model::checked_add_decimal;
    use pl_studio_statistics::{
        CostCompleteness, CostCoverage, CostRecordCoverage, CostTotals, CurrencyTotal,
    };

    let mut currencies = std::collections::BTreeMap::new();
    for (confirmed, costs) in [
        (false, &usage.estimated_costs),
        (true, &usage.confirmed_costs),
    ] {
        for money in costs {
            let (estimated, verified) = currencies.entry(money.currency.clone()).or_default();
            let target = if confirmed { verified } else { estimated };
            // The source summary keeps one total per currency and evidence class.
            *target = Some(money.amount);
        }
    }
    let mut arithmetic_gap = usage.zero_calls > usage.known_calls;
    let amounts = currencies
        .into_iter()
        .filter_map(|(currency, (estimated, confirmed))| {
            let Some(known_amount) =
                checked_add_decimal(estimated.unwrap_or_default(), confirmed.unwrap_or_default())
            else {
                arithmetic_gap = true;
                return None;
            };
            Some(CurrencyTotal {
                currency,
                known_amount,
                estimated_amount: estimated,
                confirmed_amount: confirmed,
            })
        })
        .collect::<Vec<_>>();
    let records = CostRecordCoverage {
        known_nonzero_records: usage.known_calls.saturating_sub(usage.zero_calls),
        zero_cost_records: usage.zero_calls,
        unknown_records: usage.unknown_calls,
        // The durable ledger query owns evidence-specific per-attempt counts. The accumulated
        // thread source has monetary totals by evidence, but not the corresponding row counts.
        ..Default::default()
    };
    let incomplete =
        usage.incomplete || usage.unknown_calls > 0 || legacy_unclassified || arithmetic_gap;
    let completeness = match (usage.known_calls, incomplete) {
        (0, false) => CostCompleteness::Empty,
        (0, true) => CostCompleteness::Unknown,
        (_, true) => CostCompleteness::Partial,
        (known, false) if known == usage.zero_calls => CostCompleteness::CompleteZero,
        _ => CostCompleteness::Complete,
    };
    CostTotals {
        amounts,
        completeness,
        coverage: CostCoverage {
            known_nonzero_records: records.known_nonzero_records,
            zero_cost_records: records.zero_cost_records,
            unknown_records: records.unknown_records,
            native_attempts: records,
            arithmetic_gap,
            ..Default::default()
        },
    }
}

pub fn conversation_usage(
    committed: &any_agent::thread::UsageSummary,
    context: &any_agent::thread::UsageSummary,
) -> any_agent::thread::UsageSummary {
    any_agent::thread::UsageSummary {
        applied_sequence: context.applied_sequence,
        binding: context.binding.clone(),
        context: context.context.clone(),
        ..committed.clone()
    }
}

pub fn project_runtime(
    thread_id: &str,
    state: &ThreadSnapshot,
    updated_at: i64,
    summary: &any_agent::thread::UsageSummary,
) -> Result<ThreadRuntimeSnapshot, ProjectionError> {
    let mode = state
        .extensions
        .get(crate::mode::MODE_EXTENSION)
        .map(|record| crate::mode::decode_mode_snapshot(&record.payload))
        .transpose()?;
    project_with_mode(thread_id, state, updated_at, summary, mode.as_ref())
}

pub fn workflow_graph_from_definition(
    definition: &pl_studio_protocol::mode_types::ThreadModeDefinition,
    mode_deleted: bool,
) -> Option<pl_studio_protocol::workflow_types::WorkflowRuntimeGraphSnapshot> {
    let graph = definition.workflow.as_ref()?;
    Some(
        pl_studio_protocol::workflow_types::WorkflowRuntimeGraphSnapshot {
            mode_id: definition.id.clone(),
            mode_display_name: definition.display_name.clone(),
            mode_deleted,
            initial_state_id: graph.initial_state_id.clone(),
            states: graph
                .states
                .iter()
                .map(
                    |s| pl_studio_protocol::workflow_types::WorkflowRuntimeGraphState {
                        id: s.id.clone(),
                        title: s.title.clone(),
                        kind: s.kind,
                        instructions: s.instructions.clone(),
                    },
                )
                .collect(),
            edges: graph
                .transitions
                .iter()
                .enumerate()
                .map(
                    |(idx, e)| pl_studio_protocol::workflow_types::WorkflowRuntimeGraphEdge {
                        id: format!("{}:{idx}->{}", e.source_state_id, e.target_state_id),
                        source_state_id: e.source_state_id.clone(),
                        target_state_id: e.target_state_id.clone(),
                        guard: e.guard.clone(),
                    },
                )
                .collect(),
        },
    )
}

pub fn workflow_graph_from_saved_mode(
    saved: &crate::mode::SavedThreadMode,
    mode_deleted: bool,
) -> Option<pl_studio_protocol::workflow_types::WorkflowRuntimeGraphSnapshot> {
    workflow_graph_from_definition(&saved.definition, mode_deleted)
}

fn project_with_mode(
    thread_id: &str,
    state: &ThreadSnapshot,
    updated_at: i64,
    summary: &any_agent::thread::UsageSummary,
    mode: Option<&crate::mode::SavedThreadMode>,
) -> Result<ThreadRuntimeSnapshot, ProjectionError> {
    // Totals come from the Thread's cumulative summary, never from whatever attempts are still
    // resident: finished attempts are dropped by the commit that produced them, so aggregating
    // them here is what made a hot increment, a reconnect and a cold restore disagree.
    let usage = ThreadRuntimeUsage {
        diagnostics: super::usage_projection::diagnostics(summary),
        has_incomplete_usage: summary.has_incomplete_usage(),
        model_id: summary
            .binding
            .as_ref()
            .map_or_else(String::new, |binding| binding.model.clone()),
        context_window: summary
            .binding
            .as_ref()
            .and_then(|binding| binding.context_window),
        max_context_window: summary
            .binding
            .as_ref()
            .and_then(|binding| binding.max_context_window),
        auto_compact_limit: summary
            .binding
            .as_ref()
            .and_then(|binding| binding.auto_compact_limit),
        latest_context_tokens: summary.context.tokens,
        prompt_tokens: summary.totals.prompt_tokens,
        completion_tokens: summary.totals.completion_tokens,
        cached_prompt_tokens: summary.totals.cached_prompt_tokens,
        cache_write_tokens: summary.totals.cache_write_tokens,
        reasoning_tokens: summary.totals.reasoning_tokens,
        inference_count: summary.totals.inference_count,
        total_tokens: summary.totals.total_tokens,
        cache_usage: CacheUsageSummary {
            sample_count: summary.cache.sample_count,
            legacy_sample_count_unknown: summary.diagnostics.legacy_unknown,
            input_tokens: summary.cache.input_tokens,
            cache_read_tokens: summary.cache.read_tokens,
            hit_rate: (summary.cache.input_tokens > 0)
                .then(|| summary.cache.read_tokens as f64 / summary.cache.input_tokens as f64),
            has_incomplete_usage: summary.cache.incomplete,
        },
        costs: project_costs(&summary.pricing),
        prompt_generation: None,
        prompt_cache_policy: None,
        prefix_changed_reason: None,
        updated_at,
    };
    let todo = state
        .extensions
        .get("pl.tool.todo")
        .map(|record| {
            let call_id = state
                .deliveries
                .iter()
                .rev()
                .find(|delivery| delivery.output.extension_mutations().iter().any(|mutation| {
                    matches!(mutation, any_agent::thread::extensions::ExtensionMutation::Put { id, payload, .. }
                        if id == "pl.tool.todo" && payload == &record.payload)
                }))
                .map_or_else(String::new, |delivery| delivery.call_id.clone());
            pl_tool::todo::saved_snapshot(&record.payload, call_id)
        })
        .transpose()?;
    let workflow = state
        .extensions
        .get(crate::workflow_projection::WORKFLOW_EXTENSION)
        .map(|record| {
            crate::workflow_projection::decode_workflow_state(&record.payload).map(|state| {
                match mode {
                    Some(mode) => mode.project_workflow_state(&state, false),
                    None => {
                        pl_studio_protocol::workflow_types::WorkflowRuntimeSnapshot::from_state(
                            &state, "", "", false,
                        )
                    }
                }
            })
        })
        .transpose()?;
    let plan = state
        .extensions
        .get(pl_studio_protocol::plan_types::PLAN_EXTENSION)
        .map(|record| {
            crate::plan_projection::decode_plan_state(&record.payload)
                .map(|state| {
                    pl_studio_protocol::plan_types::AgentSessionPlanRuntimeSnapshot::from(&state)
                })
                .map_err(|source| super::SavedPlanProjectionError {
                    revision: record.payload.version(),
                    source,
                })
        })
        .transpose()?;
    Ok(ThreadRuntimeSnapshot {
        thread_id: thread_id.into(),
        deferred: Vec::new(),
        pending_input_ids: state
            .inputs
            .iter()
            .filter(|record| {
                record.state == any_agent::thread::input::InputState::Pending
                    && record.input.purpose != any_agent::thread::input::InputPurpose::Continuation
            })
            .map(|record| record.input.id.clone())
            .collect(),
        // The execution identity is a fact of this Thread's own state, so the same per-Thread
        // projection that publishes usage also publishes what a precise stop would target.
        execution: super::agent_directory::project_execution(state),
        // The owed work is part of this Thread's own state: the client's first continue needs this
        // identity, and only the owner can publish it. It is never derived from history or guessed
        // locally. Acceptance consumes the token and retains the original operation receipt.
        continuation: state.continuation.as_ref().map(|point| {
            crate::ContinuationView::new(
                point.id.clone(),
                point.source_turn_id.clone(),
                point.reason.map(|reason| match reason {
                    any_agent::thread::ContinuationReason::UserStop => {
                        crate::ContinuationReason::UserStop
                    }
                    any_agent::thread::ContinuationReason::HostShutdown => {
                        crate::ContinuationReason::HostShutdown
                    }
                    any_agent::thread::ContinuationReason::ProcessInterrupted => {
                        crate::ContinuationReason::ProcessInterrupted
                    }
                    any_agent::thread::ContinuationReason::StepLimit => {
                        crate::ContinuationReason::StepLimit
                    }
                    any_agent::thread::ContinuationReason::ExecutionFailed => {
                        crate::ContinuationReason::ExecutionFailed
                    }
                }),
                point.created_at,
            )
        }),
        usage,
        live_usage: None,
        turn_completion_tokens: summary.throughput.completion_tokens,
        turn_response_millis: summary.throughput.response_millis,
        todo,
        workflow,
        plan,
        active_skills: active_skills(state)?,
        active_mcp_servers: Vec::new(),
        active_lsp_servers: Vec::new(),
        progress: None,
        mcp_health: None,
        updated_at,
    })
}

pub fn active_skills(
    state: &ThreadSnapshot,
) -> Result<Vec<pl_studio_protocol::ActiveSkill>, ProjectionError> {
    use pl_tool::skill::{SKILL_VIEW_EXTENSION_FORMAT, saved_skill_document};

    let mut skills = std::collections::BTreeMap::new();
    for record in state.extensions.values() {
        if record.payload.format() == SKILL_VIEW_EXTENSION_FORMAT
            && let Some(skill) = saved_skill_document(&record.payload)?
        {
            skills.insert(skill.name, skill.source.as_str().into());
        }
    }
    Ok(skills.into_iter().collect())
}

#[cfg(test)]
mod skill_projection_tests {
    use super::active_skills;
    use any_agent::{
        context::OpaquePayload,
        thread::{ThreadSnapshot, extensions::ExtensionRecord},
    };
    use pl_tool::skill::SKILL_VIEW_EXTENSION_FORMAT;
    use serde_json::json;

    #[test]
    fn restored_skill_projection_ignores_legacy_references_and_failures() -> anyhow::Result<()> {
        let mut state = ThreadSnapshot::default();
        for (name, path, success) in [
            ("reference-only", "references/legacy.md", true),
            ("failed", "SKILL.md", false),
            ("main", "SKILL.md", true),
        ] {
            let resource = json!({"kind":"directory", "path":"/mounted/skills"});
            let receipt = json!({
                "success": success,
                "skill": {
                    "name": name,
                    "description": "fixture",
                    "platforms": [],
                    "source": "project",
                    "providerId": "fixture-source",
                    "invocation": {"modelInvocable": true, "userInvocable": true},
                    "resourceBase": resource,
                },
                "filePath": path,
                "resourceBase": resource,
                "resourceHint": "",
                "content": "fixture",
            });
            state.extensions.insert(
                name.into(),
                ExtensionRecord {
                    revision: 1,
                    payload: OpaquePayload::new(
                        SKILL_VIEW_EXTENSION_FORMAT,
                        1,
                        receipt.to_string(),
                    )?,
                },
            );
        }
        assert_eq!(
            active_skills(&state)?,
            vec![("main".into(), "project".into())]
        );
        Ok(())
    }
}

#[cfg(test)]
mod cost_projection_tests {
    use super::*;
    use any_agent::thread::{UsageCostSummary, UsagePricingSummary};
    use pl_studio_statistics::{CostCompleteness, Currency, Decimal, Money};

    #[test]
    fn thread_cost_projection_keeps_currency_evidence_zero_and_unknown_separate()
    -> anyhow::Result<()> {
        let usd = Currency::new("USD")?;
        let eur = Currency::new("EUR")?;
        let estimate = Decimal::from_str_exact("10000000000000000")?;
        let costs = project_costs(&UsagePricingSummary {
            standard: UsageCostSummary {
                known_calls: 3,
                unknown_calls: 1,
                estimated_costs: vec![Money {
                    currency: usd.clone(),
                    amount: estimate,
                }],
                confirmed_costs: vec![
                    Money {
                        currency: usd,
                        amount: Decimal::ONE,
                    },
                    Money {
                        currency: eur,
                        amount: Decimal::from(2),
                    },
                ],
                ..Default::default()
            },
            actual: UsageCostSummary {
                known_calls: 2,
                zero_calls: 2,
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(costs.standard.amounts[0].currency.as_str(), "EUR");
        assert_eq!(
            costs.standard.amounts[0].confirmed_amount,
            Some(Decimal::from(2))
        );
        assert_eq!(
            costs.standard.amounts[1].known_amount.to_string(),
            "10000000000000001"
        );
        assert_eq!(costs.standard.amounts[1].estimated_amount, Some(estimate));
        assert_eq!(
            costs.standard.amounts[1].confirmed_amount,
            Some(Decimal::ONE)
        );
        assert_eq!(
            costs
                .standard
                .coverage
                .native_attempts
                .known_nonzero_records,
            3
        );
        assert_eq!(costs.standard.coverage.unknown_records, 1);
        assert_eq!(costs.standard.completeness, CostCompleteness::Partial);
        assert_eq!(costs.actual.coverage.zero_cost_records, 2);
        assert_eq!(costs.actual.completeness, CostCompleteness::CompleteZero);
        assert!(costs.actual.amounts.is_empty());

        let legacy = project_costs(&UsagePricingSummary {
            legacy_unclassified: Some(
                r#"{"estimatedCosts":[{"currency":"USD","amount":4.5}]}"#.into(),
            ),
            ..Default::default()
        });
        assert!(legacy.standard.amounts.is_empty() && legacy.actual.amounts.is_empty());
        assert_eq!(legacy.standard.completeness, CostCompleteness::Unknown);
        assert_eq!(legacy.actual.completeness, CostCompleteness::Unknown);
        Ok(())
    }
}
