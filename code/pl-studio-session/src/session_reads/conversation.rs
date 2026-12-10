//! Cold Native session metadata: saved facts, not an execution or observation owner.
use std::{collections::BTreeMap, future::Future};

use any_agent::thread::{UsageSummary, current::ThreadCurrent, extensions::ExtensionRecord};
use anyhow::Result;
use pl_studio_config::ConfigRuntime;
use pl_studio_protocol::{THREAD_SCHEMA_VERSION, Thread, ThreadSnapshot};
use pl_studio_statistics::service::StatisticsService;
use pl_studio_storage::history::{HistoryBusinessRowHead, HistoryDemand, HistoryReader};

use super::SessionReads;
use crate::timeline::{SessionMetaLayer, SessionMetaSnapshot};

impl SessionReads<'_> {
    /// Reads the native pause summary and last committed Turn at the existing History cut.
    /// The host supplies the read-only Current open and its compatibility check.
    pub async fn cold_session_meta(
        &self,
        thread: &Thread,
        reader: Option<&HistoryReader>,
        config: &ConfigRuntime,
        statistics: &StatisticsService,
        load_current: impl Future<Output = Result<Option<ThreadCurrent>>>,
        prepare_plan_current: impl FnOnce(&mut BTreeMap<String, ExtensionRecord>) -> Result<()>,
    ) -> Result<SessionMetaSnapshot> {
        // Cold thread: synthesize from Thread directory record, read-only cold checkpoint, and
        // committed statistics. These reads do not activate execution.
        let mut meta = SessionMetaLayer::empty(&thread.id).snapshot();
        meta.status = thread.status;
        meta.title = Some(thread.title.clone());
        meta.parent_thread_id = thread.parent_thread_id.clone();
        meta.root_thread_id = thread.root_thread_id.clone();
        meta.mode = thread.mode.clone();
        let committed_usage = match statistics.calls().thread_usage(&thread.id).await {
            Ok(summary) => summary,
            Err(error) => {
                tracing::warn!(thread_id = thread.id, %error, "could not read committed call usage");
                UsageSummary::default()
            }
        };
        meta.usage = committed_usage.clone();

        if let Some(current) = load_current.await? {
            let mut paused = current.state.to_paused_snapshot();
            paused.continuation = current.recovery_continuation();
            prepare_plan_current(&mut paused.extensions)?;
            meta.usage = crate::thread_projection::conversation_usage(
                &committed_usage,
                &paused.usage_summary,
            );
            let runtime = crate::thread_projection::project_runtime(
                &thread.id,
                &paused,
                thread.updated_at,
                &meta.usage,
            )?;
            let mut model_route = crate::model_route::projected(&paused)?;
            if let Ok((config, _)) = config.read_with_catalog() {
                let _ = crate::model_route::annotate_availability(
                    model_route.as_mut(),
                    thread,
                    &config.config,
                );
            }
            let interactions = crate::thread_projection::project_interactions(&thread.id, &paused)?;
            let pending_interaction_count = u32::try_from(interactions.len()).unwrap_or(u32::MAX);
            let plan = runtime.plan.clone();
            let context_metrics = Some(runtime.usage.clone());
            meta.owner_epoch = current.saved_runtime_epoch.to_string();
            meta.revision = paused.commit_sequence;
            meta.status = crate::thread_projection::status(&paused);
            meta.mode = crate::thread_projection::saved_mode(&paused)
                .ok()
                .flatten()
                .or_else(|| thread.mode.clone());
            meta.context_metrics = context_metrics;
            meta.model_route = model_route;
            meta.runtime = Some(runtime);
            meta.interactions = interactions;
            meta.pending_interaction_count = pending_interaction_count;
            meta.plan = plan;
            meta.active_turn = None;
            meta.activity = None;
            meta.storage_state = None;
            meta.execution_present = false;
        }

        if let Some(reader) = reader {
            let cut = reader.capture().await?;
            let turns_page = reader
                .turns_page(
                    Some(cut.clone()),
                    None,
                    HistoryDemand {
                        max_rows: 1,
                        max_bytes: 256 * 1024,
                    },
                )
                .await?;
            if let Some(entry) = turns_page.entries.first()
                && let HistoryBusinessRowHead::Turn(head) = &entry.head
                && head.detail_event_id.is_some()
                && let Ok(turn) = super::history::history_turn(
                    reader,
                    &self.storage.session_resources(&thread.id)?,
                    head.clone(),
                )
                .await
            {
                meta.last_turn = Some(turn);
            }
        }
        Ok(meta)
    }
}

/// Applies the authoritative conversation metadata to the canonical Thread summary.
pub fn project_thread_snapshot(mut thread: Thread, meta: SessionMetaSnapshot) -> ThreadSnapshot {
    thread.status = meta.status;
    thread.title = meta.title.clone().unwrap_or_default();
    thread.mode = meta.mode;
    ThreadSnapshot {
        schema_version: THREAD_SCHEMA_VERSION,
        revision: meta.revision,
        thread,
        active_turn: meta.active_turn,
        interactions: meta.interactions,
        model_route: meta.model_route,
        runtime: meta.runtime,
        activity: meta.activity,
        storage: meta.storage_state,
    }
}
