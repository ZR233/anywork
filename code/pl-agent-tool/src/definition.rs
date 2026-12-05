//! Author-owned tool declarations.
//!
//! A [`ToolDefinition`] is the sole declaration a tool author makes: name,
//! description, input contract, and an optional output schema. Construction
//! validates declarations before any tool instance is transferred, but keeps
//! accepted values byte-for-byte as authored. Declarations serialize for host
//! consumers; deserialization accepts only declarations that pass the same
//! validation as author constructors.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, de::Error as _};

use crate::JsonValue;

/// Declares how a tool consumes raw model input.
///
/// [`InputFormat::JsonSchema`] keeps the author's complete JSON Schema
/// document as authored, [`InputFormat::Text`] declares free-form text, and
/// [`InputFormat::Grammar`] declares a grammar in a named syntax such as
/// `lark`. The schema root is only checked to be a JSON object; object-only
/// or strict rules for specific providers belong to model projection.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub enum InputFormat {
    /// A complete JSON Schema document for structured input.
    JsonSchema(JsonValue),
    /// Free-form text input.
    Text,
    /// A grammar declaration in the given syntax.
    Grammar {
        /// The grammar syntax identifier, for example `lark`.
        syntax: String,
        /// The grammar definition itself.
        definition: String,
    },
}

impl<'de> Deserialize<'de> for InputFormat {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        enum Repr {
            JsonSchema(JsonValue),
            Text,
            Grammar { syntax: String, definition: String },
        }

        let input = match Repr::deserialize(deserializer)? {
            Repr::JsonSchema(schema) => Self::JsonSchema(schema),
            Repr::Text => Self::Text,
            Repr::Grammar { syntax, definition } => Self::Grammar { syntax, definition },
        };
        validate_input_format(&input).map_err(D::Error::custom)?;
        Ok(input)
    }
}

impl fmt::Debug for InputFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::JsonSchema(_) => f.write_str("JsonSchema(..)"),
            Self::Text => f.write_str("Text"),
            Self::Grammar { .. } => f.write_str("Grammar { .. }"),
        }
    }
}

/// Rejects a declaration that would otherwise reach consumers unusable.
///
/// Validation happens in constructors and [`ToolDefinition::with_output_schema`]
/// before a tool instance is transferred, so later attach and registration
/// steps cannot fail on declaration problems.
#[derive(Debug, thiserror::Error)]
pub enum DefinitionError {
    /// The tool name contains only whitespace.
    #[error("tool name must contain a non-whitespace character")]
    EmptyName,
    /// The grammar syntax identifier is empty or whitespace only.
    #[error("grammar syntax must not be empty")]
    EmptyGrammarSyntax,
    /// The grammar definition is empty or whitespace only.
    #[error("grammar definition must not be empty")]
    EmptyGrammar,
    /// The input schema document root is not a JSON object.
    #[error("input schema document must be a JSON object")]
    InvalidInputSchema,
    /// The output schema document root is not a JSON object.
    #[error("output schema document must be a JSON object")]
    InvalidOutputSchema,
}

/// The sole author declaration of a tool.
///
/// Fields are private: callers construct definitions through
/// [`ToolDefinition::json`], [`ToolDefinition::text`], or
/// [`ToolDefinition::grammar`], optionally finishing with
/// [`ToolDefinition::with_output_schema`]. Whitespace-only names and grammar
/// fields are rejected, while accepted values are never rewritten; schema
/// documents keep their root checked as a JSON object and their bytes
/// otherwise unchanged. Provider-side naming or strictness rules are not
/// applied here.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct ToolDefinition {
    name: String,
    description: String,
    input: InputFormat,
    output_schema: Option<JsonValue>,
}

impl<'de> Deserialize<'de> for ToolDefinition {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Repr {
            name: String,
            description: String,
            input: InputFormat,
            output_schema: Option<JsonValue>,
        }

        let repr = Repr::deserialize(deserializer)?;
        let definition = match repr.input {
            InputFormat::JsonSchema(schema) => Self::json(repr.name, repr.description, schema),
            InputFormat::Text => Self::text(repr.name, repr.description),
            InputFormat::Grammar { syntax, definition } => {
                Self::grammar(repr.name, repr.description, syntax, definition)
            }
        }
        .map_err(D::Error::custom)?;

        match repr.output_schema {
            Some(schema) => definition
                .with_output_schema(schema)
                .map_err(D::Error::custom),
            None => Ok(definition),
        }
    }
}

fn ensure_name(name: &str) -> Result<(), DefinitionError> {
    if name.trim().is_empty() {
        Err(DefinitionError::EmptyName)
    } else {
        Ok(())
    }
}

fn validate_input_format(input: &InputFormat) -> Result<(), DefinitionError> {
    match input {
        InputFormat::JsonSchema(schema) if !schema.is_object() => {
            Err(DefinitionError::InvalidInputSchema)
        }
        InputFormat::Grammar { syntax, .. } if syntax.trim().is_empty() => {
            Err(DefinitionError::EmptyGrammarSyntax)
        }
        InputFormat::Grammar { definition, .. } if definition.trim().is_empty() => {
            Err(DefinitionError::EmptyGrammar)
        }
        _ => Ok(()),
    }
}

impl ToolDefinition {
    /// Declares a tool whose input is described by a JSON Schema document.
    ///
    /// # Errors
    ///
    /// Returns [`DefinitionError::EmptyName`] when `name` contains only
    /// whitespace, and [`DefinitionError::InvalidInputSchema`] when `schema`
    /// is not a JSON object at its root.
    pub fn json(
        name: impl Into<String>,
        description: impl Into<String>,
        schema: JsonValue,
    ) -> Result<Self, DefinitionError> {
        let name = name.into();
        ensure_name(&name)?;
        let input = InputFormat::JsonSchema(schema);
        validate_input_format(&input)?;
        Ok(Self {
            name,
            description: description.into(),
            input,
            output_schema: None,
        })
    }

    /// Declares a tool that consumes free-form text.
    ///
    /// # Errors
    ///
    /// Returns [`DefinitionError::EmptyName`] when `name` contains only
    /// whitespace.
    pub fn text(
        name: impl Into<String>,
        description: impl Into<String>,
    ) -> Result<Self, DefinitionError> {
        let name = name.into();
        ensure_name(&name)?;
        Ok(Self {
            name,
            description: description.into(),
            input: InputFormat::Text,
            output_schema: None,
        })
    }

    /// Declares a tool whose input follows a grammar in a named syntax.
    ///
    /// # Errors
    ///
    /// Returns [`DefinitionError::EmptyName`] when `name` contains only
    /// whitespace, [`DefinitionError::EmptyGrammarSyntax`] when `syntax` is
    /// empty, and [`DefinitionError::EmptyGrammar`] when `definition` is
    /// empty.
    pub fn grammar(
        name: impl Into<String>,
        description: impl Into<String>,
        syntax: impl Into<String>,
        definition: impl Into<String>,
    ) -> Result<Self, DefinitionError> {
        let name = name.into();
        ensure_name(&name)?;
        let input = InputFormat::Grammar {
            syntax: syntax.into(),
            definition: definition.into(),
        };
        validate_input_format(&input)?;
        Ok(Self {
            name,
            description: description.into(),
            input,
            output_schema: None,
        })
    }

    /// Attaches an output schema document to this declaration.
    ///
    /// # Errors
    ///
    /// Returns [`DefinitionError::InvalidOutputSchema`] when `schema` is not
    /// a JSON object at its root; `self` is consumed so the original value is
    /// not silently reused.
    pub fn with_output_schema(self, schema: JsonValue) -> Result<Self, DefinitionError> {
        if !schema.is_object() {
            return Err(DefinitionError::InvalidOutputSchema);
        }
        Ok(Self {
            output_schema: Some(schema),
            ..self
        })
    }

    /// Returns the declared tool name, byte-for-byte as authored.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the declared description.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The first description line states when to choose this tool and what it does.
    pub fn summary(&self) -> &str {
        summary_line(&self.description)
    }

    /// Returns the declared input contract.
    pub fn input(&self) -> &InputFormat {
        &self.input
    }

    /// Returns the declared output schema, when present.
    pub fn output_schema(&self) -> Option<&JsonValue> {
        self.output_schema.as_ref()
    }
}

impl fmt::Debug for ToolDefinition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolDefinition")
            .field("name", &self.name)
            .field("input", &self.input)
            .field("has_output_schema", &self.output_schema.is_some())
            .finish()
    }
}

/// Maximum length of the authored discovery summary, in Unicode scalar values.
pub const MAX_TOOL_SUMMARY_CHARS: usize = 120;

/// Checks a static description's summary at compile time when used from a const context.
/// Detail lines are unrestricted. Dynamic third-party descriptions use the discovery preview.
///
/// ```
/// use pl_agent_tool::checked_tool_description;
/// const DESCRIPTION: &str = checked_tool_description(concat!(
///     "一二三四五六七八九十", "一二三四五六七八九十", "一二三四五六七八九十",
///     "一二三四五六七八九十", "一二三四五六七八九十", "一二三四五六七八九十",
///     "一二三四五六七八九十", "一二三四五六七八九十", "一二三四五六七八九十",
///     "一二三四五六七八九十", "一二三四五六七八九十", "一二三四五六七八九十",
///     "\n\nDetailed usage and examples can continue in subsequent paragraphs.",
/// ));
/// assert_eq!(DESCRIPTION.lines().next().unwrap().chars().count(), 120);
/// ```
///
/// ```compile_fail,E0080
/// use pl_agent_tool::checked_tool_description;
/// const _: &str = checked_tool_description(concat!(
///     "1234567890123456789012345678901234567890",
///     "1234567890123456789012345678901234567890",
///     "1234567890123456789012345678901234567890。",
/// ));
/// ```
pub const fn checked_tool_description(description: &'static str) -> &'static str {
    let summary = summary_line(description);
    let mut summary_chars = 0;
    let mut index = 0;
    while index < summary.len() {
        if summary.is_char_boundary(index) {
            summary_chars += 1;
        }
        index += 1;
    }
    assert!(
        summary_chars <= MAX_TOOL_SUMMARY_CHARS,
        "tool summary exceeds 120 Unicode characters; move usage details to the next paragraph"
    );
    description
}

const fn summary_line(description: &str) -> &str {
    let description = description.trim_ascii_start();
    let bytes = description.as_bytes();
    let mut end = 0;
    while end < bytes.len() && bytes[end] != b'\n' {
        end += 1;
    }
    description.split_at(end).0.trim_ascii_end()
}
