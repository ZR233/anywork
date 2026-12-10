//! Codec for the durable explicit child close marker.
use any_agent::{context::OpaquePayload, thread::ThreadSnapshot};
use anyhow::{Result, ensure};

pub const EXTENSION: &str = "studio.agent-close";
const FORMAT: &str = "pl.studio.agent-close";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ExplicitClose {}

/// Missing records, including old Closed checkpoints, carry no provable explicit-close intent.
/// Unknown formats and malformed records are errors, never an inferred open or closed state.
pub fn is_explicitly_closed(snapshot: &ThreadSnapshot) -> Result<bool> {
    let Some(record) = snapshot.extensions.get(EXTENSION) else {
        return Ok(false);
    };
    ensure!(
        record.payload.format() == FORMAT && record.payload.version() == 1,
        "unsupported explicit child close encoding"
    );
    serde_json::from_str::<ExplicitClose>(record.payload.content())?;
    Ok(true)
}

pub fn encode() -> Result<OpaquePayload> {
    Ok(OpaquePayload::new(
        FORMAT,
        1,
        serde_json::to_string(&ExplicitClose {})?,
    )?)
}
