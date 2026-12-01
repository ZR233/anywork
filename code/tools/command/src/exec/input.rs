use crate::process::input::{ExecInputError, parse};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// Structured exec_command input; field documentation is also shown in the Lua SDK.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecInput {
    /// The shell command to execute.
    pub command: String,
    /// Execution domain from Platform, defaulting to `workspace`.
    #[serde(default)]
    pub domain: Option<String>,
    /// Keep the stdin pipe open for write_stdin (default false: stdin is the null device).
    /// This enables pipe input, not a PTY terminal.
    #[serde(default)]
    pub interactive: bool,
    /// Return the original task receipt immediately at the top level. Lua child calls must
    /// omit this or use false; run the outer Lua program in the background instead.
    #[serde(default)]
    pub background: bool,
    /// Existing directory on the selected target. Relative paths are resolved from that domain's
    /// default working directory. Omit this field or use `.` to run there.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Positive seconds from process-manager admission, including startup (default: 60).
    /// Approval time is excluded; receiving a background receipt does not reset this deadline.
    #[serde(default)]
    // Keep zero expressible so the shared semantic validator can reject the original value
    // before authorization, without a model substituting null/default to satisfy the schema.
    pub timeout_seconds: Option<u64>,
    /// Positive combined stdout + stderr UTF-8 byte budget (default and maximum: 65536).
    /// Metadata, JSON escaping and protocol wrappers are additional and do not consume this budget.
    // The historical wire field name remains maxOutputChars; multi-byte characters consume
    // their encoded byte length. Backends can further constrain model_output_bytes_cap.
    #[serde(default)]
    pub max_output_chars: Option<usize>,
}

/// Validated exec arguments. Only this module can construct a validated value.
#[derive(Debug)]
pub struct ValidatedExecInput(ExecInput);

impl ValidatedExecInput {
    pub fn as_input(&self) -> &ExecInput {
        &self.0
    }

    /// Converts the validated input using the tool's standard timeout and output budget.
    pub fn into_process_request(
        self,
        cancellation: crate::process::CancellationToken,
    ) -> (crate::process::ProcessRequest, usize) {
        use crate::process::MAX_MODEL_BODY_BYTES;
        let input = self.0;
        let requested = input.max_output_chars.unwrap_or(MAX_MODEL_BODY_BYTES);
        (
            crate::process::ProcessRequest {
                command: input.command,
                interactive: input.interactive,
                cwd: input.cwd,
                domain: input.domain,
                timeout: std::time::Duration::from_secs(input.timeout_seconds.unwrap_or(60)),
                max_output_bytes: requested.min(MAX_MODEL_BODY_BYTES),
                cancellation,
            },
            requested,
        )
    }

    pub fn cwd(&self) -> Option<&Path> {
        self.0.cwd.as_deref()
    }
    pub fn into_input(self) -> ExecInput {
        self.0
    }
}

/// Strict, side-effect-free parsing; does not normalize the actual shell command.
pub fn parse_and_validate_exec_input(raw: &str) -> Result<ValidatedExecInput, ExecInputError> {
    let input: ExecInput = parse(raw)?;
    if input
        .domain
        .as_deref()
        .is_some_and(|id| !valid_domain_id(id))
    {
        return Err(ExecInputError {
            code: "exec.invalid_arguments",
            field: Some("domain".into()),
            detail: "Expected a domain ID beginning with an ASCII letter or digit, followed by ASCII letters, digits, '_', '-', or '.' (up to 64 bytes).".into(),
            source: None,
        });
    }
    if input.command.trim().is_empty() {
        return Err(ExecInputError {
            code: "exec.empty_command",
            field: Some("command".into()),
            detail: "Expected a nonblank shell command.".into(),
            source: None,
        });
    }
    if input.timeout_seconds == Some(0) {
        return Err(ExecInputError::range(
            "timeoutSeconds",
            "Expected a positive integer in seconds.",
        ));
    }
    if input.max_output_chars == Some(0) {
        return Err(ExecInputError::range(
            "maxOutputChars",
            "Expected a positive UTF-8 byte budget.",
        ));
    }
    Ok(ValidatedExecInput(input))
}

/// Syntax shared with the freeform patch domain header.
pub fn valid_domain_id(id: &str) -> bool {
    id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_is_optional_and_only_accepts_the_patch_identifier_syntax() {
        assert_eq!(
            parse_and_validate_exec_input(r#"{"command":"true"}"#)
                .unwrap()
                .as_input()
                .domain,
            None
        );
        for id in ["workspace", "cloud-gpu", "Example.1_test"] {
            let raw = serde_json::json!({"command": "true", "domain": id}).to_string();
            assert_eq!(
                parse_and_validate_exec_input(&raw)
                    .unwrap()
                    .as_input()
                    .domain
                    .as_deref(),
                Some(id)
            );
        }
        let oversized = "a".repeat(65);
        for id in [
            "",
            " host",
            "host ",
            "ssh:alias",
            "x/y",
            "-host",
            &oversized,
        ] {
            let raw = serde_json::json!({"command": "true", "domain": id}).to_string();
            let error = parse_and_validate_exec_input(&raw).unwrap_err();
            assert_eq!(error.diagnostic_data().unwrap()["processStarted"], false);
            assert_eq!(error.code, "exec.invalid_arguments");
            assert_eq!(error.field.as_deref(), Some("domain"));
        }
    }
}
