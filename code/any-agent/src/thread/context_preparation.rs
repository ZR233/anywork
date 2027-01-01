//! Optional host-owned context transformation before an ordinary model request is admitted.
use super::model_step::StepInputs;
use super::*;
use crate::{model::ModelStreamSender, tool::opaque::ProgramCatalogEntry};
use extensions::{ExtensionMutation, ExtensionRecord};
use std::{collections::BTreeMap, fmt, future::Future};

/// Frozen full request preview and committed history. New input is previewed, never consumed.
#[derive(Debug, Clone)]
pub struct ContextPreparationRequest {
    /// Identifies the live owner of the committed context, including after cold restore.
    pub runtime_epoch: current::RuntimeEpoch,
    pub model: ModelRequest,
    /// The Turn's initiating input while it is still pending admission.
    /// Later steps and steering do not turn a consumed input into a new initiation.
    pub turn_input: Option<input::ThreadInput>,
    /// The immutable pending Thread inputs selected for this exact model request.
    pub pending_inputs: Vec<input::ThreadInput>,
    /// One capacity-recovery pass for a refused local preparation or an admitted service request.
    pub force_compaction: bool,
    /// This step has already committed its capacity recovery replacement.
    pub compaction_applied: bool,
    pub committed_context: ContextSnapshot,
    /// Latest facts at admission, including facts installed with the current runtime binding.
    pub current_facts: Arc<[RuntimeFact]>,
    runtime_binding: Option<RuntimeBinding>,
    tool_ids: Vec<String>,
    program_catalog: Arc<[ProgramCatalogEntry]>,
    first_input_record: Option<String>,
    pub extensions: Arc<BTreeMap<String, ExtensionRecord>>,
    pub extension_sequence: u64,
    pub previous_usage: Option<PreviousContextUsage>,
    compacting_sender: tokio::sync::mpsc::Sender<CompactionAdmission>,
}

impl ContextPreparationRequest {
    /// Reads the host binding installed alongside this request's tool plan.
    pub fn runtime_binding<T: std::any::Any>(&self) -> Option<&T> {
        self.runtime_binding.as_ref().and_then(RuntimeBinding::get)
    }

    /// Whether the captured plan exposes the tool directly or through a Program.
    pub fn has_tool(&self, id: &str) -> bool {
        self.tool_ids
            .binary_search_by(|candidate| candidate.as_str().cmp(id))
            .is_ok()
    }

    /// Program declarations admitted by the same plan as the model request.
    pub fn program_catalog(&self) -> &[ProgramCatalogEntry] {
        &self.program_catalog
    }

    /// Applies the Core plan's exclusions to the preview. Control tools and the required
    /// reviewer report retain their existing protection against workflow exclusions.
    pub fn exclude_tools(&mut self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        self.tool_ids.retain(|id| {
            !self
                .program_catalog
                .iter()
                .any(|entry| entry.declaration.tool_id == *id && entry.excluded_by(ids))
        });
        self.program_catalog = self
            .program_catalog
            .iter()
            .filter(|entry| !entry.excluded_by(ids))
            .cloned()
            .collect();
    }

    /// Previews the same snapshots and clears staged by the owner, before frozen input.
    pub fn preview_with_facts(&self, facts: &[RuntimeFact]) -> Result<ModelRequest, ThreadError> {
        let facts = super::facts::complete_facts(&self.current_facts, facts.iter().cloned())?;
        let mut preview = self.model.clone();
        let records = &mut preview.context.records;
        let before = self
            .first_input_record
            .as_ref()
            .and_then(|id| records.record_position(id))
            .unwrap_or(records.len());
        let revision = self
            .committed_context
            .revision
            .checked_add(1)
            .ok_or(ThreadError::RevisionExhausted)?;
        super::facts::restore_facts(records, &facts, revision, before);
        Ok(preview)
    }

    /// Reports that context preparation has entered active context compaction.
    ///
    /// Success means the original owner retains the reliable start obligation before publishing
    /// [`ModelExecutionPhase::CompactingContext`], not that storage has flushed it. Repeated calls
    /// within this invocation are idempotent. Once sent, await the reply even during cancellation.
    ///
    /// # Errors
    /// Returns cancellation, closed ownership, the original storage admission failure, or
    /// [`ThreadError::PendingInteraction`] when the Owner defers this admission. A hook that
    /// wraps this error in a model failure must preserve it as the source.
    pub async fn enter_compacting(&self) -> Result<(), ThreadError> {
        self.admit_compacting(None).await.map(|_| ())
    }

    /// Starts this preparation's model settlement stream with an owner-assigned attempt ID.
    /// Reentering the same preparation returns the original ID and sender.
    /// Has the same deferral and cancellation contract as [`Self::enter_compacting`].
    pub async fn enter_model_compacting(&self) -> Result<(String, ModelStreamSender), ThreadError> {
        self.admit_compacting(Some(self.model.cancellation.clone()))
            .await?
            .ok_or(ThreadError::InvalidIdentity)
    }

    async fn admit_compacting(
        &self,
        model: Option<CancellationToken>,
    ) -> Result<Option<AdmittedCompactionModel>, ThreadError> {
        if self.compaction_applied {
            return Err(ThreadError::InvalidContext);
        }
        let permit = self
            .compacting_sender
            .reserve()
            .await
            .map_err(|_| ThreadError::Closed)?;
        let (reply, admitted) = oneshot::channel();
        permit.send(CompactionAdmission { model, reply });
        admitted.await.map_err(|_| ThreadError::Closed)?
    }
}

type AdmittedCompactionModel = (String, ModelStreamSender);

pub(super) struct CompactionAdmission {
    model: Option<CancellationToken>,
    reply: oneshot::Sender<Result<Option<AdmittedCompactionModel>, ThreadError>>,
}

pub(super) struct CompactionCall {
    pub(super) receiver: tokio::sync::mpsc::Receiver<CompactionAdmission>,
    cancellation: CancellationToken,
    operation_id: Option<String>,
    turn_id: Option<String>,
    attempt_id: Option<String>,
    model: Option<AdmittedCompactionModel>,
    admission_deferred: bool,
    interaction_generation: u64,
}

/// Candidate observation; validate the final input with [`Self::matches_input`] and its route.
pub use crate::model::PreviousContextUsage;

/// Prepared replacement and producer facts. Successful replacement and receipts commit together.
#[derive(Debug)]
pub enum ContextPreparation {
    Unchanged,
    Prepared {
        inputs: extensions::ExtensionInputs,
        instruction_binding: Option<extensions::InstructionRevisionBinding>,
        /// Producer accounting only; committed if the candidate is cancelled or rejected.
        rejected_mutations: Vec<ExtensionMutation>,
        replacement: Option<ReplaceContext>,
        /// Complete current fact set after preparation. Carry through installed facts that this
        /// hook does not own so that context replacement restores them with the new window.
        facts: Vec<RuntimeFact>,
        mutations: Vec<ExtensionMutation>,
        /// Host-owned visibility restriction for this request. It can only remove registered tools.
        excluded_tool_ids: Vec<String>,
    },
    Failed {
        error: ModelError,
        /// Observed accounting only, independently committed against the current ledger revision.
        mutations: Vec<ExtensionMutation>,
    },
}

/// Host-owned parts of a compaction, refreshed before the owner appends concurrent history.
pub struct CompactionCommit<'a> {
    pub records: &'a mut Vec<ContextRecord>,
    pub instruction_binding: &'a mut Option<extensions::InstructionRevisionBinding>,
    pub mutations: &'a mut Vec<ExtensionMutation>,
    pub excluded_tool_ids: &'a mut Vec<String>,
    pub facts: &'a mut Vec<RuntimeFact>,
}

/// An optional context policy; implementation owns model protocols and its reduction algorithm.
pub trait ContextPreparationHook: Send + Sync + fmt::Debug + 'static {
    /// Rebuild local projections and writes from the latest extensions without I/O.
    /// The owner has already merged concurrent fact changes into the candidate.
    fn rebase_compaction(
        &self,
        _request: ContextPreparationRequest,
        _commit: CompactionCommit<'_>,
    ) -> Result<(), ModelError> {
        Ok(())
    }

    /// Measure a capacity repair before committing it. Model-aware hooks use
    /// the provider projection. Custom hooks default to canonical record bytes.
    fn recovery_input_bytes(&self, request: &ModelRequest) -> Result<usize, ThreadError> {
        crate::thread::journal::encoded_json_bytes(&request.context.records)
            .map_err(|_| ThreadError::InvalidContext)?
            .try_into()
            .map_err(|_| ThreadError::InvalidContext)
    }

    /// Checks that the staged facts agree with the plan after applying the host's exclusions.
    fn validate_program_facts(
        &self,
        _catalog: &[ProgramCatalogEntry],
        _facts: &[RuntimeFact],
    ) -> Result<(), ThreadError> {
        Ok(())
    }

    /// Stages host metadata at actual model admission, not during speculative
    /// preparation. The owner commits these writes with the exact input consumption.
    fn consumed_input_extensions(
        &self,
        _turn_id: &str,
        _inputs: &[&input::InputRecord],
        _extensions: &BTreeMap<String, ExtensionRecord>,
    ) -> Result<Vec<ExtensionMutation>, ModelError> {
        Ok(Vec::new())
    }

    /// Produces a candidate without mutating its caller. Must finish cleanup on cancellation.
    fn before_step(
        &self,
        request: ContextPreparationRequest,
    ) -> impl Future<Output = ContextPreparation> + Send;
}
trait ErasedHook: Send + Sync + fmt::Debug {
    fn recovery_input_bytes(&self, request: &ModelRequest) -> Result<usize, ThreadError>;
    fn consumed_input_extensions(
        &self,
        turn_id: &str,
        inputs: &[&input::InputRecord],
        extensions: &BTreeMap<String, ExtensionRecord>,
    ) -> Result<Vec<ExtensionMutation>, ModelError>;

    fn rebase_compaction(
        &self,
        request: ContextPreparationRequest,
        commit: CompactionCommit<'_>,
    ) -> Result<(), ModelError>;

    fn validate_program_facts(
        &self,
        catalog: &[ProgramCatalogEntry],
        facts: &[RuntimeFact],
    ) -> Result<(), ThreadError>;

    fn before_step(
        &self,
        request: ContextPreparationRequest,
    ) -> futures::future::BoxFuture<'_, ContextPreparation>;
}
impl<T: ContextPreparationHook> ErasedHook for T {
    fn recovery_input_bytes(&self, request: &ModelRequest) -> Result<usize, ThreadError> {
        ContextPreparationHook::recovery_input_bytes(self, request)
    }
    fn consumed_input_extensions(
        &self,
        turn_id: &str,
        inputs: &[&input::InputRecord],
        extensions: &BTreeMap<String, ExtensionRecord>,
    ) -> Result<Vec<ExtensionMutation>, ModelError> {
        ContextPreparationHook::consumed_input_extensions(self, turn_id, inputs, extensions)
    }

    fn rebase_compaction(
        &self,
        request: ContextPreparationRequest,
        commit: CompactionCommit<'_>,
    ) -> Result<(), ModelError> {
        ContextPreparationHook::rebase_compaction(self, request, commit)
    }

    fn validate_program_facts(
        &self,
        catalog: &[ProgramCatalogEntry],
        facts: &[RuntimeFact],
    ) -> Result<(), ThreadError> {
        ContextPreparationHook::validate_program_facts(self, catalog, facts)
    }

    fn before_step(
        &self,
        request: ContextPreparationRequest,
    ) -> futures::future::BoxFuture<'_, ContextPreparation> {
        Box::pin(ContextPreparationHook::before_step(self, request))
    }
}

/// Shareable immutable policy. Invocation state belongs to the Thread-owned awaited future.
#[derive(Debug, Clone)]
pub struct ContextPreparer(Arc<dyn ErasedHook>);
impl ContextPreparer {
    /// Erases a policy without invoking it or opening model resources.
    pub fn new(hook: impl ContextPreparationHook) -> Self {
        Self(Arc::new(hook))
    }

    pub(super) fn consumed_input_extensions(
        &self,
        turn_id: &str,
        inputs: &[&input::InputRecord],
        extensions: &BTreeMap<String, ExtensionRecord>,
    ) -> Result<Vec<ExtensionMutation>, ThreadError> {
        self.0
            .consumed_input_extensions(turn_id, inputs, extensions)
            .map_err(|error| ThreadError::Model(Arc::new(error)))
    }
}

pub(super) type PreparationWork = futures::future::BoxFuture<'static, PreparationCompletion>;
pub(super) struct PreparationCompletion {
    baseline: Box<ContextPreparationRequest>,
    hook: ContextPreparer,
    previous_phase: Option<ModelExecutionPhase>,
    result: Result<ContextPreparation, ThreadError>,
    compaction_applied: bool,
}

impl PreparationCompletion {
    pub(super) fn preview(&self) -> &ContextSnapshot {
        &self.baseline.model.context
    }

    pub(super) fn has_compaction_candidate(&self) -> bool {
        matches!(
            &self.result,
            Ok(ContextPreparation::Prepared {
                replacement: Some(ReplaceContext {
                    reason: ContextReplacementReason::Compaction,
                    ..
                }),
                ..
            })
        )
    }
}

// Runtime facts retain tombstones, so concurrent clears take precedence just like updates.
fn merge_fact_changes(base: &[RuntimeFact], live: &[RuntimeFact], facts: &mut Vec<RuntimeFact>) {
    if std::ptr::eq(base, live) {
        return;
    }
    let initial: BTreeMap<_, _> = base.iter().map(|f| (&f.source_id, f)).collect();
    let changes: BTreeMap<_, _> = live
        .iter()
        .filter(|f| initial.get(&f.source_id) != Some(f))
        .map(|f| (&f.source_id, f))
        .collect();
    facts.retain(|f| !changes.contains_key(&f.source_id));
    facts.extend(changes.into_values().cloned());
}

impl Owner {
    pub(super) fn start_context_preparation(
        &mut self,
        input: &StepInput,
        plan: &mut crate::tool::opaque::ToolPlan,
        inputs: &StepInputs,
        force_compaction: bool,
        compaction_applied: bool,
        source_attempt_id: Option<&str>,
    ) -> Result<Option<PreparationWork>, ThreadError> {
        let Some(hook) = self.context_preparation.clone() else {
            return Ok(None);
        };
        let previous_phase = self.state.model_execution;
        let preview = self.freeze_request_context(&inputs.records)?;
        let expected_extension_sequence = self.state.extension_sequence;
        let (compacting_sender, receiver) = tokio::sync::mpsc::channel(1);
        // The preview may borrow an old turn id for protocol replay during idle compaction.
        // Only actual resident active execution and an admitted attempt establish source links.
        let turn_id = self
            .state
            .turns
            .iter()
            .find(|turn| turn.turn_id == input.turn_id && turn.state == TurnState::Running)
            .map(|turn| turn.turn_id.clone());
        let attempt_id = match source_attempt_id {
            Some(source) => Some(
                self.state
                    .attempts
                    .iter()
                    .find(|attempt| {
                        Some(&attempt.turn_id) == turn_id.as_ref() && attempt.attempt_id == source
                    })
                    .ok_or(ThreadError::InvalidIdentity)?
                    .attempt_id
                    .clone(),
            ),
            None => None,
        };
        let request = ContextPreparationRequest {
            runtime_epoch: self.runtime_epoch,
            pending_inputs: self
                .state
                .inputs
                .iter()
                .filter(|record| inputs.input_ids.contains(&record.input.id))
                .map(|record| record.input.clone())
                .collect(),
            turn_input: self
                .state
                .turns
                .iter()
                .find(|turn| turn.turn_id == input.turn_id)
                .and_then(|turn| turn.input_id.as_deref())
                .and_then(|id| {
                    self.state.inputs.iter().find(|record| {
                        record.input.id == id && record.state == input::InputState::Pending
                    })
                })
                .map(|record| record.input.clone()),
            force_compaction,
            compaction_applied,
            model: ModelRequest {
                tool_call_mode: plan.call_mode(),
                solo_tool_ids: plan.solo_tool_ids(),
                cache_scope_id: self.cache_scope_id.clone(),
                thread_id: self.id.clone(),
                turn_id: input.turn_id.clone(),
                attempt_id: input.attempt_id.clone(),
                context: preview,
                tools: plan.declarations(),
                committed_private_context: self.state.private_context.clone(),
                resources: self.resources.clone(),
                cancellation: input.cancellation.clone(),
                stream: None,
            },
            committed_context: self.state.context.clone(),
            current_facts: self.state.runtime_facts.clone(),
            runtime_binding: self.runtime_binding.clone(),
            tool_ids: plan.model_tool_ids(),
            program_catalog: plan.program_catalog(),
            first_input_record: inputs.records.first().map(|record| record.id.clone()),
            extensions: Arc::new(self.state.extensions.clone()),
            extension_sequence: expected_extension_sequence,
            // Validation needs the final tool plan, including host exclusions. The model checks
            // this candidate with matches_input after transforming the request preview.
            previous_usage: self
                .state
                .last_attempt_usage_origin
                .as_ref()
                .filter(|origin| {
                    origin.binding.route_identity.is_some() && origin.input_hash.is_some()
                })
                .and_then(|origin| {
                    self.state
                        .last_attempt_usage
                        .clone()
                        .map(|usage| PreviousContextUsage {
                            usage,
                            origin: origin.clone(),
                        })
                }),
            compacting_sender,
        };
        let baseline = Box::new(request.clone());
        self.compaction_call = Some(CompactionCall {
            receiver,
            cancellation: input.cancellation.clone(),
            operation_id: None,
            turn_id,
            attempt_id,
            model: None,
            admission_deferred: false,
            interaction_generation: self.interaction_generation,
        });
        Ok(Some(Box::pin(async move {
            let result = crate::error_record::catch_boundary("context preparation", async {
                if force_compaction {
                    request.enter_compacting().await?;
                }
                Ok::<_, ThreadError>(hook.0.before_step(request).await)
            })
            .await
            .map_err(|source| {
                ThreadError::Model(Arc::new(ModelError {
                    context_recovery: None,
                    kind: crate::model::ModelFailureKind::ImplementationPanicked,
                    details: None,
                    usage: Default::default(),
                    source: Some(Box::new(source)),
                }))
            })
            .and_then(|result| result);
            PreparationCompletion {
                baseline,
                hook,
                previous_phase,
                result,
                compaction_applied,
            }
        })))
    }

    pub(super) fn finish_context_preparation(
        &mut self,
        input: &StepInput,
        plan: &mut crate::tool::opaque::ToolPlan,
        completion: PreparationCompletion,
        require_shorter: bool,
    ) -> Result<bool, ThreadError> {
        let has_compaction_candidate = completion.has_compaction_candidate();
        let PreparationCompletion {
            baseline,
            hook,
            previous_phase,
            result,
            compaction_applied,
        } = completion;
        // Completion may win select in the same poll as a producer fills the slot. Close and drain
        // it before interpreting the result; request clones never own the invocation's lifetime.
        if let Some(call) = self.compaction_call.as_mut() {
            call.receiver.close();
        }
        while let Some(reply) = self
            .compaction_call
            .as_mut()
            .and_then(|call| call.receiver.try_recv().ok())
        {
            self.admit_context_compaction(reply);
        }
        let call = self
            .compaction_call
            .take()
            .expect("preparation owns its admission");
        let member_error = if let Some((inference_id, _)) = call.model {
            let error = self.finish_model_members(&inference_id);
            self.model_members = None;
            self.finish_operation_output(&inference_id);
            error
        } else {
            None
        };
        let discard_candidate = call.admission_deferred
            || (!self.candidate_gate_open(call.interaction_generation)
                && !(call.operation_id.is_some() && has_compaction_candidate));
        let mut replacement_accepted = false;
        let mut preparation_storage_error = None;
        let result = (|| {
            if input.cancellation.is_cancelled() || self.interrupt.is_closing() {
                let mutations = match result {
                    Ok(ContextPreparation::Prepared {
                        rejected_mutations, ..
                    }) => rejected_mutations,
                    Ok(ContextPreparation::Failed { mutations, .. }) => mutations,
                    Ok(ContextPreparation::Unchanged) | Err(_) => Vec::new(),
                };
                self.commit_preparation_accounting(mutations, &mut preparation_storage_error)?;
                return Err(ThreadError::Cancelled);
            }
            let preparation = match (result?, &member_error) {
                (ContextPreparation::Failed { error, mutations }, Some(failure)) => {
                    ContextPreparation::Failed {
                        error: failure.annotate(error),
                        mutations,
                    }
                }
                (preparation, Some(failure)) => ContextPreparation::Failed {
                    error: failure.rejected(Default::default()),
                    mutations: match preparation {
                        ContextPreparation::Prepared {
                            rejected_mutations, ..
                        } => rejected_mutations,
                        _ => Vec::new(),
                    },
                },
                (preparation, None) => preparation,
            };
            match preparation {
                ContextPreparation::Unchanged if discard_candidate => {
                    Err(ThreadError::PendingInteraction)
                }
                ContextPreparation::Unchanged => Ok(false),
                ContextPreparation::Failed { error, mutations } => {
                    self.commit_preparation_accounting(mutations, &mut preparation_storage_error)?;
                    match error
                        .source
                        .as_ref()
                        .and_then(|source| source.downcast_ref())
                    {
                        Some(ThreadError::PendingInteraction)
                            if call.admission_deferred && member_error.is_none() =>
                        {
                            Err(ThreadError::PendingInteraction)
                        }
                        _ => Err(ThreadError::Model(Arc::new(error))),
                    }
                }
                ContextPreparation::Prepared {
                    inputs,
                    mut instruction_binding,
                    rejected_mutations,
                    mut replacement,
                    mut facts,
                    mut mutations,
                    mut excluded_tool_ids,
                } => {
                    let compacted = has_compaction_candidate;
                    let recovery_model = require_shorter.then(|| baseline.model.clone());
                    let replaces_context = replacement.is_some();
                    let mut final_plan = plan.clone();
                    let mut candidate = self.state.clone();
                    let staged = (|| {
                        let base = &baseline.committed_context;
                        let live = &self.state.context;
                        if !compacted && live.revision != base.revision {
                            return Err(ThreadError::ContextConflict {
                                expected: base.revision,
                                actual: live.revision,
                            });
                        }
                        if let Some(summary) = replacement.as_mut().filter(|_| compacted) {
                            if compaction_applied || summary.expected_revision != base.revision {
                                return Err(ThreadError::InvalidContext);
                            }
                            // Only committed records belong to this prefix. Pending input was
                            // visible to the preview and will be admitted separately.
                            if !live.records.starts_with(&base.records) {
                                return Err(ThreadError::ContextConflict {
                                    expected: base.revision,
                                    actual: live.revision,
                                });
                            }
                            let prefix_len = base.records.len();
                            merge_fact_changes(
                                &baseline.current_facts,
                                &self.state.runtime_facts,
                                &mut facts,
                            );
                            if baseline.extension_sequence != self.state.extension_sequence {
                                let mut request = *baseline;
                                request.extensions = Arc::new(self.state.extensions.clone());
                                request.extension_sequence = self.state.extension_sequence;
                                request.current_facts = self.state.runtime_facts.clone();
                                hook.0
                                    .rebase_compaction(
                                        request,
                                        CompactionCommit {
                                            records: &mut summary.records,
                                            instruction_binding: &mut instruction_binding,
                                            mutations: &mut mutations,
                                            excluded_tool_ids: &mut excluded_tool_ids,
                                            facts: &mut facts,
                                        },
                                    )
                                    .map_err(|error| ThreadError::Model(Arc::new(error)))?;
                            }
                            summary
                                .records
                                .extend(live.records.iter().skip(prefix_len).cloned());
                            summary.expected_revision = live.revision;
                        }
                        final_plan.exclude_tools(&excluded_tool_ids);
                        extensions::stage_extensions(&mut candidate, mutations)?;
                        hook.0
                            .validate_program_facts(&final_plan.program_catalog(), &facts)?;
                        if let Some(mut replacement) = replacement {
                            if let Some(binding) = instruction_binding {
                                binding.resolve(&mut replacement, &candidate)?;
                            }
                            // Validate/normalize current facts before restoring the new window, while
                            // retaining the actually committed history as the replacement's predecessor.
                            let committed = candidate.context.clone();
                            super::facts::stage_facts(&mut candidate, facts)?;
                            candidate.context = committed;
                            super::replacement::stage_replacement(&mut candidate, replacement)?;
                        } else {
                            super::facts::stage_facts(&mut candidate, facts)?;
                        }
                        if let Some(mut request) = recovery_model {
                            let mut bytes = |context: &ContextSnapshot| {
                                request.context = context.clone();
                                hook.0.recovery_input_bytes(&request)
                            };
                            if !compacted
                                || bytes(&candidate.context)? >= bytes(&self.state.context)?
                            {
                                return Err(ThreadError::InvalidContext);
                            }
                        }
                        let changed = candidate.runtime_facts != self.state.runtime_facts
                            || candidate.context != self.state.context
                            || candidate.extensions != self.state.extensions;
                        if !compacted && (replaces_context || changed) {
                            inputs.validate(&self.state.extensions)?;
                        }
                        // A real conflict consumes the existing refresh even if the refresh must
                        // wait for the interaction. Only a valid preview is deferred on this path.
                        if discard_candidate {
                            return Err(ThreadError::PendingInteraction);
                        }
                        Ok::<_, ThreadError>(changed)
                    })();
                    let changed = match staged {
                        Ok(changed) => changed,
                        Err(error) => {
                            self.commit_preparation_accounting(
                                rejected_mutations,
                                &mut preparation_storage_error,
                            )?;
                            return Err(error);
                        }
                    };
                    if changed {
                        self.state = candidate;
                        self.publish()?;
                        self.retain_preparation_storage_error(&mut preparation_storage_error);
                    }
                    replacement_accepted = replaces_context;
                    *plan = final_plan;
                    Ok(compacted)
                }
            }
        })();
        if let Some(operation_id) = call.operation_id {
            let outcome = match &result {
                Ok(_) if replacement_accepted => ContextCompactionOutcome::Changed {
                    context_revision: self.state.context.revision,
                },
                Ok(_) | Err(ThreadError::PendingInteraction) => ContextCompactionOutcome::Unchanged,
                Err(ThreadError::Cancelled) => ContextCompactionOutcome::Cancelled,
                Err(error) => ContextCompactionOutcome::Failed {
                    message: error.to_string(),
                },
            };
            self.state.active_context_compaction = None;
            self.state.model_execution = previous_phase;
            self.pending_context_compactions
                .push(ContextCompactionEvent::Finished {
                    operation_id,
                    outcome,
                });
            self.publish()?;
            self.publish_snapshot();
        }
        // A publish retains its immutable pending obligation on refusal. Do not report a successful
        // operation to the caller while its reliable handoff has faulted or admit new execution.
        self.retain_preparation_storage_error(&mut preparation_storage_error);
        if (result.is_ok() || matches!(result, Err(ThreadError::PendingInteraction)))
            && let Some(error) = preparation_storage_error
        {
            return Err(ThreadError::Storage(error));
        }
        result
    }

    /// Every preparation commit is a storage safety point. A later publish may successfully retry
    /// the pending batch and clear cold_error, but cannot erase the first failure or authorize
    /// automatic continuation. This does not rewrite the actual canonical operation outcome.
    fn retain_preparation_storage_error(
        &mut self,
        retained: &mut Option<Arc<cold::ColdStoreError>>,
    ) {
        if let Some(error) = self.cold_error.clone() {
            retained.get_or_insert(error);
            self.state.persistence.resume_required = true;
            self.publish_snapshot();
        }
    }

    pub(super) fn admit_context_compaction(&mut self, admission: CompactionAdmission) {
        let CompactionAdmission { model, reply } = admission;
        let Some(call) = self.compaction_call.as_ref() else {
            let _ = reply.send(Err(ThreadError::Closed));
            return;
        };
        if call.cancellation.is_cancelled() || self.interrupt.is_closing() {
            let _ = reply.send(Err(ThreadError::Cancelled));
            return;
        }
        let needs_admission =
            call.operation_id.is_none() || (model.is_some() && call.model.is_none());
        if needs_admission && self.interrupt.execution_is_sealed() {
            let _ = reply.send(Err(ThreadError::Cancelled));
            return;
        }
        let generation = call.interaction_generation;
        if needs_admission
            && (!self.candidate_gate_open(generation)
                || (self.cold_error.is_none() && !self.storage_admission_ready()))
        {
            self.compaction_call.as_mut().unwrap().admission_deferred = true;
            let _ = reply.send(Err(ThreadError::PendingInteraction));
            return;
        }
        let call = self.compaction_call.as_mut().unwrap();
        if call.operation_id.is_none() {
            let operation_id = format!(
                "context-compaction:{}:{}",
                self.runtime_epoch,
                self.state.commit_sequence.saturating_add(1)
            );
            call.operation_id = Some(operation_id.clone());
            self.state.active_context_compaction = Some(ActiveContextCompaction {
                operation_id: operation_id.clone(),
                turn_id: call.turn_id.clone(),
                attempt_id: call.attempt_id.clone(),
            });
            self.pending_context_compactions
                .push(ContextCompactionEvent::Started {
                    operation_id,
                    turn_id: call.turn_id.clone(),
                    attempt_id: call.attempt_id.clone(),
                });
            let revision = self.state.context.revision;
            let manual = call.turn_id.is_none();
            let turn_id = call.turn_id.clone();
            self.pending_events
                .get_mut()
                .live
                .push(events::CoreLiveEvent::CompactionStarted {
                    turn_id,
                    revision,
                    manual,
                });
            if let Err(error) = self.publish() {
                let _ = reply.send(Err(error));
                return;
            }
        }
        if let Some(error) = self.cold_error.clone() {
            self.state.persistence.resume_required = true;
            self.publish_snapshot();
            let _ = reply.send(Err(ThreadError::Storage(error)));
            return;
        }
        self.enter_model_execution(ModelExecutionPhase::CompactingContext);
        let result = match model {
            None => Ok(None),
            Some(cancellation) => self.admit_compaction_model(cancellation).map(Some),
        };
        let _ = reply.send(result);
    }

    fn admit_compaction_model(
        &mut self,
        cancellation: CancellationToken,
    ) -> Result<AdmittedCompactionModel, ThreadError> {
        let compaction = self.compaction_call.as_ref().ok_or(ThreadError::Closed)?;
        if let Some(model) = &compaction.model {
            return Ok(model.clone());
        }
        if self.model_members.is_some() {
            return Err(ThreadError::InvalidIdentity);
        }
        let inference_id = format!("compaction:{}", uuid::Uuid::new_v4());
        let source_turn = compaction.turn_id.clone();
        let input = StepInput {
            turn_id: source_turn.clone().unwrap_or_else(|| inference_id.clone()),
            attempt_id: inference_id.clone(),
            content: Vec::new(),
            // The member rejection is returned to the auxiliary stream through its reply.
            // The preparation hook still owns the Turn token for explicit cancellation.
            cancellation: cancellation.child_token(),
        };
        let budget = self.register_model_output(&inference_id);
        let (sender, receiver) =
            crate::model::MemberAdmissionSender::channel(&input.turn_id, &input.attempt_id);
        let sender = sender.with_output(budget.clone());
        let call = super::model_members::MemberCall::new(receiver, &input, sender.registry());
        let sender = sender.into_model_observer(
            budget,
            None,
            self.auxiliary_call_port(source_turn, input.attempt_id.clone()),
        );
        self.model_members = Some(call);
        let model = (inference_id, sender);
        self.compaction_call
            .as_mut()
            .expect("admitted compaction owner")
            .model = Some(model.clone());
        Ok(model)
    }
    fn commit_preparation_accounting(
        &mut self,
        mut mutations: Vec<ExtensionMutation>,
        storage_error: &mut Option<Arc<cold::ColdStoreError>>,
    ) -> Result<(), ThreadError> {
        if !mutations.is_empty() {
            // The producer has already incurred this accounting. A rejected candidate cannot
            // use an obsolete CAS to erase it; execution mutations never enter this path.
            for mutation in &mut mutations {
                match mutation {
                    ExtensionMutation::Put {
                        id,
                        expected_revision,
                        ..
                    } => {
                        *expected_revision =
                            self.state.extensions.get(id).map(|record| record.revision);
                    }
                    ExtensionMutation::Delete {
                        id,
                        expected_revision,
                    } => {
                        if let Some(record) = self.state.extensions.get(id) {
                            *expected_revision = record.revision;
                        }
                    }
                }
            }
            let mut candidate = self.state.clone();
            extensions::stage_extensions(&mut candidate, mutations)?;
            self.state = candidate;
            self.publish()?;
            self.retain_preparation_storage_error(storage_error);
        }
        Ok(())
    }
}
