//! Runtime registration and native delivery's product/terminal assembly.
mod directory;
mod ports;
mod registry;

pub(in crate::studio) use registry::{ConversationSource, ObservationServices, ThreadObservations};
pub(crate) use registry::{Observation, WeakNativeDelivery};
