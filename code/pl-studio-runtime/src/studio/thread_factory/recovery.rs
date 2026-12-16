//! Current-layout loading for cold Threads.
//!
//! Pre-v2 shared journals remain isolated; complete current documents are validated on activation.
//!
//! Which entries may touch storage:
//!
//! - **May prepare storage** (one-shot schema upgrade or legacy current materialization):
//!   [`load_current_for_recovery`] when called by explicit activation or other storage maintenance.
//! - **Read-only**: [`StudioStore::load_current_read_only`] and projections such as directory
//!   listing, Thread snapshot and interaction reads report only an already-complete
//!   `context.sqlite`; missing and invalid current stay distinct at their normal error boundaries.

use any_agent::thread::current::ThreadCurrent;
use anyhow::Result;

use crate::studio::{StudioStore, producer_migration, storage::state::state_store};

/// Explicit activation, parent continuation or archive may enter storage maintenance.
/// The host supplies legacy codecs, not the order of recovery or its storage ownership.
pub(crate) fn load_current_for_recovery<'a>(
    store: &'a StudioStore,
    thread: &'a crate::Thread,
) -> impl std::future::Future<Output = Result<Option<ThreadCurrent>>> + Send + 'a {
    Box::pin(pl_studio_session::recovery::load_current_for_recovery(
        store.product(),
        thread,
        state_store,
        async {
            #[cfg(not(feature = "history-migration"))]
            store
                .require_history_migration_available(&thread.workspace_id, &thread.id)
                .await?;
            Ok(())
        },
        store.prepare_history_for_recovery(&thread.workspace_id, &thread.id),
        normalize_recovered_current,
        store.open_history_reader(&thread.id),
    ))
}

fn normalize_recovered_current(current: &mut ThreadCurrent) -> Result<()> {
    producer_migration::prepare_model_current(current)?;
    producer_migration::prepare_plan_current(&mut current.state.extensions)?;
    Ok(())
}
