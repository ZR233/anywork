//! Runtime composition for Storage writers and observation.
pub(in crate::studio) mod projection;

pub(crate) use pl_studio_storage::coordinator::{
    ThreadPersistenceCoordinator, ThreadPersistenceProgress,
};

pub(in crate::studio) fn new_storage_coordinator() -> ThreadPersistenceCoordinator {
    ThreadPersistenceCoordinator::new(
        crate::studio::instance::directory_key,
        crate::agent_host::current_file::legacy_codec(),
    )
}
