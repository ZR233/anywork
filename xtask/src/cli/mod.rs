use std::ffi::OsString;

use anyhow::Result;
use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(
    name = "cargo xtask",
    bin_name = "cargo xtask",
    about = "Pure-Lang workspace development tasks",
    subcommand_required = true,
    arg_required_else_help = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub(crate) enum Command {
    /// Run Flutter from the anywork app directory.
    Flutter(ToolOptions),
    /// Run Dart from the anywork app directory.
    Dart(ToolOptions),
    /// Prepare project overrides and start the official Flutter Widget Previewer.
    PreviewGui(ToolOptions),
    /// Regenerate Riverpod, Freezed, l10n, and FRB bindings.
    GenerateGui,
    /// Regenerate GUI sources and fail when generated files are not committed.
    CheckGuiGenerated,
    /// Check generated sources, formatting, and Flutter analysis.
    VerifyGui,
    /// Check the Dart Client boundary and run SDK-only Client tests.
    VerifyClient,
    /// Report a deterministic JSON baseline of the repository's Runtime sources.
    #[command(after_help = "See xtask/runtime-source-baseline.md for the measurement contract.")]
    RuntimeSourceBaseline {
        /// Git commit, tag or branch to measure (defaults to HEAD).
        #[arg(long, value_name = "REV", conflicts_with = "worktree")]
        rev: Option<String>,
        /// Measure tracked and non-ignored untracked files on disk instead of a commit.
        #[arg(long)]
        worktree: bool,
    },
    /// Run desktop integration_test or native lifecycle project suites.
    TestProject(TestProjectOptions),
    /// Build and run the isolated GUI acceptance tool (arguments forwarded).
    ManualGui(ToolOptions),
    /// Run the anywork desktop app.
    RunGui(RunGuiOptions),
    /// Build the current desktop app (release by default).
    BuildGui(BuildGuiOptions),
    /// Build the release anywk binary and its bundle metadata.
    BuildAnywk {
        /// Directory that will contain the two CLI files.
        #[arg(long, value_name = "PATH")]
        output: std::path::PathBuf,
    },
    /// Add a prebuilt anywk to a release GUI bundle without compiling.
    AssembleGui {
        /// Path to the prebuilt GUI bundle for the current platform.
        #[arg(long, value_name = "PATH")]
        bundle: std::path::PathBuf,
        /// Directory containing the prebuilt CLI binary and its metadata.
        #[arg(long, value_name = "PATH")]
        anywk: std::path::PathBuf,
        /// Immutable source commit resolved by the CI workflow.
        #[arg(long, value_name = "SHA")]
        source_sha: String,
    },
    /// Stage or verify a platform release; finalize Windows signatures.
    ReleaseGui {
        #[command(subcommand)]
        action: ReleaseGuiOptions,
    },
    /// Cross-compile the minimal Linux SSH remote helper.
    BuildRemoteHelper(BuildRemoteHelperOptions),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParseOutcome {
    Run(Command),
    Display(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
#[command(trailing_var_arg = true, disable_help_flag = true)]
pub(crate) struct ToolOptions {
    /// Arguments forwarded to the tool.
    #[arg(value_name = "ARGS", allow_hyphen_values = true)]
    pub(crate) args: Vec<OsString>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct RunGuiOptions {
    /// Run the existing release bundle without building or resolving dependencies.
    #[arg(long, conflicts_with_all = ["demo", "profile", "capture", "native_launch"])]
    pub(crate) release: bool,
    /// Build the development bridge without the default legacy migration features.
    #[arg(long, conflicts_with_all = ["release", "demo"])]
    pub(crate) no_full_migration: bool,
    /// Run with ANYWORK_DEMO=true.
    #[arg(long)]
    pub(crate) demo: bool,
    /// Register the non-release Flutter content capture extensions.
    #[arg(long, conflicts_with = "release")]
    pub(crate) capture: bool,
    /// Enable official Driver observation; MCP widget inspection requires debug.
    #[arg(long, conflicts_with_all = ["release", "native_launch_target"])]
    pub(crate) inspect: bool,
    /// Build the debug/profile bundle in profile/AOT mode.
    #[arg(long, requires = "native_launch")]
    pub(crate) profile: bool,
    /// Override RUST_LOG with a process-wide tracing level.
    #[arg(long, value_enum, value_name = "LEVEL")]
    pub(crate) log_level: Option<LogLevel>,
    /// Build the debug/profile bundle and launch the native artifact
    /// directly so this process is its real parent.
    ///
    /// The platform launch tool always reports exit code 0 for the app it
    /// started (`resident_runner.appFinished`), so a native process that exited
    /// non-zero is otherwise indistinguishable from a clean one. Direct launch
    /// makes the true wait status observable and keeps the VM service available
    /// through engine switches.
    #[arg(long)]
    pub(crate) native_launch: bool,
    /// Write a structured JSON exit report for the `--native-launch` process.
    #[arg(long, value_name = "PATH", requires = "native_launch")]
    pub(crate) native_exit_report: Option<std::path::PathBuf>,
    /// Entrypoint to build and launch with `--native-launch`.
    ///
    /// Defaults to `lib/main.dart`. Temporary native tests may still pass a
    /// dedicated target; the path is resolved relative to the anywork app
    /// directory (or used as-is when absolute). It must be a real file and is
    /// passed to the Flutter build as its `-t` target.
    #[arg(long, value_name = "PATH", requires = "native_launch")]
    pub(crate) native_launch_target: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct TestProjectOptions {
    /// Project-integration suite.
    #[arg(long, value_enum)]
    pub(crate) suite: ProjectSuite,
    /// smoke is the unique subset of full for the chosen suite.
    #[arg(long, value_enum, default_value_t = ProjectSet::Full)]
    pub(crate) set: ProjectSet,
    /// Directory for the machine-readable run report and forwarded evidence.
    #[arg(long, value_name = "DIR")]
    pub(crate) output: Option<std::path::PathBuf>,
    /// Print discovered case ids and exit. An empty discovery fails.
    #[arg(long)]
    pub(crate) list: bool,
    /// Run or list one case. The id names the target and its environment, not assertions.
    #[arg(long, value_name = "ID")]
    pub(crate) case: Option<String>,
    /// Zero-based shard of the sorted, selected suite. Empty shards fail.
    #[arg(long, requires = "shard_count", conflicts_with = "case")]
    pub(crate) shard_index: Option<usize>,
    /// Number of disjoint shards, used with --shard-index.
    #[arg(long, requires = "shard_index", conflicts_with = "case")]
    pub(crate) shard_count: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ProjectSuite {
    Desktop,
    Native,
}

impl std::fmt::Display for ProjectSuite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Desktop => write!(f, "desktop"),
            Self::Native => write!(f, "native"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ProjectSet {
    Smoke,
    Full,
}

impl std::fmt::Display for ProjectSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Smoke => write!(f, "smoke"),
            Self::Full => write!(f, "full"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Args)]
pub(crate) struct BuildGuiOptions {
    /// Build a debug bundle without staging release artifacts.
    #[arg(long)]
    pub(crate) debug: bool,
    /// Build with ANYWORK_DEMO=true.
    #[arg(long)]
    pub(crate) demo: bool,
    /// Keep existing files in dist/anywork-release.
    #[arg(long)]
    pub(crate) no_clean: bool,
    /// Fail when refreshed generated GUI sources differ from Git.
    #[arg(long)]
    pub(crate) check_generated: bool,
    /// Leave anywk for the release assembly runner to install.
    #[arg(long, conflicts_with_all = ["debug", "demo", "no_clean"])]
    pub(crate) without_anywk: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub(crate) enum ReleaseGuiOptions {
    /// Package a prebuilt bundle (Windows/Linux x64 or macOS arm64).
    Stage {
        /// Stable SemVer matching code/anywork/pubspec.yaml.
        #[arg(long)]
        version: String,
        /// Path to the prebuilt release bundle for the current platform.
        #[arg(long, value_name = "PATH")]
        bundle: std::path::PathBuf,
    },
    /// Sign and finalize staged Windows release artifacts (Windows only).
    Finalize {
        /// Stable SemVer matching code/anywork/pubspec.yaml.
        #[arg(long)]
        version: String,
    },
    /// Verify finalized release artifacts.
    Verify {
        /// Stable SemVer matching code/anywork/pubspec.yaml.
        #[arg(long)]
        version: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct BuildRemoteHelperOptions {
    /// Rust target triple for one helper artifact.
    #[arg(long, value_name = "TARGET", conflicts_with = "all_targets")]
    pub(crate) target: Option<String>,
    /// Build every supported helper target.
    #[arg(long, conflicts_with = "target")]
    pub(crate) all_targets: bool,
}

pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<ParseOutcome> {
    let args = args.into_iter().collect::<Vec<_>>();
    if let Some(command) = parse_forwarded_command(&args) {
        return Ok(ParseOutcome::Run(command));
    }

    match Cli::try_parse_from(args) {
        Ok(cli) => Ok(ParseOutcome::Run(cli.command)),
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            Ok(ParseOutcome::Display(error.to_string()))
        }
        Err(error) => Err(error.into()),
    }
}

/// Matches subcommands whose whole argument tail is another program's CLI.
///
/// Forwarding before clap keeps `--help` and every validation with the program
/// that actually defines the options, so xtask never keeps a second copy.
fn parse_forwarded_command(args: &[OsString]) -> Option<Command> {
    let forwarded_args = || args.iter().skip(2).cloned().collect();
    match args.get(1).and_then(|arg| arg.to_str()) {
        Some("flutter") => Some(Command::Flutter(ToolOptions {
            args: forwarded_args(),
        })),
        Some("dart") => Some(Command::Dart(ToolOptions {
            args: forwarded_args(),
        })),
        Some("preview-gui") => Some(Command::PreviewGui(ToolOptions {
            args: forwarded_args(),
        })),
        Some("manual-gui") => Some(Command::ManualGui(ToolOptions {
            args: forwarded_args(),
        })),
        _ => None,
    }
}

#[cfg(test)]
mod inspection_tests {
    use super::*;

    #[test]
    fn debug_native_inspection_accepts_exit_report_without_profile() {
        let cli = Cli::try_parse_from([
            "xtask",
            "run-gui",
            "--capture",
            "--inspect",
            "--native-launch",
            "--native-exit-report",
            "evidence with spaces/native-exit.json",
        ])
        .expect("debug native acceptance keeps the official inspection entrypoint");
        let Command::RunGui(options) = cli.command else {
            panic!("run-gui command expected");
        };
        assert!(options.native_launch && options.inspect && options.capture);
        assert!(!options.profile && !options.release && !options.demo);
        assert!(options.native_launch_target.is_none());
        assert_eq!(
            options.native_exit_report,
            Some("evidence with spaces/native-exit.json".into())
        );
    }

    #[test]
    fn profile_inspection_keeps_native_and_non_release_guards() {
        let cli = Cli::try_parse_from([
            "xtask",
            "run-gui",
            "--native-launch",
            "--profile",
            "--inspect",
            "--capture",
        ])
        .expect("the official Driver supports explicit native profile observation");
        assert!(matches!(
            cli.command,
            Command::RunGui(options)
                if options.native_launch && options.profile && options.inspect && options.capture
        ));
        for arguments in [
            vec!["xtask", "run-gui", "--profile", "--inspect"],
            vec!["xtask", "run-gui", "--release", "--inspect"],
            vec![
                "xtask",
                "run-gui",
                "--native-launch",
                "--inspect",
                "--native-launch-target",
                "lib/main.dart",
            ],
        ] {
            assert!(
                Cli::try_parse_from(arguments).is_err(),
                "inspection cannot bypass native profile or release/entrypoint protection"
            );
        }
    }
}
