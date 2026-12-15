//! Discovery is a desktop command. It never installs packages, calls a tool, or
//! replaces a user-owned document. A later edit wins over an in-flight probe.
use super::StudioRuntime;
use crate::config::{
    canonical_document_ref,
    mcp::{COMPUTER_USE_ID, computer_use_config},
};
use crate::{
    CreateMcpDocumentRequest, McpDocumentError, McpFileSpecV1, McpFileV1, McpScope,
    UpdateMcpDocumentRequest,
};
use anyhow::{Context, Result, bail, ensure};
use pl_tool::mcp::{McpConnectRequest, McpConnector};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComputerUseDetection {
    Unsupported,
    NotFound,
    Disabled,
    Configured { command: String, version: String },
}

fn installed_launchers() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        let cli = "resources/runtime/cli/bin/dsh.cmd";
        if let Ok(uninstall) = windows_registry::CURRENT_USER
            .open(r"Software\Microsoft\Windows\CurrentVersion\Uninstall")
            && let Ok(keys) = uninstall.keys()
        {
            for name in keys {
                if let Ok(key) = uninstall.open(name)
                    && key
                        .get_string("DisplayName")
                        .is_ok_and(|n| n == "DeepSeek Harness")
                    && let Ok(root) = key.get_string("InstallLocation")
                {
                    paths.push(PathBuf::from(root).join(cli));
                }
            }
        }
        if let Some(local) = dirs::data_local_dir() {
            paths.push(local.join("Programs/DeepSeek Harness").join(cli));
        }
        if let Some(roaming) = dirs::data_dir() {
            paths.push(roaming.join("npm/dsh.cmd"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let app = "Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh";
        paths.push(Path::new("/").join(app));
        if let Some(home) = dirs::home_dir() {
            paths.push(home.join(app));
        }
        paths.push(PathBuf::from("/usr/local/bin/dsh"));
    }
    if let Ok(found) = which::which_all_global("dsh") {
        paths.extend(found);
    }
    paths.retain(|p| p.is_absolute() && p.is_file() && is_dsh_launcher(p));
    paths
}

/// Avoid invoking an unrelated command named dsh (including the distributed shell).
fn is_dsh_launcher(path: &Path) -> bool {
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    if path.ends_with("runtime/cli/bin/dsh.cmd") || path.ends_with("runtime/cli/bin/dsh") {
        return path.ancestors().nth(4).is_some_and(|root| {
            root.join("app.asar").is_file()
                && (root.join("../DeepSeek Harness.exe").is_file()
                    || root.join("../MacOS/DeepSeek Harness").is_file())
        });
    }
    let Some(dir) = path.parent() else {
        return false;
    };
    let manifest = if path.ends_with("lib/bin.js") {
        dir.join("../package.json")
    } else {
        dir.join("node_modules/@deepseek-ai/dsh/package.json")
    };
    std::fs::read(manifest)
        .ok()
        .and_then(|data| serde_json::from_slice::<serde_json::Value>(&data).ok())
        .is_some_and(|m| {
            m["name"] == "@deepseek-ai/dsh"
                && m["bin"]["dsh"]
                    .as_str()
                    .is_some_and(|s| s.trim_start_matches("./") == "lib/bin.js")
        })
}

async fn probe(command: &str, shutdown: &CancellationToken) -> Result<String> {
    let connector = McpConnector::default();
    let cancel = shutdown.child_token();
    let request = McpConnectRequest {
        server_id: COMPUTER_USE_ID.into(),
        server: computer_use_config(command.to_owned(), true, ""),
    };
    let connect = connector.connect_cancellable(request, cancel.clone());
    tokio::pin!(connect);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    let connection = match tokio::time::timeout_at(deadline, &mut connect).await {
        Ok(connection) => connection?,
        Err(_) => {
            cancel.cancel();
            if let Ok(connection) = connect.await {
                connection.close().await?;
            }
            bail!("DeepSeek Harness initialization timed out");
        }
    };
    let checked = async {
        // The same connector checks the provider identity and all three
        // capabilities here, during real startup and on subsequent refreshes.
        tokio::select! {
            _ = cancel.cancelled() => bail!("Discovery cancelled"),
            result = tokio::time::timeout_at(deadline, connection.list_tools()) => result??,
        };
        connection
            .peer()
            .peer_info()
            .and_then(|p| p.server_info.clone())
            .map(|info| info.version)
            .context("Missing MCP server identity")
    }
    .await;
    connection.close().await?;
    checked
}

impl super::StudioFilesHandle<'_> {
    pub async fn detect_computer_use(
        self,
        selected: Option<String>,
        automatic: bool,
    ) -> Result<ComputerUseDetection> {
        if !cfg!(any(windows, target_os = "macos")) {
            return Ok(ComputerUseDetection::Unsupported);
        }
        self.runtime
            .detect_installed_computer_use(selected, automatic)
            .await
    }
}

impl StudioRuntime {
    async fn detect_installed_computer_use(
        &self,
        selected: Option<String>,
        automatic: bool,
    ) -> Result<ComputerUseDetection> {
        let document = canonical_document_ref(&McpScope::Host, COMPUTER_USE_ID)?;
        let current = match self.mcp().read_document(&document) {
            Ok(content) => Some(content),
            Err(McpDocumentError::NotFound(_)) => None,
            Err(error) => return Err(error.into()),
        };
        let mut candidates = vec![];
        let mut enabled = true;
        if let Some(content) = &current {
            let file = McpFileV1::parse_and_validate(&content.raw_toml, &McpScope::Host)?;
            let McpFileSpecV1::ComputerUse {
                enabled: active,
                command,
                ..
            } = file.spec
            else {
                bail!("MCP id dsh_cua is already used by a custom server");
            };
            if automatic && !active {
                return Ok(ComputerUseDetection::Disabled);
            }
            enabled = active;
            candidates.push(PathBuf::from(command));
        }
        if let Some(command) = selected {
            let path = PathBuf::from(command);
            ensure!(
                path.is_absolute()
                    && path.is_file()
                    && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                        ["dsh", "dsh.cmd", "dsh.exe"]
                            .iter()
                            .any(|name| n.eq_ignore_ascii_case(name))
                    }),
                "Choose the installed dsh executable"
            );
            candidates = vec![path];
        } else {
            candidates.extend(tokio::task::spawn_blocking(installed_launchers).await?);
        }
        let shutdown = self.lifecycle.observations.readers_cancellation();
        let mut seen = std::collections::HashSet::new();
        let mut last_error = None;
        for path in candidates {
            ensure!(!shutdown.is_cancelled(), "Discovery cancelled");
            if !seen.insert(path.clone()) {
                continue;
            }
            let command = path
                .into_os_string()
                .into_string()
                .map_err(|_| anyhow::anyhow!("Invalid dsh path"))?;
            let version = match probe(&command, &shutdown).await {
                Ok(version) => version,
                Err(error) => {
                    last_error = Some(error);
                    continue;
                }
            };
            ensure!(!shutdown.is_cancelled(), "Discovery cancelled");
            let file = McpFileV1 {
                id: COMPUTER_USE_ID.into(),
                schema_version: crate::config::MCP_DOCUMENT_SCHEMA_VERSION,
                spec: McpFileSpecV1::ComputerUse {
                    enabled,
                    command: command.clone(),
                    version: version.clone(),
                },
            };
            if let Some(content) = &current {
                let raw_toml = file.render_edit(&McpScope::Host, &content.raw_toml)?;
                if raw_toml != content.raw_toml {
                    self.mcp()
                        .update_document(&UpdateMcpDocumentRequest {
                            document,
                            expected_revision: content.revision,
                            raw_toml,
                        })
                        .await?;
                }
            } else {
                self.mcp()
                    .create_document(&CreateMcpDocumentRequest {
                        scope: McpScope::Host,
                        id: file.id.clone(),
                        raw_toml: file.encode()?,
                    })
                    .await?;
            }
            return Ok(ComputerUseDetection::Configured { command, version });
        }
        match last_error {
            Some(error) => Err(error),
            None => Ok(ComputerUseDetection::NotFound),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::runtime::thread_service::test_support::options;

    #[test]
    fn computer_use_probe_checks_the_installation_before_starting_a_path_entry() -> Result<()> {
        let root = tempfile::tempdir()?;
        let launcher = root.path().join("dsh");
        std::fs::write(&launcher, "")?;
        assert!(!is_dsh_launcher(&launcher));
        let package = root.path().join("node_modules/@deepseek-ai/dsh");
        std::fs::create_dir_all(&package)?;
        std::fs::write(
            package.join("package.json"),
            r#"{"name":"@deepseek-ai/dsh","bin":{"dsh":"lib/bin.js"}}"#,
        )?;
        assert!(is_dsh_launcher(&launcher));

        let resources = root.path().join("resources");
        let desktop = resources.join("runtime/cli/bin/dsh.cmd");
        std::fs::create_dir_all(desktop.parent().unwrap())?;
        std::fs::write(&desktop, "")?;
        assert!(!is_dsh_launcher(&desktop));
        std::fs::write(resources.join("app.asar"), "")?;
        std::fs::write(root.path().join("DeepSeek Harness.exe"), "")?;
        assert!(is_dsh_launcher(&desktop));
        Ok(())
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[tokio::test]
    #[ignore = "requires a local DeepSeek Harness installation with cua-mcp"]
    async fn computer_use_probes_installed_harness() -> Result<()> {
        let root = tempfile::tempdir()?;
        let home = root.path().join("home");
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let ComputerUseDetection::Configured { command, version } =
            runtime.files().detect_computer_use(None, true).await?
        else {
            bail!("No installed dsh launcher found");
        };
        assert!(!version.is_empty());
        assert!(Path::new(&command).is_file());
        disable_and_recheck(&runtime, command).await?;
        runtime.shutdown_runtime().await?;
        drop(runtime);
        let reopened = StudioRuntime::initialize(options(&home)).await?;
        assert_eq!(
            reopened.files().detect_computer_use(None, true).await?,
            ComputerUseDetection::Disabled
        );
        reopened.shutdown_runtime().await?;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn computer_use_probe_requires_a_provider_and_preserves_an_opt_out() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir()?;
        let runtime = StudioRuntime::initialize(options(&root.path().join("home"))).await?;
        let launcher = root.path().join("dsh");
        let install = |run: bool| -> Result<()> {
            let tools = if run {
                &crate::config::mcp::COMPUTER_USE_TOOLS[..]
            } else {
                &crate::config::mcp::COMPUTER_USE_TOOLS[..1]
            };
            let peer = r#"#!/usr/bin/env python3
import json,os,sys
assert sys.argv[1:]==["--profile","cua-mcp"]
assert os.environ["DSH_CUA_CONSENT"]=="elicit" and os.environ["DSH_PERMISSION_MODE"]=="workspace-write"
for line in sys.stdin:
    msg=json.loads(line)
    if "id" not in msg: continue
    if msg["method"]=="initialize":
        assert msg["params"]["protocolVersion"]=="2025-11-25"
        result=dict(protocolVersion="2025-11-25",capabilities={"tools":{}},serverInfo=dict(name="dsh_cua",version="1.2.3"))
    else:
        assert msg["method"]=="tools/list"
        result=dict(tools=[dict(name=name,inputSchema={"type":"object"}) for name in TOOLS])
    print(json.dumps(dict(jsonrpc="2.0",id=msg["id"],result=result)),flush=True)
"#;
            std::fs::write(
                &launcher,
                peer.replace("TOOLS", &serde_json::to_string(tools)?),
            )?;
            std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o700))?;
            Ok(())
        };
        let detect =
            || runtime.detect_installed_computer_use(Some(launcher.display().to_string()), false);
        let document = canonical_document_ref(&McpScope::Host, COMPUTER_USE_ID)?;
        install(false)?;
        assert!(
            detect()
                .await
                .unwrap_err()
                .to_string()
                .contains("cua_run_code")
        );
        assert!(matches!(
            runtime.mcp().read_document(&document),
            Err(McpDocumentError::NotFound(_))
        ));
        install(true)?;
        assert!(matches!(
            detect().await?,
            ComputerUseDetection::Configured { .. }
        ));
        disable_and_recheck(&runtime, launcher.display().to_string()).await?;
        runtime.shutdown_runtime().await?;
        Ok(())
    }

    async fn disable_and_recheck(runtime: &StudioRuntime, command: String) -> Result<()> {
        let document = canonical_document_ref(&McpScope::Host, COMPUTER_USE_ID)?;
        let active = runtime.mcp().read_document(&document)?;
        assert!(active.raw_toml.contains("enabled = true"));
        runtime
            .mcp()
            .update_document(&UpdateMcpDocumentRequest {
                document: document.clone(),
                expected_revision: active.revision,
                raw_toml: active.raw_toml.replace("enabled = true", "enabled = false"),
            })
            .await?;
        let disabled = runtime.mcp().read_document(&document)?;
        assert_eq!(
            runtime.detect_installed_computer_use(None, true).await?,
            ComputerUseDetection::Disabled
        );
        assert!(matches!(
            runtime
                .detect_installed_computer_use(Some(command), false)
                .await?,
            ComputerUseDetection::Configured { .. }
        ));
        assert_eq!(
            runtime.mcp().read_document(&document)?.revision,
            disabled.revision
        );
        Ok(())
    }
}
