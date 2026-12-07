use super::cost::format_decimal;
use pl_model::model::{
    AccountTariff, AccountTariffDefinition, BillingPolicy, DailyPriceWindow, ModelPricing,
    OveragePolicy, TariffSource, TariffSourceKind, TokenPriceTier, WeeklyPriceAdjustment,
};

use crate::api::studio::types::BridgeError;
use crate::api::studio::types::billing::*;

pub(crate) fn policy_intent(
    policy: Option<BridgeBillingPolicy>,
) -> Result<pl_studio_runtime::BillingPolicyIntent, BridgeError> {
    use pl_studio_runtime::BillingPolicyIntent;

    match policy {
        Some(policy) => Ok(BillingPolicyIntent::set(policy.try_into()?)),
        None => Ok(BillingPolicyIntent::clear()),
    }
}

impl TryFrom<BridgeBillingPolicy> for BillingPolicy {
    type Error = BridgeError;

    fn try_from(value: BridgeBillingPolicy) -> Result<Self, Self::Error> {
        Ok(match value {
            BridgeBillingPolicy::Metered { tariff } => Self::Metered {
                tariff: tariff.try_into()?,
            },
            BridgeBillingPolicy::Subscription { overage } => Self::Subscription {
                overage: match overage {
                    BridgeOveragePolicy::Included => OveragePolicy::Included,
                    BridgeOveragePolicy::Metered(tariff) => {
                        OveragePolicy::Metered(tariff.try_into()?)
                    }
                    BridgeOveragePolicy::Unknown => OveragePolicy::Unknown,
                },
            },
            BridgeBillingPolicy::NoCharge => Self::NoCharge,
            BridgeBillingPolicy::Unknown => Self::Unknown,
        })
    }
}

impl TryFrom<BridgeAccountTariff> for AccountTariff {
    type Error = BridgeError;

    fn try_from(value: BridgeAccountTariff) -> Result<Self, Self::Error> {
        match value {
            BridgeAccountTariff::Standard => Ok(Self::Standard),
            BridgeAccountTariff::Unknown => Ok(Self::Unknown),
            BridgeAccountTariff::Custom(definition) => {
                // Both typed DTOs share this wire shape; let the domain's Decimal/currency
                // deserializers reject noncanonical or out-of-range user input.
                let json = serde_json::to_value(definition)
                    .map_err(|e| BridgeError::invalid_argument(e.to_string()))?;
                let definition: AccountTariffDefinition = serde_json::from_value(json)
                    .map_err(|e| BridgeError::invalid_argument(e.to_string()))?;
                definition
                    .pricing
                    .validate()
                    .map_err(|e| BridgeError::invalid_argument(e.to_string()))?;
                Ok(Self::Custom(Box::new(definition)))
            }
        }
    }
}

impl From<BillingPolicy> for BridgeBillingPolicy {
    fn from(value: BillingPolicy) -> Self {
        match value {
            BillingPolicy::Metered { tariff } => Self::Metered {
                tariff: tariff.into(),
            },
            BillingPolicy::Subscription { overage } => Self::Subscription {
                overage: match overage {
                    OveragePolicy::Included => BridgeOveragePolicy::Included,
                    OveragePolicy::Metered(tariff) => BridgeOveragePolicy::Metered(tariff.into()),
                    OveragePolicy::Unknown => BridgeOveragePolicy::Unknown,
                },
            },
            BillingPolicy::NoCharge => Self::NoCharge,
            BillingPolicy::Unknown => Self::Unknown,
        }
    }
}

impl From<AccountTariff> for BridgeAccountTariff {
    fn from(value: AccountTariff) -> Self {
        match value {
            AccountTariff::Standard => Self::Standard,
            AccountTariff::Unknown => Self::Unknown,
            AccountTariff::Custom(definition) => {
                Self::Custom(Box::new(BridgeAccountTariffDefinition {
                    pricing: match definition.pricing {
                        ModelPricing::Unknown => BridgeTariffRates::Unknown,
                        ModelPricing::Rates {
                            currency,
                            tiers,
                            weekly_adjustment,
                        } => BridgeTariffRates::Rates {
                            currency: currency.to_string(),
                            tiers: tiers.iter().map(Into::into).collect(),
                            weekly_adjustment: weekly_adjustment
                                .as_ref()
                                .map(|adjustment| Box::new(adjustment.into())),
                        },
                    },
                    source: (&definition.source).into(),
                }))
            }
        }
    }
}

impl From<&TariffSource> for BridgeTariffSource {
    fn from(value: &TariffSource) -> Self {
        Self {
            kind: match value.kind {
                TariffSourceKind::Official => BridgeTariffSourceKind::Official,
                TariffSourceKind::AccountConfiguration => {
                    BridgeTariffSourceKind::AccountConfiguration
                }
                TariffSourceKind::ProviderDiscovery => BridgeTariffSourceKind::ProviderDiscovery,
                TariffSourceKind::AccountContract => BridgeTariffSourceKind::AccountContract,
            },
            reference: value.reference.clone(),
            verified_at: value.verified_at,
            service_tier: value.service_tier.clone(),
            version: value.version.clone(),
            effective_from: value.effective_from,
            effective_until: value.effective_until,
        }
    }
}

impl From<&TokenPriceTier> for BridgeTokenPriceTier {
    fn from(value: &TokenPriceTier) -> Self {
        Self {
            service_tier: value.service_tier.clone(),
            input_from: value.input_from,
            input_until: value.input_until,
            output_from: value.output_from,
            output_until: value.output_until,
            input_per_mtok: format_decimal(value.input_per_mtok),
            output_per_mtok: format_decimal(value.output_per_mtok),
            cache_read_per_mtok: value.cache_read_per_mtok.map(format_decimal),
            cache_write_per_mtok: value.cache_write_per_mtok.map(format_decimal),
        }
    }
}

impl From<&WeeklyPriceAdjustment> for BridgeWeeklyPriceAdjustment {
    fn from(value: &WeeklyPriceAdjustment) -> Self {
        Self {
            utc_offset_minutes: value.utc_offset_minutes,
            time_zone: value.time_zone.clone(),
            excluded_dates: value.excluded_dates.clone(),
            effective_from: value.effective_from,
            effective_until: value.effective_until,
            weekdays: value.weekdays.clone(),
            windows: value
                .windows
                .iter()
                .map(
                    |DailyPriceWindow {
                         start_minute,
                         end_minute,
                     }| BridgeDailyPriceWindow {
                        start_minute: *start_minute,
                        end_minute: *end_minute,
                    },
                )
                .collect(),
            multiplier: format_decimal(value.multiplier),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_intent_distinguishes_inference_unknown_and_subscription_overage() {
        for (bridge, domain) in [
            (None, None),
            (
                Some(BridgeBillingPolicy::Unknown),
                Some(BillingPolicy::Unknown),
            ),
            (
                Some(BridgeBillingPolicy::Subscription {
                    overage: BridgeOveragePolicy::Included,
                }),
                Some(BillingPolicy::Subscription {
                    overage: OveragePolicy::Included,
                }),
            ),
            (
                Some(BridgeBillingPolicy::Subscription {
                    overage: BridgeOveragePolicy::Unknown,
                }),
                Some(BillingPolicy::Subscription {
                    overage: OveragePolicy::Unknown,
                }),
            ),
        ] {
            assert_eq!(policy_intent(bridge.clone()).unwrap().value(), domain);
            assert_eq!(domain.map(BridgeBillingPolicy::from), bridge);
        }
    }

    #[test]
    fn custom_tariff_normalizes_decimal_without_rounding_and_rejects_invalid_input() {
        let policy = |price: &str| BridgeBillingPolicy::Subscription {
            overage: BridgeOveragePolicy::Metered(BridgeAccountTariff::Custom(Box::new(
                BridgeAccountTariffDefinition {
                    pricing: BridgeTariffRates::Rates {
                        currency: "EUR".into(),
                        tiers: vec![BridgeTokenPriceTier {
                            service_tier: Some("priority".into()),
                            input_from: 0,
                            input_until: None,
                            output_from: 0,
                            output_until: None,
                            input_per_mtok: price.into(),
                            output_per_mtok: "0.5".into(),
                            cache_read_per_mtok: None,
                            cache_write_per_mtok: Some("0".into()),
                        }],
                        weekly_adjustment: Some(Box::new(BridgeWeeklyPriceAdjustment {
                            utc_offset_minutes: 480,
                            time_zone: None,
                            excluded_dates: vec![],
                            effective_from: None,
                            effective_until: None,
                            weekdays: vec![1],
                            windows: vec![BridgeDailyPriceWindow {
                                start_minute: 60,
                                end_minute: 120,
                            }],
                            multiplier: "0.25".into(),
                        })),
                    },
                    source: BridgeTariffSource {
                        kind: BridgeTariffSourceKind::AccountContract,
                        reference: "self-contained fixture".into(),
                        verified_at: 1000,
                        service_tier: Some("priority".into()),
                        version: None,
                        effective_from: None,
                        effective_until: None,
                    },
                },
            ))),
        };
        let intent = policy_intent(Some(policy("0.00000000000000000000000000010"))).unwrap();
        let round_trip: BridgeBillingPolicy = intent.value().unwrap().into();
        assert_eq!(round_trip, policy("0.0000000000000000000000000001"));
        for invalid in ["1e-28", "0.00000000000000000000000000001", "-1"] {
            let error = policy_intent(Some(policy(invalid))).unwrap_err();
            assert_eq!(
                error.code,
                crate::api::studio::types::BridgeErrorCode::InvalidArgument,
                "{invalid}"
            );
        }
    }
}
