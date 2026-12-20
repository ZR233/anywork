//! Exact Native child preparation and physical release capability for a generation.
use crate::{
    ThreadAssemblyError,
    native_assembly::StudioThreadSpec,
    session_state::NativePreparationHost,
    unpublished_child::UnpublishedChild,
    workspace_preparation::{WorkspacePreparationOwner, WorkspaceUsageLease},
};
use futures::future::BoxFuture;
use pl_tool::collaboration::thread::WorkspaceRelease;
use std::{future::Future, sync::Arc};

/// Fresh allowance for each child Turn, including explicit continuation after a step limit.
pub const CHILD_MODEL_STEP_LIMIT: any_agent::thread::ModelStepLimit =
    any_agent::thread::ModelStepLimit::Limited(
        std::num::NonZeroU32::new(256).expect("positive child step limit"),
    );

/// Facts passed to the product factory; caller identity is supplied by core, not model arguments.
#[derive(Debug)]
pub struct ChildThreadRequest<N: NativePreparationHost> {
    pub workspace_owner: WorkspacePreparationOwner<N>,
    pub id: String,
    pub cancellation: tokio_util::sync::CancellationToken,
    pub caller: String,
    pub call_id: String,
    pub profile_id: String,
    pub model_selection: Option<pl_studio_protocol::NewThreadModelRoute>,
    pub delegation: pl_studio_protocol::DelegationSettings,
    pub task_summary: pl_tool::collaboration::thread::AgentTaskSummary,
    pub writable_paths: Option<Vec<String>>,
    pub review_target_agent_id: Option<String>,
    pub review_feedback: Option<pl_tool::collaboration::thread::ReviewFeedback>,
    pub review_target: Option<pl_protocol::AgentReviewTargetSnapshot>,
    pub review_workspace: Option<pl_protocol::AgentWorkspaceAssignmentSnapshot>,
    pub metadata: any_agent::context::OpaquePayload,
}

impl<N: NativePreparationHost> Clone for ChildThreadRequest<N> {
    fn clone(&self) -> Self {
        Self {
            workspace_owner: self.workspace_owner.clone(),
            id: self.id.clone(),
            cancellation: self.cancellation.clone(),
            caller: self.caller.clone(),
            call_id: self.call_id.clone(),
            profile_id: self.profile_id.clone(),
            model_selection: self.model_selection.clone(),
            delegation: self.delegation,
            task_summary: self.task_summary.clone(),
            writable_paths: self.writable_paths.clone(),
            review_target_agent_id: self.review_target_agent_id.clone(),
            review_feedback: self.review_feedback.clone(),
            review_target: self.review_target.clone(),
            review_workspace: self.review_workspace.clone(),
            metadata: self.metadata.clone(),
        }
    }
}

/// Resolves configuration, creation permissions, limits and physical resources for one child.
pub trait StudioChildFactory<N: NativePreparationHost>:
    Send + Sync + std::fmt::Debug + 'static
{
    type Admission: Send;

    /// Resolves and validates one immutable Profile snapshot before core reserves an identity.
    fn admit(
        &self,
        profile_id: &str,
        delegation: pl_studio_protocol::DelegationSettings,
        selection: Option<pl_studio_protocol::NewThreadModelRoute>,
    ) -> impl Future<Output = Result<Self::Admission, ThreadAssemblyError>> + Send;

    /// Must reject unauthorized profiles and exceeded product limits before allocating resources.
    /// The factory owns unpublished resources and must honor cancellation during preparation.
    fn prepare(
        &self,
        request: ChildThreadRequest<N>,
        admission: Self::Admission,
    ) -> impl Future<Output = Result<StudioThreadSpec, ThreadAssemblyError>> + Send;

    /// Finishes published physical resources after the Thread and observation barrier close.
    /// Implementations must preserve resources by default and retain failed cleanup for retry.
    ///
    /// # Errors
    /// Returns the actual product resource shutdown error without dropping its owner.
    fn close_published(
        &self,
        _id: &str,
        _disposition: WorkspaceRelease,
    ) -> impl Future<Output = Result<(), ThreadAssemblyError>> + Send {
        async { Ok(()) }
    }

    /// Idempotently releases resources allocated under this trusted identity before publication.
    /// Missing resources are already released; failures must retain the factory's resource owner.
    fn discard_unpublished(
        &self,
        id: &str,
        usage: Option<&WorkspaceUsageLease>,
        disposition: WorkspaceRelease,
    ) -> impl Future<Output = Result<(), ThreadAssemblyError>> + Send;
}

pub type ErasedAdmission<'a, N> = Box<
    dyn FnOnce(
            ChildThreadRequest<N>,
        ) -> BoxFuture<'a, Result<StudioThreadSpec, ThreadAssemblyError>>
        + Send
        + 'a,
>;

trait ErasedFactory<N: NativePreparationHost>: Send + Sync + std::fmt::Debug {
    fn admit<'a>(
        &'a self,
        profile_id: String,
        delegation: pl_studio_protocol::DelegationSettings,
        selection: Option<pl_studio_protocol::NewThreadModelRoute>,
    ) -> BoxFuture<'a, Result<ErasedAdmission<'a, N>, ThreadAssemblyError>>;

    fn close_published<'a>(
        &'a self,
        id: &'a str,
        disposition: WorkspaceRelease,
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>>;

    fn discard_unpublished<'a>(
        &'a self,
        id: &'a str,
        usage: Option<&'a WorkspaceUsageLease>,
        disposition: WorkspaceRelease,
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>>;
}
impl<N: NativePreparationHost, T: StudioChildFactory<N>> ErasedFactory<N> for T {
    fn admit<'a>(
        &'a self,
        profile_id: String,
        delegation: pl_studio_protocol::DelegationSettings,
        selection: Option<pl_studio_protocol::NewThreadModelRoute>,
    ) -> BoxFuture<'a, Result<ErasedAdmission<'a, N>, ThreadAssemblyError>> {
        Box::pin(async move {
            let admission =
                StudioChildFactory::admit(self, &profile_id, delegation, selection).await?;
            Ok(Box::new(move |request| {
                let future: BoxFuture<'a, Result<StudioThreadSpec, ThreadAssemblyError>> =
                    Box::pin(StudioChildFactory::prepare(self, request, admission));
                future
            }) as ErasedAdmission<'a, N>)
        })
    }

    fn close_published<'a>(
        &'a self,
        id: &'a str,
        disposition: WorkspaceRelease,
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>> {
        Box::pin(StudioChildFactory::close_published(self, id, disposition))
    }

    fn discard_unpublished<'a>(
        &'a self,
        id: &'a str,
        usage: Option<&'a WorkspaceUsageLease>,
        disposition: WorkspaceRelease,
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>> {
        Box::pin(StudioChildFactory::discard_unpublished(
            self,
            id,
            usage,
            disposition,
        ))
    }
}

#[derive(Debug)]
pub struct ChildFactory<N: NativePreparationHost>(Arc<dyn ErasedFactory<N>>);

impl<N: NativePreparationHost> Clone for ChildFactory<N> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<N: NativePreparationHost> ChildFactory<N> {
    pub async fn close_published(
        &self,
        id: &str,
        disposition: WorkspaceRelease,
    ) -> Result<(), ThreadAssemblyError> {
        self.0.close_published(id, disposition).await
    }

    pub async fn discard_unpublished(
        &self,
        id: &str,
        usage: Option<&WorkspaceUsageLease>,
        disposition: WorkspaceRelease,
    ) -> Result<(), ThreadAssemblyError> {
        self.0.discard_unpublished(id, usage, disposition).await
    }
    pub fn new(factory: impl StudioChildFactory<N>) -> Self {
        Self(Arc::new(factory))
    }

    pub async fn admit(
        &self,
        profile_id: &str,
        delegation: pl_studio_protocol::DelegationSettings,
        selection: Option<pl_studio_protocol::NewThreadModelRoute>,
    ) -> Result<ErasedAdmission<'_, N>, ThreadAssemblyError> {
        self.0
            .admit(profile_id.to_owned(), delegation, selection)
            .await
    }

    /// Transfers only the physical release action to the retained unpublished owner.
    pub fn unpublished(
        &self,
        parent: String,
        workspace: WorkspacePreparationOwner<N>,
    ) -> UnpublishedChild<N> {
        let factory = self.clone();
        UnpublishedChild::new(parent, workspace, move |id, usage, disposition| {
            let factory = factory.clone();
            Box::pin(async move { factory.discard_unpublished(id, usage, disposition).await })
        })
    }
}
