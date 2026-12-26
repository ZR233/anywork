//! Gemini and Vertex AI JSON data shared by clients and loopback peers.
//!
//! Endpoint selection, application policy, stream accumulation, and request
//! matching belong to the consumers of these types.

pub mod catalog;
pub mod content;
pub mod error;
pub mod request;
pub mod response;

pub const MODEL_COLLECTION: &str = "models";
pub const VERTEX_PUBLISHER: &str = "publishers/google";
pub const STREAM_GENERATE_CONTENT: &str = "streamGenerateContent";
pub const SSE_QUERY: &str = "alt=sse";
