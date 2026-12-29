//! Desktop-only operations. Never publish mount paths through the network API.
use super::*;
use pl_tool::workspace_file::WorkspaceFileBackend;

mod paths;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DesktopAction {
    Status,
    Mount,
    Unmount,
    Text,
    Image,
    Open,
    Copy,
    Reveal,
}

pub struct DesktopFileRequest {
    pub thread_id: String,
    pub action: DesktopAction,
    pub path: String,
    pub document: Option<String>,
    pub connection: Option<String>,
    pub receipt: Option<(String, usize)>,
}

#[derive(Default)]
pub struct DesktopFileResult {
    pub connection: String,
    pub source: String,
    pub path: Option<PathBuf>,
    pub bytes: Vec<u8>,
    pub copy_reason: Option<String>,
    pub remote: bool,
    pub enabled: bool,
}

impl super::StudioFilesHandle<'_> {
    pub fn desktop_mount_enabled(self) -> Result<bool> {
        self.runtime.display_files().desktop_mount_enabled()
    }

    pub fn set_desktop_mount_enabled(self, enabled: bool) -> Result<()> {
        self.runtime
            .display_files()
            .set_desktop_mount_enabled(enabled)
    }

    pub async fn desktop_file(self, request: DesktopFileRequest) -> Result<DesktopFileResult> {
        self.runtime.display_files().desktop_file(request).await
    }
}

impl DisplayFiles<'_> {
    fn desktop_mount_enabled(&self) -> Result<bool> {
        Ok(self
            .reads
            .config
            .read()?
            .config
            .runtime
            .remote_mount_enabled
            .unwrap_or(true))
    }
    fn set_desktop_mount_enabled(&self, enabled: bool) -> Result<()> {
        let snapshot = self.reads.config.read()?;
        self.reads.config.update(snapshot.revision, |current| {
            let mut next = current.clone();
            next.runtime.remote_mount_enabled = (!enabled).then_some(false);
            Ok(next)
        })?;
        if !enabled {
            self.mounts.stop_all()
        }
        Ok(())
    }

    async fn desktop_file(&self, request: DesktopFileRequest) -> Result<DesktopFileResult> {
        use DesktopAction::*;
        let id = &request.thread_id;
        let member = self
            .reads
            .domain
            .published_member(id)?
            .context("Session unavailable")?;
        self.reads
            .ensure_member_read_access(id, &member.session.workspace_id)?;
        let binding = self.workspace_file_binding(id)?;
        let files = &binding.files;
        let executor = files.executor();
        let connection = executor.id().to_string();
        ensure!(
            request
                .connection
                .as_ref()
                .is_none_or(|expected| expected == &connection),
            crate::StudioError::new(
                crate::StudioErrorCode::Conflict,
                "Workspace connection changed. Reopen the document from the conversation.",
                false,
            )
        );
        let root = executor.path(files.canonical_path())?;
        let remote = !executor.is_local();
        let enabled = self.desktop_mount_enabled()?;
        let mut result = DesktopFileResult {
            connection,
            remote,
            enabled,
            ..Default::default()
        };
        if matches!(request.action, Status | Unmount) {
            if request.action == Unmount {
                self.mounts.unmount(executor, &root)
            }
            result.path = self.mounts.mounted(executor, &root);
            return Ok(result);
        }
        let canonical_root = executor.fs().canonicalize(&root).await?;
        ensure!(canonical_root == root, "Workspace root changed");
        let active = binding.active.clone();
        let mount = || async move {
            ensure!(
                remote && enabled && binding.full_root,
                "Network drive unavailable for this workspace"
            );
            self.mounts
                .mount(executor.clone(), canonical_root, id.clone(), active)
                .await
        };
        if request.action == Mount {
            result.path = Some(mount().await?);
            return Ok(result);
        }

        let receipt = request.receipt.is_some();
        let target = if let Some((item, index)) = request.receipt {
            let target = self.display_download_target(id, &item, index).await?;
            files.validate_deferred_file(&target).await?;
            target
        } else {
            let mut relative = request.path.as_str();
            let base = if let Some(source) = request.document {
                let source = files.resolve_query_path(&source, true).await?;
                let mut directory = executor
                    .parent_path(&source)?
                    .context("Missing document directory")?;
                // Walk only the verified document ancestry. Never collapse an
                // unverified child/.. pair or relax the backend's link policy.
                while let Some((component, rest)) = relative.split_once('/') {
                    match component {
                        "." => {}
                        ".." => {
                            directory = executor
                                .parent_path(&directory)?
                                .context("Missing parent directory")?;
                            ensure!(
                                executor.relative_path(&root, &directory)?.is_some(),
                                "File outside workspace"
                            );
                        }
                        _ => break,
                    }
                    ensure!(!rest.starts_with('/'), "Invalid relative path");
                    relative = rest;
                }
                directory
            } else {
                root.clone()
            };
            let path = executor.join_path(&base, relative)?;
            files.defer_file(path.as_str()).await?
        };
        let path = executor.path(&target.canonical_path)?;
        let relative = executor.relative_path(&root, &path)?;
        ensure!(relative.is_some() || receipt, "File outside workspace");
        let filename = path
            .as_str()
            .rsplit(['/', '\\'])
            .next()
            .context("Missing file name")?;
        result.source = target.canonical_path.clone();
        let check = || -> Result<()> {
            ensure!(
                (binding.active)() && !executor.is_closed(),
                "Workspace expired"
            );
            self.reads
                .ensure_member_read_access(id, &member.session.workspace_id)?;
            Ok(())
        };
        check()?;
        if matches!(request.action, Image | Text) {
            ensure!(target.size <= 32 * 1024 * 1024, "File too large to preview");
            let mut reader = files
                .open_deferred_file(&target)
                .await?
                .take(target.size + 1);
            tokio::select! {
                _=binding.cancel.cancelled()=>anyhow::bail!("Workspace closed"),
                read=reader.read_to_end(&mut result.bytes)=>{read?;}
            }
            ensure!(result.bytes.len() as u64 == target.size, "File changed");
            if request.action == Image {
                let (w, h) = image::ImageReader::new(std::io::Cursor::new(&result.bytes))
                    .with_guessed_format()?
                    .into_dimensions()?;
                ensure!(u64::from(w) * u64::from(h) <= 40_000_000, "Image too large");
            }
        } else if !remote && request.action != Copy {
            ensure!(
                request.action == Reveal || can_launch(filename),
                "Download this file to open it manually"
            );
            result.path = Some(PathBuf::from(path.as_str()));
        } else {
            ensure!(
                request.action == Reveal || can_launch(filename),
                "Download this file to open it manually"
            );
            let projected = relative.filter(|rel| rel.split('/').all(pl_remote_mount::component));
            if request.action != Copy
                && let Some(rel) = projected
            {
                let mapped = async {
                    let dir = mount().await?;
                    checked_mount_file(&dir, &rel, target.size).await
                };
                match mapped.await {
                    Ok(path) => result.path = Some(path),
                    Err(error) if request.action == Reveal => return Err(error),
                    Err(error) => result.copy_reason = Some(error.to_string()),
                }
            }
            if result.path.is_none() {
                ensure!(request.action != Reveal, "No network directory available");
                check()?;
                let dir = paths::copy_directory(
                    self.reads.store.product().paths().home(),
                    &uuid::Uuid::new_v4().simple().to_string(),
                );
                let target_path = paths::copy_file(&dir, filename)
                    .context("Independent copy path unavailable for the system shell")?;
                tokio::fs::create_dir_all(&dir).await?;
                let mut staged = StagedDestination::open(target_path.clone()).await?;
                let (_sender, pause) = watch::channel(false);
                let control = TransferControl {
                    pause,
                    user_cancel: &binding.cancel,
                    binding_cancel: &binding.cancel,
                };
                let copied = binding
                    .copy(&target, &mut staged.writer, control, |_, _| {})
                    .await;
                staged.writer.flush().await?;
                ensure!(copied? == Some(target.size), "Copy stopped");
                staged.writer.sync_all().await?;
                check()?;
                staged.commit().await?;
                result.path = Some(target_path);
                result.copy_reason.get_or_insert_with(String::new);
            }
        }
        files.validate_deferred_file(&target).await?;
        check()?;
        Ok(result)
    }
}

fn can_launch(filename: &str) -> bool {
    let Some((_, ext)) = filename.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "odt"
            | "ods"
            | "odp"
            | "pdf"
            | "csv"
            | "txt"
            | "md"
            | "markdown"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "bmp"
            | "tiff"
            | "mp3"
            | "mp4"
            | "wav"
            | "mov"
            | "mkv"
            | "psd"
            | "blend"
    )
}

async fn checked_mount_file(dir: &Path, relative: &str, size: u64) -> Result<PathBuf> {
    let path = paths::mounted_file(dir, relative)
        .context("Network file path too long for Windows Shell")?;
    // A ready volume can still have a stale directory listing.
    let metadata = tokio::fs::metadata(&path)
        .await
        .context("Access network file")?;
    ensure!(
        metadata.is_file() && metadata.len() == size,
        "Network file unavailable or out of date"
    );
    Ok(path)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn ready_volume_must_also_expose_the_expected_file() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("报告.pdf");
        let resolve = |size| super::checked_mount_file(root.path(), "报告.pdf", size);
        assert!(resolve(0).await.is_err());
        std::fs::create_dir(&path)?;
        assert!(resolve(path.metadata()?.len()).await.is_err());
        std::fs::remove_dir(&path)?;
        std::fs::write(&path, b"report")?;
        assert!(resolve(5).await.is_err());
        assert_eq!(resolve(6).await?, path);
        Ok(())
    }

    #[test]
    fn only_documents_and_media_launch() {
        for (name, expected) in [
            ("中文.XLSX", true),
            ("x.pdf.exe", false),
            ("shortcut.lnk", false),
            ("run.desktop", false),
            ("x.docx", true),
            ("x.cmd", false),
        ] {
            assert_eq!(super::can_launch(name), expected, "{name}");
        }
    }
}
