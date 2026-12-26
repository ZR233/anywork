//! Ordered, declarative wire faults for the shared loopback fixture.
//!
//! Scenarios provide requests and wire replies. The consumer owns classification,
//! retry, accounting, and user-visible recovery.

mod http;
mod scenario;

pub use http::RawHttpReply;
pub use scenario::Scenario;
