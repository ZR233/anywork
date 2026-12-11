//! Exact Native child preparation and physical release capability for a generation.
use crate::{
    ThreadAssemblyError,
    native_assembly::StudioThreadSpec,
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
#[derive(Debug, Clone)]
pub struct ChildThreadRequest {
    pub workspace_owner: WorkspacePreparationOwner,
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

/// Resolves configuration, creation permissions, limits and physical resources for one child.
pub trait StudioChildFactory: Send + Sync + std::fmt::Debug + 'static {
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
        request: ChildThreadRequest,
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

pub type ErasedAdmission<'a> = Box<
    dyn FnOnce(ChildThreadRequest) -> BoxFuture<'a, Result<StudioThreadSpec, ThreadAssemblyError>>
        + Send
        + 'a,
>;

trait ErasedFactory: Send + Sync + std::fmt::Debug {
    fn admit<'a>(
        &'a self,
        profile_id: String,
        delegation: pl_studio_protocol::DelegationSettings,
        selection: Option<pl_studio_protocol::NewThreadModelRoute>,
    ) -> BoxFuture<'a, Result<ErasedAdmission<'a>, ThreadAssemblyError>>;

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
impl<T: StudioChildFactory> ErasedFactory for T {
    fn admit<'a>(
        &'a self,
        profile_id: String,
        delegation: pl_studio_protocol::DelegationSettings,
        selection: Option<pl_studio_protocol::NewThreadModelRoute>,
    ) -> BoxFuture<'a, Result<ErasedAdmission<'a>, ThreadAssemblyError>> {
        Box::pin(async move {
            let admission =
                StudioChildFactory::admit(self, &profile_id, delegation, selection).await?;
            Ok(Box::new(move |request| {
                let future: BoxFuture<'a, Result<StudioThreadSpec, ThreadAssemblyError>> =
                    Box::pin(StudioChildFactory::prepare(self, request, admission));
                future
            }) as ErasedAdmission<'a>)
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

#[derive(Debug, Clone)]
pub struct ChildFactory(Arc<dyn ErasedFactory>);
impl ChildFactory {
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
    pub fn new(factory: impl StudioChildFactory) -> Self {
        Self(Arc::new(factory))
    }

    pub async fn admit(
        &self,
        profile_id: &str,
        delegation: pl_studio_protocol::DelegationSettings,
        selection: Option<pl_studio_protocol::NewThreadModelRoute>,
    ) -> Result<ErasedAdmission<'_>, ThreadAssemblyError> {
        self.0
            .admit(profile_id.to_owned(), delegation, selection)
            .await
    }
}

impl ChildFactory {
    /// Transfers only the physical release action to the retained unpublished owner.
    pub fn unpublished(
        &self,
        parent: String,
        workspace: WorkspacePreparationOwner,
    ) -> UnpublishedChild {
        let factory = self.clone();
        UnpublishedChild::new(parent, workspace, move |id, usage, disposition| {
            let factory = factory.clone();
            Box::pin(async move { factory.discard_unpublished(id, usage, disposition).await })
        })
    }
}
