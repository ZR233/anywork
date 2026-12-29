use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

use pl_protocol::{PureError, Result};
use pl_tool_skill::support::{Document, SkillReader, SkillResourceLocation};
use tokio_util::sync::CancellationToken;

use crate::skill::{FrozenSkillCatalog, SkillLoadInvocation, SkillResourceBase, SkillSummary};

/// 宿主为技能目录提供的可见挂载位置，不改变提供方读取资源的位置。
#[derive(Debug, Clone)]
pub struct SkillDirectoryMapping {
    pub path: PathBuf,
    pub execution_domain: String,
}

type MapDirectory =
    dyn Fn(&SkillSummary, &Path) -> Result<Option<SkillDirectoryMapping>> + Send + Sync + 'static;

#[derive(Clone)]
pub(super) struct DirectoryMapper(pub(super) Arc<MapDirectory>);

impl fmt::Debug for DirectoryMapper {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DirectoryMapper")
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(transparent)]
pub(super) struct CatalogResourceBase {
    base: SkillResourceBase,
    #[serde(skip)]
    directory: Option<SkillDirectoryMapping>,
}

#[derive(Debug)]
pub(super) struct CatalogReader {
    pub(super) catalog: Arc<FrozenSkillCatalog>,
    pub(super) mapping: Option<DirectoryMapper>,
}

impl SkillReader for CatalogReader {
    type Error = PureError;
    type Summary = SkillSummary;
    type ResourceBase = CatalogResourceBase;

    async fn load(
        &self,
        name: &str,
        cancellation: CancellationToken,
    ) -> Result<Document<SkillSummary, CatalogResourceBase>> {
        let document = self
            .catalog
            .load(name, SkillLoadInvocation::Model, cancellation)
            .await?;
        let mut summary = document.summary;
        let mapped = match (&self.mapping, &summary.resource_base) {
            (Some(mapping), SkillResourceBase::Directory { path }) => (mapping.0)(&summary, path)?,
            (None, _)
            | (Some(_), SkillResourceBase::Url { .. } | SkillResourceBase::Opaque { .. }) => None,
        };
        let directory = if let Some(mapped) = mapped {
            if mapped.path.to_str().is_none_or(str::is_empty)
                || mapped.execution_domain.trim().is_empty()
            {
                return Err(PureError::ConfigError(
                    "skill directory mapping requires a visible UTF-8 path and execution domain"
                        .into(),
                ));
            }
            summary.resource_base = SkillResourceBase::Directory {
                path: mapped.path.clone(),
            };
            Some(mapped)
        } else {
            self.catalog
                .directory_resource_location(&summary)
                .map(|(domain, path)| SkillDirectoryMapping {
                    path,
                    execution_domain: domain.into(),
                })
        };
        Ok(Document {
            name: summary.name.clone(),
            resource_base: CatalogResourceBase {
                base: summary.resource_base.clone(),
                directory,
            },
            summary,
            content: document.content,
        })
    }

    fn resource_location<'a>(
        &'a self,
        document: &'a Document<SkillSummary, CatalogResourceBase>,
    ) -> SkillResourceLocation<'a> {
        if let Some(directory) = &document.resource_base.directory
            && let Some(path) = directory.path.to_str()
        {
            return SkillResourceLocation::Directory {
                domain: &directory.execution_domain,
                path,
            };
        }
        match &document.resource_base.base {
            SkillResourceBase::Url { url } => SkillResourceLocation::Url { url },
            SkillResourceBase::Directory { .. } | SkillResourceBase::Opaque { .. } => {
                SkillResourceLocation::Provider
            }
        }
    }

    async fn read_resource(
        &self,
        name: &str,
        path: &str,
        cancellation: CancellationToken,
    ) -> Result<String> {
        self.catalog
            .read_resource(name, path, SkillLoadInvocation::Model, cancellation)
            .await
    }

    async fn record_view(&self, name: &str, cancellation: CancellationToken) -> Result<()> {
        self.catalog.record_model_view(name, cancellation).await
    }
}
