use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
};

/// Both bundled trees form one builtin resource bundle; the fingerprint must cover every file of
/// both trees so a change in either one republishes the whole product-owned directory.
const BUNDLED_TREES: [&str; 2] = ["assets/instructions", "assets/skills"];

fn files(root: &Path, directory: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("read bundled builtin resource directory") {
        let entry = entry.expect("read bundled builtin resource entry");
        let path = entry.path();
        // Directories and files are both tracked: a new or removed subdirectory must rebuild.
        println!("cargo:rerun-if-changed={}", path.display());
        if entry
            .file_type()
            .expect("read bundled builtin resource type")
            .is_dir()
        {
            files(root, &path, out);
        } else {
            out.push(
                path.strip_prefix(root)
                    .expect("relative bundled builtin resource path")
                    .into(),
            );
        }
    }
}
fn main() {
    let mut digest = Sha256::new();
    for tree in BUNDLED_TREES {
        let root = Path::new(tree);
        println!("cargo:rerun-if-changed={tree}");
        let tree_name = root
            .file_name()
            .expect("bundled tree name")
            .to_str()
            .expect("UTF-8 bundled tree name");
        let mut paths = Vec::new();
        files(root, root, &mut paths);
        paths.sort();
        for path in paths {
            let relative = path
                .to_str()
                .expect("UTF-8 bundled builtin resource path")
                .replace('\\', "/");
            // The tree name keeps identical relative paths in both trees unambiguous.
            let name = format!("{tree_name}/{relative}");
            let contents = fs::read(root.join(&path)).expect("read bundled builtin resource file");
            digest.update((name.len() as u64).to_le_bytes());
            digest.update(name.as_bytes());
            digest.update((contents.len() as u64).to_le_bytes());
            digest.update(&contents);
        }
    }
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(
        output.join("builtin_resources_fingerprint"),
        hex::encode(digest.finalize()),
    )
    .expect("write builtin resources fingerprint");
}
