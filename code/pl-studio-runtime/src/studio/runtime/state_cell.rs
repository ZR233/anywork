//! Small synchronous state cell used by runtime domain owners.
//!
//! The cell centralizes poisoned-lock recovery and keeps callers from exposing
//! `MutexGuard` values as part of a domain API.  Domain code should take a
//! short snapshot or apply one state transition through `with`/`with_mut`, then
//! perform I/O and publication after the closure returns.

use std::sync::{Mutex, MutexGuard, PoisonError};

pub(crate) struct StateCell<T>(Mutex<T>);

impl<T> StateCell<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        match self.0.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }
}
