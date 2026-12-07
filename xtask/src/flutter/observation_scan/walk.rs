//! Module-tree traversal collecting observation declarations.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::ops::Range;
use std::path::Path;

use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::{Item, ItemFn, ItemMacro, ItemMod};

use super::decl::{
    ExportSpec, RawExport, RawFamily, finish_export, finish_family, strip_raw_ident, type_ref,
};
use super::diag::{DiagCode, Diagnostic};
use super::ir::{FamilySummary, FnParam, FnSummary, ModulePath, SourceLocation, TypeRef};
use crate::module_tree::{
    Edge, EdgeKind, Gate, Inline, ResolveError, Truth, meta_list, parent, predicate, resolve,
    test_attribute,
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
    /// Generic functions are invalid owners, not a signature inference
    /// failure that explicit key/value bindings can override.
    pub(super) extracted: Result<(TypeRef, TypeRef), OwnerExtractionError>,
}

pub(super) enum OwnerExtractionError {
    GenericFunction,
    /// Only these inference failures may use explicit key/value bindings.
    Signature(String),
}

/// Walking context for one file's items.
#[derive(Clone)]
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
        condition: Truth,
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

struct AppliedAttrs {
    gate: Gate,
    uncertain: Vec<SourceLocation>,
    path: PathAttr,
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
        if gate.production() == Truth::No {
            return;
        }
        if self.stack.iter().any(|seen| seen == file) {
            self.file_error(
                file,
                module,
                "module or include cycle re-enters this file".into(),
                DiagCode::ModuleCycle,
            );
            return;
        }
        match std::fs::metadata(file) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                self.file_error(
                    file,
                    module,
                    "module source is not a regular file".into(),
                    DiagCode::NonRegularSource,
                );
                return;
            }
            Err(error) => {
                let code = if error.kind() == io::ErrorKind::NotFound {
                    DiagCode::ModuleResolution
                } else {
                    DiagCode::ModuleIo
                };
                self.file_error(
                    file,
                    module,
                    format!("cannot inspect module file: {error:?}"),
                    code,
                );
                return;
            }
        }
        let bytes = match std::fs::read(file) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.file_error(
                    file,
                    module,
                    format!("cannot read module file: {error:?}"),
                    if error.kind() == io::ErrorKind::NotFound {
                        DiagCode::ModuleResolution
                    } else {
                        DiagCode::ModuleIo
                    },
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
            gate,
            uncertain,
        };
        // Inner file attributes gate every item in the file.
        let Some(applied) = apply_attrs(&ctx, &file_tree.attrs, &mut self.diagnostics, false)
        else {
            return;
        };
        ctx.gate = applied.gate;
        ctx.uncertain.extend(applied.uncertain);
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
        if ctx.gate.production() == Truth::No {
            return;
        }
        for item in items {
            let Some(applied) = apply_attrs(
                ctx,
                item_attrs(item),
                &mut self.diagnostics,
                matches!(item, Item::Mod(_)),
            ) else {
                continue;
            };
            let mut item_ctx = ctx.clone();
            item_ctx.gate = applied.gate;
            item_ctx.uncertain.extend(applied.uncertain);
            match item {
                Item::Mod(module) => self.item_mod(&mut item_ctx, module, applied.path),
                Item::Fn(function) => self.item_fn(&mut item_ctx, function),
                Item::Macro(macro_item) => self.item_macro(&mut item_ctx, macro_item),
                Item::Impl(implementation) => {
                    for impl_item in &implementation.items {
                        if let syn::ImplItem::Macro(nested) = impl_item
                            && apply_attrs(&item_ctx, &nested.attrs, &mut self.diagnostics, false)
                                .is_some()
                        {
                            self.reject_impl_level_macro(&item_ctx, &nested.mac);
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
        let entry_uncertain = ctx.uncertain.clone();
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

    fn item_mod(&mut self, ctx: &mut Ctx<'_>, module: &ItemMod, path_attr: PathAttr) {
        let effective = ctx.gate;
        let child_uncertain = ctx.uncertain.clone();
        let name = strip_raw_ident(&module.ident);
        if let Some((_, items)) = &module.content {
            // Inline module: children resolve under `<child dir>/<name>`, or
            // under the `#[path]` value when one is given.
            let inline_path = match path_attr {
                PathAttr::None => None,
                PathAttr::Always(value) => Some(value),
                PathAttr::Conditional {
                    value,
                    condition,
                    location,
                } => match condition {
                    Truth::No => None,
                    Truth::Yes => Some(value),
                    Truth::Maybe => {
                        self.diagnostics.push(Diagnostic::new(
                            DiagCode::ConditionalPathAttr,
                            "the inline module path depends on undetermined cfg".into(),
                            location,
                        ));
                        return;
                    }
                },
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
        // Only the canonical crate-root module is eligible for generated-output
        // exclusion. Nested names and arbitrary #[path] references are scanned.
        if name == "events_generated"
            && ctx.module == ModulePath::root()
            && path_attr.value().is_none()
        {
            let edge = Edge {
                gate: effective,
                range: ctx.byte_range(module.ident.span()),
                inline: ctx.inline.clone(),
                kind: EdgeKind::Module {
                    name: name.clone(),
                    path: None,
                },
            };
            let resolved = match resolve_source(ctx.file, &ctx.module_dir, &edge) {
                Ok(target) => Ok(target),
                Err(SourceResolveError::Rule(error)) => Err(error),
                Err(error) => {
                    self.diagnostics.push(Diagnostic::new(
                        error.code(),
                        error.to_string(),
                        ctx.locate(module.ident.span()),
                    ));
                    return;
                }
            };
            if let Some(problem) = generated_index_rejection(resolved) {
                self.diagnostics.push(Diagnostic::new(
                    DiagCode::GeneratedOutputCollision,
                    problem,
                    ctx.locate(module.ident.span()),
                ));
            }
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
            } => match condition {
                Truth::No => vec![PathVariant {
                    path: None,
                    uncertain: None,
                }],
                Truth::Yes => vec![PathVariant {
                    path: Some(value),
                    uncertain: None,
                }],
                Truth::Maybe => {
                    self.diagnostics.push(Diagnostic::new(
                        DiagCode::ConditionalPathAttr,
                        "the module path depends on undetermined cfg; neither file is assumed active".into(),
                        location,
                    ));
                    return;
                }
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
            match resolve_source(ctx.file, &ctx.module_dir, &edge) {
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
                    self.diagnostics.push(Diagnostic::new(
                        error.code(),
                        format!("cannot resolve module `{name}`: {error}"),
                        ctx.locate(module.ident.span()),
                    ));
                }
            }
        }
    }

    fn item_macro(&mut self, ctx: &mut Ctx<'_>, macro_item: &ItemMacro) {
        let effective = ctx.gate;
        let entry_uncertain = ctx.uncertain.clone();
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
                let edge = Edge {
                    gate: effective,
                    range: ctx.byte_range(mac.span()),
                    inline: ctx.inline.clone(),
                    kind: EdgeKind::IncludeRust(value),
                };
                match resolve_source(ctx.file, &ctx.module_dir, &edge) {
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
                        self.diagnostics.push(Diagnostic::new(
                            error.code(),
                            format!("cannot resolve include! target: {error}"),
                            ctx.locate(mac.span()),
                        ));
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

fn item_attrs(item: &Item) -> &[syn::Attribute] {
    match item {
        Item::Const(item) => &item.attrs,
        Item::Enum(item) => &item.attrs,
        Item::ExternCrate(item) => &item.attrs,
        Item::Fn(item) => &item.attrs,
        Item::ForeignMod(item) => &item.attrs,
        Item::Impl(item) => &item.attrs,
        Item::Macro(item) => &item.attrs,
        Item::Mod(item) => &item.attrs,
        Item::Static(item) => &item.attrs,
        Item::Struct(item) => &item.attrs,
        Item::Trait(item) => &item.attrs,
        Item::TraitAlias(item) => &item.attrs,
        Item::Type(item) => &item.attrs,
        Item::Union(item) => &item.attrs,
        Item::Use(item) => &item.attrs,
        _ => &[],
    }
}

#[derive(Debug)]
pub(super) enum SourceResolveError {
    Rule(ResolveError),
    Io { path: String, error: io::Error },
    NonRegular { path: String },
}

impl SourceResolveError {
    pub(super) fn code(&self) -> DiagCode {
        match self {
            Self::Rule(_) => DiagCode::ModuleResolution,
            Self::Io { .. } => DiagCode::ModuleIo,
            Self::NonRegular { .. } => DiagCode::NonRegularSource,
        }
    }
}

impl fmt::Display for SourceResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rule(error) => write!(f, "{error}"),
            Self::Io { path, error } => write!(f, "cannot inspect `{path}`: {error:?}"),
            Self::NonRegular { path } => write!(f, "`{path}` is not a regular source file"),
        }
    }
}

fn resolve_source(
    file: &str,
    module_dir: &str,
    edge: &Edge,
) -> Result<(String, String), SourceResolveError> {
    resolve_source_with(file, module_dir, edge, &|path| std::fs::metadata(path))
}

/// Preserve shared path rules, but do not let its bool callback erase an I/O failure.
/// The callback stops all further filesystem probes after the first hard error.
pub(super) fn resolve_source_with(
    file: &str,
    module_dir: &str,
    edge: &Edge,
    metadata: &dyn Fn(&str) -> io::Result<std::fs::Metadata>,
) -> Result<(String, String), SourceResolveError> {
    let error = RefCell::new(None);
    let first = Cell::new(true);
    let explicit_directory = matches!(&edge.kind, EdgeKind::Module { path: Some(_), .. });
    let exists = |path: &str| {
        if error.borrow().is_some() {
            return false;
        }
        let first_probe = first.replace(false);
        match metadata(path) {
            Ok(meta) if meta.is_file() => true,
            // #[path = "directory"] legally falls back to directory/mod.rs.
            Ok(meta) if first_probe && explicit_directory && meta.is_dir() => false,
            Ok(_) => {
                *error.borrow_mut() = Some(SourceResolveError::NonRegular { path: path.into() });
                false
            }
            Err(failure) if failure.kind() == io::ErrorKind::NotFound => false,
            Err(failure) => {
                *error.borrow_mut() = Some(SourceResolveError::Io {
                    path: path.into(),
                    error: failure,
                });
                false
            }
        }
    };
    let resolved = resolve(&exists, file, module_dir, edge);
    match error.into_inner() {
        Some(error) => Err(error),
        None => resolved.map_err(SourceResolveError::Rule),
    }
}

fn last_segment(path: &syn::Path) -> Option<String> {
    path.segments
        .last()
        .map(|segment| strip_raw_ident(&segment.ident))
}

fn production_and(left: Truth, right: Truth) -> Truth {
    match (left, right) {
        (Truth::No, _) | (_, Truth::No) => Truth::No,
        (Truth::Yes, Truth::Yes) => Truth::Yes,
        _ => Truth::Maybe,
    }
}

/// Validate the syntax that the shared evaluator deliberately abstracts away.
/// This is called only for predicates that are actually evaluated, never for
/// payloads behind a non-injecting cfg_attr.
fn production_predicate(meta: &syn::Meta) -> syn::Result<Truth> {
    fn validate(meta: &syn::Meta) -> syn::Result<()> {
        if let syn::Meta::List(list) = meta
            && (list.path.is_ident("all") || list.path.is_ident("any") || list.path.is_ident("not"))
        {
            if !matches!(list.delimiter, syn::MacroDelimiter::Paren(_)) {
                return Err(syn::Error::new_spanned(
                    list,
                    "cfg all/any/not predicates require parentheses",
                ));
            }
            let args = meta_list(list)?;
            if list.path.is_ident("not") && args.len() != 1 {
                return Err(syn::Error::new_spanned(
                    list,
                    "expected one not() predicate",
                ));
            }
            for argument in args {
                validate(&argument)?;
            }
        }
        Ok(())
    }
    validate(meta)?;
    Ok(predicate(meta)?.production())
}

/// Parse the attribute's own structure, not the semantics of its payload.
fn cfg_attr_arguments(meta: &syn::Meta) -> syn::Result<(Truth, Vec<syn::Meta>)> {
    let syn::Meta::List(list) = meta else {
        return Err(syn::Error::new_spanned(
            meta,
            "cfg_attr requires a condition followed by a comma in parentheses",
        ));
    };
    if !matches!(list.delimiter, syn::MacroDelimiter::Paren(_)) {
        return Err(syn::Error::new_spanned(
            list,
            "cfg_attr requires parentheses",
        ));
    }
    let args = meta_list(list)?;
    let mut pairs = args.into_pairs();
    let Some(syn::punctuated::Pair::Punctuated(condition, _comma)) = pairs.next() else {
        return Err(syn::Error::new_spanned(
            list,
            "cfg_attr requires a comma after its condition, even with no attributes",
        ));
    };
    let condition = production_predicate(&condition)?;
    Ok((
        condition,
        pairs.map(syn::punctuated::Pair::into_value).collect(),
    ))
}

/// Evaluate only the production view. The shared predicate evaluator remains
/// authoritative, but cfg_attr payloads recurse lazily even for Maybe conditions.
/// Errors are buffered until the whole item's effective activity is known.
fn production_attribute_gate(meta: &syn::Meta, errors: &mut Vec<syn::Error>) -> Truth {
    let mut evaluate = || -> syn::Result<Truth> {
        if meta.path().is_ident("cfg") {
            let syn::Meta::List(list) = meta else {
                return Err(syn::Error::new_spanned(
                    meta,
                    "cfg requires exactly one predicate in parentheses",
                ));
            };
            if !matches!(list.delimiter, syn::MacroDelimiter::Paren(_)) {
                return Err(syn::Error::new_spanned(list, "cfg requires parentheses"));
            }
            let args = meta_list(list)?;
            if args.len() != 1 {
                return Err(syn::Error::new_spanned(list, "expected one cfg predicate"));
            }
            return production_predicate(&args[0]);
        }
        if meta.path().is_ident("cfg_attr") {
            let (condition, attrs) = cfg_attr_arguments(meta)?;
            if condition == Truth::No {
                return Ok(Truth::Yes);
            }
            let applied = attrs.iter().fold(Truth::Yes, |gate, attr| {
                production_and(gate, production_attribute_gate(attr, errors))
            });
            // !condition OR applied: a harmless payload is harmless even when
            // its injection is unknown; an uncertain disabling payload is not.
            return Ok(match (condition, applied) {
                (_, Truth::Yes) => Truth::Yes,
                (Truth::Yes, value) => value,
                _ => Truth::Maybe,
            });
        }
        Ok(if test_attribute(meta.path()) {
            Truth::No
        } else {
            Truth::Yes
        })
    };
    match evaluate() {
        Ok(gate) => gate,
        Err(error) => {
            errors.push(error);
            Truth::Maybe
        }
    }
}

fn apply_attrs(
    ctx: &Ctx<'_>,
    attrs: &[syn::Attribute],
    diagnostics: &mut Vec<Diagnostic>,
    check_module_paths: bool,
) -> Option<AppliedAttrs> {
    if ctx.gate.production() == Truth::No {
        return None;
    }
    let mut gate = Truth::Yes;
    let mut uncertain = Vec::new();
    let mut errors = Vec::new();
    for attr in attrs {
        if !attr.path().is_ident("cfg")
            && !attr.path().is_ident("cfg_attr")
            && !test_attribute(attr.path())
        {
            continue;
        }
        let value = production_attribute_gate(&attr.meta, &mut errors);
        gate = production_and(gate, value);
        if value == Truth::Maybe {
            uncertain.push(ctx.locate(attr.span()));
        }
    }
    let effective = production_and(ctx.gate.production(), gate);
    if effective == Truth::No {
        return None;
    }
    diagnostics.extend(errors.into_iter().map(|error| {
        Diagnostic::new(
            DiagCode::UnsupportedCfg,
            format!("unsupported cfg syntax: {error}"),
            ctx.locate(error.span()),
        )
    }));
    // These are this module item's own attribute semantics, not traversal.
    // Validate them for Yes and Maybe, after No has suppressed all semantics.
    // path_attr_of only parses attributes: no resolver or filesystem access.
    let path = if check_module_paths {
        match path_attr_of(ctx, attrs) {
            Ok(path) => Some(path),
            Err(diagnostic) => {
                diagnostics.push(diagnostic);
                None
            }
        }
    } else {
        Some(PathAttr::None)
    };
    if effective == Truth::Maybe {
        if let Some(PathAttr::Conditional {
            condition: Truth::Maybe,
            location,
            ..
        }) = &path
        {
            diagnostics.push(Diagnostic::new(
                DiagCode::ConditionalPathAttr,
                "the module path depends on undetermined cfg; no target is assumed active".into(),
                location.clone(),
            ));
        }
        diagnostics.push(Diagnostic::new(
            DiagCode::UndeterminedCfg,
            "production activity cannot be determined; item contents and module/include targets are not assumed active or absent".into(),
            uncertain.first().cloned().unwrap_or_else(|| ctx.locate(Span::call_site())),
        ));
        return None;
    }
    // Only production-Yes items reach traversal; preserve the inherited shared
    // gate instead of inventing a test-view result for this production-only fold.
    Some(AppliedAttrs {
        gate: ctx.gate,
        uncertain,
        path: path?,
    })
}

fn path_attr_of(ctx: &Ctx<'_>, attrs: &[syn::Attribute]) -> Result<PathAttr, Diagnostic> {
    fn collect(
        meta: &syn::Meta,
        injected: Truth,
        depth: usize,
        location: &SourceLocation,
        paths: &mut Vec<(String, Truth, SourceLocation)>,
    ) -> Result<(), Diagnostic> {
        if injected == Truth::No {
            return Ok(());
        }
        if meta.path().is_ident("cfg_attr") {
            // apply_attrs already buffers syntax failures for this item.
            // An invalid cfg_attr cannot select a path; do not duplicate the
            // error or inspect its payload, but keep checking sibling attrs.
            let Ok((condition, attrs)) = cfg_attr_arguments(meta) else {
                return Ok(());
            };
            let injected = production_and(injected, condition);
            // Do not inspect, extract or validate any non-injected payload.
            if injected == Truth::No {
                return Ok(());
            }
            for attr in attrs {
                collect(&attr, injected, depth + 1, location, paths)?;
            }
        } else if meta.path().is_ident("path") {
            if depth > 1 {
                return Err(Diagnostic::new(
                    DiagCode::ConditionalPathAttr,
                    "an effective or uncertain nested cfg_attr path is not supported".into(),
                    location.clone(),
                ));
            }
            let Some(value) = meta_path_value(meta) else {
                return Err(Diagnostic::new(
                    DiagCode::ConditionalPathAttr,
                    "#[path] must be a string literal".into(),
                    location.clone(),
                ));
            };
            paths.push((value, injected, location.clone()));
        }
        Ok(())
    }

    let mut paths = Vec::new();
    for attr in attrs {
        collect(
            &attr.meta,
            Truth::Yes,
            0,
            &ctx.locate(attr.span()),
            &mut paths,
        )?;
        if paths.len() > 1 {
            return Err(Diagnostic::new(
                DiagCode::ConditionalPathAttr,
                "multiple effective or uncertain #[path] attributes cannot be merged".into(),
                ctx.locate(attr.span()),
            ));
        }
    }
    Ok(match paths.pop() {
        None => PathAttr::None,
        Some((value, Truth::Yes, _)) => PathAttr::Always(value),
        Some((value, condition, location)) => PathAttr::Conditional {
            value,
            condition,
            location,
        },
    })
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
/// These are syntactic conventions only: spelling `Result` does not resolve
/// the standard library type or prove the lexical binding of any wrapper.
fn extract_key_value(
    signature: &syn::Signature,
) -> Result<(TypeRef, TypeRef), OwnerExtractionError> {
    if !signature.generics.params.is_empty() || has_argument_impl_trait(signature) {
        return Err(OwnerExtractionError::GenericFunction);
    }
    extract_non_generic_key_value(signature).map_err(OwnerExtractionError::Signature)
}

/// Argument-position impl Trait introduces anonymous type parameters, including
/// inside references and generic type arguments. Check every input before
/// key selection or recoverable signature inference. Do not inspect the
/// function's output: return-position impl Trait is not an owner type parameter.
/// This walks visible syn syntax only, not type-macro expansion or bindings.
fn has_argument_impl_trait(signature: &syn::Signature) -> bool {
    struct Finder(bool);

    impl<'ast> Visit<'ast> for Finder {
        fn visit_type_impl_trait(&mut self, _node: &'ast syn::TypeImplTrait) {
            self.0 = true;
        }
    }

    let mut finder = Finder(false);
    signature.inputs.iter().any(|argument| {
        finder.visit_fn_arg(argument);
        finder.0
    })
}

fn extract_non_generic_key_value(signature: &syn::Signature) -> Result<(TypeRef, TypeRef), String> {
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
    let carrier = unwrap_result(return_type)?;
    let value = single_type_argument(carrier)?;
    Ok((key, type_ref(value)?))
}

/// For the syntactic `Result<Carrier, E>` form, the first argument; otherwise
/// the type. A malformed Result form must not fall back to a one-argument
/// observation wrapper.
fn unwrap_result(ty: &syn::Type) -> Result<&syn::Type, String> {
    let syn::Type::Path(type_path) = ty else {
        return Ok(ty);
    };
    let Some(last) = type_path.path.segments.last() else {
        return Ok(ty);
    };
    if strip_raw_ident(&last.ident) != "Result" {
        return Ok(ty);
    }
    let types = wrapper_arguments(ty).and_then(argument_types);
    match types.as_deref() {
        Some([carrier, _]) => Ok(*carrier),
        _ => Err("the syntactic Result wrapper requires exactly two type arguments".into()),
    }
}

/// The single type argument of the observation wrapper.
fn single_type_argument(ty: &syn::Type) -> Result<&syn::Type, String> {
    // Only the outer Result convention is unwrapped. A remaining Result
    // (including a malformed one-argument Result) is not an observation carrier.
    if matches!(ty, syn::Type::Path(path)
        if path.path.segments.last().is_some_and(|last| strip_raw_ident(&last.ident) == "Result"))
    {
        return Err("a nested Result is not an observation wrapper".into());
    }
    let types = wrapper_arguments(ty).and_then(argument_types);
    match types.as_deref() {
        Some([value]) => Ok(*value),
        _ => Err(
            "the return type must be an observation wrapper with exactly one type parameter, or \
             Result<wrapper, E>"
                .into(),
        ),
    }
}

/// Wrapper extraction does not resolve associated types or generic
/// qualifiers. Do not silently ignore arguments on earlier path segments.
fn wrapper_arguments(ty: &syn::Type) -> Option<&syn::AngleBracketedGenericArguments> {
    let syn::Type::Path(type_path) = ty else {
        return None;
    };
    if type_path.qself.is_some()
        || type_path
            .path
            .segments
            .iter()
            .rev()
            .skip(1)
            .any(|segment| !matches!(segment.arguments, syn::PathArguments::None))
    {
        return None;
    }
    let last = type_path.path.segments.last()?;
    let syn::PathArguments::AngleBracketed(arguments) = &last.arguments else {
        return None;
    };
    Some(arguments)
}

fn argument_types(arguments: &syn::AngleBracketedGenericArguments) -> Option<Vec<&syn::Type>> {
    arguments
        .args
        .iter()
        .map(|argument| match argument {
            syn::GenericArgument::Type(ty) => Some(ty),
            _ => None,
        })
        .collect()
}

/// First line of the generated observation index. Only a file that starts with
/// it is this generator's own output; a generic `GENERATED CODE` header, the
/// file name and the module position all prove nothing.
pub(crate) const GENERATED_INDEX_MARKER: &str =
    "// generated by `cargo xtask generate-gui`: observation export index - do not edit";

/// Decides whether the crate-root generated index may be skipped, returning the
/// diagnostic when it may not.
///
/// A missing file is a clean checkout and stays silent: there is no output yet
/// and no declaration can be lost. A file is skipped only when it carries the
/// exclusive marker *and* declares nothing itself; anything else fails closed,
/// because skipping it would drop real declarations from the module graph.
fn generated_index_rejection(target: Result<(String, String), ResolveError>) -> Option<String> {
    let (path, _) = match target {
        Ok(resolved) => resolved,
        Err(ResolveError::MissingModule { .. } | ResolveError::TargetNotFound(_)) => return None,
        Err(error) => {
            return Some(format!(
                "cannot resolve the crate-root `events_generated` module: {error}"
            ));
        }
    };
    let flat = path.rsplit('/').next().unwrap_or(&path) == "events_generated.rs";
    if !flat {
        return Some(format!(
            "the crate-root `mod events_generated;` resolved to `{path}`; only the flat \
             `events_generated.rs` file is this generator's output, never a directory module"
        ));
    }
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            return Some(format!(
                "cannot inspect the crate-root `events_generated` module at `{path}`: {error}"
            ));
        }
    };
    if metadata.file_type().is_symlink() {
        return Some(format!(
            "`{path}` is a symbolic link; only a regular file this generator wrote may be skipped"
        ));
    }
    if !metadata.is_file() {
        return Some(format!(
            "`{path}` is not a regular file, so it cannot be this generator's output"
        ));
    }
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) => {
            return Some(format!(
                "cannot read the crate-root `events_generated` module at `{path}`: {error:?}; \
             the scan cannot tell whether it holds declarations"
            ));
        }
    };
    // The publisher and this scan share one byte-level predicate: the marker must
    // open the file and be followed by a newline or EOF. A trailing space or a
    // CRLF is not normalised here, it is refused, so both sides accept the same
    // files.
    if !crate::generated_file::marker_opens(&content, GENERATED_INDEX_MARKER) {
        return Some(format!(
            "`{path}` is not this generator's output: it does not start with the exclusive \
             generated-index marker `{GENERATED_INDEX_MARKER}`. Rename the module, or let \
             `cargo xtask generate-gui` own the path; its declarations cannot be skipped"
        ));
    }
    if let Some(declaration) = ["export_observation!", "channel_family!"]
        .into_iter()
        .find(|declaration| content.contains(declaration))
    {
        return Some(format!(
            "the generated observation index `{path}` contains a real `{declaration}` \
             declaration; a generated index may not carry independent exports, because the scan \
             would have to drop them"
        ));
    }
    // A marker is only a claim; the structure has to prove that skipping the
    // file cannot lose declarations. The generator emits exactly one shape, so
    // anything else fails closed.
    generated_index_shape_problem(&path, &content)
}

/// The only accepted shape of the generated index:
///
/// ```text
/// pub mod events {
///     pub mod <domain> {
///         pub use crate::<path>::<Type>;
///     }
/// }
/// ```
///
/// No attributes, no out-of-line `mod`, no `#[path]`, no `include!`, no macros
/// and no declarations: a skipped file may only re-export real types into
/// inline namespaces, so it cannot hide anything the scan would have to keep.
pub(crate) fn generated_index_shape_problem(path: &str, content: &str) -> Option<String> {
    let file = match syn::parse_file(content) {
        Ok(file) => file,
        Err(error) => {
            return Some(format!(
                "cannot parse the generated observation index `{path}` ({error}); the scan \
                 cannot prove that it holds no declaration"
            ));
        }
    };
    if !file.attrs.is_empty() {
        return Some(format!(
            "the generated observation index `{path}` carries a file-level attribute (`#![…]`), \
             which can change what the file means; the generated index has none"
        ));
    }
    let found = file
        .items
        .first()
        .map_or_else(String::new, |item| format!(", found a {}", item_kind(item)));
    let [syn::Item::Mod(namespace)] = file.items.as_slice() else {
        return Some(format!(
            "the generated observation index `{path}` must contain exactly one \
             `pub mod events {{ … }}` block and nothing else{found}"
        ));
    };
    if namespace.ident != "events" {
        return Some(format!(
            "the generated observation index `{path}` declares `{}`; only `pub mod events` is \
             the accepted namespace",
            namespace.ident
        ));
    }
    if !is_plain_pub(&namespace.vis) {
        return Some(format!(
            "`{}` in the generated index `{path}` must be `pub` so the crate root can re-export it",
            namespace.ident
        ));
    }
    if !namespace.attrs.is_empty() {
        return Some(format!(
            "`{}` in the generated index `{path}` carries attributes; attributes may change paths \
             or conditions, which the scan cannot follow",
            namespace.ident
        ));
    }
    let Some((_, items)) = &namespace.content else {
        return Some(format!(
            "`mod events` in the generated index `{path}` must be an inline block; an out-of-line \
             `mod` would pull in another file the scan skips"
        ));
    };
    let mut domains = BTreeSet::new();
    for item in items {
        match item {
            syn::Item::Mod(domain) => {
                let Some((_, leaves)) = &domain.content else {
                    return Some(format!(
                        "`mod {}` in the generated index `{path}` is out-of-line; only inline \
                         domain namespaces are accepted",
                        domain.ident
                    ));
                };
                if !is_plain_pub(&domain.vis) {
                    return Some(format!(
                        "`{}` in the generated index `{path}` must be a `pub mod` domain",
                        domain.ident
                    ));
                }
                if !domain.attrs.is_empty() {
                    return Some(format!(
                        "domain `{}` in the generated index `{path}` carries attributes; attributes \
                         may change paths or conditions",
                        domain.ident
                    ));
                }
                let name = domain.ident.to_string();
                if !plain_generated_ident(&name) {
                    return Some(format!(
                        "domain `{name}` in the generated index `{path}` is not a plain identifier"
                    ));
                }
                if !domains.insert(name.clone()) {
                    return Some(format!(
                        "the generated index `{path}` declares `pub mod {name}` twice"
                    ));
                }
                for leaf in leaves {
                    match leaf {
                        syn::Item::Use(use_item) => {
                            if let Some(problem) = leaf_use_problem(path, &name, use_item) {
                                return Some(problem);
                            }
                        }
                        other => {
                            return Some(format!(
                                "domain `{name}` in the generated index `{path}` contains a {}; only \
                                 `pub use crate::…;` re-exports are accepted",
                                item_kind(other)
                            ));
                        }
                    }
                }
            }
            syn::Item::Use(_) => {
                return Some(format!(
                    "`pub mod events` in the generated index `{path}` contains a `use`; the \
                     generator only emits inline `pub mod <domain>` namespaces at that level, \
                     so a re-export written there is not this generator's output"
                ));
            }
            other => {
                return Some(format!(
                    "`pub mod events` in the generated index `{path}` contains a {}; only inline \
                     `pub mod` namespaces and `pub use` re-exports are accepted",
                    item_kind(other)
                ));
            }
        }
    }
    None
}

/// One re-export: `pub use crate::<path>::<Type>;` with no rename, glob, group
/// or attribute.
fn leaf_use_problem(path: &str, scope: &str, use_item: &syn::ItemUse) -> Option<String> {
    if !use_item.attrs.is_empty() {
        return Some(format!(
            "`{scope}` in the generated index `{path}` has a `pub use` with attributes; attributes \
             may change paths or conditions"
        ));
    }
    if !is_plain_pub(&use_item.vis) {
        return Some(format!(
            "`{scope}` in the generated index `{path}` has a non-`pub` `use`; the index only \
             re-exports publicly"
        ));
    }
    if use_item.leading_colon.is_some() {
        return Some(format!(
            "`{scope}` in the generated index `{path}` uses a `::`-rooted path; only \
             `crate::…` re-exports are accepted"
        ));
    }
    let mut segments = Vec::new();
    if !collect_use_segments(&use_item.tree, &mut segments) {
        return Some(format!(
            "`{scope}` in the generated index `{path}` uses a rename, glob or group; only \
             `pub use crate::<path>::<Type>;` is accepted"
        ));
    }
    match segments.first().map(String::as_str) {
        Some("crate") => {}
        _ => {
            return Some(format!(
                "`{scope}` in the generated index `{path}` re-exports `{}`; only `crate::…` paths \
                 are accepted so the target is unambiguous",
                segments.join("::")
            ));
        }
    }
    if segments.len() < 2 {
        return Some(format!(
            "`{scope}` in the generated index `{path}` re-exports `crate` itself"
        ));
    }
    // The first segment is the `crate` keyword: it is checked above and is
    // deliberately not an identifier, so only the path below it is a name. The
    // generator itself emits `pub use crate::…;`, so demanding an identifier
    // for `crate` would reject the index this scan is supposed to own.
    for segment in segments.iter().skip(1) {
        if !plain_generated_ident(segment) {
            return Some(format!(
                "`{scope}` in the generated index `{path}` has the path segment `{segment}`, which \
                 is not a plain identifier"
            ));
        }
    }
    None
}

fn collect_use_segments(tree: &syn::UseTree, out: &mut Vec<String>) -> bool {
    match tree {
        syn::UseTree::Path(path) => {
            out.push(path.ident.to_string());
            collect_use_segments(&path.tree, out)
        }
        syn::UseTree::Name(name) => {
            out.push(name.ident.to_string());
            true
        }
        syn::UseTree::Rename(_) | syn::UseTree::Glob(_) | syn::UseTree::Group(_) => false,
    }
}

fn is_plain_pub(vis: &syn::Visibility) -> bool {
    matches!(vis, syn::Visibility::Public(_))
}

/// Human-readable kind of an item that a generated index may not contain.
fn item_kind(item: &syn::Item) -> &'static str {
    match item {
        syn::Item::Mod(module) if module.content.is_none() => "out-of-line `mod` declaration",
        syn::Item::Mod(_) => "inline `mod` declaration",
        syn::Item::Use(_) => "`use` declaration",
        syn::Item::Macro(_) => "macro invocation",
        syn::Item::Fn(_) => "function",
        syn::Item::Struct(_) => "struct",
        syn::Item::Enum(_) => "enum",
        syn::Item::Union(_) => "union",
        syn::Item::Trait(_) => "trait",
        syn::Item::Impl(_) => "impl block",
        syn::Item::TraitAlias(_) => "trait alias",
        syn::Item::Const(_) => "const item",
        syn::Item::Static(_) => "static item",
        syn::Item::Type(_) => "type alias",
        syn::Item::ExternCrate(_) => "`extern crate` item",
        syn::Item::ForeignMod(_) => "`extern` block",
        _ => "item",
    }
}

fn plain_generated_ident(name: &str) -> bool {
    !name.starts_with("r#") && syn::parse_str::<syn::Ident>(name).is_ok()
}
