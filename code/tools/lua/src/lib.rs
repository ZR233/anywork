//! Bounded Lua orchestration. Hosts retain all tool admission and side-effect ownership.
mod forwarding;
mod input;
mod process;
#[cfg(test)]
mod tests;

pub use input::{DEFAULT_WAKE_INTERVAL_MS, ExecInput, ValidatedRunCodeInput};
pub use process::{ProcessCall, ProcessError, ProcessOutput, ReadEncoding};

use forwarding::Forwarding;
use futures::{StreamExt, stream::FuturesUnordered};
use mlua::{Function, HookTriggers, Lua, LuaSerdeExt, StdLib, Value, VmState};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    future::{Future, poll_fn},
    ops::Range,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub const TOOL_RUN_CODE: &str = "run_code";
pub const MAX_CAPTURE_BYTES: usize = 16 * 1024 * 1024;
pub const DEFAULT_MODEL_OUTPUT_BYTES: usize = 32 * 1024;
const MAX_LIVE_PREVIEW_BYTES: usize = 4096;
const COMMAND_EXAMPLE: &str =
    r#"{"code":"return proc.wait(tools.exec(args))","args":{"command":"pwd"}}"#;
const HOOK_INSTRUCTIONS: u32 = 10_000;
const MAX_INSTRUCTION_HOOKS: usize = 10_000;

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
#[derive(Debug, Clone, Serialize)]
pub struct CallFailure {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<serde_json::Value>,
}
impl From<String> for CallFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            code: None,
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

    /// Optionally observes the latest bounded tail of accepted prints while Lua is running.
    ///
    /// Use a channel initialized with empty text and copy the shared value out of the receiver
    /// before awaiting. Publication never waits for the host to deliver a preview.
    fn output_preview(&self) -> Option<watch::Sender<Arc<str>>> {
        None
    }

    /// The host authorizes the process operation against the current Thread.
    /// Dropping the returned future stops observation without terminating the process.
    fn process(
        &self,
        _call: ProcessCall,
    ) -> impl Future<Output = Result<ProcessOutput<'_>, ProcessError>> + Send {
        std::future::ready(Err(ProcessError::new(
            "not_available",
            "managed processes are unavailable in this host",
        )))
    }
}

fn lua_error_value(lua: &Lua, error: &impl Serialize) -> mlua::Result<Value> {
    let value = lua.to_value(error)?;
    if let Value::Table(table) = &value {
        set_error_metatable(lua, table)?;
    }
    Ok(value)
}

/// Convert JSON values without routing numbers through serde_json's arbitrary-precision
/// private map representation.
pub(crate) fn json_to_lua(lua: &Lua, value: &serde_json::Value) -> mlua::Result<Value> {
    match value {
        serde_json::Value::Null => Ok(lua.null()),
        serde_json::Value::Bool(value) => Ok(Value::Boolean(*value)),
        serde_json::Value::String(value) => Ok(Value::String(lua.create_string(value)?)),
        serde_json::Value::Number(value) => {
            if let Some(value) = value.as_i64() {
                Ok(Value::Integer(value))
            } else if let Some(value) = value.as_u64().filter(|value| *value <= i64::MAX as u64) {
                Ok(Value::Integer(value as i64))
            } else if let Some(value) = value.as_f64() {
                Ok(Value::Number(value))
            } else {
                Err(mlua::Error::external(
                    "JSON number is outside Lua's numeric range",
                ))
            }
        }
        serde_json::Value::Array(values) => {
            let table = lua.create_table_with_capacity(values.len(), 0)?;
            table.set_metatable(Some(lua.array_metatable()))?;
            for (index, value) in values.iter().enumerate() {
                table.raw_set(index + 1, json_to_lua(lua, value)?)?;
            }
            Ok(Value::Table(table))
        }
        serde_json::Value::Object(values) => {
            let table = lua.create_table_with_capacity(0, values.len())?;
            for (key, value) in values {
                table.raw_set(key.as_str(), json_to_lua(lua, value)?)?;
            }
            Ok(Value::Table(table))
        }
    }
}

fn set_error_metatable(lua: &Lua, table: &mlua::Table) -> mlua::Result<()> {
    let meta = lua.create_table()?;
    meta.set(
        "__tostring",
        lua.create_function(|_, table: mlua::Table| table.get::<String>("message"))?,
    )?;
    table.set_metatable(Some(meta))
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

fn input_schema() -> serde_json::Value {
    let mut schema = pl_agent_tool::typed::input_schema_for::<ExecInput>();
    let properties = &mut schema["properties"];
    let wake = &mut properties["wakeIntervalMs"];
    wake["not"] = serde_json::json!({"const":0});
    wake["default"] = serde_json::json!(DEFAULT_WAKE_INTERVAL_MS);
    properties["maxOutputBytes"]["default"] = serde_json::json!(DEFAULT_MODEL_OUTPUT_BYTES);
    properties["timeoutMs"]
        .as_object_mut()
        .expect("timeout has an object schema")
        .remove("default");
    schema
}

/// Native submission declaration. The Thread Owner returns its receipt before running the worker.
pub fn run_code_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::text(TOOL_RUN_CODE, r#"Submit one Lua 5.4 script without Markdown fences. Use self-contained local values and Lua tables with key=value. Use authorized tools for file and shell operations; the Lua VM has no io or os library. A long string's closing delimiter must be absent from its contents (for text containing ]=], use [==[...]==]). Decode a long JSON string with json.decode for deeply nested inputs. Lua string.format('%q', value) quotes Lua literals. For shell data with special characters, follow the shell quoting rules in exec or send bytes over stdin.
Use the exact Lua call returned by discover_tools. The host already provides the tools, proc, json and mcp globals. Use them directly without require. Native bindings use tools. External MCP bindings use mcp.call(name, json_text), with json.encode for dynamic inputs and json.decode to read a non-nil result. Call discover_tools and task at the top level, outside Lua.
For a command: local r = proc.wait(tools.exec{command="pwd"}); assert(r.code == 0, r.stderr); return r.stdout. tools.exec returns a PID. proc.wait returns the process result table, including code, stdout and stderr. Other business tools such as apply_patch return their own results directly.
For parallel commands: local results = parallel({function() return proc.wait(tools.exec{command="cat a.txt"}) end, function() return proc.wait(tools.exec{command="cat b.txt"}) end}). Use results[1].stdout and results[2].stdout in the original order. Use print or return for selected output; pcall can catch errors and expose observed output.
For stdin, start the process with tools.exec{command=..., interactive=true}, then use proc.write(pid,0,data) and check writtenBytes. Call proc.close(pid,0) to send EOF before proc.wait(pid).
proc.ps({pid?,domain?}?), proc.wait(pid,{domain?,timeoutMs?}?), proc.kill(pid,{domain?}?), proc.read(pid,fd,{domain?,cursor?,limit?,encoding?}?), proc.write(pid,0,data,{domain?}?), proc.close(pid,0,{domain?}?). Read fd 1 for stdout or 2 for stderr. Process PIDs retain their original domain. sleep(ms) takes a positive integer.
Submit each interactive plan confirmation or user question in its own run_code call. While it awaits the answer, the host pauses this Program’s deadline and periodic wakeups. The answer resumes the same Lua script.
The receipt identifies an asynchronous Program. The terminal result is delivered automatically; use top-level task to read a retained Program result by its receipt ID. To change defaults, add leading directives: --! wake_ms=300000 (-1 disables intermediate wakeups), --! timeout_ms=600000 (optional deadline), --! max_output_bytes=32768."#).expect("static Lua declaration")
        .with_output_schema(serde_json::json!({"type":"object","properties":{
            "id":{"type":"string"},"status":{"enum":["queued","running"]}
        },"required":["id","status"],"additionalProperties":false}))
        .expect("static Lua receipt schema")
}

/// Declaration for the standalone worker's terminal result.
pub fn definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json(
        TOOL_RUN_CODE,
        "Execute Lua 5.4 using the supplied host capabilities and return the worker's result.",
        input_schema(),
    )
    .expect("static Lua declaration")
    .with_output_schema(serde_json::json!({"type":"object","properties":{
        "output":{"type":"string"},"error":{"type":["string","null"]},
        "modelOutputBytes":{"type":"integer","minimum":1}
    },"required":["output","error","modelOutputBytes"],"additionalProperties":false}))
    .expect("static Lua worker result schema")
}

pub async fn execute<H: ToolHost>(
    input: ExecInput,
    host: H,
    cancellation: CancellationToken,
) -> Result<ExecOutput, ExecError> {
    execute_standalone(input.try_into()?, host, cancellation).await
}

async fn execute_standalone<H: ToolHost>(
    input: ValidatedRunCodeInput,
    host: H,
    cancellation: CancellationToken,
) -> Result<ExecOutput, ExecError> {
    let deadline = input
        .timeout()
        .map(|timeout| {
            Instant::now().checked_add(timeout).ok_or_else(|| {
                ExecError::InvalidInput("timeoutMs exceeds the system clock range".into())
            })
        })
        .transpose()?;
    execute_with_deadline(input, host, cancellation, deadline).await
}

/// Executes an admitted program whose owner enforces its registered deadline via cancellation.
pub async fn execute_admitted<H: ToolHost>(
    input: ValidatedRunCodeInput,
    host: H,
    cancellation: CancellationToken,
) -> Result<ExecOutput, ExecError> {
    execute_with_deadline(input, host, cancellation, None).await
}

async fn execute_with_deadline<H: ToolHost>(
    input: ValidatedRunCodeInput,
    host: H,
    cancellation: CancellationToken,
    deadline: Option<Instant>,
) -> Result<ExecOutput, ExecError> {
    let maximum = input.max_output_bytes;
    let cancellation = cancellation.child_token();
    let guard = cancellation.clone().drop_guard();
    let output = tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| ExecError::Worker(e.to_string()))?;
        runtime.block_on(run(input, Arc::new(host), cancellation, deadline))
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
    input: ValidatedRunCodeInput,
    host: Arc<H>,
    cancellation: CancellationToken,
    deadline: Option<Instant>,
) -> Result<ExecOutput, ExecError> {
    let ValidatedRunCodeInput {
        code,
        worker_args,
        max_output_bytes,
        ..
    } = input;
    let structured_worker_input = worker_args.is_some();
    let logs = Arc::new(Mutex::new(Capture::default()));
    let forwarding = Arc::new(Mutex::new(Forwarding::default()));
    let lua = Lua::new_with(
        StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8,
        Default::default(),
    )
    .map_err(|e| ExecError::Worker(e.to_string()))?;
    lua.set_memory_limit(64 * 1024 * 1024)
        .map_err(|e| ExecError::Worker(e.to_string()))?;
    let instruction_budget_exhausted = CancellationToken::new();
    let hook_exhausted = instruction_budget_exhausted.clone();
    let hook_count = AtomicUsize::new(0);
    // A budget exhausted inside Lua cannot be reset by pcall.
    lua.set_global_hook(
        HookTriggers::new().every_nth_instruction(HOOK_INSTRUCTIONS),
        move |_, _| {
            if hook_count.fetch_add(1, Ordering::Relaxed) + 1 >= MAX_INSTRUCTION_HOOKS {
                hook_exhausted.cancel();
            }
            Ok(VmState::Yield)
        },
    )
    .map_err(|e| ExecError::Worker(e.to_string()))?;
    let result: mlua::Result<usize> = async {
        let globals = lua.globals();
        if let Some(args) = worker_args {
            globals.set(
                "args",
                json_to_lua(&lua, &serde_json::Value::Object(args.value.clone()))?,
            )?;
            globals.set("args_json", lua.create_string(&args.raw.whole)?)?;
            let raw_table = lua.create_table()?;
            for (key, raw_value) in args.raw.fields {
                raw_table.set(key, lua.create_string(&raw_value)?)?;
            }
            globals.set("raw_args", raw_table)?;
        }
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
                                    "mcp.call requires a raw JSON string argument; pass [=[...]=] or json.encode(...)"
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
                                Some(value) => (json_to_lua(&lua, &value)?, Some(value)),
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
                                table.set("code", error.code)?;
                                if let Some(output) = error.output {
                                    let raw = serde_json::to_string(&output).map_err(mlua::Error::external)?;
                                    table.set("output", lua.create_string(&raw)?)?;
                                }
                                set_error_metatable(&lua, &table)?;
                                Value::Table(table)
                            } else {
                                lua_error_value(&lua, &error)?
                            };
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
            Err(mlua::Error::RuntimeError(format!("tools[{name:?}] is absent from this program's frozen bindings. Use discover_tools to inspect available calls.")))
        })?)?;
        tools.set_metatable(Some(tools_meta))?;
        globals.set("tools", tools.clone())?;
        let handoffs = Arc::new(tokio::sync::RwLock::new(()));
        let running = Arc::new(tokio::sync::RwLock::new(true));
        process::install(&lua, host.clone(), handoffs.clone(), running.clone(), cancellation.clone())?;
        globals.set("sleep", lua.create_async_function(|_, mut args: mlua::MultiValue| async move {
            if args.len() != 1 {
                return Err(mlua::Error::external("sleep requires one millisecond argument"));
            }
            let value = args.pop_front().expect("sleep received exactly one argument");
            let duration = process::positive_duration("sleep(ms)", value).map_err(mlua::Error::external)?;
            tokio::time::sleep(duration).await;
            Ok(())
        })?)?;
        let mcp_wrap: Function = lua.load(
            r#"return function(handlers, native)
                return function(name, payload)
                    if type(name) ~= "string" then
                        error("mcp.call requires a string tool name", 0)
                    end
                    local fn = rawget(handlers, name)
                    if fn == nil then
                        if type(rawget(native, name)) == "function" then
                            error(string.format("%q is a Native tool. Call tools[%q] with the argument described by discover_tools.", name, name), 0)
                        end
                        error(string.format("mcp.call(%q, ...) is absent from this program's frozen bindings. Use discover_tools to inspect available calls.", name), 0)
                    end
                    if type(payload) ~= "string" then
                        error("mcp.call requires a raw JSON string argument; pass [=[...]=] or json.encode(...)", 0)
                    end
                    local ok, value = fn(payload)
                    if not ok then error(value, 0) end
                    return value
                end
            end"#,
        ).eval()?;
        let mcp = lua.create_table()?;
        mcp.set("call", mcp_wrap.call::<Function>((mcp_handlers, tools))?)?;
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
            json_to_lua(lua, &value)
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
        let preview = host.output_preview();
        let preview_bytes = max_output_bytes.min(MAX_LIVE_PREVIEW_BYTES);
        let mut observed = 0..0;
        let timeout = async {
            if let Some(deadline) = deadline {
                tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        let stopped = async {
            let reason = tokio::select! {
                biased;
                _ = cancellation.cancelled() => "Lua execution cancelled",
                _ = timeout => "Lua execution timed out",
                _ = instruction_budget_exhausted.cancelled() => "Lua instruction budget exhausted",
            };
            mlua::Error::external(reason)
        };
        let result = {
            let next_poll = running.write();
            tokio::pin!(next_poll);
            let evaluate = poll_fn(|cx| {
                // Explicit close, GC and all coroutine resumes run inside this poll.
                // A sealed writer holds a read guard until the replacement is confirmed.
                let mut alive = std::task::ready!(next_poll.as_mut().poll(cx));
                let result = evaluation.as_mut().poll(cx);
                *alive = result.is_pending();
                drop(alive);
                next_poll.set(running.write());
                if result.is_pending() && let Some(preview) = &preview && !preview.is_closed() {
                    publish_preview(&logs, preview, preview_bytes, &mut observed);
                }
                result
            });
            tokio::select! {
                biased;
                error = stopped => Err(error),
                value = evaluate => Ok(value),
            }
        };
        let value = match result {
            Ok(value) => value?,
            Err(error) => {
                // The VM poll permit is no longer queued. An already accepted
                // wait can seal and finish without executing another Lua instruction.
                let _settled = handoffs.write().await;
                return Err(error);
            }
        };
        if instruction_budget_exhausted.is_cancelled() {
            return Err(mlua::Error::external("Lua instruction budget exhausted"));
        }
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
        error: result
            .err()
            .map(|error| diagnostic(&code, error, structured_worker_input)),
    })
}

fn diagnostic(code: &str, error: mlua::Error, structured_worker_input: bool) -> String {
    let mlua::Error::SyntaxError { message, .. } = &error else {
        if let mlua::Error::RuntimeError(message) = &error
            && let Some((_, detail)) = message
                .lines()
                .next()
                .and_then(|line| line.strip_prefix("[string \"run_code\"]:"))
                .and_then(|line| line.split_once(": "))
        {
            let guidance = match detail {
                "attempt to call a nil value (global 'task')" => "Call task as a top-level tool.",
                "attempt to call a nil value (global 'discover_tools')" => {
                    "Call discover_tools as a top-level tool."
                }
                "attempt to index a nil value (global 'io')"
                | "attempt to index a nil value (global 'os')" => {
                    "The Lua VM provides no io or os library. Use an authorized file tool or proc.wait(tools.exec{command=...}) to access your workspace."
                }
                "attempt to call a nil value (global 'require')" => {
                    "Remove require and use the preloaded tools, proc, json or mcp global directly. Call discover_tools at the top level if you need the exact call signature."
                }
                _ => return error.to_string(),
            };
            return format!(
                "{error}\n{guidance} Inspect earlier results before resubmitting the Program."
            );
        }
        return error.to_string();
    };
    let mut text = format!(
        "{error}\nLua parsing failed before any tool started. No child calls or side effects ran.\nRepair the Lua syntax locally, preserving the intended tool calls and data, then resubmit explicitly."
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
        if detail.starts_with("'}' expected near") {
            text.push_str("\nCheck the innermost Lua table before the reported token for a missing }. For example: tools.example({options = {enabled = true}}).");
        }
        if detail.starts_with("unfinished long string") {
            text.push_str("\nCheck that the Lua long string ends with the same number of = signs as it opens.");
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
    if structured_worker_input {
        text.push_str(&format!(
            "\nTo avoid Lua table syntax errors, pass structured tool arguments in the JSON args object instead of hand-building nested Lua tables in code:\n- Any single tool: {{\"code\":\"return tools.<name>(args)\",\"args\":{{...}}}}\n- Shell command: {COMMAND_EXAMPLE}"
        ));
    } else {
        text.push_str(
            "\nResubmit the corrected Lua source. For deeply nested data, use json.decode with a Lua long string, for example: local values = json.decode([=[{\"n\":1}]=]). Use a closing delimiter absent from the embedded text.",
        );
    }
    text
}

#[derive(Default)]
struct Capture {
    text: String,
    encoded_bytes: usize,
}

fn publish_preview(
    logs: &Mutex<Capture>,
    preview: &watch::Sender<Arc<str>>,
    maximum: usize,
    observed: &mut Range<usize>,
) {
    let capture = logs
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let text = &capture.text;
    if text.len() == observed.end {
        return;
    }
    if text.len() - observed.start > maximum {
        // Leave room for appends after rollover instead of replacing the window on every print.
        let keep = if observed.end == 0 {
            maximum
        } else {
            maximum.div_ceil(2)
        };
        observed.start = text.ceil_char_boundary(text.len() - keep);
    }
    observed.end = text.len();
    let tail = &text[observed.clone()];
    preview.send_if_modified(|previous| {
        if tail == previous.as_ref() {
            return false;
        }
        *previous = Arc::from(tail);
        true
    });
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
        let input = ValidatedRunCodeInput::parse(&input)?;
        execute_standalone(input, context.host, context.cancellation).await
    }
}
