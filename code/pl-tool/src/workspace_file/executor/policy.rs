use super::*;

impl ExecutorWorkspaceFileBackend {
    /// Resolve the existing ancestor on the target, retaining missing suffixes. Inspect
    /// every existing descendant without following links; this is product policy, not
    /// a server sandbox. Checks and mutations retain the ordinary filesystem race.
    pub(crate) async fn bound(
        &self,
        path: TargetPath,
        follow_final: bool,
    ) -> std::result::Result<TargetPath, WorkspaceFileError> {
        let access = if self.allow_workspace_escape {
            crate::workspace::PathAccess::External
        } else {
            crate::workspace::PathAccess::Workspace
        };
        self.resolve_target(path, follow_final, access).await
    }

    pub(super) async fn resolve_target(
        &self,
        path: TargetPath,
        follow_final: bool,
        access: crate::workspace::PathAccess,
    ) -> std::result::Result<TargetPath, WorkspaceFileError> {
        let confined = access == crate::workspace::PathAccess::Workspace;
        if let Some(metadata) = self.executor.fs().symlink_metadata(&self.root).await? {
            if metadata.is_symlink {
                return Err(WorkspaceFileError::Policy(
                    "workspace root is a link or reparse point".into(),
                ));
            }
            let canonical = self.executor.fs().canonicalize(&self.root).await?;
            if self
                .executor
                .relative_path(&self.root, &canonical)?
                .as_deref()
                != Some(".")
            {
                return Err(WorkspaceFileError::Policy(
                    "workspace root changed physical identity".into(),
                ));
            }
        }
        if confined && self.has_parent_component(path.as_str()) {
            return Err(WorkspaceFileError::Policy(
                "path escapes the workspace".into(),
            ));
        }
        // Replacing/removing the final entry does not follow a final link. Reads,
        // appends and patch preflight resolve the entry itself. Ancestors always
        // retain the same no-link policy.
        let mut current = if follow_final {
            path.clone()
        } else {
            self.executor
                .parent_path(&path)?
                .ok_or_else(|| WorkspaceFileError::Policy("path has no parent entry".into()))?
        };
        let mut resolved = None;
        loop {
            if current == self.root {
                break;
            }
            if let Some(metadata) = self.executor.fs().symlink_metadata(&current).await? {
                if metadata.is_symlink {
                    return Err(WorkspaceFileError::Policy(
                        "path contains a symbolic link or Windows reparse point".into(),
                    ));
                }
                if resolved.is_none() {
                    let canonical = self.executor.fs().canonicalize(&current).await?;
                    let tail = self
                        .executor
                        .relative_path(&current, &path)?
                        .ok_or_else(|| {
                            WorkspaceFileError::Policy("invalid target ancestor".into())
                        })?;
                    resolved = Some(if tail == "." {
                        canonical
                    } else {
                        self.executor.join_path(&canonical, &tail)?
                    });
                }
            }
            let Some(parent) = self.executor.parent_path(&current)? else {
                break;
            };
            current = parent;
        }
        let resolved = match resolved {
            Some(path) => path,
            None => {
                let tail = self
                    .executor
                    .relative_path(&self.root, &path)?
                    .ok_or_else(|| {
                        WorkspaceFileError::Policy("path is outside the workspace".into())
                    })?;
                self.executor.join_path(&self.root, &tail)?
            }
        };
        if confined
            && self
                .executor
                .relative_path(&self.root, &resolved)?
                .is_none()
        {
            return Err(WorkspaceFileError::Policy(
                "path resolves outside workspace".into(),
            ));
        }
        Ok(resolved)
    }

    pub(crate) async fn ensure_writable(&self, path: &TargetPath) -> Result<()> {
        self.check_write_scope(path, false).await
    }

    pub(super) async fn check_write_scope(&self, path: &TargetPath, patch: bool) -> Result<()> {
        let Some(workspace) = &self.workspace else {
            return Ok(());
        };
        workspace.ensure_workspace_writable()?;
        let policy = workspace.workspace();
        let Some(paths) = policy.writable_paths() else {
            return Ok(());
        };
        let within = |root: &TargetPath| -> Result<bool> {
            Ok(self
                .executor
                .relative_path(root, path)
                .map_err(file_error)?
                .is_some_and(|relative| !self.has_parent_component(&relative)))
        };
        if within(&self.root)? {
            for allowed in paths {
                if within(&self.resolve_allowed(allowed).await?)? {
                    return Ok(());
                }
            }
            if let Some(files) = policy.session_files()
                && (within(&self.resolve_allowed(&files.artifacts()).await?)?
                    || (within(&self.resolve_allowed(&files.scratch()).await?)?
                        && (!patch || !within(&self.resolve_allowed(&files.commands()).await?)?)))
            {
                return Ok(());
            }
        }
        Err(file_error(
            "path is outside the directory Agent writablePaths boundary",
        ))
    }

    pub(super) fn has_parent_component(&self, path: &str) -> bool {
        if self.executor.target_info().os == "windows" {
            path.split(['/', '\\']).any(|part| part == "..")
        } else {
            path.split('/').any(|part| part == "..")
        }
    }

    async fn resolve_allowed(&self, path: &std::path::Path) -> Result<TargetPath> {
        let path = path
            .to_str()
            .ok_or_else(|| file_error("writable path is not UTF-8"))?;
        let path = if cfg!(windows) && self.executor.target_info().os != "windows" {
            path.replace('\\', "/")
        } else {
            path.to_owned()
        };
        self.resolve_target(
            self.executor
                .join_path(&self.root, &path)
                .map_err(file_error)?,
            true,
            crate::workspace::PathAccess::Workspace,
        )
        .await
        .map_err(file_error)
    }
}
