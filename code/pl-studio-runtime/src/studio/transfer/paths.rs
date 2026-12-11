use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use pl_remote_helper::{
    Executor, TargetPath,
    fs::transfer::{FileVersion, ReadRange},
};
use pl_tool::{
    workspace::{SessionFiles, WorkspaceMutability},
    workspace_file::ExecutorWorkspaceFileBackend,
};
use pl_tool_transfer::{
    BoundTransfer, Destination, DestinationEndpoint, Domain, ResolvedTransfer, Source,
    SourceEndpoint,
};

use super::{
    Port,
    directories::{self, Mode},
};

const REMOTE_STAGING: &str = ".anywork-transfer-staging";

impl Port {
    pub(super) fn host_root(&self) -> Result<PathBuf> {
        #[cfg(all(test, target_os = "linux"))]
        if let super::Remote::Test { host_root, .. } = &self.binding.remote {
            return Ok(host_root.clone());
        }
        let uploads = self
            .binding
            .store
            .session_attachment_uploads_dir(&self.binding.thread_id)?;
        Ok(uploads
            .parent()
            .and_then(Path::parent)
            .context("invalid Host uploads layout")?
            .into())
    }

    fn workspace_files(&self) -> Result<&SessionFiles> {
        self.binding
            .workspace
            .workspace()
            .session_files()
            .context("transfer has no workspace session paths")
    }

    fn workspace_backend(&self, executor: &Executor) -> Result<ExecutorWorkspaceFileBackend> {
        Ok(
            ExecutorWorkspaceFileBackend::new(executor.clone(), &self.binding.identity.root)?
                .with_workspace(self.binding.workspace.clone()),
        )
    }

    pub(super) async fn resolve(
        &self,
        source: &Source,
        destination: Destination,
        saved_source_path: Option<&str>,
    ) -> Result<ResolvedTransfer> {
        let authority = self.authority(source).await?;
        let workspace = self.binding.executor().await?;
        let host = self.binding.host.clone();
        let executor = |domain| match domain {
            Domain::Host => &host,
            Domain::Workspace => &workspace,
        };
        let (domain, path, filename) = match (source, authority) {
            (Source::AttachedSource { .. }, Some(authority)) => {
                // The store canonicalizes the authorized path and verifies its opened file.
                let path = host.path(utf8(&authority.path)?)?;
                (Domain::Host, path, authority.filename)
            }
            (Source::SessionPath { domain, path }, _) => {
                let target = self
                    .resolve_path(*domain, executor(*domain), path, false)
                    .await?;
                let filename = target
                    .as_str()
                    .rsplit(path_separators(executor(*domain)))
                    .next()
                    .context("source has no filename")?
                    .to_owned();
                (*domain, target, filename)
            }
            _ => anyhow::bail!("Host attachment authority is unavailable"),
        };
        ensure!(
            domain != destination.domain,
            "transfer requires different domains"
        );
        ensure!(
            saved_source_path.is_none_or(|saved| saved == path.as_str()),
            "bound source path changed"
        );
        let to = executor(destination.domain);
        let upload_path = match destination.domain {
            Domain::Host => self
                .host_root()?
                .join(SessionFiles::flat(&self.binding.thread_id).uploads()),
            Domain::Workspace => self.workspace_files()?.uploads(),
        };
        let root = self.domain_root(destination.domain, to)?;
        let uploads = to.join_path(&root, utf8(&upload_path)?)?;
        let staging_root = match destination.domain {
            Domain::Host => {
                let root = self
                    .binding
                    .store
                    .session_transfer_staging_dir(&self.binding.thread_id)?;
                to.path(utf8(&root)?)?
            }
            Domain::Workspace => to.join_path(
                &root,
                utf8(&self.workspace_files()?.temp().join(REMOTE_STAGING))?,
            )?,
        };
        let destination_path = match destination.path {
            Some(path) => Some(
                self.resolve_path(destination.domain, to, &path, true)
                    .await?,
            ),
            None => None,
        };
        Ok(ResolvedTransfer {
            source: SourceEndpoint {
                domain,
                executor: executor(domain).clone(),
                path,
                filename,
            },
            destination: DestinationEndpoint {
                domain: destination.domain,
                executor: to.clone(),
                path: destination_path,
                uploads,
                staging_root,
            },
        })
    }

    fn domain_root(&self, domain: Domain, executor: &Executor) -> Result<TargetPath> {
        Ok(match domain {
            Domain::Host => executor.path(utf8(&self.host_root()?)?)?,
            Domain::Workspace => executor.path(&self.binding.identity.root)?,
        })
    }

    async fn resolve_path(
        &self,
        domain: Domain,
        executor: &Executor,
        input: &str,
        write: bool,
    ) -> Result<TargetPath> {
        ensure!(
            !input.is_empty()
                && !input
                    .split(path_separators(executor))
                    .any(|part| part == ".."),
            "transfer path traverses its domain"
        );
        let root = self.domain_root(domain, executor)?;
        let requested = executor.join_path(&root, input)?;
        let relative = executor
            .relative_path(&root, &requested)?
            .context("transfer path is outside the assigned domain")?;
        let flat = SessionFiles::flat(&self.binding.thread_id);
        let files = if domain == Domain::Host {
            &flat
        } else {
            self.workspace_files()?
        };
        let parts: Vec<_> = relative
            .split(path_separators(executor))
            .filter(|part| !part.is_empty() && *part != ".")
            .collect();
        check_scope(executor, &parts, files, domain)?;
        let path = executor.join_path(&root, &parts.join("/"))?;
        let resolved = match domain {
            Domain::Host => {
                let host_path = Path::new(path.as_str());
                pl_tool::workspace::path_safety::validate_path_for_write_async(
                    self.binding.store.product().paths().home(),
                    host_path,
                )
                .await?;
                if write {
                    ensure!(
                        self.binding.workspace.workspace().mutability()
                            == WorkspaceMutability::ReadWrite,
                        "agent workspace is read-only"
                    );
                }
                let backend = ExecutorWorkspaceFileBackend::new(executor.clone(), root.as_str())?;
                backend.resolve_query_path(path.as_str(), !write).await?
            }
            Domain::Workspace => {
                let backend = self.workspace_backend(executor)?;
                if write {
                    backend.resolve_write_path(path.as_str()).await?
                } else {
                    backend.resolve_query_path(path.as_str(), true).await?
                }
            }
        };
        ensure!(
            executor.relative_path(&path, &resolved)?.as_deref() == Some("."),
            "transfer path changed physical identity"
        );
        Ok(resolved)
    }

    pub(super) async fn check_session_path(
        &self,
        domain: Domain,
        executor: &Executor,
        path: &TargetPath,
        write: bool,
    ) -> Result<()> {
        self.resolve_path(domain, executor, path.as_str(), write)
            .await?;
        Ok(())
    }

    pub(super) async fn prepare_target(&self, transfer: &BoundTransfer) -> Result<()> {
        let dest = &transfer.endpoints.destination;
        let path = dest.path.as_ref().context("missing transfer destination")?;
        let parent = dest
            .executor
            .parent_path(path)?
            .context("transfer destination has no parent")?;
        let default_uploads = dest
            .executor
            .relative_path(&dest.uploads, &parent)?
            .as_deref()
            == Some(".");
        match dest.domain {
            Domain::Host => {
                let anchor = self.binding.store.product().paths().home().to_owned();
                let staging = PathBuf::from(dest.staging_root.as_str());
                let uploads = default_uploads.then(|| PathBuf::from(dest.uploads.as_str()));
                self.storage
                    .spawn_blocking(move || {
                        directories::prepare_host(&anchor, &staging, Mode::Private)?;
                        if let Some(uploads) = uploads {
                            directories::prepare_host(&anchor, &uploads, Mode::Uploads)?;
                        }
                        Ok::<_, anyhow::Error>(())
                    })
                    .await??;
            }
            Domain::Workspace => {
                let root = self.domain_root(Domain::Workspace, &dest.executor)?;
                directories::prepare_workspace(
                    &dest.executor,
                    &root,
                    &dest.staging_root,
                    Mode::Private,
                )
                .await?;
                if default_uploads {
                    directories::prepare_workspace(
                        &dest.executor,
                        &root,
                        &dest.uploads,
                        Mode::Uploads,
                    )
                    .await?;
                }
            }
        }
        Ok(())
    }
}

fn check_scope(
    executor: &Executor,
    parts: &[&str],
    files: &SessionFiles,
    domain: Domain,
) -> Result<()> {
    let windows = executor.target_info().os == "windows";
    ensure!(
        !parts.is_empty()
            && !parts.iter().any(|part| {
                let part = part.to_ascii_lowercase();
                part == ".git"
                    || part == ".venv"
                    || part.starts_with(".anywork-")
                    || part.ends_with(".part")
                    || part.contains("manifest")
                    || (windows && (part.contains(':') || part.ends_with(['.', ' '])))
            }),
        "transfer path is reserved"
    );
    let within = |path: PathBuf| {
        parts.starts_with(
            &path
                .to_str()
                .expect("portable session paths")
                .split('/')
                .collect::<Vec<_>>(),
        )
    };
    let own_temp = within(files.temp());
    let own_artifacts = within(files.artifacts());
    ensure!(
        !within(files.commands()),
        "command capture is reserved for the execution owner"
    );
    ensure!(
        domain != Domain::Host || own_artifacts || own_temp,
        "Host transfer path is outside this session's controlled files"
    );
    ensure!(
        !parts
            .iter()
            .any(|part| part.eq_ignore_ascii_case(".anywork"))
            || own_temp
            || own_artifacts,
        "transfer path is outside this Thread's session files"
    );
    Ok(())
}

fn path_separators(executor: &Executor) -> &'static [char] {
    if executor.target_info().os == "windows" {
        &['/', '\\']
    } else {
        &['/']
    }
}

pub(super) async fn reject_file_alias(
    executor: &Executor,
    path: &TargetPath,
    source: &FileVersion,
) -> Result<()> {
    if let Some(metadata) = executor.fs().symlink_metadata(path).await? {
        ensure!(
            metadata.is_file && !metadata.is_symlink,
            "transfer destination is not a regular file"
        );
        let range = executor
            .fs()
            .read_range(ReadRange {
                path: path.as_str().into(),
                expected_version: None,
                offset: 0,
                length: 0,
            })
            .await?;
        ensure!(
            range.version.identity != source.identity,
            "transfer source and destination are the same physical file"
        );
    }
    Ok(())
}

pub(super) fn utf8(path: &Path) -> Result<&str> {
    path.to_str().context("transfer path is not UTF-8")
}
