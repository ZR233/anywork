//! One preparation boundary for authentication and business ACP processes.
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

use tokio_util::sync::CancellationToken;

use crate::config::{AcpLaunch, AcpProvider, AcpServiceDefinition};
use crate::studio::paths::StudioPaths;

/// Memory-only frozen launch. Never serialize it into a product/session document.
pub(super) struct ResolvedAcpLaunch {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<OsString, OsString>,
    pub expected_server_version: Option<String>,
    pub installation_id: Option<String>,
    pub template: Option<AcpProvider>,
}

/// Data layout candidates derived from the actual spawned command. A candidate
/// still needs the ACP peer's identity and a matching session archive.
#[derive(Clone)]
pub(super) struct AcpThroughputSource {
    pub(super) conversations: PathBuf,
    pub(super) archive: AntigravityArchive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AntigravityArchive {
    Cli,
    Standalone,
}

impl AntigravityArchive {
    pub(super) fn peer_name(self) -> &'static str {
        match self {
            Self::Cli => "Antigravity ACP Server",
            Self::Standalone => "antigravity-acp",
        }
    }
}

impl ResolvedAcpLaunch {
    pub(super) fn throughput_source(&self) -> Option<AcpThroughputSource> {
        let program = self.program.file_name()?.to_str()?;
        let cli = program.eq_ignore_ascii_case("agy") || program.eq_ignore_ascii_case("agy.exe");
        let standalone = ["agy_acp_server", "agy_acp_server.par", "agy_acp_server.exe"]
            .iter()
            .any(|name| program.eq_ignore_ascii_case(name));
        let args = match self.args.as_slice() {
            [subcommand, args @ ..] if cli && subcommand == "acp" => args,
            args if standalone => args,
            _ => return None,
        };
        // Only support deterministic store selection. Unknown flags could select
        // another process or store, so they leave the existing estimate in use.
        let mut gemini_dir = OsStr::new(".gemini");
        let (mut app_dir, archive) = if cli {
            (OsStr::new("antigravity-cli"), AntigravityArchive::Cli)
        } else {
            (
                OsStr::new("antigravity-acp"),
                AntigravityArchive::Standalone,
            )
        };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let (flag, value) = arg.split_once('=').unwrap_or((arg, ""));
            match flag {
                "--gemini-dir" | "--gemini_dir" | "--app-data-dir" | "--app_data_dir"
                | "--log-file" | "--cli_log_file"
                    if cli =>
                {
                    let value = if arg.contains('=') {
                        value
                    } else {
                        args.next()?
                    };
                    if value.is_empty() || value.starts_with('-') {
                        return None;
                    }
                    match flag {
                        "--gemini-dir" | "--gemini_dir" => gemini_dir = OsStr::new(value),
                        "--app-data-dir" | "--app_data_dir" => app_dir = OsStr::new(value),
                        _ => {}
                    }
                }
                "--uid" if standalone && arg == "--uid=" => {}
                "--stdio" | "--disable-telemetry" | "--disable_telemetry"
                    if value.is_empty() || matches!(value, "true" | "false") => {}
                _ => return None,
            }
        }
        let home_name = OsStr::new(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        let home = self.env.iter().find_map(|(key, value)| {
            (key == home_name || (cfg!(windows) && key.eq_ignore_ascii_case(home_name)))
                .then_some(value)
        })?;
        let home = Path::new(home);
        let gemini_dir = Path::new(gemini_dir);
        let app_dir = Path::new(app_dir);
        if !home.is_absolute() || !is_directory_name(gemini_dir) || !is_directory_name(app_dir) {
            return None;
        }
        Some(AcpThroughputSource {
            conversations: home.join(gemini_dir).join(app_dir).join("conversations"),
            archive,
        })
    }
}

fn is_directory_name(path: &Path) -> bool {
    let mut components = path.components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

#[cfg(test)]
#[test]
fn throughput_source_requires_a_known_program_and_explicit_store_layout() {
    let home = std::env::current_dir().unwrap();
    let resolve = |program: &str, args: &[&str]| {
        let launch = ResolvedAcpLaunch {
            program: home.join(program),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: BTreeMap::from([(
                if cfg!(windows) { "USERPROFILE" } else { "HOME" }.into(),
                home.as_os_str().to_owned(),
            )]),
            expected_server_version: None,
            installation_id: None,
            template: None,
        };
        launch
            .throughput_source()
            .map(|source| (source.conversations, source.archive))
    };
    assert_eq!(
        resolve("agy", &["acp"]),
        Some((
            home.join(".gemini/antigravity-cli/conversations"),
            AntigravityArchive::Cli
        ))
    );
    assert_eq!(
        resolve("agy_acp_server.par", &["--uid="]),
        Some((
            home.join(".gemini/antigravity-acp/conversations"),
            AntigravityArchive::Standalone
        ))
    );
    for (program, args) in [
        ("other", &["acp"][..]),
        ("agy", &["--version"][..]),
        ("agy", &["acp", "--app-data-dir=../another"][..]),
        (
            "agy",
            &["acp", "--include-default-customizations=false"][..],
        ),
        (
            "agy_acp_server.par",
            &["--uid=", "--app-data-dir=agy-data"][..],
        ),
    ] {
        assert_eq!(resolve(program, args), None, "{program} {args:?}");
    }
}

pub(super) enum AcpLaunchError {
    Template(super::acp_install::PrepareFailure),
    InvalidWorkingDirectory,
    MissingExecutable,
    InvalidDefinition,
    Cancelled,
}

pub(super) async fn resolve_launch(
    studio_paths: &StudioPaths,
    definition: &AcpServiceDefinition,
    cwd: &Path,
    cancellation: &CancellationToken,
) -> Result<ResolvedAcpLaunch, AcpLaunchError> {
    if cancellation.is_cancelled() {
        return Err(AcpLaunchError::Cancelled);
    }
    definition
        .validate()
        .map_err(|_| AcpLaunchError::InvalidDefinition)?;
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err(AcpLaunchError::InvalidWorkingDirectory);
    }
    let mut env = super::acp_worker::launch_environment(&definition.env);
    match &definition.launch {
        AcpLaunch::Command { command, args } => {
            // which 8 uses the supplied PATH and actual cwd for relative PATH entries.
            // No shell, additional search or package-manager-specific shim is involved.
            let path = env.iter().find_map(|(key, value)| {
                if key == OsStr::new("PATH") {
                    Some(value)
                } else {
                    #[cfg(windows)]
                    if key.to_string_lossy().eq_ignore_ascii_case("PATH") {
                        return Some(value);
                    }
                    None
                }
            });
            let program = which::which_in(command, path, cwd)
                .map_err(|_| AcpLaunchError::MissingExecutable)?;
            // Studio 派生的 agy CLI 进程禁用它自己的后台自动更新：更新进程由 CLI
            // 再派生，Windows 上会新开可见控制台窗口，Studio 侧创建标志管不到它。
            // 额度查询沿用同一份冻结环境，因此同样生效。
            if super::acp_accounts::strategy::agy_cli::is_cli_program(&program) {
                super::acp_accounts::strategy::agy_cli::apply_cli_environment(&mut env);
            }
            Ok(ResolvedAcpLaunch {
                program,
                args: args.clone(),
                env,
                expected_server_version: None,
                installation_id: None,
                template: None,
            })
        }
        AcpLaunch::Template(template) => {
            let verified: super::acp_install::VerifiedInstall =
                super::acp_install::verified_install(studio_paths, *template, cancellation)
                    .await
                    .map_err(AcpLaunchError::Template)?;
            tracing::debug!(
                installation = %verified.installation_id,
                version = %verified.release.version,
                target = %verified.release.target,
                "ACP launch uses a verified managed installation"
            );
            Ok(ResolvedAcpLaunch {
                program: verified.program,
                args: verified.args,
                env,
                expected_server_version: Some(verified.release.version.clone()),
                installation_id: Some(verified.installation_id),
                template: Some(*template),
            })
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::studio::runtime::acp_worker::{AcpSpawnError, AcpSpawnRequest, AcpWorker, Reclaim};
    use pl_remote_helper::Executor;
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncBufReadExt, BufReader};

    fn process_disappeared(error: &std::io::Error) -> bool {
        // procfs can also return ESRCH if the process is reaped after the open.
        matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH))
    }

    #[tokio::test]
    async fn agy_cli_launch_freezes_auto_update_disabled_environment() {
        let temp = tempfile::tempdir().unwrap();
        let paths = StudioPaths::resolve(Some(temp.path().join("home"))).unwrap();
        let cwd = temp.path().join("workspace");
        let bin = cwd.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        for name in ["agy", "synthetic-agent"] {
            let program = bin.join(name);
            std::fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let cancel = CancellationToken::new();
        let definition =
            |command: &str, args: &[&str], env: BTreeMap<String, String>| AcpServiceDefinition {
                billing_policy: None,
                id: "fixture".into(),
                display_name: "Fixture".into(),
                enabled: true,
                launch: AcpLaunch::Command {
                    command: command.into(),
                    args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                },
                env,
            };
        let path_env = BTreeMap::from([("PATH".to_string(), "bin".to_string())]);
        let key = std::ffi::OsStr::new("AGY_CLI_DISABLE_AUTO_UPDATE");

        let agy = resolve_launch(
            &paths,
            &definition("agy", &["acp"], path_env.clone()),
            &cwd,
            &cancel,
        )
        .await
        .ok()
        .expect("resolve agy cli");
        assert_eq!(
            agy.env
                .get(key)
                .map(|value| value.to_string_lossy().into_owned()),
            Some("true".to_string())
        );

        // 用户显式配置的同名变量被 Studio 的取值取代：禁用自动更新是无窗口保证的一部分。
        let mut overridden = path_env.clone();
        overridden.insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "false".into());
        let agy = resolve_launch(
            &paths,
            &definition("agy", &["acp"], overridden),
            &cwd,
            &cancel,
        )
        .await
        .ok()
        .expect("resolve agy cli with user override");
        assert_eq!(
            agy.env
                .get(key)
                .map(|value| value.to_string_lossy().into_owned()),
            Some("true".to_string())
        );

        let generic = resolve_launch(
            &paths,
            &definition("synthetic-agent", &[], path_env),
            &cwd,
            &cancel,
        )
        .await
        .ok()
        .expect("resolve generic command");
        assert_eq!(generic.env.get(key), None);
    }

    #[tokio::test]
    async fn real_child_uses_frozen_path_env_argv_cwd_and_confirms_root_exit() {
        let temp = tempfile::tempdir().unwrap();
        let paths = StudioPaths::resolve(Some(temp.path().join("home"))).unwrap();
        let cwd = temp.path().join("actual workspace");
        let bin = cwd.join("relative-bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("synthetic-agent");
        std::fs::write(
            &program,
            r#"#!/bin/sh
/bin/sleep 60 &
child=$!
printf '%s\n' "$PWD" "$ACP_FIXTURE_VALUE" "$1" "$PATH" "$HOME" "$$" "$child"
i=0
while [ "$i" -lt 2048 ]; do
  printf '%s' 'stderr-token-not-for-publication' >&2
  i=$((i+1))
done
wait
"#,
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut definition = AcpServiceDefinition {
            billing_policy: None,
            id: "fixture".into(),
            display_name: "Fixture".into(),
            enabled: true,
            launch: AcpLaunch::Command {
                command: "synthetic-agent".into(),
                args: vec!["literal $HOME ; with spaces".into()],
            },
            env: BTreeMap::from([
                ("PATH".into(), "relative-bin".into()),
                (
                    "HOME".into(),
                    temp.path()
                        .join("isolated-home")
                        .to_string_lossy()
                        .into_owned(),
                ),
                ("ACP_FIXTURE_VALUE".into(), "literal $VALUE".into()),
            ]),
        };
        let cancel = CancellationToken::new();
        let resolved = resolve_launch(&paths, &definition, &cwd, &cancel)
            .await
            .ok()
            .expect("resolve generic command");
        assert_eq!(resolved.program, program);
        assert_eq!(resolved.expected_server_version, None);
        assert_eq!(resolved.template, None);
        // Later desired edits cannot alter this prepared launch or trigger another search.
        definition.launch = AcpLaunch::Command {
            command: "nonexistent-after-freeze".into(),
            args: Vec::new(),
        };
        definition
            .env
            .insert("PATH".into(), "/nonexistent-after-freeze".into());
        let source = Executor::local().expect("local executor");
        let mut worker = AcpWorker::spawn(
            AcpSpawnRequest {
                program: resolved.program,
                args: resolved.args,
                env: resolved.env,
                cwd: cwd.clone(),
            },
            &source,
            &cancel,
        )
        .await
        .expect("spawn supervised fixture");
        let (writer, reader) = worker.take_streams().expect("stdio");
        drop(writer);
        let mut lines = BufReader::new(reader).lines();
        let observed = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let mut observed = Vec::new();
            for _ in 0..7 {
                observed.push(lines.next_line().await.unwrap().expect("fixture line"));
            }
            observed
        })
        .await;
        let root_stat = observed.as_ref().ok().map(|observed| {
            std::fs::File::open(
                std::path::Path::new("/proc")
                    .join(&observed[5])
                    .join("stat"),
            )
        });
        // Always join the actual process owner before asserting fixture output.
        let reclaimed =
            tokio::time::timeout(std::time::Duration::from_secs(10), worker.reclaim()).await;
        assert!(
            matches!(reclaimed, Ok(Reclaim::Stopped)),
            "worker must report real process and stderr reclamation"
        );
        let observed = observed.expect("fixture output arrived");
        assert_eq!(observed[0], cwd.to_string_lossy());
        assert_eq!(observed[1], "literal $VALUE");
        assert_eq!(observed[2], "literal $HOME ; with spaces");
        assert_eq!(observed[3], "relative-bin");
        assert_eq!(
            observed[4],
            temp.path().join("isolated-home").to_string_lossy()
        );
        assert!(
            !std::path::Path::new("/proc").join(&observed[5]).exists(),
            "the direct child was reaped"
        );
        // Keep the proc descriptor open across reaping to exercise the same disappearance
        // that can race a descendant's open/read pair, without relying on scheduler timing.
        let mut root_stat = root_stat
            .expect("fixture output arrived")
            .expect("open the live root's proc state");
        let error = root_stat
            .read_to_string(&mut String::new())
            .expect_err("a reaped process cannot retain readable proc state");
        assert!(
            process_disappeared(&error),
            "recognize the reaped proc descriptor: {error}"
        );
        assert!(!process_disappeared(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
        // Root exit does not synchronize with the descendant's exit. Wait for its actual
        // terminal state; an orphaned zombie may still await reaping by the system parent.
        let descendant = std::path::Path::new("/proc")
            .join(&observed[6])
            .join("stat");
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let stat = match std::fs::read_to_string(&descendant) {
                Ok(stat) => stat,
                Err(error) if process_disappeared(&error) => break,
                Err(error) => panic!("read descendant state: {error}"),
            };
            if stat
                .rsplit_once(") ")
                .is_some_and(|(_, tail)| tail.starts_with('Z'))
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the descendant is still running: {stat}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        let absent = temp.path().join("never-created");
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let result = AcpWorker::spawn(
            AcpSpawnRequest {
                program: program.clone(),
                args: Vec::new(),
                cwd: absent.clone(),
                env: BTreeMap::new(),
            },
            &source,
            &cancellation,
        )
        .await;
        assert!(matches!(result, Err(AcpSpawnError::Cancelled)));
        assert!(!absent.exists());
        // Even an uncancelled worker cannot create a business directory.
        if let Ok(mut worker) = AcpWorker::spawn(
            AcpSpawnRequest {
                program,
                args: Vec::new(),
                cwd: absent.clone(),
                env: BTreeMap::new(),
            },
            &source,
            &CancellationToken::new(),
        )
        .await
        {
            assert!(matches!(
                tokio::time::timeout(std::time::Duration::from_secs(10), worker.reclaim()).await,
                Ok(Reclaim::Stopped | Reclaim::Settled(_))
            ));
        }
        assert!(!absent.exists());
    }

    #[tokio::test]
    async fn missing_template_is_explicit_and_generic_requires_no_managed_installation() {
        let temp = tempfile::tempdir().unwrap();
        let paths = StudioPaths::resolve(Some(temp.path().join("home"))).unwrap();
        let template = AcpServiceDefinition::template(
            "template".into(),
            "Template".into(),
            AcpProvider::Antigravity,
        );
        let result =
            resolve_launch(&paths, &template, temp.path(), &CancellationToken::new()).await;
        assert!(matches!(
            result,
            Err(AcpLaunchError::Template(
                super::super::acp_install::PrepareFailure::PreparationRequired
            ))
        ));
        let generic = AcpServiceDefinition {
            billing_policy: None,
            id: "generic".into(),
            display_name: "Generic".into(),
            enabled: true,
            launch: AcpLaunch::Command {
                command: "/bin/cat".into(),
                args: Vec::new(),
            },
            env: BTreeMap::new(),
        };
        let launch = resolve_launch(
            &paths,
            &generic,
            temp.path(),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .ok()
        .expect("generic launch independent of installation");
        assert!(launch.expected_server_version.is_none());
        assert!(launch.template.is_none());
    }
}
