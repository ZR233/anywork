mod boundaries;
mod graph;
mod metrics;
mod rust;
mod snapshot;
#[cfg(test)]
mod tests;

use crate::module_tree::parent;
use anyhow::{Context, Result, ensure};
use boundaries::{RUNTIME, RUNTIME_DIR};
use graph::{Graph, Role};
use metrics::{Class, Metrics, SpanClass};
use rust::{Note, Scan};
use serde::Serialize;
use snapshot::in_dir;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufWriter, Write},
    path::Path,
};

#[derive(Serialize)]
struct Report<'a> {
    schema_version: u32,
    source: &'a snapshot::Source,
    scope: &'static str,
    runtime_package: &'static str,
    workspace_members: BTreeMap<String, Package>,
    nonmember_manifests: BTreeSet<&'a str>,
    totals: Totals,
    files: BTreeMap<&'a str, File<'a>>,
}

#[derive(Serialize)]
struct Package {
    manifest: String,
    declared_features: BTreeMap<String, Vec<String>>,
    targets: Vec<Target>,
}

#[derive(Serialize)]
struct Target {
    name: String,
    path: String,
    kinds: Vec<String>,
    required_features: Vec<String>,
}

#[derive(Default, Serialize)]
struct Totals {
    repository: Metrics,
    workspace: Metrics,
    workspace_rust: Metrics,
    runtime_package: Metrics,
    runtime_src_rust: Metrics,
}

#[derive(Serialize)]
struct File<'a> {
    workspace_manifest: Option<&'a str>,
    in_workspace: bool,
    in_runtime_src_rust: bool,
    classification_basis: &'a str,
    #[serde(flatten)]
    metrics: Metrics,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    ast_spans: Vec<SpanClass<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reached_from: Vec<&'a String>,
    #[serde(skip_serializing_if = "is_zero")]
    opaque_macro_invocations: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    notes: Vec<&'a Note>,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

pub(crate) fn run(rev: Option<&str>, worktree: bool) -> Result<()> {
    let snapshot = snapshot::read(rev, worktree)?;
    let (temp, metadata) = snapshot::metadata(&snapshot)?;
    let workspace = workspace_packages(temp.path(), metadata)?;
    drop(temp);
    let scans: BTreeMap<_, _> = snapshot
        .files
        .iter()
        .filter(|(path, bytes)| {
            path.ends_with(".rs") && boundaries::generated(path, bytes).is_none()
        })
        .map(|(path, bytes)| (path.clone(), rust::scan(bytes)))
        .collect();
    let roots = workspace
        .values()
        .flat_map(|package| package.targets.iter())
        .map(|target| (target.path.clone(), Role::from_target(&target.kinds)));
    let graph = graph::walk(&scans, &snapshot.files, roots);
    let report = report(&snapshot, workspace, &scans, &graph);
    let mut stdout = BufWriter::new(std::io::stdout().lock());
    serde_json::to_writer_pretty(&mut stdout, &report).context("write baseline JSON")?;
    writeln!(stdout)?;
    stdout.flush()?;
    Ok(())
}

fn workspace_packages(root: &Path, meta: snapshot::Metadata) -> Result<BTreeMap<String, Package>> {
    let packages = meta
        .packages
        .into_iter()
        .filter(|pkg| meta.workspace_members.contains(&pkg.id))
        .map(|pkg| {
            let manifest = snapshot::relative(root, &pkg.manifest_path)?;
            let mut targets = pkg
                .targets
                .into_iter()
                .map(|target| {
                    let mut kinds = target.kind;
                    kinds.sort();
                    Ok(Target {
                        name: target.name,
                        path: snapshot::relative(root, &target.src_path)?,
                        kinds,
                        required_features: target.required_features,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            targets.sort_by(|a, b| (&a.path, &a.kinds, &a.name).cmp(&(&b.path, &b.kinds, &b.name)));
            Ok((
                pkg.name,
                Package {
                    manifest,
                    declared_features: pkg.features,
                    targets,
                },
            ))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    ensure!(
        packages.len() == meta.workspace_members.len(),
        "Cargo workspace member identity mismatch"
    );
    ensure!(
        packages
            .get(RUNTIME)
            .is_some_and(|pkg| parent(&pkg.manifest) == RUNTIME_DIR),
        "snapshot does not have the expected Runtime workspace member {RUNTIME_DIR}"
    );
    Ok(packages)
}

fn report<'a>(
    snapshot: &'a snapshot::Snapshot,
    workspace: BTreeMap<String, Package>,
    scans: &'a BTreeMap<String, Scan>,
    graph: &'a Graph,
) -> Report<'a> {
    let members: BTreeMap<_, _> = workspace
        .iter()
        .map(|(name, package)| (package.manifest.as_str(), name.as_str()))
        .collect();
    let manifests: BTreeSet<_> = snapshot
        .files
        .keys()
        .map(String::as_str)
        .filter(|path| *path == "Cargo.toml" || path.ends_with("/Cargo.toml"))
        .collect();
    let nonmember_manifests = manifests
        .iter()
        .copied()
        .filter(|path| *path != "Cargo.toml" && !members.contains_key(path))
        .collect();

    let mut totals = Totals::default();
    let mut files = BTreeMap::new();
    for (path, bytes) in &snapshot.files {
        let package_manifest = containing_manifest(path, &manifests);
        let package = package_manifest.and_then(|manifest| members.get(manifest).copied());
        let independent =
            package.is_none() && package_manifest.is_some_and(|path| path != "Cargo.toml");
        let in_workspace =
            package.is_some() || matches!(path.as_str(), "Cargo.toml" | "Cargo.lock");
        let runtime_path = path
            .strip_prefix(RUNTIME_DIR)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|_| package == Some(RUNTIME));
        let in_runtime_src_rust =
            runtime_path.is_some_and(|path| in_dir(path, "src") && path.ends_with(".rs"));
        let scan = scans.get(path);
        let reach = graph.rust.get(path);
        let resource = graph.resources.get(path);
        let class_and_basis = Classification {
            path,
            bytes,
            independent,
            runtime_path,
            package_manifest,
            scan,
            reach,
            resource,
        };
        let (class, classification_basis) = class_and_basis.classify();

        let mut ast_spans = Vec::new();
        if matches!(class, Class::ProductionRust | Class::LegacyMigrationRust)
            && let Some(scan) = scan
        {
            // Known test ownership takes precedence over finer unknown syntax inside the test.
            for (class, ranges) in [
                (Class::UnknownRust, &scan.unknown),
                (Class::InactiveCfg, &scan.inactive),
                (Class::EmbeddedTest, &scan.tests),
            ] {
                if !ranges.is_empty() {
                    ast_spans.push(SpanClass {
                        class,
                        byte_ranges: ranges,
                    });
                }
            }
        }
        let metrics = metrics::measure(bytes, class, &ast_spans);
        totals.repository.add(&metrics);
        if in_workspace {
            totals.workspace.add(&metrics);
            if path.ends_with(".rs") {
                totals.workspace_rust.add(&metrics);
            }
        }
        if runtime_path.is_some() {
            totals.runtime_package.add(&metrics);
        }
        if in_runtime_src_rust {
            totals.runtime_src_rust.add(&metrics);
        }
        // Package names are already present as stable strings in the source manifest mapping.
        // Store the manifest path in the row so no report field borrows the report's own map.
        files.insert(
            path.as_str(),
            File {
                workspace_manifest: package.and(package_manifest),
                in_workspace,
                in_runtime_src_rust,
                classification_basis,
                metrics,
                ast_spans,
                reached_from: reach
                    .or(resource)
                    .map(|reached| reached.from.iter().collect())
                    .unwrap_or_default(),
                opaque_macro_invocations: scan.map_or(0, |scan| scan.opaque_macros),
                notes: scan
                    .into_iter()
                    .flat_map(|scan| &scan.notes)
                    .chain(reach.into_iter().flat_map(|reach| &reach.notes))
                    .collect(),
            },
        );
    }

    Report {
        schema_version: 1,
        source: &snapshot.source,
        scope: "static root-workspace target and feature union; no build, macro expansion, or dependency resolution",
        runtime_package: RUNTIME_DIR,
        workspace_members: workspace,
        nonmember_manifests,
        totals,
        files,
    }
}

fn containing_manifest<'a>(path: &str, manifests: &BTreeSet<&'a str>) -> Option<&'a str> {
    let mut dir = parent(path);
    loop {
        let candidate = if dir.is_empty() {
            "Cargo.toml".to_owned()
        } else {
            format!("{dir}/Cargo.toml")
        };
        if let Some(&manifest) = manifests.get(candidate.as_str()) {
            return Some(manifest);
        }
        if dir.is_empty() {
            return None;
        }
        dir = parent(dir);
    }
}

struct Classification<'a> {
    path: &'a str,
    bytes: &'a [u8],
    independent: bool,
    runtime_path: Option<&'a str>,
    package_manifest: Option<&'a str>,
    scan: Option<&'a Scan>,
    reach: Option<&'a graph::Reach>,
    resource: Option<&'a graph::Reach>,
}

impl Classification<'_> {
    fn classify(&self) -> (Class, &'static str) {
        if let Some(reason) = boundaries::generated(self.path, self.bytes) {
            return (Class::Generated, reason);
        }
        if self.independent {
            return (
                Class::IndependentCargoPackage,
                "nearest Cargo manifest is outside the root workspace's member set",
            );
        }
        if let Some(scan) = self.scan {
            if let Some((class, reason)) = auxiliary(self.reach) {
                return (class, reason);
            }
            if !scan.gate.allows(false) && !scan.gate.allows(true) {
                return (
                    Class::InactiveCfg,
                    "file-level cfg disables both normal and test builds",
                );
            }
            if self
                .reach
                .is_some_and(|reach| reach.roles.contains(&Role::Production))
            {
                if let Some(reason) = self.runtime_path.and_then(boundaries::migration) {
                    return (Class::LegacyMigrationRust, reason);
                }
                return (
                    Class::ProductionRust,
                    self.runtime_path.and_then(boundaries::mixed_production_boundary)
                        .unwrap_or("reachable from a Cargo library/binary target without requiring cfg(test)"),
                );
            }
            return (
                Class::UnknownRust,
                "no static Rust path from a root-workspace Cargo target",
            );
        }

        if let Some(reason) = self.runtime_path.and_then(boundaries::migration) {
            return (Class::LegacyMigrationResource, reason);
        }
        if let Some(reason) = self.runtime_path.and_then(boundaries::runtime_resource) {
            return (Class::RuntimeResource, reason);
        }
        if let Some(resource) = self.resource {
            if resource.roles.contains(&Role::Production) {
                return (
                    Class::RuntimeResource,
                    "literal include_str!/include_bytes! from a normal library/binary source",
                );
            }
            if let Some((class, _)) = auxiliary(Some(resource)) {
                return (
                    match class {
                        Class::StandaloneTest | Class::ExternalUnitTest => Class::TestResource,
                        other => other,
                    },
                    "literal include_str!/include_bytes! from an auxiliary target",
                );
            }
        }
        if let Some(manifest) = self.package_manifest {
            let dir = parent(manifest);
            let path = self
                .path
                .strip_prefix(dir)
                .unwrap_or(self.path)
                .trim_start_matches('/');
            if in_dir(path, "tests") {
                return (
                    Class::TestResource,
                    "non-Rust companion file in Cargo's tests directory",
                );
            }
        }
        (
            Class::Other,
            "raw inventory; no audited Rust or runtime-resource classification",
        )
    }
}

fn auxiliary(reach: Option<&graph::Reach>) -> Option<(Class, &'static str)> {
    let roles = &reach?.roles;
    if roles.contains(&Role::Production) {
        None
    } else if roles.contains(&Role::IntegrationTest) {
        Some((
            Class::StandaloneTest,
            "reachable from a Cargo integration test target",
        ))
    } else if roles.contains(&Role::Benchmark) {
        Some((Class::Benchmark, "reachable from a Cargo benchmark target"))
    } else if roles.contains(&Role::Example) {
        Some((Class::Example, "reachable from a Cargo example target"))
    } else if roles.contains(&Role::Build) {
        Some((
            Class::BuildScript,
            "reachable from a Cargo custom-build target",
        ))
    } else if roles.contains(&Role::UnitTest) {
        Some((
            Class::ExternalUnitTest,
            "reached only through the library/binary cfg(test) build",
        ))
    } else {
        None
    }
}
