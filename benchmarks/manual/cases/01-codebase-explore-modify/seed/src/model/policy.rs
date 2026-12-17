use crate::error::DispatchError;

/// Fallback behavior when primary region or baseline quota cannot directly place a job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FallbackMode {
    None,
    CrossRegion,
}

impl Default for FallbackMode {
    fn default() -> Self {
        Self::None
    }
}

impl FallbackMode {
    pub fn parse(raw: &str) -> Result<Self, DispatchError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "cross_region" => Ok(Self::CrossRegion),
            other => Err(DispatchError::InvalidConfig(format!(
                "unknown fallback_mode `{other}`"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::CrossRegion => "cross_region",
        }
    }
}

/// Per-tenant concurrency limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaRule {
    pub soft_limit: usize,
    pub hard_limit: usize,
}

impl QuotaRule {
    pub fn new(soft_limit: usize, hard_limit: usize) -> Result<Self, DispatchError> {
        if soft_limit > hard_limit {
            return Err(DispatchError::InvalidConfig(format!(
                "soft_limit ({soft_limit}) cannot exceed hard_limit ({hard_limit})"
            )));
        }
        Ok(Self {
            soft_limit,
            hard_limit,
        })
    }
}

impl Default for QuotaRule {
    fn default() -> Self {
        Self {
            soft_limit: 4,
            hard_limit: 8,
        }
    }
}

/// Effective routing policy resolved for a tenant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingPolicy {
    pub fallback_mode: FallbackMode,
    pub allow_cross_region_fallback: bool,
    pub quota: QuotaRule,
    pub max_worker_utilization_pct: u8,
}

impl Default for RoutingPolicy {
    fn default() -> Self {
        Self {
            fallback_mode: FallbackMode::None,
            allow_cross_region_fallback: false,
            quota: QuotaRule::default(),
            max_worker_utilization_pct: 100,
        }
    }
}
