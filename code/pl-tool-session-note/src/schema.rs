use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use pl_agent_tool::{ToolDefinition, checked_tool_description, typed::input_schema_for};

pub const TOOL_READ_SESSION_NOTE: &str = "read_session_note";
pub const TOOL_SEARCH_SESSION_NOTE: &str = "search_session_note";
pub const TOOL_WRITE_SESSION_NOTE: &str = "write_session_note";
pub const TOOL_APPLY_SESSION_NOTE_PATCH: &str = "apply_session_note_patch";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionNoteToolKind {
    Read,
    Search,
    Write,
    ApplyPatch,
}

impl SessionNoteToolKind {
    /// 返回安装和工具发现共用的输入与输出声明。
    pub fn declaration(self) -> ToolDefinition {
        ToolDefinition::json(self.name(), self.description(), self.input_schema())
            .expect("valid tool definition")
            .with_output_schema(self.output_schema())
            .expect("static session note output schema")
    }

    pub const fn all() -> &'static [Self] {
        &[Self::Read, Self::Search, Self::Write, Self::ApplyPatch]
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Read => TOOL_READ_SESSION_NOTE,
            Self::Search => TOOL_SEARCH_SESSION_NOTE,
            Self::Write => TOOL_WRITE_SESSION_NOTE,
            Self::ApplyPatch => TOOL_APPLY_SESSION_NOTE_PATCH,
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::Read => {
                const {
                    checked_tool_description(
                        "Read a targeted line range from the persistent session note.",
                    )
                }
            }
            Self::Search => {
                const {
                    checked_tool_description(
                        "Find matching lines in the persistent session note before reading targeted ranges.",
                    )
                }
            }
            Self::Write => {
                const {
                    checked_tool_description(
                        "Create or replace the persistent session note when its revision still matches.",
                    )
                }
            }
            Self::ApplyPatch => {
                const {
                    checked_tool_description(
                        "Atomically patch the persistent session note at the expected revision.",
                    )
                }
            }
        }
    }

    pub fn input_schema(self) -> Value {
        match self {
            Self::Read => input_schema_for::<ReadInput>(),
            Self::Search => input_schema_for::<SearchInput>(),
            Self::Write => input_schema_for::<WriteInput>(),
            Self::ApplyPatch => input_schema_for::<ApplyPatchInput>(),
        }
    }

    pub fn output_schema(self) -> Value {
        use serde_json::json;
        let line = json!({"type":"integer","minimum":1});
        let count = json!({"type":"integer","minimum":0});
        let text = json!({"type":"string"});
        let mut properties = match self {
            Self::Read => json!({
                "totalBytes": count, "totalLines": count, "startLine": line, "endLine": count,
                "nextStartLine": {"type":["integer","null"], "minimum":1}, "text": text,
            }),
            Self::Search => {
                let context = json!({"type":"array","items":{
                    "type":"object","properties":{"line":line,"text":text},
                    "required":["line","text"],"additionalProperties":false
                }});
                json!({
                    "query": text, "count": count, "nextCursor": {"type":["string","null"]},
                    "matches":{"type":"array","items":{
                        "type":"object","properties":{"line":line,"column":line,"text":text,"before":context,"after":context},
                        "required":["line","column","text","before","after"],"additionalProperties":false
                    }},
                })
            }
            Self::Write | Self::ApplyPatch => json!({
                "status": {"enum":["written","patched","unchanged"]},
                "totalBytes": count, "totalLines": count,
            }),
        };
        properties["revision"] = count;
        properties["contentHash"] = text;
        let required = properties
            .as_object()
            .expect("note properties are an object")
            .keys()
            .collect::<Vec<_>>();
        json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
    }

    pub const fn supports_parallel_tool_calls(self) -> bool {
        matches!(self, Self::Read | Self::Search)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ReadInput {
    /// 1-based first line to return; defaults to 1.
    #[schemars(range(min = 1))]
    pub(super) start_line: Option<usize>,
    /// Maximum lines to return; defaults to 200.
    #[schemars(range(min = 1, max = 500))]
    pub(super) max_lines: Option<usize>,
    /// Optional revision guard.
    pub(super) expected_revision: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SearchInput {
    /// Literal text or regular expression to find.
    #[schemars(length(max = 4096))]
    pub(super) query: String,
    /// Whether matching is case-sensitive; defaults to true.
    pub(super) case_sensitive: Option<bool>,
    /// Treat query as literal text instead of a regular expression.
    pub(super) literal: Option<bool>,
    /// Context lines around each match.
    #[schemars(range(max = 20))]
    pub(super) context_lines: Option<usize>,
    /// Maximum matches in this page.
    #[schemars(range(min = 1, max = 200))]
    pub(super) limit: Option<usize>,
    /// Omit on the first page; later pass the exact returned nextCursor.
    pub(super) cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ExpectedRevisionInput {
    /// Revision that must still be current when the mutation is applied.
    expected_revision: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WriteWire {
    /// Complete replacement note content.
    content: String,
    /// Revision that must still be current when the mutation is applied.
    expected_revision: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(from = "WriteWire")]
pub(super) struct WriteInput {
    pub(super) content: String,
    revision: ExpectedRevisionInput,
}

impl From<WriteWire> for WriteInput {
    fn from(wire: WriteWire) -> Self {
        Self {
            content: wire.content,
            revision: ExpectedRevisionInput {
                expected_revision: wire.expected_revision,
            },
        }
    }
}

impl WriteInput {
    pub(super) fn expected_revision(&self) -> u64 {
        self.revision.expected_revision
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApplyPatchWire {
    /// Codex-style patch targeting session-note.md. Begin with `*** Begin Patch` and end with
    /// `*** End Patch`, each on its own line.
    patch: String,
    /// Revision that must still be current when the mutation is applied.
    expected_revision: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(from = "ApplyPatchWire")]
pub(super) struct ApplyPatchInput {
    pub(super) patch: String,
    revision: ExpectedRevisionInput,
}

impl From<ApplyPatchWire> for ApplyPatchInput {
    fn from(wire: ApplyPatchWire) -> Self {
        Self {
            patch: wire.patch,
            revision: ExpectedRevisionInput {
                expected_revision: wire.expected_revision,
            },
        }
    }
}

impl ApplyPatchInput {
    pub(super) fn expected_revision(&self) -> u64 {
        self.revision.expected_revision
    }
}
