//! Runtime's shared deletion journal types; the command transactions live in Session.
pub(in crate::studio) use pl_studio_storage::thread_delete::DeletePhase;
#[cfg(test)]
pub(in crate::studio) use pl_studio_storage::thread_delete::ThreadDeleteOperation;
