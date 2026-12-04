//! Independent current.json ownership. Legacy checkpoint import is storage maintenance.

mod current;

use std::path::PathBuf;

#[derive(Clone)]
pub(crate) struct StateStore {
    directory: PathBuf,
    thread_id: String,
    current: Option<current::CurrentRegistration>,
}

impl StateStore {
    pub(crate) fn new(directory: PathBuf, thread_id: &str) -> Self {
        Self {
            directory,
            thread_id: thread_id.to_owned(),
            current: None,
        }
    }
}
