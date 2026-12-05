//! Process facts and operations. The host validates Thread ownership and current authority.
use std::{future::Future, time::Duration};

use serde::{Deserialize, Serialize};

use super::CancellationToken;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessStatus {
    Starting,
    Running,
    Exited,
    Signaled,
    TimedOut,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessInfo {
    pub pid: String,
    pub domain: String,
    pub status: ProcessStatus,
    pub elapsed_ms: u64,
    pub cancel_requested: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessResult {
    #[serde(flatten)]
    pub info: ProcessInfo,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdout_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stderr_ref: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ProcessError>,
}

// A flat wire type keeps unknown-field validation well defined; serde does not
// support combining deny_unknown_fields with flattened deserialization.
impl<'de> Deserialize<'de> for ProcessResult {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Wire {
            pid: String,
            domain: String,
            status: ProcessStatus,
            elapsed_ms: u64,
            cancel_requested: bool,
            code: Option<i32>,
            signal: Option<i32>,
            stdout: String,
            stderr: String,
            stdout_truncated: bool,
            stderr_truncated: bool,
            stdout_ref: Option<String>,
            stderr_ref: Option<String>,
            error: Option<ProcessError>,
        }
        let wire = Wire::deserialize(deserializer)?;
        Ok(Self {
            info: ProcessInfo {
                pid: wire.pid,
                domain: wire.domain,
                status: wire.status,
                elapsed_ms: wire.elapsed_ms,
                cancel_requested: wire.cancel_requested,
                code: wire.code,
                signal: wire.signal,
            },
            stdout: wire.stdout,
            stderr: wire.stderr,
            stdout_truncated: wire.stdout_truncated,
            stderr_truncated: wire.stderr_truncated,
            stdout_ref: wire.stdout_ref,
            stderr_ref: wire.stderr_ref,
            error: wire.error,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessErrorCode {
    InvalidArgument,
    NotFound,
    PermissionDenied,
    DomainMismatch,
    DomainUnavailable,
    StaleCursor,
    CapacityUnavailable,
    NotAvailable,
    Cancelled,
    TimedOut,
    Interrupted,
    ExecutionFailed,
}

#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[error("{code:?}: {message}")]
pub struct ProcessError {
    pub code: ProcessErrorCode,
    pub message: String,
}

impl ProcessError {
    pub fn new(code: ProcessErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl ProcessResult {
    /// Projects OS facts independently from the host's task scheduling status.
    pub fn from_snapshot(pid: &str, domain: &str, snapshot: &super::CommandOutputSnapshot) -> Self {
        use super::{CommandProcessFailure, CommandProcessFinalResult as Final};
        let terminal = snapshot.state.final_result();
        let status = match terminal {
            Some(Final::TimedOut) => ProcessStatus::TimedOut,
            Some(Final::Interrupted { .. }) => ProcessStatus::Interrupted,
            _ if snapshot.signal.is_some() => ProcessStatus::Signaled,
            _ if snapshot.exit_code.is_some() => ProcessStatus::Exited,
            Some(_) => ProcessStatus::Failed,
            None => ProcessStatus::Running,
        };
        let error = match terminal {
            Some(Final::TimedOut) => Some(ProcessError::new(
                ProcessErrorCode::TimedOut,
                &snapshot.message,
            )),
            Some(Final::Interrupted { message }) => {
                Some(ProcessError::new(ProcessErrorCode::Interrupted, message))
            }
            Some(Final::Cancelled) if snapshot.exit_code.is_none() => Some(ProcessError::new(
                ProcessErrorCode::Cancelled,
                &snapshot.message,
            )),
            Some(Final::Failed { failure })
                if !matches!(failure, CommandProcessFailure::Exited { .. }) =>
            {
                Some(ProcessError::new(
                    ProcessErrorCode::ExecutionFailed,
                    &snapshot.message,
                ))
            }
            _ => None,
        };
        Self {
            info: ProcessInfo {
                pid: pid.into(),
                domain: domain.into(),
                status,
                elapsed_ms: snapshot.elapsed_ms,
                cancel_requested: snapshot.cancel_requested,
                code: snapshot.exit_code,
                signal: snapshot.signal,
            },
            stdout: snapshot.stdout.content.clone(),
            stderr: snapshot.stderr.content.clone(),
            stdout_truncated: snapshot.stdout.was_truncated,
            stderr_truncated: snapshot.stderr.was_truncated,
            stdout_ref: None,
            stderr_ref: None,
            error,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessWaitTimeout {
    pub pid: String,
    pub domain: String,
    pub status: ProcessStatus,
    pub timed_out: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ProcessWaitResult {
    Terminal(Box<ProcessResult>),
    Timeout(ProcessWaitTimeout),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessCancelReceipt {
    pub id: String,
    pub cancel_requested: bool,
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcessEncoding {
    #[default]
    Utf8,
    Base64,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessReadOptions {
    pub domain: Option<String>,
    pub cursor: Option<u64>,
    pub limit: Option<usize>,
    pub encoding: Option<ProcessEncoding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessReadPage {
    pub pid: String,
    pub fd: u8,
    pub cursor: u64,
    pub next_cursor: u64,
    pub data: String,
    pub eof: bool,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessWriteReceipt {
    pub written_bytes: usize,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessCloseReceipt {
    pub closed: bool,
}

/// Restricted process capability. No method allocates a task or accesses an arbitrary OS pid.
/// The adapter must check current authority and same-Thread ownership on every invocation.
pub trait ProcessControl: Send + Sync {
    fn ps(
        &self,
        pid: Option<&str>,
        domain: Option<&str>,
    ) -> impl Future<Output = Result<Vec<ProcessInfo>, ProcessError>> + Send;
    fn read(
        &self,
        pid: &str,
        fd: u8,
        options: ProcessReadOptions,
    ) -> impl Future<Output = Result<ProcessReadPage, ProcessError>> + Send;
    fn write(
        &self,
        pid: &str,
        fd: u8,
        data: &[u8],
        domain: Option<&str>,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<ProcessWriteReceipt, ProcessError>> + Send;
    fn close(
        &self,
        pid: &str,
        fd: u8,
        domain: Option<&str>,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<ProcessCloseReceipt, ProcessError>> + Send;
    fn kill(
        &self,
        pid: &str,
        domain: Option<&str>,
    ) -> impl Future<Output = Result<ProcessCancelReceipt, ProcessError>> + Send;
    /// Cancelling this future/token or expiring timeout only removes this observer.
    fn wait(
        &self,
        pid: &str,
        domain: Option<&str>,
        timeout: Option<Duration>,
        cancellation: CancellationToken,
    ) -> impl Future<Output = Result<ProcessWaitResult, ProcessError>> + Send;
}
