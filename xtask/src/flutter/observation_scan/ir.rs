//! Typed scan results: the stable, id-sorted export registry.

use std::collections::BTreeSet;
use std::fmt;
use std::fmt::Write as _;
use std::path::PathBuf;

/// A crate-rooted module path; the root module is the empty path.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ModulePath(Vec<String>);

impl ModulePath {
    pub(super) fn root() -> Self {
        Self(Vec::new())
    }

    pub(super) fn join(&self, segment: &str) -> Self {
        let mut segments = self.0.clone();
        segments.push(segment.to_owned());
        Self(segments)
    }
}

impl fmt::Display for ModulePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            return write!(f, "crate root");
        }
        write!(f, "crate")?;
        for segment in &self.0 {
            write!(f, "::{segment}")?;
        }
        Ok(())
    }
}

/// Where a declaration was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceLocation {
    /// Path of the containing file, in the same form as the scan root.
    pub(crate) file: PathBuf,
    pub(crate) module: ModulePath,
    /// 1-based line of the declaration.
    pub(crate) line: u32,
    /// 1-based column of the declaration.
    pub(crate) column: u32,
}

impl fmt::Display for SourceLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{} in {}",
            self.file.display(),
            self.line,
            self.column,
            self.module
        )
    }
}

/// Restricted, semantically unproven Rust syntax, not a resolved Rust or Dart
/// type identity. A path-shaped argument such as `COUNT` may resolve to a const;
/// syn alone cannot decide parameter kind, existence, visibility, closedness
/// or associated-projection semantics.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TypeRef {
    Unit,
    Path(PathRef),
    Application(TypeApplication),
}

/// A nominal path with at least one segment carrying angle-bracketed type
/// arguments. Argument-free paths have only the `TypeRef::Path` representation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TypeApplication {
    segments: Vec<TypeSegment>,
    leading_colon: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TypeSegment {
    pub(super) identifier: String,
    /// `None` is a bare segment; `Some([])` preserves explicit empty `<>`.
    pub(super) arguments: Option<Vec<TypeRef>>,
}

impl TypeApplication {
    pub(super) fn new(segments: Vec<TypeSegment>, leading_colon: bool) -> Option<Self> {
        segments
            .iter()
            .any(|segment| segment.arguments.is_some())
            .then_some(Self {
                segments,
                leading_colon,
            })
    }
}

impl TypeRef {
    /// The outer nominal name only, without raw-identifier escaping. Type
    /// arguments are dependencies, not additional public export names.
    pub(super) fn outer_name(&self) -> Option<&str> {
        let name = match self {
            Self::Unit => return None,
            Self::Path(path) => path.segments.last()?.as_str(),
            Self::Application(application) => application.segments.last()?.identifier.as_str(),
        };
        Some(name.strip_prefix("r#").unwrap_or(name))
    }

    /// Preorder syntax dependencies, including this node and unit arguments,
    /// in segment/argument order. This does not resolve any lexical binding
    /// or establish public visibility or Rust/Dart type identity.
    pub(crate) fn dependencies(&self) -> impl Iterator<Item = &Self> {
        let mut pending = vec![self];
        std::iter::from_fn(move || {
            let reference = pending.pop()?;
            if let Self::Application(application) = reference {
                for segment in application.segments.iter().rev() {
                    if let Some(arguments) = &segment.arguments {
                        pending.extend(arguments.iter().rev());
                    }
                }
            }
            Some(reference)
        })
    }
}

/// An argument-free path. Source paths remain restricted to this form;
/// type applications never pass through source resolution.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PathRef {
    pub(crate) segments: Vec<String>,
    pub(crate) leading_colon: bool,
}

impl PathRef {
    /// The single-segment item this path refers to inside its declaring
    /// module, for `name` and `self::name` forms; qualified paths return
    /// `None` and need explicit bindings.
    pub(super) fn same_module_item(&self) -> Option<String> {
        let segments = self.segments.as_slice();
        let name = match segments {
            [name] if !self.leading_colon => name,
            [self_segment, name] if self_segment == "self" && !self.leading_colon => name,
            _ => return None,
        };
        Some(name.clone())
    }
}

impl fmt::Display for TypeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unit => write!(f, "()"),
            Self::Path(path) => write!(f, "{path}"),
            Self::Application(application) => write!(f, "{application}"),
        }
    }
}

impl fmt::Display for TypeApplication {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.leading_colon {
            write!(f, "::")?;
        }
        for (index, segment) in self.segments.iter().enumerate() {
            if index != 0 {
                write!(f, "::")?;
            }
            write!(f, "{}", segment.identifier)?;
            if let Some(arguments) = &segment.arguments {
                write!(f, "<")?;
                for (index, argument) in arguments.iter().enumerate() {
                    if index != 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{argument}")?;
                }
                write!(f, ">")?;
            }
        }
        Ok(())
    }
}

impl fmt::Display for PathRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.leading_colon {
            write!(f, "::")?;
        }
        write!(f, "{}", self.segments.join("::"))
    }
}

/// The declared observation source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SourceRef {
    Owner(PathRef),
    Family(PathRef),
}

impl fmt::Display for SourceRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Owner(path) => write!(f, "owner({path})"),
            Self::Family(path) => write!(f, "family({path})"),
        }
    }
}

/// How the key/value types of an export were determined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindingOrigin {
    /// Extracted from the same-module owner function signature.
    Signature,
    /// Declared explicitly on the export.
    Explicit,
}

impl fmt::Display for BindingOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Signature => write!(f, "signature"),
            Self::Explicit => write!(f, "explicit"),
        }
    }
}

/// Why a source was not resolved to a same-module item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExternalReason {
    /// The declaration used a qualified path; the compiler verifies it.
    QualifiedPath,
    /// No same-module item matched the single-segment name.
    NotFoundInModule,
}

impl fmt::Display for ExternalReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QualifiedPath => write!(f, "qualified path"),
            Self::NotFoundInModule => write!(f, "no matching same-module item"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Delivery {
    Latest,
    Broadcast,
    Signal,
}

impl fmt::Display for Delivery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Latest => write!(f, "latest"),
            Self::Broadcast => write!(f, "broadcast"),
            Self::Signal => write!(f, "signal"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Expose {
    Rust,
    Frb,
    Http,
}

impl Expose {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Frb => "frb",
            Self::Http => "http",
        }
    }
}

/// The explicit Dart value binding declared on an export: the only source of
/// truth for the export -> SDK DTO mapping (#802 comment 7485046520).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DartValueBinding {
    pub(crate) type_expression: String,
    pub(crate) imports: Vec<DartValueImport>,
}

/// One canonical SDK import with the prefix the generated file uses.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DartValueImport {
    pub(crate) uri: String,
    pub(crate) prefix: String,
}

impl fmt::Display for DartValueBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let imports = self
            .imports
            .iter()
            .map(|import| format!("{} as {}", import.uri, import.prefix))
            .collect::<Vec<_>>()
            .join(", ");
        write!(f, "{} from [{}]", self.type_expression, imports)
    }
}

/// Everything known about one explicit observation export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExportObservation {
    /// Stable external protocol id, unique across the scan.
    pub(crate) id: String,
    /// Organizing namespace for `events::<domain>` and generated files.
    pub(crate) domain: String,
    pub(crate) source: SourceRef,
    pub(crate) binding: SourceBinding,
    pub(crate) delivery: Delivery,
    pub(crate) expose: BTreeSet<Expose>,
    pub(crate) key: TypeRef,
    pub(crate) value: TypeRef,
    /// Explicit codec binding for complex sources, when declared.
    pub(crate) codec: Option<TypeRef>,
    /// Explicit frame binding for complex sources, when declared.
    pub(crate) frame: Option<TypeRef>,
    pub(crate) dart: Option<DartValueBinding>,
    pub(crate) location: SourceLocation,
}

/// How the export's source was resolved and what the generator must call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SourceBinding {
    /// `source: owner(name)` resolved to a same-module function.
    OwnerFn {
        module: ModulePath,
        function: FnSummary,
        key: BindingOrigin,
        value: BindingOrigin,
    },
    /// `source: family(NAME)` resolved to a same-module `channel_family!`.
    Family {
        module: ModulePath,
        family: FamilySummary,
    },
    /// The source is not same-module resolvable; the compiler verifies the
    /// reference while key/value (and family delivery) are explicit.
    External { reason: ExternalReason },
}

impl fmt::Display for SourceBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OwnerFn {
                module,
                function,
                key,
                value,
            } => write!(
                f,
                "owner function {function} in {module} (key from {key}, value from {value})"
            ),
            Self::Family { module, family } => write!(
                f,
                "family `{}` in {} (visibility `{}`, policy {}, capacity {}, key {}, value {})",
                family.name,
                module,
                family.visibility,
                family.policy,
                family
                    .broadcast_capacity
                    .map_or_else(|| "-".to_owned(), |capacity| capacity.to_string()),
                family.key,
                family.value,
            ),
            Self::External { reason } => write!(f, "external reference ({reason})"),
        }
    }
}

/// Source-text summary of the owner open function, for generated adapters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FnSummary {
    pub(crate) name: String,
    pub(crate) is_async: bool,
    pub(crate) params: Vec<FnParam>,
    /// Source text of the return type, when present.
    pub(crate) return_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FnParam {
    pub(crate) name: String,
    /// Source text of the parameter type as written.
    pub(crate) ty: String,
}

impl fmt::Display for FnSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}fn {}({})",
            if self.is_async { "async " } else { "" },
            self.name,
            self.params
                .iter()
                .map(|param| format!("{}: {}", param.name, param.ty))
                .collect::<Vec<_>>()
                .join(", ")
        )?;
        if let Some(return_type) = &self.return_type {
            write!(f, " -> {return_type}")?;
        }
        Ok(())
    }
}

/// A parsed `channel_family!` declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FamilySummary {
    pub(crate) name: String,
    /// Visibility source text, empty for private families.
    pub(crate) visibility: String,
    pub(crate) key: TypeRef,
    pub(crate) value: TypeRef,
    pub(crate) policy: Delivery,
    pub(crate) broadcast_capacity: Option<u64>,
}

/// Rust semantic proof state of this source-only scan. No verified variant is
/// available: only a trusted Rust validation boundary could introduce one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RustTypeValidation {
    SyntaxOnlyUnproven,
}

impl fmt::Display for RustTypeValidation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SyntaxOnlyUnproven => write!(f, "syntax-only-unproven"),
        }
    }
}

/// Syntactically collected exports, sorted by stable id. Successful scanning
/// does not authorize production emission: Rust types, generic parameter
/// kinds, bindings and visibility remain unproven for every exposure target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Registry {
    exports: Vec<ExportObservation>,
    rust_type_validation: RustTypeValidation,
}

impl Registry {
    pub(crate) fn new(mut exports: Vec<ExportObservation>) -> Self {
        exports.sort_by(|left, right| left.id.cmp(&right.id));
        Self {
            exports,
            rust_type_validation: RustTypeValidation::SyntaxOnlyUnproven,
        }
    }

    pub(crate) fn rust_type_validation(&self) -> RustTypeValidation {
        self.rust_type_validation
    }

    pub(crate) fn exports(&self) -> &[ExportObservation] {
        &self.exports
    }

    /// Deterministic one-line-per-export report of the full registry.
    pub(crate) fn summary(&self) -> String {
        let mut out = String::new();
        for export in &self.exports {
            let expose = export
                .expose
                .iter()
                .map(|target| target.as_str())
                .collect::<Vec<_>>()
                .join("+");
            let codec = export
                .codec
                .as_ref()
                .map_or_else(|| "-".to_owned(), ToString::to_string);
            let frame = export
                .frame
                .as_ref()
                .map_or_else(|| "-".to_owned(), ToString::to_string);
            writeln!(
                out,
                "{} domain={} delivery={} expose=[{}] key={} value={} codec={} frame={} \
                 source={} binding={} rust-validation={} at {}",
                export.id,
                export.domain,
                export.delivery,
                expose,
                export.key,
                export.value,
                codec,
                frame,
                export.source,
                export.binding,
                self.rust_type_validation(),
                export.location
            )
            .expect("formatting into a String cannot fail");
        }
        out
    }

    /// One record per frb-exposed export, handed to the official Dart analyzer
    /// phase (#802 comment 7485046520). The analyzer resolves these references
    /// in the `anywork_client` package context, compares real `DartType ==`
    /// within one aggregation unit or session, and checks the generated
    /// binding list for real Dart type uniqueness. The scanner never compares
    /// identities or canonicalizes names itself. Rust references remain
    /// semantically unproven syntax and declaration scope only. The Dart
    /// analyzer validates the explicit Dart binding, not Rust semantics;
    /// Rust validation requires a separate trusted proof before emission.
    pub(crate) fn dart_binding_records(&self) -> Vec<DartBindingRecord> {
        self.exports
            .iter()
            .filter(|export| export.expose.contains(&Expose::Frb))
            .map(|export| DartBindingRecord {
                export_id: export.id.clone(),
                dart: export.dart.clone(),
                rust_key: export.key.clone(),
                rust_value: export.value.clone(),
                declaring_module: export.location.module.clone(),
                location: export.location.clone(),
            })
            .collect()
    }
}

/// One frb-exposed binding record handed to the official Dart analyzer phase.
/// The key and value references are exactly as written at the declaration
/// site, with `declaring_module` retaining their Rust lexical context. Neither
/// qualified nor unqualified syntax proves a resolved binding. The explicit
/// `dart` binding supplies the SDK imports and type expression to the analyzer.
/// Rust types, generic parameter kinds, bindings, visibility and closedness
/// are unproven; the Dart analyzer cannot supply that Rust proof. The later
/// Dart gate independently checks supported DTOs and their actual identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DartBindingRecord {
    pub(crate) dart: Option<DartValueBinding>,
    pub(crate) export_id: String,
    /// The key type reference; `()` marks a global observation.
    pub(crate) rust_key: TypeRef,
    /// The observed DTO type reference.
    pub(crate) rust_value: TypeRef,
    /// The module whose scope resolves unqualified references.
    pub(crate) declaring_module: ModulePath,
    /// Owner source file and declaration position.
    pub(crate) location: SourceLocation,
}

impl fmt::Display for DartBindingRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} observes {} keyed by {} declared in {} at {}",
            self.export_id, self.rust_value, self.rust_key, self.declaring_module, self.location
        )
    }
}
