//! Concrete resource branches shared by preparing and published membership.
mod resources;

pub(crate) use resources::NativeResources;

use std::sync::Arc;

use crate::studio::{WorkspaceUsageLease, runtime::acp_business::AcpResources};
use crate::thread_assembler::CloseStorage;
use pl_studio_session::members::{AcpMemberHost, NativeThreadRuntime};
use pl_studio_session::session_state::{NativePreparationHost, PreparedResources};

/// Native member attachments whose physical owners remain in Runtime.
pub(crate) struct NativeHostResources {
    pub(crate) resources: Arc<NativeResources>,
    pub(crate) workspace_usage: Option<WorkspaceUsageLease>,
    pub(crate) close_storage: Option<CloseStorage>,
}

pub(crate) trait NativeHostExt {
    fn host(&self) -> &NativeHostResources;
    fn host_mut(&mut self) -> &mut NativeHostResources;
}
impl NativeHostExt for NativeThreadRuntime {
    fn host(&self) -> &NativeHostResources {
        self.attachment
            .get()
            .expect("Runtime-installed Native member attachment")
    }

    fn host_mut(&mut self) -> &mut NativeHostResources {
        self.attachment
            .get_mut()
            .expect("Runtime-installed Native member attachment")
    }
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

pub(crate) trait AcpHostExt {
    fn host(&self) -> &AcpResources;
    fn host_arc(&self) -> Arc<AcpResources>;
}

impl AcpHostExt for Arc<dyn AcpMemberHost> {
    fn host(&self) -> &AcpResources {
        (self.as_ref() as &dyn std::any::Any)
            .downcast_ref()
            .expect("Runtime-installed ACP member")
    }

    fn host_arc(&self) -> Arc<AcpResources> {
        (self.clone() as Arc<dyn std::any::Any + Send + Sync>)
            .downcast()
            .expect("Runtime-installed ACP member")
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

pub(crate) fn native_preparation_scope(
    scope: &Arc<dyn NativePreparationHost>,
) -> Arc<NativeResources> {
    (scope.clone() as Arc<dyn std::any::Any + Send + Sync>)
        .downcast()
        .expect("Runtime-installed Native preparation scope")
}

pub(crate) trait PreparedResourcesExt {
    fn native_scope(&self) -> Option<Arc<NativeResources>>;
}
impl PreparedResourcesExt for PreparedResources {
    fn native_scope(&self) -> Option<Arc<NativeResources>> {
        self.native().map(native_preparation_scope)
    }
}
