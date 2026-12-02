//! Bounded Lua orchestration. Hosts retain all tool admission and side-effect ownership.
mod forwarding;

use forwarding::Forwarding;
use futures::{StreamExt, stream::FuturesUnordered};
use mlua::{Function, HookTriggers, Lua, LuaSerdeExt, StdLib, Value, VmState};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub const TOOL_RUN_CODE: &str = "run_code";
pub const MAX_CAPTURE_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_MODEL_OUTPUT_BYTES: usize = 32 * 1024;
const COMMAND_EXAMPLE: &str =
    r#"{"code":"return tools.exec_command(args)","args":{"command":"pwd"}}"#;

struct AdmissionPause(Arc<AtomicUsize>);
impl AdmissionPause {
    fn new(admission: &Arc<AtomicUsize>) -> Self {
        admission.fetch_add(1, Ordering::AcqRel);
        Self(admission.clone())
    }
}
impl Drop for AdmissionPause {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

async fn invoke_function(index: usize, function: Function) -> (usize, mlua::Result<Value>) {
    (index, function.call_async::<Value>(()).await)
}

#[pl_agent_tool::tool_args]
#[derive(Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecInput {
    /// Lua 5.4 program. Pass structured inputs in `args` and use `print` or `return` for model output.
    pub code: String,
    /// JSON object exposed as `args` (default {}), `args_json` (raw object text), and
    /// `raw_args.<key>` (raw JSON text of each field).
    #[serde(default)]
    pub args: serde_json::Map<String, serde_json::Value>,
    /// Return a task receipt immediately and let this program continue in the background.
    #[serde(default)]
    pub background: bool,
    /// Positive total execution deadline in milliseconds, including child waits (default 120000).
    /// Expiry cancels the program and its children. Background delivery is automatic;
    /// this is not a foreground wait or yield setting.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Positive UTF-8 model output budget. Default 32768. Full output is retained separately.
    /// A truncation recovery receipt is never cut to fit this budget.
    #[serde(default)]
    pub max_output_bytes: Option<usize>,
}

/// Wire and Lua conversion contract for a nested host tool binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingKind {
    /// Standard JSON-input tool exposed on `tools.<name>(args)` using Lua value <-> JSON conversion.
    JsonValue,
    /// Raw UTF-8 text-input tool exposed on `tools.<name>(text)` returning structured program values.
    Text,
    /// External MCP tool exposed via `mcp.call(name, json_text) -> json_text | nil` with raw UTF-8 JSON strings.
    McpJson,
}

#[derive(Debug, Clone)]
pub struct Binding {
    pub name: String,
    pub parallel: bool,
    pub kind: BindingKind,
}

/// A failed tool can carry its already-observed result without becoming successful.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallFailure {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<serde_json::Value>,
}
impl From<String> for CallFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            output: None,
        }
    }
}
impl From<&str> for CallFailure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// A capability scoped to a single program. The host authorizes and retains every call.
pub trait ToolHost: Send + Sync + 'static {
    fn bindings(&self) -> Vec<Binding>;
    fn call(
        &self,
        name: String,
        arguments: String,
    ) -> impl Future<Output = Result<Option<serde_json::Value>, CallFailure>> + Send;
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecOutput {
    pub output: String,
    pub model_output_bytes: usize,
    pub error: Option<String>,
    /// Number of observed nested calls whose results cover the entire program output.
    #[serde(skip)]
    pub forwarded_nested_count: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum ExecError {
    #[error("{0}")]
    InvalidInput(String),
    #[error("Lua worker failed: {0}")]
    Worker(String),
}

pub fn definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json(TOOL_RUN_CODE, r#"Run a Lua 5.4 Code Mode program with frozen tool bindings. The sandbox omits `io`, `os` and `require`. Use `exec_command` directly for a single shell command; use `run_code` when orchestrating multiple calls, filtering outputs, or running `parallel(...)`. Use bound tools for workspace I/O, including `tools.exec_command` for shell reads when enabled. Select exact IDs with `discover_tools` for the next invocation's call forms and schemas.
Pass structured inputs as JSON `args`. Native tools consume Lua values or text as declared and return program data (`nil` if absent). MCP `mcp.call(name, json_text)` accepts raw UTF-8 JSON via `args_json`, `raw_args.<key>`, or `json.encode`. It returns JSON text from `structuredContent`, including `"null"` for JSON null. Missing structure returns `nil` unless an output schema is declared, which makes it an error. `pcall` errors carry `message` and may carry observed `output` (JSON text for MCP). Use the preloaded `json` global directly (`json.decode`, `json.encode`, `json.null`, `json.array`).
Child calls stay with their original program and wait for terminal results. `parallel` accepts an array of zero-argument functions and preserves result order (`json.null` for `nil`). The host queues the full batch and runs up to four eligible calls at a time. Bindings marked `parallel: false` run serially. Use separate top-level calls for independently managed tasks. Wait on the outer `taskId` and confirm the program has settled before resubmitting child work.
Use child results for filtering and dependent calls in the same program. Only `print` or `return` the selected output. The host delivers permitted explicit media separately. Ordinary resources require their IDs in the preview. A truncated preview identifies the original task for `get_tool_task` paging. Read that task to recover output. Completed calls are never replayed automatically."#,
        pl_agent_tool::typed::input_schema_for::<ExecInput>()).expect("static Lua declaration")
        .with_output_schema(serde_json::json!({"type":"object","properties":{
            "output":{"type":"string"},"error":{"type":["string","null"]}
        },"required":["output","error"],"additionalProperties":false}))
        .expect("static Lua output schema")
}

struct RawArgs {
    whole: String,
    fields: BTreeMap<String, String>,
}

impl RawArgs {
    fn from_wire_json(raw_json: &str) -> Self {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Envelope {
            #[serde(default)]
            args: Option<Box<serde_json::value::RawValue>>,
        }
        let whole = serde_json::from_str::<Envelope>(raw_json)
            .ok()
            .and_then(|env| env.args.map(|raw| raw.get().to_owned()))
            .unwrap_or_else(|| String::from("{}"));
        let fields =
            serde_json::from_str::<BTreeMap<String, Box<serde_json::value::RawValue>>>(&whole)
                .map(|map| {
                    map.into_iter()
                        .map(|(k, v)| (k, v.get().to_owned()))
                        .collect()
                })
                .unwrap_or_default();
        Self { whole, fields }
    }

    fn from_map(args: &serde_json::Map<String, serde_json::Value>) -> Self {
        let whole = serde_json::to_string(args).unwrap_or_else(|_| String::from("{}"));
        let fields = args
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    serde_json::to_string(v).unwrap_or_else(|_| String::from("null")),
                )
            })
            .collect();
        Self { whole, fields }
    }
}

pub async fn execute<H: ToolHost>(
    input: ExecInput,
    host: H,
    cancellation: CancellationToken,
) -> Result<ExecOutput, ExecError> {
    let raw_args = RawArgs::from_map(&input.args);
    execute_with_raw_args(input, raw_args, host, cancellation).await
}

async fn execute_with_raw_args<H: ToolHost>(
    input: ExecInput,
    raw_args: RawArgs,
    host: H,
    cancellation: CancellationToken,
) -> Result<ExecOutput, ExecError> {
    let timeout = input.timeout_ms.unwrap_or(120_000);
    let maximum = input.max_output_bytes.unwrap_or(DEFAULT_MODEL_OUTPUT_BYTES);
    if input.code.trim().is_empty() || timeout == 0 || maximum == 0 {
        return Err(ExecError::InvalidInput(
            "code must be nonblank; timeoutMs and maxOutputBytes must be positive".into(),
        ));
    }
    let deadline = Instant::now()
        .checked_add(Duration::from_millis(timeout))
        .ok_or_else(|| {
            ExecError::InvalidInput("timeoutMs exceeds the system clock range".into())
        })?;
    let guard = cancellation.clone().drop_guard();
    let output = tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| ExecError::Worker(e.to_string()))?;
        runtime.block_on(run(
            input.code,
            input.args,
            raw_args,
            Arc::new(host),
            cancellation,
            deadline,
        ))
    })
    .await
    .map_err(|e| ExecError::Worker(e.to_string()))?;
    guard.disarm();
    output.map(|mut output| {
        output.model_output_bytes = maximum;
        output
    })
}

async fn run<H: ToolHost>(
    code: String,
    args: serde_json::Map<String, serde_json::Value>,
    raw_args: RawArgs,
    host: Arc<H>,
    cancellation: CancellationToken,
    deadline: Instant,
) -> Result<ExecOutput, ExecError> {
    let logs = Arc::new(Mutex::new(Capture::default()));
    let forwarding = Arc::new(Mutex::new(Forwarding::default()));
    let lua = Lua::new_with(
        StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8,
        Default::default(),
    )
    .map_err(|e| ExecError::Worker(e.to_string()))?;
    lua.set_memory_limit(64 * 1024 * 1024)
        .map_err(|e| ExecError::Worker(e.to_string()))?;
    // Yield rather than throwing a catchable hook error: the Rust cancellation boundary owns stop.
    lua.set_global_hook(HookTriggers::new().every_nth_instruction(10_000), |_, _| {
        Ok(VmState::Yield)
    })
    .map_err(|e| ExecError::Worker(e.to_string()))?;
    let result: mlua::Result<usize> = async {
        let globals = lua.globals();
        globals.set("args", lua.to_value(&args)?)?;
        globals.set("args_json", lua.create_string(&raw_args.whole)?)?;
        let raw_table = lua.create_table()?;
        for (key, raw_value) in raw_args.fields {
            raw_table.set(key, lua.create_string(&raw_value)?)?;
        }
        globals.set("raw_args", raw_table)?;
        for name in ["dofile", "loadfile", "load"] { globals.set(name, Value::Nil)?; }
        let tools = lua.create_table()?;
        let mcp_handlers = lua.create_table()?;
        let mut mcp_names = HashSet::new();
        let gate = Arc::new(tokio::sync::RwLock::new(()));
        let permits = Arc::new(tokio::sync::Semaphore::new(4));
        let admission = Arc::new(AtomicUsize::new(0));
        for binding in host.bindings() {
            let host = host.clone();
            let gate = gate.clone();
            let permits = permits.clone();
            let admission = admission.clone();
            let forwarding = forwarding.clone();
            let name = binding.name.clone();
            let kind = binding.kind;
            let is_mcp = kind == BindingKind::McpJson;
            if is_mcp {
                mcp_names.insert(binding.name.clone());
            }
            let callback = lua.create_async_function(move |lua, value: Value| {
                let host = host.clone(); let gate = gate.clone(); let name = name.clone();
                let permits = permits.clone(); let admission = admission.clone();
                let forwarding = forwarding.clone();
                async move {
                    let arguments = match kind {
                        BindingKind::JsonValue => {
                            let value: serde_json::Value = lua.from_value(value)?;
                            serde_json::to_string(&value).map_err(mlua::Error::external)?
                        }
                        BindingKind::Text | BindingKind::McpJson => {
                            let Value::String(text) = value else {
                                let msg = if kind == BindingKind::McpJson {
                                    "mcp.call requires a raw JSON string argument; pass args_json, raw_args.<key>, [=[...]=], or json.encode(...)"
                                } else {
                                    "this tool requires a string argument"
                                };
                                return Err(mlua::Error::RuntimeError(msg.into()));
                            };
                            let raw = text
                                .to_str()
                                .map_err(|_| {
                                    mlua::Error::RuntimeError("argument must be valid UTF-8".into())
                                })?
                                .to_owned();
                            if kind == BindingKind::McpJson {
                                serde_json::from_str::<serde::de::IgnoredAny>(&raw).map_err(
                                    |err| {
                                        mlua::Error::RuntimeError(format!(
                                            "mcp.call requires a valid JSON string argument: {err}"
                                        ))
                                    },
                                )?;
                            }
                            raw
                        }
                    };
                    let _permit = permits.acquire().await.map_err(mlua::Error::external)?;
                    let index = forwarding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).begin();
                    let result = if binding.parallel {
                        let _guard = gate.read().await;
                        if admission.load(Ordering::Acquire) != 0 { Err("parallel batch stopped after an unhandled error".into()) }
                        else { host.call(name, arguments).await }
                    } else {
                        let _guard = gate.write().await;
                        if admission.load(Ordering::Acquire) != 0 { Err("parallel batch stopped after an unhandled error".into()) }
                        else { host.call(name, arguments).await }
                    };
                    match result {
                        Ok(value) => {
                            let (lua_value, original) = match value {
                                Some(value) if kind == BindingKind::McpJson => {
                                    let raw = serde_json::to_string(&value).map_err(mlua::Error::external)?;
                                    (Value::String(lua.create_string(&raw)?), Some(serde_json::Value::String(raw)))
                                }
                                Some(value) => (lua.to_value(&value)?, Some(value)),
                                None => (Value::Nil, None),
                            };
                            if let Some(index) = index {
                                forwarding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).complete(index, original);
                            }
                            Ok((true, lua_value))
                        }
                        Err(error) => {
                            let value = if kind == BindingKind::McpJson {
                                let table = lua.create_table()?;
                                table.set("message", error.message.clone())?;
                                if let Some(output) = error.output {
                                    let raw = serde_json::to_string(&output).map_err(mlua::Error::external)?;
                                    table.set("output", lua.create_string(&raw)?)?;
                                }
                                Value::Table(table)
                            } else {
                                lua.to_value(&error)?
                            };
                            if let Value::Table(table) = &value {
                                let meta = lua.create_table()?;
                                meta.set("__tostring", lua.create_function(|_, table: mlua::Table| {
                                    table.get::<String>("message")
                                })?)?;
                                table.set_metatable(Some(meta))?;
                            }
                            Ok((false, value))
                        }
                    }
                }
            })?;
            if is_mcp {
                mcp_handlers.set(binding.name, callback)?;
            } else {
                let wrap: Function = lua.load("return function(call) return function(args) local ok,value=call(args); if not ok then error(value,0) end; return value end end").eval()?;
                tools.set(binding.name, wrap.call::<Function>(callback)?)?;
            }
        }
        let tools_meta = lua.create_table()?;
        tools_meta.set("__index", lua.create_function(move |_, (_, name): (mlua::Table, String)| -> mlua::Result<Value> {
            if mcp_names.contains(&name) || name.starts_with("mcp__") {
                return Err(mlua::Error::RuntimeError(format!(
                    "tools[{name:?}] is absent: external MCP tools use mcp.call({name:?}, json_text), never tools.*"
                )));
            }
            Err(mlua::Error::RuntimeError(format!("tools[{name:?}] is absent from this program's frozen bindings. Use top-level discover_tools with exact IDs to take available bindings into the next exec.")))
        })?)?;
        tools.set_metatable(Some(tools_meta))?;
        globals.set("tools", tools)?;
        let mcp_wrap: Function = lua.load(
            r#"return function(handlers)
                return function(name, payload)
                    if type(name) ~= "string" then
                        error("mcp.call requires a string tool name", 0)
                    end
                    local fn = rawget(handlers, name)
                    if fn == nil then
                        error(string.format("mcp.call(%q, ...) is absent from this program's frozen bindings. Use top-level discover_tools with exact IDs to take available bindings into the next exec.", name), 0)
                    end
                    if type(payload) ~= "string" then
                        error("mcp.call requires a raw JSON string argument; pass args_json, raw_args.<key>, [=[...]=], or json.encode(...)", 0)
                    end
                    local ok, value = fn(payload)
                    if not ok then error(value, 0) end
                    return value
                end
            end"#,
        ).eval()?;
        let mcp = lua.create_table()?;
        mcp.set("call", mcp_wrap.call::<Function>(mcp_handlers)?)?;
        let mcp_meta = lua.create_table()?;
        mcp_meta.set("__index", lua.create_function(|_, (_, key): (mlua::Table, String)| -> mlua::Result<Value> {
            Err(mlua::Error::RuntimeError(format!(
                "mcp[{key:?}] is not defined. Use mcp.call(name, json_text) for declared external MCP tools."
            )))
        })?)?;
        mcp.set_metatable(Some(mcp_meta))?;
        globals.set("mcp", mcp)?;
        let json = lua.create_table()?;
        json.set("decode", lua.create_function(|lua, text: String| {
            let value: serde_json::Value = serde_json::from_str(&text).map_err(mlua::Error::external)?;
            lua.to_value(&value)
        })?)?;
        json.set("encode", lua.create_function(|lua, value: Value| {
            let value: serde_json::Value = lua.from_value(value)?;
            serde_json::to_string(&value).map_err(mlua::Error::external)
        })?)?;
        json.set("null", lua.null())?;
        json.set("array", lua.create_function(|lua, table: mlua::Table| { table.set_metatable(Some(lua.array_metatable()))?; Ok(table) })?)?;
        globals.set("json", json)?;
        globals.set("parallel", lua.create_async_function(move |lua, functions: Vec<Function>| {
            let admission = admission.clone();
            async move {
            let mut values = vec![None; functions.len()];
            let mut queued = functions.into_iter().enumerate();
            let mut running = FuturesUnordered::new();
            for (index, function) in queued.by_ref().take(4) { running.push(invoke_function(index, function)); }
            let mut failure = None;
            let mut pause = None;
            while let Some((index, result)) = running.next().await {
                match result {
                    Ok(value) => values[index] = Some(value),
                    Err(error) if failure.is_none() => {
                        pause = Some(AdmissionPause::new(&admission));
                        failure = Some(error);
                    }
                    Err(_) => {},
                }
                if failure.is_none() && let Some((index, function)) = queued.next() { running.push(invoke_function(index, function)); }
            }
            drop(pause);
            if let Some(error) = failure { return Err(error); }
            let table = lua.create_table()?;
            table.set_metatable(Some(lua.array_metatable()))?;
            for (i, value) in values.into_iter().enumerate() {
                let value = value.expect("all functions completed without failure");
                table.set(i + 1, if value.is_nil() { lua.null() } else { value })?;
            }
            Ok(table)
        }})?)?;
        let print_logs = logs.clone();
        globals.set("print", lua.create_function(move |lua, values: mlua::MultiValue| {
            let tostring: Function = lua.globals().get("tostring")?;
            let mut line = String::new();
            for value in values {
                if !line.is_empty() { line.push('\t'); }
                if matches!(value, Value::Table(_)) || value == lua.null() {
                    let value: serde_json::Value = lua.from_value(value)?;
                    line.push_str(&serde_json::to_string(&value).map_err(mlua::Error::external)?);
                } else { line.push_str(&tostring.call::<String>(value)?); }
            }
            line.push('\n');
            append(&print_logs, &line)
        })?)?;
        let evaluation = lua.load(&code).set_name(TOOL_RUN_CODE).set_mode(mlua::chunk::ChunkMode::Text).eval_async::<Value>();
        tokio::pin!(evaluation);
        let value = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(mlua::Error::external("Lua execution cancelled")),
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => return Err(mlua::Error::external("Lua execution timed out")),
            value = &mut evaluation => value?,
        };
        let value: Option<serde_json::Value> = if value.is_nil() {
            None
        } else {
            Some(lua.from_value(value)?)
        };
        let forwarded_nested_count = if logs.lock().unwrap_or_else(std::sync::PoisonError::into_inner).text.is_empty() {
            forwarding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).count(value.as_ref())
        } else {
            0
        };
        if let Some(value) = value {
            let text = match value { serde_json::Value::String(text) => text, value => serde_json::to_string(&value).map_err(mlua::Error::external)? };
            append(&logs, &text)?;
        }
        Ok(forwarded_nested_count)
    }.await;
    Ok(ExecOutput {
        output: logs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .text
            .clone(),
        model_output_bytes: DEFAULT_MODEL_OUTPUT_BYTES,
        forwarded_nested_count: result.as_ref().copied().unwrap_or_default(),
        error: result.err().map(|error| diagnostic(&code, error)),
    })
}

fn diagnostic(code: &str, error: mlua::Error) -> String {
    let mlua::Error::SyntaxError { message, .. } = &error else {
        return error.to_string();
    };
    let mut text = format!(
        "{error}\nLua parsing failed before any tool started. No child calls or side effects ran.\nRepair the Lua syntax locally, preserving the original args and intended tool sequence, then resubmit explicitly."
    );
    // Read only the location emitted by our named Lua chunk, not Lua source tokens.
    // MLua exposes the native parser message, without a separate line/column field.
    let chunk_prefix = format!("[string \"{TOOL_RUN_CODE}\"]:");
    if let Some((line, detail)) = message
        .strip_prefix(&chunk_prefix)
        .and_then(|message| message.split_once(':'))
        .and_then(|(line, detail)| line.parse::<usize>().ok().map(|line| (line, detail)))
        .filter(|(line, _)| *line > 0)
    {
        let detail = detail.trim();
        if detail == "function arguments expected near '.'"
            || detail == "'}' expected near ':'"
            || detail.starts_with("<name> expected near")
        {
            // This is conditional guidance, not a claim that every colon is a bad field.
            text.push_str(
                "\nIf this is a result table, Lua fields use key=value: write stderr=r.stderr, not stderr:r.stderr. Keep valid obj:method(...) calls and colons inside strings unchanged."
            );
        }
        text.push_str("\nSource excerpt (quoted data, numbered; long lines keep head/tail):");
        let start = line.saturating_sub(1).max(1);
        for (index, source) in code.split('\n').enumerate().skip(start - 1).take(3) {
            let excerpt =
                pl_output::OutputExcerpt::from_parts(source.as_bytes().to_vec(), Vec::new(), 0)
                    .project(256);
            let quoted =
                serde_json::to_string(&excerpt.content).expect("source text encodes as JSON");
            text.push_str(&format!("\n{} | {quoted}", index + 1));
        }
    }
    text.push_str(&format!(
        "\nTo avoid Lua table syntax errors, pass structured tool arguments in the JSON args object instead of hand-building nested Lua tables in code:\n- Any single tool: {{\"code\":\"return tools.<name>(args)\",\"args\":{{...}}}}\n- Shell command: {COMMAND_EXAMPLE}"
    ));
    text
}

#[derive(Default)]
struct Capture {
    text: String,
    encoded_bytes: usize,
}

fn append(logs: &Mutex<Capture>, text: &str) -> mlua::Result<()> {
    let mut logs = logs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Account JSON escaping in the retained receipt. The owner independently accounts
    // the complete delivery against its existing reliable-output quota.
    let cost = text
        .bytes()
        .map(|byte| match byte {
            b'"' | b'\\' => 4,
            b'\n' | b'\r' | b'\t' | 8 | 12 => 3,
            0..=31 => 7,
            _ => 1,
        })
        .sum::<usize>();
    let limit = MAX_CAPTURE_BYTES;
    if logs.encoded_bytes.saturating_add(cost) > limit {
        return Err(mlua::Error::external("Lua output capture limit exceeded"));
    }
    logs.encoded_bytes += cost;
    logs.text.push_str(text);
    Ok(())
}

/// Invocation-scoped capabilities; the independent author does not retain host resources.
pub struct ExecContext<H> {
    pub host: H,
    pub cancellation: CancellationToken,
}
/// Independent consumer-side Lua tool, also usable without Anywork.
pub struct ExecTool<H> {
    definition: pl_agent_tool::ToolDefinition,
    host: std::marker::PhantomData<fn() -> H>,
}
impl<H> ExecTool<H> {
    pub fn new(definition: pl_agent_tool::ToolDefinition) -> Self {
        Self {
            definition,
            host: std::marker::PhantomData,
        }
    }
}
impl<H: ToolHost> pl_agent_tool::Tool for ExecTool<H> {
    type Input = String;
    type Context = ExecContext<H>;
    type Output = ExecOutput;
    type Error = ExecError;
    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        input: String,
        context: ExecContext<H>,
    ) -> Result<ExecOutput, ExecError> {
        let raw_args = RawArgs::from_wire_json(&input);
        let input = pl_agent_tool::typed::decode_json(&input)
            .map_err(|error| ExecError::InvalidInput(error.to_string()))?;
        execute_with_raw_args(input, raw_args, context.host, context.cancellation).await
    }
}
