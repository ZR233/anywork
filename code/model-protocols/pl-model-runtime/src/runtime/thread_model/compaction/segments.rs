//! Only the final replacement escapes this module. Intermediate checkpoints
//! and shortened tool results are inputs to the next paid request, never writes.
use super::{
    AdapterError, CheckpointRebuildError, ContextContent, ContextRecord, ContextSnapshot,
    ContextSource, ModelError, ModelFailureKind, ModelRequest, ThreadCompaction,
    ThreadCompactionOptions, ThreadModel, failure, instructions,
};
use crate::completion::estimate_text_tokens;
use crate::{completion::CompletionRequest, runtime::thread_model::estimate::upload_tokens};

impl ThreadModel {
    pub(super) async fn reduce(
        &self,
        request: ModelRequest,
        options: ThreadCompactionOptions,
        restored: ContextSnapshot,
    ) -> Result<ThreadCompaction, ModelError> {
        let mut candidate = request.clone();
        candidate.context = restored;
        let encoded = self
            .encode_request(&candidate, None)
            .map_err(|error| {
                if candidate.context.records.ptr_eq(&request.context.records) {
                    error
                } else {
                    failure(
                        ModelFailureKind::IncompatibleContext,
                        CheckpointRebuildError(Box::new(error)),
                    )
                }
            })?
            .completion;
        let window = self.runtime.context().context_window.unwrap_or(u64::MAX);
        let reserve = options
            .max_output_tokens
            .unwrap_or_default()
            .max(window / 20);
        let overhead = estimate_text_tokens(
            (options.instructions.len() + options.requirement.len() + 2) as u64,
        );
        let limit = window.saturating_sub(reserve).saturating_sub(overhead);
        let mut budget = SegmentBudget {
            target: limit,
            limit,
        };
        let mut generation = 0;
        let size = upload_tokens(&encoded).ok_or_else(capacity)?;
        if size <= limit {
            match self
                .compact_encoded(request.clone(), options.clone(), encoded, &mut generation)
                .await
            {
                Err(e) if e.kind == ModelFailureKind::ContextLimit && size > 1 => {
                    budget.reduce_after_rejection(size)
                }
                result => return result,
            }
        }
        let mut parts = Segments::new(&candidate);
        loop {
            if request.cancellation.is_cancelled() {
                return Err(failure(
                    ModelFailureKind::Cancelled,
                    AdapterError::Content("context compaction cancelled"),
                ));
            }
            let (end, encoded) = parts.next(self, &mut candidate, budget)?;
            let size = upload_tokens(&encoded).ok_or_else(capacity)?;
            let result = match self
                .compact_encoded(request.clone(), options.clone(), encoded, &mut generation)
                .await
            {
                Err(e) if e.kind == ModelFailureKind::ContextLimit && size > 1 => {
                    budget.reduce_after_rejection(size);
                    continue;
                }
                other => other?,
            };
            if end == parts.records.len() {
                return Ok(result);
            }
            let checkpoint = result
                .replacement
                .records
                .into_iter()
                .find(|record| {
                    matches!(&record.source, ContextSource::Runtime { source_id }
                    if source_id == "model.compaction")
                })
                .ok_or_else(capacity)?;
            parts.checkpoint = Some(checkpoint);
            parts.start = end;
        }
    }
}

// Halving is a packing target, not evidence that a complete turn is too
// large. In particular the second half includes the first half's summary.
// Never retry a rejected input at or above its previous estimated size.
#[derive(Clone, Copy)]
struct SegmentBudget {
    target: u64,
    limit: u64,
}

impl SegmentBudget {
    fn reduce_after_rejection(&mut self, rejected: u64) {
        self.limit = rejected.saturating_sub(1);
        self.target = self.target.min(rejected / 2);
    }
}

struct Segments {
    prefix: Vec<ContextRecord>,
    checkpoint: Option<ContextRecord>,
    records: Vec<ContextRecord>,
    start: usize,
    protected_from: usize,
}

impl Segments {
    fn new(request: &ModelRequest) -> Self {
        let records: Vec<_> = request
            .context
            .records
            .iter()
            .filter(|r| {
                !matches!(
                    r.source,
                    ContextSource::Instruction | ContextSource::InstructionSnapshot { .. }
                )
            })
            .cloned()
            .collect();
        let protected_from = records
            .iter()
            .rposition(|r| r.source == ContextSource::Assistant)
            .filter(|&i| !records[i].tool_calls.is_empty())
            .unwrap_or(records.len());
        Self {
            prefix: instructions(&request.context),
            checkpoint: None,
            records,
            start: 0,
            protected_from,
        }
    }

    fn next(
        &self,
        model: &ThreadModel,
        candidate: &mut ModelRequest,
        budget: SegmentBudget,
    ) -> Result<(usize, CompletionRequest), ModelError> {
        // Prefer whole conversations. Only subdivide the first conversation
        // when it cannot fit. The boundary before each assistant keeps every
        // call and all of its results on the same side.
        let mut turns = Vec::new();
        let mut batches = Vec::new();
        for (index, record) in self.records.iter().enumerate().skip(self.start + 1) {
            match record.source {
                ContextSource::User | ContextSource::AgentMessage { .. } => turns.push(index),
                ContextSource::Assistant if turns.is_empty() => batches.push(index),
                _ => {}
            }
        }
        turns.push(self.records.len());
        for ends in [&turns, &batches] {
            let (mut low, mut high) = (0, ends.len());
            let mut best = None;
            while low < high {
                let mid = low + (high - low) / 2;
                let encoded = self.encode(model, candidate, ends[mid], None)?;
                let ceiling = if mid == 0 {
                    budget.limit
                } else {
                    budget.target
                };
                if upload_tokens(&encoded).ok_or_else(capacity)? <= ceiling {
                    best = Some((ends[mid], encoded));
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            if let Some(found) = best {
                return Ok(found);
            }
        }
        let end = batches.first().copied().unwrap_or(turns[0]);
        if end <= self.start
            || end > self.protected_from
            || !self.records[self.start..end]
                .iter()
                .any(|r| matches!(r.source, ContextSource::ToolResult { .. }))
        {
            return Err(capacity());
        }
        // Shorten only a single oversized, already consumed batch. Never
        // rewrite arguments, structured data, resources or the live snapshot.
        let mut cap = usize::try_from(budget.limit)
            .unwrap_or(usize::MAX)
            .saturating_mul(4);
        while cap >= MIN_RESULT_BYTES {
            let encoded = self.encode(model, candidate, end, Some(cap))?;
            if upload_tokens(&encoded).ok_or_else(capacity)? <= budget.limit {
                return Ok((end, encoded));
            }
            cap /= 2;
        }
        Err(capacity())
    }

    fn encode(
        &self,
        model: &ThreadModel,
        candidate: &mut ModelRequest,
        end: usize,
        cap: Option<usize>,
    ) -> Result<CompletionRequest, ModelError> {
        let mut records = self.prefix.clone();
        records.extend(self.checkpoint.iter().cloned());
        for record in &self.records[self.start..end] {
            let mut record = record.clone();
            if let Some(cap) = cap
                && matches!(record.source, ContextSource::ToolResult { .. })
            {
                for part in &mut record.content {
                    if let ContextContent::Text { text } = part
                        && text.len() > cap
                    {
                        const MARKER: &str = "\n[... omitted for compaction ...]\n";
                        let payload = cap - MARKER.len();
                        let head = &text[..text.floor_char_boundary(payload / 2)];
                        let tail =
                            &text[text.ceil_char_boundary(text.len() - payload.div_ceil(2))..];
                        *text = format!("{head}{MARKER}{tail}").into();
                    }
                }
            }
            records.push(record);
        }
        candidate.context.records = records.into();
        Ok(model.encode_request(candidate, None)?.completion)
    }
}

const MIN_RESULT_BYTES: usize = 128;
fn capacity() -> ModelError {
    failure(
        ModelFailureKind::LocalCapacity,
        AdapterError::Content(
            "a complete conversation item or protected tool batch exceeds the compaction window; original context preserved",
        ),
    )
}
