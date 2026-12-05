//! Imports a validated v2 TOML checkpoint into the frozen schema before the normal History upgrade.

use std::path::Path;

use anyhow::{Context, Result};

use crate::studio::storage::{
    calls::CallsStore, history::FrozenV24Store, legacy_checkpoint::ThreadCheckpoint,
};

pub(super) async fn import_and_close(
    path: &Path,
    thread_id: &str,
    calls: &CallsStore,
    checkpoint: Box<ThreadCheckpoint>,
) -> Result<()> {
    let history = FrozenV24Store::open(path, thread_id)?;
    let imported = Box::pin(import(&history, thread_id, calls, checkpoint)).await;
    let closed = history.close().await;
    imported?;
    closed
}

async fn import(
    history: &FrozenV24Store,
    thread_id: &str,
    calls: &CallsStore,
    mut checkpoint: Box<ThreadCheckpoint>,
) -> Result<()> {
    history.prepare_existing().await?;
    if history.checkpoint().await?.is_some() {
        return Ok(());
    }
    // Old compaction receipts used one extension key per request. History owns the old
    // reductions and accounting is already cumulative; only the newest receipt is current.
    let latest_compaction = checkpoint
        .state
        .extensions
        .values()
        .filter(|record| record.payload.format() == "pl.studio.compaction")
        .max_by_key(|record| record.revision)
        .cloned();
    checkpoint
        .state
        .extensions
        .retain(|_, record| record.payload.format() != "pl.studio.compaction");
    if let Some(record) = latest_compaction {
        checkpoint
            .state
            .extensions
            .insert(crate::context_preparation::LATEST_RECEIPT.into(), record);
    }
    let legacy_costs = calls
        .legacy_session_costs(thread_id, checkpoint.history_fence)
        .await?;
    let auxiliary = calls.legacy_auxiliary_usage(thread_id).await?;
    let summary = &mut checkpoint.state.usage_summary;
    for (target, value) in [
        (
            &mut summary.totals.inference_count,
            auxiliary.totals.inference_count,
        ),
        (
            &mut summary.totals.prompt_tokens,
            auxiliary.totals.prompt_tokens,
        ),
        (
            &mut summary.totals.completion_tokens,
            auxiliary.totals.completion_tokens,
        ),
        (
            &mut summary.totals.cached_prompt_tokens,
            auxiliary.totals.cached_prompt_tokens,
        ),
        (
            &mut summary.totals.cache_write_tokens,
            auxiliary.totals.cache_write_tokens,
        ),
        (
            &mut summary.totals.reasoning_tokens,
            auxiliary.totals.reasoning_tokens,
        ),
        (
            &mut summary.totals.total_tokens,
            auxiliary.totals.total_tokens,
        ),
    ] {
        *target = target
            .checked_add(value)
            .context("legacy auxiliary accounting overflow")?;
    }
    summary.diagnostics.legacy_incomplete |= auxiliary.has_incomplete_usage();
    summary.diagnostics.legacy_unknown = true;
    summary.cache.incomplete |= auxiliary.cache.incomplete;
    summary.pricing.standard.incomplete |= auxiliary.pricing.standard.incomplete;
    summary.pricing.actual.incomplete |= auxiliary.pricing.actual.incomplete;
    // The transaction verifies the imported revision and context by reading them back.
    history.import_checkpoint(&checkpoint, &legacy_costs).await
}
