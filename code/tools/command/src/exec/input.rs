use crate::process::input::{ExecInputError, parse, present};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

// Structured exec input; field documentation is also shown in the Lua SDK.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecInput {
    /// Shell command.
    pub command: String,
    /// One-line action and goal.
    pub purpose: String,
    /// Platform domain. Default workspace.
    #[serde(default, deserialize_with = "present")]
    pub domain: Option<String>,
    /// Open stdin pipe for proc.write. No PTY.
    #[serde(default)]
    pub interactive: bool,
    /// Existing directory; relative paths resolve against domain cwd, which is the default.
    #[serde(default, deserialize_with = "present")]
    pub cwd: Option<PathBuf>,
    /// Milliseconds from admission. Omit for no deadline.
    #[serde(default, deserialize_with = "present")]
    // Keep zero expressible so the shared semantic validator can reject the original value
    // before authorization, without a model substituting null/default to satisfy the schema.
    pub timeout_ms: Option<u64>,
    /// Combined stdout/stderr UTF-8 bytes. Default 65536.
    #[serde(default, deserialize_with = "present")]
    pub max_output_bytes: Option<usize>,
}

/// Validated exec arguments. Only this module can construct a validated value.
#[derive(Debug)]
pub struct ValidatedExecInput(ExecInput);

impl ValidatedExecInput {
    pub fn as_input(&self) -> &ExecInput {
        &self.0
    }

    /// Converts validated input without introducing a default execution deadline.
    pub fn into_process_request(
        self,
        cancellation: crate::process::CancellationToken,
    ) -> (crate::process::ProcessRequest, usize) {
        use crate::process::MAX_MODEL_BODY_BYTES;
        let input = self.0;
        let requested = input.max_output_bytes.unwrap_or(MAX_MODEL_BODY_BYTES);
        (
            crate::process::ProcessRequest {
                command: input.command,
                interactive: input.interactive,
                cwd: input.cwd,
                domain: input.domain,
                timeout: input.timeout_ms.map(std::time::Duration::from_millis),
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
    if input.purpose.trim().is_empty()
        || input.purpose.contains([
            '\n', '\r', '\u{000b}', '\u{000c}', '\u{0085}', '\u{2028}', '\u{2029}',
        ])
    {
        return Err(ExecInputError {
            code: "exec.invalid_arguments",
            field: Some("purpose".into()),
            detail: "Expected a nonblank single-line purpose describing the action and goal."
                .into(),
            source: None,
        });
    }
    if input.timeout_ms == Some(0) || input.timeout_ms.is_some_and(|n| n > 9_007_199_254_740_991) {
        return Err(ExecInputError::range(
            "timeoutMs",
            "Expected a positive safe integer in milliseconds.",
        ));
    }
    if input
        .max_output_bytes
        .is_some_and(|n| !(1..=crate::process::MAX_MODEL_BODY_BYTES).contains(&n))
    {
        return Err(ExecInputError::range(
            "maxOutputBytes",
            "Expected a UTF-8 byte budget in 1..65536.",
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
    fn purpose_is_required_nonblank_single_line_and_preserved() {
        for raw in [
            r#"{"command":"true"}"#,
            r#"{"command":"true","purpose":null}"#,
            r#"{"command":"true","purpose":42}"#,
            r#"{"command":"true","purpose":""}"#,
            r#"{"command":"true","purpose":" \t　"}"#,
            r#"{"command":"true","purpose":"检查\n目录"}"#,
            r#"{"command":"true","purpose":"检查\r目录"}"#,
            r#"{"command":"true","purpose":"检查\u000b目录"}"#,
            r#"{"command":"true","purpose":"检查\u000c目录"}"#,
            r#"{"command":"true","purpose":"检查\u0085目录"}"#,
            r#"{"command":"true","purpose":"检查\u2028目录"}"#,
            r#"{"command":"true","purpose":"检查\u2029目录"}"#,
            r#"{"command":"true","purpose":"检查目录\n"}"#,
        ] {
            let error = parse_and_validate_exec_input(raw).expect_err(raw);
            assert_eq!(error.code, "exec.invalid_arguments", "{raw}");
            assert_eq!(error.diagnostic_data().unwrap()["processStarted"], false);
        }
        let input = parse_and_validate_exec_input(
            r#"{"command":" printf original ","purpose":" 确认工作目录 "}"#,
        )
        .unwrap()
        .into_input();
        assert_eq!(input.command, " printf original ");
        assert_eq!(input.purpose, " 确认工作目录 ");
    }

    #[test]
    fn process_deadline_is_optional_and_legacy_fields_are_rejected() {
        let (request, bytes) =
            parse_and_validate_exec_input(r#"{"purpose":"验证命令输入约束","command":"true"}"#)
                .unwrap()
                .into_process_request(Default::default());
        assert_eq!(request.timeout, None);
        assert_eq!(bytes, 65536);
        let (request, bytes) = parse_and_validate_exec_input(
            r#"{"purpose":"验证命令输入约束","command":"true","timeoutMs":25,"maxOutputBytes":1024}"#,
        )
        .unwrap()
        .into_process_request(Default::default());
        assert_eq!(request.timeout, Some(std::time::Duration::from_millis(25)));
        assert_eq!(bytes, 1024);
        for invalid in [
            r#"{"purpose":"验证命令输入约束","command":"true","background":false}"#,
            r#"{"purpose":"验证命令输入约束","command":"true","timeoutSeconds":1}"#,
            r#"{"purpose":"验证命令输入约束","command":"true","maxOutputChars":1}"#,
            r#"{"purpose":"验证命令输入约束","command":"true","timeoutMs":0}"#,
            r#"{"purpose":"验证命令输入约束","command":"true","timeoutMs":null}"#,
            r#"{"purpose":"验证命令输入约束","command":"true","timeoutMs":9007199254740992}"#,
            r#"{"purpose":"验证命令输入约束","command":"true","maxOutputBytes":0}"#,
            r#"{"purpose":"验证命令输入约束","command":"true","maxOutputBytes":65537}"#,
        ] {
            assert!(parse_and_validate_exec_input(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn domain_is_optional_and_only_accepts_the_patch_identifier_syntax() {
        assert_eq!(
            parse_and_validate_exec_input(r#"{"purpose":"验证命令输入约束","command":"true"}"#)
                .unwrap()
                .as_input()
                .domain,
            None
        );
        for id in ["workspace", "cloud-gpu", "Example.1_test"] {
            let raw =
                serde_json::json!({"purpose":"验证命令输入约束","command": "true", "domain": id})
                    .to_string();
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
            let raw =
                serde_json::json!({"purpose":"验证命令输入约束","command": "true", "domain": id})
                    .to_string();
            let error = parse_and_validate_exec_input(&raw).unwrap_err();
            assert_eq!(error.diagnostic_data().unwrap()["processStarted"], false);
            assert_eq!(error.code, "exec.invalid_arguments");
            assert_eq!(error.field.as_deref(), Some("domain"));
        }
    }
}
