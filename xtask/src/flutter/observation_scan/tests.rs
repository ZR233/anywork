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
            DiagCode::UnsupportedTypeShape,
            "crate::bad_value_type".to_owned(),
        ),
        (DiagCode::DartTypeConflict, "crate::t_conflict_b".to_owned()),
        (
            DiagCode::DomainNameConflict,
            "crate::domain_conflict_b".to_owned(),
        ),
        (DiagCode::UndeterminedCfg, "crate root".to_owned()),
        (DiagCode::UndeterminedCfg, "crate root".to_owned()),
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
        vec![(DiagCode::UndeterminedCfg, "crate root".to_owned())]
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
            (DiagCode::UndeterminedCfg, "crate root".to_owned()),
            (DiagCode::GeneratedOutputCollision, "crate root".to_owned()),
        ]
    );
    // The missing and ambiguous modules are declared at the crate root and
    // their diagnostics carry the exact candidates; the undetermined
    // maybe_missing module fails at its cfg before any file is assumed absent;
    // a handwritten events_generated output
    // is an explicit collision (covered by the exact count above).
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
fn real_runtime_tree_requires_production_cfg_evidence() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../code/pl-studio-runtime/src/lib.rs");
    // A source-only scan has no platform/features evidence. It must not claim
    // a complete production inventory by silently skipping uncertain regions.
    let diagnostics = scan_observations(&root).expect_err("production cfg evidence is required");
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == DiagCode::UndeterminedCfg)
    );
}

fn scan_inline(source: &str) -> Result<Registry, Vec<Diagnostic>> {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lib.rs");
    std::fs::write(&root, source).unwrap();
    scan_observations(&root)
}

#[test]
fn nominal_applications_reach_registry_from_every_type_binding() {
    let registry = scan_inline(
        r#"
        export_observation! {
            id: "generic.explicit.v1", domain: explicit,
            source: owner(remote::open), delivery: Latest, expose: [frb],
            key: Key<()>, value: ObservedResource<Vec<StudioRecoveryIssue>>,
            codec: Codec<Key<()>, Vec<StudioRecoveryIssue>>,
            frame: Frame<ObservedResource<Vec<StudioRecoveryIssue>>>,
            dart: {
                type: "dto.ObservedResource<List<dto.StudioRecoveryIssue>>",
                imports: [("package:anywork_client/dto.dart", "dto")],
            },
        }
        fn open(key: Vec<AgentKey>)
            -> std::result::Result<Obs<ObservedResource<Vec<StudioRecoveryIssue>>>, Error> {}
        export_observation! {
            id: "generic.owner.v1", domain: owner,
            source: owner(self::open), delivery: Latest, expose: [rust],
        }
        channel_family! {
            pub Updates: Key<Vec<AgentKey>> => ObservedResource<Vec<StudioRecoveryIssue>>, Latest
        }
        export_observation! {
            id: "generic.family.v1", domain: family,
            source: family(Updates), expose: [rust],
        }
        "#,
    )
    .expect("supported nominal applications must reach the registry");
    let expected = "ObservedResource<Vec<StudioRecoveryIssue>>";
    for id in [
        "generic.explicit.v1",
        "generic.owner.v1",
        "generic.family.v1",
    ] {
        assert_eq!(export(&registry, id).value.to_string(), expected);
    }
    let explicit = export(&registry, "generic.explicit.v1");
    assert_eq!(explicit.key.to_string(), "Key<()>");
    assert_eq!(
        explicit.codec.as_ref().unwrap().to_string(),
        "Codec<Key<()>, Vec<StudioRecoveryIssue>>"
    );
    assert_eq!(
        explicit.frame.as_ref().unwrap().to_string(),
        "Frame<ObservedResource<Vec<StudioRecoveryIssue>>>"
    );
    let owner = export(&registry, "generic.owner.v1");
    assert_eq!(owner.key.to_string(), "Vec<AgentKey>");
    assert!(matches!(
        owner.binding,
        SourceBinding::OwnerFn {
            key: BindingOrigin::Signature,
            value: BindingOrigin::Signature,
            ..
        }
    ));
    assert_eq!(
        export(&registry, "generic.family.v1").key.to_string(),
        "Key<Vec<AgentKey>>"
    );
    assert!(registry.summary().contains(&format!("value={expected}")));
    let records = registry.dart_binding_records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].rust_value, explicit.value);
    assert_eq!(records[0].rust_key, explicit.key);
    assert_eq!(records[0].dart, explicit.dart);
    assert!(records[0].to_string().contains(expected));
}

#[test]
fn vec_value_is_supported_syntax_instead_of_an_invalid_type_fixture() {
    let registry = scan_inline(
        r#"
        fn observe() -> Obs<BadValueTypeValue> {}
        export_observation! {
            id: "valid.vec.v1", domain: valid, source: owner(observe),
            delivery: Latest, value: Vec<BadValue>, expose: [rust],
        }
        "#,
    )
    .expect("Vec<BadValue> is supported syntax, not UnsupportedTypeShape");
    assert_eq!(
        export(&registry, "valid.vec.v1").value.to_string(),
        "Vec<BadValue>"
    );
    assert_eq!(
        registry.rust_type_validation(),
        super::ir::RustTypeValidation::SyntaxOnlyUnproven
    );
}

#[test]
fn syntax_collection_does_not_prove_rust_parameter_kinds_or_bindings() {
    for value in [
        "Array<COUNT>",
        "Array<count>",
        "Missing",
        "Missing<COUNT>",
        "Owner::Associated",
    ] {
        let registry = scan_inline(&format!(
            r#"
            const COUNT: usize = 3;
            const count: usize = 4;
            struct Array<const N: usize>;
            export_observation! {{
                id: "syntax.unproven.v1", domain: syntax, source: owner(remote::open),
                delivery: Latest, key: (), value: {value}, expose: [rust, frb, http],
                dart: {{ type: "dto.Value", imports: [("package:anywork_client/dto.dart", "dto")] }},
            }}
            "#
        ))
        .unwrap_or_else(|errors| panic!("{value}: {errors:?}"));
        assert_eq!(
            export(&registry, "syntax.unproven.v1").value.to_string(),
            value
        );
        assert_eq!(
            registry.rust_type_validation(),
            super::ir::RustTypeValidation::SyntaxOnlyUnproven,
            "{value}: successful syntax collection is not a Rust proof"
        );
        assert!(
            registry
                .summary()
                .contains("rust-validation=syntax-only-unproven")
        );
        assert_eq!(registry.dart_binding_records().len(), 1);
    }
    let diagnostics = scan_inline(
        r#"
        const COUNT: usize = 3;
        struct Array<const N: usize>;
        fn open() -> Obs<Fallback> {}
        export_observation! {
            id: "syntax.const.v1", domain: syntax, source: owner(open),
            delivery: Latest, key: (), value: Array<{COUNT}>, expose: [rust],
        }
        "#,
    )
    .expect_err("an explicit syn const argument is outside the syntax subset");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, DiagCode::UnsupportedTypeShape);
    assert_eq!(
        diagnostics[0].message,
        "unsupported generic argument: expected only nominal types or `()`"
    );
    assert!(diagnostics[0].location.is_some());
}

#[test]
fn nominal_structure_preserves_segments_arguments_and_raw_identifiers() {
    use super::ir::TypeRef;
    use std::collections::BTreeSet;

    let inputs = [
        ("Pair < A , B >", "Pair<A, B>"),
        ("Pair<B, A>", "Pair<B, A>"),
        ("Pair<A, C>", "Pair<A, C>"),
        ("Pair<A>::Tail<B>", "Pair<A>::Tail<B>"),
        ("Pair::Tail<A, B>", "Pair::Tail<A, B>"),
        ("::Pair<A, B>", "::Pair<A, B>"),
        ("Pair<>", "Pair<>"),
        ("Pair", "Pair"),
        ("()", "()"),
        ("::plain::Value", "::plain::Value"),
        ("r#type", "r#type"),
        (
            "::r#type<r#match::Leaf, ()>::Tail<Vec<Issue>>",
            "::r#type<r#match::Leaf, ()>::Tail<Vec<Issue>>",
        ),
    ];
    let mut types = Vec::new();
    for (input, expected) in inputs {
        let registry = scan_inline(&format!(
            "export_observation! {{
                id: \"shape.value.v1\", domain: shape,
                source: owner(remote::open), delivery: Latest, expose: [rust],
                key: (), value: {input},
            }}"
        ))
        .unwrap_or_else(|errors| panic!("{input}: {errors:?}"));
        let ty = export(&registry, "shape.value.v1").value.clone();
        assert_eq!(ty.to_string(), expected);
        types.push(ty);
    }
    assert_eq!(types.iter().collect::<BTreeSet<_>>().len(), inputs.len());
    assert!(types[0] < types[2], "argument order participates in Ord");
    assert!(matches!(types[7], TypeRef::Path(_)));
    assert!(matches!(types[8], TypeRef::Unit));
    assert!(matches!(types[9], TypeRef::Path(_)));
    assert!(matches!(types[10], TypeRef::Path(_)));
    assert_eq!(
        types[11]
            .dependencies()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        [
            "::r#type<r#match::Leaf, ()>::Tail<Vec<Issue>>",
            "r#match::Leaf",
            "()",
            "Vec<Issue>",
            "Issue",
        ]
    );
    // Whitespace is not an alternative type structure.
    let parsed: syn::Type = syn::parse_str("Pair<A,B>").unwrap();
    assert_eq!(super::decl::type_ref(&parsed).unwrap(), types[0]);
}

#[test]
fn unsupported_types_and_generic_argument_kinds_fail_with_locations() {
    for value in [
        "&Value",
        "_",
        "(A, B)",
        "dyn Trait",
        "<A as Trait>::Item",
        "Vec<'static>",
        "Array<3>",
        "Array<{ 3 }>",
        "Container<Item = A>",
        "Container<Item: Trait>",
        "Outer<Inner<'static>>",
        "Outer<fn(A) -> B>",
        "Outer<(A,)>",
        "Outer<&A>",
        "Outer<_>",
        "Outer<dyn Trait>",
        "Outer<[A; 3]>",
        "Fn(A) -> B",
    ] {
        let diagnostics = scan_inline(&format!(
            "export_observation! {{
                id: \"invalid.value.v1\", domain: invalid,
                source: owner(remote::open), delivery: Latest, expose: [rust],
                key: (), value: {value},
            }}"
        ))
        .expect_err(value);
        assert!(
            diagnostics.iter().any(|diagnostic| {
                diagnostic.code == DiagCode::UnsupportedTypeShape
                    && diagnostic
                        .location
                        .as_ref()
                        .is_some_and(|location| location.line > 0 && location.column > 0)
            }),
            "{value}: {diagnostics:?}"
        );
    }
}

#[test]
fn source_paths_do_not_gain_type_application_support() {
    for source in [
        "owner(open<Value>)",
        "owner(Outer<Value>::open)",
        "family(Updates<Value>)",
        "family(Outer<Value>::Updates)",
    ] {
        let diagnostics = scan_inline(&format!(
            "export_observation! {{
                id: \"invalid.source.v1\", domain: invalid,
                source: {source}, delivery: Latest, expose: [rust],
                key: (), value: Value,
            }}"
        ))
        .expect_err(source);
        assert_eq!(diagnostics.len(), 1, "{source}: {diagnostics:?}");
        assert_eq!(diagnostics[0].code, DiagCode::UnsupportedTypeShape);
        assert!(diagnostics[0].message.contains("source path"));
        assert!(diagnostics[0].location.is_some());
    }
}

#[test]
fn owner_wrapper_extraction_never_filters_away_non_type_arguments() {
    for wrapper in [
        "Obs<'static, Value>",
        "Obs<Value, 3>",
        "Obs<Value, Item = Other>",
        "Obs<Value, Item: Trait>",
        "Obs<Value, Other>",
        "Obs<>",
        "Result<'static, Obs<Value>, Error>",
        "Result<Obs<Value>, Error, 3>",
        "Result<Obs<Value>, Error, Item = Other>",
        "Result<Obs<Value>, Error, Item: Trait>",
        "Result<Obs<Value>>",
        "Result<Obs<'static, Value>, Error>",
        "Outer<'static>::Obs<Value>",
        "<Owner as Trait>::Obs<Value>",
        "<Owner as Trait>::Result<Obs<Value>, Error>",
    ] {
        let diagnostics = scan_inline(&format!(
            "fn open() -> {wrapper} {{}}
             export_observation! {{
                id: \"invalid.owner.v1\", domain: invalid,
                source: owner(open), delivery: Latest, expose: [rust],
             }}"
        ))
        .expect_err(wrapper);
        assert_eq!(diagnostics.len(), 1, "{wrapper}: {diagnostics:?}");
        assert_eq!(diagnostics[0].code, DiagCode::UndeterminedSource);
        assert!(diagnostics[0].location.is_some());
    }
}

#[test]
fn result_is_unwrapped_once_and_never_used_as_the_observation_carrier() {
    for (wrapper, reason) in [
        (
            "Result",
            "the syntactic Result wrapper requires exactly two type arguments",
        ),
        (
            "Result<Value>",
            "the syntactic Result wrapper requires exactly two type arguments",
        ),
        (
            "Result<Obs<Value>, 3>",
            "the syntactic Result wrapper requires exactly two type arguments",
        ),
        (
            "Result<'static, Obs<Value>, Error>",
            "the syntactic Result wrapper requires exactly two type arguments",
        ),
        (
            "Result<Result<Value>, Error>",
            "a nested Result is not an observation wrapper",
        ),
        (
            "Result<Result<Obs<Value>, Error>, Error>",
            "a nested Result is not an observation wrapper",
        ),
    ] {
        let diagnostics = scan_inline(&format!(
            "fn open() -> {wrapper} {{}}
             export_observation! {{
                 id: \"result.invalid.v1\", domain: result, source: owner(open),
                 delivery: Latest, expose: [rust],
             }}"
        ))
        .expect_err(wrapper);
        assert_eq!(diagnostics.len(), 1, "{wrapper}: {diagnostics:?}");
        assert_eq!(diagnostics[0].code, DiagCode::UndeterminedSource);
        assert_eq!(
            diagnostics[0].message,
            format!(
                "cannot determine key/value from `open`: {reason}; bind key and value explicitly"
            )
        );
        assert!(diagnostics[0].location.is_some());
    }
    // These are accepted syntactic conventions, not proof of std::Result
    // resolution (the shadow-qualified case intentionally makes this clear).
    for wrapper in [
        "Obs<Value>",
        "Result<Obs<Value>, Error>",
        "::std::result::Result<Obs<Value>, Error>",
        "shadow::Result<Obs<Value>, Error>",
        "r#Result<Obs<Value>, Error>",
    ] {
        let registry = scan_inline(&format!(
            "fn open() -> {wrapper} {{}}
             export_observation! {{
                 id: \"result.valid.v1\", domain: result, source: owner(open),
                 delivery: Latest, expose: [rust],
             }}"
        ))
        .unwrap_or_else(|errors| panic!("{wrapper}: {errors:?}"));
        let observation = export(&registry, "result.valid.v1");
        assert_eq!(observation.key.to_string(), "()");
        assert_eq!(observation.value.to_string(), "Value");
    }
}

#[test]
fn generic_owners_are_fatal_even_with_explicit_bindings() {
    for generics in ["<T>", "<'a>", "<const N: usize>"] {
        for bindings in ["", "key: (), value: Bound<Value>,"] {
            let diagnostics = scan_inline(&format!(
                "fn open{generics}() -> Obs<Value> {{}}
                 export_observation! {{
                    id: \"invalid.generic_owner.v1\", domain: invalid,
                    source: owner(open), delivery: Latest, expose: [rust],
                    {bindings}
                 }}"
            ))
            .expect_err("explicit bindings cannot make a generic function a valid owner");
            assert_eq!(
                diagnostics.len(),
                1,
                "{generics} {bindings}: {diagnostics:?}"
            );
            assert_eq!(diagnostics[0].code, DiagCode::GenericOwnerFunction);
            assert_eq!(
                diagnostics[0].message,
                "generic owner functions are not supported: `open` has type, lifetime, const or argument-position impl Trait \
                 parameters; explicit key/value bindings cannot make a generic function a valid owner"
            );
            assert!(diagnostics[0].location.is_some());
        }
    }
    let registry = scan_inline(
        r#"
        fn open(key: Vec<AgentKey>) -> Obs<Vec<Value>> {}
        export_observation! {
            id: "ordinary.generic_key.v1", domain: ordinary, source: owner(open),
            delivery: Latest, expose: [rust],
        }
        "#,
    )
    .expect("a generic type in a parameter is not a generic function");
    let observation = export(&registry, "ordinary.generic_key.v1");
    assert_eq!(observation.key.to_string(), "Vec<AgentKey>");
    assert_eq!(observation.value.to_string(), "Vec<Value>");
}

#[test]
fn argument_impl_trait_is_fatal_before_key_selection_or_explicit_fallback() {
    for parameters in [
        "key: impl Marker",
        "context: impl Marker",
        "key: &impl Marker",
        "context: &impl Marker",
        "key: Vec<impl Marker>",
        "context: Vec<impl Marker>",
        // The key itself would fail restricted inference first; a later
        // anonymous input still must prevent the explicit-binding fallback.
        "key: &AgentKey, context: &impl Marker",
    ] {
        for bindings in ["", "key: (), value: Bound<Value>,"] {
            let diagnostics = scan_inline(&format!(
                "fn open({parameters}) -> Obs<Value> {{}}
                 export_observation! {{
                     id: \"invalid.anonymous_owner.v1\", domain: invalid,
                     source: owner(open), delivery: Latest, expose: [rust],
                     {bindings}
                 }}"
            ))
            .expect_err("argument-position impl Trait is an anonymous generic owner");
            assert_eq!(
                diagnostics.len(),
                1,
                "{parameters} {bindings}: {diagnostics:?}"
            );
            assert_eq!(diagnostics[0].code, DiagCode::GenericOwnerFunction);
            assert_eq!(
                diagnostics[0].message,
                "generic owner functions are not supported: `open` has type, lifetime, const or argument-position impl Trait \
                 parameters; explicit key/value bindings cannot make a generic function a valid owner"
            );
            assert!(diagnostics[0].location.is_some());
        }
    }
}

#[test]
fn return_impl_trait_remains_recoverable_signature_inference() {
    for bindings in ["", "key: (), value: Bound<Value>,"] {
        let result = scan_inline(&format!(
            "fn open(key: Vec<AgentKey>) -> impl Marker {{}}
             export_observation! {{
                 id: \"return.opaque.v1\", domain: opaque,
                 source: owner(open), delivery: Latest, expose: [rust],
                 {bindings}
             }}"
        ));
        if bindings.is_empty() {
            let diagnostics = result.expect_err("opaque output needs explicit bindings");
            assert_eq!(diagnostics.len(), 1);
            assert_eq!(diagnostics[0].code, DiagCode::UndeterminedSource);
            assert_eq!(
                diagnostics[0].message,
                "cannot determine key/value from `open`: the return type must be an observation \
                 wrapper with exactly one type parameter, or Result<wrapper, E>; bind key and value explicitly"
            );
            assert!(diagnostics[0].location.is_some());
        } else {
            let registry =
                result.expect("return-position impl Trait does not make an owner generic");
            let observation = export(&registry, "return.opaque.v1");
            assert_eq!(observation.key.to_string(), "()");
            assert_eq!(observation.value.to_string(), "Bound<Value>");
            assert!(matches!(
                observation.binding,
                SourceBinding::OwnerFn {
                    key: BindingOrigin::Explicit,
                    value: BindingOrigin::Explicit,
                    ..
                }
            ));
        }
    }
}

#[test]
fn explicit_owner_bindings_still_override_unextractable_signatures() {
    for wrapper in [
        "Obs<'static, Value>",
        "Result<impl Observation<Value>, Error>",
        "Result<Result<Value>, Error>",
    ] {
        let registry = scan_inline(&format!(
            r#"
        fn open() -> {wrapper} {{}}
        export_observation! {{
            id: "explicit.owner.v1", domain: explicit,
            source: owner(open), delivery: Latest, expose: [rust],
            key: (), value: Bound<Value>,
        }}
        "#,
        ))
        .expect("the existing explicit binding escape hatch remains available");
        let observation = export(&registry, "explicit.owner.v1");
        assert_eq!(observation.key.to_string(), "()");
        assert_eq!(observation.value.to_string(), "Bound<Value>");
        assert!(matches!(
            observation.binding,
            SourceBinding::OwnerFn {
                key: BindingOrigin::Explicit,
                value: BindingOrigin::Explicit,
                ..
            }
        ));
    }
}

#[test]
fn generic_public_names_include_only_the_outer_nominal_name() {
    let source = r#"
        export_observation! {
            id: "names.first.v1", domain: names,
            source: owner(remote::first), delivery: Latest, expose: [rust],
            key: (), value: Pair<Shared>,
        }
        export_observation! {
            id: "names.second.v1", domain: names,
            source: owner(remote::second), delivery: Latest, expose: [rust],
            key: (), value: Shared,
        }
    "#;
    scan_inline(source).expect("an inner dependency is not a public export name");
    for value in ["Pair<Other>", "r#Pair<Other>", "Outer<Other>::Pair<Unit>"] {
        let diagnostics =
            scan_inline(&source.replace("value: Shared,", &format!("value: {value},")))
                .expect_err("outer names must still collide even with different type arguments");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code, DiagCode::DomainNameConflict);
        assert!(diagnostics[0].message.contains("`Pair`"));
    }
    let diagnostics = scan_inline(&format!(
        "{source}
         channel_family! {{ pub Pair: () => Other, Latest }}
         export_observation! {{
             id: \"names.family.v1\", domain: names, source: family(Pair), expose: [rust],
         }}"
    ))
    .expect_err("family names must also conflict with outer generic names");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, DiagCode::DomainNameConflict);
}

#[test]
fn rust_shape_prefilter_remains_conservative_across_scopes() {
    let diagnostics = scan_inline(
        r#"
        mod first {
            export_observation! {
                id: "shape.first.v1", domain: first, source: owner(remote::open),
                delivery: Latest, expose: [frb], key: (), value: Observed<Value>,
                dart: { type: "dto.First", imports: [("package:anywork_client/dto.dart", "dto")] },
            }
        }
        mod second {
            export_observation! {
                id: "shape.second.v1", domain: second, source: owner(remote::open),
                delivery: Latest, expose: [frb], key: (), value: Observed<Value>,
                dart: { type: "dto.Second", imports: [("package:anywork_client/dto.dart", "dto")] },
            }
        }
        "#,
    )
    .expect_err("equal syntax is still conservatively rejected, not resolved as equal identity");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, DiagCode::DartTypeConflict);
    assert!(
        diagnostics[0]
            .message
            .contains("lexical bindings may differ")
    );
    assert!(diagnostics[0].message.contains("analyzer phase"));
}

#[test]
fn effective_inactivity_precedes_item_and_impl_macro_diagnostics() {
    let inactive_attribute = scan_inline("#[cfg_attr(false, cfg(not()))]\ncfg_if! {}").unwrap_err();
    assert_eq!(
        located_codes(&inactive_attribute),
        vec![(DiagCode::UnsupportedMacro, "crate root".to_owned())]
    );
    for (body, active_code) in [
        ("#[unfamiliar] cfg_if! {}", DiagCode::UnsupportedMacro),
        (
            "#[unfamiliar] impl Owner { channel_family! {} }",
            DiagCode::NotModuleLevel,
        ),
    ] {
        let active = scan_inline(body).expect_err("the existing active macro policy still applies");
        assert!(active.iter().any(|d| d.code == active_code));
        for gate in [
            "#[cfg(false)]",
            "#[cfg(test)]",
            "#[cfg(not())] #[cfg(false)]",
            "#[cfg(false)] #[cfg(not())]",
        ] {
            scan_inline(&format!("{gate}\n{body}"))
                .expect("inactive item diagnostics must be suppressed");
        }
        scan_inline(&format!(
            "#[cfg(false)] mod hidden {{ #[cfg(not())] {body} }}"
        ))
        .expect("an inactive parent suppresses its entire inline subtree");
        scan_inline(&format!(
            "impl Owner {{ #[cfg(false)] channel_family! {{}} }}"
        ))
        .expect("the impl macro's own inactive cfg is respected");
    }
}

#[test]
fn file_inner_cfg_is_applied_after_rust_parsing_and_before_semantic_traversal() {
    scan_inline("#![cfg(test)]\n#[cfg(not())] cfg_if! {}")
        .expect("an inactive parsed file has no child semantic diagnostics");
    let invalid = scan_inline("#![cfg(false)]\nfn broken(").unwrap_err();
    assert!(invalid.iter().any(|d| d.code == DiagCode::RustParseError));
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lib.rs");
    std::fs::write(&root, "include!(\"part.rs\");").unwrap();
    std::fs::write(
        temp.path().join("part.rs"),
        "#![cfg(false)]\n#[unfamiliar] cfg_if! {}",
    )
    .unwrap();
    scan_observations(&root).expect("included files apply their own inner cfg");
    std::fs::write(&root, "mod part;").unwrap();
    scan_observations(&root).expect("out-of-line modules apply their own inner cfg");
    std::fs::write(temp.path().join("part.rs"), "#![cfg(false)]\nfn broken(").unwrap();
    let diagnostics = scan_observations(&root).unwrap_err();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == DiagCode::RustParseError)
    );
    std::fs::write(
        &root,
        "#[cfg(false)] mod missing;\n#[cfg(false)] include!(\"absent.rs\");",
    )
    .unwrap();
    scan_observations(&root).expect("inactive module/include targets are never required");
}

#[test]
fn unknown_activity_and_conditional_paths_fail_before_assuming_content() {
    for item in [
        "mod missing;",
        "include!(\"missing.rs\");",
        "struct Empty;",
        "fn unrelated() {}",
        "impl Owner { channel_family! {} }",
    ] {
        let diagnostics = scan_inline(&format!("#[cfg(feature = \"unknown\")]\n{item}"))
            .expect_err("unknown activity is not an empty successful inventory");
        assert_eq!(
            located_codes(&diagnostics),
            vec![(DiagCode::UndeterminedCfg, "crate root".to_owned())]
        );
        let location = diagnostics[0].location.as_ref().unwrap();
        assert_eq!((location.line, location.column), (1, 1));
    }
    let diagnostics =
        scan_inline("#[cfg_attr(feature = \"unknown\", path = \"missing.rs\")] mod part;")
            .expect_err("an unknown path cannot silently disappear");
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == DiagCode::ConditionalPathAttr)
    );
    scan_inline("#[cfg_attr(false, path = 123)] mod child {}")
        .expect("an inactive path attribute payload is not applied");
}

#[test]
fn recursive_cfg_attr_skips_non_injected_semantics_even_under_maybe() {
    for condition in ["false", "all()", "feature = \"x\""] {
        let source =
            format!("#[cfg_attr({condition}, cfg_attr(false, cfg(not())))] fn harmless() {{}}");
        let registry = scan_inline(&source).expect("the inner cfg is never injected");
        assert!(registry.exports().is_empty());
        for path in ["\"absent.rs\"", "123"] {
            let source =
                format!("#[cfg_attr({condition}, cfg_attr(false, path = {path}))] mod child {{}}");
            scan_inline(&source).expect("a non-injected nested path is not validated");
        }
    }
    scan_inline("#[cfg_attr(false, cfg)] fn harmless() {}")
        .expect("a non-injected cfg shape is not validated");
    scan_inline("#[cfg_attr(all(), cfg, cfg(false))] fn inactive() {}")
        .expect("an effective No suppresses buffered errors within the same cfg_attr");

    for condition in ["all()", "feature = \"x\""] {
        let source =
            format!("#[cfg_attr({condition}, cfg_attr(all(), cfg(not())))] fn invalid() {{}}");
        let diagnostics = scan_inline(&source).expect_err("an injected invalid cfg is not hidden");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == DiagCode::UnsupportedCfg)
        );
        assert!(diagnostics.iter().all(|d| d.location.is_some()));
    }
    let diagnostics = scan_inline("#[cfg_attr(feature = \"x\", cfg(false))] fn uncertain() {}")
        .expect_err("a potentially disabling cfg is still Maybe");
    assert_eq!(
        located_codes(&diagnostics),
        vec![(DiagCode::UndeterminedCfg, "crate root".to_owned())]
    );
}

#[test]
fn effective_nested_and_competing_paths_remain_fail_closed() {
    for attrs in [
        "#[cfg_attr(all(), cfg_attr(all(), path = \"absent.rs\"))]",
        "#[cfg_attr(all(), cfg_attr(all(), path = 123))]",
        "#[cfg_attr(feature = \"x\", cfg_attr(all(), path = \"absent.rs\"))]",
        "#[cfg_attr(all(), path = 123)]",
        "#[path = \"first.rs\"] #[cfg_attr(feature = \"x\", path = \"second.rs\")]",
        "#[cfg_attr(feature = \"x\", path = \"first.rs\")] #[path = \"second.rs\"]",
        "#[cfg_attr(all(), path = \"first.rs\", path = \"second.rs\")]",
    ] {
        let diagnostics = scan_inline(&format!("{attrs} mod child {{}}"))
            .expect_err("effective unsupported paths must not become Always or disappear");
        assert_eq!(
            located_codes(&diagnostics),
            vec![(DiagCode::ConditionalPathAttr, "crate root".to_owned())],
            "{attrs}"
        );
        assert!(diagnostics.iter().all(|d| d.location.is_some()));
        scan_inline(&format!("#[cfg(false)] {attrs} mod child {{}}"))
            .expect("an inactive subtree does not validate paths");
    }
}

#[test]
fn malformed_cfg_attribute_shapes_are_buffered_until_effective_activity() {
    for attr in [
        "#[cfg]",
        "#[cfg = \"not-a-predicate\"]",
        "#[cfg()]",
        "#[cfg[all()]]",
        "#[cfg(all(), any())]",
        "#[cfg_attr]",
        "#[cfg_attr = \"not-arguments\"]",
        "#[cfg_attr()]",
        "#[cfg_attr(all())]",
        "#[cfg_attr[all(), cfg(false)]]",
    ] {
        let source = format!("{attr} fn invalid() {{}}");
        let diagnostics = scan_inline(&source).expect_err("an active malformed cfg is not Always");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == DiagCode::UnsupportedCfg),
            "{attr}"
        );
        assert!(diagnostics.iter().all(|d| d.location.is_some()));
        for inactive in [
            format!("#[cfg(false)] {source}"),
            format!("{attr} #[cfg(false)] fn inactive() {{}}"),
            format!("#[cfg(false)] mod hidden {{ {source} }}"),
        ] {
            scan_inline(&inactive)
                .expect("effective No suppresses local cfg errors in either order");
        }
    }
}

#[test]
fn empty_cfg_attr_payload_is_legal_only_with_the_required_comma() {
    for condition in ["all()", "false", "feature = \"x\""] {
        for attrs in [
            format!("#[cfg_attr({condition},)]"),
            format!("#[cfg_attr(all(), cfg_attr({condition},))]"),
            format!("#[cfg_attr({condition}, cfg_attr(false,))]"),
        ] {
            let registry = scan_inline(&format!("{attrs} fn harmless() {{}}"))
                .expect("an empty payload is always harmless, including under Maybe");
            assert!(registry.exports().is_empty());
        }
        let diagnostics = scan_inline(&format!("#[cfg_attr({condition})] fn invalid() {{}}"))
            .expect_err("a condition without its comma is not cfg_attr syntax");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == DiagCode::UnsupportedCfg)
        );
    }
    scan_inline("#[cfg(all(),)] fn harmless() {}")
        .expect("a cfg predicate also permits its optional trailing comma");
}

#[test]
fn evaluated_predicate_operators_require_parentheses_recursively() {
    for attr in [
        "#[cfg(all[])]",
        "#[cfg(all{})]",
        "#[cfg(any[])]",
        "#[cfg(not[all()])]",
        "#[cfg(all(any{}))]",
        "#[cfg_attr(all[], path = \"chosen.rs\")]",
    ] {
        let diagnostics = scan_inline(&format!("{attr} mod missing;"))
            .expect_err("invalid predicates cannot select or read a module");
        assert_eq!(
            located_codes(&diagnostics),
            vec![
                (DiagCode::UnsupportedCfg, "crate root".to_owned()),
                (DiagCode::UndeterminedCfg, "crate root".to_owned()),
            ],
            "{attr}"
        );
        let invalid = diagnostics
            .iter()
            .find(|d| d.code == DiagCode::UnsupportedCfg)
            .unwrap();
        let location = invalid.location.as_ref().unwrap();
        assert_eq!(location.line, 1);
        assert!(
            location.column > 3,
            "the invalid inner predicate is located"
        );
        for source in [
            format!("#[cfg(false)] {attr} mod missing;"),
            format!("{attr} #[cfg(false)] mod missing;"),
        ] {
            scan_inline(&source).expect("effective No suppresses predicate semantics");
        }
    }
    scan_inline("#[cfg_attr(false, cfg(all[]))] fn harmless() {}")
        .expect("a non-injected cfg predicate is not evaluated");
    scan_inline("#[cfg_attr(false, cfg_attr(all[], path = 123))] mod child {}")
        .expect("a non-injected nested condition is not evaluated");
}

#[test]
fn maybe_modules_report_their_own_path_errors_without_descending() {
    let maybe = "#[cfg(feature = \"x\")]";
    for attrs in [
        "#[cfg_attr(all(), path = 123)]",
        "#[cfg_attr(all(), path = \"first.rs\")] #[cfg_attr(all(), path = \"second.rs\")]",
        "#[cfg_attr(all(), path = \"first.rs\", path = \"second.rs\")]",
        "#[cfg_attr(feature = \"y\", path = \"uncertain.rs\")]",
    ] {
        for prefix in [format!("{maybe} {attrs}"), format!("{attrs} {maybe}")] {
            // A bad child macro must never be traversed, and a missing module
            // must never reach resolution. Both shapes have the same attrs.
            for item in ["mod child;", "mod child { cfg_if! {} }"] {
                let diagnostics = scan_inline(&format!("{prefix} {item}"))
                    .expect_err("Maybe still checks this item's path semantics");
                assert_eq!(
                    located_codes(&diagnostics),
                    vec![
                        (DiagCode::ConditionalPathAttr, "crate root".to_owned()),
                        (DiagCode::UndeterminedCfg, "crate root".to_owned()),
                    ],
                    "{prefix} {item}"
                );
                assert!(diagnostics.iter().all(|d| d.location.is_some()));
                scan_inline(&format!("#[cfg(false)] {prefix} {item}"))
                    .expect("effective No suppresses both path and activity diagnostics");
            }
        }
    }
    let diagnostics = scan_inline(&format!(
        "{maybe} #[cfg_attr(all(), cfg_attr(false, path = 123))] mod child;"
    ))
    .expect_err("the non-injected path adds no error to Maybe");
    assert_eq!(
        located_codes(&diagnostics),
        vec![(DiagCode::UndeterminedCfg, "crate root".to_owned())]
    );
}

#[test]
fn source_io_distinguishes_missing_non_regular_and_hard_errors_without_fallback() {
    use crate::module_tree::{Edge, EdgeKind, Gate};
    use std::cell::Cell;
    use std::io;

    let edge = Edge {
        gate: Gate::ALWAYS,
        range: 0..0,
        inline: Vec::new(),
        kind: EdgeKind::Module {
            name: "child".into(),
            path: None,
        },
    };
    for edge_kind in [
        EdgeKind::Module {
            name: "child".into(),
            path: None,
        },
        EdgeKind::Module {
            name: "child".into(),
            path: Some("child_dir".into()),
        },
        EdgeKind::IncludeRust("part.rs".into()),
    ] {
        let error_edge = Edge {
            gate: Gate::ALWAYS,
            range: 0..0,
            inline: Vec::new(),
            kind: edge_kind,
        };
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::Other] {
            let calls = Cell::new(0);
            let error =
                super::walk::resolve_source_with("root/lib.rs", "root", &error_edge, &|_| {
                    calls.set(calls.get() + 1);
                    Err(io::Error::new(kind, "synthetic metadata failure"))
                })
                .unwrap_err();
            assert_eq!(error.code(), DiagCode::ModuleIo);
            assert!(error.to_string().contains("synthetic metadata failure"));
            assert_eq!(
                calls.get(),
                1,
                "no alternative path is probed after a hard error"
            );
        }
    }
    let missing = super::walk::resolve_source_with("root/lib.rs", "root", &edge, &|_| {
        Err(io::Error::from(io::ErrorKind::NotFound))
    })
    .unwrap_err();
    assert_eq!(missing.code(), DiagCode::ModuleResolution);
    let temp = tempfile::tempdir().unwrap();
    let non_regular = super::walk::resolve_source_with("root/lib.rs", "root", &edge, &|_| {
        std::fs::metadata(temp.path())
    })
    .unwrap_err();
    assert_eq!(non_regular.code(), DiagCode::NonRegularSource);

    let root = temp.path().join("lib.rs");
    std::fs::write(&root, "include!(\"not_a_file.rs\");").unwrap();
    std::fs::create_dir(temp.path().join("not_a_file.rs")).unwrap();
    let diagnostics = scan_observations(&root).unwrap_err();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == DiagCode::NonRegularSource)
    );
    let diagnostics = scan_observations(&temp.path().join("absent.rs")).unwrap_err();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code == DiagCode::ModuleResolution)
    );
}

#[test]
fn path_directory_fallback_keeps_a_complete_declaration_free_tree_empty() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("lib.rs");
    let directory = temp.path().join("child_dir");
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(
        &root,
        "#[path = \"child_dir\"] mod child;\ninclude!(\"part.rs\");",
    )
    .unwrap();
    std::fs::write(directory.join("mod.rs"), "pub fn unrelated() {}").unwrap();
    std::fs::write(temp.path().join("part.rs"), "const UNRELATED: u8 = 1;").unwrap();
    let registry =
        scan_observations(&root).expect("legal #[path] directory fallback still resolves");
    assert!(registry.exports().is_empty(), "{}", registry.summary());

    // A missing first candidate also permits the shared resolver's fallback.
    // This injects metadata results only; no filesystem permission is changed.
    use crate::module_tree::{Edge, EdgeKind, Gate};
    let edge = Edge {
        gate: Gate::ALWAYS,
        range: 0..0,
        inline: Vec::new(),
        kind: EdgeKind::Module {
            name: "child".into(),
            path: Some("child_dir".into()),
        },
    };
    let resolved =
        super::walk::resolve_source_with("root/lib.rs", "root", &edge, &|path| match path {
            "root/child_dir" => Err(std::io::ErrorKind::NotFound.into()),
            "root/child_dir/mod.rs" => std::fs::metadata(directory.join("mod.rs")),
            _ => panic!("unexpected fallback candidate: {path}"),
        })
        .unwrap();
    assert_eq!(
        resolved,
        ("root/child_dir/mod.rs".into(), "root/child_dir".into())
    );
}

#[test]
fn root_generated_marker_is_checked_at_the_real_scan_entry() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("target/xtask/observation-marker-tests");
    std::fs::create_dir_all(&base).unwrap();
    let temp = tempfile::Builder::new()
        .prefix("case-")
        .tempdir_in(base)
        .unwrap();
    let root = temp.path().join("lib.rs");
    let generated = temp.path().join("events_generated.rs");
    std::fs::write(&root, "mod events_generated;\n").unwrap();
    scan_observations(&root).expect("missing generated output is a clean checkout");
    let marker = super::walk::GENERATED_INDEX_MARKER;
    let valid = format!("{marker}\npub mod events {{}}\n");
    std::fs::write(&generated, &valid).unwrap();
    scan_observations(&root).expect("the emitter's exact marker and shape may be skipped");
    for bad in [
        format!("{marker} \npub mod events {{}}\n"),
        valid.replace('\n', "\r\n"),
        format!("\n{valid}"),
        format!("{marker}\nconst KEEP: u8 = 42;\n"),
    ] {
        std::fs::write(&generated, &bad).unwrap();
        let diagnostics = scan_observations(&root).expect_err("must not skip a foreign file");
        assert!(
            diagnostics
                .iter()
                .any(|d| d.code == DiagCode::GeneratedOutputCollision),
            "{diagnostics:?}"
        );
        assert_eq!(std::fs::read_to_string(&generated).unwrap(), bad);
    }
}
