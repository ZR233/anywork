//! Model-owned context reduction; the host commits replacements using the frozen revision.
use super::{AdapterError, ThreadModel, failure, receipt};
use crate::{
    completion::ModelContextItem,
    model::InferenceAccounting,
    runtime::{ModelInvocationContext, ModelSession, TextSummaryRequest},
};
use pl_model_types::{
    context::{
        ContextContent, ContextRecord, ContextReplacementReason, ContextSource, OpaquePayload,
        ReplaceContext,
    },
    model::{ModelError, ModelFailureKind, ModelRequest},
};

const FORMAT: &str = "pl.model.compaction";
pub(super) const NATIVE_CHECKPOINT_VERSION: u32 = 5;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeCheckpoint {
    /// Preserved v1 single-dimensional facts, never assigned to either current dimension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_accounting: Option<crate::completion::legacy_billing::LegacyInferenceAccountingV1>,

    timing: Option<crate::completion::InferenceTiming>,
    binding: super::receipt::ModelCallBinding,
    #[serde(default)]
    compatibility_family: Option<String>,
    pub(super) item: ModelContextItem,
}

fn decode_checkpoint(payload: &OpaquePayload) -> Result<NativeCheckpoint, ModelError> {
    if payload.version() != NATIVE_CHECKPOINT_VERSION {
        return Err(failure(
            ModelFailureKind::IncompatibleContext,
            AdapterError::Content("unsupported native compaction checkpoint"),
        ));
    }
    serde_json::from_str(payload.content())
        .map_err(|error| failure(ModelFailureKind::IncompatibleContext, error))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadCompactionStrategy {
    TextSummary,
    PreferNative,
    /// Summarize for a different model without retaining the old turn's wire items.
    PortableTextSummary,
}

/// Product wording and output budget; model adapters own all protocol conversion.
#[derive(Debug, Clone)]
pub struct ThreadCompactionOptions {
    pub strategy: ThreadCompactionStrategy,
    pub instructions: String,
    pub requirement: String,
    pub summary_prefix: String,
    pub max_output_tokens: Option<u64>,
}

/// Model-owned reduction decision; hosts only orchestrate committing the replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadCompactionDecision {
    Keep,
    Compact,
}

/// Successful reduction before the host's compare-and-swap commit.
#[derive(Debug)]
pub struct ThreadCompaction {
    pub timing: Option<crate::completion::InferenceTiming>,
    pub binding: super::receipt::ModelCallBinding,
    pub replacement: ReplaceContext,
    pub accounting: InferenceAccounting,
    pub model_observation: Option<crate::completion::InferenceModelObservation>,
    pub implementation: ThreadCompactionStrategy,
}

/// Existing text-summary receipt provenance supplied by the host that owns the receipt.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextCompactionBinding {
    pub inference_id: String,
    pub binding: receipt::ModelCallBinding,
    /// Last retained record in the committed replacement, not a generation timestamp.
    /// Older receipts may omit this; available assistant/checkpoint provenance remains usable.
    pub retained_through_record_id: Option<String>,
    /// This summary has no replay-dependent assistant or tool tail.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub portable: bool,
}

impl ThreadModel {
    /// Finds the latest generation whose committed history still belongs to its source route.
    ///
    /// A summary precedes its retained execution proof in context order, although it was generated
    /// later. The existing summary receipt supplies that retention boundary; newly appended
    /// assistant records after the boundary take precedence over the summary. A portable
    /// summary at the boundary ends the search without requiring another handoff.
    ///
    /// # Errors
    /// Rejects malformed model frames and native checkpoints. Missing old text-summary metadata
    /// leaves provenance unknown without blocking ordinary text processing.
    pub fn latest_replay_binding(
        records: &[ContextRecord],
        text_summary: Option<&TextCompactionBinding>,
    ) -> Result<Option<receipt::ModelCallBinding>, ModelError> {
        let summary = text_summary.and_then(|summary| {
            records
                .iter()
                .position(|record| record.id == format!("compaction:{}", summary.inference_id))
                .map(|index| (index, summary))
        });
        let boundary = summary
            .and_then(|(_, summary)| summary.retained_through_record_id.as_ref())
            .and_then(|id| records.iter().position(|record| &record.id == id));
        for (index, record) in records.iter().enumerate().rev() {
            if let Some((summary_index, summary)) = summary
                && (index == summary_index || boundary.is_some_and(|boundary| index <= boundary))
            {
                return Ok((!summary.portable).then(|| summary.binding.clone()));
            }
            let binding = if record.source == ContextSource::Assistant {
                super::codec::record_receipt(record)?.map(|receipt| receipt.binding)
            } else {
                checkpoint_record(record)?.map(|checkpoint| checkpoint.binding)
            };
            if let Some(binding) = binding {
                return Ok(Some(binding));
            }
        }
        Ok(None)
    }

    /// Estimates a frozen model-owned encoding without opening or advancing a physical session.
    /// `previous` is accepted only when its origin matches the final prefix, tool plan and route.
    /// Native history retains measured input/output as a lower bound. Unmeasurable additions
    /// contribute no guessed tokens, so this is only evidence to trigger reduction.
    /// # Errors
    /// Rejects invalid history, unsupported declarations and unavailable retained media.
    pub async fn estimate_input(
        &self,
        request: &ModelRequest,
        previous: Option<&pl_model_types::model::PreviousContextUsage>,
    ) -> Result<Option<pl_model_types::model::TokenEstimate>, ModelError> {
        let encoded = self.encode_request(request)?.completion;
        let observed = (|| {
            // Host exclusions have already produced the final plan. Validate against that plan,
            // rather than the complete registry that existed before context preparation.
            let previous = previous.filter(|previous| {
                previous.matches_input(request)
                    && previous.origin.binding.route_identity.as_deref()
                        == Some(self.route_identity().as_str())
            })?;
            previous
                .usage
                .input_tokens?
                .checked_add(previous.usage.output_tokens.unwrap_or(0))
        })();
        use pl_model_types::model::{EstimateAccuracy, TokenEstimate};
        Ok(
            match crate::completion::estimate_text_input_tokens(&encoded) {
                Some(text) => Some(TokenEstimate {
                    tokens: text.max(observed.unwrap_or(0)),
                    accuracy: EstimateAccuracy::Approximate,
                }),
                None => observed.map(|tokens| TokenEstimate {
                    tokens,
                    accuracy: EstimateAccuracy::LowerBound,
                }),
            },
        )
    }

    /// Makes the automatic/forced decision against the same frozen execution policy.
    pub async fn compaction_decision(
        &self,
        request: &ModelRequest,
        previous: Option<&pl_model_types::model::PreviousContextUsage>,
        force: bool,
    ) -> Result<ThreadCompactionDecision, ModelError> {
        if force {
            return Ok(ThreadCompactionDecision::Compact);
        }
        let Some(limit) = self.runtime.context().auto_compact_limit else {
            return Ok(ThreadCompactionDecision::Keep);
        };
        let estimate = self.estimate_input(request, previous).await?;
        Ok(
            if estimate.is_some_and(|estimate| estimate.tokens >= limit) {
                ThreadCompactionDecision::Compact
            } else {
                ThreadCompactionDecision::Keep
            },
        )
    }

    /// Reduces frozen history using an independent physical model session.
    ///
    /// # Errors
    /// Returns invalid context or model failures with observed usage. The caller's history and
    /// continuation remain untouched, including when reduction or session cleanup fails.
    pub async fn compact(
        &self,
        request: ModelRequest,
        options: ThreadCompactionOptions,
    ) -> Result<ThreadCompaction, ModelError> {
        let portable = options.strategy == ThreadCompactionStrategy::PortableTextSummary;
        let mut encoded = self.encode_request(&request)?.completion;
        let has_attachments = !encoded.attachments.is_empty() || !encoded.wire_parts.is_empty();
        if !portable
            && self.runtime.remote_compaction_policy
                == crate::config::RemoteCompactionPolicy::Enabled
            && self.runtime.compaction_mode == crate::config::ResolvedCompactionMode::NativeRemoteV2
            && has_attachments
        {
            return Err(ModelError {
                context_recovery: None,
                details: None,
                kind: ModelFailureKind::UnsupportedContent,
                usage: Box::default(),
                source: Some(Box::new(pl_protocol::PureError::ConfigError(
                    "native remote compaction is unavailable for inputs with attachments; context was preserved".into(),
                ))),
            });
        }
        // Reduction has its own output policy; ordinary request capacity is resolved separately.
        encoded.max_tokens = None;
        // Native and text compaction do not inherit the ordinary turn's speed selection.
        encoded.service_tier = None;
        let binding = receipt::ModelCallBinding::capture(&self.runtime, "compaction");
        let session = ModelSession::default();
        let invocation = ModelInvocationContext::new(session.clone())
            .with_cancellation(Some(request.cancellation.clone()))
            .with_members(request.members.clone())
            .with_billing_purpose("compaction".into())
            .with_prompt_cache_scope(crate::runtime::PromptCacheScope::thread(&request.thread_id))
            .with_trace_metadata(crate::completion::CompletionTraceContext {
                session_id: request.thread_id.clone(),
                turn_id: request.turn_id.clone(),
                inference_id: request.attempt_id.clone(),
            });
        let invocation = invocation.bind_call_port();
        let native = (options.strategy == ThreadCompactionStrategy::PreferNative
            && !has_attachments)
            .then(|| self.runtime.compaction())
            .flatten();
        let mut report = super::super::invocation::InvocationReport::default();
        let result = if let Some(native) = native {
            native
                .checkpoint_with_report(encoded, invocation, &mut report)
                .await
                .map(|checkpoint| {
                    (
                        Some(checkpoint.item),
                        None,
                        checkpoint.accounting,
                        checkpoint.model_observation,
                        checkpoint.timing,
                        ThreadCompactionStrategy::PreferNative,
                    )
                })
        } else {
            self.runtime
                .summarize_with_report(
                    TextSummaryRequest {
                        instructions: &options.instructions,
                        prefix: encoded,
                        requirement: &options.requirement,
                        max_output_tokens: options.max_output_tokens,
                        empty_summary_error: "context compaction returned an empty summary",
                    },
                    invocation,
                    &mut report,
                )
                .await
                .map(|summary| {
                    (
                        None,
                        Some(summary.text),
                        summary.accounting,
                        summary.model_observation,
                        summary.timing,
                        if portable {
                            ThreadCompactionStrategy::PortableTextSummary
                        } else {
                            ThreadCompactionStrategy::TextSummary
                        },
                    )
                })
        };
        let cleanup = session.close().await;
        let (item, text, accounting, model_observation, timing, implementation) = match result {
            Ok(result) => {
                if let Err(source) = cleanup {
                    return Err(receipt::failure_error_with_report(
                        binding,
                        crate::completion::CompletionFailure {
                            recovery_error: None,
                            settlements: Vec::new(),
                            source: Box::new(source),
                            accounting: Box::new(result.2),
                            usage_is_terminal: report.usage_is_terminal,
                            timing: result.4.map(Box::new),
                            model_observation: result.3.map(Box::new),
                            presentation_items: Vec::new(),
                            partial_progress: None,
                            cancelled: false,
                        },
                        None,
                        report,
                    ));
                }
                result
            }
            Err(mut error) => {
                if let Err(cleanup) = cleanup {
                    error = error.with_recovery_error(cleanup);
                }
                return Err(receipt::failure_error_with_report(
                    binding, error, None, report,
                ));
            }
        };
        let content = if let Some(item) = item {
            let content = serde_json::to_string(&NativeCheckpoint {
                legacy_accounting: None,
                timing,
                binding: binding.clone(),
                compatibility_family: self
                    .runtime
                    .model()
                    .extra
                    .capabilities
                    .native_context_family
                    .clone(),
                item,
            })
            .map_err(|error| {
                receipt::postprocess_failure_error(
                    binding.clone(),
                    accounting.clone(),
                    model_observation.clone(),
                    timing,
                    None,
                    Vec::new(),
                    failure(ModelFailureKind::InvalidResponse, error),
                )
            })?;
            vec![ContextContent::Opaque {
                payload: OpaquePayload::new(FORMAT, NATIVE_CHECKPOINT_VERSION, content).map_err(
                    |error| {
                        receipt::postprocess_failure_error(
                            binding.clone(),
                            accounting.clone(),
                            model_observation.clone(),
                            timing,
                            None,
                            Vec::new(),
                            failure(ModelFailureKind::InvalidResponse, error),
                        )
                    },
                )?,
            }]
        } else {
            vec![ContextContent::Text {
                text: format!("{}\n{}", options.summary_prefix, text.unwrap_or_default()).into(),
            }]
        };
        // Compression canonicalizes instruction revisions to the current complete snapshot.
        let snapshot = request
            .context
            .records
            .iter()
            .rev()
            .find(|record| matches!(record.source, ContextSource::InstructionSnapshot { .. }));
        let mut records = if let Some(record) = snapshot {
            vec![record.clone()]
        } else {
            request
                .context
                .records
                .iter()
                .filter(|record| record.source == ContextSource::Instruction)
                .cloned()
                .collect::<Vec<_>>()
        };
        records.push(ContextRecord {
            tool_data: Default::default(),
            id: format!("compaction:{}", request.attempt_id),
            turn_id: None,
            source: ContextSource::Runtime {
                source_id: "model.compaction".into(),
            },
            content,
            tool_calls: Vec::new(),
        });
        // The last complete tool batch is immediate execution evidence. Reducing it to prose
        // alone makes an aggressively compacted agent repeatedly verify the same operation.
        let latest_batch = if portable {
            None
        } else {
            request.context.records.iter().rposition(|record| {
                record.source == ContextSource::Assistant
                    && record.turn_id.as_deref() == Some(request.turn_id.as_str())
                    && !record.tool_calls.is_empty()
            })
        };
        // Delegated inputs and the active task survive independently of summarizer quality.
        records.extend(
            request
                .context
                .records
                .iter()
                .enumerate()
                .filter(|(index, record)| {
                    (!portable
                        && record.source == ContextSource::User
                        && record.turn_id.as_deref() == Some(request.turn_id.as_str()))
                        || matches!(&record.source, ContextSource::AgentMessage { purpose, .. } if *purpose != pl_model_types::context::AgentMessageKind::Report)
                        || (latest_batch.is_some_and(|start| *index >= start)
                            && !matches!(record.source, ContextSource::Instruction
                                | ContextSource::InstructionSnapshot { .. }
                                | ContextSource::RuntimeFact { .. }))
                })
                .map(|(_, record)| record)
                .cloned(),
        );
        Ok(ThreadCompaction {
            binding,
            replacement: ReplaceContext {
                expected_revision: request.context.revision,
                reason: ContextReplacementReason::Compaction,
                records,
            },
            accounting,
            model_observation,
            timing,
            implementation,
        })
    }
}

pub(super) fn decode(
    record: &ContextRecord,
    runtime: &super::ModelRuntime,
) -> Result<Option<ModelContextItem>, ModelError> {
    let Some(checkpoint) = checkpoint_record(record)? else {
        return Ok(None);
    };
    let target = super::receipt::ModelCallBinding::capture(runtime, "replay");
    if !checkpoint.binding.native_context_compatible(
        &target,
        checkpoint.compatibility_family.as_deref(),
        runtime
            .model()
            .extra
            .capabilities
            .native_context_family
            .as_deref(),
    ) {
        return Err(failure(
            ModelFailureKind::IncompatibleContext,
            AdapterError::Content(
                "native checkpoint origin is incompatible with this binding; original session preserved",
            ),
        ));
    }
    Ok(Some(checkpoint.item))
}

fn checkpoint_record(record: &ContextRecord) -> Result<Option<NativeCheckpoint>, ModelError> {
    let contains = record.content.iter().any(|content| matches!(content, ContextContent::Opaque { payload } if payload.format() == FORMAT));
    if !contains {
        return Ok(None);
    }
    let [ContextContent::Opaque { payload }] = record.content.as_slice() else {
        return Err(failure(
            ModelFailureKind::IncompatibleContext,
            AdapterError::Content("compaction record must contain one checkpoint"),
        ));
    };
    if record.source
        != (ContextSource::Runtime {
            source_id: "model.compaction".into(),
        })
        || !record.tool_calls.is_empty()
    {
        return Err(failure(
            ModelFailureKind::IncompatibleContext,
            AdapterError::Content("invalid compaction record authority or version"),
        ));
    }
    let checkpoint = decode_checkpoint(payload)?;
    if !matches!(&checkpoint.item, ModelContextItem::Compaction { encrypted_content } if !encrypted_content.trim().is_empty())
    {
        return Err(failure(
            ModelFailureKind::IncompatibleContext,
            AdapterError::Content("compaction record contains no native checkpoint"),
        ));
    }
    Ok(Some(checkpoint))
}

/// Explicit migration boundary: only an identity-matched native receipt can bind old material.
/// Unproven payloads remain untouched and future request preparation rejects them.
/// # Errors
/// Returns malformed recognized producer data without deleting the original record.
pub fn migrate_legacy_compaction(
    record: &mut ContextRecord,
    inference_id: &str,
    binding: super::receipt::ModelCallBinding,
) -> Result<bool, ModelError> {
    if record.id != format!("compaction:{inference_id}")
        || record.source
            != (ContextSource::Runtime {
                source_id: "model.compaction".into(),
            })
    {
        return Ok(false);
    }
    let [ContextContent::Opaque { payload }] = record.content.as_slice() else {
        return Ok(false);
    };
    if payload.format() != FORMAT || payload.version() != 1 {
        return Ok(false);
    }
    let item: ModelContextItem = serde_json::from_str(payload.content())
        .map_err(|error| failure(ModelFailureKind::IncompatibleContext, error))?;
    if !matches!(&item, ModelContextItem::Compaction { encrypted_content } if !encrypted_content.trim().is_empty())
    {
        return Ok(false);
    }
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct MigratedCheckpoint<'a> {
        timing: Option<crate::completion::InferenceTiming>,
        binding: super::receipt::ModelCallBinding,
        compatibility_family: Option<String>,
        item: &'a serde_json::value::RawValue,
    }
    let raw_item = serde_json::from_str(payload.content())
        .map_err(|error| failure(ModelFailureKind::IncompatibleContext, error))?;
    let bytes = serde_json::to_string(&MigratedCheckpoint {
        timing: None,
        binding,
        compatibility_family: None,
        item: raw_item,
    })
    .map_err(|error| failure(ModelFailureKind::IncompatibleContext, error))?;
    record.content = vec![ContextContent::Opaque {
        payload: OpaquePayload::new(FORMAT, NATIVE_CHECKPOINT_VERSION, bytes)
            .map_err(|error| failure(ModelFailureKind::IncompatibleContext, error))?,
    }];
    Ok(true)
}

impl ThreadModel {
    /// Validates retained checkpoint authority before a host replaces the active model session.
    /// # Errors
    /// Refuses unbound, multiple, empty or incompatible native checkpoints.
    pub fn validate_context_origin(
        &self,
        context: &pl_model_types::context::ContextSnapshot,
    ) -> Result<(), ModelError> {
        let mut checkpoints = Vec::new();
        for record in context.records.iter() {
            if let Some(item) = decode(record, &self.runtime)? {
                checkpoints.push(item);
            }
        }
        if checkpoints.len() > 1 {
            return Err(failure(
                ModelFailureKind::IncompatibleContext,
                AdapterError::Content("multiple native checkpoints in current context"),
            ));
        }
        self.runtime
            .validate_context(&checkpoints)
            .map_err(|error| failure(ModelFailureKind::IncompatibleContext, error))
    }
}
