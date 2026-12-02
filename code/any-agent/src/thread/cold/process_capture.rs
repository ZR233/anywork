//! Supplemental capture evidence for an immutable terminal Process result.

use super::{ColdStoreError, DurableToolTask};
use crate::{
    context::ResourceReference,
    thread::{
        ToolDelivery, ToolDeliveryTarget,
        task::{TaskKind, TaskRecord, TaskStatus},
    },
};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, PoisonError};

/// The original readable process descriptor that owns a capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
pub enum ProcessCaptureStream {
    Stdout,
    Stderr,
}

impl From<ProcessCaptureStream> for u8 {
    fn from(stream: ProcessCaptureStream) -> Self {
        stream.fd()
    }
}

impl TryFrom<u8> for ProcessCaptureStream {
    type Error = &'static str;

    fn try_from(fd: u8) -> Result<Self, Self::Error> {
        match fd {
            1 => Ok(Self::Stdout),
            2 => Ok(Self::Stderr),
            _ => Err("process capture fd must be 1 or 2"),
        }
    }
}

impl ProcessCaptureStream {
    pub fn fd(self) -> u8 {
        match self {
            Self::Stdout => 1,
            Self::Stderr => 2,
        }
    }

    fn original_keys(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Stdout => ("stdoutRef", "stdoutResource", "stdoutConfirmedBytes"),
            Self::Stderr => ("stderrRef", "stderrResource", "stderrConfirmedBytes"),
        }
    }
}

/// One replacement for a missing archive reference. The original delivery remains immutable.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessCaptureRepair {
    pub call_id: String,
    pub pid: String,
    pub domain: String,
    #[serde(rename = "fd")]
    pub stream: ProcessCaptureStream,
    pub confirmed_bytes: u64,
    pub reference: ResourceReference,
    #[serde(skip)]
    handoff: Option<Arc<ProcessCaptureHandoff>>,
}

impl PartialEq for ProcessCaptureRepair {
    fn eq(&self, other: &Self) -> bool {
        self.call_id == other.call_id
            && self.pid == other.pid
            && self.domain == other.domain
            && self.stream == other.stream
            && self.confirmed_bytes == other.confirmed_bytes
            && self.reference == other.reference
    }
}

impl Eq for ProcessCaptureRepair {}

impl ProcessCaptureRepair {
    pub fn new(
        call_id: String,
        pid: String,
        domain: String,
        stream: ProcessCaptureStream,
        confirmed_bytes: u64,
        reference: ResourceReference,
    ) -> Self {
        Self {
            call_id,
            pid,
            domain,
            stream,
            confirmed_bytes,
            reference,
            handoff: None,
        }
    }

    pub fn with_handoff(mut self, handoff: Arc<ProcessCaptureHandoff>) -> Self {
        self.handoff = Some(handoff);
        self
    }

    /// Proves the supplement is for a missing descriptor in this terminal original.
    /// History runs the same check during persistence and readback, including for zero bytes.
    pub fn validate_original(
        &self,
        task: &TaskRecord,
        delivery: &ToolDelivery,
    ) -> Result<(), ColdStoreError> {
        let invalid = || ColdStoreError {
            source: Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "invalid process capture repair for call {:?}, PID {:?}, fd {}",
                    self.call_id,
                    self.pid,
                    self.stream.fd()
                ),
            )),
        };
        let (reference_id, resource, length) = self.stream.original_keys();
        let data = delivery.output.data().ok_or_else(invalid)?;
        let details = delivery
            .output
            .details()
            .and_then(|details| details.get("command"))
            .ok_or_else(invalid)?;
        if task.kind != TaskKind::Process
            || !task.status.is_terminal()
            || task.status != TaskStatus::from_outcome(&delivery.outcome)
            || task.call_id != self.call_id
            || delivery.call_id != self.call_id
            || task.tool_id != delivery.tool_id
            || task
                .invocation
                .as_ref()
                .is_some_and(|call| call.call_id != task.call_id || call.tool_id != task.tool_id)
            || matches!(&delivery.target, ToolDeliveryTarget::Nested { parent_call_id }
                if task.parent_call_id.as_ref() != Some(parent_call_id))
            || task.id != self.pid
            || task.id != format!("task:{}", self.call_id)
            || data["pid"].as_str() != Some(self.pid.as_str())
            || task.process_domain.as_deref() != Some(self.domain.as_str())
            || data["domain"].as_str() != Some(self.domain.as_str())
            || !data[reference_id].is_null()
            || !details[resource].is_null()
            || details[length].as_u64() != Some(self.confirmed_bytes)
            || self.reference.byte_len() != self.confirmed_bytes
        {
            return Err(invalid());
        }
        self.reference.validate().map_err(|source| ColdStoreError {
            source: Box::new(source),
        })
    }

    pub fn validate_saved(&self, saved: &DurableToolTask) -> Result<(), ColdStoreError> {
        let delivery = saved.delivery.as_ref().ok_or_else(|| ColdStoreError {
            source: Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "process capture repair has no original delivery",
            )),
        })?;
        self.validate_original(&saved.task, delivery)
    }

    /// Used by the original History writer after it commits this verified supplement and its
    /// resource ownership fact. A successful blob retry alone does not acknowledge anything.
    pub fn acknowledge_verified(&self) {
        if let Some(handoff) = &self.handoff {
            handoff.acknowledge_stream(self.stream);
        }
    }
}

struct ReceiptState {
    original: bool,
    stdout: bool,
    stderr: bool,
    release: Option<Box<dyn FnOnce() + Send>>,
}

/// Transient coordination for the original physical entry, shared by its delivery and repairs.
/// No business result or authority is stored here.
pub struct ProcessCaptureHandoff(Mutex<ReceiptState>);

impl std::fmt::Debug for ProcessCaptureHandoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessCaptureHandoff")
            .finish_non_exhaustive()
    }
}

impl ProcessCaptureHandoff {
    pub fn new(release: impl FnOnce() + Send + 'static) -> Self {
        Self(Mutex::new(ReceiptState {
            original: false,
            stdout: false,
            stderr: false,
            release: Some(Box::new(release)),
        }))
    }

    /// Acknowledges the original terminal delivery and any references it already published.
    pub fn acknowledge_original(&self, retained: &[ProcessCaptureStream]) {
        self.merge(|state| {
            for &stream in retained {
                state.acknowledge_stream(stream);
            }
            state.original = true;
        });
    }

    fn acknowledge_stream(&self, stream: ProcessCaptureStream) {
        self.merge(|state| state.acknowledge_stream(stream));
    }

    fn merge(&self, apply: impl FnOnce(&mut ReceiptState)) {
        let release = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            apply(&mut state);
            if state.original && state.stdout && state.stderr {
                state.release.take()
            } else {
                None
            }
        };
        if let Some(release) = release {
            release();
        }
    }
}

impl ReceiptState {
    fn acknowledge_stream(&mut self, stream: ProcessCaptureStream) {
        match stream {
            ProcessCaptureStream::Stdout => self.stdout = true,
            ProcessCaptureStream::Stderr => self.stderr = true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn a_shared_blob_still_owes_both_descriptors_and_the_original_receipt() {
        let reclaimed = Arc::new(AtomicUsize::new(0));
        let observed = reclaimed.clone();
        let handoff = Arc::new(ProcessCaptureHandoff::new(move || {
            observed.fetch_add(1, Ordering::Relaxed);
        }));
        let reference = ResourceReference::new(
            "shared".into(),
            format!("sha256:{}", "0".repeat(64)),
            0,
            "application/octet-stream".into(),
        )
        .unwrap();
        let repair = |stream| {
            ProcessCaptureRepair::new(
                "call".into(),
                "task:call".into(),
                "workspace".into(),
                stream,
                0,
                reference.clone(),
            )
            .with_handoff(handoff.clone())
        };
        let stdout = repair(ProcessCaptureStream::Stdout);
        let stderr = repair(ProcessCaptureStream::Stderr);
        assert_ne!(stdout, stderr);
        let saved: ProcessCaptureRepair =
            serde_json::from_slice(&serde_json::to_vec(&stderr).unwrap()).unwrap();
        assert_eq!(saved, stderr);
        stdout.acknowledge_verified();
        stdout.acknowledge_verified();
        saved.acknowledge_verified(); // A reloaded record carries no physical capability.
        assert_eq!(reclaimed.load(Ordering::Relaxed), 0);
        stderr.acknowledge_verified();
        assert_eq!(reclaimed.load(Ordering::Relaxed), 0);
        handoff.acknowledge_original(&[]);
        stderr.acknowledge_verified();
        handoff.acknowledge_original(&[]);
        assert_eq!(reclaimed.load(Ordering::Relaxed), 1);
    }
}
