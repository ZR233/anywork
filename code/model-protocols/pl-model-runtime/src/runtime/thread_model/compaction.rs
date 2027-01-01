//! Model-owned context reduction; the host commits replacements using the frozen revision.
use super::{AdapterError, ThreadModel, failure, receipt};
use crate::{
    completion::ModelContextItem,
    model::InferenceAccounting,
    runtime::{ModelInvocationContext, TextSummaryRequest},
};
use pl_model_types::{
    context::{
        ContextContent, ContextRecord, ContextReplacementReason, ContextSnapshot, ContextSource,
        OpaquePayload, ReplaceContext,
    },
    model::{ModelError, ModelFailureKind, ModelRequest},
};

mod segments;

const FORMAT: &str = "pl.model.compaction";
pub(super) const NATIVE_CHECKPOINT_VERSION: u32 = 5;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct NativeCheckpoint {
    /// Preserved v1 single-dimensional facts, never assigned to either current dimension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_accounting: Option<crate::completion::legacy_billing::LegacyInferenceAccountingV1>,

    timing: Option<crate::completion::InferenceTiming>,
    pub(super) binding: super::receipt::ModelCallBinding,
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

impl ThreadModel {
    /// Recognize provider-owned checkpoints without decoding or accepting their contents.
    pub fn is_native_checkpoint(record: &ContextRecord) -> bool {
        record.content.iter().any(|content| matches!(content, ContextContent::Opaque { payload } if payload.format() == FORMAT))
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

    /// Reduces frozen history, borrowing a matching connection for native compaction.
    ///
    /// # Errors
    /// Returns invalid context or model failures with observed usage. The caller's history and
    /// retained snapshots remain unchanged when a segment fails.
    pub async fn compact(
        &self,
        request: ModelRequest,
        options: ThreadCompactionOptions,
    ) -> Result<ThreadCompaction, ModelError> {
        self.reduce(request.clone(), options, request.context).await
    }

    /// Replaces an incompatible native checkpoint with a new text summary.
    ///
    /// Each pair contains the snapshots before and after a committed compaction, newest first,
    /// as read by the context owner. This uses the original public history or earlier text
    /// summary, followed by new records since the checkpoint. The returned replacement still
    /// targets the live revision; it does not rewrite the retained snapshots.
    ///
    /// # Errors
    /// Refuses incomplete or ambiguous evidence without sending or replacing context.
    pub async fn compact_from_retained_context(
        &self,
        request: ModelRequest,
        options: ThreadCompactionOptions,
        history: &[(ContextSnapshot, ContextSnapshot)],
    ) -> Result<ThreadCompaction, ModelError> {
        let restored = Self::restore_history(&request.context, history)?;
        self.reduce(
            request,
            ThreadCompactionOptions {
                strategy: ThreadCompactionStrategy::TextSummary,
                ..options
            },
            restored,
        )
        .await
    }

    /// Verify the committed checkpoint chain and recover the live revision's
    /// conversation. Protocol-specific private data is projected by the target.
    pub fn restore_history(
        context: &ContextSnapshot,
        history: &[(ContextSnapshot, ContextSnapshot)],
    ) -> Result<ContextSnapshot, ModelError> {
        let mut rebuilt = context.clone();
        for (before, after) in history {
            rebuilt = rebuild_checkpoint_context(&rebuilt, before, after)?;
        }
        if history.is_empty()
            || rebuilt
                .records
                .iter()
                .any(ThreadModel::is_native_checkpoint)
        {
            return Err(checkpoint_recovery_required());
        }
        Ok(rebuilt)
    }

    async fn compact_encoded(
        &self,
        request: ModelRequest,
        options: ThreadCompactionOptions,
        mut encoded: crate::completion::CompletionRequest,
        generation: &mut u32,
    ) -> Result<ThreadCompaction, ModelError> {
        let has_attachments = !encoded.attachments.is_empty();
        if self.runtime.remote_compaction_policy == crate::config::RemoteCompactionPolicy::Enabled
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
        let native = (options.strategy == ThreadCompactionStrategy::PreferNative
            && !has_attachments)
            .then(|| self.runtime.compaction())
            .flatten();
        let active = native.as_ref().and_then(|_| self.active_session(&request));
        let session = active.as_deref().cloned().unwrap_or_default();
        let invocation = ModelInvocationContext::new(session.clone())
            .with_cancellation(Some(request.cancellation.clone()))
            .with_stream(request.stream.clone())
            .with_billing_purpose("compaction".into())
            .with_prompt_cache_scope(crate::runtime::PromptCacheScope::conversation(
                request.cache_scope_id.clone(),
            ))
            .with_trace_metadata(crate::completion::CompletionTraceContext {
                session_id: request.thread_id.clone(),
                turn_id: request.turn_id.clone(),
                inference_id: request.attempt_id.clone(),
            });
        let mut invocation = invocation.bind_call_port();
        invocation.generation_base = *generation;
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
                        ThreadCompactionStrategy::TextSummary,
                    )
                })
        };
        *generation = generation.saturating_add(report.settlements.len() as u32);
        let cleanup = if active.is_some() {
            Ok(())
        } else {
            session.close().await
        };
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
                    .spec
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
        let mut records = instructions(&request.context);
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
        let latest_batch = request.context.records.iter().rposition(|record| {
            record.source == ContextSource::Assistant
                && record.turn_id.as_deref() == Some(request.turn_id.as_str())
                && !record.tool_calls.is_empty()
                // The outbound request may have repaired an incomplete historical batch.
                // Such a repair is not execution evidence and must never be committed.
                && record.tool_calls.iter().all(|call| {
                    call.rejection.is_none() && request.context.records.result(&call.call_id).is_some()
                })
        });
        let retained = if implementation == ThreadCompactionStrategy::PreferNative {
            retained_users(
                &request.context,
                &request.turn_id,
                self.runtime.context().auto_compact_limit,
            )
        } else {
            Default::default()
        };
        // Delegated inputs and the active task survive independently of summarizer quality.
        records.extend(
            request
                .context
                .records
                .iter()
                .enumerate()
                .filter(|(index, record)| {
                    if ThreadModel::is_native_checkpoint(record) {
                        return false;
                    }
                    retained.contains(index) || (record.source == ContextSource::User
                        && record.turn_id.as_deref() == Some(request.turn_id.as_str()))
                        || matches!(&record.source, ContextSource::AgentMessage { purpose, .. } if *purpose != pl_model_types::context::AgentMessageKind::Report)
                        || (latest_batch.is_some_and(|start| {
                            match &record.source {
                                ContextSource::Assistant if !record.tool_calls.is_empty() => *index == start,
                                ContextSource::ToolResult { call_id, .. } => request.context.records.call_rank(call_id).is_some_and(|(position, _)| position == start),
                                _ => *index >= start,
                            }
                        })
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
) -> Result<Option<NativeCheckpoint>, ModelError> {
    let Some(checkpoint) = checkpoint_record(record).map_err(|error| {
        if runtime.endpoint().chatgpt_subscription().is_some() {
            checkpoint_recovery_required()
        } else {
            error
        }
    })?
    else {
        return Ok(None);
    };
    let target = super::receipt::ModelCallBinding::capture(runtime, "replay");
    if !checkpoint.binding.same_replay_origin(&target) {
        return Err(failure(
            ModelFailureKind::IncompatibleContext,
            AdapterError::Content(
                "native checkpoint origin is incompatible with this binding; original session preserved",
            ),
        ));
    }
    Ok(Some(checkpoint))
}

// Codex v2 retains user input within a 64k budget. Keep whole records so
// checkpoint recovery can prove the overlap. Pin the opening request when
// small enough, then fill from newest to oldest. The current task is already
// preserved independently. Never re-send old attachment bytes just to pin text.
fn retained_users(
    context: &ContextSnapshot,
    active_turn: &str,
    threshold: Option<u64>,
) -> std::collections::BTreeSet<usize> {
    let mut remaining = threshold.unwrap_or(u64::MAX).saturating_div(3).min(64_000);
    let mut selected = std::collections::BTreeSet::new();
    let mut users = context.records.iter().enumerate().filter(|(_, r)| {
        r.source == ContextSource::User && r.turn_id.as_deref() != Some(active_turn)
    });
    let first = users.next();
    for (index, record) in first.into_iter().chain(users.rev()) {
        let cost = record.content.iter().try_fold(0u64, |total, item| {
            if let ContextContent::Text { text } = item {
                Some(
                    total.saturating_add(codex_utils_string::approx_tokens_from_byte_count(
                        text.len(),
                    )),
                )
            } else {
                None
            }
        });
        if let Some(cost) = cost
            && cost <= remaining
        {
            selected.insert(index);
            remaining -= cost;
        }
    }
    selected
}

fn instructions(context: &ContextSnapshot) -> Vec<ContextRecord> {
    // A summary starts a new prefix with the current complete instruction snapshot.
    if let Some(record) = context
        .records
        .iter()
        .rev()
        .find(|record| matches!(record.source, ContextSource::InstructionSnapshot { .. }))
    {
        vec![record.clone()]
    } else {
        context
            .records
            .iter()
            .filter(|r| r.source == ContextSource::Instruction)
            .cloned()
            .collect()
    }
}

fn checkpoint_recovery_required() -> ModelError {
    failure(
        ModelFailureKind::IncompatibleContext,
        AdapterError::Content(
            "The selected model cannot replay this native checkpoint; original context preserved. Rebuild from retained history, start a new session, or restore context manually",
        ),
    )
}

#[derive(Debug, thiserror::Error)]
#[error(
    "retained history cannot be replayed; original context preserved. Start a new session or restore context manually: {0}"
)]
struct CheckpointRebuildError(#[source] Box<ModelError>);

fn rebuild_checkpoint_context(
    active: &ContextSnapshot,
    before: &ContextSnapshot,
    after: &ContextSnapshot,
) -> Result<ContextSnapshot, ModelError> {
    fn is_conversation_record(record: &ContextRecord) -> bool {
        !matches!(
            record.source,
            ContextSource::Instruction
                | ContextSource::InstructionSnapshot { .. }
                | ContextSource::RuntimeFact { .. }
        )
    }

    let active_checkpoints: Vec<_> = active
        .records
        .iter()
        .filter(|r| ThreadModel::is_native_checkpoint(r))
        .collect();
    let archived_checkpoints: Vec<_> = after
        .records
        .iter()
        .filter(|r| ThreadModel::is_native_checkpoint(r))
        .collect();
    if active_checkpoints.len() != 1
        || active_checkpoints != archived_checkpoints
        || active_checkpoints[0].source
            != (ContextSource::Runtime {
                source_id: "model.compaction".into(),
            })
        || !active_checkpoints[0].tool_calls.is_empty()
        || !matches!(active_checkpoints[0].content.as_slice(), [ContextContent::Opaque { payload }] if payload.format() == FORMAT)
        || [active, after].iter().any(|snapshot| {
            snapshot
                .records
                .iter()
                .find(|record| is_conversation_record(record))
                != Some(active_checkpoints[0])
        })
        || before.revision.checked_add(1) != Some(after.revision)
        || after.revision > active.revision
    {
        return Err(checkpoint_recovery_required());
    }
    for snapshot in [active, before, after] {
        snapshot
            .validate_complete()
            .map_err(|_| checkpoint_recovery_required())?;
    }

    let mut records = if let Some(snapshot) = active
        .records
        .iter()
        .rev()
        .find(|record| matches!(record.source, ContextSource::InstructionSnapshot { .. }))
    {
        vec![snapshot.clone()]
    } else {
        active
            .records
            .iter()
            .filter(|record| record.source == ContextSource::Instruction)
            .cloned()
            .collect()
    };
    let prefix: Vec<_> = before
        .records
        .iter()
        .filter(|record| is_conversation_record(record))
        .collect();
    if prefix.is_empty() {
        return Err(checkpoint_recovery_required());
    }

    // Compaction keeps some originals (recent complete tool batches, user/agent messages).
    // Accept those only as an unchanged, ordered overlap, never as a second copy. If a
    // later replacement dropped or rewrote the retained overlap we cannot infer continuity.
    let overlap: Vec<_> = after
        .records
        .iter()
        .filter(|record| {
            is_conversation_record(record) && !ThreadModel::is_native_checkpoint(record)
        })
        .collect();
    let mut remaining = prefix.iter().copied();
    for retained in &overlap {
        if !remaining.any(|record| record == *retained) {
            return Err(checkpoint_recovery_required());
        }
    }
    let mut live = active.records.iter().filter(|record| {
        is_conversation_record(record) && !ThreadModel::is_native_checkpoint(record)
    });
    for retained in &overlap {
        if live.next() != Some(*retained) {
            return Err(checkpoint_recovery_required());
        }
    }
    let mut suffix: Vec<_> = live.cloned().collect();
    suffix.extend(
        active
            .records
            .iter()
            .filter(|record| matches!(record.source, ContextSource::RuntimeFact { .. }))
            .cloned(),
    );
    records = restore_prefix_records(records, &prefix, &suffix)?;
    records.extend(suffix);
    let rebuilt = ContextSnapshot {
        revision: active.revision,
        records: records.into(),
    };
    rebuilt
        .validate_complete()
        .map_err(|_| checkpoint_recovery_required())?;
    Ok(rebuilt)
}

fn restore_prefix_records(
    mut records: Vec<ContextRecord>,
    prefix: &[&ContextRecord],
    suffix: &[ContextRecord],
) -> Result<Vec<ContextRecord>, ModelError> {
    let mut used: std::collections::BTreeSet<String> = records
        .iter()
        .chain(suffix)
        .map(|record| record.id.clone())
        .collect();
    let mut restored = 0usize;
    for record in prefix {
        let mut record = (*record).clone();
        if !used.insert(record.id.clone()) {
            // Compacted history can reuse a per-call receipt identity because the earlier
            // record was no longer in the active snapshot. Keep the live identity and give
            // the retained copy a fresh local identity when the record is not bound to its
            // provider attempt or checkpoint identity.
            if !matches!(
                &record.source,
                ContextSource::User
                    | ContextSource::AgentMessage { .. }
                    | ContextSource::ToolResult { .. }
            ) {
                return Err(checkpoint_recovery_required());
            }
            loop {
                restored = restored
                    .checked_add(1)
                    .ok_or_else(checkpoint_recovery_required)?;
                let candidate = format!("{}:restored:{restored}", record.id);
                if used.insert(candidate.clone()) {
                    record.id = candidate;
                    break;
                }
            }
        }
        records.push(record);
    }
    Ok(records)
}

fn checkpoint_record(record: &ContextRecord) -> Result<Option<NativeCheckpoint>, ModelError> {
    if !ThreadModel::is_native_checkpoint(record) {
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
            if let Some(checkpoint) = decode(record, &self.runtime)? {
                checkpoints.push(checkpoint.item);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::invocation::chatgpt_tests::fixture;

    fn turn_input(id: &str, text: &str) -> ContextRecord {
        ContextRecord {
            id: id.into(),
            turn_id: None,
            source: ContextSource::User,
            content: vec![ContextContent::Text { text: text.into() }],
            tool_calls: Vec::new(),
            tool_data: Default::default(),
        }
    }

    #[test]
    fn native_checkpoint_pins_the_first_request_and_recent_whole_inputs_within_budget() {
        let mut records = Vec::new();
        for index in 0..16 {
            records.push(turn_input(&format!("user-{index}"), &" old".repeat(15_300)));
            records.push(ContextRecord {
                source: ContextSource::Assistant,
                ..turn_input(&format!("answer-{index}"), "answer")
            });
        }
        records.push(ContextRecord {
            turn_id: Some("active".into()),
            ..turn_input("preserved-separately", "task")
        });
        let context = ContextSnapshot {
            revision: 1,
            records: records.into(),
        };
        for (limit, expected) in [
            (None, vec![0, 26, 28, 30]),
            (Some(244_800), vec![0, 26, 28, 30]),
            (Some(96_000), vec![0, 30]),
            (Some(30_000), vec![]),
        ] {
            assert_eq!(
                retained_users(&context, "active", limit)
                    .into_iter()
                    .collect::<Vec<_>>(),
                expected
            );
        }
    }

    #[test]
    fn native_checkpoint_is_preserved_and_rebuilt_only_from_matching_retained_history() {
        let opaque = OpaquePayload::new(FORMAT, 1, r#"{"encrypted_content":"original"}"#).unwrap();
        let checkpoint = ContextRecord {
            id: "compaction:old".into(),
            source: ContextSource::Runtime {
                source_id: "model.compaction".into(),
            },
            content: vec![ContextContent::Opaque {
                payload: opaque.clone(),
            }],
            ..turn_input("unused", "")
        };
        let retained_user = turn_input("retained", "Retained user request");
        let earlier_summary = ContextRecord {
            source: ContextSource::Runtime {
                source_id: "model.compaction".into(),
            },
            ..turn_input("older-summary", "Earlier text summary")
        };
        let new_user = turn_input("new", "New user message");
        let before = ContextSnapshot {
            revision: 21,
            records: vec![earlier_summary.clone(), retained_user.clone()].into(),
        };
        let after = ContextSnapshot {
            revision: 22,
            records: vec![checkpoint.clone(), retained_user.clone()].into(),
        };
        let active = ContextSnapshot {
            revision: 23,
            records: vec![checkpoint.clone(), retained_user.clone(), new_user.clone()].into(),
        };
        let (_temp, runtime) = fixture();
        let model = ThreadModel::new(runtime, None);
        let error = model.validate_context_origin(&active).unwrap_err();
        assert_eq!(error.kind, ModelFailureKind::IncompatibleContext);
        assert!(error.to_string().contains("restore context manually"));

        let rebuilt = rebuild_checkpoint_context(&active, &before, &after).unwrap();
        assert_eq!(rebuilt.revision, active.revision);
        assert_eq!(
            rebuilt.records.to_vec(),
            vec![earlier_summary, retained_user, new_user]
        );
        model.validate_context_origin(&rebuilt).unwrap();
        assert_eq!(
            active.records[0].content,
            vec![ContextContent::Opaque { payload: opaque }]
        );

        for unrelated in [
            ContextSnapshot {
                records: Default::default(),
                ..before.clone()
            },
            ContextSnapshot {
                records: vec![checkpoint.clone()].into(),
                ..before
            },
        ] {
            assert!(rebuild_checkpoint_context(&active, &unrelated, &after).is_err());
            assert_eq!(active.records[0], checkpoint);
        }
    }

    #[test]
    fn retained_history_rekeys_reused_receipt_ids_and_keeps_live_identity() {
        let message = |id: &str, text: &str| turn_input(id, text);
        let checkpoint = ContextRecord {
            id: "compaction:current".into(),
            source: ContextSource::Runtime {
                source_id: "model.compaction".into(),
            },
            content: vec![ContextContent::Opaque {
                payload: OpaquePayload::new(FORMAT, 1, r#"{"encrypted_content":"current"}"#)
                    .unwrap(),
            }],
            ..turn_input("unused", "")
        };
        let assistant = |id: &str, call_id: &str| ContextRecord {
            id: id.into(),
            turn_id: None,
            source: ContextSource::Assistant,
            content: Vec::new(),
            tool_calls: vec![pl_model_types::model::ModelToolCall {
                call_id: call_id.into(),
                tool_id: "run_code".into(),
                arguments: OpaquePayload::text("{}"),
                presentation_contract: None,
                rejection: None,
            }],
            tool_data: Default::default(),
        };
        let result = |id: &str, call_id: &str, text: &str| ContextRecord {
            id: id.into(),
            turn_id: None,
            source: ContextSource::ToolResult {
                call_id: call_id.into(),
                tool_id: "run_code".into(),
            },
            content: vec![ContextContent::Text { text: text.into() }],
            tool_calls: Vec::new(),
            tool_data: Default::default(),
        };
        let before = ContextSnapshot {
            revision: 10,
            records: vec![
                message("old-user", "Old request"),
                assistant("old-assistant", "old-call"),
                result("task-receipt:0", "old-call", "old receipt"),
                message("retained", "Retained request"),
            ]
            .into(),
        };
        let after = ContextSnapshot {
            revision: 11,
            records: vec![checkpoint.clone(), message("retained", "Retained request")].into(),
        };
        let active = ContextSnapshot {
            revision: 12,
            records: vec![
                checkpoint,
                message("retained", "Retained request"),
                assistant("live-assistant", "live-call"),
                result("task-receipt:0", "live-call", "live receipt"),
                message("new-user", "New request"),
            ]
            .into(),
        };
        let rebuilt = rebuild_checkpoint_context(&active, &before, &after).unwrap();
        rebuilt.validate_complete().unwrap();
        let live = rebuilt.records.get_by_id("task-receipt:0").unwrap();
        assert_eq!(live, &result("task-receipt:0", "live-call", "live receipt"));
        let old = rebuilt
            .records
            .iter()
            .find(|record| record.content == result("unused", "unused", "old receipt").content)
            .unwrap();
        assert_eq!(old.id, "task-receipt:0:restored:1");
        assert!(active.records.get_by_id("task-receipt:0").is_some());
    }
}
