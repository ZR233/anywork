//! Bounded Lua orchestration. Hosts retain all tool admission and side-effect ownership.
mod diagnostic;
mod forwarding;
mod input;
mod process;
#[cfg(test)]
mod tests;

pub use diagnostic::ProgramDiagnostic;
pub use input::{ExecInput, ValidatedRunCodeInput, WakeDirective};
pub use process::{ProcessCall, ProcessError, ProcessOutput, ReadEncoding};

use forwarding::Forwarding;
use futures::{StreamExt, stream::FuturesUnordered};
use input::{InputSource, RAW_ARGUMENT_EXAMPLE};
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

#[derive(Debug, thiserror::Error)]
enum ExecutionStop {
    #[error("Lua execution cancelled")]
    Cancelled,
    #[error("Lua execution timed out")]
    Deadline,
    #[error("Lua instruction budget exhausted")]
    InstructionBudget,
}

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

fn result_array(lua: &Lua, values: impl IntoIterator<Item = Value>) -> mlua::Result<mlua::Table> {
    let array = lua.create_sequence_from(
        values
            .into_iter()
            .map(|value| if value.is_nil() { lua.null() } else { value }),
    )?;
    array.set_metatable(Some(lua.array_metatable()))?;
    Ok(array)
}

async fn invoke_function(
    lua: &Lua,
    protected: Function,
    index: usize,
    function: Function,
) -> (usize, mlua::Result<Value>) {
    (index, diagnostic::invoke(lua, &protected, function).await)
}

pub use pl_agent_tool::BindingKind;

#[derive(Debug, Clone)]
pub struct Binding {
    pub name: String,
    pub parallel: bool,
    pub kind: BindingKind,
}

/// A failed tool can carry its already-observed result without becoming successful.
#[derive(Debug, Clone, Serialize)]
pub struct CallFailure {
    #[serde(flatten)]
    pub diagnostic: pl_agent_tool::ToolDiagnostic,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<serde_json::Value>,
}
impl From<String> for CallFailure {
    fn from(message: String) -> Self {
        Self {
            diagnostic: pl_agent_tool::ToolDiagnostic::new("execution_failed", message),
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

    /// Request original MCP text blocks without changing structured result semantics.
    fn call_mcp_text(
        &self,
        _name: String,
        _arguments: String,
    ) -> impl Future<Output = Result<Option<serde_json::Value>, CallFailure>> + Send {
        std::future::ready(Err("MCP text output is unavailable on this host".into()))
    }

    /// Publishes accepted print output without waiting for a host observer.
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

fn lua_to_json(value: Value, raw: bool) -> mlua::Result<serde_json::Value> {
    pl_agent_tool::typed::decode_with_path(mlua::serde::Deserializer::new(value))
        .map_err(|(path, source)| diagnostic::json_conversion_error(path, source, raw))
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<ProgramDiagnostic>,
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
    wake["default"] = serde_json::json!(-1);
    properties["maxOutputBytes"]["default"] = serde_json::json!(DEFAULT_MODEL_OUTPUT_BYTES);
    properties["timeoutMs"]
        .as_object_mut()
        .expect("timeout has an object schema")
        .remove("default");
    schema
}

/// Renders the canonical `run_code` description for a specific top-level tool surface
/// (e.g., Native `api`/`task` or ACP `anywork_api`/`anywork_task`).
pub fn run_code_description_for_entry(discover_tool: &str, task_tool: &str) -> String {
    const SUMMARY: &str = pl_agent_tool::checked_tool_description(
        "Run one Lua program that can call authorized tools.",
    );
    let discovery = if discover_tool == "api" {
        "Use known Lua calls directly. Call api outside the program for missing parameters or an unknown or changed interface.".to_owned()
    } else {
        format!(
            "Call {discover_tool} directly, outside the program. Copy the Lua call and argument shape it returns."
        )
    };
    format!(
        r#"{SUMMARY}

{discovery} Call {task_tool} directly, outside the program. Submit source without Markdown fences. Use plain Lua for tables, simple text and ordinary tool calls; tools marked awaited return their results directly (Lua has no await keyword). Add --! args=raw only when the program reads a named raw text block.

For a shell process, pass the PID from tools.exec to proc.wait:
```lua
return proc.wait(tools.exec{{command="ls -la"}})
```

For scripts, multiline commands or escapes, put the entire shell command in args.cmd. Embedded ]] ends a Lua [[...]] string early. Keep shell redirection and heredocs inside the raw block. Gate dependent steps with && or || exit $? in POSIX shells. A later success can mask a failed edit.
```lua
{RAW_ARGUMENT_EXAMPLE}
```

Named raw arguments: enable with --! args=raw in the leading directives. After the Lua code, place --! arg NAME on its own line at column 1, followed by raw text. Access the text as args.NAME without Lua quoting or escaping. Names must be distinct ASCII Lua identifiers, not keywords; do not add trailing spaces. A separator consumes the preceding line break; add a blank line if that argument must end with a newline. The last argument extends to EOF. In argument text, add one backslash before a literal --! arg separator line (or before its existing leading backslashes). Arguments are strings; use json.encode/decode for dynamic JSON.

The host provides tools, proc, json and mcp without require. Use mcp.call(name, json_text) for external MCP bindings, with json.encode for dynamic inputs and json.decode to read a non-nil structured result. Use mcp.call(name, json_text, "text") for the original text blocks joined with newlines (nil when absent). Images are retained in both modes.
Use authorized tools for file and shell operations; the Lua VM has no io or os library. tools.exec returns a PID. With proc.wait and proc.ps, check status first: code is available on normal exit and signal when a terminating signal was observed. Absent optional fields are Lua nil; explicit JSON null (such as from json.decode or external tools) is the truthy userdata json.null, so check v == nil or v == json.null instead of relying only on `if not v` when JSON null is possible. A proc.wait observation timeout returns timedOut=true and does not stop the process.
For parallel commands: local results = parallel({{function() return proc.wait(tools.exec{{command="cat a.txt"}}) end, function() return proc.wait(tools.exec{{command="cat b.txt"}}) end}}). Use results[1].stdout and results[2].stdout in the original order. Select the last 500 bytes with string.sub(r.stdout, -500) on ASCII output. Lua has no Python slice syntax. Use print or return for selected output. Multiple return values form an array with nil slots preserved as null. pcall can catch errors and expose observed output.
For stdin, start the process with tools.exec{{command=..., interactive=true}}, then use proc.write(pid,0,data) and check writtenBytes. Call proc.close(pid,0) to send EOF before proc.wait(pid).
Use proc.ps() or tools.list_commands{{}} to find commands opened by this agent, including their pid, original command, resolved cwd, interactive flag, and status. Both accept filters pid, domain, and activeOnly. proc.ps returns an array unless pid is supplied, then it returns one command.
Pass the returned pid to proc.wait(pid,{{domain?,timeoutMs?}}?), proc.kill(pid,{{domain?}}?), proc.read(pid,fd,{{domain?,cursor?,limit?,encoding?}}?), proc.write(pid,0,data,{{domain?}}?), or proc.close(pid,0,{{domain?}}?). Read fd 1 for stdout or 2 for stderr. Process PIDs retain their original domain. sleep(ms) takes a positive integer.
Submit each interactive plan confirmation or user question in its own run_code call. While it awaits the answer, the host pauses this Program’s deadline and periodic wakeups. The answer resumes the same Lua script.
A run_code receipt identifies a program. Never pass its task ID to proc.wait. Reuse the task_completed result or read missing output with top-level {task_tool}. Native and ACP normally send one task_tick after 30s without a nested tool finishing. A single timed proc.wait with no other active tools defers this default reminder. Tool completion resets the timer, output does not. First-line overrides: --! wake_ms=-1 for completion only, --! idle_ms=300000 for idle, --! wake_ms=300000 for periodic checks. Reminders never cancel work. Other directives: --! timeout_ms=600000 (execution deadline), --! max_output_bytes=32768."#
    )
}

/// Native submission declaration. The Thread Owner returns its receipt before running the worker.
pub fn run_code_definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::text(
        TOOL_RUN_CODE,
        format!("{}\n\nThe receipt identifies an asynchronous Program; its terminal result is delivered automatically.", run_code_description_for_entry("api", "task")),
    )
    .expect("static Lua declaration")
    .with_output_schema(serde_json::json!({"type":"object","properties":{
            "id":{"type":"string"},"status":{"enum":["queued","running"]}
        },"required":["id","status"],"additionalProperties":false}))
    .expect("static Lua receipt schema")
}

/// Declaration for the standalone worker's terminal result.
pub fn definition() -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json(
        TOOL_RUN_CODE,
        const { pl_agent_tool::checked_tool_description("Execute Lua 5.4 using the supplied host capabilities and return the worker's result.") },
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
        source,
        max_output_bytes,
        ..
    } = input;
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
    let hook_cancellation = cancellation.clone();
    let hook_count = AtomicUsize::new(0);
    lua.set_global_hook(
        HookTriggers::new().every_nth_instruction(HOOK_INSTRUCTIONS),
        move |_, _| {
            let exhausted = hook_count.fetch_add(1, Ordering::Relaxed) + 1 >= MAX_INSTRUCTION_HOOKS;
            if exhausted {
                hook_exhausted.cancel();
            }
            // A hook yield can interrupt the resumption of an async callback.
            // Hand control to the outer stop handler only when a limit is reached.
            let stopped = exhausted
                || hook_cancellation.is_cancelled()
                || deadline.is_some_and(|deadline| Instant::now() >= deadline);
            Ok(if stopped {
                VmState::Yield
            } else {
                VmState::Continue
            })
        },
    )
    .map_err(|e| ExecError::Worker(e.to_string()))?;
    let raw = matches!(&source, InputSource::RawText(Some(_)));
    let result: mlua::Result<usize> = async {
        let protected = diagnostic::protector(&lua, raw)?;
        let globals = lua.globals();
        match &source {
            InputSource::RawText(Some(args)) => {
                let table = lua.create_table_with_capacity(0, args.len())?;
                for (name, text) in args {
                    table.raw_set(name.as_str(), lua.create_string(text)?)?;
                }
                globals.set("args", table)?;
            }
            InputSource::RawText(None) => {}
            InputSource::StructuredWorker { value, raw } => {
                let args = lua.create_table_with_capacity(0, value.len())?;
                for (name, value) in value {
                    args.raw_set(name.as_str(), json_to_lua(&lua, value)?)?;
                }
                globals.set("args", args)?;
                globals.set("args_json", lua.create_string(&raw.whole)?)?;
                let raw_table = lua.create_table()?;
                for (key, raw_value) in &raw.fields {
                    raw_table.set(key.as_str(), lua.create_string(raw_value)?)?;
                }
                globals.set("raw_args", raw_table)?;
            }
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
            let callback = lua.create_async_function(move |lua, (value, text): (Value,Option<bool>)| {
                let host = host.clone(); let gate = gate.clone(); let name = name.clone();
                let permits = permits.clone(); let admission = admission.clone();
                let forwarding = forwarding.clone();
                async move {
                    let text = kind == BindingKind::McpJson && text == Some(true);
                    let arguments = match kind {
                        BindingKind::JsonValue => {
                            let value = lua_to_json(value, raw)?;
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
                    let invoke = async {
                        if admission.load(Ordering::Acquire) != 0 { Err("parallel batch stopped after an unhandled error".into()) }
                        else if text { host.call_mcp_text(name.clone(), arguments).await }
                        else { host.call(name.clone(), arguments).await }
                    };
                    let result = if binding.parallel {
                        let _guard = gate.read().await;
                        invoke.await
                    } else {
                        let _guard = gate.write().await;
                        invoke.await
                    };
                    match result {
                        Ok(value) => {
                            let (lua_value, lua_view) = match value {
                                Some(value) if kind == BindingKind::McpJson && !text => {
                                    let raw = serde_json::to_string(&value).map_err(mlua::Error::external)?;
                                    (Value::String(lua.create_string(&raw)?), Some(serde_json::Value::String(raw)))
                                }
                                Some(value) => {
                                    (json_to_lua(&lua, &value)?, Some(value))
                                }
                                None => (Value::Nil, None),
                            };
                            if let Some(index) = index {
                                forwarding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).complete(index, if text {None} else {lua_view});
                            }
                            Ok((true, lua_value))
                        }
                        Err(mut error) => {
                            let report =
                                diagnostic::host_failure(&name, error.diagnostic.clone(), raw);
                            if kind == BindingKind::McpJson && !text && let Some(output) = &mut error.output {
                                let raw = serde_json::to_string(output).map_err(mlua::Error::external)?;
                                *output = serde_json::Value::String(raw);
                            }
                            let value = lua_error_value(&lua, &error)?;
                            if let Value::Table(table) = &value {
                                diagnostic::remember(&lua, table, report)?;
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
            Err(mlua::Error::RuntimeError(format!("tools[{name:?}] is absent from this program's frozen bindings. Use api to inspect available calls.")))
        })?)?;
        tools.set_metatable(Some(tools_meta))?;
        globals.set("tools", tools.clone())?;
        let handoffs = Arc::new(tokio::sync::RwLock::new(()));
        let running = Arc::new(tokio::sync::RwLock::new(true));
        process::install(&lua, host.clone(), handoffs.clone(), running.clone(), cancellation.clone(), raw)?;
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
                return function(name, payload, mode)
                    if type(name) ~= "string" then
                        error("mcp.call requires a string tool name", 0)
                    end
                    local fn = rawget(handlers, name)
                    if fn == nil then
                        if type(rawget(native, name)) == "function" then
                            error(string.format("%q is a Native tool. Call tools[%q] with its declared input.", name, name), 0)
                        end
                        error(string.format("mcp.call(%q, ...) is absent from this program's frozen bindings. Use api to inspect available calls.", name), 0)
                    end
                    if type(payload) ~= "string" then
                        error("mcp.call requires a raw JSON string argument; pass [=[...]=] or json.encode(...)", 0)
                    end
                    if mode ~= nil and mode ~= "text" then
                        error('mcp.call output mode must be "text" or omitted', 0)
                    end
                    local ok, value = fn(payload, mode == "text")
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
        json.set("encode", lua.create_function(move |_, value: Value| {
            let value = lua_to_json(value, raw)?;
            serde_json::to_string(&value).map_err(mlua::Error::external)
        })?)?;
        json.set("null", lua.null())?;
        json.set("array", lua.create_function(|lua, table: mlua::Table| { table.set_metatable(Some(lua.array_metatable()))?; Ok(table) })?)?;
        globals.set("json", json)?;
        let protected_child = protected.clone();
        globals.set("parallel", lua.create_async_function(move |lua, functions: Vec<Function>| {
            let admission = admission.clone();
            let protected = protected_child.clone();
            async move {
            let mut values = vec![None; functions.len()];
            let mut queued = functions.into_iter().enumerate();
            let mut running = FuturesUnordered::new();
            for (index, function) in queued.by_ref().take(4) { running.push(invoke_function(&lua, protected.clone(), index, function)); }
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
                if failure.is_none() && let Some((index, function)) = queued.next() { running.push(invoke_function(&lua, protected.clone(), index, function)); }
            }
            drop(pause);
            if let Some(error) = failure { return Err(error); }
            result_array(&lua, values.into_iter().map(|value| value.expect("all functions completed without failure")))
        }})?)?;
        let print_logs = logs.clone();
        globals.set("print", lua.create_function(move |lua, values: mlua::MultiValue| {
            let tostring: Function = lua.globals().get("tostring")?;
            let mut line = String::new();
            for value in values {
                if !line.is_empty() { line.push('\t'); }
                if matches!(value, Value::Table(_)) || value == lua.null() {
                    let value = lua_to_json(value, raw)?;
                    line.push_str(&serde_json::to_string(&value).map_err(mlua::Error::external)?);
                } else { line.push_str(&tostring.call::<String>(value)?); }
            }
            line.push('\n');
            append(&print_logs, &line)
        })?)?;
        let program = lua.load(&code).set_name(TOOL_RUN_CODE).set_mode(mlua::chunk::ChunkMode::Text).into_function()?;
        let evaluation = diagnostic::invoke(&lua, &protected, program);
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
                _ = cancellation.cancelled() => ExecutionStop::Cancelled,
                _ = timeout => ExecutionStop::Deadline,
                _ = instruction_budget_exhausted.cancelled() => ExecutionStop::InstructionBudget,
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
            return Err(mlua::Error::external(ExecutionStop::InstructionBudget));
        }
        let value: Option<serde_json::Value> = if value.is_nil() {
            None
        } else {
            Some(lua_to_json(value, raw)?)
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
    let forwarded_nested_count = result.as_ref().copied().unwrap_or_default();
    let (error, diagnostic) = result
        .err()
        .map(|error| {
            let (text, diagnostic) = diagnostic::capture(&code, error, &source);
            (Some(text), diagnostic)
        })
        .unwrap_or_default();
    Ok(ExecOutput {
        output: logs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .text
            .clone(),
        model_output_bytes: DEFAULT_MODEL_OUTPUT_BYTES,
        forwarded_nested_count,
        error,
        diagnostic,
    })
}

// MLua exposes a native parser/traceback message rather than a separate line field.
fn chunk_location(text: &str) -> Option<(usize, &str)> {
    let (line, detail) = text
        .strip_prefix("[string \"")?
        .strip_prefix(TOOL_RUN_CODE)?
        .strip_prefix("\"]:")?
        .split_once(':')?;
    let line = line.parse::<usize>().ok().filter(|line| *line > 0)?;
    Some((line, detail.trim()))
}

fn append_source_excerpt(text: &mut String, code: &str, line: usize) {
    let start = line.saturating_sub(1).max(1);
    let mut lines = code
        .split('\n')
        .enumerate()
        .skip(start - 1)
        .take(3)
        .peekable();
    if lines.peek().is_none() {
        return;
    }
    text.push_str("\nSource excerpt (quoted data, numbered; long lines keep head/tail):");
    for (index, source) in lines {
        let excerpt =
            pl_output::OutputExcerpt::from_parts(source.as_bytes().to_vec(), Vec::new(), 0)
                .project(256);
        let quoted = serde_json::to_string(&excerpt.content).expect("source text encodes as JSON");
        text.push_str(&format!("\n{} | {quoted}", index + 1));
    }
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
