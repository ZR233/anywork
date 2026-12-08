use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BridgeBillingPolicy {
    Metered { tariff: BridgeAccountTariff },
    Subscription { overage: BridgeOveragePolicy },
    NoCharge,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum BridgeAccountTariff {
    Standard,
    Custom(Box<BridgeAccountTariffDefinition>),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum BridgeOveragePolicy {
    Included,
    Metered(BridgeAccountTariff),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeAccountTariffDefinition {
    pub pricing: BridgeTariffRates,
    pub source: BridgeTariffSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum BridgeTariffRates {
    Unknown,
    Rates {
        currency: String,
        tiers: Vec<BridgeTokenPriceTier>,
        weekly_adjustment: Option<Box<BridgeWeeklyPriceAdjustment>>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BridgeTariffSourceKind {
    Official,
    AccountConfiguration,
    ProviderDiscovery,
    AccountContract,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeTariffSource {
    pub kind: BridgeTariffSourceKind,
    pub reference: String,
    pub verified_at: i64,
    pub service_tier: Option<String>,
    pub version: Option<String>,
    #[serde(default)]
    pub effective_from: Option<i64>,
    #[serde(default)]
    pub effective_until: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeTokenPriceTier {
    pub service_tier: Option<String>,
    pub input_from: u64,
    pub input_until: Option<u64>,
    pub output_from: u64,
    pub output_until: Option<u64>,
    pub input_per_mtok: String,
    pub output_per_mtok: String,
    pub cache_read_per_mtok: Option<String>,
    pub cache_write_per_mtok: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeWeeklyPriceAdjustment {
    pub utc_offset_minutes: i16,
    #[serde(default)]
    pub time_zone: Option<String>,
    #[serde(default)]
    pub excluded_dates: Vec<String>,
    #[serde(default)]
    pub effective_from: Option<i64>,
    #[serde(default)]
    pub effective_until: Option<i64>,
    pub weekdays: Vec<u8>,
    pub windows: Vec<BridgeDailyPriceWindow>,
    pub multiplier: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeDailyPriceWindow {
    pub start_minute: u16,
    pub end_minute: u16,
}

/// Null update preserves the ACP policy; an explicit Clear removes it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub enum BridgeAcpBillingPolicyUpdate {
    Clear,
    Set { policy: BridgeBillingPolicy },
}
