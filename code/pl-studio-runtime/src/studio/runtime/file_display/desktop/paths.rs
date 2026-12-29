use std::path::{Path, PathBuf};

pub(super) fn mounted_file(root: &Path, relative: &str) -> Option<PathBuf> {
    // The caller has checked every remote component. Joining the whole POSIX
    // string would leave embedded '/' separators that SHParseDisplayName rejects.
    let mut path = root.to_owned();
    path.extend(relative.split('/'));
    fits_shell(&path).then_some(path)
}

pub(super) fn copy_directory(home: &Path, id: &str) -> PathBuf {
    home.join("cache").join("opened").join(id)
}

pub(super) fn copy_file(dir: &Path, filename: &str) -> Option<PathBuf> {
    if pl_remote_mount::component(filename) && filename.len() < 200 {
        let path = dir.join(filename);
        if fits_shell(&path) {
            return Some(path);
        }
    }
    // Only filenames with a launchable extension reach the copy operation.
    let (_, extension) = filename.rsplit_once('.')?;
    let path = dir.join(format!("file.{extension}"));
    fits_shell(&path).then_some(path)
}

#[cfg(windows)]
fn fits_shell(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    // The runner uses GetFileAttributesW without a verbatim path prefix.
    path.as_os_str().encode_wide().count() < windows_sys::Win32::Foundation::MAX_PATH as usize
}

#[cfg(not(windows))]
fn fits_shell(_: &Path) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_mount_and_copy_use_native_shell_separators() {
        let root = Path::new(if cfg!(windows) { "Z:\\" } else { "/mnt" });
        let file = mounted_file(root, "成果/图表 #1 + 20%.pdf").unwrap();
        let dir = copy_directory(root, "unique");
        assert_eq!(
            file.as_os_str(),
            root.join("成果").join("图表 #1 + 20%.pdf").as_os_str()
        );
        assert_eq!(
            dir.as_os_str(),
            root.join("cache").join("opened").join("unique").as_os_str()
        );
        assert_eq!(copy_file(&dir, "成果.txt").unwrap(), dir.join("成果.txt"));
    }

    #[cfg(windows)]
    #[test]
    fn shell_limit_counts_utf16_and_the_terminating_nul() {
        let root = Path::new("Z:\\");
        let fits = format!("{}/{}.pdf", "a".repeat(101), "😀".repeat(75));
        let long = format!("a{fits}");
        assert_eq!(
            root.join(&fits).to_str().unwrap().encode_utf16().count(),
            259
        );
        assert!(mounted_file(root, &fits).is_some());
        assert!(mounted_file(root, &long).is_none());
        let directory = root.join("a".repeat(102));
        let name = format!("{}.pdf", "b".repeat(150));
        assert_eq!(
            copy_file(&directory, &name).unwrap(),
            directory.join("file.pdf")
        );
        assert!(copy_file(&root.join("a".repeat(250)), "doc.pdf").is_none());
        for name in ["CON.pdf", "成果:报告.pdf", "a?.pdf"] {
            assert_eq!(copy_file(root, name).unwrap(), root.join("file.pdf"));
        }
    }
}
