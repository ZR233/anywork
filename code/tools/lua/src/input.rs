use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, value::RawValue};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use crate::{DEFAULT_MODEL_OUTPUT_BYTES, ExecError, MAX_CAPTURE_BYTES};

pub const DEFAULT_WAKE_INTERVAL_MS: u64 = 300_000;
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

#[pl_agent_tool::tool_args]
#[derive(Clone)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecInput {
    /// Nonblank Lua 5.4 source.
    #[schemars(length(min = 1), regex(pattern = r"\S"))]
    pub code: String,
    /// JSON object injected as args, args_json and raw_args. Defaults to {}.
    #[serde(default)]
    pub args: Map<String, Value>,
    /// Milliseconds between wakeups. Defaults to 300000. Use -1 to disable.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "i64", range(min = -1, max = "MAX_SAFE_INTEGER"))]
    pub wake_interval_ms: Option<i64>,
    /// Execution deadline in milliseconds. Omit for no wall-clock deadline.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u64", range(min = 1, max = "MAX_SAFE_INTEGER"))]
    pub timeout_ms: Option<u64>,
    /// UTF-8 preview budget in bytes. Defaults to 32768.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "usize", range(min = 1, max = "MAX_CAPTURE_BYTES"))]
    pub max_output_bytes: Option<usize>,
}

pub(crate) fn present<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// Validated run_code admission input. Raw JSON is retained for Lua injection.
#[derive(Debug)]
pub struct ValidatedRunCodeInput {
    pub(crate) code: String,
    pub(crate) worker_args: Option<WorkerArgs>,
    wake_interval: Option<Duration>,
    timeout: Option<Duration>,
    pub(crate) max_output_bytes: usize,
}

#[derive(Debug)]
pub(crate) struct WorkerArgs {
    pub(crate) value: Map<String, Value>,
    pub(crate) raw: RawArgs,
}

impl ValidatedRunCodeInput {
    pub fn parse(raw_json: &str) -> Result<Self, ExecError> {
        let input = pl_agent_tool::typed::decode_json::<ExecInput>(raw_json)
            .map_err(|error| ExecError::InvalidInput(error.to_string()))?;
        let raw_args = RawArgs::from_wire_json(raw_json)
            .map_err(|error| ExecError::InvalidInput(error.to_string()))?;
        Self::validate(input, Some(raw_args))
    }

    /// Parses the model-facing raw Lua source, without rewriting source bytes.
    ///
    /// Only consecutive directive lines at the beginning of the program are
    /// interpreted before admission. Lua compilation remains a worker concern.
    pub fn parse_source(source: &str) -> Result<Self, ExecError> {
        let mut input = ExecInput {
            code: source.to_owned(),
            args: Map::new(),
            wake_interval_ms: None,
            timeout_ms: None,
            max_output_bytes: None,
        };
        let mut body = source;
        for (index, line) in source.split_inclusive('\n').enumerate() {
            let Some(directive) = line.trim_end_matches(['\r', '\n']).strip_prefix("--!") else {
                break;
            };
            let line_number = index + 1;
            let syntax_error = || {
                ExecError::InvalidInput(format!(
                    "run_code directive on line {line_number}: expected --! key=value"
                ))
            };
            if !directive.starts_with([' ', '\t']) {
                return Err(syntax_error());
            }
            let (key, value) = directive.split_once('=').ok_or_else(syntax_error)?;
            let key = key.trim_matches([' ', '\t']);
            let value = value.trim_matches([' ', '\t']);
            let invalid_value = || {
                let expected = if key == "wake_ms" {
                    "a positive decimal integer or -1"
                } else {
                    "a positive decimal integer"
                };
                ExecError::InvalidInput(format!(
                    "run_code directive {key} on line {line_number}: expected {expected} within the supported range"
                ))
            };
            let valid_number = || {
                if !value.is_empty()
                    && ((key == "wake_ms" && value == "-1")
                        || value.bytes().all(|byte| byte.is_ascii_digit()))
                {
                    Ok(value)
                } else {
                    Err(invalid_value())
                }
            };
            match key {
                "wake_ms" if input.wake_interval_ms.is_none() => {
                    input.wake_interval_ms =
                        Some(valid_number()?.parse().map_err(|_| invalid_value())?);
                }
                "timeout_ms" if input.timeout_ms.is_none() => {
                    input.timeout_ms = Some(valid_number()?.parse().map_err(|_| invalid_value())?);
                }
                "max_output_bytes" if input.max_output_bytes.is_none() => {
                    input.max_output_bytes =
                        Some(valid_number()?.parse().map_err(|_| invalid_value())?);
                }
                "wake_ms" | "timeout_ms" | "max_output_bytes" => {
                    return Err(ExecError::InvalidInput(format!(
                        "duplicate run_code directive {key} on line {line_number}"
                    )));
                }
                _ => {
                    return Err(ExecError::InvalidInput(format!(
                        "unknown run_code directive {key} on line {line_number}; use wake_ms, timeout_ms, or max_output_bytes"
                    )));
                }
            }
            body = &body[line.len()..];
        }
        if body.trim().is_empty() {
            return Err(ExecError::InvalidInput("code must be nonblank".into()));
        }
        Self::validate(input, None)
    }

    pub fn wake_interval(&self) -> Option<Duration> {
        self.wake_interval
    }

    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }

    fn validate(input: ExecInput, raw_args: Option<RawArgs>) -> Result<Self, ExecError> {
        if input.code.trim().is_empty() {
            return Err(ExecError::InvalidInput("code must be nonblank".into()));
        }
        let (wake_field, timeout_field, output_field) = if raw_args.is_some() {
            ("wakeIntervalMs", "timeoutMs", "maxOutputBytes")
        } else {
            ("wake_ms", "timeout_ms", "max_output_bytes")
        };
        let wake_interval = match input.wake_interval_ms {
            None => Some(Duration::from_millis(DEFAULT_WAKE_INTERVAL_MS)),
            Some(-1) => None,
            Some(ms) => Some(checked_duration(
                wake_field,
                u64::try_from(ms).unwrap_or_default(),
            )?),
        };
        let timeout = input
            .timeout_ms
            .map(|ms| checked_duration(timeout_field, ms))
            .transpose()?;
        let max_output_bytes = input.max_output_bytes.unwrap_or(DEFAULT_MODEL_OUTPUT_BYTES);
        if !(1..=MAX_CAPTURE_BYTES).contains(&max_output_bytes) {
            return Err(ExecError::InvalidInput(format!(
                "{output_field} must be between 1 and {MAX_CAPTURE_BYTES}"
            )));
        }
        Ok(Self {
            code: input.code,
            worker_args: raw_args.map(|raw| WorkerArgs {
                value: input.args,
                raw,
            }),
            wake_interval,
            timeout,
            max_output_bytes,
        })
    }
}

pub(crate) fn checked_duration(field: &str, millis: u64) -> Result<Duration, ExecError> {
    let duration = Duration::from_millis(millis);
    if !(1..=MAX_SAFE_INTEGER).contains(&millis) || Instant::now().checked_add(duration).is_none() {
        return Err(ExecError::InvalidInput(format!(
            "{field} must be a positive safe integer within the system clock range"
        )));
    }
    Ok(duration)
}

impl TryFrom<ExecInput> for ValidatedRunCodeInput {
    type Error = ExecError;

    fn try_from(input: ExecInput) -> Result<Self, Self::Error> {
        let raw_args = RawArgs::from_map(&input.args);
        Self::validate(input, Some(raw_args))
    }
}

#[derive(Debug)]
pub(crate) struct RawArgs {
    pub(crate) whole: String,
    pub(crate) fields: BTreeMap<String, String>,
}

impl RawArgs {
    fn from_wire_json(raw_json: &str) -> Result<Self, serde_json::Error> {
        #[derive(Deserialize)]
        struct Envelope {
            args: Option<Box<RawValue>>,
        }

        let envelope = serde_json::from_str::<Envelope>(raw_json)?;
        let whole = envelope
            .args
            .map_or_else(|| "{}".into(), |raw| raw.get().to_owned());
        let fields = serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(&whole)?
            .into_iter()
            .map(|(key, raw)| (key, raw.get().to_owned()))
            .collect();
        Ok(Self { whole, fields })
    }

    fn from_map(args: &Map<String, Value>) -> Self {
        let whole = args_to_json(args);
        let fields = args
            .iter()
            .map(|(key, value)| (key.clone(), args_to_json(value)))
            .collect();
        Self { whole, fields }
    }
}

fn args_to_json(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).expect("JSON values serialize as JSON")
}
