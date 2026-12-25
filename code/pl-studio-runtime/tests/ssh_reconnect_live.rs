//! Opt-in Linux acceptance. Requires an explicit OpenSSH config (Host
//! `anywork-ssh-live`) and a bundled ARM64 helper built from this checkout.
#![cfg(target_os = "linux")]
#![recursion_limit = "256"]

#[path = "support/diagnostic_capture.rs"]
mod diagnostic_capture;
#[expect(dead_code, reason = "shared isolated runtime fixtures")]
mod support;

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use pl_provider_fixture::{Protocol, Reply, Step};
use pl_studio_runtime::history::{
    HISTORY_PROTOCOL_VERSION, HistoryEventKind, HistoryEventRecord, HistoryReader,
    decode_event_envelope,
};
use pl_studio_runtime::{
    CloseStatus, ReleaseState, RemoteHelperSource, ShutdownIssueCode, ShutdownOperation,
    ShutdownResourceDomain, SshConfigFile, StudioPendingPersistence, StudioRuntime,
    StudioShutdownOutcome, StudioShutdownReport, ThreadWorkspaceMode,
};
use pl_tool::remote::SshConnectionState;
use pl_tool::workspace::SessionFiles;
use serde_json::{Value, json};
use tokio::process::{Child, Command};

const TEST: &str = "ssh_disconnect_reconnect_delete_same_session";
const ALIAS: &str = "anywork-ssh-live";
const CONFIG: &str = "ANYWORK_SSH_LIVE_CONFIG";
const BUNDLE: &str = "ANYWORK_SSH_LIVE_HELPERS";
const CHILD: &str = "ANYWORK_SSH_LIVE_CHILD_ROOT";
const COMPLETED: &str = "completed";
const PREFIX: &str = "/tmp/anywork-ssh-live-";
const ARM64: &str = "aarch64-unknown-linux-musl";
const SSH_DEADLINE: Duration = Duration::from_secs(30);
const CATALOG_ATTEMPTS: usize = 16;

// The product still owns its real OpenSSH clients. Limit this adapter to the
// canonical explicit configuration and the product's POSIX remote command.
// Redirect HOME *before* bootstrap so even the helper cache is disposable.
const SSH_ADAPTER: &str = r#"#!/bin/sh
set -eu
test "$#" -ge 4
while [ "$1" != "-F" ]; do
    test "$#" -gt 4
    case "$1" in
        -T|-x) shift ;;
        -o) shift 2 ;;
        *) exit 2 ;;
    esac
done
test "$#" -eq 5
test "$2" = "$ANYWORK_SSH_LIVE_CONFIG"
test "$3" = --
test "$4" = anywork-ssh-live
case "$5" in 'exec /bin/sh -c '*) ;; *) exit 2 ;; esac
root=$ANYWORK_SSH_LIVE_CHILD_ROOT
record=
case "$5" in
    *" --stdio'") record="printf '%s\n' \"\$\$\" >> '$root/helper.pids';" ;;
esac
exec "$ANYWORK_SSH_LIVE_REAL_SSH" -T -x -F "$2" \
    -o BatchMode=yes -o StrictHostKeyChecking=yes -o ConnectTimeout=15 \
    -o ClearAllForwardings=yes -o ControlMaster=no -o ControlPersist=no \
    -o ProxyCommand=false \
    -S "$ANYWORK_SSH_LIVE_SOCKET" -- "$4" \
    "HOME='$root/home'; TMPDIR='$root/tmp'; XDG_CONFIG_HOME='$root/home/.config'; XDG_CACHE_HOME='$root/home/.cache'; XDG_DATA_HOME='$root/home/.local/share'; XDG_STATE_HOME='$root/home/.local/state'; export HOME TMPDIR XDG_CONFIG_HOME XDG_CACHE_HOME XDG_DATA_HOME XDG_STATE_HOME; $record $5"
"#;

const CHECK_REMOTE_PROCESSES: &str = r#"
import json
from pathlib import Path
import sys
import time

root = Path(sys.argv[1])
mode = sys.argv[2]

if mode.isdecimal():
    # Check the replacement LSP process while the new SSH connection is still up.
    processes = [(int(mode), "lsp")]
else:
    helper_log = root / "helper.pids"
    lsp_log = root / "lsp.jsonl"
    helpers = {int(pid) for pid in helper_log.read_text().split()} if helper_log.exists() else set()
    entries = [json.loads(line) for line in lsp_log.read_text().splitlines()] if lsp_log.exists() else []
    servers = {entry["pid"] for entry in entries if entry.get("method") == "fixture/start"}
    if mode == "completed" and (len(helpers) != 2 or len(servers) < 2):
        raise SystemExit(f"missing fixture process witnesses: helper={helpers}, lsp={servers}")
    processes = [(pid, "helper") for pid in helpers] + [(pid, "lsp") for pid in servers]

def still_running(pid, role):
    try:
        args = Path(f"/proc/{pid}/cmdline").read_bytes().split(b"\0")
    except FileNotFoundError:
        return False
    if role == "helper":
        return args[0].startswith(str(root / "home/.anywork/remote-helper").encode() + b"/")
    return str(root / "lsp_fixture.py").encode() in args

deadline = time.monotonic() + 15
while True:
    alive = [(pid, role) for pid, role in processes if still_running(pid, role)]
    if not alive:
        break
    if time.monotonic() >= deadline:
        raise SystemExit(f"fixture processes still running: {alive}")
    time.sleep(0.05)
"#;

struct Ssh {
    executable: PathBuf,
    config: PathBuf,
}

impl Ssh {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .arg("-F")
            .arg(&self.config)
            .args([
                "-T",
                "-x",
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "ClearAllForwardings=yes",
                "-o",
                "ControlPersist=no",
                "-o",
                "ForkAfterAuthentication=no",
            ])
            .stdin(Stdio::null())
            .kill_on_drop(true);
        command
    }

    async fn run(&self, script: &str) -> Result<String> {
        let mut cmd = self.command();
        cmd.args(["-o", "ControlPath=none", "--", ALIAS, script]);
        checked_output(cmd).await
    }

    async fn open_master(&self, socket: &Path) -> Result<Child> {
        let mut master = self
            .command()
            .args(["-M", "-N"])
            .arg("-S")
            .arg(socket)
            .args(["--", ALIAS])
            .spawn()
            .context("start the test-owned OpenSSH master")?;
        let ready = tokio::time::timeout(SSH_DEADLINE, async {
            loop {
                if let Some(status) = master.try_wait()? {
                    anyhow::bail!("test-owned SSH master exited before ready: {status}");
                }
                if socket.exists() {
                    let mut check = self.command();
                    check
                        .args(["-O", "check", "-S"])
                        .arg(socket)
                        .args(["--", ALIAS]);
                    checked_output(check).await?;
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .context("test-owned SSH master did not get ready")
        .and_then(|result| result);
        if let Err(error) = ready {
            let stopped = master.kill().await;
            return Err(error.context(format!("SSH master cleanup: {stopped:?}")));
        }
        Ok(master)
    }
}

async fn checked_output(mut command: Command) -> Result<String> {
    let output = tokio::time::timeout(SSH_DEADLINE, command.output())
        .await
        .context("SSH fixture command timed out")??;
    ensure!(
        output.status.success(),
        "SSH fixture command exited {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?
        .trim_end_matches('\n')
        .to_owned())
}

fn required(name: &str) -> Result<OsString> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .with_context(|| format!("selected SSH test requires {name}"))
}

fn ssh_executable() -> Result<PathBuf> {
    for dir in std::env::split_paths(&required("PATH")?) {
        let path = dir.join("ssh");
        if let Ok(metadata) = path.metadata()
            && metadata.is_file()
            && metadata.permissions().mode() & 0o111 != 0
        {
            return Ok(path.canonicalize()?);
        }
    }
    anyhow::bail!("selected SSH test requires OpenSSH on PATH")
}

fn validate_root(root: &str) -> Result<()> {
    ensure!(
        root.strip_prefix(PREFIX).is_some_and(|suffix| {
            suffix.len() == 10 && suffix.bytes().all(|ch| ch.is_ascii_alphanumeric())
        }),
        "unexpected remote mktemp directory: {root:?}"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "external SSH; requires ANYWORK_SSH_LIVE_CONFIG and ANYWORK_SSH_LIVE_HELPERS"]
async fn ssh_disconnect_reconnect_delete_same_session() -> Result<()> {
    let config = PathBuf::from(required(CONFIG)?).canonicalize()?;
    ensure!(
        config.is_file(),
        "{CONFIG} must name a dedicated config file"
    );
    let bundle = PathBuf::from(required(BUNDLE)?).canonicalize()?;
    for file in ["pl-remote-helper.zst", "pl-remote-helper.metadata.json"] {
        ensure!(
            bundle.join(ARM64).join(file).is_file(),
            "{BUNDLE} is missing {ARM64}/{file}"
        );
    }
    if let Ok(root) = std::env::var(CHILD) {
        validate_root(&root)?;
        let ssh = Ssh {
            executable: PathBuf::from(required("ANYWORK_SSH_LIVE_REAL_SSH")?),
            config,
        };
        let socket = PathBuf::from(required("ANYWORK_SSH_LIVE_SOCKET")?);
        run_runtime(&ssh, &socket, &root, bundle).await?;
        std::fs::write(socket.with_file_name(COMPLETED), b"ok")?;
        return Ok(());
    }
    let ssh = Ssh {
        executable: ssh_executable()?,
        config,
    };
    ensure!(
        ssh.run("uname -s; uname -m; command -v python3")
            .await?
            .starts_with("Linux\naarch64\n"),
        "fixture requires Linux aarch64 and python3"
    );
    // Keep the private Unix socket short even if the checkout/TMPDIR has a long path.
    let local = tempfile::Builder::new()
        .prefix("anywork-ssh-live-")
        .tempdir_in("/tmp")?;
    let adapter = local.path().join("ssh");
    std::fs::write(&adapter, SSH_ADAPTER)?;
    std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o700))?;
    let path = std::env::join_paths(
        std::iter::once(local.path().to_owned()).chain(std::env::split_paths(&required("PATH")?)),
    )?;
    let root = ssh
        .run("umask 077; mktemp -d /tmp/anywork-ssh-live-XXXXXXXXXX")
        .await?;
    validate_root(&root)?;
    eprintln!("disposable SSH fixture: {root}");
    let result = async {
        prepare_remote(&ssh, &root).await?;
        // Modify only the child test's PATH; no global environment mutation and
        // no production injection hook or fake transport.
        let status = Command::new(std::env::current_exe()?)
            .args(["--ignored", "--exact", TEST, "--nocapture"])
            .env("PATH", path)
            .env(CONFIG, &ssh.config)
            .env(BUNDLE, bundle)
            .env(CHILD, &root)
            .env("ANYWORK_SSH_LIVE_REAL_SSH", &ssh.executable)
            .env("ANYWORK_SSH_LIVE_SOCKET", local.path().join("mux"))
            .kill_on_drop(true)
            .status()
            .await?;
        ensure!(status.success(), "isolated runtime test exited {status}");
        ensure!(
            local.path().join(COMPLETED).is_file(),
            "isolated runtime test did not complete; check the exact libtest selector"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    // Use an independent client; cleanup must not rely on the broken/reconnected transport.
    let cleanup = ssh
        .run(&format!(
            "set -eu; test -d '{root}'; test ! -L '{root}'; rm -rf -- '{root}'; test ! -e '{root}'"
        ))
        .await;
    result.map_err(|error| error.context(format!("remote fixture cleanup: {cleanup:?}")))?;
    cleanup?;
    Ok(())
}

async fn prepare_remote(ssh: &Ssh, root: &str) -> Result<()> {
    let lsp_peer = include_str!("../../pl-tool/tests/support/lsp_fixture.py");
    ssh.run(&format!(
        "set -eu; umask 077; cd '{root}'; mkdir -p home tmp project/.anywork/lsp; \
         printf 'source document\\n' > project/source.fixture; \
         cat > lsp_fixture.py <<'ANYWORK_PY'\n{lsp_peer}\nANYWORK_PY\n\
         cat > project/.anywork/lsp/fixture.toml <<'ANYWORK_TOML'\n\
         schema_version = 1\nid = 'fixture'\ncommand = 'python3'\n\
         args = ['-u', '{root}/lsp_fixture.py', '{root}/lsp.jsonl']\n\
         language_ids = ['fixture']\nextensions = ['fixture']\noperations = ['hover']\n\
         ANYWORK_TOML"
    ))
    .await?;
    Ok(())
}

fn tool_turn(steps: &mut Vec<Step>, name: &str, tool: &str, args: Value, witness: &str) {
    let discover = format!("{name}-discover");
    let call = format!("{name}-tool");
    steps.push(support::prompt_step(
        name,
        steps.len(),
        support::tool_reply("api", &discover, json!({"full":true,"ids":[tool]})),
    ));
    after(
        steps,
        &discover,
        tool,
        support::program_reply(tool, &call, args),
    );
    after(steps, &call, witness, support::text_reply("done", name));
}

fn after(steps: &mut Vec<Step>, call: &str, witness: &str, reply: Reply) {
    steps.push(Step::tool_output(
        Protocol::ResponsesHttp,
        call,
        witness,
        steps.len(),
        reply,
    ));
}

fn hover_probe_name(phase: &str, attempt: usize) -> String {
    format!("{phase}-catalog-{attempt}")
}

fn hover_probes(steps: &mut Vec<Step>, phase: &str) {
    let args = json!({
        "languageId":"fixture", "serverId":"fixture", "operation":"hover",
        "filePath":"source.fixture", "line":1, "character":1
    });
    let source = pl_provider_fixture::source_with_args(
        r#"
local query = rawget(tools, "lsp_query")
if query == nil then return {sshLiveProbe = "notBound"} end
return {sshLiveProbe = "called", hover = query(args)}
"#,
        &args,
    );
    // The LSP projection can become available before the Thread directory installs
    // the new bindings. Probe the frozen bindings, and execute the hover on the
    // first successful round trip. Only an absent binding is eligible for retry.
    for attempt in 0..CATALOG_ATTEMPTS {
        let prompt = hover_probe_name(phase, attempt);
        let discover = format!("{prompt}-discover");
        let call = format!("{prompt}-tool");
        steps.push(
            support::prompt_step(
                &prompt,
                steps.len(),
                support::tool_reply("api", &discover, json!({"full":true,"ids":["lsp_query"]})),
            )
            .optional(),
        );
        steps.push(
            Step::tool_output(
                Protocol::ResponsesHttp,
                &discover,
                "\"tools\"",
                steps.len(),
                support::tool_reply("run_code", &call, json!({"input":source})),
            )
            .optional(),
        );
        steps.push(
            Step::tool_output(
                Protocol::ResponsesHttp,
                &call,
                "\"sshLiveProbe\"",
                steps.len(),
                support::text_reply("catalog probed", &format!("{prompt}-done")),
            )
            .optional(),
        );
    }
}

fn provider_script(project: &str) -> Vec<Step> {
    let mut steps = Vec::new();
    for (name, writes, hover) in [
        ("before", "printf before > before.witness", true),
        ("neighbor", "printf keep > neighbor.witness", false),
        (
            "after",
            "test \"$(cat before.witness)\" = before && printf after > after.witness",
            true,
        ),
        (
            "neighbor-after",
            "test \"$(cat neighbor.witness)\" = keep && printf alive > neighbor-after.witness",
            false,
        ),
    ] {
        let result = format!("{name}-confirmed");
        tool_turn(
            &mut steps,
            name,
            "exec",
            json!({"command":format!(
                "test \"$(pwd -P)\" = '{project}' && {writes} && printf '%s' '{result}'"
            )}),
            &result,
        );
        if hover {
            hover_probes(&mut steps, &format!("{name}-hover"));
        }
    }
    steps
}

async fn wait_event(reader: &HistoryReader, kind: HistoryEventKind) -> Result<HistoryEventRecord> {
    tokio::time::timeout(SSH_DEADLINE, async {
        let mut cut = reader.capture().await?;
        loop {
            let mut cursor = None;
            loop {
                let page = reader
                    .timeline_page(Some(cut.clone()), cursor, Default::default())
                    .await?;
                if let Some(item) = page
                    .entries
                    .into_iter()
                    .find(|item| item.event.kind == kind)
                {
                    return Ok::<_, anyhow::Error>(item.event);
                }
                let Some(next) = page.next else { break };
                cursor = Some(next);
            }
            cut = reader.wait_changed(cut).await?;
        }
    })
    .await
    .with_context(|| format!("session never observed {kind:?}"))?
}

async fn hover(env: &support::Environment, thread: &str, prompt: &str) -> Result<()> {
    let lsp = env
        .runtime
        .lsp()
        .observe_thread(thread.to_owned(), Default::default())
        .await?;
    tokio::time::timeout(SSH_DEADLINE, async {
        loop {
            let snapshot = lsp
                .next()
                .await?
                .context("Thread LSP observation closed")?
                .value;
            if snapshot.binding_id.is_some()
                && snapshot.servers.iter().any(|server| {
                    server.id == "fixture"
                        && matches!(
                            server.state,
                            pl_studio_runtime::StudioLspServerState::Available(_)
                        )
                })
            {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .context("remote fixture LSP never became ready")??;
    for attempt in 0..CATALOG_ATTEMPTS {
        let probe = hover_probe_name(prompt, attempt);
        support::submit(env, thread, &probe).await?;
        let receipt = support::receipt(&env.root_provider, &format!("{probe}-tool"))?;
        match receipt["sshLiveProbe"].as_str() {
            Some("notBound") => continue,
            Some("called") => {
                let hover = &receipt["hover"];
                ensure!(
                    hover["success"] == true
                        && hover["operation"] == "hover"
                        && hover["serverId"] == "fixture"
                        && hover["result"] == "fixture hover"
                        && hover["resultCount"] == 1,
                    "{probe}: unexpected hover receipt: {receipt}"
                );
                return Ok(());
            }
            _ => anyhow::bail!("{probe}: unexpected catalog probe receipt: {receipt}"),
        }
    }
    anyhow::bail!("{prompt}: lsp_query never became callable in {CATALOG_ATTEMPTS} Thread probes")
}

fn check_shutdown(
    report: &StudioShutdownReport,
    lost_executor: Option<&str>,
    diagnostics: &str,
) -> Result<()> {
    use ShutdownResourceDomain as Domain;

    ensure!(report.persistence == StudioPendingPersistence::Drained);
    for domain in [Domain::ProductDatabase, Domain::CallsDatabase] {
        ensure!(
            report.resources.iter().any(|entry| {
                entry.resource.domain == domain
                    && entry.operation == ShutdownOperation::Close
                    && entry.status == CloseStatus::Closed
                    && entry.release == ReleaseState::Released
            }),
            "exit report did not confirm closure of {domain:?}"
        );
    }
    if report.is_clean() {
        ensure!(report.issues.is_empty());
        for domain in [Domain::Lsp, Domain::Ssh, Domain::LocalExecutor] {
            ensure!(
                report
                    .resources
                    .iter()
                    .any(|entry| entry.resource.domain == domain),
                "clean exit is missing {domain:?} resource evidence"
            );
        }
        ensure!(report.resources.iter().all(|resource| {
            resource.status == CloseStatus::Closed
                && resource.release == ReleaseState::Released
                && resource.issues.is_empty()
                && resource.blocked_by.is_empty()
        }));
        return Ok(());
    }

    ensure!(report.outcome == StudioShutdownOutcome::Degraded);
    let executor = lost_executor.context("degraded without the injected SSH loss")?;
    // The aggregate exit issue is redacted. Corroborate it with the original
    // partition owner's diagnosis, not just an internal error in lspStop.
    let retirement: Vec<_> = diagnostics
        .lines()
        .filter(|line| line.contains("LSP execution partition reclamation"))
        .collect();
    ensure!(
        retirement.len() == 1
            && retirement[0]
                .split_whitespace()
                .any(|field| field == format!("executor_id={executor}"))
            && retirement[0]
                .split_whitespace()
                .any(|field| field == "reason=\"release_unconfirmed\"")
            && retirement[0]
                .split_whitespace()
                .find_map(|field| field.strip_prefix("issue_count="))
                .and_then(|count| count.parse::<usize>().ok())
                .is_some_and(|count| count > 0),
        "missing exact old-executor retirement evidence: {retirement:?}"
    );

    let [issue] = report.issues.as_slice() else {
        anyhow::bail!("expected exactly one old LSP issue");
    };
    ensure!(issue.stage == "lspStop" && issue.code == "internal" && !issue.retryable);
    ensure!(!issue.correlation_id.is_empty());
    let mut lsp = report.resources.iter().filter(|entry| {
        entry.resource.domain == Domain::Lsp && entry.resource.owner_id == "lspStop"
    });
    let old = lsp.next().context("no lspStop resource in exit report")?;
    ensure!(lsp.next().is_none());
    ensure!(
        old.operation == ShutdownOperation::Close
            && old.status == CloseStatus::Failed
            && old.release == ReleaseState::Unknown
            && old.blocked_by.is_empty()
    );
    let [cause] = old.issues.as_slice() else {
        anyhow::bail!("expected exactly one cause on the lspStop resource");
    };
    ensure!(
        cause.code == ShutdownIssueCode::Unclassified
            && cause.source_code.as_deref() == Some(issue.code.as_str())
            && cause.correlation_id.as_deref() == Some(issue.correlation_id.as_str())
            && cause.message == issue.message
            && !cause.retryable
    );

    let mut dependencies = [
        (Domain::Ssh, "ssh", false),
        (Domain::LocalExecutor, "executor", false),
        (Domain::Observation, "lspStopped", false),
    ];
    for resource in &report.resources {
        if std::ptr::eq(resource, old) {
            continue;
        }
        if let Some((_, _, seen)) = dependencies.iter_mut().find(|(domain, owner, _)| {
            *domain == resource.resource.domain && *owner == resource.resource.owner_id
        }) {
            ensure!(
                !*seen
                    && resource.operation == ShutdownOperation::Close
                    && resource.status == CloseStatus::Blocked
                    && resource.release == ReleaseState::Retained
                    && resource.blocked_by.as_slice() == std::slice::from_ref(&old.resource)
                    && resource.issues.is_empty(),
                "incorrect dependency on the retained LSP owner: {resource:?}"
            );
            *seen = true;
        } else {
            ensure!(
                resource.status == CloseStatus::Closed
                    && resource.release == ReleaseState::Released
                    && resource.blocked_by.is_empty()
                    && resource.issues.is_empty(),
                "unrelated shutdown anomaly: {resource:?}"
            );
        }
    }
    ensure!(dependencies.iter().all(|(_, _, seen)| *seen));
    println!("Degraded exit confirmed only for retired SSH LSP executor {executor}");
    Ok(())
}

async fn verify_peer_requests(ssh: &Ssh, root: &str, project: &str) -> Result<u64> {
    let log = ssh.run(&format!("cat '{root}/lsp.jsonl'")).await?;
    let mut peer = None;
    let mut queried = Vec::new();
    for line in log.lines() {
        let event: Value = serde_json::from_str(line)?;
        if event["method"] == "fixture/start" {
            peer = event["pid"].as_u64();
        } else if event["method"] == "textDocument/hover" {
            ensure!(
                event["params"]["position"] == json!({"line":0, "character":0})
                    && event["params"]["textDocument"]["uri"]
                        == format!("file://{project}/source.fixture"),
                "unexpected request from the real LSP client: {event}"
            );
            queried.push(peer.context("hover without a recorded fixture process")?);
        }
    }
    match queried.as_slice() {
        [before, after] if before != after => Ok(*after),
        _ => anyhow::bail!(
            "expected one remote hover on each of two server processes, got {queried:?}"
        ),
    }
}

async fn wait_remote_processes(ssh: &Ssh, root: &str, mode: &str) -> Result<()> {
    ssh.run(&format!(
        "python3 - '{root}' '{mode}' <<'ANYWORK_PY'\n{CHECK_REMOTE_PROCESSES}\nANYWORK_PY"
    ))
    .await?;
    Ok(())
}

async fn lsp_executor(runtime: &StudioRuntime, project: &str) -> Result<String> {
    let lsp = runtime.lsp().observe(Default::default());
    tokio::time::timeout(SSH_DEADLINE, async {
        loop {
            let snapshot = lsp
                .next()
                .await?
                .context("workspace LSP observation closed")?
                .value;
            if let Some(executor) = snapshot
                .state
                .value()
                .and_then(|health| {
                    health
                        .workspaces
                        .iter()
                        .find(|entry| entry.workspace_root == project)
                })
                .and_then(|entry| entry.executor_id.clone())
            {
                return Ok::<_, anyhow::Error>(executor);
            }
        }
    })
    .await
    .context("no executor identity for the first SSH LSP partition")?
}

async fn run_runtime(ssh: &Ssh, socket: &Path, root: &str, bundle: PathBuf) -> Result<()> {
    let logs = diagnostic_capture::DiagnosticCapture::default();
    tracing::subscriber::set_global_default(logs.subscriber("off,pl_lsp::runtime::registry=warn"))?;
    let project = format!("{root}/project");
    let mut env = support::Environment::new(provider_script(&project), vec![]).await?;
    let (mut master, mut reconnected_master) = (None, None);
    let mut lost_executor = None;
    let mut new_lsp_pid = None;
    let result = async {
        master = Some(ssh.open_master(socket).await?);
        env.runtime.shutdown_runtime().await?;
        env.runtime = Box::pin(StudioRuntime::initialize(pl_studio_runtime::StudioRuntimeOptions {
            ssh_config: Some(SshConfigFile::at(ssh.config.clone())),
            helper_source: RemoteHelperSource::Bundled(bundle),
            ..support::Environment::options(&env.home)
        })).await?;
        env.project = env.runtime.ssh().open_remote_project(ALIAS, project.clone()).await?;
        let thread = env.start(ThreadWorkspaceMode::Local, "before").await?.thread.id;
        support::completed(&env, &thread, "before").await?;
        hover(&env, &thread, "before-hover").await?;
        let initial_executor = lsp_executor(&env.runtime, &project).await?;
        let neighbor = env.start(ThreadWorkspaceMode::Local, "neighbor").await?.thread.id;
        support::completed(&env, &neighbor, "neighbor").await?;
        ensure!(thread != neighbor);

        let session_root = SessionFiles::new(&thread).root();
        let neighbor_root = SessionFiles::new(&neighbor).root();
        ssh.run(&format!(
            "cd '{project}' && test \"$(cat before.witness)\" = before && test ! -e after.witness \
             && test -d '{}' && test -d '{}'",
            session_root.display(), neighbor_root.display()
        )).await?;

        let reader = env.runtime.sessions().open_history_reader(&thread, HISTORY_PROTOCOL_VERSION).await?;
        let incident = async {
            // Only this test's foreground OpenSSH master is killed and reaped.
            master.as_mut().context("missing original SSH master")?.kill().await?;
            match std::fs::remove_file(socket) {
                Ok(()) => (),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(error.into()),
            }
            let lost = wait_event(&reader, HistoryEventKind::ConnectionDisconnected).await?;
            let data = decode_event_envelope(&lost)?.data;
            ensure!(data["scope"] == "ssh" && data["target"] == ALIAS && data["code"] == "sshDisconnected");
            lost_executor = Some(initial_executor);
            reconnected_master = Some(ssh.open_master(socket).await?);
            let ready = env.runtime.ssh().reconnect_server(ALIAS).await?;
            ensure!(matches!(ready.state, SshConnectionState::Ready { architecture, .. } if architecture == "aarch64"));
            let restored = wait_event(&reader, HistoryEventKind::ConnectionReconnected).await?;
            ensure!(lost.entity_id.is_some() && lost.entity_id == restored.entity_id);
            Ok::<_, anyhow::Error>(())
        }
        .await;
        reader.close().await;
        incident?;

        support::submit(&env, &thread, "after").await?;
        hover(&env, &thread, "after-hover").await?;
        ssh.run(&format!(
            "cd '{project}' && test \"$(cat after.witness)\" = after"
        )).await?;
        new_lsp_pid = Some(verify_peer_requests(ssh, root, &project).await?);
        let deleted = env.runtime.delete_thread("ssh-live-delete".into(), thread.clone()).await?
            .context("delete returned no result for the existing SSH session")?;
        ensure!(deleted.result.deleted_root_id == thread);
        ensure!(deleted.result.deleted_thread_ids == std::slice::from_ref(&thread));
        ensure!(env.runtime.thread_snapshot(&thread).await.is_err());
        support::submit(&env, &neighbor, "neighbor-after").await?;
        ssh.run(&format!(
            "cd '{project}' && test ! -e '{}' && test -d '{}' \
             && test \"$(cat neighbor-after.witness)\" = alive \
             && test \"$(cat source.fixture)\" = 'source document'",
            session_root.display(), neighbor_root.display()
        )).await?;
        Ok::<_, anyhow::Error>(())
    }.await;
    let completed = result.is_ok();
    let report = env.runtime.shutdown_runtime_for_exit(30_000, vec![]).await;
    let shutdown = logs
        .text()
        .and_then(|text| check_shutdown(&report, lost_executor.as_deref(), &text))
        .with_context(|| format!("exit report: {report:#?}"));
    let new_lsp_stopped = match new_lsp_pid {
        Some(pid) => wait_remote_processes(ssh, root, &pid.to_string()).await,
        None => Ok(()),
    };
    let finished = env.finish_after_shutdown(result, shutdown).await;
    // A blocked shutdown stage cannot establish release of the new SSH channel.
    // The harness owns both masters and reaps them even on a failed assertion.
    let first_stop = stop_master(master).await;
    let second_stop = stop_master(reconnected_master).await;
    let remote_stop =
        wait_remote_processes(ssh, root, if completed { "completed" } else { "partial" }).await;
    let cleanup = format!(
        "fixture cleanup: new LSP before transport cleanup={new_lsp_stopped:?}, original={first_stop:?}, reconnect={second_stop:?}, remote={remote_stop:?}"
    );
    finished
        .and(
            new_lsp_stopped.context("replacement LSP was not reclaimed before fixture SSH cleanup"),
        )
        .and(first_stop)
        .and(second_stop)
        .and(remote_stop)
        .context(cleanup)?;
    println!("SSH loss/reconnect, same-session tool and LSP, and isolated deletion witnessed");
    Ok(())
}

async fn stop_master(master: Option<Child>) -> Result<()> {
    if let Some(mut master) = master {
        master.kill().await?;
    }
    Ok(())
}
