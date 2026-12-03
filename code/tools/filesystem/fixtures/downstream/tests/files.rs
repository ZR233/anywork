//! A separate Cargo workspace: real calls without Anywork host feature unification.
use pl_agent_tool::Tool;
use pl_patch::{PatchBackend, PatchError, PatchPathDisplay, PatchResult};
use pl_tool_filesystem::apply_patch::{ApplyPatchTool, PatchContext};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone)]
struct Files(PathBuf);
impl Files {
    fn path(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }
    fn parent(path: &Path) -> io::Result<()> {
        fs::create_dir_all(path.parent().unwrap())
    }
}

impl PatchPathDisplay for Files {
    fn display_path(&self, path: &Path) -> String {
        path.strip_prefix(&self.0)
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }
}

impl PatchBackend for Files {
    async fn resolve_existing(&self, path: &str) -> PatchResult<PathBuf> {
        let path = self.path(path);
        fs::metadata(&path).map_err(PatchError::new)?;
        Ok(path)
    }
    async fn resolve_for_write(&self, path: &str) -> PatchResult<PathBuf> {
        Ok(self.path(path))
    }
    async fn reject_symlink_write(&self, _path: &Path) -> PatchResult<()> {
        Ok(())
    }
    async fn ensure_file(&self, path: &Path) -> PatchResult<()> {
        if fs::metadata(path).map_err(PatchError::new)?.is_file() {
            Ok(())
        } else {
            Err(PatchError::new("expected file"))
        }
    }
    async fn read_to_string(&self, path: &Path) -> PatchResult<String> {
        fs::read_to_string(path).map_err(PatchError::new)
    }
    async fn read_optional_text(&self, path: &Path) -> PatchResult<Option<String>> {
        match fs::read_to_string(path) {
            Ok(content) => Ok(Some(content)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(PatchError::new(error)),
        }
    }
    async fn create_parent_dirs(&self, path: &Path) -> PatchResult<()> {
        Self::parent(path).map_err(PatchError::new)
    }
    async fn write_text(&self, path: &Path, content: &str) -> PatchResult<()> {
        fs::write(path, content).map_err(PatchError::new)
    }
    async fn remove_file(&self, path: &Path) -> PatchResult<()> {
        fs::remove_file(path).map_err(PatchError::new)
    }
}

#[test]
fn raw_patch_results_and_partial_failure_are_not_reexecuted() {
    futures::executor::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let files = Files(root.path().into());
        let tool = ApplyPatchTool::<Files>::default();
        let patch =
            "*** Begin Patch\n*** Add File: a\n+first\n*** Add File: b\n+second\n*** End Patch";
        let output = Tool::execute(
            &tool,
            patch.into(),
            PatchContext {
                backend: files.clone(),
                cwd: ".".into(),
            },
        )
        .await
        .unwrap();
        assert_eq!(output.added, ["a", "b"]);
        assert_eq!(output.changed_files, ["a", "b"]);
        assert_eq!(output.stdout, "apply_patch completed");
        assert_eq!(
            output.summary,
            "Success. Updated the following files:\nA a\nA b\n"
        );
        let patch = "*** Begin Patch\n*** Update File: a\n@@\n-first\n+changed\n*** Update File: b\n@@\n-not present\n+no\n*** End Patch";
        let error = Tool::execute(
            &tool,
            patch.into(),
            PatchContext {
                backend: files.clone(),
                cwd: ".".into(),
            },
        )
        .await
        .unwrap_err();
        assert!(error.diagnostic.contains("Changes applied before failure:"));
        assert!(error.diagnostic.contains("M a"));
        assert!(
            error
                .diagnostic
                .contains("Recovery: read the target file again")
        );
        assert_eq!(fs::read_to_string(files.path("a")).unwrap(), "changed\n");
        assert_eq!(fs::read_to_string(files.path("b")).unwrap(), "second\n");
        assert!(
            Tool::execute(
                &tool,
                r#"{"input":"not a raw patch"}"#.into(),
                PatchContext {
                    backend: files.clone(),
                    cwd: ".".into()
                }
            )
            .await
            .is_err()
        );
    });
}
