//! Host-selected runtime options and their resolution, independent of OS lock ownership.
use std::path::PathBuf;
use std::sync::Arc;

use crate::host_mcp_assets::HostMcpSource;
use crate::worker_assets::RemoteHelperSource;
use crate::{StudioError, StudioResult};

use super::paths::StudioPaths;
use crate::builtin_resources::BuiltinResourcePolicy;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudioHostKind {
    Desktop,
    Cli,
    Test,
}

impl StudioHostKind {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Cli => "cli",
            Self::Test => "test",
        }
    }
}

/// Startup recovery belongs to the host and is never persisted in config.toml.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StudioStartupPolicy {
    #[default]
    InteractiveRecovery,
    Strict,
}

/// Configuration belongs either to the user or to this single runtime invocation.
#[derive(Clone, Default)]
pub enum StudioConfigurationSource {
    #[default]
    User,
    Transient(Box<crate::StudioConfig>),
}

impl std::fmt::Debug for StudioConfigurationSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::User => "User",
            Self::Transient(_) => "Transient",
        })
    }
}

#[derive(Debug, Clone)]
pub struct StudioRuntimeOptions {
    pub studio_home: Option<PathBuf>,
    pub host: StudioHostKind,
    pub startup_policy: StudioStartupPolicy,
    pub configuration: StudioConfigurationSource,
    pub skill_search: pl_tool::skill::SkillSearchOptions,
    pub helper_source: RemoteHelperSource,
    pub host_mcp_source: HostMcpSource,
    /// How this startup treats the product-owned builtin resource directory.
    pub builtin_resources: BuiltinResourcePolicy,
    /// Host policy for this invocation only. Applies to all delegation paths.
    pub disable_subagents: bool,
    pub run_budget: Option<crate::RunBudget>,
    /// Optional host-selected SSH configuration; explicit handles also reach OpenSSH via `-F`.
    pub ssh_config: Option<crate::SshConfigFile>,
    /// Optional bounded run export handle attached before runtime assembly.
    pub run_export: Option<Arc<dyn pl_studio_protocol::run_capture::RunCapture>>,
}

impl StudioRuntimeOptions {
    pub fn desktop() -> Self {
        Self {
            studio_home: None,
            host: StudioHostKind::Desktop,
            startup_policy: StudioStartupPolicy::InteractiveRecovery,
            configuration: StudioConfigurationSource::User,
            skill_search: Default::default(),
            helper_source: RemoteHelperSource::External,
            host_mcp_source: HostMcpSource::External,
            builtin_resources: BuiltinResourcePolicy::default(),
            disable_subagents: false,
            run_budget: None,
            ssh_config: None,
            run_export: None,
        }
    }

    /// Noninteractive host sharing user configuration and credentials, with strict startup.
    pub fn cli(studio_home: Option<PathBuf>) -> Self {
        Self {
            studio_home,
            host: StudioHostKind::Cli,
            startup_policy: StudioStartupPolicy::Strict,
            ..Self::desktop()
        }
    }

    /// Resolves the canonical HOME rules without creating directories or acquiring resources.
    pub fn resolved_home(&self) -> StudioResult<PathBuf> {
        StudioPaths::resolve(self.studio_home.clone())
            .map(|paths| paths.home().to_owned())
            .map_err(|error| StudioError::invalid_argument(error.to_string()))
    }

    /// Sets the explicit origin of `pl-remote-helper` bytes.
    ///
    /// Packaged desktop bridges pass the bundled resource root; every other host
    /// keeps the external installation mode of the constructors above.
    pub fn with_remote_helper_source(mut self, source: RemoteHelperSource) -> Self {
        self.helper_source = source;
        self
    }

    pub fn with_host_mcp_source(mut self, source: HostMcpSource) -> Self {
        self.host_mcp_source = source;
        self
    }

    /// Apply one shared budget to all native requests in this host invocation.
    pub fn with_run_budget(mut self, budget: crate::RunBudget) -> Self {
        self.run_budget = Some(budget);
        self
    }

    /// Attaches a host-owned run exporter for trace, usage, and shutdown result export.
    pub fn with_run_export(
        mut self,
        exporter: Arc<dyn pl_studio_protocol::run_capture::RunCapture>,
    ) -> Self {
        self.run_export = Some(exporter);
        self
    }
}

#[derive(Debug)]
pub(super) struct ResolvedRuntimeOptions {
    pub paths: StudioPaths,
    pub host: StudioHostKind,
    pub startup_policy: StudioStartupPolicy,
    pub configuration: StudioConfigurationSource,
    pub skill_search: pl_tool::skill::SkillSearchOptions,
    pub helper_source: RemoteHelperSource,
    pub host_mcp_source: HostMcpSource,
    pub builtin_resources: BuiltinResourcePolicy,
    pub disable_subagents: bool,
    pub run_budget: Option<crate::RunBudget>,
    pub ssh_config: Option<crate::SshConfigFile>,
    pub run_export: Option<Arc<dyn pl_studio_protocol::run_capture::RunCapture>>,
}

impl StudioRuntimeOptions {
    pub(super) fn resolve(self) -> StudioResult<ResolvedRuntimeOptions> {
        let paths = StudioPaths::resolve(self.studio_home)
            .map_err(|error| StudioError::invalid_argument(error.to_string()))?;
        Ok(ResolvedRuntimeOptions {
            paths,
            host: self.host,
            startup_policy: if self.host == StudioHostKind::Cli
                || matches!(self.configuration, StudioConfigurationSource::Transient(_))
            {
                StudioStartupPolicy::Strict
            } else {
                self.startup_policy
            },
            configuration: self.configuration,
            skill_search: self.skill_search,
            helper_source: self.helper_source,
            host_mcp_source: self.host_mcp_source,
            builtin_resources: self.builtin_resources,
            disable_subagents: self.disable_subagents,
            run_budget: self.run_budget,
            ssh_config: self.ssh_config,
            run_export: self.run_export,
        })
    }
}
