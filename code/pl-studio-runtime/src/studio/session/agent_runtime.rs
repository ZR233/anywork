//! Concrete resource branches shared by preparing and published membership.
mod resources;

pub(crate) use resources::NativeResources;

use std::sync::Arc;

use crate::studio::runtime::acp_business::AcpResources;
use pl_studio_session::members::{AcpMemberHost, SessionBackends};
use pl_studio_session::session_state::NativePreparationHost;

/// Strongly-typed backend pair for Studio sessions (`Session -> Agent -> Thread -> Ctx`).
/// Eliminates all runtime `Any::downcast` between `pl-studio-session` and `pl-studio-runtime`.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct StudioBackends;

impl SessionBackends for StudioBackends {
    type NativeCtx = NativeResources;
    type AcpThread = AcpResources;
}

impl AcpMemberHost for AcpResources {
    fn cancel(&self) {
        AcpResources::cancel(self);
    }

    fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    fn instance(&self) -> u64 {
        self.instance
    }

    fn has_session(&self) -> bool {
        self.session().is_ok()
    }

    fn has_preparation_obligations(&self) -> bool {
        self.has_obligations()
    }

    fn close_member(
        self: Arc<Self>,
        purpose: pl_studio_storage::ClosePurpose,
        wait: pl_studio_session::shutdown::CloseWait,
    ) -> futures::future::BoxFuture<'static, Result<(), pl_studio_session::ThreadAssemblyError>>
    {
        use pl_studio_session::shutdown::CloseWait;
        Box::pin(async move {
            let outcome = match wait {
                CloseWait::Bounded => self.close_with_purpose(purpose).await,
                CloseWait::Join => self.join_close(purpose).await,
            };
            outcome.require_complete()
        })
    }
}

impl NativePreparationHost for NativeResources {
    fn has_obligations(&self) -> bool {
        NativeResources::has_obligations(self)
    }

    fn cancel_tool_producers(&self) {
        NativeResources::cancel_tool_producers(self)
    }
}
