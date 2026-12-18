//! Workspace policy over one immutable executor and target root.
mod deferred;
mod directory;
pub use deferred::DeferredWorkspaceFile;
mod download;
mod patch;
pub(super) use patch::WorkspacePatchError;
mod policy;
use super::*;
use crate::workspace::{WorkspaceInstructionDocument, WorkspaceInstructions};
pub use directory::WorkspaceDirectoryReader;
pub use download::WorkspaceDownloadError;
use pl_protocol::Result;
use pl_remote_helper::{ExecutionError, Executor, TargetPath};
use std::path::PathBuf;

#[derive(Debug, Clone, thiserror::Error)]
pub enum WorkspaceFileError {
    #[error(transparent)]
    Execution(#[from] ExecutionError),
    /// An attempted removal can have changed its target even when its final reply is lost.
    #[error("removal result is unconfirmed: {0}")]
    Removal(#[source] ExecutionError),
    #[error("{0}")]
    Policy(String),
}
impl WorkspaceFileError {
    pub fn is_not_found(&self) -> bool {
        match self {
            Self::Execution(ExecutionError::TargetIo(error)) => {
                error.kind == pl_remote_helper::IoErrorKind::NotFound
            }
            Self::Execution(ExecutionError::Io { source, .. }) => {
                source.kind() == std::io::ErrorKind::NotFound
            }
            _ => false,
        }
    }
}
pub(crate) fn file_error(error: impl std::fmt::Display) -> pl_protocol::PureError {
    tool_error("file", error)
}

fn is_already_exists(error: &ExecutionError) -> bool {
    match error {
        ExecutionError::TargetIo(error) => {
            error.kind == pl_remote_helper::IoErrorKind::AlreadyExists
        }
        ExecutionError::Io { source, .. } => source.kind() == std::io::ErrorKind::AlreadyExists,
        _ => false,
    }
}

#[derive(Debug, Clone)]
pub struct ExecutorWorkspaceFileBackend {
    executor: Executor,
    root: TargetPath,
    allow_workspace_escape: bool,
    workspace: Option<ToolWorkspace>,
}
impl ExecutorWorkspaceFileBackend {
    /// Binds an already canonical target root selected by the host.
    pub fn new(executor: Executor, root: &str) -> std::result::Result<Self, WorkspaceFileError> {
        Ok(Self {
            root: executor.path(root)?,
            executor,
            allow_workspace_escape: false,
            workspace: None,
        })
    }
    pub(crate) fn from_binding(executor: Executor, root: TargetPath) -> Self {
        Self {
            executor,
            root,
            allow_workspace_escape: false,
            workspace: None,
        }
    }
    pub async fn local(root: PathBuf, allow_workspace_escape: bool) -> Result<Self> {
        let executor = Executor::local().map_err(file_error)?;
        let path = executor
            .path(
                root.to_str()
                    .ok_or_else(|| file_error("workspace path is not UTF-8"))?,
            )
            .map_err(file_error)?;
        let root = executor
            .fs()
            .canonicalize(&path)
            .await
            .map_err(file_error)?;
        let mut backend = Self::new(executor, root.as_str()).map_err(file_error)?;
        backend.allow_workspace_escape = allow_workspace_escape;
        Ok(backend)
    }
    pub async fn confined(workspace: ToolWorkspace) -> Result<Self> {
        Ok(Self::local(workspace.root().to_owned(), false)
            .await?
            .with_workspace(workspace))
    }
    pub fn with_workspace(mut self, workspace: ToolWorkspace) -> Self {
        self.workspace = Some(workspace);
        self
    }
    pub fn binding(&self) -> crate::command::WorkspaceExecutionBinding {
        crate::command::WorkspaceExecutionBinding::from_target(
            self.executor.clone(),
            self.root.clone(),
        )
    }
    pub fn executor(&self) -> &Executor {
        &self.executor
    }
    pub fn canonical_path(&self) -> &str {
        self.root.as_str()
    }
    pub(crate) fn binding_identity(&self) -> String {
        format!("executor:{:?}:{}", self.executor.id(), self.root.as_str())
    }
    pub fn is_same_binding(&self, other: &Self) -> bool {
        self.executor.id() == other.executor.id() && self.root == other.root
    }
    pub(crate) fn path_request(
        &self,
        path: String,
        cwd: Option<String>,
    ) -> std::result::Result<TargetPath, WorkspaceFileError> {
        let base = self.executor.join_path(
            &self.root,
            cwd.as_deref().filter(|s| !s.is_empty()).unwrap_or("."),
        )?;
        Ok(self.executor.join_path(&base, &path)?)
    }
    pub(crate) fn display_path(&self, path: &TargetPath) -> String {
        let path = self
            .executor
            .relative_path(&self.root, path)
            .ok()
            .flatten()
            .unwrap_or_else(|| path.as_str().into());
        if self.executor.target_info().os == "windows" {
            path.replace('\\', "/")
        } else {
            path
        }
    }
    async fn notify_changed(&self, path: &TargetPath) {
        if let Some(runtime) = self.workspace.as_ref().and_then(ToolWorkspace::lsp_runtime) {
            runtime
                .notify_executor_file_changed(&self.executor, path)
                .await;
        }
    }
    async fn notify_deleted(&self, path: &TargetPath) {
        if let Some(runtime) = self.workspace.as_ref().and_then(ToolWorkspace::lsp_runtime) {
            runtime
                .notify_executor_file_deleted(&self.executor, path)
                .await;
        }
    }
    /// Resolves a tool locator on its target under the same invocation policy as file reads.
    pub async fn resolve_query_path(
        &self,
        path: &str,
        require_file: bool,
    ) -> std::result::Result<TargetPath, WorkspaceFileError> {
        let target = self
            .bound(self.path_request(path.into(), None)?, true)
            .await?;
        if require_file
            && !self
                .executor
                .fs()
                .metadata(&target)
                .await?
                .is_some_and(|metadata| metadata.is_file)
        {
            return Err(WorkspaceFileError::Policy(
                "query path is not an existing regular file".into(),
            ));
        }
        Ok(target)
    }
    /// Resolves a confined write destination and enforces its frozen workspace write scope.
    pub async fn resolve_write_path(
        &self,
        path: &str,
    ) -> std::result::Result<TargetPath, WorkspaceFileError> {
        let target = self.resolve_query_path(path, false).await?;
        self.ensure_writable(&target)
            .await
            .map_err(|error| WorkspaceFileError::Policy(error.to_string()))?;
        Ok(target)
    }
    pub async fn inspect_path(
        &self,
        path: String,
        cwd: Option<String>,
    ) -> std::result::Result<Option<WorkspaceFileStat>, WorkspaceFileError> {
        let path = self.bound(self.path_request(path, cwd)?, true).await?;
        Ok(self
            .executor
            .fs()
            .metadata(&path)
            .await?
            .map(|stat| WorkspaceFileStat {
                path: self.display_path(&path),
                is_file: stat.is_file,
                is_dir: stat.is_dir,
                len: stat.is_file.then_some(stat.len),
                readonly: Some(stat.readonly),
                modified_at: stat.modified_at,
            }))
    }
    pub async fn create_directory(&self, path: String, cwd: Option<String>) -> Result<()> {
        let path = self
            .bound(self.path_request(path, cwd).map_err(file_error)?, true)
            .await
            .map_err(file_error)?;
        self.ensure_writable(&path).await?;
        self.ensure_dir_within_root(&path).await
    }
    pub async fn write_bytes_atomic(
        &self,
        path: String,
        cwd: Option<String>,
        body: &[u8],
    ) -> Result<()> {
        let path = self.path_request(path, cwd).map_err(file_error)?;
        self.copy_file_from(
            path.as_str(),
            crate::workspace::WriteMode::Overwrite,
            body.len() as u64,
            &mut &*body,
        )
        .await
        .map(|_| ())
    }
    pub async fn remove_path(
        &self,
        path: String,
        cwd: Option<String>,
        recursive: bool,
    ) -> std::result::Result<(), WorkspaceFileError> {
        let path = self.bound(self.path_request(path, cwd)?, false).await?;
        self.ensure_writable(&path)
            .await
            .map_err(|error| WorkspaceFileError::Policy(error.to_string()))?;
        if self.executor.fs().symlink_metadata(&path).await?.is_none() {
            return Ok(());
        }
        self.executor
            .fs()
            .remove(&path, recursive)
            .await
            .map_err(WorkspaceFileError::Removal)?;
        self.notify_deleted(&path).await;
        Ok(())
    }
    pub async fn rename_path(
        &self,
        source: String,
        target: String,
        cwd: Option<String>,
        collision: PathCollision,
    ) -> Result<()> {
        let source = self
            .bound(
                self.path_request(source, cwd.clone()).map_err(file_error)?,
                false,
            )
            .await
            .map_err(file_error)?;
        let target = self
            .bound(self.path_request(target, cwd).map_err(file_error)?, false)
            .await
            .map_err(file_error)?;
        self.ensure_writable(&source).await?;
        self.ensure_writable(&target).await?;
        self.create_parent(&target).await?;
        self.executor
            .fs()
            .rename(&source, &target, target_collision(collision))
            .await
            .map_err(file_error)?;
        self.notify_deleted(&source).await;
        self.notify_changed(&target).await;
        Ok(())
    }
    async fn create_parent(&self, target: &TargetPath) -> Result<()> {
        if let Some(parent) = self.executor.parent_path(target).map_err(file_error)? {
            self.ensure_dir_within_root(&parent).await?;
        }
        Ok(())
    }

    /// Creates directories below `self.root` one component at a time using non-recursive `mkdir`,
    /// so creating a relative subdirectory (such as `.anywork/sessions/...`) can never recreate a
    /// deleted workspace/worktree root directory even under a concurrent `remove_dir_all`.
    async fn ensure_dir_within_root(&self, dir: &TargetPath) -> Result<()> {
        let Ok(Some(relative)) = self.executor.relative_path(&self.root, dir) else {
            return self
                .executor
                .fs()
                .create_dir(dir, true)
                .await
                .map_err(file_error);
        };
        let segments: Vec<&str> = relative
            .split(['/', '\\'])
            .filter(|segment| !segment.is_empty() && *segment != ".")
            .collect();
        if segments.is_empty() {
            let exists = self
                .executor
                .fs()
                .metadata(&self.root)
                .await
                .map_err(file_error)?
                .is_some_and(|stat| stat.is_dir);
            if !exists {
                return Err(file_error(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "workspace directory does not exist",
                )));
            }
            return Ok(());
        }
        let mut current = self.root.clone();
        for segment in segments {
            current = self
                .executor
                .join_path(&current, segment)
                .map_err(file_error)?;
            match self.executor.fs().create_dir(&current, false).await {
                Ok(()) => {}
                Err(error) if is_already_exists(&error) => {
                    let is_dir = self
                        .executor
                        .fs()
                        .metadata(&current)
                        .await
                        .map_err(file_error)?
                        .is_some_and(|stat| stat.is_dir);
                    if !is_dir {
                        return Err(file_error(error));
                    }
                }
                Err(error) => return Err(file_error(error)),
            }
        }
        Ok(())
    }
    pub async fn copy_path(
        &self,
        source: String,
        target: String,
        cwd: Option<String>,
        recursive: bool,
        collision: PathCollision,
    ) -> Result<()> {
        let source = self
            .bound(
                self.path_request(source, cwd.clone()).map_err(file_error)?,
                true,
            )
            .await
            .map_err(file_error)?;
        let target = self
            .bound(self.path_request(target, cwd).map_err(file_error)?, true)
            .await
            .map_err(file_error)?;
        self.ensure_writable(&target).await?;
        self.create_parent(&target).await?;
        self.executor
            .fs()
            .copy_path(&source, &target, recursive, target_collision(collision))
            .await
            .map_err(file_error)?;
        self.notify_changed(&target).await;
        Ok(())
    }
}

impl WorkspaceFileBackend for ExecutorWorkspaceFileBackend {
    async fn defer_file(&self, path: &str) -> Result<DeferredWorkspaceFile> {
        self.freeze_deferred_file(path).await.map_err(file_error)
    }
    async fn apply_patch(
        &self,
        cwd: String,
        patch: &str,
    ) -> std::result::Result<pl_patch::PatchReport, pl_patch::PatchFailure> {
        let result = self
            .execute_patch(
                cwd,
                patch,
                &tokio_util::sync::CancellationToken::new(),
                None,
                None,
            )
            .await;
        result.map_err(|error| match error {
            WorkspacePatchError::Patch(failure) => failure,
            WorkspacePatchError::Target(_) => unreachable!("patch used no execution lease"),
        })
    }
    fn for_grant(&self, grant: &any_agent::tool::execution_policy::ExecutionGrant) -> Option<Self> {
        if !grant.contains(crate::approval::HOST_WORKSPACE_ACCESS)
            || !self
                .workspace
                .as_ref()
                .is_some_and(|w| w.workspace().boundary().allows_host_paths())
        {
            return None;
        }
        let mut backend = self.clone();
        backend.allow_workspace_escape = true;
        Some(backend)
    }
    async fn default_cwd(&self) -> Result<String> {
        Ok(".".into())
    }
    async fn local_file_path(&self, request: WorkspaceFileStatRequest) -> Result<Option<String>> {
        if !self.executor.is_local() {
            return Ok(None);
        }
        let path = self
            .bound(
                self.path_request(request.path, request.cwd)
                    .map_err(file_error)?,
                true,
            )
            .await
            .map_err(file_error)?;
        self.executor
            .fs()
            .canonicalize(&path)
            .await
            .map(|path| Some(path.as_str().into()))
            .map_err(file_error)
    }
    async fn stat_optional(
        &self,
        request: WorkspaceFileStatRequest,
    ) -> Result<Option<WorkspaceFileStat>> {
        self.inspect_path(request.path, request.cwd)
            .await
            .map_err(file_error)
    }
    async fn read_text(&self, request: WorkspaceFileReadRequest) -> Result<String> {
        let path = self
            .path_request(request.path, request.cwd)
            .map_err(file_error)?;
        let mut bytes = Vec::new();
        self.copy_file_to(path.as_str(), &mut bytes)
            .await
            .map_err(file_error)?;
        String::from_utf8(bytes).map_err(file_error)
    }
    async fn read_bytes(&self, request: WorkspaceFileReadBytesRequest) -> Result<Vec<u8>> {
        let path = self
            .path_request(request.path, request.cwd)
            .map_err(file_error)?;
        let mut bytes = Vec::new();
        let copied = match request.max_bytes {
            Some(limit) => {
                self.copy_capture_bounded(path.as_str(), &mut bytes, limit as u64)
                    .await
            }
            None => self.copy_file_to(path.as_str(), &mut bytes).await,
        };
        copied.map_err(file_error)?;
        Ok(bytes)
    }
    async fn write_text(&self, request: WorkspaceFileWriteRequest) -> Result<()> {
        let path = self
            .path_request(request.path, request.cwd)
            .map_err(file_error)?;
        self.copy_file_from(
            path.as_str(),
            request.mode,
            request.content.len() as u64,
            &mut request.content.as_bytes(),
        )
        .await
        .map(|_| ())
    }
    async fn remove_file(&self, request: WorkspaceFileRemoveRequest) -> Result<()> {
        let stat = self
            .stat(WorkspaceFileStatRequest {
                path: request.path.clone(),
                cwd: request.cwd.clone(),
            })
            .await?;
        if !stat.is_file {
            return Err(file_error("cannot delete: path is not a file"));
        }
        self.remove_path(request.path, request.cwd, false)
            .await
            .map_err(file_error)
    }
    async fn create_directory(&self, path: String, cwd: Option<String>) -> Result<()> {
        self.create_directory(path, cwd).await
    }
}

/// Select and decode the first existing target-side workspace instruction file.
pub async fn load_workspace_instructions(
    backend: &ExecutorWorkspaceFileBackend,
    max_bytes: usize,
    fallback_filenames: &[String],
) -> Result<WorkspaceInstructions> {
    if max_bytes == 0 {
        return Ok(WorkspaceInstructions {
            documents: Vec::new(),
        });
    }
    let mut seen = std::collections::HashSet::new();
    let candidates = ["AGENTS.override.md", "AGENTS.md", "Agents.md"]
        .into_iter()
        .map(str::to_owned)
        .chain(
            fallback_filenames
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        )
        .filter(|s| seen.insert(s.clone()));
    for path in candidates {
        if !backend
            .inspect_path(path.clone(), None)
            .await
            .map_err(file_error)?
            .is_some_and(|s| s.is_file)
        {
            continue;
        }
        let mut bytes = Vec::new();
        // Instruction selection intentionally permits a truncated prefix.
        let target = backend
            .bound(
                backend
                    .path_request(path.clone(), None)
                    .map_err(file_error)?,
                true,
            )
            .await
            .map_err(file_error)?;
        let reader = backend
            .executor
            .fs()
            .read(&target)
            .await
            .map_err(file_error)?;
        use tokio::io::AsyncReadExt;
        reader
            .take(max_bytes as u64)
            .read_to_end(&mut bytes)
            .await
            .map_err(file_error)?;
        return Ok(WorkspaceInstructions {
            documents: vec![WorkspaceInstructionDocument {
                path: PathBuf::from(target.as_str()),
                content: String::from_utf8_lossy(&bytes).into_owned(),
                bytes: bytes.len(),
            }],
        });
    }
    Ok(WorkspaceInstructions {
        documents: Vec::new(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathCollision {
    FailIfExists,
    Overwrite,
}

fn target_collision(collision: PathCollision) -> pl_remote_helper::fs::PathCollision {
    match collision {
        PathCollision::FailIfExists => pl_remote_helper::fs::PathCollision::FailIfExists,
        PathCollision::Overwrite => pl_remote_helper::fs::PathCollision::Overwrite,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn create_directory_never_resurrects_a_deleted_workspace_root() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("deleted-worktree");
        std::fs::create_dir_all(&workspace).unwrap();
        let backend = ExecutorWorkspaceFileBackend::local(workspace.clone(), false)
            .await
            .unwrap();
        std::fs::remove_dir_all(&workspace).unwrap();

        assert!(
            backend
                .create_directory(".anywork/sessions/thread-1/scratch".into(), None)
                .await
                .is_err()
        );
        assert!(
            !workspace.exists(),
            "creating a relative directory inside a deleted workspace must not recreate the root"
        );
    }
}
