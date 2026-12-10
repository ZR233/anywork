use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use pl_agent_tool::{
    ToolDefinition, checked_tool_description,
    typed::{deserialize_present, input_schema_for, output_schema_for},
};

pub use super::search::{ContextLine, SessionNoteMatch};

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

    pub fn description(self) -> String {
        match self {
            Self::Read => {
                const SUMMARY: &str = checked_tool_description(
                    "Read a targeted line range from the persistent session note.",
                );
                format!(
                    "{SUMMARY}\n\n\
Omit startLine on the first page (defaults to 1). On the final page, nextStartLine is omitted (Lua nil); never pass nil or json.null as startLine.\n\n\
Bounded Lua pagination example:\n\
```lua\n\
local startLine = 1\n\
local pages = {{}}\n\
while true do\n\
  local page = tools.read_session_note({{startLine = startLine, maxLines = 500}})\n\
  pages[#pages + 1] = page.text\n\
  local nextLine = page.nextStartLine\n\
  if nextLine == nil or nextLine == json.null then break end\n\
  assert(type(nextLine) == \"number\" and nextLine > startLine, \"cursor did not advance\")\n\
  startLine = nextLine\n\
end\n\
```"
                )
            }
            Self::Search => {
                const SUMMARY: &str = checked_tool_description(
                    "Find matching lines in the persistent session note before reading targeted ranges.",
                );
                format!(
                    "{SUMMARY}\n\n\
Omit cursor on the first page. When more matches exist, nextCursor is returned; on the final page, nextCursor is omitted (Lua nil). Never pass nil or json.null as cursor. Stop when nextCursor == nil or nextCursor == json.null."
                )
            }
            Self::Write => {
                const SUMMARY: &str = checked_tool_description(
                    "Create or replace the persistent session note when its revision still matches.",
                );
                format!(
                    "{SUMMARY}\n\n\
Pass the latest revision as expectedRevision (0 for an empty note). Returns status \"written\" when updated or \"unchanged\" when content is identical. In run_code, pass multiline content via --! args=raw to avoid Lua string escaping."
                )
            }
            Self::ApplyPatch => {
                const SUMMARY: &str = checked_tool_description(
                    "Atomically patch the persistent session note at the expected revision.",
                );
                format!(
                    "{SUMMARY}\n\n\
Target path must always be session-note.md; *** Move to: is not supported. Pass the latest revision as expectedRevision (for an empty note at revision 0, use *** Add File: session-note.md or write_session_note). Returns status \"patched\" when updated or \"unchanged\" when content is identical. In run_code, pass multiline patch text via --! args=raw.\n\n\
{} {}",
                    pl_patch::CODEX_PATCH_FORMAT_GUIDANCE,
                    pl_patch::PATCH_RETRY_GUIDANCE,
                )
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
        match self {
            Self::Read => output_schema_for::<ReadOutput>(),
            Self::Search => output_schema_for::<SearchOutput>(),
            Self::Write | Self::ApplyPatch => output_schema_for::<NoteMutationOutput>(),
        }
    }

    pub const fn supports_parallel_tool_calls(self) -> bool {
        matches!(self, Self::Read | Self::Search)
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ReadInput {
    /// 1-based first line to return; omit on the first page (defaults to 1). Must not be null.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "usize", range(min = 1))]
    pub(super) start_line: Option<usize>,
    /// Maximum lines to return (1..=500); omit to use the default (200). Must not be null.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "usize", range(min = 1, max = 500))]
    pub(super) max_lines: Option<usize>,
    /// Optional revision guard; omit to read the current revision. Must not be null.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "u64")]
    pub(super) expected_revision: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SearchInput {
    /// Literal text or regular expression to find.
    #[schemars(length(min = 1, max = 4096))]
    pub(super) query: String,
    /// Whether matching is case-sensitive; omit to default to true. Must not be null.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "bool")]
    pub(super) case_sensitive: Option<bool>,
    /// Treat query as literal text instead of a regular expression; defaults to false. Must not be null.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "bool")]
    pub(super) literal: Option<bool>,
    /// Context lines around each match (0..=20); defaults to 0. Must not be null.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "usize", range(max = 20))]
    pub(super) context_lines: Option<usize>,
    /// Maximum matches in this page (1..=200); defaults to 100. Must not be null.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "usize", range(min = 1, max = 200))]
    pub(super) limit: Option<usize>,
    /// Omit on the first page; pass the exact nextCursor returned by the previous page. Must not be null.
    #[serde(default, deserialize_with = "deserialize_present")]
    #[schemars(with = "String")]
    pub(super) cursor: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct WriteInput {
    /// Complete replacement note content.
    pub(super) content: String,
    /// Revision that must still be current when the mutation is applied (0 for an empty note).
    pub(super) expected_revision: u64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ApplyPatchInput {
    /// Codex-style patch targeting session-note.md. Begin with `*** Begin Patch` and end with
    /// `*** End Patch`, each on its own line.
    pub(super) patch: String,
    /// Revision that must still be current when the mutation is applied (0 for an empty note).
    pub(super) expected_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReadOutput {
    pub(super) revision: u64,
    pub(super) content_hash: String,
    pub(super) total_bytes: usize,
    pub(super) total_lines: usize,
    #[schemars(range(min = 1))]
    pub(super) start_line: usize,
    pub(super) end_line: usize,
    /// Present only when additional lines follow this page; omitted on the final page (Lua nil).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "usize", range(min = 1))]
    pub(super) next_start_line: Option<usize>,
    pub(super) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct SearchOutput {
    pub(super) query: String,
    pub(super) revision: u64,
    pub(super) content_hash: String,
    pub(super) matches: Vec<SessionNoteMatch>,
    pub(super) count: usize,
    /// Present only when additional matches follow this page; omitted on the final page (Lua nil).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(with = "String")]
    pub(super) next_cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(super) enum NoteMutationStatus {
    Written,
    Patched,
    Unchanged,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(super) struct NoteMutationOutput {
    pub(super) status: NoteMutationStatus,
    pub(super) revision: u64,
    pub(super) content_hash: String,
    pub(super) total_bytes: usize,
    pub(super) total_lines: usize,
}
