//! Runtime supplies the concrete Native physical preparation resources.
use super::NativeResources;
#[cfg(test)]
use super::{StudioThreadSpec, ThreadAssemblyError};
pub(crate) type ChildFactory = pl_studio_session::child_factory::ChildFactory<NativeResources>;
pub type ChildThreadRequest = pl_studio_session::child_factory::ChildThreadRequest<NativeResources>;
pub use pl_studio_session::child_factory::StudioChildFactory;
pub(crate) use pl_studio_session::session_state::ChildReservation;
#[cfg(test)]
pub(crate) use pl_studio_session::session_state::PreparingChild;
#[cfg(test)]
use pl_tool::collaboration::thread::WorkspaceRelease;
use std::sync::Arc;

impl super::SessionRuntime {
    pub(crate) fn child_factory(
        &self,
        context: &pl_tool::collaboration::control::AgentCallContext,
    ) -> Result<ChildFactory, pl_studio_session::ThreadAssemblyError> {
        self.0.child_factory(context)
    }

    pub(crate) fn reserve_child(
        &self,
        context: &pl_tool::collaboration::control::AgentCallContext,
    ) -> Result<(ChildFactory, ChildReservation), pl_studio_session::ThreadAssemblyError> {
        self.0
            .reserve_child(context, || Arc::new(NativeResources::default()))
    }
}

#[cfg(test)]
#[derive(Debug)]
pub(crate) struct TestChildFactory;

#[cfg(test)]
impl pl_studio_session::child_factory::StudioChildFactory<NativeResources> for TestChildFactory {
    type Admission = ();

    async fn admit(
        &self,
        _profile_id: &str,
        _delegation: crate::DelegationSettings,
        _selection: Option<crate::NewThreadModelRoute>,
    ) -> Result<(), ThreadAssemblyError> {
        Err(ThreadAssemblyError::Closed)
    }

    async fn prepare(
        &self,
        _request: ChildThreadRequest,
        _admission: Self::Admission,
    ) -> Result<StudioThreadSpec, ThreadAssemblyError> {
        Err(ThreadAssemblyError::Closed)
    }

    async fn discard_unpublished(
        &self,
        _id: &str,
        _usage: Option<&super::WorkspaceUsageLease>,
        _disposition: WorkspaceRelease,
    ) -> Result<(), ThreadAssemblyError> {
        Ok(())
    }
}

#[cfg(test)]
impl super::SessionAssignment {
    pub(crate) fn child_factory(factory: impl StudioChildFactory<NativeResources>) -> Self {
        Self::ChildFactory(ChildFactory::new(factory))
    }
}
