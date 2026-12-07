//! Statistics-only FRB entrance, typed DTOs, immutable scopes, and bridge-owned lifecycle.

pub mod agent;
pub mod costs;
pub mod feed;
pub mod types;

mod convert;

pub(in crate::api::studio) use convert::{agent_key, bridge_agent_key};
