//! Captures Lua errors while the original stack and host error value still exist.
use super::{
    COMMAND_EXAMPLE, InputSource, RAW_ARGUMENT_EXAMPLE, TOOL_RUN_CODE, append_source_excerpt,
    chunk_location,
};
use mlua::{Function, Lua, Table, Value};
use pl_agent_tool::ToolDiagnostic;
use serde::{Deserialize, Serialize};

const DIAGNOSTICS: &str = "anywork.program.diagnostics";
const RUNTIME_SUGGESTION: &str = "Check the expression at the reported line and guard optional fields before use. Use the declared tools or mcp call for business tools. Call task and api outside Lua.";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgramDiagnostic {
    #[serde(flatten)]
    pub failure: ToolDiagnostic,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

impl std::fmt::Display for ProgramDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}]", self.failure.code)?;
        if let Some(tool) = &self.tool {
            write!(f, " {tool}")?;
        }
        if let Some(line) = self.line {
            write!(f, " at Lua line {line}")?;
        }
        write!(f, ": {}", self.failure.message)?;
        if let Some(suggestion) = &self.failure.suggestion {
            write!(f, "\n{suggestion}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ProgramDiagnostic {}

impl mlua::UserData for ProgramDiagnostic {}

pub(super) fn remember(
    lua: &Lua,
    table: &Table,
    diagnostic: ProgramDiagnostic,
) -> mlua::Result<()> {
    // Weak keys tie the metadata to the original error table. Scripts only see the public
    // fields, and changing or copying those fields does not forge trusted diagnostics.
    table.raw_set("tool", diagnostic.tool.as_deref())?;
    lua.named_registry_value::<Table>(DIAGNOSTICS)?
        .raw_set(table.clone(), lua.create_userdata(diagnostic)?)
}

pub(super) fn protector(lua: &Lua, raw: bool) -> mlua::Result<Function> {
    let records = lua.create_table()?;
    let meta = lua.create_table()?;
    meta.raw_set("__mode", "k")?;
    records.set_metatable(Some(meta))?;
    lua.set_named_registry_value(DIAGNOSTICS, records.clone())?;
    let handler = lua.create_function(move |lua, value: Value| {
        let line = (1..)
            .map_while(|level| {
                lua.inspect_stack(level, |frame| {
                    let source = frame.source();
                    (source.source.as_deref() == Some(TOOL_RUN_CODE))
                        .then(|| frame.current_line())
                        .flatten()
                })
            })
            .flatten()
            .next();
        let mut diagnostic = match value {
            Value::Table(table) => match records.raw_get::<Value>(table)? {
                Value::UserData(data) => data.borrow::<ProgramDiagnostic>()?.clone(),
                _ => runtime(None, raw),
            },
            Value::Error(error) => {
                if let Some(diagnostic) = error.downcast_ref::<ProgramDiagnostic>() {
                    diagnostic.clone()
                } else if error.downcast_ref::<super::ExecutionStop>().is_some() {
                    return Ok(Value::Error(error));
                } else {
                    runtime((!raw).then(|| error.to_string()), raw)
                }
            }
            Value::String(text) => runtime((!raw).then(|| text.to_string_lossy()), raw),
            _ => runtime(None, raw),
        };
        diagnostic.line = diagnostic.line.or(line);
        Ok(Value::Error(Box::new(mlua::Error::external(diagnostic))))
    })?;
    let wrap: Function = lua
        .load("local xpcall = xpcall; return function(handler) return function(program) return xpcall(program, handler) end end")
        .eval()?;
    wrap.call(handler)
}

pub(super) async fn invoke(
    lua: &Lua,
    protected: &Function,
    program: Function,
) -> mlua::Result<Value> {
    // xpcall prepends a status flag to *all* results of the chunk or parallel branch.
    let (ok, mut values): (bool, mlua::MultiValue) = protected.call_async(program).await?;
    if ok && values.len() > 1 {
        return super::result_array(lua, values).map(Value::Table);
    }
    match (ok, values.pop_front().unwrap_or(Value::Nil)) {
        (true, value) => Ok(value),
        (false, Value::Error(error)) => Err(*error),
        (false, _) => Err(mlua::Error::external(runtime(None, false))),
    }
}

fn runtime(message: Option<String>, raw: bool) -> ProgramDiagnostic {
    let message = message.unwrap_or_else(|| if raw {
        "Runtime error in args=raw mode (dynamic error text omitted to avoid echoing raw arguments).".into()
    } else {
        "Lua raised an error without a text message.".into()
    });
    let mut failure = ToolDiagnostic::new("lua_runtime_error", message);
    failure.suggestion = Some(RUNTIME_SUGGESTION.into());
    ProgramDiagnostic {
        failure,
        tool: None,
        line: None,
    }
}

pub(super) fn json_conversion_error(path: String, error: mlua::Error, raw: bool) -> mlua::Error {
    let mut diagnostic = runtime((!raw).then(|| error.to_string()), raw);
    diagnostic.failure.code = "invalid_json_value".into();
    if !raw && path != "." {
        diagnostic.failure.path = Some(path);
    }
    diagnostic.failure.suggestion = Some(
        "Use JSON-compatible values. Lua text sent to JSON must be valid UTF-8; use utf8.offset before truncating it. Encode binary data before converting it to JSON.".into(),
    );
    mlua::Error::external(diagnostic)
}

fn contains_raw_argument(text: &str, raw_values: &[String]) -> bool {
    raw_values.iter().any(|raw| {
        if !raw.is_empty() && text.contains(raw.as_str()) {
            return true;
        }
        raw.lines()
            .map(str::trim)
            .filter(|line| line.len() >= 8)
            .any(|line| text.contains(line))
    })
}

pub(super) fn host_failure(
    tool: &str,
    mut failure: ToolDiagnostic,
    raw_values: Option<&[String]>,
) -> ProgramDiagnostic {
    if let Some(raw_values) = raw_values {
        if failure
            .path
            .as_deref()
            .is_some_and(|path| contains_raw_argument(path, raw_values))
        {
            failure.path = None;
        }
        if contains_raw_argument(&failure.message, raw_values) {
            failure.path = None;
            failure.message = "Tool call failed in args=raw mode (dynamic error text omitted to avoid echoing raw arguments).".into();
        }
    }
    failure.suggestion.get_or_insert_with(|| {
        "Inspect the failure and the child task receipt before retrying.".into()
    });
    ProgramDiagnostic {
        failure,
        tool: Some(tool.into()),
        line: None,
    }
}

fn syntax_hint(code: &str, line: Option<usize>, message: &str) -> String {
    let at = line
        .and_then(|n| code.lines().nth(n.checked_sub(1)?))
        .unwrap_or_default();
    if message.contains("near ':'")
        && at
            .split(|c: char| c != '_' && !c.is_alphanumeric())
            .any(|word| word == "api")
    {
        return r#"Call the top-level api tool outside run_code with JSON such as {"ids":["exec"]}. Only the returned Lua calls belong in run_code."#.into();
    }
    let patch_call =
        |s: &str| s.contains("tools.apply_patch(") || s.contains(r#"tools["apply_patch"]("#);
    if patch_call(at) || (message.contains("<eof>") && patch_call(code)) {
        return "Pass patch text directly. Complete the Lua call before the raw block. No proc.wait or closing Lua syntax after the patch.\n--! args=raw\nreturn tools.apply_patch(args.patch)\n--! arg patch\n*** Begin Patch\n...\n*** End Patch".into();
    }
    if message.contains("near '`'") {
        return "Lua has no backtick strings. Use return proc.wait(tools.exec{purpose='确认当前工作目录', command='pwd'}) for short commands. For scripts, use --! args=raw with command=args.cmd.".into();
    }
    if message.contains("near '#'") && at.contains("r#") {
        return format!(
            "Rust-style raw strings are invalid in Lua. Put the entire shell command and its heredoc after --! arg cmd.\n{RAW_ARGUMENT_EXAMPLE}"
        );
    }
    if message.contains("invalid escape sequence")
        || message.contains("unfinished string")
        || message.contains("unfinished long string")
    {
        return format!(
            "Put multiline shell text, regexes and backslashes in args.cmd verbatim. No backticks or Lua quotes around the raw block.\n{RAW_ARGUMENT_EXAMPLE}"
        );
    }
    if (message.contains("<name> expected near") && at.contains(':'))
        || message.contains("'}' expected near ':'")
    {
        return "Lua fields use = (e.g. timeoutMs=60000). Use return proc.wait(tools.exec{purpose='确认当前工作目录', command='pwd', timeoutMs=60000})".into();
    }
    if at.trim_start().starts_with("const ") || at.contains("await ") {
        return "Use local instead of const and remove await. Example: local r = proc.wait(tools.exec{purpose='确认当前工作目录', command='pwd'}) print(r.stdout)".into();
    }
    if message.contains("']' expected near ':'") {
        return "Use string.sub(s, -500) for a Lua string suffix. For slices in shell scripts use --! args=raw with args.cmd.".into();
    }
    format!(
        "Check for a missing }} or extra ) and check [[...]] / [=[...]=] delimiters. For shell scripts use:\n{RAW_ARGUMENT_EXAMPLE}"
    )
}

pub(super) fn capture(
    code: &str,
    error: mlua::Error,
    source: &InputSource,
) -> (String, Option<ProgramDiagnostic>) {
    if let Some(stop) = error.downcast_ref::<super::ExecutionStop>() {
        return (stop.to_string(), None);
    }
    let raw = matches!(source, InputSource::RawText(Some(_)));
    let syntax = matches!(error, mlua::Error::SyntaxError { .. });
    let mut diagnostic = if let Some(diagnostic) = error.downcast_ref::<ProgramDiagnostic>() {
        diagnostic.clone()
    } else if syntax {
        // Lua only parses the source chunk, with named raw argument bodies already removed.
        let message = error.to_string();
        let line = match &error {
            mlua::Error::SyntaxError { message, .. } => message
                .lines()
                .next()
                .and_then(chunk_location)
                .map(|(line, _)| line),
            _ => None,
        };
        let suggestion = match source {
            InputSource::RawText(_) => syntax_hint(code, line, &message),
            InputSource::StructuredWorker { .. } => format!(
                "Use Lua local variables, direct calls without await, and key=value fields such as stderr=r.stderr. Pass structured arguments in the JSON args object with return tools.<name>(args). Shell example: {COMMAND_EXAMPLE}"
            ),
        };
        let mut failure = ToolDiagnostic::new("lua_syntax_error", message);
        failure.suggestion = Some(suggestion);
        ProgramDiagnostic {
            failure,
            tool: None,
            line,
        }
    } else {
        runtime((!raw).then(|| error.to_string()), raw)
    };
    let mut text = if syntax {
        "Lua compilation error".to_owned()
    } else {
        "Lua runtime error".to_owned()
    };
    if let Some(line) = diagnostic.line {
        text.push_str(&format!(" at line {line}"));
    }
    text.push_str(if syntax {
        "; 0 child operations started. Lua parsing failed before any tool started.\n"
    } else {
        "; earlier child operations may have completed.\n"
    });
    if let Some(tool) = &diagnostic.tool {
        text.push_str(&format!("Tool {tool} ({}): ", diagnostic.failure.code));
    }
    text.push_str(&diagnostic.failure.message);
    if let Some(path) = &diagnostic.failure.path {
        text.push_str(&format!("\nField: {path}"));
    }
    if let Some(suggestion) = &diagnostic.failure.suggestion {
        text.push('\n');
        text.push_str(suggestion);
    }
    if let Some(line) = diagnostic.line {
        append_source_excerpt(&mut text, code, line);
    }
    text.push_str(if syntax {
        "\nRepair the program and resubmit explicitly."
    } else {
        "\nInspect earlier results before resubmitting the Program; do not repeat completed side effects."
    });
    // Retain the full error once. The structured summary also reaches the model separately.
    const SUMMARY_MESSAGE_BYTES: usize = 2048;
    if diagnostic.failure.message.len() > SUMMARY_MESSAGE_BYTES {
        diagnostic.failure.message =
            pl_output::bounded_text(&diagnostic.failure.message, SUMMARY_MESSAGE_BYTES, 0).text;
        diagnostic
            .failure
            .message
            .push_str("… [error text truncated]");
    }
    (text, Some(diagnostic))
}
