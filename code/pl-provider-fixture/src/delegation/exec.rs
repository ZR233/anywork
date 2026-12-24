//! Consume only the two current exec projections; ACKs never establish command facts.
use super::flow::*;
use anyhow::{Context, Result};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProcessResult {
    status: String,
    code: Option<i32>,
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

/// Resource references follow the first complete JSON value in tool previews.
/// Only that value is decoded, never the unrelated tail.
pub(super) fn first<T: DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::Deserializer::from_str(text)
        .into_iter::<T>()
        .next()
        .context("tool output contains no JSON value")?
        .context("decode first tool JSON value")
}

fn stdout(stdout: String, stderr: String) -> Result<String> {
    require(
        stdout.len() + stderr.len() < 8192,
        "synthetic exec exceeded its bounded output contract",
    )?;
    require(
        stderr.is_empty(),
        "synthetic exec emitted unexpected stderr",
    )?;
    Ok(stdout)
}

pub(super) fn exec<T: DeserializeOwned>(
    flow: &Flow<'_>,
    label: &str,
    command: String,
) -> Progress<T> {
    let output = read_stdout(flow, label, command)?;
    Ok(serde_json::from_str(&output).context("decode synthetic command stdout")?)
}

pub(super) fn read_stdout(flow: &Flow<'_>, label: &str, command: String) -> Progress<String> {
    let arguments = json!({"purpose":format!("读取委派任务信息：{label}"),"command":command,"cwd":".","timeoutMs":60000,"maxOutputBytes":12000});
    let text = flow.raw(label, "exec", arguments)?;
    let result: ProcessResult =
        serde_json::from_str(&text).context("decode terminal Process result")?;
    require(
        result.status == "exited" && result.code == Some(0),
        "synthetic process did not exit successfully",
    )?;
    require(
        !result.stdout_truncated && !result.stderr_truncated,
        "synthetic process output was truncated",
    )?;
    Ok(stdout(result.stdout, result.stderr)?)
}
