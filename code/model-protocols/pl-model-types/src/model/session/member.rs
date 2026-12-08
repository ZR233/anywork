//! Provider observations requiring reliable admission by the execution owner.
use std::fmt;
use std::sync::Arc;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use super::{CancellationToken, ModelCallPort, ModelContextRecovery, ObservedPartIdentity};
use crate::context::OpaquePayload;

/// An immutable, producer-validated member, not a model context or attempt outcome.
///
/// Core binds the call identities. The producer owns the member schema, part identities and bytes.
/// The same envelope enters the ordinary effect and reliable output handoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCompletedMember {
    pub turn_id: String,
    pub attempt_id: String,
    pub generation: u32,
    pub member_id: String,
    pub payload: OpaquePayload,
}

/// A validated part beginning, independent of content, context and attempt completion.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelStartedMember {
    pub turn_id: String,
    pub attempt_id: String,
    pub generation: u32,
    pub identity: ObservedPartIdentity,
}

/// Reliable evidence that a validated part first has readable public content.
///
/// This is independent of completion and carries neither a completion ID nor content bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelContentAvailableMember {
    pub turn_id: String,
    pub attempt_id: String,
    pub generation: u32,
    pub identity: ObservedPartIdentity,
}

/// The producer's opaque settlement for one finished model observation generation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiCallEvent {
    /// The original Turn, when the owner proved this call belongs to one.
    pub turn_id: Option<String>,
    pub attempt_id: String,
    pub generation: u32,
    pub payload: OpaquePayload,
}

/// Typed cause category for a model transport disconnection or reconnection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelConnectionReasonKind {
    ConnectionLimitReached,
    Timeout,
    ConnectionReset,
    ServiceUnavailable,
    PartialStream,
    TransportError,
}

impl ModelConnectionReasonKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ConnectionLimitReached => "connectionLimitReached",
            Self::Timeout => "timeout",
            Self::ConnectionReset => "connectionReset",
            Self::ServiceUnavailable => "serviceUnavailable",
            Self::PartialStream => "partialStream",
            Self::TransportError => "transportError",
        }
    }
}

/// Kind of model transport connection boundary observed during an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ModelConnectionEventKind {
    Disconnected,
    Reconnected,
}

impl ModelConnectionEventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::Reconnected => "reconnected",
        }
    }
}

/// Input parameters for admitting a [`ModelConnectionEvent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelConnectionFact {
    pub generation: u32,
    pub incident_id: u32,
    pub kind: ModelConnectionEventKind,
    pub transport: String,
    pub fallback_transport: Option<String>,
    pub retry: u32,
    pub max_retries: u32,
    pub recoverable: bool,
    pub reason_kind: Option<ModelConnectionReasonKind>,
    pub reason: Option<String>,
    pub duration_ms: Option<u64>,
}

/// Canonical model transport disconnection/reconnection boundary emitted during an attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelConnectionEvent {
    pub turn_id: String,
    pub attempt_id: String,
    pub generation: u32,
    #[serde(default)]
    pub incident_id: u32,
    pub kind: ModelConnectionEventKind,
    pub transport: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_transport: Option<String>,
    pub retry: u32,
    pub max_retries: u32,
    pub recoverable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_kind: Option<ModelConnectionReasonKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

/// A member that did not enter the owner's canonical reliable obligation.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ModelMemberError {
    #[error("model member admission cancelled before sending")]
    Cancelled,
    #[error("model member admission is closed")]
    Closed,
    #[error("model member identity is empty")]
    InvalidIdentity,
    #[error("model member was rejected: {0}")]
    Rejected(#[source] Arc<dyn std::error::Error + Send + Sync>),
}

/// Producer events that require acknowledgement before the stream can advance.
#[derive(Debug)]
pub enum ModelMemberObservation {
    Started {
        generation: u32,
        identity: ObservedPartIdentity,
    },
    ContentAvailable {
        generation: u32,
        identity: ObservedPartIdentity,
    },
    Completed {
        generation: u32,
        member_id: String,
        payload: OpaquePayload,
    },
    Connection(ModelConnectionFact),
}

/// Call-scoped admission supplied by the owner of the model invocation.
///
/// After transferring a fact, the future must await its acknowledgement even during cancellation.
pub trait ModelMemberObserver: fmt::Debug + Send + Sync {
    fn admit<'a>(
        &'a self,
        observation: ModelMemberObservation,
        cancellation: Option<&'a CancellationToken>,
    ) -> BoxFuture<'a, Result<(), ModelMemberError>>;
}

#[derive(Debug, Clone)]
pub struct ModelMemberSender {
    observer: Arc<dyn ModelMemberObserver>,
    context_recovery: Option<ModelContextRecovery>,
    call_port: Option<ModelCallPort>,
}

impl ModelMemberSender {
    pub fn new(
        observer: impl ModelMemberObserver + 'static,
        context_recovery: Option<ModelContextRecovery>,
        call_port: Option<ModelCallPort>,
    ) -> Self {
        Self {
            observer: Arc::new(observer),
            context_recovery,
            call_port,
        }
    }

    pub fn context_recovery(&self) -> Option<&ModelContextRecovery> {
        self.context_recovery.as_ref()
    }

    /// The registered settlement capability of this call, independent of content delivery.
    pub fn call_port(&self) -> Option<&ModelCallPort> {
        self.call_port.as_ref()
    }

    pub async fn start(
        &self,
        generation: u32,
        identity: ObservedPartIdentity,
        cancellation: Option<&CancellationToken>,
    ) -> Result<(), ModelMemberError> {
        self.observer
            .admit(
                ModelMemberObservation::Started {
                    generation,
                    identity,
                },
                cancellation,
            )
            .await
    }

    pub async fn content_available(
        &self,
        generation: u32,
        identity: ObservedPartIdentity,
        cancellation: Option<&CancellationToken>,
    ) -> Result<(), ModelMemberError> {
        self.observer
            .admit(
                ModelMemberObservation::ContentAvailable {
                    generation,
                    identity,
                },
                cancellation,
            )
            .await
    }

    pub async fn submit(
        &self,
        generation: u32,
        member_id: String,
        payload: OpaquePayload,
        cancellation: Option<&CancellationToken>,
    ) -> Result<(), ModelMemberError> {
        self.observer
            .admit(
                ModelMemberObservation::Completed {
                    generation,
                    member_id,
                    payload,
                },
                cancellation,
            )
            .await
    }

    pub async fn connection(
        &self,
        fact: ModelConnectionFact,
        cancellation: Option<&CancellationToken>,
    ) -> Result<(), ModelMemberError> {
        self.observer
            .admit(ModelMemberObservation::Connection(fact), cancellation)
            .await
    }
}
