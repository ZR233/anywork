//! Discovery and static validation of `export_observation!` declarations
//! (#802 §6.1–6.2).
//!
//! The scan walks the real Rust module tree rooted at
//! `code/pl-studio-runtime/src/lib.rs` using the shared `module_tree`
//! resolution rules, parses module-level `export_observation!` and
//! `channel_family!` declarations with syn, resolves ordinary owner sources
//! from same-module function signatures, and returns a stable, id-sorted
//! registry for the observation code generator.
//!
//! Contract highlights:
//! * only supported cfg predicates are decided; an undecided production item
//!   fails at its gate before its contents or module/include target are assumed
//!   active. Inactive subtrees produce no semantic diagnostics;
//!   without trusted Cargo target/feature context the production module graph
//!   may therefore be rejected, not reported as a complete generated inventory;
//! * the scanner never compares Dart type identities or canonicalizes names.
//!   The real `DartType ==` comparison and the generated binding list check
//!   belong to the later official Dart analyzer phase, fed by
//!   `Registry::dart_binding_records`;
//! * restricted parsing only: owner signatures, `channel_family!`
//!   declarations, explicit type paths and declared codecs. No arbitrary
//!   Rust type resolution, no macro expansion, no runtime reflection.
//! * every successful Registry is explicitly syntax-only/unproven. Rust
//!   type/parameter-kind/binding/visibility proof is a separate pre-emission
//!   obligation, not supplied by this scanner or by the Dart analyzer.

mod decl;
mod diag;
mod ir;
#[cfg(test)]
mod tests;
mod walk;

pub(crate) use diag::{DiagCode, Diagnostic};
pub(crate) use ir::{DartBindingRecord, DartValueBinding, ExportObservation, Registry};

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::Path;

use decl::ExportSpec;
use ir::{
    BindingOrigin, Delivery, Expose, ExternalReason, ModulePath, PathRef, SourceBinding, SourceRef,
    TypeRef,
};
use walk::{ModuleInventory, OwnerExtractionError, PendingExport, Walked};

/// Scans the crate rooted at `runtime_lib_rs` and returns its export
/// registry, or every diagnostic found. Paths inside the registry keep the
/// form of `runtime_lib_rs`, so callers should pass a stable (absolute or
/// repo-relative) root. Success collects syntax; it does not prove Rust
/// semantic validity or grant permission to emit production artifacts.
pub(crate) fn scan_observations(runtime_lib_rs: &Path) -> Result<Registry, Vec<Diagnostic>> {
    let Walked {
        pending,
        modules,
        mut diagnostics,
    } = walk::walk_tree(runtime_lib_rs);
    let mut exports = Vec::new();
    for pending in pending {
        if let Some(export) = resolve_export(&pending, &modules, &mut diagnostics) {
            exports.push(export);
        }
    }
    cross_validate(&exports, &mut diagnostics);
    if diagnostics.is_empty() {
        Ok(Registry::new(exports))
    } else {
        Err(diagnostics)
    }
}

fn resolve_export(
    pending: &PendingExport,
    modules: &BTreeMap<ModulePath, ModuleInventory>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<ExportObservation> {
    let spec = &pending.spec;
    // #802 §6.4: declarations must not sit under undetermined cfg/cfg_attr.
    if !pending.uncertain.is_empty() {
        let causes = pending
            .uncertain
            .iter()
            .map(|location| location.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        diagnostics.push(Diagnostic::new(
            DiagCode::UndeterminedCfg,
            format!("the declaration is under an undetermined cfg/cfg_attr: {causes}"),
            pending.location.clone(),
        ));
        return None;
    }
    // Missing required fields were already reported while parsing.
    let id = spec.id.clone()?;
    let domain = spec.domain.clone()?;
    let source = spec.source.clone()?;
    let expose = spec.expose.clone()?;
    let (binding, key, value, delivery) = match &source {
        SourceRef::Owner(path) => {
            let delivery = spec.delivery?;
            let (binding, key, value) = resolve_owner(pending, spec, path, modules, diagnostics)?;
            (binding, key, value, delivery)
        }
        SourceRef::Family(path) => resolve_family(pending, spec, path, modules, diagnostics)?,
    };
    Some(ExportObservation {
        id,
        domain,
        source,
        binding,
        delivery,
        expose,
        key,
        value,
        codec: spec.codec.clone(),
        frame: spec.frame.clone(),
        dart: spec.dart.clone(),
        location: pending.location.clone(),
    })
}

fn resolve_owner(
    pending: &PendingExport,
    spec: &ExportSpec,
    path: &PathRef,
    modules: &BTreeMap<ModulePath, ModuleInventory>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<(SourceBinding, TypeRef, TypeRef)> {
    let explicit = || spec.key.as_ref().zip(spec.value.as_ref());
    match path.same_module_item() {
        Some(name) => {
            let entries = modules
                .get(&pending.module)
                .and_then(|inventory| inventory.fns.get(&name));
            match entries {
                Some(entries) if entries.len() == 1 => {
                    let entry = &entries[0];
                    if !entry.uncertain.is_empty() {
                        undetermined_source(
                            diagnostics,
                            pending,
                            &format!(
                                "the owner function `{name}` is under an undetermined cfg/cfg_attr"
                            ),
                        );
                        return None;
                    }
                    match &entry.payload.extracted {
                        Ok((extracted_key, extracted_value)) => {
                            // An explicit binding overrides the derived type
                            // per field.
                            let (key, key_origin) = match spec.key.clone() {
                                Some(key) => (key, BindingOrigin::Explicit),
                                None => (extracted_key.clone(), BindingOrigin::Signature),
                            };
                            let (value, value_origin) = match spec.value.clone() {
                                Some(value) => (value, BindingOrigin::Explicit),
                                None => (extracted_value.clone(), BindingOrigin::Signature),
                            };
                            Some((
                                SourceBinding::OwnerFn {
                                    module: pending.module.clone(),
                                    function: entry.payload.summary.clone(),
                                    key: key_origin,
                                    value: value_origin,
                                },
                                key,
                                value,
                            ))
                        }
                        Err(OwnerExtractionError::GenericFunction) => {
                            diagnostics.push(Diagnostic::new(
                                DiagCode::GenericOwnerFunction,
                                format!(
                                    "generic owner functions are not supported: `{name}` has type, \
                                     lifetime, const or argument-position impl Trait parameters; explicit key/value bindings \
                                     cannot make a generic function a valid owner"
                                ),
                                pending.location.clone(),
                            ));
                            None
                        }
                        Err(OwnerExtractionError::Signature(reason)) => match explicit() {
                            Some((key, value)) => Some((
                                SourceBinding::OwnerFn {
                                    module: pending.module.clone(),
                                    function: entry.payload.summary.clone(),
                                    key: BindingOrigin::Explicit,
                                    value: BindingOrigin::Explicit,
                                },
                                key.clone(),
                                value.clone(),
                            )),
                            None => {
                                undetermined_source(
                                    diagnostics,
                                    pending,
                                    &format!(
                                        "cannot determine key/value from `{name}`: {reason}; \
                                         bind key and value explicitly"
                                    ),
                                );
                                None
                            }
                        },
                    }
                }
                Some(_) => {
                    diagnostics.push(Diagnostic::new(
                        DiagCode::AmbiguousSource,
                        format!(
                            "multiple items named `{name}` in module {} match the owner source",
                            pending.module
                        ),
                        pending.location.clone(),
                    ));
                    None
                }
                None => match explicit() {
                    Some((key, value)) => Some((
                        SourceBinding::External {
                            reason: ExternalReason::NotFoundInModule,
                        },
                        key.clone(),
                        value.clone(),
                    )),
                    None => {
                        undetermined_source(
                            diagnostics,
                            pending,
                            &format!(
                                "no function named `{name}` in module {}; bind key and value \
                                 explicitly",
                                pending.module
                            ),
                        );
                        None
                    }
                },
            }
        }
        None => match explicit() {
            Some((key, value)) => Some((
                SourceBinding::External {
                    reason: ExternalReason::QualifiedPath,
                },
                key.clone(),
                value.clone(),
            )),
            None => {
                undetermined_source(
                    diagnostics,
                    pending,
                    &format!(
                        "owner source `{path}` is not a same-module reference; bind key and \
                         value explicitly"
                    ),
                );
                None
            }
        },
    }
}

fn resolve_family(
    pending: &PendingExport,
    spec: &ExportSpec,
    path: &PathRef,
    modules: &BTreeMap<ModulePath, ModuleInventory>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Option<(SourceBinding, TypeRef, TypeRef, Delivery)> {
    let explicit = || {
        let key = spec.key.as_ref()?;
        let value = spec.value.as_ref()?;
        let delivery = spec.delivery?;
        Some((key, value, delivery))
    };
    match path.same_module_item() {
        Some(name) => {
            let entries = modules
                .get(&pending.module)
                .and_then(|inventory| inventory.families.get(&name));
            match entries {
                Some(entries) if entries.len() == 1 => {
                    let entry = &entries[0];
                    if !entry.uncertain.is_empty() {
                        undetermined_source(
                            diagnostics,
                            pending,
                            &format!("the family `{name}` is under an undetermined cfg/cfg_attr"),
                        );
                        return None;
                    }
                    // #802 §6.1: K/T/P come from the family declaration and
                    // must not be re-specified on the export.
                    if spec.delivery.is_some() {
                        diagnostics.push(Diagnostic::new(
                            DiagCode::RedundantDelivery,
                            "delivery for a same-module family source comes from the \
                             channel_family! declaration and must not be re-specified"
                                .to_owned(),
                            pending.location.clone(),
                        ));
                        return None;
                    }
                    if spec.key.is_some() || spec.value.is_some() {
                        diagnostics.push(Diagnostic::new(
                            DiagCode::RedundantTypeBinding,
                            "key and value for a same-module family source come from the \
                             channel_family! declaration and must not be re-specified"
                                .to_owned(),
                            pending.location.clone(),
                        ));
                        return None;
                    }
                    let family = &entry.payload;
                    Some((
                        SourceBinding::Family {
                            module: pending.module.clone(),
                            family: family.clone(),
                        },
                        family.key.clone(),
                        family.value.clone(),
                        family.policy,
                    ))
                }
                Some(_) => {
                    diagnostics.push(Diagnostic::new(
                        DiagCode::AmbiguousSource,
                        format!(
                            "multiple items named `{name}` in module {} match the family source",
                            pending.module
                        ),
                        pending.location.clone(),
                    ));
                    None
                }
                None => match explicit() {
                    Some((key, value, delivery)) => Some((
                        SourceBinding::External {
                            reason: ExternalReason::NotFoundInModule,
                        },
                        key.clone(),
                        value.clone(),
                        delivery,
                    )),
                    None => {
                        undetermined_source(
                            diagnostics,
                            pending,
                            &format!(
                                "no family named `{name}` in module {}; bind key, value and \
                                 delivery explicitly",
                                pending.module
                            ),
                        );
                        None
                    }
                },
            }
        }
        None => match explicit() {
            Some((key, value, delivery)) => Some((
                SourceBinding::External {
                    reason: ExternalReason::QualifiedPath,
                },
                key.clone(),
                value.clone(),
                delivery,
            )),
            None => {
                undetermined_source(
                    diagnostics,
                    pending,
                    &format!(
                        "family source `{path}` is not a same-module reference; bind key, \
                         value and delivery explicitly"
                    ),
                );
                None
            }
        },
    }
}

fn undetermined_source(diagnostics: &mut Vec<Diagnostic>, pending: &PendingExport, reason: &str) {
    diagnostics.push(Diagnostic::new(
        DiagCode::UndeterminedSource,
        reason.to_owned(),
        pending.location.clone(),
    ));
}

fn cross_validate(exports: &[ExportObservation], diagnostics: &mut Vec<Diagnostic>) {
    // Duplicate stable ids across the whole scan.
    let mut first_by_id: BTreeMap<&str, &ExportObservation> = BTreeMap::new();
    for export in exports {
        match first_by_id.entry(export.id.as_str()) {
            Entry::Occupied(occupied) => {
                let first = occupied.get();
                diagnostics.push(Diagnostic::new(
                    DiagCode::DuplicateId,
                    format!(
                        "duplicate export id `{}`; first declared at {}",
                        export.id, first.location
                    ),
                    export.location.clone(),
                ));
            }
            Entry::Vacant(vacant) => {
                vacant.insert(export);
            }
        }
    }

    // Public names inside one domain (the Rust `events::<domain>` index and
    // generated file organization): value type names and family names must
    // not collide.
    let mut names_by_domain: BTreeMap<&str, BTreeMap<&str, &ExportObservation>> = BTreeMap::new();
    for export in exports {
        let names = names_by_domain.entry(export.domain.as_str()).or_default();
        for name in public_names(export) {
            match names.entry(name) {
                Entry::Occupied(occupied) => {
                    let first = occupied.get();
                    diagnostics.push(Diagnostic::new(
                        DiagCode::DomainNameConflict,
                        format!(
                            "domain `{}` exports the name `{}` twice: `{}` and `{}`",
                            export.domain, name, first.id, export.id
                        ),
                        export.location.clone(),
                    ));
                }
                Entry::Vacant(vacant) => {
                    vacant.insert(export);
                }
            }
        }
    }

    // The Dart analyzer phase needs a nominal type reference for every
    // frb-exposed value; a unit value cannot provide one (#802 comment
    // 7485046520: the first version binds concrete nominal DTOs only).
    for export in exports
        .iter()
        .filter(|export| export.expose.contains(&Expose::Frb))
    {
        if matches!(export.value, TypeRef::Unit) {
            diagnostics.push(Diagnostic::new(
                DiagCode::MissingDartReference,
                "the frb-exposed value must be a nominal type reference; `()` cannot produce a \
                 Dart binding for the analyzer phase"
                    .to_owned(),
                export.location.clone(),
            ));
        }
    }

    // Conservative rejection by Rust syntax only, retained until every
    // publishable record is proven to pass the official analyzer phase.
    // Equal syntax across different scopes can refer to different types;
    // unequal syntax can alias the same type. This is NOT an identity check.
    // Real Dart uniqueness requires DartType == within one AnalysisSession,
    // fed by Registry::dart_binding_records; this prefilter cannot replace it.
    let mut first_by_value: BTreeMap<&TypeRef, &ExportObservation> = BTreeMap::new();
    for export in exports
        .iter()
        .filter(|export| export.expose.contains(&Expose::Frb))
    {
        match first_by_value.entry(&export.value) {
            Entry::Occupied(occupied) => {
                let first = occupied.get();
                diagnostics.push(Diagnostic::new(
                    DiagCode::DartTypeConflict,
                    format!(
                        "Dart type uniqueness conservative prefilter: `{}` and `{}` have identical \
                         Rust value syntax {}; lexical bindings may differ across scopes; \
                         actual Dart identity requires the analyzer phase",
                        first.id, export.id, export.value
                    ),
                    export.location.clone(),
                ));
            }
            Entry::Vacant(vacant) => {
                vacant.insert(export);
            }
        }
    }
}

fn public_names(export: &ExportObservation) -> Vec<&str> {
    let mut names = Vec::new();
    if let Some(name) = export.value.outer_name() {
        names.push(name);
    }
    if let SourceBinding::Family { family, .. } = &export.binding {
        names.push(family.name.as_str());
    }
    names
}
