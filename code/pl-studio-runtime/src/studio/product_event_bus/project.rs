//! Project 目录：启动基线装载、目录读取与 Project 事实的内存应用与移除。

use anyhow::Result;

use crate::studio::{paths::StudioPaths, store::directory::ProjectRemoval};
use crate::{
    StudioProductEventEnvelope, StudioProductEventKind, StudioProjectDirectoryData,
    StudioProjectDirectoryState,
};

use super::ProductEventBus;

/// Old releases registered the connector's managed workspace as an ordinary project.
/// Keep its stored project and history readable by identity, outside the ProjectDirectory.
pub(super) fn is_public_project(paths: &StudioPaths, project: &crate::WorkspaceRecord) -> bool {
    if project.kind != crate::WorkspaceKind::Project || project.ssh_alias.is_some() {
        return true;
    }
    let Ok(suffix) = dunce::simplified(std::path::Path::new(&project.path))
        .strip_prefix(dunce::simplified(&paths.bots_dir()))
    else {
        return true;
    };
    let mut parts = suffix.iter();
    !matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(bot), Some(workspace), None)
            if workspace == "workspace" && bot.to_str().is_some_and(|id|
                crate::connectors::manager::validate_bot_id(id).is_ok())
    )
}

impl ProductEventBus {
    /// 启动命令显式建立目录初始 revision 与 Project 小集合；普通 read 不改变 revision。
    ///
    /// Thread 摘要已在 [`ProductEventBus::new`] 从 Catalog 全量建立。
    pub async fn initialize_directories(&self) -> Result<()> {
        self.initialize_revision(&self.revisions.project);
        self.initialize_revision(&self.revisions.thread);
        self.initialize_revision(&self.revisions.agent);
        let durable_projects = self.store.list_projects().await?;
        let mut projects = self
            .project_snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for project in durable_projects {
            if !projects.iter().any(|current| current.id == project.id) {
                projects.push(project);
            }
        }
        projects.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        Ok(())
    }

    pub async fn read_project_directory(&self) -> Result<StudioProjectDirectoryState> {
        let projects = self
            .project_snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(StudioProjectDirectoryState {
            state: self.resource(
                &self.revisions.project,
                StudioProjectDirectoryData {
                    projects: self.public_projects(&projects),
                },
            ),
        })
    }

    fn public_projects(&self, projects: &[crate::WorkspaceRecord]) -> Vec<crate::WorkspaceRecord> {
        projects
            .iter()
            .filter(|project| is_public_project(self.store.paths(), project))
            .cloned()
            .collect()
    }

    pub(in crate::studio) async fn project_snapshot(&self) -> Vec<crate::WorkspaceRecord> {
        self.project_snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[cfg(test)]
    pub(super) async fn apply_project_delta(
        &self,
        upserted: &[crate::WorkspaceRecord],
        removed: &[ProjectRemoval],
    ) -> Result<Option<StudioProductEventEnvelope>> {
        if upserted.is_empty() && removed.is_empty() {
            return Ok(None);
        }
        {
            let mut index = self
                .thread_index
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if index.update_projects(upserted, removed, |project| {
                is_public_project(self.store.paths(), project)
            }) {
                self.bump(&self.revisions.thread);
                self.topics
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .notify(&crate::StudioProductTopic::ThreadDirectory);
            }
        }
        self.apply_project_snapshot_delta(upserted, removed)
    }

    pub(super) fn apply_project_snapshot_delta(
        &self,
        upserted: &[crate::WorkspaceRecord],
        removed: &[ProjectRemoval],
    ) -> Result<Option<StudioProductEventEnvelope>> {
        if upserted.is_empty() && removed.is_empty() {
            return Ok(None);
        }
        let mut projects = self
            .project_snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = projects.clone();
        for project in upserted {
            if let Some(existing) = projects.iter_mut().find(|entry| entry.id == project.id) {
                *existing = project.clone();
            } else {
                projects.push(project.clone());
            }
        }
        for removal in removed {
            projects.retain(|project| project.id != removal.workspace_id);
        }
        projects.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        if *projects == before {
            return Ok(None);
        }
        self.bump(&self.revisions.project);
        let state = StudioProjectDirectoryState {
            state: self.resource(
                &self.revisions.project,
                StudioProjectDirectoryData {
                    projects: self.public_projects(&projects),
                },
            ),
        };
        Ok(Some(self.emit(
            StudioProductEventKind::ProjectDirectoryChanged(state),
        )))
    }

    /// 把调用方已经提交的 Project 事实直接应用到内存目录。
    #[cfg(test)]
    pub(crate) async fn apply_project_entry(
        &self,
        project: crate::WorkspaceRecord,
    ) -> Result<StudioProductEventEnvelope> {
        self.apply_project_delta(std::slice::from_ref(&project), &[])
            .await?
            .ok_or_else(|| anyhow::anyhow!("project upsert did not produce an event"))
    }
}
