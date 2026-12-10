//! Runtime supplies the historical Current codec and read-time producer normalization.
use std::path::PathBuf;

pub(crate) use pl_studio_session::conversation_store::StateStore;

pub(crate) fn state_store(directory: PathBuf, thread_id: &str) -> StateStore {
    StateStore::new(
        directory,
        thread_id,
        crate::agent_host::current_file::legacy_codec(),
        normalize,
    )
}

fn normalize(current: &mut any_agent::thread::current::ThreadCurrent) -> anyhow::Result<()> {
    crate::studio::producer_migration::permission_responses(current.state.permissions.values_mut())
}

#[cfg(test)]
mod current;
