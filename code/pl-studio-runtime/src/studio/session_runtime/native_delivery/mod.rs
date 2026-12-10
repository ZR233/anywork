//! Native execution's single retained effect consumer and durable close lifecycle.
//!
//! Every attached Native member owns its task; subscribers only borrow the display feed.
//! The retained batch includes History admission, terminal obligations and RunCapture;
//! a display failure cannot revoke an already admitted terminal obligation.
mod directory;
mod live_owner;
mod registry;
mod reports;
mod slot;
mod worker;

pub(in crate::studio) use live_owner::RetainedProjection;
pub(in crate::studio) use registry::{ConversationSource, ObservationServices, ThreadObservations};
pub(crate) use registry::{Observation, WeakNativeDelivery};
