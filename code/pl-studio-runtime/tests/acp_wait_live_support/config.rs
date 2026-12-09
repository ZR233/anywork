//! Environment contract for the opt-in `acp_wait_live` acceptance entry.
use std::path::PathBuf;
use std::time::Duration;

/// Which ACP backend drives the run. The variant label never changes the flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// Deterministic local peer that speaks the official ACP protocol.
    Fixture,
    /// Operator-configured real ACP account in the isolated home.
    Live,
}

impl Backend {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fixture => "fixture",
            Self::Live => "live",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LiveConfig {
    /// Isolated Studio home. Never the operator's daily home.
    pub studio_home: PathBuf,
    pub account_id: String,
    /// `baseline` or `candidate`; a label only.
    pub variant: String,
    pub backend: Backend,
    pub repeats: usize,
    pub budget: Duration,
    pub scenario_deadline: Duration,
    pub artifacts: PathBuf,
    pub scenarios: Vec<String>,
    /// Scales the synthetic fixture waits. `1.0` keeps the issue's real durations.
    pub fixture_scale: f64,
    pub model_configured: Option<String>,
    pub backend_version: Option<String>,
    pub baseline_sha: Option<String>,
}

/// A missing opt-in or missing configuration is a skip, never a silent pass.
#[derive(Debug)]
pub enum ConfigError {
    NotOptedIn,
    Missing(&'static str),
    Invalid(String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotOptedIn => write!(f, "ANYWORK_ACP_LIVE_TEST is not set to 1"),
            Self::Missing(name) => write!(f, "{name} is required"),
            Self::Invalid(reason) => write!(f, "invalid live configuration: {reason}"),
        }
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
}

fn number(name: &str, default: f64) -> Result<f64, ConfigError> {
    match var(name) {
        Some(value) => value
            .parse::<f64>()
            .map_err(|_| ConfigError::Invalid(format!("{name} must be a number"))),
        None => Ok(default),
    }
}

impl LiveConfig {
    /// A neutral configuration used only to record a skip with its reason.
    pub fn skip_defaults() -> Self {
        let artifacts = var("ANYWORK_ACP_LIVE_ARTIFACTS")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("anywork-acp-live-artifacts"));
        Self {
            studio_home: PathBuf::new(),
            account_id: String::new(),
            variant: var("ANYWORK_ACP_LIVE_VARIANT").unwrap_or_else(|| "unknown".to_string()),
            backend: Backend::Live,
            repeats: 0,
            budget: Duration::ZERO,
            scenario_deadline: Duration::ZERO,
            artifacts,
            scenarios: Vec::new(),
            fixture_scale: 1.0,
            model_configured: None,
            backend_version: None,
            baseline_sha: None,
        }
    }

    pub fn load() -> Result<Self, ConfigError> {
        if var("ANYWORK_ACP_LIVE_TEST").as_deref() != Some("1") {
            return Err(ConfigError::NotOptedIn);
        }
        let studio_home =
            var("ANYWORK_ACP_LIVE_HOME").ok_or(ConfigError::Missing("ANYWORK_ACP_LIVE_HOME"))?;
        let account_id = var("ANYWORK_ACP_LIVE_ACCOUNT_ID")
            .ok_or(ConfigError::Missing("ANYWORK_ACP_LIVE_ACCOUNT_ID"))?;
        let variant = var("ANYWORK_ACP_LIVE_VARIANT").unwrap_or_else(|| "candidate".to_string());
        if variant != "baseline" && variant != "candidate" {
            return Err(ConfigError::Invalid(format!(
                "ANYWORK_ACP_LIVE_VARIANT must be baseline or candidate, got {variant}"
            )));
        }
        let backend = match var("ANYWORK_ACP_LIVE_BACKEND")
            .unwrap_or_else(|| "live".to_string())
            .as_str()
        {
            "live" => Backend::Live,
            "fixture" => Backend::Fixture,
            other => {
                return Err(ConfigError::Invalid(format!(
                    "ANYWORK_ACP_LIVE_BACKEND must be live or fixture, got {other}"
                )));
            }
        };
        let repeats = number("ANYWORK_ACP_LIVE_REPEATS", 3.0)?;
        if repeats < 1.0 {
            return Err(ConfigError::Invalid(
                "ANYWORK_ACP_LIVE_REPEATS must be at least 1".to_string(),
            ));
        }
        let budget_minutes = number("ANYWORK_ACP_LIVE_BUDGET_MINUTES", 45.0)?;
        let deadline_minutes = number("ANYWORK_ACP_LIVE_SCENARIO_DEADLINE_MINUTES", 12.0)?;
        let fixture_scale = number("ANYWORK_ACP_LIVE_FIXTURE_SCALE", 1.0)?;
        if !(0.01..=10.0).contains(&fixture_scale) {
            return Err(ConfigError::Invalid(
                "ANYWORK_ACP_LIVE_FIXTURE_SCALE must be between 0.01 and 10".to_string(),
            ));
        }
        let scenarios = var("ANYWORK_ACP_LIVE_SCENARIOS")
            .unwrap_or_else(|| "L1,L2,L3,L5".to_string())
            .split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect::<Vec<_>>();
        if scenarios.is_empty() {
            return Err(ConfigError::Invalid(
                "ANYWORK_ACP_LIVE_SCENARIOS must name at least one scenario".to_string(),
            ));
        }
        let artifacts = var("ANYWORK_ACP_LIVE_ARTIFACTS")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&studio_home).join("acp-live-artifacts"));
        Ok(Self {
            studio_home: PathBuf::from(studio_home),
            account_id,
            variant,
            backend,
            repeats: repeats as usize,
            budget: Duration::from_secs((budget_minutes * 60.0) as u64),
            scenario_deadline: Duration::from_secs((deadline_minutes * 60.0) as u64),
            artifacts,
            scenarios,
            fixture_scale,
            model_configured: var("ANYWORK_ACP_LIVE_MODEL"),
            backend_version: var("ANYWORK_ACP_LIVE_BACKEND_VERSION"),
            baseline_sha: var("ANYWORK_ACP_LIVE_BASELINE_SHA"),
        })
    }
}
