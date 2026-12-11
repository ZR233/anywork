//! Canonical Workspace facts, their real mutation lock and TOML publication.
use anyhow::{Result, bail, ensure};
use pl_studio_config::toml_schema::LoadedDocument;
use std::path::{Path, PathBuf};

use pl_studio_protocol::{WorkspaceKind, WorkspaceRecord};
use version_migrate::Versioned;

use crate::toml_store::{self, RevisionedDocument, RevisionedTomlStore};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceEntry {
    pub id: String,
    pub kind: WorkspaceKind,
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_alias: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_opened_at: Option<i64>,
    #[serde(default)]
    pub closed: bool,
}

impl WorkspaceEntry {
    pub fn project(&self) -> WorkspaceRecord {
        WorkspaceRecord::from_directory_projection(
            self.id.clone(),
            self.kind,
            self.name.clone(),
            self.path.clone(),
            self.ssh_alias.clone(),
            self.updated_at,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspacesDocument {
    pub revision: u64,
    pub workspaces: Vec<WorkspaceEntry>,
}

impl Versioned for WorkspacesDocument {
    const VERSION: &'static str = "2.0.0";
}

impl RevisionedDocument for WorkspacesDocument {
    const KIND: &'static str = "Studio workspaces";
    const VERSION_KEY: &'static str = "schemaVersion";

    fn revision_mut(&mut self) -> &mut u64 {
        &mut self.revision
    }
}

#[derive(Clone)]
pub struct WorkspaceStore {
    store: RevisionedTomlStore<WorkspacesDocument>,
}

impl WorkspaceStore {
    pub async fn load(
        path: PathBuf,
        decode: fn(&Path, &str) -> Result<LoadedDocument<WorkspacesDocument>>,
    ) -> Result<Self> {
        let document = toml_store::load_document(
            path.clone(),
            || WorkspacesDocument {
                revision: 1,
                workspaces: Vec::new(),
            },
            |path, content| async move {
                let loaded = decode(&path, &content)?;
                toml_store::persist_migrated(&path, loaded).await
            },
        )
        .await?;
        Ok(Self {
            store: RevisionedTomlStore::new(path, document),
        })
    }

    #[cfg(feature = "test-support")]
    #[doc(hidden)]
    pub fn revision_for_test(&self) -> u64 {
        self.store.lock().revision
    }

    pub fn entries(&self) -> Vec<WorkspaceEntry> {
        self.store.lock().workspaces.clone()
    }

    pub fn get(&self, id: &str) -> Option<WorkspaceEntry> {
        self.store
            .lock()
            .workspaces
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
    }

    pub fn find_by_path(&self, path: &str, ssh_alias: Option<&str>) -> Option<WorkspaceEntry> {
        self.store
            .lock()
            .workspaces
            .iter()
            .find(|entry| entry.path == path && entry.ssh_alias.as_deref() == ssh_alias)
            .cloned()
    }

    /// Apply the complete workspace subset of a directory commit under its
    /// existing lock. Session and Agent rows are published by the existing coordinator.
    pub async fn apply_delta(
        &self,
        upserts: Vec<WorkspaceEntry>,
        removals: Vec<(String, i64)>,
    ) -> Result<()> {
        if upserts.is_empty() && removals.is_empty() {
            return Ok(());
        }
        self.mutate(move |document| {
            let mut changed = false;
            for entry in upserts {
                if let Some(existing) = document
                    .workspaces
                    .iter_mut()
                    .find(|existing| existing.id == entry.id)
                {
                    ensure_identity_stable(existing, &entry)?;
                    let next = WorkspaceEntry {
                        created_at: existing.created_at,
                        ..entry
                    };
                    if *existing != next {
                        *existing = next;
                        changed = true;
                    }
                } else {
                    document.workspaces.push(entry);
                    changed = true;
                }
            }
            for (id, closed_at) in removals {
                if let Some(existing) = document.workspaces.iter_mut().find(|entry| entry.id == id)
                {
                    ensure!(
                        existing.kind != WorkspaceKind::Standalone,
                        "the standalone workspace cannot be archived"
                    );
                    if !existing.closed || existing.updated_at < closed_at {
                        existing.closed = true;
                        existing.updated_at = existing.updated_at.max(closed_at);
                        changed = true;
                    }
                }
            }
            validate(document)?;
            Ok(changed)
        })
        .await
    }

    /// 把当前内存文档写入 canonical 文件；文件已存在时不覆盖。
    /// 只有 migration 边界使用，用来补齐旧发布遗留的空缺文档；正常运行写入都经 apply_delta。
    pub async fn persist_if_absent(&self) -> Result<()> {
        self.store.persist_if_absent().await
    }

    async fn mutate(
        &self,
        change: impl FnOnce(&mut WorkspacesDocument) -> Result<bool> + Send + 'static,
    ) -> Result<()> {
        self.store.mutate(change).await
    }
}

fn ensure_identity_stable(existing: &WorkspaceEntry, next: &WorkspaceEntry) -> Result<()> {
    if existing.path != next.path
        || existing.ssh_alias != next.ssh_alias
        || existing.kind != next.kind
    {
        bail!(
            "Project {} directory identity changed: persisted path {}, delta path {}",
            existing.id,
            existing.path,
            next.path
        );
    }
    Ok(())
}

pub fn validate(document: &WorkspacesDocument) -> Result<()> {
    ensure!(
        document.revision >= 1,
        "Studio workspaces revision is invalid"
    );
    let mut seen = std::collections::BTreeSet::new();
    for entry in &document.workspaces {
        ensure!(
            !entry.id.is_empty() && !entry.path.is_empty(),
            "Studio workspace identity is incomplete"
        );
        ensure!(
            seen.insert(entry.id.as_str()),
            "Studio workspaces contain a duplicate Project identity"
        );
    }
    let mut standalone_count = 0;
    for entry in &document.workspaces {
        if entry.kind == WorkspaceKind::Standalone {
            standalone_count += 1;
            ensure!(
                entry.ssh_alias.is_none() && !entry.closed,
                "Studio workspaces contain an invalid standalone owner"
            );
        }
    }
    ensure!(
        standalone_count <= 1,
        "Studio workspaces contain an invalid standalone owner"
    );
    Ok(())
}
