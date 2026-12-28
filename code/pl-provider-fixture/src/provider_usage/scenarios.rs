//! Switchable balance/quota scenario state, wire builders and owned-reject table.

use super::super::*;
use tokio_util::sync::CancellationToken;

/// Owned reject categories for deliberate fixture responses on quota routes.
pub const DENIED_QUOTA_CATEGORY: &str = "provider_usage_denied";
pub const FAST_TRANSIENT_CATEGORY: &str = "provider_usage_fast_transient";
pub const FAST_RATE_LIMITED_CATEGORY: &str = "provider_usage_fast_rate_limited";
pub const PLAN_TRANSIENT_CATEGORY: &str = "provider_usage_plan_transient";
pub const PLAN_RATE_LIMITED_CATEGORY: &str = "provider_usage_plan_rate_limited";
pub const PLAN_EXPIRED_CATEGORY: &str = "provider_usage_plan_expired";
pub const INITIAL_MODELS_KEYLESS_CATEGORY: &str = "provider_usage_initial_models_keyless";
pub(crate) const INVALID_CONTROL_CATEGORY: &str = "provider_usage_invalid_control";

const BALANCE_PATH: &str = "/user/balance";
const MODELS_PATH: &str = "/v1/models";
const ZHIPU_QUOTA_PATH: &str = "/api/monitor/usage/quota/limit";

const OWNED_REJECTS: &[(&str, &str, &str)] = &[
    (ZHIPU_QUOTA_PATH, "denied", DENIED_QUOTA_CATEGORY),
    (BALANCE_PATH, "fast", FAST_TRANSIENT_CATEGORY),
    (BALANCE_PATH, "fast", FAST_RATE_LIMITED_CATEGORY),
    (ZHIPU_QUOTA_PATH, "plan", PLAN_TRANSIENT_CATEGORY),
    (ZHIPU_QUOTA_PATH, "plan", PLAN_RATE_LIMITED_CATEGORY),
    (ZHIPU_QUOTA_PATH, "plan", PLAN_EXPIRED_CATEGORY),
    (MODELS_PATH, "missing", INITIAL_MODELS_KEYLESS_CATEGORY),
];

/// Recognizes only the scenario's deliberate fixture rejections.
/// Other credentials, routes, methods and control rejections remain failures.
pub fn is_provider_usage_owned_reject(request: &RecordedRequest) -> bool {
    if request.accepted || request.method != "GET" {
        return false;
    }
    let Some(diagnostic) = &request.diagnostic else {
        return false;
    };
    let Some(alias) = request.body.get("keyAlias").and_then(Value::as_str) else {
        return false;
    };
    OWNED_REJECTS.contains(&(request.path.as_str(), alias, diagnostic.category.as_str()))
}

pub(crate) fn is_unexpected_reject(request: &RecordedRequest) -> bool {
    !request.accepted && !is_provider_usage_owned_reject(request)
}

/// One currency row for a configurable DeepSeek `/user/balance` response.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BalanceFixtureEntry {
    pub currency: String,
    pub total: String,
    pub granted: String,
    pub topped_up: String,
}

impl BalanceFixtureEntry {
    pub fn usd(
        total: impl Into<String>,
        granted: impl Into<String>,
        topped_up: impl Into<String>,
    ) -> Self {
        Self {
            currency: "USD".to_owned(),
            total: total.into(),
            granted: granted.into(),
            topped_up: topped_up.into(),
        }
    }
}

/// Switchable behavior for `FAST_QUOTA_KEY` on `GET /user/balance`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum BalanceFixtureState {
    /// Preserves the historical `88.00` -> (one-shot 503) -> `89.00` sequence.
    #[default]
    Default,
    Available {
        balances: Vec<BalanceFixtureEntry>,
    },
    Unavailable {
        balances: Vec<BalanceFixtureEntry>,
    },
    /// Sticky HTTP 503 until switched away.
    TransientFailure,
    /// Sticky HTTP 429 ordinary rate limit (`rate_limit_exceeded`).
    RateLimited,
}

impl BalanceFixtureState {
    fn mode_label(&self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Available { .. } => "available",
            Self::Unavailable { .. } => "unavailable",
            Self::TransientFailure => "transientFailure",
            Self::RateLimited => "rateLimited",
        }
    }

    fn validate(&self) -> Result<()> {
        if let Self::Available { balances } | Self::Unavailable { balances } = self {
            for entry in balances {
                anyhow::ensure!(
                    !entry.currency.trim().is_empty(),
                    "balance fixture currency must not be empty"
                );
            }
        }
        Ok(())
    }
}

/// Known Zhipu Coding Plan quota windows recognized by production usage parsing.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PlanQuotaWindowKind {
    FiveHour,
    Weekly,
    McpMonthly,
}

/// One window row emitted by `GET /api/monitor/usage/quota/limit`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanQuotaWindowFixture {
    pub kind: PlanQuotaWindowKind,
    pub percentage: f64,
    #[serde(default)]
    pub used: Option<f64>,
    #[serde(default)]
    pub total: Option<f64>,
    /// UTC Unix seconds; converted to milliseconds in the Zhipu wire payload.
    #[serde(default)]
    pub next_reset_at_secs: Option<i64>,
}

impl PlanQuotaWindowFixture {
    pub fn new(
        kind: PlanQuotaWindowKind,
        percentage: f64,
        next_reset_at_secs: Option<i64>,
    ) -> Self {
        Self {
            kind,
            percentage,
            used: Some(percentage),
            total: Some(100.0),
            next_reset_at_secs,
        }
    }

    pub(super) fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            self.percentage.is_finite(),
            "plan quota window percentage must be finite"
        );
        if let Some(used) = self.used {
            anyhow::ensure!(used.is_finite(), "plan quota window used must be finite");
        }
        if let Some(total) = self.total {
            anyhow::ensure!(total.is_finite(), "plan quota window total must be finite");
        }
        if let Some(secs) = self.next_reset_at_secs {
            secs.checked_mul(1_000)
                .context("plan quota window nextResetAtSecs overflows milliseconds")?;
        }
        Ok(())
    }

    pub(super) fn to_wire(&self) -> Value {
        let (limit_type, unit, number) = match self.kind {
            PlanQuotaWindowKind::FiveHour => ("TOKENS_LIMIT", 3, 5),
            PlanQuotaWindowKind::Weekly => ("TOKENS_LIMIT", 6, 1),
            PlanQuotaWindowKind::McpMonthly => ("TIME_LIMIT", 5, 1),
        };
        let mut row = json!({
            "type": limit_type,
            "unit": unit,
            "number": number,
            "percentage": self.percentage,
        });
        if let Some(used) = self.used {
            row["currentValue"] = json!(used);
        }
        if let Some(total) = self.total {
            row["usage"] = json!(total);
        }
        if let Some(secs) = self.next_reset_at_secs {
            row["nextResetTime"] = json!(secs.checked_mul(1_000).expect("validated reset millis"));
        }
        row
    }
}

/// Switchable behavior for `PLAN_QUOTA_KEY` on `GET /api/monitor/usage/quota/limit`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum PlanQuotaFixtureState {
    /// Preserves the historical static Zhipu quota envelope.
    #[default]
    DefaultEnvelope,
    Snapshot {
        #[serde(default)]
        level: Option<String>,
        windows: Vec<PlanQuotaWindowFixture>,
    },
    /// Returns `{ "success": false, "code": code, "msg": message }` (HTTP 200).
    Expired { code: i64, message: String },
    /// Sticky HTTP 503 until switched away.
    TransientFailure,
    /// Sticky HTTP 429 ordinary GLM rate limit (`code: "1302"`).
    RateLimited,
}

impl PlanQuotaFixtureState {
    fn mode_label(&self) -> &'static str {
        match self {
            Self::DefaultEnvelope => "defaultEnvelope",
            Self::Snapshot { .. } => "snapshot",
            Self::Expired { .. } => "expired",
            Self::TransientFailure => "transientFailure",
            Self::RateLimited => "rateLimited",
        }
    }

    fn validate(&self) -> Result<()> {
        match self {
            Self::Snapshot { windows, .. } => {
                for window in windows {
                    window.validate()?;
                }
            }
            Self::Expired { message, .. } => {
                anyhow::ensure!(
                    !message.trim().is_empty(),
                    "plan quota expired message must not be empty"
                );
            }
            Self::DefaultEnvelope | Self::TransientFailure | Self::RateLimited => {}
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
struct ProviderUsageCounts {
    slow_quota_started: usize,
    fast_quota_started: usize,
    fast_quota_failure_armed: bool,
    fast_quota_failed: usize,
    fast_quota_succeeded: usize,
    fast_quota_rate_limited: usize,
    fast_balance_state: BalanceFixtureState,
    denied_quota_started: usize,
    plan_quota_started: usize,
    plan_quota_succeeded: usize,
    plan_quota_failed: usize,
    plan_quota_rate_limited: usize,
    plan_quota_expired: usize,
    plan_quota_state: PlanQuotaFixtureState,
    initial_keyless_models_allowed: bool,
    mcp_started: usize,
}

impl ProviderUsageCounts {
    fn next_fast_quota(&mut self) -> Option<FastQuotaOutcome> {
        let started = self.fast_quota_started.checked_add(1)?;
        let (outcome, counter) = if self.fast_quota_failure_armed {
            (
                FastQuotaOutcome::TransientFailure,
                &mut self.fast_quota_failed,
            )
        } else {
            match &self.fast_balance_state {
                BalanceFixtureState::Default => {
                    let outcome = if self.fast_quota_failed == 0 {
                        FastQuotaOutcome::InitialBalance
                    } else {
                        FastQuotaOutcome::RecoveredBalance
                    };
                    (outcome, &mut self.fast_quota_succeeded)
                }
                BalanceFixtureState::Available { balances } => (
                    FastQuotaOutcome::Available(balances.clone()),
                    &mut self.fast_quota_succeeded,
                ),
                BalanceFixtureState::Unavailable { balances } => (
                    FastQuotaOutcome::Unavailable(balances.clone()),
                    &mut self.fast_quota_succeeded,
                ),
                BalanceFixtureState::TransientFailure => (
                    FastQuotaOutcome::TransientFailure,
                    &mut self.fast_quota_failed,
                ),
                BalanceFixtureState::RateLimited => (
                    FastQuotaOutcome::RateLimited,
                    &mut self.fast_quota_rate_limited,
                ),
            }
        };
        let next_counter = counter.checked_add(1)?;
        *counter = next_counter;
        self.fast_quota_started = started;
        self.fast_quota_failure_armed = false;
        Some(outcome)
    }

    fn next_plan_quota(&mut self) -> Option<PlanQuotaOutcome> {
        let started = self.plan_quota_started.checked_add(1)?;
        let (outcome, counter) = match &self.plan_quota_state {
            PlanQuotaFixtureState::DefaultEnvelope => (
                PlanQuotaOutcome::DefaultEnvelope,
                &mut self.plan_quota_succeeded,
            ),
            PlanQuotaFixtureState::Snapshot { level, windows } => (
                PlanQuotaOutcome::Snapshot {
                    level: level.clone(),
                    windows: windows.clone(),
                },
                &mut self.plan_quota_succeeded,
            ),
            PlanQuotaFixtureState::Expired { code, message } => (
                PlanQuotaOutcome::Expired {
                    code: *code,
                    message: message.clone(),
                },
                &mut self.plan_quota_expired,
            ),
            PlanQuotaFixtureState::TransientFailure => (
                PlanQuotaOutcome::TransientFailure,
                &mut self.plan_quota_failed,
            ),
            PlanQuotaFixtureState::RateLimited => (
                PlanQuotaOutcome::RateLimited,
                &mut self.plan_quota_rate_limited,
            ),
        };
        let next_counter = counter.checked_add(1)?;
        *counter = next_counter;
        self.plan_quota_started = started;
        Some(outcome)
    }
}

pub(crate) enum FastQuotaOutcome {
    InitialBalance,
    RecoveredBalance,
    Available(Vec<BalanceFixtureEntry>),
    Unavailable(Vec<BalanceFixtureEntry>),
    TransientFailure,
    RateLimited,
}

pub(crate) enum PlanQuotaOutcome {
    DefaultEnvelope,
    Snapshot {
        level: Option<String>,
        windows: Vec<PlanQuotaWindowFixture>,
    },
    Expired {
        code: i64,
        message: String,
    },
    TransientFailure,
    RateLimited,
}

/// Per-listener gates and counters for quota / MCP handshake control.
#[derive(Clone)]
pub(crate) struct ProviderUsageGates {
    counts: Arc<Mutex<ProviderUsageCounts>>,
    updates: tokio::sync::watch::Sender<ProviderUsageLiveState>,
    pub(super) quota_release: CancellationToken,
    pub(super) mcp_release: CancellationToken,
}

/// In-process handle sharing the exact same state and watch signal as the HTTP control routes.
#[derive(Clone)]
pub struct ProviderUsageControl {
    gates: ProviderUsageGates,
}

impl ProviderUsageControl {
    pub fn snapshot(&self) -> ProviderUsageLiveState {
        self.gates.snapshot()
    }

    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<ProviderUsageLiveState> {
        self.gates.updates.subscribe()
    }

    /// Waits on the state watch channel until `predicate` matches or `timeout` elapses.
    pub async fn wait_for_state(
        &self,
        mut predicate: impl FnMut(&ProviderUsageLiveState) -> bool,
        timeout: Duration,
    ) -> Result<ProviderUsageLiveState> {
        let mut rx = self.subscribe();
        tokio::time::timeout(timeout, async {
            loop {
                let current = rx.borrow_and_update().clone();
                if predicate(&current) {
                    return Ok(current);
                }
                rx.changed()
                    .await
                    .context("provider-usage state watch closed before predicate matched")?;
            }
        })
        .await
        .context("timed out waiting for provider-usage state transition")?
    }

    pub fn set_fast_balance(&self, state: BalanceFixtureState) -> Result<ProviderUsageLiveState> {
        self.gates.set_fast_balance(state)
    }

    pub fn set_plan_quota(&self, state: PlanQuotaFixtureState) -> Result<ProviderUsageLiveState> {
        self.gates.set_plan_quota(state)
    }

    pub fn arm_fast_quota_failure(&self) -> Result<ProviderUsageLiveState> {
        self.gates
            .arm_fast_quota_failure()
            .context("the prepared fast quota failure has not been consumed")
    }

    pub fn release(&self, quota: bool, mcp: bool) -> ProviderUsageLiveState {
        self.gates.release(quota, mcp)
    }

    /// Allows one unauthenticated `GET /v1/models` startup probe to be rejected as an owned
    /// fixture event while keeping catalog data withheld and all other requests strictly checked.
    pub fn allow_initial_keyless_models_get(&self) {
        self.gates.allow_initial_keyless_models_get();
    }
}

impl ProviderUsageGates {
    pub(crate) fn new() -> Self {
        let (updates, _) = tokio::sync::watch::channel(ProviderUsageLiveState::default());
        Self {
            counts: Arc::new(Mutex::new(ProviderUsageCounts::default())),
            updates,
            quota_release: CancellationToken::new(),
            mcp_release: CancellationToken::new(),
        }
    }

    pub(crate) fn control(&self) -> ProviderUsageControl {
        ProviderUsageControl {
            gates: self.clone(),
        }
    }

    pub(super) fn snapshot(&self) -> ProviderUsageLiveState {
        let counts = self.counts.lock().expect("fixture state poisoned");
        self.snapshot_with_counts(&counts)
    }

    fn publish(&self, snapshot: &ProviderUsageLiveState) {
        self.updates.send_replace(snapshot.clone());
    }

    fn update<R>(
        &self,
        f: impl FnOnce(&mut ProviderUsageCounts) -> R,
    ) -> (R, ProviderUsageLiveState) {
        let (result, snapshot) = {
            let mut counts = self.counts.lock().expect("fixture state poisoned");
            let result = f(&mut counts);
            (result, self.snapshot_with_counts(&counts))
        };
        self.publish(&snapshot);
        (result, snapshot)
    }

    fn snapshot_with_counts(&self, counts: &ProviderUsageCounts) -> ProviderUsageLiveState {
        ProviderUsageLiveState {
            slow_quota_started: counts.slow_quota_started,
            fast_quota_started: counts.fast_quota_started,
            fast_quota_failure_armed: counts.fast_quota_failure_armed,
            fast_quota_failed: counts.fast_quota_failed,
            fast_quota_succeeded: counts.fast_quota_succeeded,
            fast_quota_rate_limited: counts.fast_quota_rate_limited,
            fast_quota_mode: counts.fast_balance_state.mode_label().to_owned(),
            denied_quota_started: counts.denied_quota_started,
            plan_quota_started: counts.plan_quota_started,
            plan_quota_succeeded: counts.plan_quota_succeeded,
            plan_quota_failed: counts.plan_quota_failed,
            plan_quota_rate_limited: counts.plan_quota_rate_limited,
            plan_quota_expired: counts.plan_quota_expired,
            plan_quota_mode: counts.plan_quota_state.mode_label().to_owned(),
            mcp_started: counts.mcp_started,
            slow_quota_released: self.quota_release.is_cancelled(),
            mcp_released: self.mcp_release.is_cancelled(),
        }
    }

    pub(super) fn allow_initial_keyless_models_get(&self) {
        let mut counts = self.counts.lock().expect("fixture state poisoned");
        counts.initial_keyless_models_allowed = true;
    }

    pub(super) fn take_initial_keyless_models_allowed(&self) -> bool {
        let mut counts = self.counts.lock().expect("fixture state poisoned");
        std::mem::take(&mut counts.initial_keyless_models_allowed)
    }

    pub(super) fn bump_slow(&self) {
        self.update(|counts| counts.slow_quota_started += 1);
    }

    pub(super) fn bump_denied(&self) {
        self.update(|counts| counts.denied_quota_started += 1);
    }

    pub(super) fn bump_mcp(&self) {
        self.update(|counts| counts.mcp_started += 1);
    }

    pub(super) fn start_fast_quota(&self) -> Option<FastQuotaOutcome> {
        self.update(ProviderUsageCounts::next_fast_quota).0
    }

    pub(super) fn start_plan_quota(&self) -> Option<PlanQuotaOutcome> {
        self.update(ProviderUsageCounts::next_plan_quota).0
    }

    pub(super) fn arm_fast_quota_failure(&self) -> Option<ProviderUsageLiveState> {
        let snapshot = {
            let mut counts = self.counts.lock().expect("fixture state poisoned");
            if counts.fast_quota_failure_armed {
                return None;
            }
            counts.fast_quota_failure_armed = true;
            self.snapshot_with_counts(&counts)
        };
        self.publish(&snapshot);
        Some(snapshot)
    }

    pub(super) fn set_fast_balance(
        &self,
        state: BalanceFixtureState,
    ) -> Result<ProviderUsageLiveState> {
        state.validate()?;
        Ok(self
            .update(|counts| {
                counts.fast_balance_state = state;
                counts.fast_quota_failure_armed = false;
            })
            .1)
    }

    pub(super) fn set_plan_quota(
        &self,
        state: PlanQuotaFixtureState,
    ) -> Result<ProviderUsageLiveState> {
        state.validate()?;
        Ok(self.update(|counts| counts.plan_quota_state = state).1)
    }

    pub(super) fn release(&self, quota: bool, mcp: bool) -> ProviderUsageLiveState {
        if quota {
            self.quota_release.cancel();
        }
        if mcp {
            self.mcp_release.cancel();
        }
        let snapshot = self.snapshot();
        self.publish(&snapshot);
        snapshot
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsageLiveState {
    pub slow_quota_started: usize,
    pub fast_quota_started: usize,
    pub fast_quota_failure_armed: bool,
    pub fast_quota_failed: usize,
    #[serde(default)]
    pub fast_quota_succeeded: usize,
    #[serde(default)]
    pub fast_quota_rate_limited: usize,
    #[serde(default)]
    pub fast_quota_mode: String,
    pub denied_quota_started: usize,
    pub plan_quota_started: usize,
    #[serde(default)]
    pub plan_quota_succeeded: usize,
    #[serde(default)]
    pub plan_quota_failed: usize,
    #[serde(default)]
    pub plan_quota_rate_limited: usize,
    #[serde(default)]
    pub plan_quota_expired: usize,
    #[serde(default)]
    pub plan_quota_mode: String,
    pub mcp_started: usize,
    pub slow_quota_released: bool,
    pub mcp_released: bool,
}

impl Default for ProviderUsageLiveState {
    fn default() -> Self {
        Self {
            slow_quota_started: 0,
            fast_quota_started: 0,
            fast_quota_failure_armed: false,
            fast_quota_failed: 0,
            fast_quota_succeeded: 0,
            fast_quota_rate_limited: 0,
            fast_quota_mode: BalanceFixtureState::Default.mode_label().to_owned(),
            denied_quota_started: 0,
            plan_quota_started: 0,
            plan_quota_succeeded: 0,
            plan_quota_failed: 0,
            plan_quota_rate_limited: 0,
            plan_quota_expired: 0,
            plan_quota_mode: PlanQuotaFixtureState::DefaultEnvelope
                .mode_label()
                .to_owned(),
            mcp_started: 0,
            slow_quota_released: false,
            mcp_released: false,
        }
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ReleaseRequest {
    #[serde(default)]
    pub(super) quota: bool,
    #[serde(default)]
    pub(super) mcp: bool,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum ControlRequest {
    FailNextFastQuota {},
    SetFastBalance { state: BalanceFixtureState },
    SetPlanQuota { state: PlanQuotaFixtureState },
}

pub(crate) fn deepseek_balance(available: bool, balances: &[BalanceFixtureEntry]) -> Value {
    json!({
        "is_available": available,
        "balance_infos": balances.iter().map(|entry| json!({
            "currency": entry.currency,
            "total_balance": entry.total,
            "granted_balance": entry.granted,
            "topped_up_balance": entry.topped_up,
        })).collect::<Vec<_>>(),
    })
}

pub(crate) fn fast_deepseek_balance(total: &str, granted: &str) -> Value {
    deepseek_balance(
        true,
        &[
            BalanceFixtureEntry::usd(total, granted, "80.00"),
            BalanceFixtureEntry {
                currency: "CNY".to_owned(),
                total: "0.000000000000000001".to_owned(),
                granted: "0.000000000000000001".to_owned(),
                topped_up: "0.000000000000000000".to_owned(),
            },
        ],
    )
}

pub(crate) fn zhipu_quota_envelope() -> Value {
    json!({
        "success": true,
        "code": 200,
        "msg": "ok",
        "data": {
            "level": "fixture-plan",
            "limits": [
                {
                    "type": "TOKENS_LIMIT",
                    "unit": 3,
                    "number": 5,
                    "percentage": 95.0,
                    "currentValue": 95.0,
                    "usage": 100.0,
                    "nextResetTime": 1_700_000_000_000_i64,
                },
                {
                    "type": "TOKENS_LIMIT",
                    "unit": 6,
                    "number": 1,
                    "percentage": 10.0,
                    "currentValue": 10.0,
                    "usage": 100.0,
                    "nextResetTime": 1_700_086_400_000_i64,
                },
            ],
        },
    })
}
