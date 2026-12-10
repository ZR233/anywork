//! 基于 Any Agent 持久化扩展的会话笔记工具。

mod dynamic;
mod patch;
mod schema;
mod search;

pub use dynamic::{NoteTool, registration};
pub use schema::*;

use any_agent::tool::opaque::ToolError;
use pl_agent_tool::ToolDiagnostic;
use pl_output::text::{line_end_byte_offset, line_start_byte_offset, logical_line_count};

/// 随 canonical session 持久化、但不会直接进入模型上下文的当前笔记快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NoteSnapshot {
    pub(crate) revision: u64,
    pub(crate) content: String,
    pub(crate) content_hash: String,
}

const MAX_SESSION_NOTE_BYTES: usize = 1024 * 1024;

const DEFAULT_READ_LINES: usize = 200;
const MAX_READ_LINES: usize = 500;
const DEFAULT_SEARCH_MATCH_LIMIT: usize = 100;
const MAX_SEARCH_MATCH_LIMIT: usize = 200;
const MAX_CONTEXT_LINES: usize = 20;

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub(crate) struct SessionNoteError {
    code: &'static str,
    message: String,
    path: Option<String>,
    suggestion: Option<String>,
}

impl SessionNoteError {
    pub(crate) fn invalid_argument(
        path: impl Into<String>,
        message: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            code: "invalid_argument",
            message: message.into(),
            path: Some(path.into()),
            suggestion: Some(suggestion.into()),
        }
    }

    pub(crate) fn revision_mismatch(expected: u64, current: u64) -> Self {
        Self {
            code: "revision_mismatch",
            message: format!(
                "session note revision mismatch: expected {expected}, current {current}"
            ),
            path: Some("expectedRevision".into()),
            suggestion: Some(
                "Read the current session note to obtain its latest revision before retrying."
                    .into(),
            ),
        }
    }

    pub(crate) fn stale_cursor(message: impl Into<String>) -> Self {
        Self {
            code: "stale_cursor",
            message: message.into(),
            path: Some("cursor".into()),
            suggestion: Some("Restart the search without cursor against the new revision.".into()),
        }
    }

    pub(crate) fn patch_failed(message: impl Into<String>) -> Self {
        Self {
            code: "patch_failed",
            message: message.into(),
            path: Some("patch".into()),
            suggestion: Some(pl_patch::PATCH_RETRY_GUIDANCE.into()),
        }
    }

    pub(crate) fn execution_failed(message: impl Into<String>) -> Self {
        Self {
            code: "execution_failed",
            message: message.into(),
            path: None,
            suggestion: None,
        }
    }

    pub(crate) fn into_tool_error(self) -> ToolError {
        let mut diagnostic = ToolDiagnostic::new(self.code, self.message.clone());
        diagnostic.path = self.path.clone();
        diagnostic.suggestion = self.suggestion.clone();
        ToolError::new(self).with_diagnostic(diagnostic)
    }
}

fn read_note(input: ReadInput, note: &NoteSnapshot) -> Result<ReadOutput, SessionNoteError> {
    let start_line = input.start_line.unwrap_or(1);
    if start_line == 0 {
        return Err(SessionNoteError::invalid_argument(
            "startLine",
            "startLine is 1-based",
            "Omit startLine to start at line 1, or pass an integer >= 1.",
        ));
    }
    let max_lines = input.max_lines.unwrap_or(DEFAULT_READ_LINES);
    if !(1..=MAX_READ_LINES).contains(&max_lines) {
        return Err(SessionNoteError::invalid_argument(
            "maxLines",
            format!("maxLines must be between 1 and {MAX_READ_LINES}"),
            format!("Pass maxLines between 1 and {MAX_READ_LINES}."),
        ));
    }
    validate_expected_revision(input.expected_revision, note.revision)?;
    let start = line_start_byte_offset(&note.content, start_line).map_err(|error| {
        SessionNoteError::invalid_argument(
            "startLine",
            error
                .to_string()
                .replace("file length", "session note length"),
            "Read from line 1 or check totalLines before choosing startLine.",
        )
    })?;
    let end = line_end_byte_offset(&note.content, start, Some(max_lines));
    let text = note.content[start..end].to_string();
    let returned_lines = logical_line_count(&text);
    let end_line = if returned_lines == 0 {
        start_line.saturating_sub(1)
    } else {
        start_line.saturating_add(returned_lines.saturating_sub(1))
    };
    let next_start_line = (end < note.content.len()).then_some(end_line.saturating_add(1));
    Ok(ReadOutput {
        revision: note.revision,
        content_hash: note.content_hash.clone(),
        total_bytes: note.content.len(),
        total_lines: logical_line_count(&note.content),
        start_line,
        end_line,
        next_start_line,
        text,
    })
}

fn search_note(input: SearchInput, note: &NoteSnapshot) -> Result<SearchOutput, SessionNoteError> {
    let context_lines = input.context_lines.unwrap_or(0);
    if context_lines > MAX_CONTEXT_LINES {
        return Err(SessionNoteError::invalid_argument(
            "contextLines",
            format!("contextLines must be between 0 and {MAX_CONTEXT_LINES}"),
            format!("Pass contextLines between 0 and {MAX_CONTEXT_LINES}."),
        ));
    }
    let limit = input.limit.unwrap_or(DEFAULT_SEARCH_MATCH_LIMIT);
    if !(1..=MAX_SEARCH_MATCH_LIMIT).contains(&limit) {
        return Err(SessionNoteError::invalid_argument(
            "limit",
            format!("limit must be between 1 and {MAX_SEARCH_MATCH_LIMIT}"),
            format!("Pass limit between 1 and {MAX_SEARCH_MATCH_LIMIT}."),
        ));
    }
    let result = search::search(
        &note.content,
        search::SearchRequest {
            query: input.query.clone(),
            case_sensitive: input.case_sensitive.unwrap_or(true),
            literal: input.literal.unwrap_or(false),
            context_lines,
            limit,
            cursor: input.cursor,
            revision: note.revision,
        },
    )?;
    Ok(SearchOutput {
        query: input.query,
        revision: note.revision,
        content_hash: note.content_hash.clone(),
        matches: result.matches,
        count: result.count,
        next_cursor: result.next_cursor,
    })
}

fn note_result(status: NoteMutationStatus, note: &NoteSnapshot) -> NoteMutationOutput {
    NoteMutationOutput {
        status,
        revision: note.revision,
        content_hash: note.content_hash.clone(),
        total_bytes: note.content.len(),
        total_lines: logical_line_count(&note.content),
    }
}

fn validate_expected_revision(expected: Option<u64>, current: u64) -> Result<(), SessionNoteError> {
    if let Some(expected) = expected
        && expected != current
    {
        return Err(SessionNoteError::revision_mismatch(expected, current));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::{
        context::OpaquePayload,
        thread::extensions::ExtensionRecord,
        tool::opaque::{CallContext, ToolExposure},
    };
    use pl_agent_tool::Tool;
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, sync::Arc};

    fn call_context(saved: Option<(u64, &str)>) -> CallContext {
        let mut records = BTreeMap::new();
        let mut sequence = 0;
        if let Some((revision, content)) = saved {
            sequence = revision;
            records.insert(
                "pl.tool.session-note".to_owned(),
                ExtensionRecord {
                    revision,
                    payload: OpaquePayload::new("pl.tool.session-note", 1, content).unwrap(),
                },
            );
        }
        CallContext {
            thread_id: "thread-note-test".into(),
            turn_id: "turn-1".into(),
            call_id: "call-1".into(),
            cancellation: Default::default(),
            grant: Default::default(),
            context: Default::default(),
            history_fence: 0,
            model_projection: None,
            extensions: Arc::new(records),
            extension_sequence: sequence,
            tasks: None,
            catalog: Arc::from([]),
        }
    }

    async fn run(kind: SessionNoteToolKind, args: Value, saved: Option<(u64, &str)>) -> Value {
        let tool = NoteTool::new(kind, kind.declaration());
        let output = tool
            .execute(
                OpaquePayload::new("application/json", 1, args.to_string()).unwrap(),
                call_context(saved),
            )
            .await
            .unwrap();
        output.data().cloned().unwrap()
    }

    async fn run_err(
        kind: SessionNoteToolKind,
        args: Value,
        saved: Option<(u64, &str)>,
    ) -> ToolError {
        let tool = NoteTool::new(kind, kind.declaration());
        tool.execute(
            OpaquePayload::new("application/json", 1, args.to_string()).unwrap(),
            call_context(saved),
        )
        .await
        .unwrap_err()
    }

    #[test]
    fn declarations_omit_nullable_cursor_types_and_enable_parallel_reads() {
        for &kind in SessionNoteToolKind::all() {
            let def = kind.declaration();
            let input = match def.input() {
                pl_agent_tool::InputFormat::JsonSchema(schema) => schema,
                other => panic!("expected JSON schema for {}: {other:?}", kind.name()),
            };
            let output = def.output_schema().expect("output schema");
            if matches!(kind, SessionNoteToolKind::Read) {
                assert_eq!(input["properties"]["startLine"]["type"], "integer");
                assert_eq!(output["properties"]["nextStartLine"]["type"], "integer");
                assert!(
                    !output["required"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("nextStartLine"))
                );
            }
            if matches!(kind, SessionNoteToolKind::Search) {
                assert_eq!(input["properties"]["cursor"]["type"], "string");
                assert_eq!(output["properties"]["nextCursor"]["type"], "string");
                assert!(
                    !output["required"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("nextCursor"))
                );
            }
            let reg = registration(kind).unwrap();
            assert_eq!(
                reg.exposure(),
                ToolExposure::Program {
                    parallel: kind.supports_parallel_tool_calls()
                }
            );
        }
    }

    #[tokio::test]
    async fn read_omits_next_start_line_on_final_page_and_advances_across_pages() {
        let single = run(
            SessionNoteToolKind::Read,
            json!({}),
            Some((1, "alpha\nbeta\ngamma\n")),
        )
        .await;
        assert_eq!(single["startLine"], 1);
        assert_eq!(single["endLine"], 3);
        assert_eq!(single["totalLines"], 3);
        assert!(
            single.get("nextStartLine").is_none(),
            "final page must omit nextStartLine instead of emitting null: {single}"
        );

        let first = run(
            SessionNoteToolKind::Read,
            json!({"startLine": 1, "maxLines": 2}),
            Some((1, "a\nb\nc\n")),
        )
        .await;
        assert_eq!(first["startLine"], 1);
        assert_eq!(first["endLine"], 2);
        assert_eq!(first["nextStartLine"], 3);

        let second = run(
            SessionNoteToolKind::Read,
            json!({"startLine": first["nextStartLine"], "maxLines": 2}),
            Some((1, "a\nb\nc\n")),
        )
        .await;
        assert_eq!(second["startLine"], 3);
        assert_eq!(second["endLine"], 3);
        assert_eq!(second["text"], "c\n");
        assert!(second.get("nextStartLine").is_none(), "{second}");
    }

    #[tokio::test]
    async fn search_omits_next_cursor_on_final_page_and_pages_cleanly() {
        let content = "hit 1\nmiss\nhit 2\nhit 3\n";
        let first = run(
            SessionNoteToolKind::Search,
            json!({"query": "hit", "limit": 2}),
            Some((3, content)),
        )
        .await;
        assert_eq!(first["count"], 2);
        let cursor = first["nextCursor"]
            .as_str()
            .expect("first page has nextCursor")
            .to_owned();

        let second = run(
            SessionNoteToolKind::Search,
            json!({"query": "hit", "limit": 2, "cursor": cursor}),
            Some((3, content)),
        )
        .await;
        assert_eq!(second["count"], 1);
        assert!(
            second.get("nextCursor").is_none(),
            "final search page must omit nextCursor instead of emitting null: {second}"
        );
    }

    #[tokio::test]
    async fn explicit_null_optional_inputs_are_rejected_with_field_path() {
        for (kind, args, expected_path) in [
            (
                SessionNoteToolKind::Read,
                json!({"startLine": null}),
                "startLine",
            ),
            (
                SessionNoteToolKind::Read,
                json!({"maxLines": null}),
                "maxLines",
            ),
            (
                SessionNoteToolKind::Read,
                json!({"expectedRevision": null}),
                "expectedRevision",
            ),
            (
                SessionNoteToolKind::Search,
                json!({"query": "hit", "cursor": null}),
                "cursor",
            ),
            (
                SessionNoteToolKind::Search,
                json!({"query": "hit", "limit": null}),
                "limit",
            ),
            (
                SessionNoteToolKind::Search,
                json!({"query": "hit", "cursor": ""}),
                "cursor",
            ),
        ] {
            let err = run_err(kind, args.clone(), Some((1, "hit\n"))).await;
            let diag = err.diagnostic();
            assert_eq!(diag.code, "invalid_argument", "{args}: {diag:?}");
            assert_eq!(
                diag.path.as_deref(),
                Some(expected_path),
                "{args}: {diag:?}"
            );
        }
    }

    #[tokio::test]
    async fn apply_patch_checks_revision_before_matching_and_uses_structural_move_validation() {
        // Stale revision must report revision_mismatch even when patch content would not match.
        let stale = run_err(
            SessionNoteToolKind::ApplyPatch,
            json!({
                "expectedRevision": 1,
                "patch": "*** Begin Patch\n*** Update File: session-note.md\n@@\n-nonexistent\n+changed\n*** End Patch"
            }),
            Some((2, "actual line\n")),
        )
        .await;
        let stale_diag = stale.diagnostic();
        assert_eq!(stale_diag.code, "revision_mismatch");
        assert_eq!(stale_diag.path.as_deref(), Some("expectedRevision"));

        // Literal `*** Move to:` inside added note content must not be misclassified as a move.
        let literal_move_body = run(
            SessionNoteToolKind::ApplyPatch,
            json!({
                "expectedRevision": 2,
                "patch": "*** Begin Patch\n*** Update File: session-note.md\n@@\n-actual line\n+*** Move to: literal note text\n*** End Patch"
            }),
            Some((2, "actual line\n")),
        )
        .await;
        assert_eq!(literal_move_body["status"], "patched");

        // Structural `*** Move to:` hunk header must be rejected.
        let move_err = run_err(
            SessionNoteToolKind::ApplyPatch,
            json!({
                "expectedRevision": 2,
                "patch": "*** Begin Patch\n*** Update File: session-note.md\n*** Move to: other.md\n@@\n-actual line\n+changed\n*** End Patch"
            }),
            Some((2, "actual line\n")),
        )
        .await;
        assert_eq!(move_err.diagnostic().code, "invalid_argument");
        assert!(move_err.to_string().contains("do not support moves"));

        // Empty note update reports actionable initialization guidance.
        let empty_err = run_err(
            SessionNoteToolKind::ApplyPatch,
            json!({
                "expectedRevision": 0,
                "patch": "*** Begin Patch\n*** Update File: session-note.md\n@@\n-a\n+b\n*** End Patch"
            }),
            None,
        )
        .await;
        assert_eq!(empty_err.diagnostic().code, "patch_failed");
        assert!(
            empty_err
                .to_string()
                .contains("*** Add File: session-note.md"),
            "{empty_err}"
        );
    }

    #[tokio::test]
    async fn unchanged_write_and_patch_report_unchanged_without_mutation() {
        let write_tool = NoteTool::new(
            SessionNoteToolKind::Write,
            SessionNoteToolKind::Write.declaration(),
        );
        let write_out = write_tool
            .execute(
                OpaquePayload::new(
                    "application/json",
                    1,
                    json!({"expectedRevision": 4, "content": "same\n"}).to_string(),
                )
                .unwrap(),
                call_context(Some((4, "same\n"))),
            )
            .await
            .unwrap();
        assert!(write_out.extension_mutations().is_empty());
        assert_eq!(write_out.data().unwrap()["status"], "unchanged");

        let patch_tool = NoteTool::new(
            SessionNoteToolKind::ApplyPatch,
            SessionNoteToolKind::ApplyPatch.declaration(),
        );
        let patch_out = patch_tool
            .execute(
                OpaquePayload::new(
                    "application/json",
                    1,
                    json!({
                        "expectedRevision": 4,
                        "patch": "*** Begin Patch\n*** Update File: session-note.md\n@@\n-same\n+same\n*** End Patch"
                    })
                    .to_string(),
                )
                .unwrap(),
                call_context(Some((4, "same\n"))),
            )
            .await
            .unwrap();
        assert!(patch_out.extension_mutations().is_empty());
        assert_eq!(patch_out.data().unwrap()["status"], "unchanged");
    }
}
