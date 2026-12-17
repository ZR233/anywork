//! Multi-module job routing, quota governance, and audit engine.

pub mod audit;
pub mod compat;
pub mod config;
pub mod engine;
pub mod error;
pub mod metrics;
pub mod model;
pub mod quota;
pub mod registry;
pub mod routing;

pub use engine::dispatcher::DispatchEngine;
pub use error::DispatchError;
pub use model::job::{JobRequest, Priority};
pub use model::policy::{FallbackMode, QuotaRule, RoutingPolicy};
pub use model::worker::{WorkerNode, WorkerSpec, WorkerState};
