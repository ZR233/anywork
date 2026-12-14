use std::fs;
use std::path::{Path, PathBuf};

use pl_model::protocol::WireApi;

use super::{
    BackendKind, BuiltinRoleKey, InstructionCapabilities, InstructionCatalog, StandalonePurpose,
};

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
            body("delegation")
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
fn role_guidance_follows_applicable_slots_in_order() {
    let catalog = load_builtin_catalog();
    let root = BuiltinRoleKey::RootMain.as_str();
    let slots = [
        "role-main-native-skill",
        "role-main-subagent-skill",
        "role-main-communication-skill",
    ]
    .map(|name| catalog.document(name).unwrap().body.as_ref());
    let caps = InstructionCapabilities {
        skills_enabled: true,
        delegation_available: true,
        main_native_skill: true,
        main_subagent_skill: true,
        main_communication_skill: true,
        ..Default::default()
    };
    assert_eq!(
        catalog.render_role_guidance(BackendKind::Native, root, caps),
        Some(slots.join("\n\n"))
    );
    assert_eq!(
        catalog.render_role_guidance(BackendKind::Acp, root, caps),
        Some(slots[1..].join("\n\n")),
    );
    assert_eq!(
        catalog.render_role_guidance(
            BackendKind::Native,
            root,
            InstructionCapabilities {
                delegation_available: false,
                ..caps
            },
        ),
        Some([slots[0], slots[2]].join("\n\n")),
    );
    assert_eq!(
        catalog.render_role_guidance(
            BackendKind::Native,
            BuiltinRoleKey::RootFeishu.as_str(),
            caps
        ),
        None,
    );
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
        ("schema_version = 1", "schema_version = 2", "schema_version"),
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
