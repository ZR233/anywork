pub(crate) use pl_agent_tool::typed::deserialize_present as present;
use serde::Deserialize;
use serde_json::{Map, Value, value::RawValue};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use crate::{DEFAULT_MODEL_OUTPUT_BYTES, ExecError, MAX_CAPTURE_BYTES};

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const ARG_PREFIX: &str = "--! arg ";
pub(crate) const RAW_ARGUMENT_EXAMPLE: &str = r#"--! args=raw
return proc.wait(tools.exec{purpose='检查嵌套数据的末项', command=args.cmd})
--! arg cmd
python3 - <<'PY' || exit $?
rows = [[1, 2]]
print(rows[0][-1:])
PY"#;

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
    /// One reminder after this many milliseconds without a nested tool finishing.
    #[serde(default, deserialize_with = "present")]
    #[schemars(with = "u64", range(min = 1, max = "MAX_SAFE_INTEGER"))]
    pub idle_ms: Option<u64>,
    /// Periodic wakeups in milliseconds. Use -1 to disable reminders.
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

/// Mutually exclusive wake directives. The program owner supplies the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeDirective {
    Disabled,
    Idle(Duration),
    Periodic(Duration),
}

/// Validated Lua code and its explicitly selected input protocol.
#[derive(Debug)]
pub struct ValidatedRunCodeInput {
    pub(crate) code: String,
    pub(crate) source: InputSource,
    pub wake: Option<WakeDirective>,
    timeout: Option<Duration>,
    pub(crate) max_output_bytes: usize,
}

#[derive(Debug)]
pub(crate) enum InputSource {
    RawText(Option<BTreeMap<String, String>>),
    StructuredWorker {
        value: Map<String, Value>,
        raw: RawArgs,
    },
}

impl ValidatedRunCodeInput {
    pub fn parse(raw_json: &str) -> Result<Self, ExecError> {
        let input = pl_agent_tool::typed::decode_json::<ExecInput>(raw_json)
            .map_err(|error| ExecError::InvalidInput(error.to_string()))?;
        let raw_args = RawArgs::from_wire_json(raw_json)
            .map_err(|error| ExecError::InvalidInput(error.to_string()))?;
        Self::structured(input, raw_args)
    }

    /// Parses model-facing Lua and optional named arguments without rewriting Lua bytes.
    ///
    /// Only consecutive directive lines at the beginning of the program are
    /// interpreted before admission. Lua compilation remains a worker concern.
    pub fn parse_source(source: &str) -> Result<Self, ExecError> {
        let mut wake = None;
        let mut timeout = None;
        let mut max_output_bytes = None;
        let mut body = source;
        let mut header_lines = 0;
        let mut args_line = None;
        for (index, line) in source.split_inclusive('\n').enumerate() {
            if args_line.is_some() && line.starts_with(ARG_PREFIX) {
                break;
            }
            let Some(directive) = line.trim_end_matches(['\r', '\n']).strip_prefix("--!") else {
                break;
            };
            let line_number = index + 1;
            let syntax_error = || {
                admission_error(format!(
                    "run_code directive on line {line_number}: expected --! key=value (for example, --! wake_ms=-1)"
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
                admission_error(format!(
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
                "idle_ms" | "wake_ms" => {
                    if let Some(previous) = wake {
                        let same = matches!(previous, WakeDirective::Idle(_)) == (key == "idle_ms");
                        let detail = if same {
                            "duplicate run_code directive"
                        } else {
                            "cannot combine idle_ms and wake_ms:"
                        };
                        return Err(admission_error(format!(
                            "{detail} {key} on line {line_number}"
                        )));
                    }
                    wake = Some(match valid_number()? {
                        "-1" => WakeDirective::Disabled,
                        value => {
                            let millis = value.parse().map_err(|_| invalid_value())?;
                            let delay =
                                checked_duration(key, millis).map_err(|_| invalid_value())?;
                            if key == "idle_ms" {
                                WakeDirective::Idle(delay)
                            } else {
                                WakeDirective::Periodic(delay)
                            }
                        }
                    });
                }
                "timeout_ms" if timeout.is_none() => {
                    let millis = valid_number()?.parse().map_err(|_| invalid_value())?;
                    timeout = Some(checked_duration(key, millis).map_err(|_| invalid_value())?);
                }
                "max_output_bytes" if max_output_bytes.is_none() => {
                    let value = valid_number()?.parse().map_err(|_| invalid_value())?;
                    if !(1..=MAX_CAPTURE_BYTES).contains(&value) {
                        return Err(invalid_value());
                    }
                    max_output_bytes = Some(value);
                }
                "args" if args_line.is_none() => {
                    if value != "raw" {
                        return Err(argument_error(line_number, "expected --! args=raw"));
                    }
                    args_line = Some(line_number);
                }
                "args" => return Err(argument_error(line_number, "duplicate args directive")),
                "timeout_ms" | "max_output_bytes" => {
                    return Err(admission_error(format!(
                        "duplicate run_code directive {key} on line {line_number}"
                    )));
                }
                _ => {
                    return Err(admission_error(format!(
                        "unknown run_code directive {key} on line {line_number}; use idle_ms, wake_ms, timeout_ms, max_output_bytes, or args=raw"
                    )));
                }
            }
            body = &body[line.len()..];
            header_lines = line_number;
        }
        let (code, args) = if let Some(line) = args_line {
            let (code_len, args) = split_arguments(body, header_lines, line)?;
            (&source[..source.len() - body.len() + code_len], Some(args))
        } else {
            if body.trim().is_empty() {
                return Err(admission_error("code must be nonblank"));
            }
            (source, None)
        };
        Ok(Self {
            code: code.to_owned(),
            source: InputSource::RawText(args),
            wake,
            timeout,
            max_output_bytes: max_output_bytes.unwrap_or(DEFAULT_MODEL_OUTPUT_BYTES),
        })
    }

    pub fn timeout(&self) -> Option<Duration> {
        self.timeout
    }

    fn structured(input: ExecInput, raw: RawArgs) -> Result<Self, ExecError> {
        if input.code.trim().is_empty() {
            return Err(ExecError::InvalidInput("code must be nonblank".into()));
        }
        let wake = match (input.idle_ms, input.wake_interval_ms) {
            (Some(_), Some(_)) => {
                return Err(ExecError::InvalidInput(
                    "cannot combine idleMs and wakeIntervalMs".into(),
                ));
            }
            (Some(ms), None) => Some(WakeDirective::Idle(checked_duration("idleMs", ms)?)),
            (None, None) => None,
            (None, Some(-1)) => Some(WakeDirective::Disabled),
            (None, Some(ms)) => Some(WakeDirective::Periodic(checked_duration(
                "wakeIntervalMs",
                u64::try_from(ms).unwrap_or_default(),
            )?)),
        };
        let timeout = input
            .timeout_ms
            .map(|ms| checked_duration("timeoutMs", ms))
            .transpose()?;
        let max_output_bytes = input.max_output_bytes.unwrap_or(DEFAULT_MODEL_OUTPUT_BYTES);
        if !(1..=MAX_CAPTURE_BYTES).contains(&max_output_bytes) {
            return Err(ExecError::InvalidInput(format!(
                "maxOutputBytes must be between 1 and {MAX_CAPTURE_BYTES}"
            )));
        }
        Ok(Self {
            code: input.code,
            source: InputSource::StructuredWorker {
                value: input.args,
                raw,
            },
            wake,
            timeout,
            max_output_bytes,
        })
    }
}

fn admission_error(message: impl std::fmt::Display) -> ExecError {
    ExecError::InvalidInput(format!("{message}; 0 child operations started."))
}

fn argument_error(line: usize, message: impl std::fmt::Display) -> ExecError {
    ExecError::InvalidInput(format!(
        "run_code raw argument protocol on line {line}: {message}; 0 child operations started.\nExample:\n{RAW_ARGUMENT_EXAMPLE}"
    ))
}

// Accept only one LF or CRLF, never trim a bare CR or trailing spaces.
fn without_line_ending(text: &str) -> &str {
    text.strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text)
}

fn split_arguments(
    body: &str,
    header_lines: usize,
    args_line: usize,
) -> Result<(usize, BTreeMap<String, String>), ExecError> {
    let mut args = BTreeMap::new();
    let mut code_len = None;
    let mut current = None;
    let mut offset = 0;
    for (index, line) in body.split_inclusive('\n').enumerate() {
        if let Some(name) = without_line_ending(line).strip_prefix(ARG_PREFIX) {
            let number = header_lines + index + 1;
            let mut bytes = name.bytes();
            if !bytes
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                return Err(argument_error(
                    number,
                    "invalid NAME; expected an ASCII identifier without trailing whitespace",
                ));
            }
            if matches!(
                name,
                "and"
                    | "break"
                    | "do"
                    | "else"
                    | "elseif"
                    | "end"
                    | "false"
                    | "for"
                    | "function"
                    | "goto"
                    | "if"
                    | "in"
                    | "local"
                    | "nil"
                    | "not"
                    | "or"
                    | "repeat"
                    | "return"
                    | "then"
                    | "true"
                    | "until"
                    | "while"
            ) {
                return Err(argument_error(
                    number,
                    format_args!("NAME {name} is a reserved Lua keyword"),
                ));
            }
            if let Some((previous, start)) = current {
                args.insert(
                    previous,
                    unescape_argument(without_line_ending(&body[start..offset])),
                );
            } else {
                if body[..offset].trim().is_empty() {
                    return Err(argument_error(
                        number,
                        "Lua code before the first parameter must be nonblank",
                    ));
                }
                code_len = Some(offset);
            }
            if args.contains_key(name) {
                let name = pl_output::bounded_text(name, 96, 0);
                let suffix = if name.truncated { "…" } else { "" };
                return Err(argument_error(
                    number,
                    format_args!("duplicate NAME {}{suffix}", name.text),
                ));
            }
            current = Some((name.to_owned(), offset + line.len()));
        }
        offset += line.len();
    }
    match (code_len, current) {
        (Some(code_len), Some((name, start))) => {
            args.insert(name, unescape_argument(&body[start..]));
            Ok((code_len, args))
        }
        _ => Err(argument_error(
            args_line,
            "--! args=raw requires at least one --! arg NAME",
        )),
    }
}

fn unescape_argument(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let value =
            if line.starts_with('\\') && line.trim_start_matches('\\').starts_with(ARG_PREFIX) {
                &line[1..]
            } else {
                line
            };
        result.push_str(value);
    }
    result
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
        Self::structured(input, raw_args)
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
