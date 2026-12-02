//! Shared model requests, results and endpoint contracts.
#[doc(hidden)]
pub mod __error_record;
pub mod attachment_delivery;
pub mod completion;
pub mod config;
pub mod context;
mod headers;
mod member;
pub mod model;
mod prompt;
pub mod usage;
pub use headers::{ApiKeyHeaderScheme, headers, headers_with_scheme};
pub use member::ModelMemberState;
pub use pl_protocol::{PureError, Result};
pub use prompt::PromptPrefixChangedReason;

pub use pl_protocol::credential as authorization;

pub mod transport;

mod protocol_id;
pub use protocol_id::{InvalidProtocolId, ProtocolId};
