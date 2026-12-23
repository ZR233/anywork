use pl_tool::workspace::{SessionFiles, SessionTempBackend};
use std::path::Path;
#[tokio::main(flavor = "current_thread")]
async fn main() {
    for sample in 0..3 {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let files = SessionFiles::new("timing-owner");
        let neighbor = SessionFiles::new("timing-neighbor");
        put(root, neighbor.artifacts().join("keep"), b"neighbor");
        for directory in 0..16 {
            for file in 0..64 {
                put(
                    root,
                    files.root().join(format!("{directory}/nested/deep/{file}")),
                    b"disposable",
                );
            }
        }
        let started = std::time::Instant::now();
        SessionTempBackend::local(root)
            .await
            .unwrap()
            .remove_session(&files)
            .await
            .unwrap();
        println!(
            "SESSION_DIRECTORY_DELETE sample={sample} files=1024 elapsed_us={}",
            started.elapsed().as_micros()
        );
        assert!(!root.join(files.root()).exists());
        assert_eq!(
            std::fs::read(root.join(neighbor.artifacts()).join("keep")).unwrap(),
            b"neighbor"
        );
    }
}

fn put(root: &Path, path: impl AsRef<Path>, bytes: &[u8]) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}
