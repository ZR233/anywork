use super::{ToolHost, json_to_lua};
use futures::future::BoxFuture;
use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Value};
use serde::Deserialize;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

/// A managed process operation. PIDs are opaque Thread-owned handles.
#[derive(Debug)]
pub enum ProcessCall {
    Ps {
        pid: Option<String>,
        domain: Option<String>,
        active_only: bool,
    },
    Wait {
        pid: String,
        domain: Option<String>,
        timeout: Option<Duration>,
    },
    Kill {
        pid: String,
        domain: Option<String>,
    },
    Read {
        pid: String,
        fd: u8,
        domain: Option<String>,
        cursor: u64,
        limit: usize,
        encoding: ReadEncoding,
    },
    Write {
        pid: String,
        domain: Option<String>,
        data: Vec<u8>,
    },
    Close {
        pid: String,
        domain: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReadEncoding {
    #[default]
    Utf8,
    Base64,
}

/// Structured invocation error exposed as the second return value of Lua pcall.
#[derive(Debug, serde::Serialize, thiserror::Error)]
#[error("{diagnostic}")]
pub struct ProcessError {
    #[serde(flatten)]
    pub diagnostic: pl_agent_tool::ToolDiagnostic,
}

impl ProcessError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            diagnostic: pl_agent_tool::ToolDiagnostic::new(code, message),
        }
    }
}

type ProcessAcknowledgement<'a> = Box<
    dyn FnOnce(Arc<RwLock<()>>, Arc<RwLock<bool>>) -> BoxFuture<'a, Result<(), ProcessError>>
        + Send
        + 'a,
>;

/// A process value with an optional acknowledgement after Lua installs it.
pub struct ProcessOutput<'a> {
    value: serde_json::Value,
    forwarded_process: Option<String>,
    wait_lifetime: Option<CancellationToken>,
    observation: Option<ProcessAcknowledgement<'a>>,
}

impl<'a> ProcessOutput<'a> {
    pub fn new(value: serde_json::Value) -> Self {
        Self {
            value,
            forwarded_process: None,
            observation: None,
            wait_lifetime: None,
        }
    }

    /// The host proved this is the successful PID's complete committed tool
    /// result, not a timeout, a live snapshot or a reconstructed subset.
    /// It becomes evidence only after the observation has been acknowledged.
    pub fn with_forwarded_process(mut self, pid: String) -> Self {
        self.forwarded_process = Some(pid);
        self
    }

    pub fn with_observation<Fut>(
        mut self,
        observation: impl FnOnce(Arc<RwLock<()>>) -> Fut + Send + 'a,
    ) -> Self
    where
        Fut: Future<Output = Result<(), ProcessError>> + Send + 'a,
    {
        self.wait_lifetime = None;
        self.observation = Some(Box::new(move |handoffs, _| Box::pin(observation(handoffs))));
        self
    }

    /// The writer may seal a live wait between VM polls. Keeping the read guard
    /// until confirmation keeps the installed frame suspended, including during manual close.
    pub fn with_frame_observation<Fut>(
        mut self,
        wait_lifetime: CancellationToken,
        observation: impl FnOnce(Arc<RwLock<()>>, Arc<RwLock<bool>>) -> Fut + Send + 'a,
    ) -> Self
    where
        Fut: Future<Output = Result<(), ProcessError>> + Send + 'a,
    {
        self.wait_lifetime = Some(wait_lifetime);
        self.observation = Some(Box::new(|handoffs, running| {
            Box::pin(observation(handoffs, running))
        }));
        self
    }
}

// ToolHost::process receives the public process request unchanged. Scope the
// lifetime to polling this one host future, including manually resumed coroutines.
// An adapter can clone it before the first suspension or before dispatch to another task.
tokio::task_local! { static WAIT_LIFETIME: CancellationToken; }

impl ProcessCall {
    /// The invoking Lua wait frame's close token, inside its host callback.
    pub fn wait_lifetime(&self) -> Option<CancellationToken> {
        match self {
            Self::Wait { .. } => WAIT_LIFETIME.try_get().ok(),
            _ => None,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PsOptions {
    #[serde(default, deserialize_with = "super::input::present")]
    pid: Option<String>,
    #[serde(default, deserialize_with = "super::input::present")]
    domain: Option<String>,
    #[serde(default)]
    active_only: bool,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct DomainOptions {
    #[serde(default, deserialize_with = "super::input::present")]
    domain: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WaitOptions {
    #[serde(default, deserialize_with = "super::input::present")]
    domain: Option<String>,
    #[serde(default, deserialize_with = "super::input::present")]
    timeout_ms: Option<u64>,
}

const DEFAULT_READ_LIMIT: usize = 16_384;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadOptions {
    #[serde(default, deserialize_with = "super::input::present")]
    domain: Option<String>,
    #[serde(default)]
    cursor: u64,
    #[serde(default = "default_read_limit")]
    limit: usize,
    #[serde(default)]
    encoding: ReadEncoding,
}

impl Default for ReadOptions {
    fn default() -> Self {
        Self {
            domain: None,
            cursor: 0,
            limit: default_read_limit(),
            encoding: ReadEncoding::default(),
        }
    }
}

fn default_read_limit() -> usize {
    DEFAULT_READ_LIMIT
}

pub(crate) fn install<H: ToolHost>(
    lua: &Lua,
    host: Arc<H>,
    handoffs: Arc<RwLock<()>>,
    running: Arc<RwLock<bool>>,
    cancellation: tokio_util::sync::CancellationToken,
    raw_values: Option<Arc<[String]>>,
    forwarding: Arc<Mutex<super::Forwarding>>,
) -> mlua::Result<()> {
    let proc = lua.create_table()?;
    let wrap: Function = lua
        .load(
            r#"
            local raise, setmeta = error, setmetatable
            local frame = {__close = function(slot)
                if slot.releaseWait then slot.releaseWait() end
                if slot.releaseObservation then slot.releaseObservation() end
            end}
            return function(call)
                return function(...)
                    local slot <close> = setmeta({}, frame)
                    local ok, err = call(slot, ...)
                    if not ok then return raise(err, 0) end
                    return slot[1]
                end
            end
            "#,
        )
        .eval()?;
    for method in [
        Method::Ps,
        Method::Wait,
        Method::Kill,
        Method::Read,
        Method::Write,
        Method::Close,
    ] {
        let host = host.clone();
        let handoffs = handoffs.clone();
        let cancellation = cancellation.clone();
        let running = running.clone();
        let raw_values = raw_values.clone();
        let forwarding = forwarding.clone();
        let call =
            lua.create_async_function(move |lua, (slot, args): (mlua::Table, MultiValue)| {
                let host = host.clone();
                let handoffs = handoffs.clone();
                let cancellation = cancellation.clone();
                let running = running.clone();
                let raw_values = raw_values.clone();
                let forwarding = forwarding.clone();
                async move {
                    let raised = |mut error: ProcessError| {
                        error.diagnostic.suggestion.get_or_insert_with(|| {
                            "Check the process handle and the operation's arguments before retrying.".into()
                        });
                        let diagnostic = super::diagnostic::host_failure(
                            &format!("proc.{}", method.name()),
                            error.diagnostic.clone(),
                            raw_values.as_deref(),
                        );
                        let value = super::lua_error_value(&lua, &error)?;
                        if let Value::Table(table) = &value {
                            super::diagnostic::remember(&lua, table, diagnostic)?;
                        }
                        Ok((false, value))
                    };
                    let call = match method.parse(&lua, args) {
                        Ok(call) => call,
                        Err(error) => return raised(error),
                    };
                    let lifetime =
                        matches!(call, ProcessCall::Wait { .. }).then(CancellationToken::new);
                    let wait_pid = match &call {
                        ProcessCall::Wait { pid, .. } => Some(pid.clone()),
                        _ => None,
                    };
                    let result = if let Some(wait) = &lifetime {
                        slot.raw_set("releaseWait", release_on_close(&lua, wait.clone())?)?;
                        WAIT_LIFETIME
                            .scope(wait.clone(), async { host.process(call).await })
                            .await
                    } else {
                        host.process(call).await
                    };
                    let result = match result {
                        Ok(result) => result,
                        Err(error) => return raised(error),
                    };
                    let ProcessOutput {
                        value,
                        forwarded_process,
                        wait_lifetime,
                        observation,
                    } = result;
                    let has_observation = observation.is_some();
                    let lua_value = json_to_lua(&lua, &value)?;
                    // The private slot belongs to this exact Lua call frame (including
                    // parallel coroutines). Installing the real value can fail before receipt.
                    slot.raw_set(1, lua_value)?;
                    if let Some(wait) = wait_lifetime.filter(|wait| Some(wait) != lifetime.as_ref())
                    {
                        slot.raw_set("releaseObservation", release_on_close(&lua, wait)?)?;
                    }
                    if let Some(observe) = observation {
                        let confirmed = observe(handoffs, running).await;
                        if cancellation.is_cancelled() {
                            return std::future::pending().await;
                        }
                        if let Err(error) = confirmed {
                            return raised(error);
                        }
                    }
                    if let Some(pid) = forwarded_process
                        .filter(|pid| has_observation && Some(pid) == wait_pid.as_ref())
                    {
                        forwarding
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .observed_process(&pid, value);
                    }
                    Ok((true, Value::Nil))
                }
            })?;
        proc.set(method.name(), wrap.call::<Function>(call)?)?;
    }
    lua.globals().set("proc", proc)
}

fn release_on_close(lua: &Lua, token: CancellationToken) -> mlua::Result<Function> {
    lua.create_function(move |_, ()| {
        token.cancel();
        Ok(())
    })
}

#[derive(Clone, Copy)]
enum Method {
    Ps,
    Wait,
    Kill,
    Read,
    Write,
    Close,
}

impl Method {
    fn name(self) -> &'static str {
        match self {
            Self::Ps => "ps",
            Self::Wait => "wait",
            Self::Kill => "kill",
            Self::Read => "read",
            Self::Write => "write",
            Self::Close => "close",
        }
    }

    fn parse(self, lua: &Lua, mut args: MultiValue) -> Result<ProcessCall, ProcessError> {
        let max_args = match self {
            Self::Ps => 1,
            Self::Wait | Self::Kill => 2,
            Self::Read | Self::Close => 3,
            Self::Write => 4,
        };
        if args.len() > max_args {
            return Err(invalid(format!(
                "proc.{} received too many arguments",
                self.name()
            )));
        }
        if matches!(self, Self::Ps) {
            let PsOptions {
                pid,
                domain,
                active_only,
            } = options(lua, args.pop_front())?;
            if pid.as_ref().is_some_and(String::is_empty) {
                return Err(invalid("pid must be nonempty"));
            }
            return Ok(ProcessCall::Ps {
                pid,
                domain,
                active_only,
            });
        }
        let pid = pid(args.pop_front())?;
        match self {
            Self::Wait => {
                let WaitOptions { domain, timeout_ms } = options(lua, args.pop_front())?;
                let timeout = timeout_ms
                    .map(|ms| super::input::checked_duration("timeoutMs", ms))
                    .transpose()
                    .map_err(|error| invalid(error.to_string()))?;
                Ok(ProcessCall::Wait {
                    pid,
                    domain,
                    timeout,
                })
            }
            Self::Kill => {
                let DomainOptions { domain } = options(lua, args.pop_front())?;
                Ok(ProcessCall::Kill { pid, domain })
            }
            Self::Read => {
                let fd = match args.pop_front() {
                    Some(Value::Integer(1)) => 1,
                    Some(Value::Integer(2)) => 2,
                    _ => return Err(invalid("proc.read requires fd 1 or 2")),
                };
                let ReadOptions {
                    domain,
                    cursor,
                    limit,
                    encoding,
                } = options(lua, args.pop_front())?;
                if !(1..=65_536).contains(&limit) {
                    return Err(invalid("proc.read limit must be between 1 and 65536"));
                }
                Ok(ProcessCall::Read {
                    pid,
                    fd,
                    domain,
                    cursor,
                    limit,
                    encoding,
                })
            }
            Self::Write => {
                stdin_fd(args.pop_front())?;
                let Some(Value::String(data)) = args.pop_front() else {
                    return Err(invalid("proc.write requires a Lua string as data"));
                };
                let DomainOptions { domain } = options(lua, args.pop_front())?;
                Ok(ProcessCall::Write {
                    pid,
                    domain,
                    data: data.as_bytes().to_vec(),
                })
            }
            Self::Close => {
                stdin_fd(args.pop_front())?;
                let DomainOptions { domain } = options(lua, args.pop_front())?;
                Ok(ProcessCall::Close { pid, domain })
            }
            Self::Ps => unreachable!("ps has no positional PID"),
        }
    }
}

fn options<T: Default + serde::de::DeserializeOwned>(
    lua: &Lua,
    value: Option<Value>,
) -> Result<T, ProcessError> {
    match value {
        None | Some(Value::Nil) => Ok(T::default()),
        Some(value @ Value::Table(_)) => lua
            .from_value(value)
            .map_err(|error| invalid(error.to_string())),
        _ => Err(invalid("proc options must be a table")),
    }
}

fn pid(value: Option<Value>) -> Result<String, ProcessError> {
    let Some(Value::String(value)) = value else {
        return Err(invalid(
            "proc requires a PID string returned by tools.exec. Read business tool result tables directly and look up Program IDs with the top-level task tool.",
        ));
    };
    let value = value
        .to_str()
        .map_err(|_| invalid("pid must be valid UTF-8"))?;
    if value.is_empty() {
        return Err(invalid("pid must be nonempty"));
    }
    Ok(value.to_string())
}

fn stdin_fd(value: Option<Value>) -> Result<(), ProcessError> {
    match value {
        Some(Value::Integer(0)) => Ok(()),
        _ => Err(invalid("stdin requires fd 0")),
    }
}

pub(crate) fn positive_duration(field: &str, value: Value) -> Result<Duration, ProcessError> {
    let Value::Integer(value) = value else {
        return Err(invalid(format!("{field} must be a positive integer")));
    };
    super::input::checked_duration(field, value.try_into().unwrap_or_default())
        .map_err(|error| invalid(error.to_string()))
}

fn invalid(message: impl Into<String>) -> ProcessError {
    ProcessError::new("invalid_argument", message)
}
