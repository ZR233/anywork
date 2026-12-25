//! Shared Linux-only ACP transport fixture. The peer is the sole protocol implementation.
//!
//! Runtime unit tests share the crate-root module; external test binaries may
//! include this file with `#[cfg(test)] #[path = "..."] mod acp_transport_fixture;`.
//! Keep the fixture alive through real close/shutdown; dropping an observer is not owner cleanup.
#![cfg(test)]

use anyhow::{Context, Result};
use pl_studio_runtime::*;
use pl_studio_runtime::{
    AcpSessionOpen, StudioHostKind, StudioRuntime, StudioRuntimeOptions, WorkspaceRecord,
};
use std::time::Duration;
use tokio::time::timeout;

pub const PEER: &str = include_str!("acp_business_peer.py");

pub struct AcpTransportFixture {
    pub runtime: StudioRuntime,
    pub home: tempfile::TempDir,
    pub workspace: WorkspaceRecord,
    pub revision: u64,
}

impl AcpTransportFixture {
    /// Runtime unit tests do not get Cargo's integration-test executable path
    /// for a binary owned by another package. Use only this test's target tree.
    pub fn cargo_host_mcp_binary() -> Result<std::path::PathBuf> {
        use std::path::{Path, PathBuf};
        use std::sync::OnceLock;

        static BINARY: OnceLock<std::result::Result<PathBuf, String>> = OnceLock::new();
        fn locate() -> Result<PathBuf> {
            let test = std::env::current_exe()?;
            let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            // Cargo has put unit tests both under deps/ and under
            // build/<package>/<hash>/out/. Only recognized profile ancestors
            // can select a profile; an intermediate build hash never can.
            let inferred = test.ancestors().skip(1).find(|dir| {
                matches!(
                    dir.file_name().and_then(std::ffi::OsStr::to_str),
                    Some("debug" | "release")
                )
            });
            let profile = inferred
                .and_then(Path::file_name)
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or(if cfg!(debug_assertions) {
                    "debug"
                } else {
                    "release"
                });
            let host_triple = format!("{}-unknown-linux-gnu", std::env::consts::ARCH);
            let inferred_target = inferred.and_then(Path::parent);
            let cross_target = inferred_target.and_then(Path::file_name)
                == Some(std::ffi::OsStr::new(&host_triple));
            let target = std::env::var_os("CARGO_TARGET_DIR")
                .map(|path| workspace.join(path))
                .or_else(|| {
                    inferred_target
                        .and_then(|dir| {
                            if cross_target {
                                dir.parent()
                            } else {
                                Some(dir)
                            }
                        })
                        .map(Path::to_path_buf)
                })
                .unwrap_or_else(|| workspace.join("target"));
            let profile_dir = if cross_target {
                target.join(&host_triple)
            } else {
                target.clone()
            }
            .join(profile);
            let binary = profile_dir.join(format!("pl-studio-mcp{}", std::env::consts::EXE_SUFFIX));
            // Even an existing executable may predate the current sources.
            // OnceLock amortizes Cargo's freshness check across this test binary.

            let mut cargo = std::process::Command::new(
                std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()),
            );
            cargo.current_dir(env!("CARGO_MANIFEST_DIR")).args([
                "build",
                "--locked",
                "-p",
                "pl-studio-mcp",
                "--bin",
                "pl-studio-mcp",
                "--profile",
                if profile == "debug" { "dev" } else { profile },
            ]);
            if cross_target {
                cargo.arg("--target").arg(&host_triple);
            }
            cargo.arg("--target-dir").arg(target);
            let output = cargo
                .output()
                .context("build real pl-studio-mcp for the ACP fixture")?;
            anyhow::ensure!(
                output.status.success(),
                "building pl-studio-mcp for the ACP fixture failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            anyhow::ensure!(
                binary.is_file(),
                "Cargo did not produce {}",
                binary.display()
            );
            Ok(binary)
        }
        BINARY
            .get_or_init(|| locate().map_err(|error| format!("{error:#}")))
            .as_ref()
            .cloned()
            .map_err(|error| anyhow::anyhow!("{error}"))
    }

    pub fn business_sessions(&self) -> Result<Vec<serde_json::Value>> {
        let sessions = std::fs::read_to_string(self.home.path().join("sessions"))?;
        let mut sessions = sessions
            .lines()
            .map(serde_json::from_str::<serde_json::Value>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        sessions.retain(|session| session["mcp"] == true);
        Ok(sessions)
    }

    pub async fn new(mode: &str) -> Result<Self> {
        Self::with_mcp_source(mode, pl_studio_runtime::HostMcpSource::External).await
    }

    pub async fn with_mcp_source(
        mode: &str,
        host_mcp_source: pl_studio_runtime::HostMcpSource,
    ) -> Result<Self> {
        Self::configured(mode, host_mcp_source, true).await
    }

    pub async fn disabled(mode: &str) -> Result<Self> {
        Self::configured(mode, pl_studio_runtime::HostMcpSource::External, false).await
    }

    async fn configured(
        mode: &str,
        host_mcp_source: pl_studio_runtime::HostMcpSource,
        enabled: bool,
    ) -> Result<Self> {
        let home = tempfile::tempdir()?;
        let program = home.path().join("peer.py");
        std::fs::write(&program, PEER)?;
        std::fs::write(home.path().join("mode"), mode)?;
        let workspace = home.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let isolated_home = home.path().join("peer-home");
        std::fs::create_dir(&isolated_home)?;
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            studio_home: Some(home.path().join("studio")),
            host: StudioHostKind::Test,
            host_mcp_source,
            ..StudioRuntimeOptions::desktop()
        })
        .await?;
        let workspace = runtime.open_project(&workspace).await?;
        runtime.accounts().save_acp(UpdateAcpAccountRequest {
            operation_id: "save-business-peer".into(),
            expected_document_revision: None,
            account: AcpAccountUpdate {
                billing_policy: None,
                account_id: "business-peer".into(),
                name: "Fixture peer".into(),
                enabled,
                command: Some("/usr/bin/python3".into()),
                args: Some(vec![program.to_string_lossy().into_owned()]),
                template: None,
                env: std::collections::BTreeMap::from([
                    (
                        "ACP_FIXTURE_ROOT".into(),
                        home.path().to_string_lossy().into_owned(),
                    ),
                    ("HOME".into(), isolated_home.to_string_lossy().into_owned()),
                    ("PYTHONNOUSERSITE".into(), "1".into()),
                    (
                        "XDG_CONFIG_HOME".into(),
                        isolated_home.join("config").to_string_lossy().into_owned(),
                    ),
                    (
                        "XDG_DATA_HOME".into(),
                        isolated_home.join("data").to_string_lossy().into_owned(),
                    ),
                    (
                        "XDG_CACHE_HOME".into(),
                        isolated_home.join("cache").to_string_lossy().into_owned(),
                    ),
                    (
                        "XDG_STATE_HOME".into(),
                        isolated_home.join("state").to_string_lossy().into_owned(),
                    ),
                ]),
            },
        })?;
        let revision = runtime
            .settings()
            .read()?
            .config
            .settings
            .acp_accounts
            .into_iter()
            .find(|account| account.account_id == "business-peer")
            .context("saved fixture ACP account is missing from public settings")?
            .connection_revision;
        Ok(Self {
            runtime,
            home,
            workspace,
            revision,
        })
    }

    pub async fn open(&self) -> Result<AcpSessionOpen> {
        self.open_intent(AcpOpenIntent::New).await
    }

    pub async fn open_intent(&self, intent: AcpOpenIntent) -> Result<AcpSessionOpen> {
        self.runtime
            .acp()
            .open_session(OpenAcpSessionRequest {
                account_id: "business-peer".into(),
                expected_connection_revision: self.revision,
                workspace_id: self.workspace.id.clone(),
                thread_id: None,
                intent,
            })
            .await
    }

    pub async fn ready(open: &mut AcpSessionOpen) -> Result<()> {
        let observer = open.observation.as_mut().context("original observation")?;
        timeout(Duration::from_secs(15), async {
            loop {
                match observer.recv().await.context("stream ended before ready")? {
                    AcpSessionEvent::Ready { .. } => return Ok::<_, anyhow::Error>(()),
                    AcpSessionEvent::Failed { error } => anyhow::bail!("ACP failed: {error:?}"),
                    _ => {}
                }
            }
        })
        .await?
    }

    pub fn pid(&self, name: &str) -> Result<u32> {
        Ok(std::fs::read_to_string(self.home.path().join(name))?
            .trim()
            .parse()?)
    }
}
