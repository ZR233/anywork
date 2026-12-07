//! Shared Rust module-tree resolution rules for xtask source analysis.
//!
//! `runtime_source_baseline` (repository source metrics) and
//! `flutter::observation_scan` (#802 §6 observation discovery) must agree on
//! how `mod` declarations resolve to files and how `cfg` gates items; two
//! private copies would become two sources of truth for the same rustc rules.
//! The cfg gates, module edges and file resolution extracted from the baseline
//! live here so both tools consume one implementation.
//!
//! * cfg semantics: a predicate is evaluated in two independent views, a
//!   production build and a `cfg(test)` build. `test`, `true` and `false` are
//!   known; every other predicate is `Maybe` and never assumed to match the
//!   current host. Consumers decide what `Maybe` means: the baseline counts
//!   the union of views, the observation scanner rejects declarations whose
//!   production view stays `Maybe`.
//! * file resolution: conventional `mod foo;` (`foo.rs` or `foo/mod.rs`, both
//!   existing is an error), `#[path = ...]` relative to the declaring file's
//!   directory at file level and to the inline-module directory inside inline
//!   blocks (a directory target falls back to its `mod.rs`), inline modules
//!   extending the child directory, and literal `include!` resetting module
//!   lookup to the included file's parent.
//!
//! Paths are forward-slash strings joined lexically with `.`/`..`
//! normalization; they are not required to exist on disk. `resolve` takes an
//! existence check so callers can back it with a Git snapshot map or the live
//! filesystem.

use std::ffi::OsStr;
use std::fmt;
use std::ops::Range;
use std::path::{Component, Path};

use syn::{Meta, Token, punctuated::Punctuated};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Truth {
    No,
    Maybe,
    Yes,
}

impl Truth {
    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::No, _) | (_, Self::No) => Self::No,
            (Self::Yes, Self::Yes) => Self::Yes,
            _ => Self::Maybe,
        }
    }

    fn not(self) -> Self {
        match self {
            Self::No => Self::Yes,
            Self::Maybe => Self::Maybe,
            Self::Yes => Self::No,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Gate([Truth; 2]);

impl Gate {
    pub(crate) const ALWAYS: Self = Self([Truth::Yes; 2]);
    pub(crate) const TEST: Self = Self([Truth::No, Truth::Yes]);
    /// Activity that cannot be decided in either view, used for cfg syntax
    /// this evaluator does not understand.
    pub(crate) const UNKNOWN: Self = Self([Truth::Maybe; 2]);

    pub(crate) fn and(self, other: Self) -> Self {
        Self([self.0[0].and(other.0[0]), self.0[1].and(other.0[1])])
    }

    fn or(self, other: Self) -> Self {
        self.not().and(other.not()).not()
    }

    fn not(self) -> Self {
        Self([self.0[0].not(), self.0[1].not()])
    }

    pub(crate) fn allows(self, test: bool) -> bool {
        self.0[usize::from(test)] != Truth::No
    }

    pub(crate) fn test_sensitive(self) -> bool {
        self.0[0] != self.0[1]
    }

    /// The production view of the gate: `Yes` means active, `No` means the
    /// item is compiled out, `Maybe` means activity cannot be decided.
    pub(crate) fn production(self) -> Truth {
        self.0[0]
    }

    /// Whether either view of the gate is undecided.
    pub(crate) fn any_maybe(self) -> bool {
        self.0.contains(&Truth::Maybe)
    }
}

pub(crate) fn meta_list(list: &syn::MetaList) -> syn::Result<Punctuated<Meta, Token![,]>> {
    list.parse_args_with(Punctuated::parse_terminated)
}

// Two independent observations: a normal build and a `cfg(test)` build. Other
// predicates are unknown, not assumed false or assumed to match the current host.
pub(crate) fn predicate(meta: &Meta) -> syn::Result<Gate> {
    match meta {
        Meta::Path(path) if path.is_ident("test") => Ok(Gate::TEST),
        Meta::List(list) if list.path.is_ident("all") => meta_list(list)?
            .iter()
            .try_fold(Gate::ALWAYS, |gate, m| Ok(gate.and(predicate(m)?))),
        Meta::List(list) if list.path.is_ident("any") => meta_list(list)?
            .iter()
            .try_fold(Gate::ALWAYS.not(), |gate, m| Ok(gate.or(predicate(m)?))),
        Meta::List(list) if list.path.is_ident("not") => {
            let args = meta_list(list)?;
            if args.len() != 1 {
                return Err(syn::Error::new_spanned(
                    list,
                    "expected one not() predicate",
                ));
            }
            Ok(predicate(&args[0])?.not())
        }
        Meta::Path(path) if path.is_ident("true") => Ok(Gate::ALWAYS),
        Meta::Path(path) if path.is_ident("false") => Ok(Gate::ALWAYS.not()),
        Meta::Path(_) | Meta::NameValue(_) => Ok(Gate([Truth::Maybe; 2])),
        _ => Err(syn::Error::new_spanned(meta, "unsupported cfg predicate")),
    }
}

pub(crate) fn test_attribute(path: &syn::Path) -> bool {
    path.is_ident("test")
        || path.is_ident("bench")
        || (path.segments.len() == 2
            && path.segments[0].ident == "tokio"
            && path.segments[1].ident == "test")
}

pub(crate) fn attribute_gate(meta: &Meta) -> syn::Result<Gate> {
    let path = meta.path();
    if test_attribute(path) {
        return Ok(Gate::TEST);
    }
    if path.is_ident("cfg")
        && let Meta::List(list) = meta
    {
        return predicate(&list.parse_args()?);
    }
    if path.is_ident("cfg_attr")
        && let Meta::List(list) = meta
    {
        let args = meta_list(list)?;
        let mut args = args.iter();
        let condition = args
            .next()
            .ok_or_else(|| syn::Error::new_spanned(list, "empty cfg_attr"))?;
        let applied = args.try_fold(Gate::ALWAYS, |gate, m| {
            Ok::<_, syn::Error>(gate.and(attribute_gate(m)?))
        })?;
        // An injected cfg matters only when the cfg_attr condition holds.
        return Ok(predicate(condition)?.not().or(applied));
    }
    Ok(Gate::ALWAYS)
}

/// Whether a `cfg_attr` argument list injects a `#[path]` attribute (directly
/// or through a nested `cfg_attr`).
pub(crate) fn contains_path_attr(list: &syn::MetaList) -> bool {
    meta_list(list).is_ok_and(|args| args.iter().skip(1).any(|arg| {
        arg.path().is_ident("path")
            || matches!(arg, Meta::List(nested) if nested.path.is_ident("cfg_attr") && contains_path_attr(nested))
    }))
}

/// One `mod`/`include!` edge in a file: the inline modules between the file
/// root and the declaration, plus the declaration itself.
pub(crate) struct Edge {
    pub(crate) gate: Gate,
    /// Byte range of the declaration in its file (BOM/shebang offsets
    /// included), for diagnostics.
    pub(crate) range: Range<usize>,
    pub(crate) inline: Vec<Inline>,
    pub(crate) kind: EdgeKind,
}

#[derive(Clone)]
pub(crate) struct Inline {
    pub(crate) name: String,
    pub(crate) path: Option<String>,
}

pub(crate) enum EdgeKind {
    Module { name: String, path: Option<String> },
    IncludeRust(String),
    Resource(String),
}

/// Why a `mod`/`include!` edge could not be resolved. `Display` keeps the
/// wording the baseline report emits for unresolved edges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolveError {
    InvalidPath(String),
    TargetNotFound(String),
    MissingModule { flat: String, nested: String },
    AmbiguousModule { flat: String, nested: String },
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath(path) => write!(f, "unsupported path: {path:?}"),
            Self::TargetNotFound(target) => write!(f, "path not found: {target:?}"),
            Self::MissingModule { flat, nested } => {
                write!(f, "missing conventional module: {flat:?} or {nested:?}")
            }
            Self::AmbiguousModule { flat, nested } => {
                write!(f, "ambiguous conventional module: {flat:?} or {nested:?}")
            }
        }
    }
}

pub(crate) fn resolve(
    exists: &dyn Fn(&str) -> bool,
    path: &str,
    module_dir: &str,
    edge: &Edge,
) -> Result<(String, String), ResolveError> {
    let file_dir = parent(path);
    match &edge.kind {
        EdgeKind::Resource(path) | EdgeKind::IncludeRust(path) => {
            let target =
                join(file_dir, path).ok_or_else(|| ResolveError::InvalidPath(path.clone()))?;
            if !exists(&target) {
                return Err(ResolveError::TargetNotFound(target));
            }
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
                dir = join(&dir, path).ok_or_else(|| ResolveError::InvalidPath(path.clone()))?;
            }
            if let Some(path) = path {
                let base = if edge.inline.is_empty() {
                    file_dir
                } else {
                    &dir
                };
                let target =
                    join(base, path).ok_or_else(|| ResolveError::InvalidPath(path.clone()))?;
                if exists(&target) {
                    let next_dir = parent(&target).to_owned();
                    return Ok((target, next_dir));
                }
                // rustc also accepts a `#[path]` that names a directory and
                // loads its mod.rs.
                let nested = format!("{target}/mod.rs");
                if exists(&nested) {
                    let next_dir = parent(&nested).to_owned();
                    return Ok((nested, next_dir));
                }
                return Err(ResolveError::TargetNotFound(target));
            }
            let child = join(&dir, name).ok_or_else(|| ResolveError::InvalidPath(name.clone()))?;
            let flat = format!("{child}.rs");
            let nested = format!("{child}/mod.rs");
            match (exists(&flat), exists(&nested)) {
                (true, false) => Ok((flat, child)),
                (false, true) => Ok((nested, child)),
                (true, true) => Err(ResolveError::AmbiguousModule { flat, nested }),
                (false, false) => Err(ResolveError::MissingModule { flat, nested }),
            }
        }
    }
}

/// Lexically joins `path` onto `dir`, normalizing `.` and `..` components. A
/// leading `/` on `dir` is preserved so absolute roots stay absolute.
pub(crate) fn join(dir: &str, path: &str) -> Option<String> {
    let absolute = dir.starts_with('/');
    let mut parts: Vec<_> = dir.split('/').filter(|part| !part.is_empty()).collect();
    for component in Path::new(path).components() {
        match component {
            Component::Normal(part) => parts.push(OsStr::to_str(part)?),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            _ => return None,
        }
    }
    let joined = parts.join("/");
    if absolute {
        Some(format!("/{joined}"))
    } else {
        Some(joined)
    }
}

/// The directory portion of a forward-slash path.
pub(crate) fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}
