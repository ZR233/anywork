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

use pl_tool::skill::SKILL_VIEW_EXTENSION_FORMAT as SKILL_VIEW_FORMAT;

use crate::instruction::{InstructionCatalog, StandalonePurpose};

use super::checkpoint_recovery::{
    CHECKPOINT_SOURCE, CheckpointHistory, contains_checkpoint, missing_pair, preserve_with_advice,
};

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

#[cfg(test)]
pub(crate) fn preparer(
    route: &ResolvedModelRoute,
    model: ThreadModel,
    modes: Option<crate::mode::ThreadModeManager>,
    instructions: Arc<InstructionCatalog>,
) -> ContextPreparer {
    preparer_with_history(route, model, modes, instructions, Default::default())
}

/// Binds the policy to the same frozen route as the main model session.
pub(crate) fn preparer_with_history(
    route: &ResolvedModelRoute,
    model: ThreadModel,
    modes: Option<crate::mode::ThreadModeManager>,
    instructions: Arc<InstructionCatalog>,
    checkpoint_history: CheckpointHistory,
) -> ContextPreparer {
    let instruction_binding = instruction_binding(route, &model);
    ContextPreparer::new(StudioCompaction {
        checkpoint_history,
        model,
        modes,
        reasoning_effort: route
            .effort
            .as_ref()
            .map(|effort| effort.as_str().to_owned()),
        context_window: route.context.context_window,
        options: policy(&instructions),
        instructions,
        base_instructions: route.model.spec.metadata.instructions.clone(),
        wire_api: route.model.spec.binding.api(),
        instruction_binding,
        supports_function_calling: route.model.spec.capabilities.supports_function_calling(),
    })
}

struct StudioCompaction {
    checkpoint_history: CheckpointHistory,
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
}
impl std::fmt::Debug for StudioCompaction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StudioCompaction")
            .field("route", &self.model.route_identity())
            .finish_non_exhaustive()
    }
}

impl ContextPreparationHook for StudioCompaction {
    fn recovery_input_bytes(
        &self,
        request: &any_agent::model::ModelRequest,
    ) -> Result<usize, any_agent::thread::ThreadError> {
        self.model
            .recovery_input_bytes(request)
            .map_err(|error| any_agent::thread::ThreadError::Model(std::sync::Arc::new(error)))
    }

    fn consumed_input_extensions(
        &self,
        turn_id: &str,
        inputs: &[&any_agent::thread::input::InputRecord],
        extensions: &BTreeMap<String, ExtensionRecord>,
    ) -> Result<Vec<ExtensionMutation>, ModelError> {
        let mut writes = crate::studio::runtime::session_references::consume_grants(
            turn_id,
            inputs,
            extensions,
            self.modes.is_some()
                && !extensions.contains_key(crate::studio::model_route::AGENT_PROFILE_EXTENSION),
        )
        .map_err(|error| receipt_error(std::io::Error::other(error)))?;
        // Inputs arrive in admission order. A single commit may consume several
        // messages; stage only the latest receipt for each extension key.
        let mut loaded = BTreeMap::new();
        for input in inputs {
            for skill in pl_studio_session::prompt_input::decode_user_skills(&input.input.payload)
                .map_err(|error| receipt_error(std::io::Error::other(error)))?
            {
                loaded.insert(skill.name.to_ascii_lowercase(), skill);
            }
        }
        for skill in loaded.into_values() {
            writes.push(
                pl_tool::skill::skill_activation_write(&skill, extensions)
                    .map_err(receipt_error)?,
            );
        }
        Ok(writes)
    }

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
            ExtensionMutation::Put { id, .. } => id == LATEST_RECEIPT || id == CHECKPOINT_SOURCE,
            // A skill loaded again during inference belongs to the new window.
            ExtensionMutation::Delete {
                id,
                expected_revision,
            } => request.extensions.get(id).is_some_and(|entry| {
                entry.revision == *expected_revision
                    && (entry.payload.format() == SKILL_VIEW_FORMAT || id == CHECKPOINT_SOURCE)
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
        let mut excluded_tool_ids = if mode.as_ref().is_some_and(|mode| mode.workflow().is_none()) {
            crate::workflow_tool::workflow_tool_ids()
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let references_active =
            crate::studio::runtime::session_references::preview_has_grants(request, mode.is_some())
                .map_err(|error| receipt_error(std::io::Error::other(error)))?;
        if !references_active {
            excluded_tool_ids
                .extend(crate::studio::runtime::session_references::TOOL_IDS.map(str::to_owned));
        }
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
                crate::studio::runtime::session_references::EXTENSION,
            ],
        );
        let previous_records = request.committed_context.records.clone();
        let LocalProjection {
            mode,
            excluded_tool_ids,
            instruction_repair,
        } = self.project_local(&mut request, None)?;
        let repaired_instructions = !request.committed_context.records.ptr_eq(&previous_records);
        let repaired_document = super::facts::reconcile_project_document(&mut request);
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
        inputs.include_keys(&frozen, &[LATEST_RECEIPT, CHECKPOINT_SOURCE]);
        let source = frozen.get(CHECKPOINT_SOURCE);
        let recovery = if contains_checkpoint(&request.committed_context)
            && self
                .model
                .validate_context_origin(&request.committed_context)
                .is_err()
        {
            if request.compaction_applied {
                return Err(missing_pair());
            }
            Some(
                self.checkpoint_history
                    .load(request.runtime_epoch, source)
                    .await?,
            )
        } else {
            None
        };
        let mut restored = None;
        let keep = if let Some(history) = &recovery {
            let mut preview = request.preview_with_facts(&facts).map_err(receipt_error)?;
            preview.context = ThreadModel::restore_history(&preview.context, history)
                .map_err(preserve_with_advice)?;
            preview.committed_private_context = None;
            if self
                .model
                .compaction_decision(&preview, None, request.force_compaction)
                .await?
                == ThreadCompactionDecision::Keep
            {
                restored = Some(ThreadModel::restore_history(
                    &request.committed_context,
                    history,
                )?);
                true
            } else {
                false
            }
        } else if request.compaction_applied
            || request
                .committed_context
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
            let mut mutations = instruction_repair.mutations;
            if restored.is_some()
                && let Some(entry) = source
            {
                mutations.push(ExtensionMutation::Delete {
                    id: CHECKPOINT_SOURCE.into(),
                    expected_revision: entry.revision,
                });
            }
            let replacement = (restored.is_some() || repaired_instructions || repaired_document)
                .then(|| any_agent::thread::ReplaceContext {
                    expected_revision: request.committed_context.revision,
                    reason: any_agent::thread::ContextReplacementReason::Rebuild,
                    records: restored
                        .as_ref()
                        .unwrap_or(&request.committed_context)
                        .records
                        .to_vec(),
                });
            return Ok(ContextPreparation::Prepared {
                excluded_tool_ids,
                inputs,
                instruction_binding: instruction_repair.binding,
                rejected_mutations: Vec::new(),
                replacement,
                facts,
                mutations,
            });
        }
        let (inference_id, members) = request
            .enter_model_compacting()
            .await
            .map_err(compaction_admission_error)?;
        let call = CompactionCall {
            inference_id,
            turn_id: request.model.turn_id.clone(),
            context_window: self.context_window,
            reasoning_effort: self.reasoning_effort.clone(),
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
        model_request.context = request.committed_context.clone();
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
        model_request.stream = Some(members);
        let result = if let Some(history) = recovery {
            self.model
                .compact_from_retained_context(model_request, self.options.clone(), &history)
                .await
                .map_err(preserve_with_advice)
        } else {
            self.model
                .compact(model_request, self.options.clone())
                .await
        };
        match result {
            Ok(result) => {
                let mut receipt = call.receipt(CompactionAccounting {
                    binding: result.binding,
                    accounting: result.accounting,
                    model_observation: result.model_observation,
                    timing: result.timing,
                });
                receipt.implementation = Some(
                    match result.implementation {
                        ThreadCompactionStrategy::TextSummary => "textSummary",
                        ThreadCompactionStrategy::PreferNative => "native",
                    }
                    .into(),
                );
                let archive = match self
                    .checkpoint_history
                    .stage(
                        request.runtime_epoch,
                        source,
                        &request.committed_context,
                        &result.replacement,
                    )
                    .await
                {
                    Ok(mutation) => mutation,
                    Err(error) => {
                        receipt.error = Some(error.to_string());
                        return failure_with_receipt(error, previous, receipt);
                    }
                };
                let mut rejected = receipt.clone();
                rejected.error =
                    Some("context preparation candidate was cancelled or rejected".into());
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
                        .chain(archive)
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
}

struct CompactionCall {
    inference_id: String,
    turn_id: String,
    context_window: Option<u64>,
    reasoning_effort: Option<String>,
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
            reasoning_effort_source: Some(CompactionEffortSource::FrozenRoute),
            context_window: self.context_window,
            turn_id: self.turn_id,
            accounting: result.accounting,
            model_observation: result.model_observation,
            timing: result.timing,
            implementation: None,
            error: None,
        }
    }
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

/// Existing receipts may record a historical source-model default.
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

#[cfg(test)]
fn decode_receipt(version: u32, content: &str) -> anyhow::Result<CompactionReceipt> {
    anyhow::ensure!(
        version == CompactionReceipt::VERSION,
        "unsupported compaction receipt version"
    );
    Ok(serde_json::from_str(content)?)
}

#[cfg(test)]
#[path = "compaction_tests.rs"]
mod tests;
