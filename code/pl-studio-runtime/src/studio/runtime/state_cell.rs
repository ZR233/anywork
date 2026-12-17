//! Small synchronous state cell used by runtime domain owners.
//!
//! The cell centralizes poisoned-lock recovery and keeps callers from exposing
//! `MutexGuard` values as part of a domain API.  Domain code should take a
//! short snapshot or apply one state transition through `with`/`with_mut`, then
//! perform I/O and publication after the closure returns.

use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::{Mutex as AsyncMutex, MutexGuard as AsyncMutexGuard};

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

/// Async counterpart for state that must be moved between runtime tasks.
/// It exposes the same narrow owner-facing operation without leaking the
/// concrete synchronization primitive into domain structs.
pub(crate) struct AsyncStateCell<T>(AsyncMutex<T>);

impl<T> AsyncStateCell<T> {
    pub(crate) fn new(value: T) -> Self {
        Self(AsyncMutex::new(value))
    }

    pub(crate) async fn lock(&self) -> AsyncMutexGuard<'_, T> {
        self.0.lock().await
    }

    pub(crate) fn get_mut(&mut self) -> &mut T {
        self.0.get_mut()
    }
}
