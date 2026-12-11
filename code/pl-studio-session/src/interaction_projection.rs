//! Shared opaque decoding and replay of the product interaction state machine.
use any_agent::context::OpaquePayload;
use pl_studio_protocol::{InteractionCommand, InteractionRequest, InteractionTransitionError};

pub enum DecodeError {
    Unsupported { format: String, version: u32 },
    Json(serde_json::Error),
}

pub fn require_format(payload: &OpaquePayload, expected: &str) -> Result<(), DecodeError> {
    if payload.format() != expected || payload.version() != 1 {
        return Err(DecodeError::Unsupported {
            format: payload.format().into(),
            version: payload.version(),
        });
    }
    Ok(())
}

pub fn decode<T: serde::de::DeserializeOwned>(
    payload: &OpaquePayload,
    expected: &str,
) -> Result<T, DecodeError> {
    require_format(payload, expected)?;
    serde_json::from_str(payload.content()).map_err(DecodeError::Json)
}

pub enum ReplayError {
    Transition(InteractionTransitionError),
    Revision,
}

pub fn replay(
    mut projected: InteractionRequest,
    command: Option<InteractionCommand>,
    revision: u64,
    updated_at: i64,
) -> Result<InteractionRequest, ReplayError> {
    projected.revision = 1;
    if let Some(command) = command {
        let decision = projected.decide(command).map_err(ReplayError::Transition)?;
        projected.apply(decision, updated_at);
    }
    if projected.revision != revision {
        return Err(ReplayError::Revision);
    }
    Ok(projected)
}
