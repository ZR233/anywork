use proc_macro2::Span;
use serde::Serialize;
use std::ops::Range;
use syn::{
    Attribute, Meta, Token,
    punctuated::Punctuated,
    spanned::Spanned,
    visit::{self, Visit},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Truth {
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
pub(super) struct Gate([Truth; 2]);

impl Gate {
    const ALWAYS: Self = Self([Truth::Yes; 2]);
    const TEST: Self = Self([Truth::No, Truth::Yes]);

    fn and(self, other: Self) -> Self {
        Self([self.0[0].and(other.0[0]), self.0[1].and(other.0[1])])
    }

    fn or(self, other: Self) -> Self {
        self.not().and(other.not()).not()
    }

    fn not(self) -> Self {
        Self([self.0[0].not(), self.0[1].not()])
    }

    pub(super) fn allows(self, test: bool) -> bool {
        self.0[usize::from(test)] != Truth::No
    }

    fn test_sensitive(self) -> bool {
        self.0[0] != self.0[1]
    }
}

fn meta_list(list: &syn::MetaList) -> syn::Result<Punctuated<Meta, Token![,]>> {
    list.parse_args_with(Punctuated::parse_terminated)
}

// Two independent observations: a normal build and a `cfg(test)` build. Other
// predicates are unknown, not assumed false or assumed to match the current host.
fn predicate(meta: &Meta) -> syn::Result<Gate> {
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

fn test_attribute(path: &syn::Path) -> bool {
    path.is_ident("test")
        || path.is_ident("bench")
        || (path.segments.len() == 2
            && path.segments[0].ident == "tokio"
            && path.segments[1].ident == "test")
}

fn attribute_gate(meta: &Meta) -> syn::Result<Gate> {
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

#[derive(Debug, Serialize, PartialEq, Eq)]
pub(super) struct Note {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub byte_range: Option<Range<usize>>,
    pub detail: String,
}

pub(super) struct Edge {
    pub gate: Gate,
    pub range: Range<usize>,
    pub inline: Vec<Inline>,
    pub kind: EdgeKind,
}

#[derive(Clone)]
pub(super) struct Inline {
    pub name: String,
    pub path: Option<String>,
}

pub(super) enum EdgeKind {
    Module { name: String, path: Option<String> },
    IncludeRust(String),
    Resource(String),
}

pub(super) struct Scan {
    pub gate: Gate,
    pub tests: Vec<Range<usize>>,
    pub inactive: Vec<Range<usize>>,
    pub unknown: Vec<Range<usize>>,
    pub edges: Vec<Edge>,
    pub opaque_macros: usize,
    pub notes: Vec<Note>,
}

impl Default for Scan {
    fn default() -> Self {
        Self {
            gate: Gate::ALWAYS,
            tests: Vec::new(),
            inactive: Vec::new(),
            unknown: Vec::new(),
            edges: Vec::new(),
            opaque_macros: 0,
            notes: Vec::new(),
        }
    }
}

pub(super) fn scan(bytes: &[u8]) -> Scan {
    let mut scan = Scan::default();
    let result = std::str::from_utf8(bytes)
        .map_err(|error| error.to_string())
        .and_then(|text| {
            syn::parse_file(text)
                .map(|file| (text, file))
                .map_err(|error| error.to_string())
        });
    let (text, file) = match result {
        Ok(input) => input,
        Err(detail) => {
            scan.unknown.push(0..bytes.len());
            scan.notes.push(Note {
                kind: "rust_parse_error",
                byte_range: None,
                detail,
            });
            return scan;
        }
    };
    // Syn parse_file strips these exact prefixes before passing text to proc_macro2.
    // byte_range() is UTF-8 byte based; line/column locations are not used here.
    let offset = usize::from(text.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
        + file.shebang.as_ref().map_or(0, String::len);
    let mut visitor = Visitor {
        scan,
        gate: Gate::ALWAYS,
        inline: Vec::new(),
        offset,
        bytes,
        owned_attrs: Default::default(),
    };
    visitor.scan.gate = visitor.attrs(&file.attrs);
    visitor.gate = visitor.scan.gate;
    visit::visit_file(&mut visitor, &file);
    visitor.scan
}

struct Visitor<'a> {
    scan: Scan,
    gate: Gate,
    inline: Vec<Inline>,
    offset: usize,
    bytes: &'a [u8],
    owned_attrs: std::collections::BTreeSet<usize>,
}

impl Visitor<'_> {
    fn range(&self, span: Span) -> Range<usize> {
        let range = span.byte_range();
        range.start + self.offset..range.end + self.offset
    }

    fn note(&mut self, kind: &'static str, range: Range<usize>, detail: String) {
        self.scan.notes.push(Note {
            kind,
            byte_range: Some(range),
            detail,
        });
    }

    fn attrs(&mut self, attrs: &[Attribute]) -> Gate {
        let mut gate = Gate::ALWAYS;
        for attr in attrs {
            if !attr.path().is_ident("cfg")
                && !attr.path().is_ident("cfg_attr")
                && !test_attribute(attr.path())
            {
                continue;
            }
            let range = self.range(attr.span());
            self.owned_attrs.insert(range.start);
            match attribute_gate(&attr.meta) {
                Ok(value) => {
                    gate = gate.and(value);
                    if value.0.contains(&Truth::Maybe) {
                        let source =
                            String::from_utf8_lossy(&self.bytes[range.clone()]).into_owned();
                        let kind = if value.test_sensitive() {
                            "conditional_test_boundary"
                        } else {
                            "conditional_union"
                        };
                        self.note(kind, range, source);
                    }
                }
                Err(error) => {
                    self.note("unsupported_cfg", range, error.to_string());
                    self.scan.unknown.push(0..self.bytes.len());
                }
            }
        }
        gate
    }

    fn owner<'ast, T: Spanned>(
        &mut self,
        node: &'ast T,
        attrs: &[Attribute],
        visit: impl FnOnce(&mut Self, &'ast T),
    ) {
        let local = self.attrs(attrs);
        let outer = self.gate;
        self.gate = outer.and(local);
        if !local.allows(false) && outer.allows(false) {
            let range = self.range(node.span());
            if local.allows(true) {
                self.scan.tests.push(range);
            } else {
                self.scan.inactive.push(range);
            }
        }
        visit(self, node);
        self.gate = outer;
    }

    fn edge(&mut self, kind: EdgeKind, span: Span) {
        self.scan.edges.push(Edge {
            gate: self.gate,
            range: self.range(span),
            inline: self.inline.clone(),
            kind,
        });
    }

    fn module_path(&mut self, attrs: &[Attribute]) -> Result<Option<String>, ()> {
        for attr in attrs {
            if attr.path().is_ident("cfg_attr")
                && let Meta::List(list) = &attr.meta
                && contains_path_attr(list)
            {
                let range = self.range(attr.span());
                self.note(
                    "unsupported_module_path",
                    range.clone(),
                    "conditional #[path]".into(),
                );
                self.scan.unknown.push(range);
                return Err(());
            }
            if attr.path().is_ident("path") {
                if let Meta::NameValue(value) = &attr.meta
                    && let syn::Expr::Lit(expr) = &value.value
                    && let syn::Lit::Str(lit) = &expr.lit
                {
                    return Ok(Some(lit.value()));
                }
                let range = self.range(attr.span());
                self.note(
                    "unsupported_module_path",
                    range.clone(),
                    "non-literal #[path]".into(),
                );
                self.scan.unknown.push(range);
                return Err(());
            }
        }
        Ok(None)
    }

    fn verbatim(&mut self, tokens: &proc_macro2::TokenStream) {
        let range = self.range(tokens.span());
        self.note(
            "verbatim_rust",
            range.clone(),
            "Syn retained unparsed syntax".into(),
        );
        self.scan.unknown.push(range);
    }
}

fn contains_path_attr(list: &syn::MetaList) -> bool {
    meta_list(list).is_ok_and(|args| args.iter().skip(1).any(|arg| {
        arg.path().is_ident("path")
            || matches!(arg, Meta::List(nested) if nested.path.is_ident("cfg_attr") && contains_path_attr(nested))
    }))
}

macro_rules! owner_variants {
    ($self:ident, $node:ident, $enum:ident, $visit:ident; $($variant:ident),+ $(,)?) => {
        match $node {
            $(syn::$enum::$variant(value) => $self.owner($node, &value.attrs, visit::$visit),)+
            syn::$enum::Verbatim(tokens) => $self.verbatim(tokens),
            _ => visit::$visit($self, $node),
        }
    };
}

macro_rules! owner_nodes {
    ($($visit:ident: $node:ident),+ $(,)?) => {$(
        fn $visit(&mut self, node: &'ast syn::$node) {
            self.owner(node, &node.attrs, visit::$visit);
        }
    )+};
}

impl<'ast> Visit<'ast> for Visitor<'_> {
    fn visit_item(&mut self, node: &'ast syn::Item) {
        if let syn::Item::Mod(module) = node {
            self.owner(node, &module.attrs, |this, node| {
                let Ok(path) = this.module_path(&module.attrs) else {
                    return;
                };
                let name = module.ident.to_string();
                let name = name.strip_prefix("r#").unwrap_or(&name).to_owned();
                if module.content.is_some() {
                    this.inline.push(Inline { name, path });
                    visit::visit_item(this, node);
                    this.inline.pop();
                } else {
                    this.edge(EdgeKind::Module { name, path }, module.ident.span());
                }
            });
        } else {
            owner_variants!(self, node, Item, visit_item;
                Const, Enum, ExternCrate, Fn, ForeignMod, Impl, Macro, Static, Struct,
                Trait, TraitAlias, Type, Union, Use);
        }
    }

    fn visit_impl_item(&mut self, node: &'ast syn::ImplItem) {
        owner_variants!(self, node, ImplItem, visit_impl_item; Const, Fn, Type, Macro);
    }
    fn visit_trait_item(&mut self, node: &'ast syn::TraitItem) {
        owner_variants!(self, node, TraitItem, visit_trait_item; Const, Fn, Type, Macro);
    }
    fn visit_foreign_item(&mut self, node: &'ast syn::ForeignItem) {
        owner_variants!(self, node, ForeignItem, visit_foreign_item; Fn, Static, Type, Macro);
    }
    fn visit_expr(&mut self, node: &'ast syn::Expr) {
        owner_variants!(self, node, Expr, visit_expr;
            Array, Assign, Async, Await, Binary, Block, Break, Call, Cast, Closure, Const,
            Continue, Field, ForLoop, Group, If, Index, Infer, Let, Lit, Loop, Macro, Match,
            MethodCall, Paren, Path, Range, RawAddr, Reference, Repeat, Return, Struct, Try,
            TryBlock, Tuple, Unary, Unsafe, While, Yield);
    }
    owner_nodes!(
        visit_arm: Arm, visit_field: Field, visit_field_pat: FieldPat, visit_field_value: FieldValue,
        visit_local: Local, visit_stmt_macro: StmtMacro, visit_variant: Variant,
    );

    fn visit_type(&mut self, node: &'ast syn::Type) {
        if let syn::Type::Verbatim(tokens) = node {
            self.verbatim(tokens);
        } else {
            visit::visit_type(self, node);
        }
    }
    fn visit_pat(&mut self, node: &'ast syn::Pat) {
        if let syn::Pat::Verbatim(tokens) = node {
            self.verbatim(tokens);
        } else {
            visit::visit_pat(self, node);
        }
    }

    fn visit_attribute(&mut self, attr: &'ast Attribute) {
        let range = self.range(attr.span());
        if !self.owned_attrs.contains(&range.start)
            && matches!(attr.path().get_ident(), Some(path) if path == "cfg" || path == "cfg_attr")
        {
            // Syn knows the attribute, but this visitor does not know its owning span.
            // Only an unhandled boundary that could change the production/test split
            // affects classification; target-only predicates already belong to the union.
            match attribute_gate(&attr.meta) {
                Ok(gate) if gate.allows(false) => {}
                _ => {
                    self.note(
                        "unowned_cfg",
                        range,
                        "cannot attribute the enclosing span".into(),
                    );
                    self.scan.unknown.push(0..self.bytes.len());
                }
            }
        }
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.scan.opaque_macros += 1;
        let path = mac.path.segments.last().map(|part| part.ident.to_string());
        let path = path.as_deref();
        if matches!(path, Some("include" | "include_str" | "include_bytes")) {
            if let Ok(lit) = mac.parse_body::<syn::LitStr>() {
                let kind = if path == Some("include") {
                    EdgeKind::IncludeRust(lit.value())
                } else {
                    EdgeKind::Resource(lit.value())
                };
                self.edge(kind, mac.span());
            } else {
                let range = self.range(mac.span());
                // Keep a runtime expression that reads a resource. Unknown included *Rust*
                // is not attributed to the surrounding source category.
                if path == Some("include") {
                    self.scan.unknown.push(range.clone());
                }
                self.note(
                    "nonliteral_include",
                    range,
                    "macro input not expanded".into(),
                );
            }
        } else if path == Some("cfg_if") {
            let range = self.range(mac.span());
            self.scan.unknown.push(range.clone());
            self.note("opaque_cfg_macro", range, "cfg_if body not expanded".into());
        }
    }
}
