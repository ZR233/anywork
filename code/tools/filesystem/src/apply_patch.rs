//! Raw Codex patches, using `pl-patch` as the sole grammar and algorithm.
use pl_patch::{PatchBackend, PatchFailure, PatchOutput, PatchReport};
use std::marker::PhantomData;

pub const NAME: &str = "apply_patch";
pub const DESCRIPTION: &str = "Apply a patch between *** Begin Patch and *** End Patch to create, update, move or delete files.\n\nSubmit a complete patch from *** Begin Patch through *** End Patch. An optional *** Domain: <domain> line goes immediately after *** Begin Patch. Omit it for workspace. In an SSH session, use host for the Studio machine or choose another available domain from Platform. Each file operation uses *** Add File: <path>, *** Delete File: <path>, or *** Update File: <path> (optionally followed by *** Move to: <path>). In update hunks, prefix context with a space, deleted lines with `-`, and added lines with `+`. Preserve any leading `-` or `+` that belongs to the file content. Use this format instead of unified diff, *** File: metadata, or natural-language edit instructions. If a patch fails, read the target file again and build a smaller patch from the current content.";

pub fn definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::grammar(
        NAME,
        const { pl_agent_tool::checked_tool_description(DESCRIPTION) },
        "lark",
        pl_patch::APPLY_PATCH_LARK_GRAMMAR,
    )
    .expect("static patch definition")
}

/// Executes one patch with its routing header removed at its physical target
/// and returns ordered, structured facts.
/// This capability does not expose transport, workspace grants or file contents.
pub trait PatchExecutor: Send + Sync {
    fn execute_patch(
        &self,
        cwd: String,
        patch: &str,
    ) -> impl Future<Output = Result<PatchReport, PatchFailure>> + Send;
}
impl<B: PatchBackend + Send + Sync> PatchExecutor for B {
    async fn execute_patch(&self, _cwd: String, patch: &str) -> Result<PatchReport, PatchFailure> {
        pl_patch::apply_patch(patch, self)
            .await
            .map(|outcome| outcome.report(self))
            .map_err(|error| {
                error.failure().cloned().unwrap_or_else(|| PatchFailure {
                    diagnostic: error.to_string(),
                    applied_changes: Vec::new(),
                    changes_may_be_incomplete: false,
                })
            })
    }
}

pub struct PatchContext<B> {
    pub backend: B,
    pub cwd: String,
}

pub struct ApplyPatchTool<B> {
    definition: pl_agent_tool::ToolDefinition,
    backend: PhantomData<fn() -> B>,
}
impl<B> Default for ApplyPatchTool<B> {
    fn default() -> Self {
        Self {
            definition: pl_agent_tool::ToolDefinition::grammar(
                NAME,
                const {
                    pl_agent_tool::checked_tool_description(
                        "Apply a patch to create, update, move or delete files in the bound workspace.\n\n\
                         Submit a complete patch from *** Begin Patch through *** End Patch. You may put \
                         *** Domain: workspace immediately after *** Begin Patch. Use *** Add File: <path>, \
                         *** Delete File: <path>, or *** Update File: <path> (optionally followed by *** Move to: <path>).",
                    )
                },
                "lark",
                pl_patch::APPLY_PATCH_LARK_GRAMMAR,
            )
            .expect("static workspace patch definition"),
            backend: PhantomData,
        }
    }
}

impl<B: PatchExecutor + 'static> pl_agent_tool::Tool for ApplyPatchTool<B> {
    type Input = String;
    type Context = PatchContext<B>;
    type Output = PatchOutput;
    type Error = PatchFailure;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        patch: String,
        context: Self::Context,
    ) -> Result<PatchOutput, PatchFailure> {
        let (domain, patch) =
            pl_patch::split_patch_domain(&patch).map_err(|error| PatchFailure {
                diagnostic: error.to_string(),
                applied_changes: Vec::new(),
                changes_may_be_incomplete: false,
            })?;
        if let Some(domain) = domain
            && domain != "workspace"
        {
            return Err(PatchFailure {
                diagnostic: format!(
                    "patch domain '{domain}' is unavailable; this standalone tool only supports 'workspace'"
                ),
                applied_changes: Vec::new(),
                changes_may_be_incomplete: false,
            });
        }
        apply_patch(&context.backend, context.cwd, &patch).await
    }
}

/// Applies a patch whose routing header has been removed, preserving
/// `pl-patch`'s ordered partial-failure diagnostics.
pub async fn apply_patch<B: PatchExecutor>(
    backend: &B,
    cwd: String,
    patch: &str,
) -> Result<PatchOutput, PatchFailure> {
    let report = backend.execute_patch(cwd.clone(), patch).await?;
    Ok(report.into_output(cwd))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_agent_tool::{InputFormat, Tool};
    use std::{
        pin::pin,
        task::{Context, Poll, Waker},
    };

    #[test]
    fn author_declares_the_optional_domain_in_the_raw_patch() {
        let definition = definition();
        let description = definition.description();
        for text in ["*** Domain: <domain>", "workspace", "host", "Platform"] {
            assert!(description.contains(text), "{description}");
        }
        assert!(!description.contains("FREEFORM"));
        assert!(!description.contains("JSON"));
        let InputFormat::Grammar { syntax, definition } = definition.input() else {
            panic!("expected a raw patch grammar");
        };
        assert_eq!(syntax, "lark");
        assert!(definition.contains("begin_patch domain_header?"));
        assert!(definition.contains("*** Domain: "));
    }

    #[test]
    fn standalone_tool_sends_only_workspace_patches_to_the_single_target() {
        struct Workspace;
        impl PatchExecutor for Workspace {
            async fn execute_patch(
                &self,
                cwd: String,
                patch: &str,
            ) -> Result<PatchReport, PatchFailure> {
                assert_eq!(cwd, "/work");
                assert_eq!(
                    patch,
                    "*** Begin Patch\n*** Add File: test.txt\n+ready\n*** End Patch"
                );
                Ok(PatchReport {
                    changes: vec![pl_patch::PatchChange::Add {
                        path: "test.txt".into(),
                    }],
                })
            }
        }
        let tool = ApplyPatchTool::default();
        for (header, succeeds) in [
            ("", true),
            ("*** Domain: workspace\n", true),
            ("*** Domain: host\n", false),
        ] {
            let patch =
                format!("*** Begin Patch\n{header}*** Add File: test.txt\n+ready\n*** End Patch");
            let context = PatchContext {
                backend: Workspace,
                cwd: "/work".into(),
            };
            let mut execution = pin!(tool.execute(patch, context));
            let Poll::Ready(result) = execution
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
            else {
                panic!("test workspace completes synchronously");
            };
            if succeeds {
                let output = result.unwrap();
                assert_eq!(output.cwd, "/work");
                assert_eq!(output.added, ["test.txt"]);
            } else {
                let failure = result.unwrap_err();
                assert!(failure.diagnostic.contains("'host' is unavailable"));
                assert!(failure.applied_changes.is_empty());
            }
        }
    }
}
