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
    /// Use the real Host MCP from this Cargo invocation's profile when present.
    /// A fallback build is private to this call and is removed after reading it.
    pub fn cargo_host_mcp_binary() -> Result<Vec<u8>> {
        use std::path::{Path, PathBuf};

        fn is_executable_file(path: &Path) -> bool {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                path.metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            {
                path.metadata().is_ok_and(|meta| meta.is_file())
            }
        }

        let test = std::env::current_exe()?;
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        // A binary under deps/ named pl_studio_mcp-<hash> is a libtest
        // harness, not the --stdio executable. Look beside deps/ instead.
        let profile_dir = test
            .ancestors()
            .skip(1)
            .find(|dir| dir.file_name().is_some_and(|name| name == "deps"))
            .and_then(Path::parent)
            .or_else(|| {
                test.ancestors().skip(1).find(|dir| {
                    matches!(
                        dir.file_name().and_then(std::ffi::OsStr::to_str),
                        Some("debug" | "release")
                    )
                })
            });
        let profile = if profile_dir
            .and_then(Path::file_name)
            .is_some_and(|name| name == "release")
            || (profile_dir.is_none() && !cfg!(debug_assertions))
        {
            "release"
        } else {
            "debug"
        };
        let host_triple = format!("{}-unknown-linux-gnu", std::env::consts::ARCH);
        let binary = "pl-studio-mcp";
        let binary_file = format!("{binary}{}", std::env::consts::EXE_SUFFIX);
        let target = std::env::var_os("CARGO_TARGET_DIR").map(|path| workspace.join(path));
        let candidates = std::env::var_os("CARGO_BIN_EXE_pl-studio-mcp")
            .map(PathBuf::from)
            .into_iter()
            .chain(option_env!("CARGO_BIN_EXE_pl-studio-mcp").map(PathBuf::from))
            .chain(profile_dir.map(|dir| dir.join(&binary_file)))
            .chain(target.iter().flat_map(|dir| {
                [
                    dir.join(&host_triple).join(profile).join(&binary_file),
                    dir.join(profile).join(&binary_file),
                ]
            }));
        for path in candidates {
            if is_executable_file(&path) {
                return std::fs::read(&path)
                    .with_context(|| format!("read Cargo-built Host MCP at {}", path.display()));
            }
        }

        let isolated = tempfile::tempdir()?;
        let output =
            std::process::Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                // Do not inherit the outer Cargo's build directory or jobserver.
                .env("CARGO_BUILD_BUILD_DIR", isolated.path())
                .env_remove("CARGO_MAKEFLAGS")
                .env_remove("MAKEFLAGS")
                .env_remove("MFLAGS")
                .args(["build", "--locked", "-p", binary, "--bin", binary])
                .args([
                    "--profile",
                    if profile == "debug" { "dev" } else { profile },
                ])
                .arg("--target")
                .arg(&host_triple)
                .arg("--target-dir")
                .arg(isolated.path())
                .output()
                .context("build real pl-studio-mcp in an isolated target directory")?;
        anyhow::ensure!(
            output.status.success(),
            "building pl-studio-mcp for the ACP fixture failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        let path = isolated.path().join(host_triple).join(profile).join(binary);
        std::fs::read(&path).with_context(|| format!("read Host MCP built at {}", path.display()))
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
