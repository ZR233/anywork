//! Document/resource reading; activation is committed by the consuming host.
use crate::support::{SkillReader, SkillResourceLocation, ViewedSkill, is_main_skill_path};
use pl_agent_tool::typed::TypedTool;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Args {
    /// Project skill name.
    pub name: String,
    /// Optional support file under references/, templates/, scripts/, or assets/.
    pub file_path: Option<String>,
}
#[derive(Debug)]
pub struct Output<S, R> {
    pub viewed: ViewedSkill<S, R>,
    pub preview: String,
}
#[derive(Debug, thiserror::Error)]
pub enum ViewError<E: std::error::Error + 'static, S: std::fmt::Debug, R: std::fmt::Debug> {
    #[error("skill operation failed: {0}")]
    Read(#[source] E),
    #[error("skill usage could not be saved: {source}")]
    Record {
        #[source]
        source: E,
        output: Box<Output<S, R>>,
    },
    #[error(transparent)]
    Path(#[from] pl_skill_core::SkillCoreError),
}
#[derive(Debug)]
pub struct SkillView<S> {
    reader: S,
}
impl<S: SkillReader> SkillView<S> {
    pub fn new(reader: S) -> Self {
        Self { reader }
    }
}
impl<S: SkillReader> TypedTool for SkillView<S> {
    const NAME: &'static str = "skill_view";
    const DESCRIPTION: &'static str = "Read a named skill or one of its support files.\nCall tools.skill_view{name=skillName} and use the returned value directly. To read a support file, pass filePath relative to the skill. The text is retained in history.";
    type Args = Args;
    type Context = CancellationToken;
    type Output = Output<S::Summary, S::ResourceBase>;
    type Error = ViewError<S::Error, S::Summary, S::ResourceBase>;
    async fn execute(
        &self,
        input: Args,
        cancellation: CancellationToken,
    ) -> Result<Self::Output, Self::Error> {
        let document = self
            .reader
            .load(&input.name, cancellation.clone())
            .await
            .map_err(ViewError::Read)?;
        let read_hint =
            "Read support files through this skill view using `filePath` relative to the skill.";
        let resource_hint = match self.reader.resource_location(&document) {
            SkillResourceLocation::Directory { domain, path } => format!(
                "Directory {path:?} on execution domain {domain:?}. {read_hint} Run bundled scripts in that domain using paths under this directory."
            ),
            SkillResourceLocation::Url { url } => format!("Provider URL {url:?}. {read_hint}"),
            SkillResourceLocation::Provider => format!("Skill provider. {read_hint}"),
        };
        let resource = input
            .file_path
            .as_deref()
            .map(str::trim)
            .filter(|path| !is_main_skill_path(path));
        let (file_path, content) = match resource {
            Some(path) => {
                pl_skill_core::support_file_path(
                    path,
                    pl_skill_core::DEFAULT_ALLOWED_SUPPORT_DIRS,
                )?;
                (
                    path.to_owned(),
                    self.reader
                        .read_resource(&input.name, path, cancellation.clone())
                        .await
                        .map_err(ViewError::Read)?,
                )
            }
            None => (pl_skill_core::SKILL_FILE_NAME.into(), document.content),
        };
        let preview = format!(
            "Skill: {}\nResource: {file_path}\nSource: {resource_hint}\n\n{content}",
            document.name
        );
        let viewed = ViewedSkill {
            success: true,
            skill: document.summary,
            file_path,
            resource_base: document.resource_base,
            resource_hint,
            content,
        };
        let mut output = Output { viewed, preview };
        if let Err(source) = self.reader.record_view(&input.name, cancellation).await {
            output.viewed.success = false;
            return Err(ViewError::Record {
                source,
                output: Box::new(output),
            });
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::Document;
    use std::{
        future::Future,
        io,
        pin::pin,
        task::{Context, Poll, Waker},
    };

    struct Reader {
        location: SkillResourceLocation<'static>,
    }

    impl SkillReader for Reader {
        type Error = io::Error;
        type Summary = ();
        type ResourceBase = &'static str;

        async fn load(
            &self,
            name: &str,
            _: CancellationToken,
        ) -> Result<Document<(), Self::ResourceBase>, io::Error> {
            let resource_base = match self.location {
                SkillResourceLocation::Directory { path, .. } => path,
                SkillResourceLocation::Url { url } => url,
                SkillResourceLocation::Provider => "/looks/like/a/path",
            };
            Ok(Document {
                name: name.into(),
                summary: (),
                resource_base,
                content: "main document".into(),
            })
        }

        fn resource_location<'a>(
            &'a self,
            _: &'a Document<(), Self::ResourceBase>,
        ) -> SkillResourceLocation<'a> {
            self.location
        }

        async fn read_resource(
            &self,
            name: &str,
            path: &str,
            _: CancellationToken,
        ) -> Result<String, io::Error> {
            assert_eq!(name, "sample");
            assert_eq!(path, "references/guide.md");
            Ok("guide contents".into())
        }

        async fn record_view(&self, _: &str, _: CancellationToken) -> Result<(), io::Error> {
            Ok(())
        }
    }

    #[test]
    fn skill_view_reports_verified_locations_and_provider_only_sources() {
        for (location, source, path) in [
            (
                SkillResourceLocation::Directory {
                    domain: "host",
                    path: "/home/user/.agents/skills/sample",
                },
                "Directory \"/home/user/.agents/skills/sample\" on execution domain \"host\".",
                None,
            ),
            (
                SkillResourceLocation::Directory {
                    domain: "workspace",
                    path: "/repo/.agents/skills/sample",
                },
                "Directory \"/repo/.agents/skills/sample\" on execution domain \"workspace\".",
                Some("references/guide.md"),
            ),
            (
                SkillResourceLocation::Url {
                    url: "https://example.com/sample",
                },
                "Provider URL \"https://example.com/sample\".",
                None,
            ),
            (SkillResourceLocation::Provider, "Skill provider.", None),
        ] {
            let tool = SkillView::new(Reader { location });
            let input = Args {
                name: "sample".into(),
                file_path: path.map(str::to_owned),
            };
            let mut execution = pin!(tool.execute(input, CancellationToken::new()));
            let Poll::Ready(result) = execution
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
            else {
                panic!("test skill reader completes synchronously");
            };
            let output = result.unwrap();
            let hint = &output.viewed.resource_hint;
            assert!(hint.starts_with(source), "{hint}");
            assert!(hint.contains("`filePath`"));
            assert_eq!(
                hint.contains("Run bundled scripts"),
                matches!(location, SkillResourceLocation::Directory { .. })
            );
            assert!(!hint.contains("/looks/like/a/path"));
            let (file, body) = match path {
                Some(path) => (path, "guide contents"),
                None => ("SKILL.md", "main document"),
            };
            assert_eq!(output.viewed.content, body);
            assert_eq!(
                output.preview,
                format!("Skill: sample\nResource: {file}\nSource: {hint}\n\n{body}")
            );
        }
    }
}
