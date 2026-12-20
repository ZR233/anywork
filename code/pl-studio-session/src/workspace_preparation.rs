//! Workspace-use retention and synchronous binding admission for a Session preparation.
use crate::{ThreadAssemblyError, session_state::NativePreparationHost};
use anyhow::Result;
use std::{
    any::Any,
    fmt,
    sync::{Arc, Mutex, PoisonError, Weak},
};

/// Keeps an admitted use alive until its final holder drops it. The issuer still owns the
/// physical registration and validates its incarnation before changing it.
#[derive(Clone)]
pub struct WorkspaceUsageLease(Arc<UsageLease>);

struct UsageLease {
    issuer: Weak<dyn Any + Send + Sync>,
    serial: u64,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl Drop for UsageLease {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

#[derive(Clone)]
pub struct WeakWorkspaceUsageLease(Weak<UsageLease>);

impl WorkspaceUsageLease {
    /// Called by the physical issuer after it has registered `serial`. The final drop
    /// invokes the original issuer's release exactly once and does not keep the issuer alive.
    pub fn issued<T: Send + Sync + 'static>(
        issuer: &Arc<T>,
        serial: u64,
        release: fn(&T, u64),
    ) -> Self {
        let owner = Arc::downgrade(issuer);
        Self(Arc::new(UsageLease {
            issuer: owner.clone(),
            serial,
            release: Some(Box::new(move || {
                if let Some(owner) = owner.upgrade() {
                    release(&owner, serial);
                }
            })),
        }))
    }

    pub fn issued_by<T: Send + Sync + 'static>(&self, issuer: &Arc<T>) -> bool {
        let issuer = Arc::downgrade(issuer);
        let issuer: Weak<dyn Any + Send + Sync> = issuer;
        Weak::ptr_eq(&self.0.issuer, &issuer)
    }

    pub fn is_exclusively_held(&self) -> bool {
        Arc::strong_count(&self.0) == 1
    }

    pub fn serial(&self) -> u64 {
        self.0.serial
    }

    pub fn downgrade(&self) -> WeakWorkspaceUsageLease {
        WeakWorkspaceUsageLease(Arc::downgrade(&self.0))
    }
}

impl WeakWorkspaceUsageLease {
    pub fn upgrade(&self) -> Option<WorkspaceUsageLease> {
        self.0.upgrade().map(WorkspaceUsageLease)
    }
}

impl fmt::Debug for WorkspaceUsageLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("WorkspaceUsageLease")
            .field(&self.0.serial)
            .finish()
    }
}

type BindingHandoff<'a> = Box<dyn FnOnce() -> Result<()> + 'a>;
type BindingGate = dyn for<'a> Fn(BindingHandoff<'a>) -> Result<()> + Send + Sync;

struct BindingAdmission {
    id: String,
    run: Arc<BindingGate>,
}

struct PreparationResources<N: NativePreparationHost> {
    native: Arc<N>,
    usage: Option<WorkspaceUsageLease>,
    admission: Option<BindingAdmission>,
}

/// The preparation owns the physical use until the admission owner takes it over or retires it.
pub struct WorkspacePreparationOwner<N: NativePreparationHost>(Arc<Mutex<PreparationResources<N>>>);

impl<N: NativePreparationHost> Clone for WorkspacePreparationOwner<N> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<N: NativePreparationHost> fmt::Debug for WorkspacePreparationOwner<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkspacePreparationOwner")
            .finish_non_exhaustive()
    }
}

impl<N: NativePreparationHost> WorkspacePreparationOwner<N> {
    pub fn new(native: Arc<N>) -> Self {
        Self(Arc::new(Mutex::new(PreparationResources {
            native,
            usage: None,
            admission: None,
        })))
    }

    /// Binds the original generation lock and reservation. The gate executes only synchronous,
    /// IO-free handoffs; archive sealing must use that same lock.
    pub fn install_binding_gate(
        &self,
        id: &str,
        run: impl for<'a> Fn(BindingHandoff<'a>) -> Result<()> + Send + Sync + 'static,
    ) -> Result<(), ThreadAssemblyError> {
        let mut resources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if resources.admission.is_some() {
            return Err(ThreadAssemblyError::Identity(id.into()));
        }
        resources.admission = Some(BindingAdmission {
            id: id.into(),
            run: Arc::new(run),
        });
        Ok(())
    }

    pub fn with_binding_admission<T>(
        &self,
        id: &str,
        handoff: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let run = {
            let resources = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            let admission = resources
                .admission
                .as_ref()
                .ok_or(ThreadAssemblyError::Closed)?;
            if admission.id != id {
                return Err(ThreadAssemblyError::Identity(id.into()).into());
            }
            admission.run.clone()
        };
        let mut result = None;
        run(Box::new(|| {
            result = Some(handoff()?);
            Ok(())
        }))?;
        result.ok_or_else(|| ThreadAssemblyError::Closed.into())
    }

    pub fn native_resources(&self) -> Arc<N> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .native
            .clone()
    }

    pub fn bind_native_resources(&self, native: Arc<N>) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).native = native;
    }

    pub fn retain(&self, usage: &WorkspaceUsageLease) {
        let previous = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .usage
            .replace(usage.clone());
        drop(previous);
    }

    pub fn take(&self) -> Option<WorkspaceUsageLease> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .usage
            .take()
    }
}
