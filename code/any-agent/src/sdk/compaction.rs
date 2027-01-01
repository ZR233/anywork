use std::num::NonZeroU64;

use pl_model::runtime::{ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel};

use crate::{
    context::ContextSource,
    model::{ModelError, ModelFailureKind},
    thread::{
        ThreadError,
        context_preparation::{
            ContextPreparation, ContextPreparationHook, ContextPreparationRequest,
        },
    },
};

/// How the configured model reduces committed conversation history.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CompactionStrategy {
    #[default]
    TextSummary,
    /// Uses provider-native reduction when supported and otherwise requests a text summary.
    PreferNative,
}

/// Opt-in context compaction. The threshold measures tokens in the next prepared input.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CompactionOptions {
    pub threshold: NonZeroU64,
    pub strategy: CompactionStrategy,
    pub instructions: String,
    pub requirement: String,
    pub summary_prefix: String,
    pub max_output_tokens: Option<NonZeroU64>,
}

impl CompactionOptions {
    /// Builds a text-summary policy with caller-provided summarization instructions.
    pub fn new(threshold: NonZeroU64, instructions: impl Into<String>) -> Self {
        Self {
            threshold,
            strategy: CompactionStrategy::PreferNative,
            instructions: instructions.into(),
            requirement: "Summarize the preceding conversation for continued work.".into(),
            summary_prefix: "Summary of earlier conversation".into(),
            max_output_tokens: None,
        }
    }
}

#[derive(Debug)]
pub(super) struct CompactionHook {
    model: ThreadModel,
    threshold: NonZeroU64,
    options: ThreadCompactionOptions,
}

impl CompactionHook {
    pub(super) fn new(model: ThreadModel, options: CompactionOptions) -> Self {
        Self {
            model,
            threshold: options.threshold,
            options: ThreadCompactionOptions {
                strategy: match options.strategy {
                    CompactionStrategy::TextSummary => ThreadCompactionStrategy::TextSummary,
                    CompactionStrategy::PreferNative => ThreadCompactionStrategy::PreferNative,
                },
                instructions: options.instructions,
                requirement: options.requirement,
                summary_prefix: options.summary_prefix,
                max_output_tokens: options.max_output_tokens.map(NonZeroU64::get),
            },
        }
    }

    async fn prepare(
        &self,
        request: ContextPreparationRequest,
    ) -> Result<ContextPreparation, ModelError> {
        let has_history = request.committed_context.records.iter().any(|record| {
            matches!(
                record.source,
                ContextSource::User | ContextSource::Assistant
            )
        });
        if request.compaction_applied || !has_history {
            return Ok(ContextPreparation::Unchanged);
        }
        if !request.force_compaction
            && !self
                .model
                .estimate_input(&request.model, request.previous_usage.as_ref())
                .await?
                .is_some_and(|estimate| estimate.tokens >= self.threshold.get())
        {
            return Ok(ContextPreparation::Unchanged);
        }
        let (inference_id, members) =
            request
                .enter_model_compacting()
                .await
                .map_err(|source| ModelError {
                    context_recovery: None,
                    kind: match source {
                        ThreadError::Cancelled | ThreadError::Closed => ModelFailureKind::Cancelled,
                        _ => ModelFailureKind::Unavailable,
                    },
                    details: None,
                    usage: Box::default(),
                    source: Some(Box::new(source)),
                })?;
        let mut model_request = request.model;
        model_request.context = request.committed_context;
        model_request.attempt_id = inference_id;
        model_request.stream = Some(members);
        model_request.tools = Default::default();
        model_request.solo_tool_ids = Default::default();
        let result = self
            .model
            .compact(model_request, self.options.clone())
            .await?;
        Ok(ContextPreparation::Prepared {
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: Vec::new(),
            replacement: Some(result.replacement),
            facts: request.current_facts.to_vec(),
            mutations: Vec::new(),
            excluded_tool_ids: Vec::new(),
        })
    }
}

impl ContextPreparationHook for CompactionHook {
    fn recovery_input_bytes(
        &self,
        request: &crate::model::ModelRequest,
    ) -> Result<usize, crate::thread::ThreadError> {
        self.model
            .recovery_input_bytes(request)
            .map_err(|error| crate::thread::ThreadError::Model(std::sync::Arc::new(error)))
    }

    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        self.prepare(request)
            .await
            .unwrap_or_else(|error| ContextPreparation::Failed {
                error,
                mutations: Vec::new(),
            })
    }
}
