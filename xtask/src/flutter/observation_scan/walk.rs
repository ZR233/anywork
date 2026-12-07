//! Module-tree traversal collecting observation declarations.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::Path;

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::{Item, ItemFn, ItemMacro, ItemMod};

use super::decl::{
    ExportSpec, RawExport, RawFamily, finish_export, finish_family, strip_raw_ident, type_ref,
};
use super::diag::{DiagCode, Diagnostic};
use super::ir::{FamilySummary, FnParam, FnSummary, ModulePath, SourceLocation, TypeRef};
use crate::module_tree::{
    Edge, EdgeKind, Gate, Inline, ResolveError, Truth, attribute_gate, contains_path_attr,
    meta_list, parent, predicate, resolve, test_attribute,
};

/// Everything the resolution phase needs after the walk.
pub(super) struct Walked {
    pub(super) pending: Vec<PendingExport>,
    pub(super) modules: BTreeMap<ModulePath, ModuleInventory>,
    pub(super) diagnostics: Vec<Diagnostic>,
}

/// An `export_observation!` declaration waiting for source resolution.
pub(super) struct PendingExport {
    pub(super) spec: ExportSpec,
    pub(super) module: ModulePath,
    pub(super) location: SourceLocation,
    /// Locations of cfg gates on the path to this declaration whose
    /// production activity cannot be decided.
    pub(super) uncertain: Vec<SourceLocation>,
}

/// Same-module items an export's source can resolve against. Entries are
/// keyed by item name; a name with several entries is ambiguous.
#[derive(Default)]
pub(super) struct ModuleInventory {
    pub(super) fns: BTreeMap<String, Vec<InventoryEntry<OwnerFn>>>,
    pub(super) families: BTreeMap<String, Vec<InventoryEntry<FamilySummary>>>,
}

pub(super) struct InventoryEntry<T> {
    pub(super) payload: T,
    pub(super) uncertain: Vec<SourceLocation>,
}

/// A same-module owner function indexed for `source: owner(name)`
/// resolution.
pub(super) struct OwnerFn {
    pub(super) summary: FnSummary,
    /// Key/value extraction from the restricted signature shape. The error
    /// explains why explicit `key`/`value` bindings are required.
    pub(super) extracted: Result<(TypeRef, TypeRef), String>,
}

/// Walking context for one file's items.
pub(super) struct Ctx<'a> {
    pub(super) file: &'a str,
    pub(super) text: &'a str,
    /// Bytes stripped by `syn::parse_file` before the token stream (BOM and
    /// shebang), mirroring `runtime_source_baseline`.
    pub(super) offset: usize,
    pub(super) module: ModulePath,
    /// Directory for conventional child modules of the module owning the
    /// current items; see `module_tree::resolve`.
    pub(super) module_dir: String,
    /// Inline modules between the file root and the current items.
    pub(super) inline: Vec<Inline>,
    pub(super) gate: Gate,
    pub(super) uncertain: Vec<SourceLocation>,
}

impl Ctx<'_> {
    pub(super) fn locate(&self, span: Span) -> SourceLocation {
        let start = span.byte_range().start + self.offset;
        let line = 1 + self.text[..start]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
        let column = start - self.text[..start].rfind('\n').map_or(0, |at| at + 1) + 1;
        SourceLocation {
            file: Path::new(self.file).to_path_buf(),
            module: self.module.clone(),
            line: line as u32,
            column: column as u32,
        }
    }

    /// Source text covered by the span, exactly as written in the file.
    pub(super) fn slice(&self, span: Span) -> String {
        let range = span.byte_range();
        self.text[range.start + self.offset..range.end + self.offset].to_owned()
    }

    fn byte_range(&self, span: Span) -> Range<usize> {
        let mut range = span.byte_range();
        range.start += self.offset;
        range.end += self.offset;
        range
    }
}

/// A `#[path]` attribute extracted from a `mod` declaration.
enum PathAttr {
    None,
    Always(String),
    Conditional {
        value: String,
        condition: Gate,
        location: SourceLocation,
    },
}

impl PathAttr {
    fn value(&self) -> Option<&str> {
        match self {
            Self::Always(value) => Some(value),
            Self::Conditional { value, .. } => Some(value),
            Self::None => None,
        }
    }
}

/// One resolution variant for a `mod` declaration: which path attribute
/// applies, plus the cfg location that made it undecided.
struct PathVariant {
    path: Option<String>,
    uncertain: Option<SourceLocation>,
}

struct Walker {
    pending: Vec<PendingExport>,
    modules: BTreeMap<ModulePath, ModuleInventory>,
    diagnostics: Vec<Diagnostic>,
    /// Files on the current descent, for cycle detection.
    stack: Vec<String>,
}

/// Walks the module tree rooted at `root`.
pub(super) fn walk_tree(root: &Path) -> Walked {
    let mut walker = Walker {
        pending: Vec::new(),
        modules: BTreeMap::new(),
        diagnostics: Vec::new(),
        stack: Vec::new(),
    };
    let root = root.to_string_lossy().into_owned();
    walker.process_file(
        &root,
        parent(&root),
        ModulePath::root(),
        Gate::ALWAYS,
        Vec::new(),
    );
    Walked {
        pending: walker.pending,
        modules: walker.modules,
        diagnostics: walker.diagnostics,
    }
}

impl Walker {
    fn process_file(
        &mut self,
        file: &str,
        module_dir: &str,
        module: ModulePath,
        gate: Gate,
        uncertain: Vec<SourceLocation>,
    ) {
        if self.stack.iter().any(|seen| seen == file) {
            self.file_error(
                file,
                module,
                "module or include cycle re-enters this file".into(),
                DiagCode::ModuleCycle,
            );
            return;
        }
        let bytes = match std::fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.file_error(
                    file,
                    module,
                    format!("cannot read module file: {error}"),
                    DiagCode::RustParseError,
                );
                return;
            }
        };
        let text = match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            Err(error) => {
                self.file_error(
                    file,
                    module,
                    format!("not valid UTF-8: {error}"),
                    DiagCode::RustParseError,
                );
                return;
            }
        };
        let file_tree = match syn::parse_file(text) {
            Ok(tree) => tree,
            Err(error) => {
                self.file_error(
                    file,
                    module,
                    format!("cannot parse Rust source: {error}"),
                    DiagCode::RustParseError,
                );
                return;
            }
        };
        let offset = usize::from(text.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
            + file_tree.shebang.as_ref().map_or(0, String::len);
        let mut ctx = Ctx {
            file,
            text,
            offset,
            module,
            module_dir: module_dir.to_owned(),
            inline: Vec::new(),
            gate: Gate::ALWAYS,
            uncertain,
        };
        // Inner file attributes gate every item in the file.
        let (file_gate, file_uncertain) =
            apply_attrs(&ctx, &file_tree.attrs, &mut self.diagnostics);
        ctx.gate = gate.and(file_gate);
        ctx.uncertain.extend(file_uncertain);
        self.stack.push(file.to_owned());
        self.items(&mut ctx, &file_tree.items);
        self.stack.pop();
    }

    fn file_error(&mut self, file: &str, module: ModulePath, message: String, code: DiagCode) {
        self.diagnostics.push(Diagnostic::new(
            code,
            message,
            SourceLocation {
                file: Path::new(file).to_path_buf(),
                module,
                line: 1,
                column: 1,
            },
        ));
    }

    fn items(&mut self, ctx: &mut Ctx<'_>, items: &[Item]) {
        for item in items {
            match item {
                Item::Mod(module) => self.item_mod(ctx, module),
                Item::Fn(function) => self.item_fn(ctx, function),
                Item::Macro(macro_item) => self.item_macro(ctx, macro_item),
                Item::Impl(implementation) => {
                    for impl_item in &implementation.items {
                        if let syn::ImplItem::Macro(nested) = impl_item {
                            self.reject_impl_level_macro(ctx, &nested.mac);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn reject_impl_level_macro(&mut self, ctx: &Ctx<'_>, mac: &syn::Macro) {
        if let Some(name) = last_segment(&mac.path)
            && matches!(name.as_str(), "export_observation" | "channel_family")
        {
            self.diagnostics.push(Diagnostic::new(
                DiagCode::NotModuleLevel,
                format!("`{name}` declarations must be at module level, not inside an impl block"),
                ctx.locate(mac.path.span()),
            ));
        }
    }

    fn item_fn(&mut self, ctx: &mut Ctx<'_>, function: &ItemFn) {
        let (gate, uncertain) = apply_attrs(ctx, &function.attrs, &mut self.diagnostics);
        if ctx.gate.and(gate).production() == Truth::No {
            return;
        }
        let mut entry_uncertain = ctx.uncertain.clone();
        entry_uncertain.extend(uncertain);
        let name = strip_raw_ident(&function.sig.ident);
        let entry = InventoryEntry {
            payload: OwnerFn {
                summary: fn_summary(function, ctx),
                extracted: extract_key_value(&function.sig),
            },
            uncertain: entry_uncertain,
        };
        let inventory = self.modules.entry(ctx.module.clone()).or_default();
        inventory.fns.entry(name).or_default().push(entry);
    }

    fn item_mod(&mut self, ctx: &mut Ctx<'_>, module: &ItemMod) {
        let (gate, uncertain) = apply_attrs(ctx, &module.attrs, &mut self.diagnostics);
        let effective = ctx.gate.and(gate);
        if effective.production() == Truth::No {
            return;
        }
        let mut child_uncertain = ctx.uncertain.clone();
        child_uncertain.extend(uncertain);
        let name = strip_raw_ident(&module.ident);
        let path_attr = match path_attr_of(ctx, &module.attrs) {
            Ok(path_attr) => path_attr,
            Err(diagnostic) => {
                self.diagnostics.push(diagnostic);
                return;
            }
        };
        if let Some((_, items)) = &module.content {
            // Inline module: children resolve under `<child dir>/<name>`, or
            // under the `#[path]` value when one is given.
            let inline_path = match path_attr {
                PathAttr::None => None,
                PathAttr::Always(value) => Some(value),
                PathAttr::Conditional { location, .. } => {
                    self.diagnostics.push(Diagnostic::new(
                        DiagCode::ConditionalPathAttr,
                        "a conditional #[path] on an inline module is not statically resolvable"
                            .into(),
                        location,
                    ));
                    return;
                }
            };
            let child_module = ctx.module.join(&name);
            let outer_module = std::mem::replace(&mut ctx.module, child_module);
            let outer_gate = ctx.gate;
            let outer_uncertain = std::mem::replace(&mut ctx.uncertain, child_uncertain);
            let outer_inline = ctx.inline.len();
            ctx.gate = effective;
            ctx.inline.push(Inline {
                name,
                path: inline_path,
            });
            self.items(ctx, items);
            ctx.inline.truncate(outer_inline);
            ctx.module = outer_module;
            ctx.gate = outer_gate;
            ctx.uncertain = outer_uncertain;
            return;
        }
        // Out-of-line declaration: the generated index is the scanner's own
        // output and may not exist in a clean checkout, so it is excluded
        // before any existence check.
        if is_generated_output(&name, path_attr.value()) {
            return;
        }
        let variants = match path_attr {
            PathAttr::None => vec![PathVariant {
                path: None,
                uncertain: None,
            }],
            PathAttr::Always(value) => vec![PathVariant {
                path: Some(value),
                uncertain: None,
            }],
            PathAttr::Conditional {
                value,
                condition,
                location,
            } => match condition.production() {
                Truth::No => vec![PathVariant {
                    path: None,
                    uncertain: None,
                }],
                Truth::Yes => vec![PathVariant {
                    path: Some(value),
                    uncertain: None,
                }],
                Truth::Maybe => vec![
                    PathVariant {
                        path: Some(value.clone()),
                        uncertain: Some(location.clone()),
                    },
                    PathVariant {
                        path: None,
                        uncertain: Some(location),
                    },
                ],
            },
        };
        let child_module = ctx.module.join(&name);
        let mut seen_targets = BTreeSet::new();
        for variant in variants {
            let edge = Edge {
                gate: effective,
                range: ctx.byte_range(module.ident.span()),
                inline: ctx.inline.clone(),
                kind: EdgeKind::Module {
                    name: name.clone(),
                    path: variant.path.clone(),
                },
            };
            match resolve(&path_exists, ctx.file, &ctx.module_dir, &edge) {
                Ok((target, next_dir)) => {
                    if !seen_targets.insert(target.clone()) {
                        continue;
                    }
                    let mut entry_uncertain = child_uncertain.clone();
                    if let Some(location) = variant.uncertain {
                        entry_uncertain.push(location);
                    }
                    self.process_file(
                        &target,
                        &next_dir,
                        child_module.clone(),
                        effective,
                        entry_uncertain,
                    );
                }
                Err(error) => {
                    // Declaration discovery must not silently lose exports:
                    // both conventional candidates existing is always an
                    // error, and a module whose activity (or conditional
                    // #[path]) is undecided may have no file at all in the
                    // inactive configuration — rustc would reject that
                    // build, so a missing file cannot hide declarations and
                    // stays silent. Anything else is a real failure.
                    let undetermined =
                        variant.uncertain.is_some() || effective.production() == Truth::Maybe;
                    if !resolution_error_is_tolerable(&error, undetermined) {
                        self.diagnostics.push(Diagnostic::new(
                            DiagCode::ModuleResolution,
                            format!("cannot resolve module `{name}`: {error}"),
                            ctx.locate(module.ident.span()),
                        ));
                    }
                }
            }
        }
    }

    fn item_macro(&mut self, ctx: &mut Ctx<'_>, macro_item: &ItemMacro) {
        let (gate, uncertain) = apply_attrs(ctx, &macro_item.attrs, &mut self.diagnostics);
        let effective = ctx.gate.and(gate);
        if effective.production() == Truth::No {
            return;
        }
        let mut entry_uncertain = ctx.uncertain.clone();
        entry_uncertain.extend(uncertain);
        let mac = &macro_item.mac;
        let Some(name) = last_segment(&mac.path) else {
            return;
        };
        match name.as_str() {
            "export_observation" => {
                if !matches!(mac.delimiter, syn::MacroDelimiter::Brace(_)) {
                    self.diagnostics.push(Diagnostic::new(
                        DiagCode::DeclarationSyntax,
                        "export_observation! must use a brace-delimited body".into(),
                        ctx.locate(mac.span()),
                    ));
                    return;
                }
                let invocation = ctx.locate(mac.span());
                let (spec, issues) = match syn::parse2::<RawExport>(mac.tokens.clone()) {
                    Ok(raw) => finish_export(raw, ctx, invocation.clone()),
                    Err(error) => (
                        ExportSpec::default(),
                        vec![Diagnostic::new(
                            DiagCode::DeclarationSyntax,
                            error.to_string(),
                            ctx.locate(error.span()),
                        )],
                    ),
                };
                self.diagnostics.extend(issues);
                self.pending.push(PendingExport {
                    spec,
                    module: ctx.module.clone(),
                    location: invocation,
                    uncertain: entry_uncertain,
                });
            }
            "channel_family" => {
                if !matches!(
                    mac.delimiter,
                    syn::MacroDelimiter::Brace(_) | syn::MacroDelimiter::Paren(_)
                ) {
                    self.diagnostics.push(Diagnostic::new(
                        DiagCode::DeclarationSyntax,
                        "channel_family! must use a brace- or paren-delimited body".into(),
                        ctx.locate(mac.span()),
                    ));
                    return;
                }
                match syn::parse2::<RawFamily>(mac.tokens.clone()) {
                    Ok(raw) => match finish_family(raw, ctx) {
                        Ok(summary) => {
                            let entry = InventoryEntry {
                                payload: summary.clone(),
                                uncertain: entry_uncertain,
                            };
                            let inventory = self.modules.entry(ctx.module.clone()).or_default();
                            inventory
                                .families
                                .entry(summary.name.clone())
                                .or_default()
                                .push(entry);
                        }
                        Err(issues) => self.diagnostics.extend(issues),
                    },
                    Err(error) => {
                        self.diagnostics.push(Diagnostic::new(
                            DiagCode::DeclarationSyntax,
                            error.to_string(),
                            ctx.locate(error.span()),
                        ));
                    }
                }
            }
            "include" => {
                // A literal include! merges the included file's items into
                // the current module; rustc resets module lookup to the
                // included file's parent (see `module_tree::resolve`).
                let Ok(literal) = mac.parse_body::<syn::LitStr>() else {
                    self.diagnostics.push(Diagnostic::new(
                        DiagCode::UnsupportedMacro,
                        "module-level include! must name a literal Rust file so its \
                         declarations can be discovered"
                            .into(),
                        ctx.locate(mac.span()),
                    ));
                    return;
                };
                let value = literal.value();
                if include_targets_generated_output(&value) {
                    return;
                }
                let edge = Edge {
                    gate: effective,
                    range: ctx.byte_range(mac.span()),
                    inline: ctx.inline.clone(),
                    kind: EdgeKind::IncludeRust(value),
                };
                match resolve(&path_exists, ctx.file, &ctx.module_dir, &edge) {
                    Ok((target, next_dir)) => {
                        self.process_file(
                            &target,
                            &next_dir,
                            ctx.module.clone(),
                            effective,
                            entry_uncertain,
                        );
                    }
                    Err(error) => {
                        let undetermined = effective.production() == Truth::Maybe;
                        if !resolution_error_is_tolerable(&error, undetermined) {
                            self.diagnostics.push(Diagnostic::new(
                                DiagCode::ModuleResolution,
                                format!("cannot resolve include! target: {error}"),
                                ctx.locate(mac.span()),
                            ));
                        }
                    }
                }
            }
            "cfg_if" => {
                self.diagnostics.push(Diagnostic::new(
                    DiagCode::UnsupportedMacro,
                    "cfg_if! at module level hides declarations from the observation scan".into(),
                    ctx.locate(mac.span()),
                ));
            }
            "export_channel" => {
                self.diagnostics.push(Diagnostic::new(
                    DiagCode::DeprecatedDeclaration,
                    "export_channel! was replaced by export_observation! (#802)".into(),
                    ctx.locate(mac.span()),
                ));
            }
            _ => {}
        }
    }
}

fn path_exists(target: &str) -> bool {
    Path::new(target).is_file()
}

/// Missing files are tolerable only when the module's activity (or its
/// conditional `#[path]`) is itself undecided; ambiguity is always an error.
fn resolution_error_is_tolerable(error: &ResolveError, undetermined: bool) -> bool {
    let missing = matches!(
        error,
        ResolveError::MissingModule { .. } | ResolveError::TargetNotFound { .. }
    );
    missing && undetermined
}

/// Scanner-owned outputs are excluded before resolution so a clean checkout
/// (without generated files) rebuilds without the scan reading its own
/// output.
fn is_generated_output(module_name: &str, path_value: Option<&str>) -> bool {
    if module_name == "events_generated" {
        return true;
    }
    path_value.is_some_and(file_stem_is_events_generated)
}

fn include_targets_generated_output(value: &str) -> bool {
    file_stem_is_events_generated(value)
}

fn file_stem_is_events_generated(value: &str) -> bool {
    value.rsplit('/').next().is_some_and(|last| {
        last.strip_suffix(".rs")
            .is_some_and(|stem| stem == "events_generated")
    })
}

fn last_segment(path: &syn::Path) -> Option<String> {
    path.segments
        .last()
        .map(|segment| strip_raw_ident(&segment.ident))
}

/// Folds cfg/cfg_attr/test attributes into a gate and records the locations
/// of gates whose production view stays undecided.
fn apply_attrs(
    ctx: &Ctx<'_>,
    attrs: &[syn::Attribute],
    diagnostics: &mut Vec<Diagnostic>,
) -> (Gate, Vec<SourceLocation>) {
    let mut gate = Gate::ALWAYS;
    let mut uncertain = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("cfg")
            && !attr.path().is_ident("cfg_attr")
            && !test_attribute(attr.path())
        {
            continue;
        }
        match attribute_gate(&attr.meta) {
            Ok(value) => {
                gate = gate.and(value);
                if value.production() == Truth::Maybe {
                    uncertain.push(ctx.locate(attr.span()));
                }
            }
            Err(error) => {
                // Unsupported cfg syntax keeps the declaration visible but
                // undecided, and is reported separately.
                gate = gate.and(Gate::UNKNOWN);
                uncertain.push(ctx.locate(attr.span()));
                diagnostics.push(Diagnostic::new(
                    DiagCode::UnsupportedCfg,
                    format!("unsupported cfg syntax: {error}"),
                    ctx.locate(attr.span()),
                ));
            }
        }
    }
    (gate, uncertain)
}

fn path_attr_of(ctx: &Ctx<'_>, attrs: &[syn::Attribute]) -> Result<PathAttr, Diagnostic> {
    for attr in attrs {
        if attr.path().is_ident("cfg_attr")
            && let syn::Meta::List(list) = &attr.meta
            && contains_path_attr(list)
        {
            let location = ctx.locate(attr.span());
            let args = meta_list(list).map_err(|error| {
                Diagnostic::new(
                    DiagCode::UnsupportedCfg,
                    format!("cannot parse cfg_attr arguments: {error}"),
                    location.clone(),
                )
            })?;
            let mut arguments = args.iter();
            let condition_meta = arguments.next().ok_or_else(|| {
                Diagnostic::new(
                    DiagCode::UnsupportedCfg,
                    "empty cfg_attr".into(),
                    location.clone(),
                )
            })?;
            let condition = predicate(condition_meta).map_err(|error| {
                Diagnostic::new(
                    DiagCode::UnsupportedCfg,
                    format!("cannot parse the cfg_attr condition: {error}"),
                    location.clone(),
                )
            })?;
            let Some(path_meta) = arguments.find(|meta| meta.path().is_ident("path")) else {
                return Err(Diagnostic::new(
                    DiagCode::ConditionalPathAttr,
                    "only a direct conditional #[path] is supported; nested cfg_attr paths \
                     are not"
                        .into(),
                    location,
                ));
            };
            let Some(value) = meta_path_value(path_meta) else {
                return Err(Diagnostic::new(
                    DiagCode::ConditionalPathAttr,
                    "the conditional #[path] must be a string literal".into(),
                    location,
                ));
            };
            return Ok(PathAttr::Conditional {
                value,
                condition,
                location,
            });
        }
        if attr.path().is_ident("path") {
            let location = ctx.locate(attr.span());
            return match meta_path_value(&attr.meta) {
                Some(value) => Ok(PathAttr::Always(value)),
                None => Err(Diagnostic::new(
                    DiagCode::ConditionalPathAttr,
                    "#[path] must be a string literal".into(),
                    location,
                )),
            };
        }
    }
    Ok(PathAttr::None)
}

fn meta_path_value(meta: &syn::Meta) -> Option<String> {
    if let syn::Meta::NameValue(value) = meta
        && let syn::Expr::Lit(expression) = &value.value
        && let syn::Lit::Str(literal) = &expression.lit
    {
        return Some(literal.value());
    }
    None
}

fn fn_summary(function: &ItemFn, ctx: &Ctx<'_>) -> FnSummary {
    FnSummary {
        name: strip_raw_ident(&function.sig.ident),
        is_async: function.sig.asyncness.is_some(),
        params: function
            .sig
            .inputs
            .iter()
            .map(|argument| {
                let ty = ctx.slice(argument.span());
                match argument {
                    syn::FnArg::Receiver(_) => FnParam {
                        name: "self".into(),
                        ty,
                    },
                    syn::FnArg::Typed(pat_type) => FnParam {
                        name: match &*pat_type.pat {
                            syn::Pat::Ident(pattern) => strip_raw_ident(&pattern.ident),
                            _ => "_".into(),
                        },
                        ty,
                    },
                }
            })
            .collect(),
        return_type: match &function.sig.output {
            syn::ReturnType::Default => None,
            syn::ReturnType::Type(_, ty) => Some(ctx.slice(ty.span())),
        },
    }
}

/// Restricted key/value extraction from an owner open function (#802 §6.2):
/// the `key: K` parameter (a missing key means a global `()` observation)
/// and the single type parameter of the observation wrapper in
/// `Result<Wrapper<T>, E>` or `Wrapper<T>`.
fn extract_key_value(signature: &syn::Signature) -> Result<(TypeRef, TypeRef), String> {
    if !signature.generics.params.is_empty() {
        return Err("generic owner functions cannot be statically resolved".into());
    }
    let key = signature.inputs.iter().find_map(|argument| match argument {
        syn::FnArg::Typed(pat_type)
            if matches!(&*pat_type.pat, syn::Pat::Ident(pattern) if pattern.ident == "key") =>
        {
            Some(&*pat_type.ty)
        }
        _ => None,
    });
    let key = match key {
        Some(ty) => type_ref(ty)?,
        None => TypeRef::Unit,
    };
    let return_type = match &signature.output {
        syn::ReturnType::Default => {
            return Err("the owner function returns nothing".into());
        }
        syn::ReturnType::Type(_, ty) => ty,
    };
    let carrier = unwrap_result(return_type);
    let value = single_type_argument(carrier).ok_or_else(|| {
        "the return type must be an observation wrapper with exactly one type parameter, or \
         Result<wrapper, E>"
            .to_owned()
    })?;
    Ok((key, type_ref(value)?))
}

/// For a `Result<Carrier, E>` return, the Ok carrier; otherwise the type.
fn unwrap_result(ty: &syn::Type) -> &syn::Type {
    let syn::Type::Path(type_path) = ty else {
        return ty;
    };
    let Some(last) = type_path.path.segments.last() else {
        return ty;
    };
    if last.ident != "Result" {
        return ty;
    }
    let syn::PathArguments::AngleBracketed(arguments) = &last.arguments else {
        return ty;
    };
    let types = argument_types(arguments);
    if types.len() == 2 { types[0] } else { ty }
}

/// The single type argument of the observation wrapper, if any.
fn single_type_argument(ty: &syn::Type) -> Option<&syn::Type> {
    let syn::Type::Path(type_path) = ty else {
        return None;
    };
    let last = type_path.path.segments.last()?;
    let syn::PathArguments::AngleBracketed(arguments) = &last.arguments else {
        return None;
    };
    let types = argument_types(arguments);
    if types.len() == 1 {
        types.first().copied()
    } else {
        None
    }
}

fn argument_types(arguments: &syn::AngleBracketedGenericArguments) -> Vec<&syn::Type> {
    arguments
        .args
        .iter()
        .filter_map(|argument| match argument {
            syn::GenericArgument::Type(ty) => Some(ty),
            _ => None,
        })
        .collect()
}
