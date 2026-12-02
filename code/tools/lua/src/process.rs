use super::ToolHost;
use futures::future::BoxFuture;
use mlua::{Function, Lua, LuaSerdeExt, MultiValue, Value};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

/// A managed process operation. PIDs are opaque Thread-owned handles.
#[derive(Debug)]
pub enum ProcessCall {
    Ps {
        pid: Option<String>,
        domain: Option<String>,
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
#[error("{message}")]
pub struct ProcessError {
    pub code: String,
    pub message: String,
}

impl ProcessError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// A process value with an optional acknowledgement after Lua materializes it.
pub struct ProcessOutput {
    value: serde_json::Value,
    observation: Option<BoxFuture<'static, Result<(), ProcessError>>>,
}

impl ProcessOutput {
    pub fn new(value: serde_json::Value) -> Self {
        Self {
            value,
            observation: None,
        }
    }

    pub fn with_observation(
        mut self,
        observation: impl Future<Output = Result<(), ProcessError>> + Send + 'static,
    ) -> Self {
        self.observation = Some(Box::pin(observation));
        self
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct PsOptions {
    #[serde(default, deserialize_with = "super::input::present")]
    pid: Option<String>,
    #[serde(default, deserialize_with = "super::input::present")]
    domain: Option<String>,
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

pub(crate) fn install<H: ToolHost>(lua: &Lua, host: Arc<H>) -> mlua::Result<()> {
    let proc = lua.create_table()?;
    let wrap: Function = lua
        .load(
            "return function(call) return function(...) \
             local ok,value=call(...); if not ok then error(value,0) end; return value \
             end end",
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
        let call = lua.create_async_function(move |lua, args: MultiValue| {
            let host = host.clone();
            async move {
                let result = match method.parse(&lua, args) {
                    Ok(call) => host.process(call).await,
                    Err(error) => Err(error),
                };
                let result = match result {
                    Ok(result) => result,
                    Err(error) => return Ok((false, super::lua_error_value(&lua, &error)?)),
                };
                let value = lua.to_value(&result.value)?;
                if let Some(observe) = result.observation
                    && let Err(error) = observe.await
                {
                    return Ok((false, super::lua_error_value(&lua, &error)?));
                }
                Ok((true, value))
            }
        })?;
        proc.set(method.name(), wrap.call::<Function>(call)?)?;
    }
    lua.globals().set("proc", proc)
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
            let PsOptions { pid, domain } = options(lua, args.pop_front())?;
            if pid.as_ref().is_some_and(String::is_empty) {
                return Err(invalid("pid must be nonempty"));
            }
            return Ok(ProcessCall::Ps { pid, domain });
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
        return Err(invalid("pid must be a nonempty UTF-8 string"));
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
