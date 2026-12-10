//! The member binds the unpublished package once, then only reads the installed Core publication.
use any_agent::thread::{RuntimeBinding, RuntimeBindingReader};
use std::{any::Any, sync::Mutex};

#[derive(Default)]
pub struct NativeBindingSlot(Mutex<BindingSource>);

// A physical preparation has no Core owner yet. After the first installation this field
// holds only its read port; refreshes cannot write a second copy of the active binding.
enum BindingSource {
    Preparing(Option<RuntimeBinding>),
    Installed(RuntimeBindingReader),
    Closed,
}

impl Default for BindingSource {
    fn default() -> Self {
        Self::Preparing(None)
    }
}

impl NativeBindingSlot {
    pub fn prepare_binding(
        &self,
        binding: RuntimeBinding,
    ) -> Result<(), any_agent::thread::ThreadError> {
        let mut source = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let BindingSource::Preparing(slot @ None) = &mut *source else {
            return Err(any_agent::thread::ThreadError::InvalidIdentity);
        };
        *slot = Some(binding);
        Ok(())
    }

    pub fn observe_binding(&self, binding: RuntimeBindingReader) {
        let mut source = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        debug_assert!(matches!(*source, BindingSource::Preparing(_)));
        *source = BindingSource::Installed(binding);
    }

    pub fn with_binding<T: Any, R>(&self, read: impl FnOnce(Option<&T>) -> R) -> R {
        let source = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match &*source {
            BindingSource::Preparing(binding) => {
                read(binding.as_ref().and_then(RuntimeBinding::get))
            }
            BindingSource::Installed(binding) => binding.with_binding(read),
            BindingSource::Closed => read(None),
        }
    }

    pub fn authorization_changed(&self) {
        let source = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let BindingSource::Installed(binding) = &*source {
            binding.authorization_changed();
        }
    }

    pub fn release_binding(&self) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = BindingSource::Closed;
    }
}
