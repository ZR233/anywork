use std::fs;
use std::path::{Path, PathBuf};

use pl_model::protocol::WireApi;

use super::{BackendKind, InstructionCatalog, StandalonePurpose};

fn builtin_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/instructions")
}

pub(crate) fn load_builtin_catalog() -> InstructionCatalog {
    InstructionCatalog::load_from_dir(&builtin_dir()).expect("valid builtin instruction assets")
}

fn copy_assets() -> tempfile::TempDir {
    let target = tempfile::tempdir().unwrap();
    for entry in fs::read_dir(builtin_dir()).unwrap() {
        let entry = entry.unwrap();
        let dest = target.path().join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            fs::create_dir(&dest).unwrap();
            fs::copy(entry.path().join("SKILL.md"), dest.join("SKILL.md")).unwrap();
        } else {
            fs::copy(entry.path(), dest).unwrap();
        }
    }
    target
}

#[test]
fn renders_base_and_standalone_from_the_validated_catalog_only() {
    let dir = copy_assets();
    let catalog = InstructionCatalog::load_from_dir(dir.path()).unwrap();
    dir.close().unwrap();
    let body = |name| catalog.document(name).unwrap().body.as_ref();

    assert_eq!(
        catalog.render_base(
            BackendKind::Native,
            Some(WireApi::Responses),
            Some(" \n"),
            true
        ),
        [
            body("host-contract"),
            body("native"),
            body("native-channels"),
            body("system"),
            body("delegation"),
            body("native-delegation")
        ]
        .join("\n\n"),
    );
    assert_eq!(
        catalog.render_base(
            BackendKind::Native,
            Some(WireApi::ChatCompletions),
            Some(" override "),
            false
        ),
        [
            body("host-contract"),
            body("native"),
            body("tagged-channels"),
            "override"
        ]
        .join("\n\n"),
    );
    assert_eq!(
        catalog.render_base(BackendKind::Acp, Some(WireApi::Responses), None, false),
        [body("host-contract"), body("acp"), body("system")].join("\n\n"),
    );
    assert_eq!(
        catalog.standalone(StandalonePurpose::Compaction),
        body("compact")
    );
    assert_eq!(
        catalog.standalone(StandalonePurpose::PermissionReview),
        body("permission-review"),
    );
}

#[test]
fn delegation_instructions_require_the_capability_and_match_the_backend() {
    let catalog = load_builtin_catalog();
    for (backend, expected, other) in [
        (BackendKind::Native, "native-delegation", "acp-delegation"),
        (BackendKind::Acp, "acp-delegation", "native-delegation"),
    ] {
        let solo = catalog.render_base(backend, None, None, false);
        assert!(!solo.contains("spawn_agent"));
        assert!(!solo.contains("agent_once"));
        assert!(!solo.contains("mcp__server__tool"));
        assert!(solo.contains("Stepdown Rule"));
        let delegated = catalog.render_base(backend, None, None, true);
        for name in ["delegation", expected] {
            let block = catalog.document(name).unwrap().body.as_ref();
            assert_eq!(delegated.matches(block).count(), 1);
            assert!(!solo.contains(block));
        }
        for common in [
            "spawn_agent",
            "send_message",
            "sessionOptions",
            "messageAccepted=false",
            "close_agent{target=agentId}",
        ] {
            assert!(delegated.contains(common), "{expected} lacks {common}");
        }
        for obsolete in ["按 `backend` 区分回执", "acpConfig", "skipEvaluation"] {
            assert!(!delegated.contains(obsolete), "{expected} uses {obsolete}");
        }
        assert!(!delegated.contains(catalog.document(other).unwrap().body.as_ref()));
    }
}

#[test]
fn automatic_delegation_keeps_the_same_workflow_before_each_model_preference() {
    use crate::DelegationPreference::{Balanced, Economy, Fast};

    let catalog = load_builtin_catalog();
    let body = |name| catalog.document(name).unwrap().body.as_ref();
    for (preference, goal) in [
        (Economy, "delegation-economy"),
        (Balanced, "delegation-balanced"),
        (Fast, "delegation-fast"),
    ] {
        assert_eq!(
            catalog.delegation_preference(preference),
            [body("delegation-common"), body(goal)].join("\n\n"),
        );
    }
}

#[test]
fn revision_follows_manifest_and_document_bytes_but_not_directory() {
    let a = copy_assets();
    let b = copy_assets();
    let initial = InstructionCatalog::load_from_dir(a.path()).unwrap();
    assert_eq!(
        initial.revision(),
        InstructionCatalog::load_from_dir(b.path())
            .unwrap()
            .revision()
    );

    let manifest = b.path().join("manifest.toml");
    let raw = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, format!("{raw}\n# Local manifest edit\n")).unwrap();
    assert_ne!(
        initial.revision(),
        InstructionCatalog::load_from_dir(b.path())
            .unwrap()
            .revision()
    );

    fs::write(manifest, raw).unwrap();
    let doc = b.path().join("compact/SKILL.md");
    let raw = fs::read_to_string(&doc).unwrap();
    fs::write(doc, format!("{raw}\nEdited compaction instructions.\n")).unwrap();
    let edited = InstructionCatalog::load_from_dir(b.path()).unwrap();
    assert_ne!(initial.revision(), edited.revision());
    assert!(
        edited
            .standalone(StandalonePurpose::Compaction)
            .ends_with("Edited compaction instructions.")
    );
}

#[test]
fn rejects_invalid_manifests_before_rendering() {
    let dir = copy_assets();
    let manifest = dir.path().join("manifest.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    for (old, new, diagnostic) in [
        ("schema_version = 2", "schema_version = 3", "schema_version"),
        (
            "name = \"downstep-rule\"",
            "name = \"test-quality\"",
            "duplicate skill guidance",
        ),
        (
            "document = \"skill-stepdown\"",
            "document = \"system\"",
            "duplicate guidance document",
        ),
        (
            r#"acp = ["delegation", "acp-delegation"]"#,
            "acp = []",
            "capability.delegation.acp must not be empty",
        ),
        ("[base]", "[base]\nunknown = []", "unknown field"),
        ("\nacp = [\"acp\"]", "", "missing field"),
        (
            "required = [\"host-contract\"]",
            "required = []",
            "base.required must not be empty",
        ),
        (
            "required = [\"host-contract\"]",
            "required = [\"host-contract\", \"host-contract\"]",
            "repeats document",
        ),
        (
            "default = [\"system\"]",
            "default = [\"host-contract\"]",
            "conflicts between slots",
        ),
        (
            "default = [\"system\"]",
            "default = [\"missing\"]",
            "missing [\"missing\"]; unreferenced [\"system\"]",
        ),
    ] {
        assert!(original.contains(old), "fixture missing {old}");
        fs::write(&manifest, original.replacen(old, new, 1)).unwrap();
        let error = InstructionCatalog::load_from_dir(dir.path()).unwrap_err();
        assert!(error.to_string().contains(diagnostic), "{error}");
    }
}

#[test]
fn rejects_unreferenced_directories_and_invalid_documents() {
    let dir = copy_assets();
    let extra = dir.path().join("unreferenced");
    fs::create_dir(&extra).unwrap();
    let error = InstructionCatalog::load_from_dir(dir.path()).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unreferenced [\"unreferenced\"]")
    );
    fs::remove_dir(extra).unwrap();

    let doc = dir.path().join("compact/SKILL.md");
    for raw in [
        "---\nname: compact\ndescription: Empty body\n---\n \n",
        "---\nname: different\ndescription: Mismatched directory\n---\n\nNonempty body\n",
    ] {
        fs::write(&doc, raw).unwrap();
        let error = InstructionCatalog::load_from_dir(dir.path()).unwrap_err();
        assert!(error.to_string().contains("compact"), "{error}");
    }
}

#[cfg(unix)]
#[test]
fn rejects_symbolic_root_and_manifest() {
    use std::os::unix::fs::symlink;
    let dir = copy_assets();
    let root_alias = dir.path().join("alias");
    symlink(dir.path(), &root_alias).unwrap();
    for path in [&root_alias, &root_alias.join(".")] {
        assert!(
            InstructionCatalog::load_from_dir(path)
                .unwrap_err()
                .to_string()
                .contains("symlinks")
        );
    }
    fs::remove_file(root_alias).unwrap();
    let manifest = dir.path().join("manifest.toml");
    let renamed = dir.path().join("other.toml");
    fs::rename(&manifest, &renamed).unwrap();
    symlink(renamed, manifest).unwrap();
    assert!(
        InstructionCatalog::load_from_dir(dir.path())
            .unwrap_err()
            .to_string()
            .contains("symlinks")
    );
}
