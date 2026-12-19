//! Project 目录命令：打开、列出与归档 Project，并物化项目归档所需的冷目录范围。

use std::path::Path;

use crate::WorkspaceKind;
use anyhow::{Context, Result, ensure};

use crate::studio::records::WorkspaceRecord;
use crate::studio::store::ProjectRow;
use pl_studio_storage::studio_store::directory::{DirectoryDelta, ProjectDirectoryRecord};

use super::super::StudioRuntime;

/// Path identity used by local and remote project open. Local has no SSH alias.
pub(in crate::studio::runtime) enum OpenedProject {
    Local { path: String },
    Remote { alias: String, path: String },
}

pub(in crate::studio::runtime) enum FoundProject {
    Published(WorkspaceRecord),
    Stored(ProjectRow),
}

impl super::super::WorkspaceServices {
    /// Hot snapshot wins. A miss falls through to the durable path identity, including a closed row.
    pub(in crate::studio::runtime) async fn find_project_record(
        &self,
        path: &str,
        alias: Option<&str>,
    ) -> Result<Option<FoundProject>> {
        if let Some(project) = self
            .directory_state
            .project_snapshot()
            .await
            .into_iter()
            .find(|project| project.path == path && project.ssh_alias.as_deref() == alias)
        {
            return Ok(Some(FoundProject::Published(project)));
        }
        Ok(self
            .storage
            .find_project_by_path(path, alias)
            .await?
            .map(FoundProject::Stored))
    }

    /// Publishes an opened project without taking the lifecycle lock. Callers keep that lock.
    ///
    /// A published hit returns immediately. Local open rejects a standalone identity; remote open
    /// keeps its historical kind write of `Project` even when reusing a stored row.
    pub(in crate::studio::runtime) async fn commit_opened_project(
        &self,
        opened: OpenedProject,
    ) -> Result<WorkspaceRecord> {
        let now = crate::studio::unix_seconds();
        let (id, kind, name, path, ssh_alias, created_at) = match opened {
            OpenedProject::Local { path } => match self.find_project_record(&path, None).await? {
                Some(FoundProject::Published(project)) => {
                    ensure!(
                        project.kind == WorkspaceKind::Project,
                        "the standalone workspace cannot be opened as a user project"
                    );
                    return Ok(project);
                }
                Some(FoundProject::Stored(existing)) => {
                    ensure!(
                        existing.kind == WorkspaceKind::Project,
                        "the standalone workspace cannot be opened as a user project"
                    );
                    (
                        existing.id,
                        existing.kind,
                        existing.name,
                        path,
                        None,
                        existing.created_at,
                    )
                }
                None => (
                    crate::studio::ids::new_id("project"),
                    WorkspaceKind::Project,
                    crate::studio::paths::project_name(Path::new(&path)),
                    path,
                    None,
                    now,
                ),
            },
            OpenedProject::Remote { alias, path } => {
                match self
                    .find_project_record(&path, Some(alias.as_str()))
                    .await?
                {
                    Some(FoundProject::Published(project)) => return Ok(project),
                    Some(FoundProject::Stored(existing)) => (
                        existing.id,
                        WorkspaceKind::Project,
                        existing.name,
                        path,
                        Some(alias),
                        existing.created_at,
                    ),
                    None => (
                        crate::studio::ids::new_id("project"),
                        WorkspaceKind::Project,
                        remote_project_name(&path),
                        path,
                        Some(alias),
                        now,
                    ),
                }
            }
        };
        let public = WorkspaceRecord::from_directory_projection(
            id.clone(),
            kind,
            name.clone(),
            path.clone(),
            ssh_alias.clone(),
            now,
        );
        let delta = ProjectDirectoryRecord {
            id: id.clone(),
            kind,
            name: name.clone(),
            path,
            ssh_alias,
            created_at,
            updated_at: now,
            last_opened_at: Some(now),
            closed: false,
        };
        self.directory_state
            .commit_directory(DirectoryDelta::upsert_project(delta))
            .await?;
        Ok(public)
    }

    pub(in crate::studio::runtime) async fn commit_remote_project(
        &self,
        alias: &str,
        path: String,
    ) -> Result<WorkspaceRecord> {
        self.commit_opened_project(OpenedProject::Remote {
            alias: alias.to_string(),
            path,
        })
        .await
    }
}

impl StudioRuntime {
    pub async fn open_project(&self, path: impl AsRef<Path>) -> Result<WorkspaceRecord> {
        let canonical = dunce::canonicalize(path.as_ref())?;
        anyhow::ensure!(canonical.is_dir(), "workspace path is not a directory");
        self.sessions()
            .serialize_directory_change(self.workspaces.commit_opened_project(
                OpenedProject::Local {
                    path: canonical.to_string_lossy().into_owned(),
                },
            ))
            .await
    }

    /// Explicitly prepares the shared owner without creating a Thread or a Git repository.
    pub async fn prepare_standalone_workspace(&self) -> Result<crate::StudioProjectDirectoryState> {
        self.prepare_standalone_workspace_at(dirs::document_dir().map(|root| root.join("anywork")))
            .await?;
        self.workspaces
            .directory_state
            .read_project_directory()
            .await
    }

    // Root injection stays private: tests must never locate or mutate the user's Documents.
    pub(super) async fn prepare_standalone_workspace_at(
        &self,
        root: Option<std::path::PathBuf>,
    ) -> Result<WorkspaceRecord> {
        let workspace = self.workspaces.clone();
        let sessions = self.session_commands.domain.clone();
        self.session_commands
            .run_thread_lifecycle_operation(async move {
                sessions
                    .serialize_workspace_change(
                        "__standalone__",
                        workspace.prepare_standalone_workspace_owned(root),
                    )
                    .await
            })
            .await
    }

    pub async fn rename_project(&self, id: &str, name: &str) -> Result<WorkspaceRecord> {
        self.sessions()
            .serialize_workspace_change(id, self.workspaces.rename_project(id, name))
            .await
    }

    pub async fn archive_project(&self, workspace_id: &str) -> Result<Option<WorkspaceRecord>> {
        let sessions = self.session_commands.domain.clone();
        let host = self.archive_host();
        let lsp = self.project_lsp();
        let workspace_id = workspace_id.to_owned();
        let archived = self
            .session_commands
            .run_thread_lifecycle_operation(async move {
                sessions
                    .archive_project(
                        &workspace_id,
                        &host.domain(),
                        &host,
                        super::super::ARCHIVE_TREE_SETTLE_TIMEOUT,
                    )
                    .await
            })
            .await?;
        // Clean up the workspace LSP probe AFTER releasing lifecycle admission so a slow LSP
        // operation can never block unrelated sessions or circular-wait with shutdown.
        if let Some(project) = &archived {
            lsp.forget_project_lsp_probe(project).await;
        }
        Ok(archived)
    }
}

impl super::super::WorkspaceServices {
    /// The retained lifecycle worker owns this mutation through durable write and event publication,
    /// even if its original caller is cancelled between those two phases.
    async fn prepare_standalone_workspace_owned(
        &self,
        root: Option<std::path::PathBuf>,
    ) -> Result<WorkspaceRecord> {
        let published = self
            .directory_state
            .project_snapshot()
            .await
            .into_iter()
            .find(|project| project.kind == WorkspaceKind::Standalone);
        let canonical = published.is_none().then(|| {
            self.storage
                .workspaces()
                .entries()
                .into_iter()
                .find(|entry| entry.kind == WorkspaceKind::Standalone)
        });
        let canonical = canonical.flatten();
        let existing = published
            .as_ref()
            .cloned()
            .or_else(|| canonical.as_ref().map(|entry| entry.project()));
        let root = existing
            .as_ref()
            .map(|project| std::path::PathBuf::from(&project.path))
            .or(root)
            .context("the platform Documents directory could not be located")?;
        let canonical_root = tokio::task::spawn_blocking(move || -> Result<_> {
            std::fs::create_dir_all(&root)
                .with_context(|| format!("create standalone workspace {}", root.display()))?;
            let canonical = dunce::canonicalize(&root)?;
            // Prove write admission now, not on the first user's Thread. This exclusively owned
            // probe is removed by tempfile; no pre-existing Documents entry is touched.
            let probe = tempfile::NamedTempFile::new_in(&canonical)
                .context("the standalone workspace is not writable")?;
            probe.close()?;
            Ok(canonical)
        })
        .await??;
        let path = canonical_root.to_string_lossy().into_owned();
        if let Some(existing) = published {
            ensure!(
                existing.path == path && existing.ssh_alias.is_none(),
                "the standalone workspace identity changed"
            );
            return Ok(existing);
        }
        if let Some(entry) = canonical {
            ensure!(
                entry.path == path && entry.ssh_alias.is_none(),
                "the standalone workspace identity changed"
            );
            let project = entry.project();
            // A cancelled earlier command may have durably written workspaces.toml without
            // publishing its directory event. Replay the exact canonical entry: persistence is
            // content-idempotent, while the missing in-memory projection and revision are repaired.
            self.directory_state
                .commit_directory(DirectoryDelta::upsert_project(ProjectDirectoryRecord {
                    id: entry.id,
                    kind: entry.kind,
                    name: entry.name,
                    path: entry.path,
                    ssh_alias: entry.ssh_alias,
                    created_at: entry.created_at,
                    updated_at: entry.updated_at,
                    last_opened_at: entry.last_opened_at,
                    closed: entry.closed,
                }))
                .await?;
            return Ok(project);
        }
        ensure!(
            self.find_project_record(&path, None).await?.is_none(),
            "the standalone directory already belongs to a user project"
        );
        let now = crate::studio::unix_seconds();
        let project = WorkspaceRecord {
            id: crate::studio::ids::new_id("project"),
            kind: WorkspaceKind::Standalone,
            name: "anywork".into(),
            path,
            ssh_alias: None,
            updated_at: now,
        };
        self.directory_state
            .commit_directory(DirectoryDelta::upsert_project(ProjectDirectoryRecord {
                id: project.id.clone(),
                kind: project.kind,
                name: project.name.clone(),
                path: project.path.clone(),
                ssh_alias: None,
                created_at: now,
                updated_at: now,
                last_opened_at: Some(now),
                closed: false,
            }))
            .await?;
        Ok(project)
    }

    /// Renames the project label without changing its filesystem identity.
    async fn rename_project(&self, id: &str, name: &str) -> Result<WorkspaceRecord> {
        let name = name.trim();
        anyhow::ensure!(
            !name.is_empty() && name.chars().count() <= 80,
            "project name must contain 1 to 80 characters"
        );
        let mut project = self
            .directory_state
            .project_snapshot()
            .await
            .into_iter()
            .find(|project| project.id == id)
            .ok_or_else(|| anyhow::anyhow!("Project not found"))?;
        ensure!(
            project.kind == WorkspaceKind::Project,
            "the standalone workspace cannot be renamed"
        );
        let existing = self
            .storage
            .workspaces()
            .get(id)
            .context("Project directory entry not found")?;
        project.name = name.to_string();
        let now = crate::studio::unix_seconds();
        project.updated_at = now;
        self.directory_state
            .commit_directory(DirectoryDelta::upsert_project(ProjectDirectoryRecord {
                id: project.id.clone(),
                kind: project.kind,
                name: project.name.clone(),
                path: project.path.clone(),
                ssh_alias: project.ssh_alias.clone(),
                created_at: existing.created_at,
                updated_at: now,
                last_opened_at: Some(now),
                closed: false,
            }))
            .await?;
        Ok(project)
    }
}

impl super::super::SessionCommandOwner {
    pub(in crate::studio::runtime) fn ensure_project_thread_admission_open(
        &self,
        workspace_id: &str,
    ) -> Result<()> {
        self.domain
            .read_lease()
            .canonical()
            .require_project_thread_admission(workspace_id)
    }
}

fn remote_project_name(path: &str) -> String {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("remote-workspace")
        .to_string()
}

#[cfg(test)]
mod standalone_tests;
