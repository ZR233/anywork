use super::{Classification, graph, metrics, rust};
use graph::Role;
use metrics::{Class, Counts, SpanClass};
use std::collections::BTreeMap;

#[test]
fn test_spans_separate_real_rust_code_with_raw_utf8_offsets() {
    let source = concat!(
        "\u{feff}#!/usr/bin/env rust-script\r\n",
        "fn 正常() {} #[cfg(all(test, unix))] mod spec {\r\n",
        "    #[test] fn example() {}\r\n",
        "} fn also_production() {}\r\n",
        "#[cfg_attr(test, derive(Debug))] struct Plain;\r\n",
        "#[cfg(any(test, feature = \"benchmarks\"))] fn public_for_bench() {}",
    );
    let scan = rust::scan(source.as_bytes());
    assert_eq!(scan.unknown, []);
    assert_eq!(scan.tests.len(), 1);
    let cut = &source[scan.tests[0].clone()];
    assert_eq!(
        cut,
        "#[cfg(all(test, unix))] mod spec {\r\n    #[test] fn example() {}\r\n}"
    );
    assert_eq!(
        scan.notes
            .iter()
            .map(|note| note.detail.as_str())
            .collect::<Vec<_>>(),
        [
            "#[cfg(all(test, unix))]",
            "#[cfg(any(test, feature = \"benchmarks\"))]"
        ]
    );

    let stats = metrics::measure(
        source.as_bytes(),
        Class::ProductionRust,
        &[SpanClass {
            class: Class::EmbeddedTest,
            byte_ranges: &scan.tests,
        }],
    );
    assert_eq!(
        stats.raw,
        Counts {
            files: 1,
            bytes: source.len(),
            loc: 6
        }
    );
    assert_eq!(
        stats.by_class[&Class::EmbeddedTest],
        Counts {
            files: 1,
            bytes: cut.len(),
            loc: 3
        }
    );
    assert_eq!(
        stats.by_class[&Class::ProductionRust],
        Counts {
            files: 1,
            bytes: source.len() - cut.len(),
            loc: 5,
        }
    );
    assert_eq!((stats.mixed_files, stats.mixed_lines), (1, 2));
}

#[test]
fn physical_lines_cover_empty_crlf_and_no_terminal_newline() {
    for (input, expected) in [
        ("", 0),
        ("\r\n", 1),
        ("x", 1),
        ("x\n", 1),
        ("x\n\n", 2),
        ("x\ry", 1),
    ] {
        let stat = metrics::measure(input.as_bytes(), Class::Other, &[]);
        assert_eq!(stat.raw.loc, expected, "{input:?}");
        assert_eq!(stat.raw.bytes, input.len());
        assert_eq!(stat.raw.files, 1);
    }
}

#[test]
fn cargo_roots_and_test_gates_decide_external_ownership_not_filenames() {
    let sources = [
        (
            "src/lib.rs",
            r#"
            #[cfg(all(test, target_os = "linux"))]
            #[path = "../outside/runner.rs"] mod gate;
            mod tests;
            #[cfg(test)] mod children { mod helper; }
            #[cfg_attr(test, derive(Debug))] struct AlsoProduction;
        "#,
        ),
        ("src/tests.rs", "pub fn production_despite_its_name() {}"),
        (
            "src/children/helper.rs",
            "fn unit_helper_without_attributes() {}",
        ),
        ("outside/runner.rs", "mod child;"),
        ("outside/child.rs", "fn unit_helper_without_attributes() {}"),
        (
            "specs/check.rs",
            r#"#[path = "../outside/runner.rs"] mod helper;"#,
        ),
        ("benchmark.rs", "fn main() {}"),
        ("build.rs", "fn main() {}"),
        ("unreferenced.rs", "fn unused() {}"),
    ];
    let files = BTreeMap::from_iter(
        sources.map(|(path, source)| (path.to_owned(), source.as_bytes().to_vec())),
    );
    let scans = BTreeMap::from_iter(
        files
            .iter()
            .map(|(path, bytes)| (path.clone(), rust::scan(bytes))),
    );
    let graph = graph::walk(
        &scans,
        &files,
        [
            ("src/lib.rs".into(), Role::Production),
            ("specs/check.rs".into(), Role::IntegrationTest),
            ("benchmark.rs".into(), Role::Benchmark),
            ("build.rs".into(), Role::Build),
        ],
    );
    let class = |path: &str| {
        Classification {
            path,
            bytes: &files[path],
            independent: false,
            runtime_path: None,
            package_manifest: None,
            scan: scans.get(path),
            reach: graph.rust.get(path),
            resource: None,
        }
        .classify()
        .0
    };
    for (path, expected) in [
        ("src/lib.rs", Class::ProductionRust),
        ("src/tests.rs", Class::ProductionRust),
        ("outside/runner.rs", Class::StandaloneTest),
        ("outside/child.rs", Class::StandaloneTest),
        ("src/children/helper.rs", Class::ExternalUnitTest),
        ("specs/check.rs", Class::StandaloneTest),
        ("benchmark.rs", Class::Benchmark),
        ("build.rs", Class::BuildScript),
        ("unreferenced.rs", Class::UnknownRust),
    ] {
        assert_eq!(class(path), expected, "{path}");
        assert!(
            graph
                .rust
                .get(path)
                .is_none_or(|reach| reach.notes.is_empty()),
            "{path}"
        );
    }
    assert!(
        graph.rust["outside/runner.rs"]
            .roles
            .contains(&Role::UnitTest)
    );
    assert!(
        !graph.rust["outside/runner.rs"]
            .roles
            .contains(&Role::Production)
    );
}

#[test]
fn nested_cfg_attr_and_opaque_or_unsupported_rust_are_visible() {
    let scan = rust::scan(
        br#"
        #[cfg_attr(not(test), cfg(any()))] fn only_test() {}
        #[cfg(any())] fn inactive() {}
        #[cfg(unsupported(test))] fn ambiguous() {}
        cfg_if! { if #[cfg(test)] { fn opaque() {} } }
    "#,
    );
    assert_eq!(scan.tests.len(), 1);
    assert_eq!(scan.inactive.len(), 1);
    assert_eq!(scan.opaque_macros, 1);
    assert_eq!(
        scan.notes.iter().map(|note| note.kind).collect::<Vec<_>>(),
        ["unsupported_cfg", "opaque_cfg_macro"]
    );
    let invalid = rust::scan(b"fn broken(");
    assert_eq!(invalid.notes[0].kind, "rust_parse_error");
    assert_eq!(invalid.unknown.len(), 1);
    assert_eq!(invalid.unknown[0], 0..10);
}

#[test]
fn whole_file_exclusions_have_evidence_and_leave_current_checkpoint_in_production() {
    use super::boundaries::{generated, migration, mixed_production_boundary, runtime_resource};

    let bridge = "code/anywork/rust/src/frb_generated.rs";
    assert!(
        generated(
            bridge,
            b"// This file is automatically generated, so please do not edit it.\n"
        )
        .is_some()
    );
    assert!(generated(bridge, b"pub fn handwritten() {}").is_none());
    assert!(migration("src/studio/storage/legacy_checkpoint/usage.rs").is_some());
    let current = "src/studio/storage/legacy_checkpoint/mod.rs";
    assert!(migration(current).is_none());
    assert!(mixed_production_boundary(current).is_some());
    assert!(runtime_resource("src/agent/prompts/delegation_common.md").is_some());
}
