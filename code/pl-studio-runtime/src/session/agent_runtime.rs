//! Concrete resource branches shared by preparing and published membership.
mod resources;

pub(crate) use resources::NativeResources;

use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) enum PreparedResources {
    Native(Arc<NativeResources>),
    Acp(Arc<crate::studio::runtime::acp_business::AcpResources>),
}

impl PreparedResources {
    pub(crate) fn require_native(
        &self,
    ) -> Result<&Arc<NativeResources>, crate::thread_assembler::ThreadAssemblyError> {
        self.native().ok_or(
            crate::thread_assembler::ThreadAssemblyError::UnsupportedBackend {
                backend: crate::AgentBackendKind::Acp,
            },
        )
    }

    pub(crate) fn native(&self) -> Option<&Arc<NativeResources>> {
        match self {
            Self::Native(native) => Some(native),
            Self::Acp(_) => None,
        }
    }

    pub(crate) fn has_obligations(&self) -> bool {
        match self {
            Self::Native(native) => native.has_obligations(),
            Self::Acp(acp) => acp.has_obligations(),
        }
    }

    pub(crate) fn cancel(&self) {
        match self {
            Self::Native(native) => native.cancel_tool_producers(),
            Self::Acp(acp) => acp.cancel(),
        }
    }
}

use crate::studio::{WorkspaceUsageLease, runtime::acp_business::AcpResources};
use crate::thread_assembler::CloseStorage;
use pl_studio_session::members::{AcpMemberHost, NativeThreadRuntime};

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
