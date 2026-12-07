//! Diagnostics produced by the observation scan.

use std::fmt;

use super::ir::SourceLocation;

/// Stable machine-readable codes for scan diagnostics, rendered as
/// kebab-case in CLI output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum DiagCode {
    RustParseError,
    ModuleResolution,
    ModuleIo,
    NonRegularSource,
    ModuleCycle,
    ConditionalPathAttr,
    UnsupportedMacro,
    UnsupportedCfg,
    DeprecatedDeclaration,
    NotModuleLevel,
    DeclarationSyntax,
    DuplicateField,
    MissingField,
    InvalidId,
    InvalidDomain,
    InvalidSource,
    InvalidDelivery,
    InvalidExpose,
    UnsupportedTypeShape,
    UndeterminedCfg,
    UndeterminedSource,
    GenericOwnerFunction,
    AmbiguousSource,
    RedundantDelivery,
    RedundantTypeBinding,
    DuplicateId,
    DomainNameConflict,
    DartTypeConflict,
    MissingDartReference,
    InvalidDartReference,
    GeneratedOutputCollision,
}

impl DiagCode {
    fn kebab(self) -> &'static str {
        match self {
            Self::RustParseError => "rust-parse-error",
            Self::ModuleResolution => "module-resolution",
            Self::ModuleIo => "module-io",
            Self::NonRegularSource => "non-regular-source",
            Self::ModuleCycle => "module-cycle",
            Self::ConditionalPathAttr => "conditional-path-attr",
            Self::UnsupportedMacro => "unsupported-macro",
            Self::UnsupportedCfg => "unsupported-cfg",
            Self::DeprecatedDeclaration => "deprecated-declaration",
            Self::NotModuleLevel => "not-module-level",
            Self::DeclarationSyntax => "declaration-syntax",
            Self::DuplicateField => "duplicate-field",
            Self::MissingField => "missing-field",
            Self::InvalidId => "invalid-id",
            Self::InvalidDomain => "invalid-domain",
            Self::InvalidSource => "invalid-source",
            Self::InvalidDelivery => "invalid-delivery",
            Self::InvalidExpose => "invalid-expose",
            Self::UnsupportedTypeShape => "unsupported-type-shape",
            Self::UndeterminedCfg => "undetermined-cfg",
            Self::UndeterminedSource => "undetermined-source",
            Self::GenericOwnerFunction => "generic-owner-function",
            Self::AmbiguousSource => "ambiguous-source",
            Self::RedundantDelivery => "redundant-delivery",
            Self::RedundantTypeBinding => "redundant-type-binding",
            Self::DuplicateId => "duplicate-id",
            Self::DomainNameConflict => "domain-name-conflict",
            Self::DartTypeConflict => "dart-type-conflict",
            Self::MissingDartReference => "missing-dart-reference",
            Self::InvalidDartReference => "invalid-dart-reference",
            Self::GeneratedOutputCollision => "generated-output-collision",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Diagnostic {
    pub(crate) code: DiagCode,
    pub(crate) message: String,
    pub(crate) location: Option<SourceLocation>,
}

impl Diagnostic {
    pub(super) fn new(code: DiagCode, message: String, location: SourceLocation) -> Self {
        Self {
            code,
            message,
            location: Some(location),
        }
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "error[{}]: {}", self.code.kebab(), self.message)?;
        if let Some(location) = &self.location {
            write!(f, "\n  --> {location}")?;
        }
        Ok(())
    }
}
