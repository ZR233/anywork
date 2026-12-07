//! Black-box tests for the observation scan, driven from fixture trees.

use std::path::{Path, PathBuf};

use super::diag::DiagCode;
use super::ir::{BindingOrigin, Delivery, ExportObservation, SourceBinding};
use super::{Diagnostic, Registry, scan_observations};

fn export<'a>(registry: &'a Registry, id: &str) -> &'a ExportObservation {
    registry
        .exports()
        .iter()
        .find(|export| export.id == id)
        .unwrap_or_else(|| panic!("missing export {id}"))
}

fn fixture(root: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/flutter/observation_scan/testdata")
        .join(root)
}

fn scan(root: &str) -> Result<Registry, Vec<Diagnostic>> {
    scan_observations(&fixture(root))
}

fn located_codes(diagnostics: &[Diagnostic]) -> Vec<(DiagCode, String)> {
    let mut actual: Vec<(DiagCode, String)> = diagnostics
        .iter()
        .map(|diagnostic| {
            (
                diagnostic.code,
                diagnostic
                    .location
                    .as_ref()
                    .map(|location| location.module.to_string())
                    .unwrap_or_default(),
            )
        })
        .collect();
    actual.sort();
    actual
}

#[test]
fn happy_paths_resolve_every_module_form() {
    let registry = scan("basic/src/lib.rs").expect("the fixture scans cleanly");
    let expected = [
        (
            "alpha.plain.v1",
            "alpha",
            "latest",
            "AgentKey",
            "PlainValue",
            "rust+frb",
            "crate::plain",
            "plain.rs",
        ),
        (
            "alpha.root.v1",
            "alpha",
            "latest",
            "()",
            "RootValue",
            "frb",
            "crate root",
            "included_items.rs",
        ),
        (
            "alpha.sample.v1",
            "alpha",
            "broadcast",
            "AgentKey",
            "Sample",
            "frb",
            "crate::plain",
            "plain.rs",
        ),
        (
            "beta.inner.v1",
            "beta",
            "signal",
            "()",
            "InnerValue",
            "frb",
            "crate::inline_outer::inner",
            "inner.rs",
        ),
        (
            "beta.nested.v1",
            "beta",
            "latest",
            "NestedKey",
            "NestedValue",
            "rust",
            "crate::dir_mod::nested",
            "nested.rs",
        ),
        (
            "delta.leaf.v1",
            "delta",
            "latest",
            "LeafKey",
            "LeafValue",
            "frb",
            "crate::deep::mid::leaf",
            "leaf.rs",
        ),
        (
            "gamma.global.v1",
            "gamma",
            "latest",
            "()",
            "GlobalValue",
            "http",
            "crate::renamed",
            "custom_name.rs",
        ),
        (
            "gamma.helper.v1",
            "gamma",
            "latest",
            "HelperKey",
            "HelperValue",
            "rust",
            "crate::via_dir::helper",
            "helper.rs",
        ),
    ];
    assert_eq!(registry.exports().len(), expected.len());
    for (index, export) in registry.exports().iter().enumerate() {
        let (id, domain, delivery, key, value, expose, module, file) = expected[index];
        assert_eq!(export.id, id, "sorted position {index}");
        assert_eq!(export.domain, domain, "{id}");
        assert_eq!(export.delivery.to_string(), delivery, "{id}");
        assert_eq!(export.key.to_string(), key, "{id}");
        assert_eq!(export.value.to_string(), value, "{id}");
        let targets = export
            .expose
            .iter()
            .map(|target| target.as_str())
            .collect::<Vec<_>>()
            .join("+");
        assert_eq!(targets, expose, "{id}");
        assert_eq!(export.location.module.to_string(), module, "{id}");
        assert!(
            export.location.file.to_string_lossy().ends_with(file),
            "{id}: {}",
            export.location.file.display()
        );
        assert!(export.location.line >= 1, "{id}");
    }

    let plain = export(&registry, "alpha.plain.v1");
    assert!(matches!(
        &plain.binding,
        SourceBinding::OwnerFn { function, key, value, .. }
            if function.name == "observe_plain"
                && function.is_async
                && *key == BindingOrigin::Signature
                && *value == BindingOrigin::Signature
    ));
    let sample = export(&registry, "alpha.sample.v1");
    assert!(matches!(
        &sample.binding,
        SourceBinding::Family { family, .. }
            if family.broadcast_capacity == Some(128) && family.visibility == "pub"
    ));
    let nested = export(&registry, "beta.nested.v1");
    assert!(matches!(
        &nested.binding,
        SourceBinding::OwnerFn { key, value, .. }
            if *key == BindingOrigin::Explicit && *value == BindingOrigin::Explicit
    ));
    assert!(registry.summary().contains("alpha.plain.v1"));
}

#[test]
fn qualified_sources_require_explicit_bindings() {
    let registry = scan("external/src/lib.rs").expect("the fixture scans cleanly");
    assert_eq!(registry.exports().len(), 3);
    for export in registry.exports() {
        assert!(
            matches!(export.binding, SourceBinding::External { .. }),
            "{}",
            export.id
        );
    }
    let family = export(&registry, "ext.family.v1");
    assert_eq!(family.delivery, Delivery::Broadcast);
    assert_eq!(family.key.to_string(), "AgentKey");
    assert_eq!(family.value.to_string(), "Snapshot");
}

#[test]
fn invalid_declarations_fail_with_specific_diagnostics() {
    let Err(diagnostics) = scan("errors/src/lib.rs") else {
        panic!("the error fixture must not scan cleanly");
    };
    let expected = [
        (DiagCode::InvalidId, "crate::bad_id_upper".to_owned()),
        (DiagCode::InvalidId, "crate::bad_id_single".to_owned()),
        (DiagCode::InvalidDomain, "crate::bad_domain".to_owned()),
        (DiagCode::DuplicateId, "crate::dup_id_b".to_owned()),
        (DiagCode::DuplicateField, "crate::dup_field".to_owned()),
        (DiagCode::MissingField, "crate::missing_field".to_owned()),
        (
            DiagCode::DeclarationSyntax,
            "crate::unknown_field".to_owned(),
        ),
        (DiagCode::InvalidDelivery, "crate::bad_delivery".to_owned()),
        (
            DiagCode::InvalidExpose,
            "crate::bad_expose_token".to_owned(),
        ),
        (
            DiagCode::InvalidExpose,
            "crate::bad_expose_duplicate".to_owned(),
        ),
        (DiagCode::InvalidSource, "crate::bad_source_form".to_owned()),
        (DiagCode::InvalidSource, "crate::bad_source_kind".to_owned()),
        (
            DiagCode::RedundantDelivery,
            "crate::family_delivery".to_owned(),
        ),
        (
            DiagCode::RedundantTypeBinding,
            "crate::family_types".to_owned(),
        ),
        (
            DiagCode::MissingField,
            "crate::owner_missing_delivery".to_owned(),
        ),
        (
            DiagCode::UndeterminedSource,
            "crate::owner_not_found".to_owned(),
        ),
        (
            DiagCode::UndeterminedSource,
            "crate::generic_key".to_owned(),
        ),
        (
            DiagCode::UnsupportedTypeShape,
            "crate::bad_value_type".to_owned(),
        ),
        (DiagCode::DartTypeConflict, "crate::t_conflict_b".to_owned()),
        (
            DiagCode::DomainNameConflict,
            "crate::domain_conflict_b".to_owned(),
        ),
        (DiagCode::UndeterminedCfg, "crate::cfg_gated".to_owned()),
        (
            DiagCode::UndeterminedCfg,
            "crate::cfg_attr_gated".to_owned(),
        ),
        (DiagCode::NotModuleLevel, "crate::impl_level".to_owned()),
        (
            DiagCode::DeprecatedDeclaration,
            "crate::old_macro".to_owned(),
        ),
        (
            DiagCode::MissingDartReference,
            "crate::unit_value_frb".to_owned(),
        ),
    ];
    let mut expected = expected.to_vec();
    expected.sort();
    assert_eq!(located_codes(&diagnostics), expected);
    // Spot checks for the messages the generator and reviewers rely on.
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == DiagCode::DuplicateId
            && diagnostic.message.contains("err.dup.v1")
            && diagnostic.message.contains("crate::dup_id_a")
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == DiagCode::DartTypeConflict
            && diagnostic.message.contains("analyzer phase")
    }));
}

#[test]
fn test_modules_and_undetermined_files_do_not_hide_declarations() {
    let Err(diagnostics) = scan("cfg_gates/src/lib.rs") else {
        panic!("the undetermined-cfg fixture must fail");
    };
    assert_eq!(
        located_codes(&diagnostics),
        vec![(DiagCode::UndeterminedCfg, "crate::maybe_active".to_owned())]
    );
}

#[test]
fn module_resolution_failures_and_generator_outputs_are_isolated() {
    let Err(diagnostics) = scan("module_errors/src/lib.rs") else {
        panic!("the module-error fixture must fail");
    };
    assert_eq!(
        located_codes(&diagnostics),
        vec![
            (DiagCode::ModuleResolution, "crate root".to_owned()),
            (DiagCode::ModuleResolution, "crate root".to_owned()),
            (DiagCode::ModuleCycle, "crate::with_include".to_owned()),
        ]
    );
    // The missing and ambiguous modules are declared at the crate root and
    // their diagnostics carry the exact candidates; the undetermined
    // maybe_missing module and the generated events_generated output stay
    // silent (covered by the exact count above).
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == DiagCode::ModuleResolution
            && diagnostic.message.contains("missing conventional module")
    }));
    assert!(diagnostics.iter().any(|diagnostic| {
        diagnostic.code == DiagCode::ModuleResolution
            && diagnostic.message.contains("ambiguous conventional module")
    }));
}

#[test]
fn dart_binding_records_carry_resolvable_context() {
    let registry = scan("external/src/lib.rs").expect("the fixture scans cleanly");
    let records = registry.dart_binding_records();
    assert_eq!(records.len(), 2);
    let ids: Vec<&str> = records
        .iter()
        .map(|record| record.export_id.as_str())
        .collect();
    assert_eq!(ids, ["ext.alias.v1", "ext.family.v1"]);
    for record in &records {
        assert_eq!(record.declaring_module.to_string(), "crate::qualified");
        assert!(
            record
                .location
                .file
                .to_string_lossy()
                .ends_with("qualified.rs")
        );
        assert!(record.location.line >= 1);
    }
    let alias = &records[0];
    assert_eq!(alias.rust_key.to_string(), "AgentKey");
    assert_eq!(alias.rust_value.to_string(), "Alias");
    let family = &records[1];
    assert_eq!(family.rust_key.to_string(), "AgentKey");
    assert_eq!(family.rust_value.to_string(), "Snapshot");
}

#[test]
fn real_runtime_tree_scans_cleanly_without_declarations() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../code/pl-studio-runtime/src/lib.rs");
    // #802 has not landed real declarations yet: the production tree must
    // resolve completely and carry no exports. Update these expectations when
    // the owners start declaring export_observation!.
    match scan_observations(&root) {
        Ok(registry) => assert!(
            registry.exports().is_empty(),
            "unexpected exports:\n{}",
            registry.summary()
        ),
        Err(diagnostics) => panic!(
            "the real runtime tree must resolve cleanly:\n{}",
            diagnostics
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
}
