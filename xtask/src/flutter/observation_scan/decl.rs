//! Parsing of `export_observation!` and `channel_family!` declarations.

use std::collections::BTreeSet;

use proc_macro2::Span;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{Ident, LitInt, LitStr, Token, Visibility, bracketed, parenthesized};

use super::diag::{DiagCode, Diagnostic};
use super::ir::{
    DartValueBinding, DartValueImport, Delivery, Expose, FamilySummary, SourceLocation, SourceRef,
    TypeApplication, TypeRef, TypeSegment,
};
use super::walk::Ctx;
use syn::punctuated::Punctuated;

/// The located, validated form of an `export_observation!` declaration.
#[derive(Default)]
pub(super) struct ExportSpec {
    pub(super) id: Option<String>,
    pub(super) domain: Option<String>,
    pub(super) source: Option<SourceRef>,
    pub(super) delivery: Option<Delivery>,
    pub(super) expose: Option<BTreeSet<Expose>>,
    pub(super) key: Option<TypeRef>,
    pub(super) value: Option<TypeRef>,
    pub(super) codec: Option<TypeRef>,
    pub(super) frame: Option<TypeRef>,
    pub(super) dart: Option<DartValueBinding>,
}

/// The raw token form of an `export_observation!` body, before locations and
/// validation are applied.
#[derive(Default)]
pub(super) struct RawExport {
    pub(super) id: Option<LitStr>,
    pub(super) domain: Option<Ident>,
    pub(super) source: Option<RawSource>,
    pub(super) delivery: Option<Ident>,
    pub(super) expose: Option<Vec<Ident>>,
    pub(super) key: Option<syn::Type>,
    pub(super) value: Option<syn::Type>,
    pub(super) codec: Option<syn::Type>,
    pub(super) frame: Option<syn::Type>,
    pub(super) dart: Option<RawDart>,
    /// (field name, span) of fields that appeared twice.
    pub(super) duplicates: Vec<(String, Span)>,
}

pub(super) struct RawSource {
    pub(super) kind: Ident,
    pub(super) path: Option<syn::Path>,
}

/// The raw `dart: { type: "...", imports: [("uri", "prefix"), ...] }` block.
#[derive(Default)]
pub(super) struct RawDart {
    pub(super) type_expression: Option<LitStr>,
    pub(super) imports: Vec<RawDartImport>,
}

pub(super) struct RawDartImport {
    pub(super) uri: LitStr,
    pub(super) prefix: LitStr,
}

impl Parse for RawDartImport {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let content;
        parenthesized!(content in input);
        let uri: LitStr = content.parse()?;
        content.parse::<Token![,]>()?;
        let prefix: LitStr = content.parse()?;
        if !content.is_empty() {
            return Err(syn::Error::new(
                content.span(),
                "an import is a (uri, prefix) pair",
            ));
        }
        Ok(Self { uri, prefix })
    }
}

impl Parse for RawDart {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut raw = RawDart::default();
        let mut fields = BTreeSet::new();
        while !input.is_empty() {
            // `type` is a Rust keyword, so parse any identifier here.
            let field = Ident::parse_any(input)?;
            if !fields.insert(field.to_string()) {
                return Err(syn::Error::new_spanned(&field, "duplicate dart field"));
            }
            input.parse::<Token![:]>()?;
            match field.to_string().as_str() {
                "type" => raw.type_expression = Some(input.parse::<LitStr>()?),
                "imports" => {
                    if !input.peek(syn::token::Bracket) {
                        return Err(syn::Error::new_spanned(
                            &field,
                            "`imports` must be a bracketed list of (uri, prefix) pairs",
                        ));
                    }
                    let content;
                    bracketed!(content in input);
                    let entries: Punctuated<RawDartImport, Token![,]> =
                        content.call(Punctuated::parse_terminated)?;
                    raw.imports = entries.into_iter().collect();
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        &field,
                        format!("unknown `dart` field `{other}`; expected type or imports"),
                    ));
                }
            }
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(raw)
    }
}

impl Parse for RawExport {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut raw = RawExport::default();
        while !input.is_empty() {
            let field: Ident = input.parse()?;
            input.parse::<Token![:]>()?;
            match field.to_string().as_str() {
                "id" => {
                    let literal: LitStr = input.parse()?;
                    if raw.id.is_none() {
                        raw.id = Some(literal);
                    } else {
                        raw.duplicates.push(("id".into(), field.span()));
                    }
                }
                "domain" => {
                    let ident: Ident = input.parse()?;
                    if raw.domain.is_none() {
                        raw.domain = Some(ident);
                    } else {
                        raw.duplicates.push(("domain".into(), field.span()));
                    }
                }
                "source" => {
                    let kind: Ident = input.parse()?;
                    let path = if input.peek(syn::token::Paren) {
                        let content;
                        parenthesized!(content in input);
                        let path: syn::Path = content.parse()?;
                        if !content.is_empty() {
                            return Err(syn::Error::new(
                                content.span(),
                                "trailing tokens after the source path",
                            ));
                        }
                        Some(path)
                    } else {
                        None
                    };
                    if raw.source.is_none() {
                        raw.source = Some(RawSource { kind, path });
                    } else {
                        raw.duplicates.push(("source".into(), field.span()));
                    }
                }
                "delivery" => {
                    let ident: Ident = input.parse()?;
                    if raw.delivery.is_none() {
                        raw.delivery = Some(ident);
                    } else {
                        raw.duplicates.push(("delivery".into(), field.span()));
                    }
                }
                "expose" => {
                    if !input.peek(syn::token::Bracket) {
                        return Err(syn::Error::new_spanned(
                            &field,
                            "`expose` must be a bracketed list of targets",
                        ));
                    }
                    let content;
                    bracketed!(content in input);
                    let entries: Punctuated<Ident, Token![,]> =
                        content.call(Punctuated::parse_terminated)?;
                    if raw.expose.is_none() {
                        raw.expose = Some(entries.into_iter().collect());
                    } else {
                        raw.duplicates.push(("expose".into(), field.span()));
                    }
                }
                "key" => {
                    let ty: syn::Type = input.parse()?;
                    if raw.key.is_none() {
                        raw.key = Some(ty);
                    } else {
                        raw.duplicates.push(("key".into(), field.span()));
                    }
                }
                "value" => {
                    let ty: syn::Type = input.parse()?;
                    if raw.value.is_none() {
                        raw.value = Some(ty);
                    } else {
                        raw.duplicates.push(("value".into(), field.span()));
                    }
                }
                "dart" => {
                    if !input.peek(syn::token::Brace) {
                        return Err(syn::Error::new_spanned(
                            &field,
                            "`dart` must be a braced block: { type: \"…\", imports: [(\"…\", \"…\")] }",
                        ));
                    }
                    let content;
                    syn::braced!(content in input);
                    let raw_dart: RawDart = content.parse()?;
                    if raw.dart.is_none() {
                        raw.dart = Some(raw_dart);
                    } else {
                        raw.duplicates.push(("dart".into(), field.span()));
                    }
                }
                "codec" => {
                    let ty: syn::Type = input.parse()?;
                    if raw.codec.is_none() {
                        raw.codec = Some(ty);
                    } else {
                        raw.duplicates.push(("codec".into(), field.span()));
                    }
                }
                "frame" => {
                    let ty: syn::Type = input.parse()?;
                    if raw.frame.is_none() {
                        raw.frame = Some(ty);
                    } else {
                        raw.duplicates.push(("frame".into(), field.span()));
                    }
                }
                other => {
                    return Err(syn::Error::new_spanned(
                        &field,
                        format!(
                            "unknown field `{other}`; expected id, domain, source, delivery, \
                             expose, key, value, codec, frame, or dart"
                        ),
                    ));
                }
            }
            if input.peek(Token![,]) {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(raw)
    }
}

/// Converts the raw body into a validated spec plus every declaration-level
/// diagnostic. Missing required fields are reported at `invocation`.
pub(super) fn finish_export(
    raw: RawExport,
    ctx: &Ctx<'_>,
    invocation: SourceLocation,
) -> (ExportSpec, Vec<Diagnostic>) {
    let mut spec = ExportSpec::default();
    let mut diagnostics = Vec::new();
    // Required fields. Owner sources declare their delivery; family sources
    // take it from the family declaration or bind it explicitly. Presence is
    // decided on the raw fields so a present-but-invalid field is not
    // additionally reported as missing.
    if raw.id.is_none() {
        missing(&mut diagnostics, invocation.clone(), "id");
    }
    if raw.domain.is_none() {
        missing(&mut diagnostics, invocation.clone(), "domain");
    }
    if raw.source.is_none() {
        missing(&mut diagnostics, invocation.clone(), "source");
    }
    if raw.expose.is_none() {
        missing(&mut diagnostics, invocation.clone(), "expose");
    }
    if matches!(
        &raw.source,
        Some(source) if strip_raw_ident(&source.kind) == "owner"
    ) && raw.delivery.is_none()
    {
        missing(
            &mut diagnostics,
            invocation.clone(),
            "delivery (required for owner sources)",
        );
    }
    if let Some(literal) = raw.id {
        let value = literal.value();
        if let Some(problem) = validate_id(&value) {
            diagnostics.push(Diagnostic::new(
                DiagCode::InvalidId,
                problem,
                ctx.locate(literal.span()),
            ));
        }
        spec.id = Some(value);
    }
    if let Some(ident) = raw.domain {
        let value = strip_raw_ident(&ident);
        if let Some(problem) = validate_domain(&value) {
            diagnostics.push(Diagnostic::new(
                DiagCode::InvalidDomain,
                problem,
                ctx.locate(ident.span()),
            ));
        }
        spec.domain = Some(value);
    }
    if let Some(source) = raw.source {
        let kind = strip_raw_ident(&source.kind);
        match kind.as_str() {
            "owner" | "family" => match source.path {
                Some(path) => match path_ref(&path) {
                    Ok(reference) => {
                        spec.source = Some(if kind == "owner" {
                            SourceRef::Owner(reference)
                        } else {
                            SourceRef::Family(reference)
                        });
                    }
                    Err(reason) => diagnostics.push(Diagnostic::new(
                        DiagCode::UnsupportedTypeShape,
                        format!("source path: {reason}"),
                        ctx.locate(path.span()),
                    )),
                },
                None => diagnostics.push(Diagnostic::new(
                    DiagCode::InvalidSource,
                    "source must be owner(path) or family(path)".into(),
                    ctx.locate(source.kind.span()),
                )),
            },
            other => diagnostics.push(Diagnostic::new(
                DiagCode::InvalidSource,
                format!("unknown source kind `{other}`; expected owner(path) or family(path)"),
                ctx.locate(source.kind.span()),
            )),
        }
    }
    if let Some(ident) = raw.delivery {
        match strip_raw_ident(&ident).as_str() {
            "Latest" => spec.delivery = Some(Delivery::Latest),
            "Broadcast" => spec.delivery = Some(Delivery::Broadcast),
            "Signal" => spec.delivery = Some(Delivery::Signal),
            other => diagnostics.push(Diagnostic::new(
                DiagCode::InvalidDelivery,
                format!("unknown delivery policy `{other}`; expected Latest, Broadcast, or Signal"),
                ctx.locate(ident.span()),
            )),
        }
    }
    if let Some(entries) = raw.expose {
        let mut targets = BTreeSet::new();
        for entry in entries {
            let location = ctx.locate(entry.span());
            match strip_raw_ident(&entry).as_str() {
                "rust" => insert_target(
                    &mut targets,
                    &mut diagnostics,
                    Expose::Rust,
                    "rust",
                    location,
                ),
                "frb" => {
                    insert_target(&mut targets, &mut diagnostics, Expose::Frb, "frb", location)
                }
                "http" => insert_target(
                    &mut targets,
                    &mut diagnostics,
                    Expose::Http,
                    "http",
                    location,
                ),
                other => diagnostics.push(Diagnostic::new(
                    DiagCode::InvalidExpose,
                    format!("unknown expose target `{other}`; expected rust, frb, or http"),
                    location,
                )),
            }
        }
        spec.expose = Some(targets);
    }
    spec.key = finish_type(raw.key, ctx, &mut diagnostics);
    spec.value = finish_type(raw.value, ctx, &mut diagnostics);
    spec.codec = finish_type(raw.codec, ctx, &mut diagnostics);
    spec.frame = finish_type(raw.frame, ctx, &mut diagnostics);
    spec.dart = finish_dart(
        raw.dart,
        spec.expose.as_ref(),
        spec.id.as_deref(),
        ctx,
        invocation.clone(),
        &mut diagnostics,
    );
    for (name, span) in raw.duplicates {
        diagnostics.push(Diagnostic::new(
            DiagCode::DuplicateField,
            format!("duplicate field `{name}`"),
            ctx.locate(span),
        ));
    }
    (spec, diagnostics)
}

fn insert_target(
    targets: &mut BTreeSet<Expose>,
    diagnostics: &mut Vec<Diagnostic>,
    target: Expose,
    name: &str,
    location: SourceLocation,
) {
    if !targets.insert(target) {
        diagnostics.push(Diagnostic::new(
            DiagCode::InvalidExpose,
            format!("duplicate expose target `{name}`"),
            location,
        ));
    }
}

fn missing(diagnostics: &mut Vec<Diagnostic>, invocation: SourceLocation, field: &str) {
    diagnostics.push(Diagnostic::new(
        DiagCode::MissingField,
        format!("missing required field `{field}`"),
        invocation,
    ));
}

fn finish_type(
    value: Option<syn::Type>,
    ctx: &Ctx<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<TypeRef> {
    let ty = value?;
    let location = ctx.locate(ty.span());
    match type_ref(&ty) {
        Ok(reference) => Some(reference),
        Err(reason) => {
            diagnostics.push(Diagnostic::new(
                DiagCode::UnsupportedTypeShape,
                reason,
                location,
            ));
            None
        }
    }
}

/// The raw token form of a `channel_family!` body.
pub(super) struct RawFamily {
    pub(super) visibility: Visibility,
    pub(super) name: Ident,
    pub(super) key: syn::Type,
    pub(super) value: syn::Type,
    pub(super) policy: Ident,
    pub(super) broadcast_capacity: Option<LitInt>,
}

impl Parse for RawFamily {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let visibility: Visibility = input.parse()?;
        let name: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        let key: syn::Type = input.parse()?;
        input.parse::<Token![=>]>()?;
        let value: syn::Type = input.parse()?;
        if input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
        }
        let policy: Ident = input.parse()?;
        let broadcast_capacity = if input.peek(syn::token::Paren) {
            let content;
            parenthesized!(content in input);
            let literal: LitInt = content.parse()?;
            if !content.is_empty() {
                return Err(syn::Error::new(
                    content.span(),
                    "trailing tokens after the broadcast capacity",
                ));
            }
            Some(literal)
        } else {
            None
        };
        if !input.is_empty() {
            return Err(syn::Error::new(
                input.span(),
                "trailing tokens after the channel_family declaration",
            ));
        }
        Ok(RawFamily {
            visibility,
            name,
            key,
            value,
            policy,
            broadcast_capacity,
        })
    }
}

/// Converts the raw family body into its summary, or the declaration-level
/// diagnostics that prevented it.
pub(super) fn finish_family(
    raw: RawFamily,
    ctx: &Ctx<'_>,
) -> Result<FamilySummary, Vec<Diagnostic>> {
    let mut diagnostics = Vec::new();
    let key = match type_ref(&raw.key) {
        Ok(reference) => reference,
        Err(reason) => {
            diagnostics.push(Diagnostic::new(
                DiagCode::UnsupportedTypeShape,
                format!("family key: {reason}"),
                ctx.locate(raw.key.span()),
            ));
            return Err(diagnostics);
        }
    };
    let value = match type_ref(&raw.value) {
        Ok(reference) => reference,
        Err(reason) => {
            diagnostics.push(Diagnostic::new(
                DiagCode::UnsupportedTypeShape,
                format!("family value: {reason}"),
                ctx.locate(raw.value.span()),
            ));
            return Err(diagnostics);
        }
    };
    let policy = match strip_raw_ident(&raw.policy).as_str() {
        "Latest" => Delivery::Latest,
        "Broadcast" => Delivery::Broadcast,
        "Signal" => Delivery::Signal,
        other => {
            diagnostics.push(Diagnostic::new(
                DiagCode::InvalidDelivery,
                format!(
                    "unknown family policy `{other}`; expected Latest, Broadcast(N), or Signal"
                ),
                ctx.locate(raw.policy.span()),
            ));
            return Err(diagnostics);
        }
    };
    let broadcast_capacity = match (&policy, raw.broadcast_capacity) {
        (Delivery::Broadcast, Some(literal)) => match literal.base10_parse::<u64>() {
            Ok(capacity) => Some(capacity),
            Err(error) => {
                diagnostics.push(Diagnostic::new(
                    DiagCode::InvalidDelivery,
                    format!("invalid broadcast capacity: {error}"),
                    ctx.locate(literal.span()),
                ));
                return Err(diagnostics);
            }
        },
        (Delivery::Broadcast, None) => {
            diagnostics.push(Diagnostic::new(
                DiagCode::InvalidDelivery,
                "Broadcast families require an explicit capacity".into(),
                ctx.locate(raw.policy.span()),
            ));
            return Err(diagnostics);
        }
        (_, Some(literal)) => {
            diagnostics.push(Diagnostic::new(
                DiagCode::InvalidDelivery,
                "only Broadcast families carry a capacity".into(),
                ctx.locate(literal.span()),
            ));
            None
        }
        (_, None) => None,
    };
    Ok(FamilySummary {
        name: strip_raw_ident(&raw.name),
        visibility: ctx.slice(raw.visibility.span()),
        key,
        value,
        policy,
        broadcast_capacity,
    })
}

/// Collects restricted syntax only. `GenericArgument::Type(Path(COUNT))` is
/// not proof that COUNT denotes a type rather than a const argument; syn
/// parsing also does not establish binding, visibility or closedness.
pub(super) fn type_ref(ty: &syn::Type) -> Result<TypeRef, String> {
    match ty {
        syn::Type::Tuple(tuple) if tuple.elems.is_empty() => Ok(TypeRef::Unit),
        syn::Type::Path(type_path) if type_path.qself.is_none() => {
            let path = &type_path.path;
            let mut segments = Vec::with_capacity(path.segments.len());
            for segment in &path.segments {
                let arguments = match &segment.arguments {
                    syn::PathArguments::None => None,
                    syn::PathArguments::AngleBracketed(arguments) => {
                        let types = arguments
                            .args
                            .iter()
                            .map(|argument| match argument {
                                syn::GenericArgument::Type(ty) => type_ref(ty),
                                _ => Err(
                                    "unsupported generic argument: expected only nominal types or `()`"
                                        .into(),
                                ),
                            })
                            .collect::<Result<Vec<_>, String>>()?;
                        Some(types)
                    }
                    syn::PathArguments::Parenthesized(_) => {
                        return Err("function-style path arguments are not supported".into());
                    }
                };
                segments.push(TypeSegment {
                    identifier: segment.ident.to_string(),
                    arguments,
                });
            }
            if segments.iter().all(|segment| segment.arguments.is_none()) {
                Ok(TypeRef::Path(super::ir::PathRef {
                    segments: segments
                        .into_iter()
                        .map(|segment| segment.identifier)
                        .collect(),
                    leading_colon: path.leading_colon.is_some(),
                }))
            } else {
                TypeApplication::new(segments, path.leading_colon.is_some())
                    .map(TypeRef::Application)
                    .ok_or_else(|| "a type application must carry generic arguments".into())
            }
        }
        _ => Err("unsupported type shape: expected a named type path or `()`".into()),
    }
}

fn path_ref(path: &syn::Path) -> Result<super::ir::PathRef, String> {
    if path
        .segments
        .iter()
        .any(|segment| !matches!(segment.arguments, syn::PathArguments::None))
    {
        return Err("generic arguments are not supported in source paths".into());
    }
    Ok(super::ir::PathRef {
        segments: path
            .segments
            .iter()
            .map(|segment| strip_raw_ident(&segment.ident))
            .collect(),
        leading_colon: path.leading_colon.is_some(),
    })
}

/// Strips the `r#` prefix from a raw identifier.
pub(super) fn strip_raw_ident(ident: &Ident) -> String {
    let text = ident.to_string();
    text.strip_prefix("r#").unwrap_or(&text).to_owned()
}

fn validate_id(id: &str) -> Option<String> {
    if id.is_empty() {
        return Some("the id must not be empty".into());
    }
    let segments = id.split('.').collect::<Vec<_>>();
    if segments.len() < 2 {
        return Some(format!(
            "the id needs at least a namespace and a name segment, found {id:?}"
        ));
    }
    segments
        .iter()
        .position(|segment| !is_snake_lower(segment))
        .map(|index| {
            format!(
                "id segment {:?} must be lowercase snake_case",
                segments[index]
            )
        })
}

fn validate_domain(domain: &str) -> Option<String> {
    if is_snake_lower(domain) {
        None
    } else {
        Some(format!(
            "domain `{domain}` must be a lowercase snake_case identifier"
        ))
    }
}

fn is_snake_lower(text: &str) -> bool {
    let mut characters = text.chars();
    match characters.next() {
        Some(first) if first.is_ascii_lowercase() => characters.all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
        }),
        _ => false,
    }
}

/// Validates the declared Dart value binding (#802 comment 7485046520).
///
/// The binding is the only source of truth for the export -> SDK DTO mapping.
/// The SDK runtime boundary allows only `dart:` and `package:anywork_client/`
/// imports; this is a project boundary rule, not a limitation of the Dart
/// analyzer, which can resolve any canonical `package:`/`dart:` URI.
fn finish_dart(
    raw: Option<RawDart>,
    expose: Option<&BTreeSet<Expose>>,
    export_id: Option<&str>,
    ctx: &Ctx<'_>,
    invocation: SourceLocation,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<DartValueBinding> {
    let export_id = export_id.unwrap_or("<unknown>");
    let wants_frb = expose.is_some_and(|targets| targets.contains(&Expose::Frb));
    let raw = raw?;
    let span = raw
        .type_expression
        .as_ref()
        .map_or(invocation.clone(), |literal| ctx.locate(literal.span()));
    if !wants_frb {
        diagnostics.push(Diagnostic::new(
            DiagCode::RedundantTypeBinding,
            format!("export `{export_id}` declares a `dart` binding but is not frb-exposed"),
            span,
        ));
        return None;
    }

    let mut problems: Vec<(String, SourceLocation)> = Vec::new();
    let type_expression = raw
        .type_expression
        .as_ref()
        .map(syn::LitStr::value)
        .unwrap_or_default();
    if type_expression.trim().is_empty() {
        problems.push((
            "the Dart type expression must not be empty".to_owned(),
            span.clone(),
        ));
    }
    if raw.imports.is_empty() {
        problems.push((
            "at least one canonical SDK import is required".to_owned(),
            span,
        ));
    }
    let mut imports = Vec::with_capacity(raw.imports.len());
    let mut prefixes = BTreeSet::new();
    let mut pairs = BTreeSet::new();
    for import in &raw.imports {
        let uri = import.uri.value();
        let prefix = import.prefix.value();
        if !is_sdk_import(&uri) {
            problems.push((
                format!(
                    "import `{uri}` is outside the SDK boundary; only `dart:` and \
                     `package:anywork_client/` are allowed for a public observation type"
                ),
                ctx.locate(import.uri.span()),
            ));
        }
        if !is_valid_prefix(&prefix) {
            problems.push((
                format!("prefix `{prefix}` is not a valid Dart identifier"),
                ctx.locate(import.prefix.span()),
            ));
        }
        if !prefixes.insert(prefix.clone()) {
            problems.push((
                format!("prefix `{prefix}` is declared twice on one export"),
                ctx.locate(import.prefix.span()),
            ));
        }
        if !pairs.insert((uri.clone(), prefix.clone())) {
            problems.push((
                format!("import `{uri}` as `{prefix}` is declared twice on one export"),
                ctx.locate(import.uri.span()),
            ));
        }
        imports.push(DartValueImport { uri, prefix });
    }
    if !problems.is_empty() {
        for (message, span) in problems {
            diagnostics.push(Diagnostic::new(
                DiagCode::InvalidDartReference,
                format!("export `{export_id}`: {message}"),
                span,
            ));
        }
        return None;
    }
    Some(DartValueBinding {
        type_expression,
        imports,
    })
}

/// Canonical SDK imports only: `dart:` or `package:anywork_client/`.
fn is_sdk_import(uri: &str) -> bool {
    uri.starts_with("dart:") || uri.starts_with("package:anywork_client/")
}

fn is_valid_prefix(prefix: &str) -> bool {
    let mut characters = prefix.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    if prefix == "_" {
        return false;
    }
    (first.is_ascii_alphabetic() || first == '_' || first == '$')
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '$'
        })
}
