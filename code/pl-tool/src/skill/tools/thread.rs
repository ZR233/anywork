//! Host-owned discovery, permissions and extension commit for standalone skill tools.
use super::{
    SkillDirectoryMapping,
    reader::{CatalogReader, DirectoryMapper},
};
use any_agent::{
    context::{ContextContent, OpaquePayload},
    tool::{
        ToolOutput,
        opaque::{ToolAuthorization, ToolError},
    },
};
use pl_agent_tool::typed::{TypedTool, decode_json};
use pl_protocol::PureError;
use std::{path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;

use crate::skill::{FrozenSkillCatalog, SkillDiscoverySources, SkillSummary};

#[derive(Debug, Clone, Copy)]
pub enum ThreadSkillKind {
    List,
    View,
}
impl ThreadSkillKind {
    pub fn declaration(self) -> pl_agent_tool::ToolDefinition {
        match self {
            Self::List => pl_agent_tool::typed::prepare_json::<
                pl_tool_skill::tools::skills_list::SkillsList,
            >()
            .expect("static skill definition")
            .with_output_schema()
            .expect("static skill listing schema")
            .definition()
            .clone(),
            Self::View => pl_agent_tool::typed::prepare_json::<
                pl_tool_skill::tools::skill_view::SkillView<CatalogReader>,
            >()
            .expect("static skill definition")
            .definition()
            .clone()
            .with_output_schema(crate::binding::program_schema::<super::SkillViewOutput>())
            .expect("static skill view schema"),
        }
    }
}
#[derive(Debug)]
pub struct ThreadSkillTool {
    definition: pl_agent_tool::ToolDefinition,
    catalog: ToolCatalog,
    kind: ThreadSkillKind,
    mapping: Option<DirectoryMapper>,
}

#[derive(Debug)]
enum ToolCatalog {
    Dynamic(SkillDiscoverySources),
    Fixed(Arc<FrozenSkillCatalog>),
}

impl ThreadSkillTool {
    /// 每次调用重新发现同一组来源。
    pub fn new(
        sources: SkillDiscoverySources,
        kind: ThreadSkillKind,
        definition: pl_agent_tool::ToolDefinition,
    ) -> Self {
        Self {
            definition,
            catalog: ToolCatalog::Dynamic(sources),
            kind,
            mapping: None,
        }
    }

    /// 绑定已完成发现的目录，不再扫描或改选胜出候选；不冻结提供方的文件字节。
    ///
    /// # Errors
    /// 拒绝不完整的发现结果。
    pub fn from_catalog(
        catalog: Arc<FrozenSkillCatalog>,
        kind: ThreadSkillKind,
        definition: pl_agent_tool::ToolDefinition,
    ) -> Result<Self, PureError> {
        catalog.ensure_complete()?;
        Ok(Self {
            definition,
            catalog: ToolCatalog::Fixed(catalog),
            kind,
            mapping: None,
        })
    }

    /// 以宿主确认的挂载位置显示技能目录。返回 `None` 表示保留该技能原有位置。
    /// 映射仅用于结果及预览，不参与权限判断、读取或使用记录。
    pub fn with_directory_mapping(
        mut self,
        mapping: impl Fn(&SkillSummary, &Path) -> Result<Option<SkillDirectoryMapping>, PureError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.mapping = Some(DirectoryMapper(Arc::new(mapping)));
        self
    }

    /// 注册工具时可复用发现来源的撤销凭据，无论目录是否冻结。
    pub fn authorization(&self) -> ToolAuthorization {
        match &self.catalog {
            ToolCatalog::Dynamic(sources) => sources.authorization(),
            ToolCatalog::Fixed(catalog) => catalog.discovery_sources().authorization(),
        }
    }

    async fn resolve_catalog(
        &self,
        cancellation: CancellationToken,
    ) -> Result<Arc<FrozenSkillCatalog>, ToolError> {
        match &self.catalog {
            ToolCatalog::Dynamic(sources) => sources
                .discover(cancellation)
                .await
                .map(Arc::new)
                .map_err(ToolError::new),
            ToolCatalog::Fixed(catalog) => Ok(catalog.clone()),
        }
    }

    /// 执行共享的技能工具，不在此处写入 Native 扩展。
    async fn execute_skill(
        &self,
        input: OpaquePayload,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let authorization = self.authorization();
        if !authorization.is_active() {
            return Err(ToolError::new(
                any_agent::thread::ThreadError::ToolPermissionRevoked,
            ));
        }
        let input = any_agent::binding::json_input_text(&input).map_err(ToolError::new)?;
        if cancellation.is_cancelled() {
            return Err(error("skill operation cancelled"));
        }
        let output = match self.kind {
            ThreadSkillKind::List => {
                let input = decode_json(input).map_err(ToolError::new)?;
                let catalog = self.resolve_catalog(cancellation.clone()).await?;
                let rows = catalog
                    .snapshot()
                    .skills
                    .iter()
                    .map(|skill| pl_tool_skill::support::Listing {
                        name: skill.name.clone(),
                        description: skill.description.clone(),
                        category: skill.category.clone(),
                        model_invocable: skill.invocation.model_invocable,
                    })
                    .collect();
                let result = pl_tool_skill::tools::skills_list::SkillsList::new(rows)
                    .execute(input, ())
                    .await
                    .map_err(ToolError::new)?;
                let encoded = serde_json::to_string(&result).map_err(ToolError::new)?;
                text_output(&result, encoded)
            }
            ThreadSkillKind::View => {
                let input = decode_json(input).map_err(ToolError::new)?;
                let reader = CatalogReader {
                    catalog: self.resolve_catalog(cancellation.clone()).await?,
                    mapping: self.mapping.clone(),
                };
                let result = match pl_tool_skill::tools::skill_view::SkillView::new(reader)
                    .execute(input, cancellation.clone())
                    .await
                {
                    Ok(result) => result,
                    Err(pl_tool_skill::tools::skill_view::ViewError::Record { source, output }) => {
                        return Err(ToolError::new(source)
                            .with_output(text_output(&output.viewed, output.preview)?));
                    }
                    Err(error) => return Err(ToolError::new(error)),
                };
                text_output(&result.viewed, result.preview)
            }
        }?;
        if cancellation.is_cancelled() {
            return Err(error("skill operation cancelled"));
        }
        if !authorization.is_active() {
            return Err(ToolError::new(
                any_agent::thread::ThreadError::ToolPermissionRevoked,
            ));
        }
        Ok(output)
    }
}

impl pl_agent_tool::Tool for ThreadSkillTool {
    type Input = OpaquePayload;
    type Context = crate::invocation::WorkspaceInvocation;
    type Output = ToolOutput;
    type Error = ToolError;
    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        input: OpaquePayload,
        context: crate::invocation::WorkspaceInvocation,
    ) -> Result<ToolOutput, ToolError> {
        self.execute_skill(input, context.cancellation).await
    }
}

#[derive(Debug)]
pub struct ThreadSkillManageTool {
    catalog: Arc<FrozenSkillCatalog>,
    workspace: crate::workspace::ToolWorkspace,
}
impl ThreadSkillManageTool {
    pub fn new(
        catalog: Arc<FrozenSkillCatalog>,
        workspace: crate::workspace::ToolWorkspace,
    ) -> Self {
        Self { catalog, workspace }
    }
    pub fn declaration() -> pl_agent_tool::ToolDefinition {
        pl_agent_tool::typed::prepare_json::<
            pl_tool_skill::tools::skill_manage::SkillManage<super::actions::LocalSkillFiles>,
        >()
        .expect("static skill definition")
        .with_output_schema()
        .expect("static skill mutation schema")
        .definition()
        .clone()
    }
}
impl ThreadSkillManageTool {
    async fn execute_mutation(
        &self,
        input: pl_tool_skill::tools::skill_manage::SkillManageInput,
        cancellation: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        if !self.workspace.authorization().is_active() {
            return Err(ToolError::new(
                any_agent::thread::ThreadError::ToolPermissionRevoked,
            ));
        }
        self.workspace
            .ensure_workspace_writable()
            .map_err(ToolError::new)?;
        let lease = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(error("operation cancelled before mutation")),
            lease = self.workspace.write_lock() => lease,
        };
        if cancellation.is_cancelled() {
            return Err(error("operation cancelled before mutation"));
        }
        let catalog = Arc::new(
            self.catalog
                .discovery_sources()
                .discover(cancellation.clone())
                .await
                .map_err(ToolError::new)?,
        );
        let snapshot = catalog.snapshot();
        let candidates = snapshot
            .skills
            .iter()
            .map(|skill| pl_tool_skill::tools::skill_manage::Candidate {
                name: skill.name.clone(),
                path: skill.path.clone(),
                read_only_source: match skill.source {
                    super::super::SkillSourceKind::Project => None,
                    source => Some(source.as_str().into()),
                },
            })
            .collect();
        let tool = pl_tool_skill::tools::skill_manage::SkillManage::new(
            super::actions::LocalSkillFiles {
                workspace: self.workspace.clone(),
                project_dir: snapshot.project_dir.clone(),
            },
            snapshot.project_dir.clone(),
            candidates,
        );
        let result = tokio::task::spawn_blocking(move || {
            let _lease = lease;
            let result = futures::executor::block_on(tool.execute(input, ()));
            catalog.invalidate();
            result
        })
        .await
        .map_err(ToolError::new)?;
        let result = match result {
            Ok(result) => result,
            Err(pl_tool_skill::tools::skill_manage::ManageError::Record { source, output }) => {
                let encoded = serde_json::to_string(&output).map_err(ToolError::new)?;
                return Err(ToolError::new(source).with_output(text_output(&output, encoded)?));
            }
            Err(error) => return Err(ToolError::new(error)),
        };
        let encoded = serde_json::to_string(&result).map_err(ToolError::new)?;
        text_output(&result, encoded)
    }
}

impl TypedTool for ThreadSkillManageTool {
    const NAME: &'static str = "skill_manage";
    const DESCRIPTION: &'static str = <pl_tool_skill::tools::skill_manage::SkillManage<
        super::actions::LocalSkillFiles,
    > as TypedTool>::DESCRIPTION;
    type Args = pl_tool_skill::tools::skill_manage::SkillManageInput;
    type Context = crate::invocation::WorkspaceInvocation;
    type Output = ToolOutput;
    type Error = ToolError;
    async fn execute(
        &self,
        input: Self::Args,
        context: crate::invocation::WorkspaceInvocation,
    ) -> Result<ToolOutput, ToolError> {
        self.execute_mutation(input, context.cancellation).await
    }
}
fn text_output(value: &impl serde::Serialize, text: String) -> Result<ToolOutput, ToolError> {
    Ok(ToolOutput::from_data(
        serde_json::to_value(value).map_err(ToolError::new)?,
        vec![ContextContent::Text { text: text.into() }],
    ))
}
fn error(message: &str) -> ToolError {
    ToolError::new(crate::tool_error("skills", message))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::skill::{
        FileSystemSkillProvider, SkillDirectorySource, SkillProviderRequest, SkillRegistry,
        SkillSourceKind, SkillsConfig,
    };
    use crate::workspace_file::ExecutorWorkspaceFileBackend;
    use pl_agent_tool::Tool;

    #[tokio::test]
    async fn directory_skill_previews_use_the_actual_source_domain() -> anyhow::Result<()> {
        let project = crate::test_fixture_remote::Helper::start(
            crate::test_fixture_helper::remote_helper_executable(),
        )
        .await?;
        let host = tempfile::tempdir()?;
        let result = async {
            let project_dir = project.root.path().join(".agents/skills/from-project");
            let host_dir = host.path().join("from-host");
            for (path, name) in [(&project_dir, "from-project"), (&host_dir, "from-host")] {
                std::fs::create_dir_all(path)?;
                std::fs::write(
                    path.join("SKILL.md"),
                    format!("---\nname: {name}\ndescription: source\n---\nbody for {name}\n"),
                )?;
            }
            let registry = SkillRegistry::new();
            let _registration =
                registry.register(Arc::new(FileSystemSkillProvider::from_directories(
                    "local-skills",
                    vec![SkillDirectorySource {
                        source: SkillSourceKind::User,
                        root: host.path().to_owned(),
                    }],
                )?))?;
            let local_project =
                ExecutorWorkspaceFileBackend::local(project.root.path().to_owned(), false).await?;
            for (backend, host_domain) in [
                (project.files.clone(), "host"),
                (local_project, "workspace"),
            ] {
                let catalog = registry
                    .discover_project(
                        SkillProviderRequest {
                            workspace_root: project.root.path().to_owned(),
                            config: SkillsConfig::default(),
                            system_dir: None,
                            cancellation: CancellationToken::new(),
                        },
                        Arc::new(backend),
                    )
                    .await?;
                let kind = ThreadSkillKind::View;
                let tool =
                    ThreadSkillTool::new(catalog.discovery_sources(), kind, kind.declaration());
                for (name, dir, domain) in [
                    ("from-project", &project_dir, "workspace"),
                    ("from-host", &host_dir, host_domain),
                ] {
                    let result = tool
                        .execute(
                            OpaquePayload::new(
                                "application/json",
                                1,
                                serde_json::json!({"name":name}).to_string(),
                            )?,
                            crate::invocation::WorkspaceInvocation {
                                owner_id: "skill-domain-test".into(),
                                call_id: name.into(),
                                cancellation: CancellationToken::new(),
                                grant: Default::default(),
                                tasks: None,
                            },
                        )
                        .await?;
                    let ContextContent::Text { text } = &result.content()[0] else {
                        panic!("skill has a text preview");
                    };
                    let expected = format!(
                        "Directory {:?} on execution domain {domain:?}.",
                        dir.to_str().unwrap()
                    );
                    assert!(text.contains(&expected), "{text}");
                }
            }
            anyhow::Ok(())
        }
        .await;
        let closed = project.close().await;
        result?;
        closed?;
        Ok(())
    }
}
