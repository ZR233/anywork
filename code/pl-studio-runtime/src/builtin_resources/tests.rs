//! Behavioural coverage of the product-owned builtin resource directory.
//!
//! Every case uses one isolated Studio home and only the real embedded bundle; nothing here
//! substitutes bundled content or bypasses the disk read that both policies end on.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::{
    BACKUP_PREFIX, BuiltinResourceError, BuiltinResourcePolicy, BuiltinResources, Bundle,
    MANIFEST_FILE_NAME, STAGING_PREFIX, arm_staging_publish_failure,
};
use crate::studio::paths::StudioPaths;

fn isolated_paths(home: &Path) -> StudioPaths {
    StudioPaths::resolve(Some(home.to_path_buf())).expect("resolve isolated Studio paths")
}

fn bundled_files() -> BTreeMap<String, Vec<u8>> {
    Bundle::load()
        .expect("load the embedded bundle")
        .staged_files()
}

fn published_files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, directory: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(directory).expect("read a published directory") {
            let entry = entry.expect("read a published entry");
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let relative = path
                    .strip_prefix(root)
                    .expect("relative published path")
                    .to_str()
                    .expect("UTF-8 published path")
                    .replace('\\', "/");
                out.insert(relative, fs::read(&path).expect("read a published file"));
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files);
    files
}

fn leftovers(parent: &Path) -> Vec<String> {
    let mut names = fs::read_dir(parent)
        .expect("read the Studio directory")
        .map(|entry| entry.expect("read a Studio entry").file_name())
        .filter_map(|name| name.to_str().map(ToOwned::to_owned))
        .filter(|name| name.starts_with(STAGING_PREFIX) || name.starts_with(BACKUP_PREFIX))
        .collect::<Vec<_>>();
    names.sort();
    names
}

fn first_published_file(root: &Path, prefix: &str) -> PathBuf {
    published_files(root)
        .keys()
        .find(|relative| relative.starts_with(prefix))
        .map(|relative| root.join(relative))
        .expect("the bundle contains at least one file below the requested tree")
}

/// Rewrites one byte and restores the original modification time, so length and mtime stay equal.
fn tamper_same_length_and_mtime(path: &Path) {
    let original = fs::read(path).expect("read the tamper target");
    let modified = fs::metadata(path)
        .expect("inspect the tamper target")
        .modified()
        .expect("read the original modification time");
    let mut bytes = original.clone();
    let index = bytes
        .iter()
        .position(|byte| *byte != b'\n')
        .expect("the target has at least one non-newline byte");
    bytes[index] = if bytes[index] == b'#' { b'@' } else { b'#' };
    assert_eq!(bytes.len(), original.len());
    fs::write(path, &bytes).expect("write the tampered bytes");
    fs::File::options()
        .write(true)
        .open(path)
        .expect("open the tamper target")
        .set_modified(modified)
        .expect("restore the original modification time");
    assert_eq!(fs::read(path).expect("reread the tampered target"), bytes);
}

#[test]
fn first_publish_materializes_both_trees_and_the_manifest() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");

    assert_eq!(published.policy(), BuiltinResourcePolicy::Refresh);
    assert_eq!(published.root_dir(), paths.builtin_resources_dir());
    assert_eq!(
        published.instructions_dir(),
        paths.builtin_instructions_dir()
    );
    assert_eq!(published.skills_dir(), paths.system_skills_dir());
    assert!(published.instructions_dir().is_dir());
    assert!(published.skills_dir().is_dir());
    assert!(published.root_dir().join(MANIFEST_FILE_NAME).is_file());
    assert_eq!(published_files(published.root_dir()), bundled_files());
    assert!(!published.catalog_revision().is_empty());
    assert_eq!(BuiltinResources::bundle_fingerprint().len(), 64);
    assert!(leftovers(published.root_dir().parent().unwrap()).is_empty());
}

#[test]
fn a_second_refresh_without_changes_writes_nothing() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let first =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let second = BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh)
        .expect("unchanged refresh");
    assert_eq!(first.catalog_revision(), second.catalog_revision());
    assert_eq!(published_files(first.root_dir()), bundled_files());
    assert!(leftovers(first.root_dir().parent().unwrap()).is_empty());
}

#[test]
fn extra_files_and_directories_are_removed_on_the_next_refresh() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let stray_file = published.root_dir().join("stray.txt");
    let stray_directory = published.root_dir().join("stray-directory");
    fs::write(&stray_file, b"stray").expect("write a stray file");
    fs::create_dir_all(&stray_directory).expect("create a stray directory");
    fs::write(stray_directory.join("inner.txt"), b"stray").expect("write a stray nested file");

    BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("restoring refresh");

    assert!(!stray_file.exists());
    assert!(!stray_directory.exists());
    assert_eq!(published_files(published.root_dir()), bundled_files());
}

#[test]
fn a_removed_file_is_restored_on_the_next_refresh() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let target = first_published_file(published.root_dir(), "skills/");
    fs::remove_file(&target).expect("remove a published file");

    BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("restoring refresh");

    assert!(target.is_file());
    assert_eq!(published_files(published.root_dir()), bundled_files());
}

#[test]
fn a_modified_file_is_restored_on_the_next_refresh() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let target = first_published_file(published.root_dir(), "skills/");
    fs::write(&target, b"replaced by a shorter body").expect("modify a published file");

    BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("restoring refresh");

    assert_eq!(published_files(published.root_dir()), bundled_files());
}

#[test]
fn same_length_and_same_mtime_tampering_is_still_restored() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let target = first_published_file(published.root_dir(), "skills/");
    let before = fs::metadata(&target).expect("inspect the target");
    tamper_same_length_and_mtime(&target);
    let after = fs::metadata(&target).expect("inspect the tampered target");
    assert_eq!(before.len(), after.len());
    assert_eq!(
        before.modified().expect("original mtime"),
        after.modified().expect("tampered mtime")
    );

    BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("restoring refresh");

    assert_eq!(published_files(published.root_dir()), bundled_files());
}

#[test]
fn both_trees_are_republished_as_one_generation() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let skills_target = first_published_file(published.root_dir(), "skills/");
    fs::write(&skills_target, b"tampered skills generation").expect("tamper the skills tree");

    let refreshed = BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh)
        .expect("restoring refresh");

    // A change in one tree republishes the whole bundle, so the instruction tree cannot keep a
    // stale generation next to a fresh skills tree.
    assert_eq!(published_files(refreshed.root_dir()), bundled_files());
    let manifest = fs::read_to_string(refreshed.root_dir().join(MANIFEST_FILE_NAME))
        .expect("read the publish manifest");
    assert!(manifest.contains(BuiltinResources::bundle_fingerprint()));
}

#[test]
fn a_failed_publish_rolls_back_to_the_previous_tree() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let stray = published.root_dir().join("stray.txt");
    fs::write(&stray, b"stray").expect("write a stray file");
    let before = published_files(published.root_dir());

    arm_staging_publish_failure();
    let error = BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh)
        .expect_err("the injected publish failure must surface");

    assert!(matches!(error, BuiltinResourceError::Io { .. }), "{error}");
    assert_eq!(published_files(published.root_dir()), before);
    assert!(leftovers(published.root_dir().parent().unwrap()).is_empty());
}

#[test]
fn leftovers_of_an_interrupted_publish_are_recovered() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let parent = published
        .root_dir()
        .parent()
        .expect("Studio directory")
        .to_path_buf();
    let backup = parent.join(format!("{BACKUP_PREFIX}manual"));
    fs::rename(published.root_dir(), &backup).expect("simulate a crash before the swap");
    let staging = parent.join(format!("{STAGING_PREFIX}manual"));
    fs::create_dir_all(staging.join("instructions")).expect("simulate an abandoned staging tree");

    let recovered = BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh)
        .expect("recovering refresh");

    assert!(recovered.root_dir().is_dir());
    assert_eq!(published_files(recovered.root_dir()), bundled_files());
    assert!(leftovers(&parent).is_empty());
}

#[cfg(unix)]
#[test]
fn a_symlinked_builtin_root_is_rejected() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let studio = paths.home().join("studio");
    fs::create_dir_all(&studio).expect("create the Studio directory");
    let outside = temporary.path().join("outside");
    fs::create_dir_all(&outside).expect("create the outside directory");
    std::os::unix::fs::symlink(&outside, paths.builtin_resources_dir())
        .expect("link the builtin root outside the Studio home");

    let error = BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh)
        .expect_err("a symlinked builtin root must be rejected");

    assert!(
        matches!(error, BuiltinResourceError::UnsafePath { .. }),
        "{error}"
    );
    assert!(outside.is_dir());
}

#[cfg(unix)]
#[test]
fn a_symlink_inside_the_published_tree_is_rejected() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let outside = temporary.path().join("outside.txt");
    fs::write(&outside, b"outside").expect("write the outside file");
    let target = first_published_file(published.root_dir(), "skills/");
    fs::remove_file(&target).expect("remove the published file");
    std::os::unix::fs::symlink(&outside, &target).expect("link a published file outside the root");

    let error = BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh)
        .expect_err("a symlink inside the published tree must be rejected");

    assert!(
        matches!(error, BuiltinResourceError::UnsafePath { .. }),
        "{error}"
    );
    assert!(outside.is_file());
}

#[test]
fn preserve_reads_the_edited_disk_without_writing_anything() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let document = published.instructions_dir().join("system").join("SKILL.md");
    let mut edited = fs::read(&document).expect("read the instruction document");
    edited.extend_from_slice(b"\npreserve-marker\n");
    fs::write(&document, &edited).expect("edit the instruction document");
    let before = published_files(published.root_dir());
    let parent = published
        .root_dir()
        .parent()
        .expect("Studio directory")
        .to_path_buf();
    let staging = parent.join(format!("{STAGING_PREFIX}manual"));
    fs::create_dir_all(&staging).expect("create an abandoned staging directory");
    let legacy = paths.legacy_system_skills_dir();
    fs::create_dir_all(&legacy).expect("create the legacy system Skills directory");

    let preserved = BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Preserve)
        .expect("preserve must read the published tree");

    assert_eq!(preserved.policy(), BuiltinResourcePolicy::Preserve);
    assert_ne!(preserved.catalog_revision(), published.catalog_revision());
    assert_eq!(published_files(preserved.root_dir()), before);
    assert!(staging.is_dir());
    assert!(legacy.is_dir());
    let body = preserved
        .instructions()
        .document("system")
        .expect("the edited document is part of the catalog")
        .body
        .to_string();
    assert!(body.contains("preserve-marker"));
}

#[test]
fn preserve_rejects_a_missing_tree_without_creating_it() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());

    let error = BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Preserve)
        .expect_err("preserve must fail without a published tree");

    assert!(
        matches!(error, BuiltinResourceError::PreserveMissing { .. }),
        "{error}"
    );
    assert!(!paths.builtin_resources_dir().exists());
}

#[test]
fn a_normal_restart_restores_the_preserved_edits() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let published =
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");
    let original = fs::read(published.instructions_dir().join("system").join("SKILL.md"))
        .expect("read the original document");
    fs::write(
        published.instructions_dir().join("system").join("SKILL.md"),
        b"---\nname: system\ndescription: edited\n---\n\nedited body\n",
    )
    .expect("edit the instruction document");
    BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Preserve)
        .expect("preserve must read the edited tree");

    let restored = BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh)
        .expect("restoring refresh");

    assert_eq!(
        fs::read(restored.instructions_dir().join("system").join("SKILL.md"))
            .expect("read the restored document"),
        original
    );
    assert_eq!(restored.catalog_revision(), published.catalog_revision());
}

#[test]
fn the_legacy_system_skills_directory_is_removed_after_a_successful_publish() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let legacy = paths.legacy_system_skills_dir();
    fs::create_dir_all(legacy.join("legacy-skill")).expect("create the legacy directory");
    fs::write(legacy.join("legacy-skill").join("SKILL.md"), b"legacy")
        .expect("write a legacy document");
    let user_skill = paths
        .legacy_system_skills_dir()
        .parent()
        .expect("legacy parent")
        .join("user-skill");
    fs::create_dir_all(&user_skill).expect("create a sibling user skill");

    BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");

    assert!(!legacy.exists());
    assert!(user_skill.is_dir());
    assert!(legacy.parent().expect("legacy parent").is_dir());
}

#[cfg(unix)]
#[test]
fn a_symlinked_legacy_system_skills_directory_is_left_untouched() {
    let temporary = tempfile::tempdir().expect("isolated home");
    let paths = isolated_paths(temporary.path());
    let outside = temporary.path().join("outside");
    fs::create_dir_all(&outside).expect("create the outside directory");
    let legacy = paths.legacy_system_skills_dir();
    fs::create_dir_all(legacy.parent().expect("legacy parent")).expect("create the legacy parent");
    std::os::unix::fs::symlink(&outside, &legacy).expect("link the legacy directory outside");

    BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).expect("first publish");

    assert!(fs::symlink_metadata(&legacy).is_ok());
    assert!(outside.is_dir());
}

#[test]
fn preserve_rejects_invalid_builtin_skills_without_writing() {
    const DOCUMENT: &str = "skills/test-quality/SKILL.md";
    let cases: &[(&str, Option<&[u8]>)] = &[
        ("missing", None),
        ("frontmatter", Some(b"---\nname: [\n---\nbody")),
        (
            "wrong directory",
            Some(b"---\nname: another-skill\ndescription: valid\n---\nbody"),
        ),
        (
            "missing description",
            Some(b"---\nname: test-quality\ndescription: '   '\n---\nbody"),
        ),
        ("non UTF-8", Some(b"\xff")),
    ];
    for (case, content) in cases {
        let home = tempfile::tempdir().unwrap();
        let paths = isolated_paths(home.path());
        BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).unwrap();
        let root = paths.builtin_resources_dir();
        let document = root.join(DOCUMENT);
        match content {
            Some(content) => fs::write(document, content).unwrap(),
            None => fs::remove_file(document).unwrap(),
        }
        let before = published_files(&root);
        let error = BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Preserve);
        assert!(
            matches!(error, Err(BuiltinResourceError::PreserveCatalog { .. })),
            "{case}: {}",
            error
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default()
        );
        assert_eq!(published_files(&root), before, "{case}");
        assert!(leftovers(root.parent().unwrap()).is_empty(), "{case}");
    }
}

#[test]
fn refresh_validates_both_trees_before_replacing_an_existing_generation() {
    let home = tempfile::tempdir().unwrap();
    let paths = isolated_paths(home.path());
    BuiltinResources::prepare(&paths, BuiltinResourcePolicy::Refresh).unwrap();
    let root = paths.builtin_resources_dir();
    let before = published_files(&root);
    let mut invalid = Bundle::load().unwrap();
    *invalid
        .files
        .get_mut("skills/test-quality/SKILL.md")
        .unwrap() = b"invalid skill".to_vec();

    let result = super::refresh(&paths, &root, invalid);
    assert!(matches!(
        result,
        Err(BuiltinResourceError::BundledCatalog { .. })
    ));
    assert_eq!(published_files(&root), before);
    assert!(leftovers(root.parent().unwrap()).is_empty());
}
