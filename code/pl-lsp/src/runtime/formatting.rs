use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use crate::client::uri::uri_display_path;
use crate::host::LspPathStyle;
use crate::query::{LspDiagnostic, LspQueryOperation};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormattedLspResult {
    pub text: String,
    pub result_count: Option<usize>,
    pub file_count: Option<usize>,
}

impl FormattedLspResult {
    fn new(
        text: impl Into<String>,
        result_count: Option<usize>,
        file_count: Option<usize>,
    ) -> Self {
        Self {
            text: text.into(),
            result_count,
            file_count,
        }
    }
}

/// Count all matches, but format only the requested prefix. A row can span several
/// lines, so truncating the final text would lose both structure and totals.
struct ResultRows {
    limit: usize,
    total: usize,
    rows: Vec<String>,
}

impl ResultRows {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            total: 0,
            rows: Vec::new(),
        }
    }

    fn push(&mut self, render: impl FnOnce() -> String) {
        if self.total < self.limit {
            self.rows.push(render());
        }
        self.total += 1;
    }

    fn finish(mut self, noun: &str, files: Option<usize>) -> FormattedLspResult {
        let omitted = self.total - self.rows.len();
        if omitted > 0 {
            let suffix = if omitted == 1 { "" } else { "s" };
            self.rows
                .push(format!("... {omitted} more {noun}{suffix} omitted"));
        }
        FormattedLspResult::new(self.rows.join("\n"), Some(self.total), files)
    }
}

pub(crate) fn format_lsp_result(
    operation: LspQueryOperation,
    value: &Value,
    workspace_root: &Path,
    style: LspPathStyle,
    max_results: usize,
) -> FormattedLspResult {
    match operation {
        LspQueryOperation::GoToDefinition | LspQueryOperation::GoToImplementation => {
            format_locations(value, style, "definition", max_results)
        }
        LspQueryOperation::FindReferences => {
            format_locations(value, style, "reference", max_results)
        }
        LspQueryOperation::Hover => format_hover(value),
        LspQueryOperation::DocumentSymbol => format_document_symbols(value, max_results),
        LspQueryOperation::WorkspaceSymbol => {
            format_workspace_symbols(value, workspace_root, style, max_results.min(200))
        }
        LspQueryOperation::PrepareCallHierarchy
        | LspQueryOperation::IncomingCalls
        | LspQueryOperation::OutgoingCalls => {
            format_call_items(value, workspace_root, style, max_results)
        }
        LspQueryOperation::Diagnostics => FormattedLspResult::new(value.to_string(), None, None),
    }
}

pub(crate) fn format_diagnostics(
    diagnostics: &[LspDiagnostic],
    max_results: usize,
) -> FormattedLspResult {
    if diagnostics.is_empty() {
        return FormattedLspResult::new("No diagnostics.", Some(0), Some(0));
    }
    let mut files = BTreeSet::new();
    let mut rows = ResultRows::new(max_results);
    for diagnostic in diagnostics {
        files.insert(&diagnostic.path);
        rows.push(|| {
            let code = diagnostic
                .code
                .as_ref()
                .map(|code| format!(" [{code}]"))
                .unwrap_or_default();
            let source = diagnostic
                .source
                .as_ref()
                .map(|source| format!(" ({source})"))
                .unwrap_or_default();
            format!(
                "{}:{}:{} {}{}{}",
                diagnostic.path,
                diagnostic.range.start.line + 1,
                diagnostic.range.start.character + 1,
                diagnostic.message,
                code,
                source
            )
        });
    }
    rows.finish("diagnostic", Some(files.len()))
}

fn format_locations(
    value: &Value,
    style: LspPathStyle,
    noun: &str,
    max_results: usize,
) -> FormattedLspResult {
    let items = value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
    let mut files = BTreeSet::new();
    let mut rows = ResultRows::new(max_results);
    for location in items.iter().filter_map(|item| location_text(item, style)) {
        rows.push(|| format!("{}:{}:{}", location.path, location.line, location.character));
        files.insert(location.path);
    }
    if rows.total == 0 {
        return FormattedLspResult::new(format!("No {noun}s found."), Some(0), Some(0));
    }
    let prefix = if rows.total == 1 {
        format!("Found 1 {noun}:")
    } else {
        format!("Found {} {noun}s across {} files:", rows.total, files.len())
    };
    let mut result = rows.finish(noun, Some(files.len()));
    result.text = format!("{prefix}\n{}", result.text);
    result
}

fn format_hover(value: &Value) -> FormattedLspResult {
    let Some(contents) = value.get("contents") else {
        return FormattedLspResult::new("No hover information found.", Some(0), None);
    };
    let text = markup_text(contents);
    if text.trim().is_empty() {
        FormattedLspResult::new("No hover information found.", Some(0), None)
    } else {
        FormattedLspResult::new(text, Some(1), None)
    }
}

fn format_document_symbols(value: &Value, max_results: usize) -> FormattedLspResult {
    let Some(items) = value.as_array() else {
        return FormattedLspResult::new("No document symbols found.", Some(0), None);
    };
    if items.is_empty() {
        return FormattedLspResult::new("No document symbols found.", Some(0), None);
    }
    let mut rows = ResultRows::new(max_results);
    for item in items {
        push_document_symbol(item, 0, &mut rows);
    }
    rows.finish("symbol", None)
}

fn format_workspace_symbols(
    value: &Value,
    workspace_root: &Path,
    style: LspPathStyle,
    max_results: usize,
) -> FormattedLspResult {
    let Some(items) = value.as_array() else {
        return FormattedLspResult::new("No workspace symbols found.", Some(0), Some(0));
    };
    if items.is_empty() {
        return FormattedLspResult::new("No workspace symbols found.", Some(0), Some(0));
    }
    let mut files = BTreeSet::new();
    let mut rows = ResultRows::new(max_results);
    for item in items {
        let uri = item
            .pointer("/location/uri")
            .and_then(Value::as_str)
            .unwrap_or("");
        let path = uri_display_path(uri, Some(workspace_root), style);
        rows.push(|| {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unknown>");
            let kind = item.get("kind").and_then(Value::as_u64).unwrap_or_default();
            format!("{name} kind={kind} {path}")
        });
        files.insert(path);
    }
    rows.finish("symbol", Some(files.len()))
}

fn format_call_items(
    value: &Value,
    workspace_root: &Path,
    style: LspPathStyle,
    max_results: usize,
) -> FormattedLspResult {
    let Some(items) = value.as_array() else {
        return FormattedLspResult::new("No call hierarchy results found.", Some(0), Some(0));
    };
    if items.is_empty() {
        return FormattedLspResult::new("No call hierarchy results found.", Some(0), Some(0));
    }
    let mut files = BTreeSet::new();
    let mut rows = ResultRows::new(max_results);
    for item in items {
        let target = item.get("from").or_else(|| item.get("to")).unwrap_or(item);
        let uri = target.get("uri").and_then(Value::as_str).unwrap_or("");
        let path = uri_display_path(uri, Some(workspace_root), style);
        rows.push(|| {
            let name = target
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("<unknown>");
            format!("{name} {path}")
        });
        files.insert(path);
    }
    rows.finish("call hierarchy result", Some(files.len()))
}

fn push_document_symbol(item: &Value, depth: usize, rows: &mut ResultRows) {
    rows.push(|| {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("<unknown>");
        let kind = item.get("kind").and_then(Value::as_u64).unwrap_or_default();
        let indent = "  ".repeat(depth);
        format!("{indent}{name} kind={kind}")
    });
    if let Some(children) = item.get("children").and_then(Value::as_array) {
        for child in children {
            push_document_symbol(child, depth + 1, rows);
        }
    }
}

#[derive(Debug, Clone)]
struct LocationText {
    path: String,
    line: u64,
    character: u64,
}

fn location_text(value: &Value, style: LspPathStyle) -> Option<LocationText> {
    let uri = value
        .get("uri")
        .or_else(|| value.get("targetUri"))
        .and_then(Value::as_str)?;
    let range = value
        .get("range")
        .or_else(|| value.get("targetSelectionRange"))
        .or_else(|| value.get("targetRange"))?;
    let start = range.get("start")?;
    Some(LocationText {
        path: uri_display_path(uri, None, style),
        line: start.get("line").and_then(Value::as_u64).unwrap_or(0) + 1,
        character: start.get("character").and_then(Value::as_u64).unwrap_or(0) + 1,
    })
}

fn markup_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(markup_text)
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(object) => object
            .get("value")
            .and_then(Value::as_str)
            .or_else(|| object.get("language").and_then(Value::as_str))
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn render(operation: LspQueryOperation, value: &Value, limit: usize) -> FormattedLspResult {
        format_lsp_result(
            operation,
            value,
            Path::new("/src"),
            LspPathStyle::Posix,
            limit,
        )
    }

    #[test]
    fn bounded_locations_keep_match_and_file_totals() {
        let locations = Value::Array(
            (0..52)
                .map(|line| {
                    let uri = if line < 30 {
                        "file:///src/a.rs"
                    } else {
                        "file:///src/b.rs"
                    };
                    json!({"uri": uri, "range": {"start": {"line":line,"character":0}}})
                })
                .collect(),
        );
        for op in [
            LspQueryOperation::FindReferences,
            LspQueryOperation::GoToDefinition,
            LspQueryOperation::GoToImplementation,
        ] {
            let result = render(op, &locations, 20);
            assert_eq!(result.result_count, Some(52));
            assert_eq!(result.file_count, Some(2));
            assert_eq!(result.text.matches("/src/a.rs:").count(), 20);
            assert!(!result.text.contains("/src/b.rs"));
            assert!(result.text.contains("32 more"));
            let all = render(op, &locations, 52);
            assert!(!all.text.contains("omitted"));
            assert_eq!(all.text.matches("/src/b.rs:").count(), 22);
        }
        let single = json!({"targetUri":"file:///src/a.rs","targetSelectionRange":{"start":{"line":1,"character":2}}});
        let one = render(LspQueryOperation::GoToDefinition, &single, 1);
        assert_eq!(one.text, "Found 1 definition:\n/src/a.rs:2:3");
        assert_eq!(
            render(LspQueryOperation::FindReferences, &Value::Null, 1).result_count,
            Some(0)
        );
    }

    #[test]
    fn multiline_diagnostics_consume_one_row_and_keep_total_file_count() {
        let diagnostic = |path: &str, message: &str| {
            let origin = json!({"line":0,"character":0});
            serde_json::from_value::<LspDiagnostic>(json!({
                "serverId": "test", "uri": format!("file://{path}"), "path": path,
                "range": {"start":origin,"end":origin}, "receivedAt":0, "message":message
            }))
            .unwrap()
        };
        let result = format_diagnostics(
            &[
                diagnostic("/src/a.rs", "first\nsecond"),
                diagnostic("/src/b.rs", "hidden"),
            ],
            1,
        );
        assert_eq!((result.result_count, result.file_count), (Some(2), Some(2)));
        assert_eq!(
            result.text,
            "/src/a.rs:1:1 first\nsecond\n... 1 more diagnostic omitted"
        );
    }

    #[test]
    fn symbol_children_share_a_single_result_budget() {
        let symbols = json!([{"name":"outer","children":[{"name":"inner"},{"name":"hidden"}]},{"name":"next"}]);
        let result = render(LspQueryOperation::DocumentSymbol, &symbols, 2);
        assert_eq!(result.result_count, Some(4));
        assert_eq!(
            result.text,
            "outer kind=0\n  inner kind=0\n... 2 more symbols omitted"
        );
    }

    #[test]
    fn workspace_symbols_and_call_edges_omit_rows_across_files() {
        let first = json!({"name":"visible","uri":"file:///src/a.rs"});
        let last = json!({"name":"hidden","uri":"file:///src/b.rs"});
        for (op, items) in [
            (
                LspQueryOperation::WorkspaceSymbol,
                json!([{"name":"visible","location":first},{"name":"hidden","location":last}]),
            ),
            (
                LspQueryOperation::PrepareCallHierarchy,
                json!([first, last]),
            ),
            (
                LspQueryOperation::IncomingCalls,
                json!([{"from":first},{"from":last}]),
            ),
            (
                LspQueryOperation::OutgoingCalls,
                json!([{"to":first},{"to":last}]),
            ),
        ] {
            let result = render(op, &items, 1);
            assert_eq!((result.result_count, result.file_count), (Some(2), Some(2)));
            assert!(result.text.contains("visible"));
            assert!(!result.text.contains("hidden"));
            assert!(result.text.contains("1 more"));
        }
    }
}
