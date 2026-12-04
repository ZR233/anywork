use super::{
    rust::{Edge, EdgeKind, Note, Scan},
    snapshot::{join, parent},
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Role {
    Production,
    UnitTest,
    IntegrationTest,
    Benchmark,
    Example,
    Build,
}

impl Role {
    fn allows(self, edge: super::rust::Gate) -> bool {
        match self {
            Self::Production => edge.allows(false),
            Self::UnitTest => edge.allows(true),
            // Auxiliary targets may be harnessless; count their static union.
            _ => edge.allows(false) || edge.allows(true),
        }
    }

    pub(super) fn from_target(kinds: &[String]) -> Self {
        if kinds.iter().any(|k| k == "test") {
            Self::IntegrationTest
        } else if kinds.iter().any(|k| k == "bench") {
            Self::Benchmark
        } else if kinds.iter().any(|k| k == "example") {
            Self::Example
        } else if kinds.iter().any(|k| k == "custom-build") {
            Self::Build
        } else {
            Self::Production
        }
    }
}

#[derive(Default)]
pub(super) struct Reach {
    pub roles: BTreeSet<Role>,
    pub from: BTreeSet<String>,
    pub notes: Vec<Note>,
}

#[derive(Default)]
pub(super) struct Graph {
    pub rust: BTreeMap<String, Reach>,
    pub resources: BTreeMap<String, Reach>,
}

pub(super) fn walk(
    scans: &BTreeMap<String, Scan>,
    files: &BTreeMap<String, Vec<u8>>,
    roots: impl IntoIterator<Item = (String, Role)>,
) -> Graph {
    let mut graph = Graph::default();
    let mut todo = VecDeque::new();
    for (path, role) in roots {
        let dir = parent(&path);
        todo.push_back((
            path.clone(),
            dir.to_owned(),
            role,
            format!("Cargo target: {path}"),
        ));
        if role == Role::Production {
            todo.push_back((
                path.clone(),
                dir.to_owned(),
                Role::UnitTest,
                format!("unit-test build of Cargo target: {path}"),
            ));
        }
    }

    let mut seen = BTreeSet::new();
    while let Some((path, module_dir, role, from)) = todo.pop_front() {
        let Some(scan) = scans.get(&path) else {
            continue;
        };
        let reach = graph.rust.entry(path.clone()).or_default();
        if !role.allows(scan.gate) {
            // The path exists, but the file-wide cfg excluded this context.
            continue;
        }
        reach.from.insert(from);
        reach.roles.insert(role);
        if !seen.insert((path.clone(), module_dir.clone(), role)) {
            continue;
        }
        for edge in scan.edges.iter().filter(|edge| role.allows(edge.gate)) {
            let resolved =
                resolve(files, &path, &module_dir, edge).and_then(|(target, next_dir)| {
                    if matches!(edge.kind, EdgeKind::IncludeRust(_)) && !scans.contains_key(&target)
                    {
                        return Err(format!("Rust include target has no AST scan: {target:?}"));
                    }
                    Ok((target, next_dir))
                });
            match resolved {
                Ok((target, next_dir)) if matches!(edge.kind, EdgeKind::Resource(_)) => {
                    let resource = graph.resources.entry(target).or_default();
                    resource.roles.insert(role);
                    resource.from.insert(path.clone());
                    debug_assert!(next_dir.is_empty());
                }
                Ok((target, next_dir)) => todo.push_back((target, next_dir, role, path.clone())),
                Err(detail) => {
                    let note = Note {
                        kind: "unresolved_source_edge",
                        byte_range: Some(edge.range.clone()),
                        detail,
                    };
                    if !reach.notes.contains(&note) {
                        reach.notes.push(note);
                    }
                }
            }
        }
    }
    graph
}

fn resolve(
    files: &BTreeMap<String, Vec<u8>>,
    path: &str,
    module_dir: &str,
    edge: &Edge,
) -> Result<(String, String), String> {
    let file_dir = parent(path);
    let invalid = |path: &str| format!("unsupported path: {path:?}");
    let required = |path: &str| {
        files
            .contains_key(path)
            .then_some(())
            .ok_or_else(|| format!("snapshot path not found: {path:?}"))
    };
    match &edge.kind {
        EdgeKind::Resource(path) | EdgeKind::IncludeRust(path) => {
            let target = join(file_dir, path).ok_or_else(|| invalid(path))?;
            required(&target)?;
            let dir = if matches!(edge.kind, EdgeKind::Resource(_)) {
                ""
            } else {
                // rustc resets module lookup to the included file's parent (not its stem
                // or the caller's module directory), even inside an inline caller.
                parent(&target)
            };
            let next_dir = dir.to_owned();
            Ok((target, next_dir))
        }
        EdgeKind::Module { name, path } => {
            let mut dir = module_dir.to_owned();
            for inline in &edge.inline {
                let path = inline.path.as_ref().unwrap_or(&inline.name);
                dir = join(&dir, path).ok_or_else(|| invalid(path))?;
            }
            if let Some(path) = path {
                let base = if edge.inline.is_empty() {
                    file_dir
                } else {
                    &dir
                };
                let target = join(base, path).ok_or_else(|| invalid(path))?;
                required(&target)?;
                let next_dir = parent(&target).to_owned();
                return Ok((target, next_dir));
            }
            let child = join(&dir, name).ok_or_else(|| invalid(name))?;
            let flat = format!("{child}.rs");
            let nested = format!("{child}/mod.rs");
            match (files.contains_key(&flat), files.contains_key(&nested)) {
                (true, false) => Ok((flat, child)),
                (false, true) => Ok((nested, child)),
                (true, true) => Err(format!(
                    "ambiguous conventional module: {flat:?} or {nested:?}"
                )),
                (false, false) => Err(format!(
                    "missing conventional module: {flat:?} or {nested:?}"
                )),
            }
        }
    }
}
