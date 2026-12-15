//! Model-bound context preparation and compaction admission.
use std::collections::BTreeMap;
use std::sync::Arc;

use any_agent::{
    model::{ModelError, ModelFailureKind},
    thread::{
        context_preparation::{
            CompactionCommit, ContextPreparation, ContextPreparationHook,
            ContextPreparationRequest, ContextPreparer,
        },
        extensions::{ExtensionInputs, ExtensionMutation, ExtensionRecord},
    },
};
use pl_model::{
    config::ResolvedModelRoute,
    runtime::{
        ThreadCompactionDecision, ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel,
    },
};

use crate::instruction::{InstructionCatalog, StandalonePurpose};

use super::facts::{RESIDENT_SOURCE, current_facts, is_tool_sdk_source, resident_fact};
use super::instructions::{InstructionBinding, instruction_binding, restore_current_instructions};
use super::mode_workflow::{ModePreparation, freeze_mode_for_turn, prepare_workflow};

pub(crate) const LATEST_RECEIPT: &str = "studio.compaction.latest";

/// Selects the product summary policy without changing provider capabilities.
fn policy(instructions: &InstructionCatalog) -> ThreadCompactionOptions {
    ThreadCompactionOptions {
        strategy: ThreadCompactionStrategy::PreferNative,
        instructions: instructions.standalone(StandalonePurpose::Compaction),
        requirement: "请根据以上完整上下文生成压缩摘要。".into(),
        summary_prefix: "以下是此前对话的压缩摘要。".into(),
        max_output_tokens: None,
    }
}

/// Thread-scoped activation record format written by the Skill tool's main-document load.
///
/// The runtime snapshot derives `activeSkills` from exactly the extensions carrying this format,
/// so clearing that set is the only way to empty the current Skill collection.
const SKILL_VIEW_FORMAT: &str = "pl.tool.skill-view";

/// Binds the policy to the same frozen route as the main model session.
pub(crate) fn preparer(
    route: &ResolvedModelRoute,
    model: ThreadModel,
    modes: Option<crate::mode::ThreadModeManager>,
    models: &pl_model::config::AgentModelConfig,
    instructions: Arc<InstructionCatalog>,
    config_owner: Option<crate::config::ConfigRuntime>,
) -> ContextPreparer {
    let instruction_binding = instruction_binding(route, &model);
    ContextPreparer::new(StudioCompaction {
        model,
        modes,
        reasoning_effort: route
            .effort
            .as_ref()
            .map(|effort| effort.as_str().to_owned()),
        context_window: route.context.context_window,
        options: policy(&instructions),
        instructions,
        base_instructions: route
            .model
            .base
            .model_messages
            .instructions_template
            .clone(),
        wire_api: route.model.extra.binding.transport.protocol,
        instruction_binding,
        supports_function_calling: route.model.extra.capabilities.supports_function_calling(),
        models: models.clone(),
        config_owner,
        role: route.role.clone(),
    })
}

struct StudioCompaction {
    model: ThreadModel,
    modes: Option<crate::mode::ThreadModeManager>,
    reasoning_effort: Option<String>,
    context_window: Option<u64>,
    options: ThreadCompactionOptions,
    instructions: Arc<InstructionCatalog>,
    base_instructions: String,
    wire_api: pl_model::protocol::WireApi,
    instruction_binding: InstructionBinding,
    supports_function_calling: bool,
    models: pl_model::config::AgentModelConfig,
    config_owner: Option<crate::config::ConfigRuntime>,
    role: pl_model::config::AgentRoleId,
}
impl std::fmt::Debug for StudioCompaction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StudioCompaction")
            .field("route", &self.model.route_identity())
            .finish_non_exhaustive()
    }
}

impl ContextPreparationHook for StudioCompaction {
    fn rebase_compaction(
        &self,
        mut request: ContextPreparationRequest,
        commit: CompactionCommit<'_>,
    ) -> Result<(), ModelError> {
        // Recompute local writes, never replay an old mode, instruction or workflow
        // payload against a newer revision. Only the completed inference is immutable.
        request.committed_context.records = std::mem::take(commit.records).into();
        request.model.context = request.committed_context.clone();
        let LocalProjection {
            mode,
            excluded_tool_ids,
            mut instruction_repair,
        } = self.project_local(&mut request, Some(commit.mutations))?;
        // Keep asynchronous capability observations. Only the resident declaration
        // and extension-backed facts can be projected synchronously here.
        *commit.facts = current_facts(
            &request,
            mode.as_deref(),
            self.supports_function_calling,
            std::mem::take(commit.facts).into_iter(),
        )?;
        *commit.records = request.committed_context.records.to_vec();
        *commit.excluded_tool_ids = excluded_tool_ids;
        if instruction_repair.binding.is_some() {
            *commit.instruction_binding = instruction_repair.binding;
        }
        commit.mutations.retain(|mutation| match mutation {
            ExtensionMutation::Put { id, .. } => id == LATEST_RECEIPT,
            // A skill loaded again during inference belongs to the new window.
            ExtensionMutation::Delete {
                id,
                expected_revision,
            } => request.extensions.get(id).is_some_and(|entry| {
                entry.revision == *expected_revision && entry.payload.format() == SKILL_VIEW_FORMAT
            }),
        });
        instruction_repair.mutations.append(commit.mutations);
        *commit.mutations = instruction_repair.mutations;
        Ok(())
    }

    fn validate_program_facts(
        &self,
        catalog: &[any_agent::tool::opaque::ProgramCatalogEntry],
        facts: &[any_agent::thread::RuntimeFact],
    ) -> Result<(), any_agent::thread::ThreadError> {
        use any_agent::thread::ThreadError;
        let expected = if self.supports_function_calling {
            resident_fact(catalog)
        } else {
            None
        };
        if !facts
            .iter()
            .filter(|fact| fact.source_id == RESIDENT_SOURCE)
            .eq(expected.iter())
        {
            return Err(ThreadError::InvalidContext);
        }
        Ok(())
    }

    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        self.prepare_step(request)
            .await
            .unwrap_or_else(|error| ContextPreparation::Failed {
                error,
                mutations: Vec::new(),
            })
    }
}

struct LocalProjection {
    mode: Option<Arc<crate::mode::RegisteredThreadMode>>,
    excluded_tool_ids: Vec<String>,
    instruction_repair: super::instructions::InstructionRepair,
}

impl StudioCompaction {
    fn project_local(
        &self,
        request: &mut ContextPreparationRequest,
        prepared: Option<&[ExtensionMutation]>,
    ) -> Result<LocalProjection, ModelError> {
        let ModePreparation {
            mode,
            mutations: mode_mutations,
            new_turn,
        } = freeze_mode_for_turn(request, self.modes.as_ref(), prepared)?;
        if mode.as_ref().is_some_and(|mode| mode.workflow().is_some())
            && !self.supports_function_calling
        {
            return Err(receipt_error(std::io::Error::other(
                "workflow Mode requires a model supporting function calling",
            )));
        }
        let excluded_tool_ids = if mode.as_ref().is_some_and(|mode| mode.workflow().is_none()) {
            crate::workflow_tool::workflow_tool_ids()
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        request.exclude_tools(&excluded_tool_ids);
        let mut instruction_repair = restore_current_instructions(
            request,
            &self.instructions,
            &self.base_instructions,
            self.wire_api,
            &self.instruction_binding,
            mode.as_deref(),
            mode_mutations,
        )?;
        if let Some(mode) = mode.as_deref().filter(|_| new_turn)
            && let Some(mutation) = prepare_workflow(request, mode)?
        {
            instruction_repair.mutations.push(mutation);
        }
        Ok(LocalProjection {
            mode,
            excluded_tool_ids,
            instruction_repair,
        })
    }

    async fn prepare_step(
        &self,
        mut request: ContextPreparationRequest,
    ) -> Result<ContextPreparation, ModelError> {
        let frozen = request.extensions.clone();
        let mut inputs = ExtensionInputs::capture(
            &frozen,
            &[
                crate::studio::model_route::AGENT_PROFILE_EXTENSION,
                crate::mode::MODE_EXTENSION,
                crate::instruction::INSTRUCTIONS_EXTENSION,
                "studio.instructions.binding",
                "studio.workspace",
            ],
        );
        // Source summarization must see committed instructions before target repair.
        let mut source_context = request.committed_context.clone();
        let LocalProjection {
            mode,
            excluded_tool_ids,
            mut instruction_repair,
        } = self.project_local(&mut request, None)?;
        let repaired_instructions = !request
            .committed_context
            .records
            .ptr_eq(&source_context.records);
        let repaired_document =
            super::facts::reconcile_project_document(&mut request, &mut source_context);
        let mut facts = current_facts(
            &request,
            mode.as_deref(),
            self.supports_function_calling,
            request
                .current_facts
                .iter()
                .filter(|fact| !is_tool_sdk_source(&fact.source_id))
                .cloned(),
        )?;
        if self.supports_function_calling {
            super::targets::refresh(&request, &mut facts).await;
            super::capabilities::refresh(&request, &mut facts).await;
        }
        inputs.include_keys(&frozen, &[LATEST_RECEIPT]);
        let (previous_summary, handoff) = if request.compaction_applied {
            (None, None)
        } else {
            // Resolve source provenance before the target encodes old tool calls or checkpoints.
            let summary = active_text_summary(&source_context.records, &request.extensions);
            let handoff = self.handoff_source(&source_context.records, summary.as_ref())?;
            (summary, handoff)
        };
        let keep = if handoff.is_some() {
            false
        } else if request.compaction_applied
            || source_context
                .records
                .iter()
                .all(|record| record.source == any_agent::context::ContextSource::Instruction)
        {
            true
        } else {
            let preview = request.preview_with_facts(&facts).map_err(receipt_error)?;
            self.model
                .compaction_decision(
                    &preview,
                    request.previous_usage.as_ref(),
                    request.force_compaction,
                )
                .await?
                == ThreadCompactionDecision::Keep
        };
        if keep {
            // A normal preview uses the frozen projection. A compaction instead
            // restores these facts from the owner's staged extensions at commit.
            inputs.include_keys(&frozen, super::facts::PROGRESS_EXTENSIONS);
            // Only a non-compacting commit needs the repaired records as an owned candidate.
            let replacement = (repaired_instructions || repaired_document).then(|| {
                any_agent::thread::ReplaceContext {
                    expected_revision: request.committed_context.revision,
                    reason: any_agent::thread::ContextReplacementReason::Rebuild,
                    records: request.committed_context.records.to_vec(),
                }
            });
            return Ok(ContextPreparation::Prepared {
                excluded_tool_ids,
                inputs,
                instruction_binding: instruction_repair.binding,
                rejected_mutations: Vec::new(),
                replacement,
                facts,
                mutations: instruction_repair.mutations,
            });
        }
        let (compactor, reasoning_effort, context_window) = match &handoff {
            Some((model, route)) => (
                model,
                route
                    .effort
                    .as_ref()
                    .map(|effort| effort.as_str().to_owned()),
                route.context.context_window,
            ),
            None => (
                &self.model,
                self.reasoning_effort.clone(),
                self.context_window,
            ),
        };
        let (inference_id, members) = request
            .enter_model_compacting()
            .await
            .map_err(compaction_admission_error)?;
        let call = CompactionCall {
            inference_id,
            turn_id: request.model.turn_id.clone(),
            context_window,
            reasoning_effort,
            effort_source: if handoff.is_some() {
                CompactionEffortSource::CurrentModelDefault
            } else {
                CompactionEffortSource::FrozenRoute
            },
            previous_summary,
        };
        let previous = request
            .extensions
            .get(LATEST_RECEIPT)
            .map(|record| record.revision);
        // A committed summary replaces the context that carried the loaded Skill bodies, so the
        // activation extensions it consumed are cleared in the same candidate batch. The deletes
        // ride only on the successful replacement: an unreached, failed, cancelled or rejected
        // preparation keeps its activation set, and historical Skill Items stay durable.
        let skill_clears = skill_activation_clears(&request.extensions);
        let mut model_request = request.model.clone();
        model_request.context = if handoff.is_some() {
            source_context
        } else {
            request.committed_context.clone()
        };
        model_request.context.records = model_request.context.records.filtered(|record| {
                use crate::agent_host::tools::{PLATFORM_SOURCE, SESSION_FILES_SOURCE};
                use crate::instruction::PROJECT_INSTRUCTIONS_SOURCE;
                use any_agent::context::ContextSource;

                // These facts are restored from their current owners after replacement.
                // Their text cannot be reliably removed once paraphrased into a summary.
                !matches!(&record.source, ContextSource::RuntimeFact { source_id }
                    if is_tool_sdk_source(source_id) || super::facts::is_progress_fact(source_id)
                        || matches!(source_id.as_str(), PROJECT_INSTRUCTIONS_SOURCE | PLATFORM_SOURCE | SESSION_FILES_SOURCE))
            });
        model_request.attempt_id = call.inference_id.clone();
        model_request.members = Some(members);
        let mut options = self.options.clone();
        if handoff.is_some() {
            options.strategy = ThreadCompactionStrategy::PortableTextSummary;
            // Only committed source history is exposed to the auxiliary request.
            model_request.tools = Default::default();
            model_request.solo_tool_ids = Default::default();
        }
        match compactor.compact(model_request, options).await {
            Ok(mut result) => {
                let mut receipt = call.receipt(CompactionAccounting {
                    binding: result.binding,
                    accounting: result.accounting,
                    model_observation: result.model_observation,
                    timing: result.timing,
                });
                receipt.implementation = Some(
                    match result.implementation {
                        ThreadCompactionStrategy::TextSummary
                        | ThreadCompactionStrategy::PortableTextSummary => "textSummary",
                        ThreadCompactionStrategy::PreferNative => "native",
                    }
                    .into(),
                );
                receipt.retained_through_record_id = result
                    .replacement
                    .records
                    .last()
                    .map(|record| record.id.clone());
                if handoff.is_some() {
                    request.committed_context.records =
                        std::mem::take(&mut result.replacement.records).into();
                    request.model.context.records = request.committed_context.records.clone();
                    match restore_current_instructions(
                        &mut request,
                        &self.instructions,
                        &self.base_instructions,
                        self.wire_api,
                        &self.instruction_binding,
                        mode.as_deref(),
                        Vec::new(),
                    ) {
                        Ok(repair) => {
                            result.replacement.records = request.committed_context.records.to_vec();
                            if repair.binding.is_some() {
                                instruction_repair.binding = repair.binding;
                            }
                        }
                        Err(error) => {
                            receipt.error = Some(error.to_string());
                            return failure_with_receipt(error, previous, receipt);
                        }
                    }
                }
                let mut rejected = receipt.clone();
                rejected.error =
                    Some("context preparation candidate was cancelled or rejected".into());
                receipt.context_summary = match result.implementation {
                    ThreadCompactionStrategy::TextSummary
                    | ThreadCompactionStrategy::PortableTextSummary => {
                        Some(pl_model::runtime::TextCompactionBinding {
                            inference_id: receipt.inference_id.clone(),
                            binding: receipt.binding.clone(),
                            retained_through_record_id: receipt.retained_through_record_id.clone(),
                            portable: result.implementation
                                == ThreadCompactionStrategy::PortableTextSummary,
                        })
                    }
                    ThreadCompactionStrategy::PreferNative => None,
                };
                let rejected_mutations = vec![receipt_mutation(previous, rejected)?];
                let mutation = receipt_mutation(previous, receipt)?;
                Ok(ContextPreparation::Prepared {
                    excluded_tool_ids,
                    inputs,
                    instruction_binding: instruction_repair.binding,
                    rejected_mutations,
                    replacement: Some(result.replacement),
                    facts,
                    mutations: instruction_repair
                        .mutations
                        .into_iter()
                        .chain(skill_clears)
                        .chain(std::iter::once(mutation))
                        .collect(),
                })
            }
            Err(error) => {
                let Some(failure) = pl_model::runtime::model_failure_receipt(&error)? else {
                    return Err(error);
                };
                let mut receipt = call.receipt(CompactionAccounting {
                    binding: failure.binding,
                    accounting: failure.accounting,
                    model_observation: failure.model_observation,
                    timing: failure.timing,
                });
                receipt.error = Some(failure.message);
                failure_with_receipt(error, previous, receipt)
            }
        }
    }
    fn handoff_source(
        &self,
        records: &any_agent::context::ContextRecords,
        summary: Option<&pl_model::runtime::TextCompactionBinding>,
    ) -> Result<Option<(ThreadModel, ResolvedModelRoute)>, any_agent::model::ModelError> {
        use pl_model::config::{AccountId, ModelRouteConfig, ReasoningEffort};
        let Some(binding) = ThreadModel::latest_replay_binding(records, summary)? else {
            return Ok(None);
        };
        let source_identity = binding.route_identity();
        if source_identity == self.model.route_identity() {
            return Ok(None);
        }
        let resolve = || -> anyhow::Result<_> {
            let account_id = AccountId::new(binding.account_id.clone())?;
            let account = self
                .models
                .accounts
                .get(&account_id)
                .ok_or_else(|| anyhow::anyhow!("compaction source account is unavailable"))?;
            let entry = account
                .effective_catalog(None)?
                .into_iter()
                .find(|entry| entry.model.base.slug == binding.model_id)
                .ok_or_else(|| anyhow::anyhow!("compaction source model is unavailable"))?;
            let route = self.models.resolve_route(
                self.role.clone(),
                &ModelRouteConfig {
                    account_id,
                    model_id: binding.model_id.clone(),
                    effort: entry.model.default_effort().map(ReasoningEffort::new),
                },
            )?;
            crate::studio::delegation::validate_credential(&route)?;
            let runtime = match &self.config_owner {
                Some(owner) => owner.bind_model_route(&route)?,
                None => pl_model::runtime::from_route(&route)?,
            };
            let model = ThreadModel::new(runtime, route.reasoning_config());
            anyhow::ensure!(
                model.route_identity() == source_identity,
                "compaction source route no longer matches the committed context"
            );
            Ok((model, route))
        };
        resolve()
            .map(Some)
            .map_err(|source| any_agent::model::ModelError {
                context_recovery: None,
                kind: any_agent::model::ModelFailureKind::Unavailable,
                details: None,
                usage: Default::default(),
                source: Some(source.into()),
            })
    }
}

struct CompactionCall {
    inference_id: String,
    turn_id: String,
    context_window: Option<u64>,
    reasoning_effort: Option<String>,
    effort_source: CompactionEffortSource,
    previous_summary: Option<pl_model::runtime::TextCompactionBinding>,
}

struct CompactionAccounting {
    binding: pl_model::runtime::ModelCallBinding,
    accounting: pl_model::model::InferenceAccounting,
    model_observation: Option<crate::InferenceModelObservation>,
    timing: Option<crate::InferenceTiming>,
}

impl CompactionCall {
    fn receipt(self, result: CompactionAccounting) -> CompactionReceipt {
        CompactionReceipt {
            inference_id: self.inference_id,
            binding: result.binding,
            reasoning_effort: self.reasoning_effort,
            requested_service_tier: Some("notApplicable".into()),
            reasoning_effort_source: Some(self.effort_source),
            context_window: self.context_window,
            turn_id: self.turn_id,
            accounting: result.accounting,
            model_observation: result.model_observation,
            timing: result.timing,
            implementation: None,
            error: None,
            retained_through_record_id: None,
            context_summary: self.previous_summary,
        }
    }
}

pub(crate) fn replay_model_key(
    snapshot: &any_agent::thread::ThreadSnapshot,
) -> Option<pl_model::config::AccountModelKey> {
    let records = &snapshot.context.records;
    let summary = active_text_summary(records, &snapshot.extensions);
    let binding = ThreadModel::latest_replay_binding(records, summary.as_ref()).ok()??;
    Some(pl_model::config::AccountModelKey {
        account_id: binding.account_id,
        model_id: binding.model_id,
    })
}

fn active_text_summary(
    records: &any_agent::context::ContextRecords,
    extensions: &BTreeMap<String, ExtensionRecord>,
) -> Option<pl_model::runtime::TextCompactionBinding> {
    let record = extensions.get(LATEST_RECEIPT)?;
    // Historical text diagnostics are optional; their absence is not a native replay failure.
    let receipt = decode_receipt(record.payload.version(), record.payload.content()).ok()?;
    // A successful old envelope itself is sufficient provenance; failed old envelopes cannot
    // establish the source of a different summary. Never infer that source from its selector.
    let origin = receipt.context_summary.or_else(|| {
        (receipt.error.is_none() && receipt.implementation.as_deref() == Some("textSummary"))
            .then_some(pl_model::runtime::TextCompactionBinding {
                inference_id: receipt.inference_id,
                binding: receipt.binding,
                retained_through_record_id: receipt.retained_through_record_id,
                portable: false,
            })
    });
    origin.filter(|origin| records.get_by_id(&format!("compaction:{}", origin.inference_id)).is_some_and(|record| {
        matches!(&record.source, any_agent::context::ContextSource::Runtime { source_id } if source_id == "model.compaction")
            && record.content.iter().any(|content| matches!(content, any_agent::context::ContextContent::Text { .. }))
    }))
}

// Reliable admission must complete before the auxiliary model can run.
fn compaction_admission_error(source: any_agent::thread::ThreadError) -> ModelError {
    let kind = match &source {
        any_agent::thread::ThreadError::Cancelled | any_agent::thread::ThreadError::Closed => {
            ModelFailureKind::Cancelled
        }
        _ => ModelFailureKind::Unavailable,
    };
    ModelError {
        context_recovery: None,
        kind,
        details: None,
        usage: Default::default(),
        source: Some(Box::new(source)),
    }
}

fn failure_with_receipt(
    error: ModelError,
    previous: Option<u64>,
    receipt: CompactionReceipt,
) -> Result<ContextPreparation, ModelError> {
    Ok(ContextPreparation::Failed {
        error,
        mutations: vec![receipt_mutation(previous, receipt)?],
    })
}

/// Only activations consumed by this summary are eligible for removal.
fn skill_activation_clears(
    extensions: &BTreeMap<String, ExtensionRecord>,
) -> Vec<ExtensionMutation> {
    extensions
        .iter()
        .filter(|(_, record)| record.payload.format() == SKILL_VIEW_FORMAT)
        .map(|(id, record)| ExtensionMutation::Delete {
            id: id.clone(),
            expected_revision: record.revision,
        })
        .collect()
}

/// Distinguishes the current source-model default from the admitted target route's effort.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CompactionEffortSource {
    FrozenRoute,
    CurrentModelDefault,
}

/// Auxiliary model accounting is retained separately from normal turn-response receipts.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CompactionReceipt {
    pub inference_id: String,
    pub binding: pl_model::runtime::ModelCallBinding,
    pub reasoning_effort: Option<String>,
    /// Newly recorded compaction requests do not have a selectable tier. Historical
    /// receipts retain absence so reprojecting them does not change a durable call hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort_source: Option<CompactionEffortSource>,
    pub context_window: Option<u64>,
    pub turn_id: String,
    pub accounting: pl_model::model::InferenceAccounting,
    pub timing: Option<crate::InferenceTiming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_observation: Option<crate::InferenceModelObservation>,
    pub implementation: Option<String>,
    pub error: Option<String>,
    /// The replacement's retained tail predates this summary, despite appearing after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_through_record_id: Option<String>,
    /// At most one successful text-summary origin still present in the committed context.
    /// A later failed auxiliary call must not overwrite the provenance of unchanged history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_summary: Option<pl_model::runtime::TextCompactionBinding>,
}

impl CompactionReceipt {
    /// v5 is a context outcome. Its costs are owned by the original settlement effects.
    pub(crate) const VERSION: u32 = 6;

    pub(crate) fn into_payload(
        self,
    ) -> Result<any_agent::context::OpaquePayload, any_agent::model::ModelError> {
        let payload = serde_json::to_string(&self).map_err(receipt_error)?;
        any_agent::context::OpaquePayload::new("pl.studio.compaction", Self::VERSION, payload)
            .map_err(receipt_error)
    }
}
fn receipt_mutation(
    expected_revision: Option<u64>,
    receipt: CompactionReceipt,
) -> Result<ExtensionMutation, any_agent::model::ModelError> {
    let payload = receipt.into_payload()?;
    Ok(ExtensionMutation::Put {
        id: LATEST_RECEIPT.into(),
        expected_revision,
        payload,
    })
}
pub(super) fn receipt_error(
    source: impl std::error::Error + Send + Sync + 'static,
) -> any_agent::model::ModelError {
    any_agent::model::ModelError {
        context_recovery: None,
        kind: any_agent::model::ModelFailureKind::InvalidResponse,
        details: None,
        usage: Default::default(),
        source: Some(Box::new(source)),
    }
}

/// Ordinary consumers only accept the prepared current receipt.
pub(crate) fn decode_receipt(version: u32, content: &str) -> anyhow::Result<CompactionReceipt> {
    anyhow::ensure!(
        version == CompactionReceipt::VERSION,
        "unsupported compaction receipt version"
    );
    Ok(serde_json::from_str(content)?)
}

#[cfg(test)]
#[path = "compaction_tests.rs"]
mod tests;
