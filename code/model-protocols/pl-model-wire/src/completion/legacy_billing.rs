//! Version-1 single-dimensional accounting, read only at a versioned receipt migration boundary.
//! Raw number tokens and the snapshot are preserved; decoding does not classify historical money.
use crate::model::{
    CostAssessment, CostEvidence, CostUnknownReason, CostValue, UsageCosts, UsageReport,
    ZeroCostReason,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyCostAmountV1 {
    pub currency: String,
    #[serde(deserialize_with = "legacy_number")]
    pub amount: Box<RawValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LegacyUnpricedReasonV1 {
    MissingUsage,
    InvalidUsage,
    MissingPrice,
    MissingCacheUsage,
    UnsupportedServiceTier,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum LegacyPricingOutcomeV1 {
    Disabled,
    NoCharge,
    Unpriced {
        reason: LegacyUnpricedReasonV1,
    },
    Estimated {
        cost: LegacyCostAmountV1,
        cache_savings: Option<LegacyCostAmountV1>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyInferenceAccountingV1 {
    pub usage: UsageReport,
    pub pricing: LegacyPricingOutcomeV1,
    pub price_snapshot: Option<Box<RawValue>>,
    pub request_started_at: Option<i64>,
}

/// Full old billing row. Extra provenance is retained as raw JSON, not coerced into today's types.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyInferenceBillingRecordV1 {
    pub inference_id: String,
    pub accounting: LegacyInferenceAccountingV1,
    #[serde(flatten)]
    pub metadata: std::collections::BTreeMap<String, Box<RawValue>>,
}

impl PartialEq for LegacyInferenceAccountingV1 {
    fn eq(&self, other: &Self) -> bool {
        self.usage == other.usage
            && self.pricing == other.pricing
            && self.price_snapshot.as_deref().map(RawValue::get)
                == other.price_snapshot.as_deref().map(RawValue::get)
            && self.request_started_at == other.request_started_at
    }
}

impl PartialEq for LegacyCostAmountV1 {
    fn eq(&self, other: &Self) -> bool {
        self.currency == other.currency && self.amount.get() == other.amount.get()
    }
}

impl PartialEq for LegacyPricingOutcomeV1 {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Disabled, Self::Disabled) | (Self::NoCharge, Self::NoCharge) => true,
            (Self::Unpriced { reason: left }, Self::Unpriced { reason: right }) => left == right,
            (
                Self::Estimated {
                    cost: left,
                    cache_savings: left_savings,
                },
                Self::Estimated {
                    cost: right,
                    cache_savings: right_savings,
                },
            ) => left == right && left_savings == right_savings,
            _ => false,
        }
    }
}

fn legacy_number<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Box<RawValue>, D::Error> {
    let raw = Box::<RawValue>::deserialize(deserializer)?;
    validate_number_token(raw.get()).map_err(serde::de::Error::custom)?;
    Ok(raw)
}

fn validate_number_token(token: &str) -> Result<(), serde_json::Error> {
    use serde::de::{Error, IgnoredAny};

    // Exclude whitespace and other JSON value types before asking serde_json to
    // check the complete number grammar without converting it to a machine number.
    if !matches!(token.as_bytes().first(), Some(b'-' | b'0'..=b'9'))
        || !matches!(token.as_bytes().last(), Some(b'0'..=b'9'))
    {
        return Err(serde_json::Error::custom(
            "expected a legacy JSON number token",
        ));
    }
    serde_json::from_str::<IgnoredAny>(token).map(|_| ())
}

impl<'de> Deserialize<'de> for LegacyPricingOutcomeV1 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut fields =
            std::collections::BTreeMap::<String, Box<RawValue>>::deserialize(deserializer)?;
        let kind: String = serde_json::from_str(
            fields
                .remove("kind")
                .ok_or_else(|| serde::de::Error::missing_field("kind"))?
                .get(),
        )
        .map_err(serde::de::Error::custom)?;
        match kind.as_str() {
            "disabled" => Ok(Self::Disabled),
            "noCharge" => Ok(Self::NoCharge),
            "unpriced" => Ok(Self::Unpriced {
                reason: serde_json::from_str(
                    fields
                        .remove("reason")
                        .ok_or_else(|| serde::de::Error::missing_field("reason"))?
                        .get(),
                )
                .map_err(serde::de::Error::custom)?,
            }),
            "estimated" => Ok(Self::Estimated {
                cost: serde_json::from_str(
                    fields
                        .remove("cost")
                        .ok_or_else(|| serde::de::Error::missing_field("cost"))?
                        .get(),
                )
                .map_err(serde::de::Error::custom)?,
                cache_savings: fields
                    .remove("cacheSavings")
                    .map(|raw| serde_json::from_str(raw.get()).map_err(serde::de::Error::custom))
                    .transpose()?
                    .flatten(),
            }),
            _ => Err(serde::de::Error::custom(
                "unsupported legacy pricing outcome",
            )),
        }
    }
}

impl<'de> Deserialize<'de> for LegacyInferenceBillingRecordV1 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut fields =
            std::collections::BTreeMap::<String, Box<RawValue>>::deserialize(deserializer)?;
        let inference_id = serde_json::from_str(
            fields
                .remove("inferenceId")
                .ok_or_else(|| serde::de::Error::missing_field("inferenceId"))?
                .get(),
        )
        .map_err(serde::de::Error::custom)?;
        let accounting = serde_json::from_str(
            fields
                .remove("accounting")
                .ok_or_else(|| serde::de::Error::missing_field("accounting"))?
                .get(),
        )
        .map_err(serde::de::Error::custom)?;
        Ok(Self {
            inference_id,
            accounting,
            metadata: fields,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_amount_preserves_number_lexemes_without_machine_range_limits() {
        for token in [
            "0",
            "-0",
            "-0.1234567890123456789012345678901234",
            "1.23E+9999",
            "9e-9999",
        ] {
            let json = format!(r#"{{"currency":"USD","amount":{token}}}"#);
            let amount: LegacyCostAmountV1 = serde_json::from_str(&json).unwrap();
            assert_eq!(amount.amount.get(), token);
            assert_eq!(serde_json::to_string(&amount).unwrap(), json);
        }
    }

    #[test]
    fn legacy_amount_rejects_invalid_number_tokens() {
        for token in [
            "", " 1", "1 ", "01", "-01", "+1", ".1", "1.", "1e", "1e+", "1 2", "NaN", "null",
            "true", r#""1""#, "[1]", "{}",
        ] {
            assert!(validate_number_token(token).is_err(), "accepted {token:?}");
        }
        let json = r#"{"currency":"USD","amount":"1.23"}"#;
        assert!(serde_json::from_str::<LegacyCostAmountV1>(json).is_err());
    }
}

/// An old estimate did not label the tariff as standard or actual. Leave the
/// original amount in the immutable payload; absence of a label is not zero.
pub fn legacy_receipt_costs(pricing: &LegacyPricingOutcomeV1) -> UsageCosts {
    let reason = match pricing {
        LegacyPricingOutcomeV1::Estimated { .. } | LegacyPricingOutcomeV1::NoCharge => {
            CostUnknownReason::LegacyUnknown
        }
        LegacyPricingOutcomeV1::Disabled => CostUnknownReason::Disabled,
        LegacyPricingOutcomeV1::Unpriced { reason } => match reason {
            LegacyUnpricedReasonV1::MissingUsage => CostUnknownReason::MissingUsage,
            LegacyUnpricedReasonV1::InvalidUsage => CostUnknownReason::InvalidUsage,
            LegacyUnpricedReasonV1::MissingPrice => CostUnknownReason::MissingPrice,
            LegacyUnpricedReasonV1::MissingCacheUsage => CostUnknownReason::MissingCacheUsage,
            LegacyUnpricedReasonV1::UnsupportedServiceTier => {
                CostUnknownReason::UnsupportedServiceTier
            }
        },
    };
    let standard = CostAssessment::unknown(reason);
    let actual = if matches!(pricing, LegacyPricingOutcomeV1::NoCharge) {
        CostAssessment {
            value: CostValue::Zero {
                currency: None,
                reason: ZeroCostReason::NoCharge,
                evidence: CostEvidence::BillingPolicy,
            },
            tariff_snapshot: None,
            breakdown: None,
        }
    } else {
        standard.clone()
    };
    UsageCosts { standard, actual }
}

/// A historic SQLite/JSONL amount, never used as a current billing dimension.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LegacyCostAmount {
    pub currency: String,
    #[serde(deserialize_with = "legacy_finite_number")]
    pub amount: f64,
}

pub fn legacy_finite_number<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<f64, D::Error> {
    use serde::Deserialize;
    // A tagged legacy enum buffers arbitrary-precision JSON numbers.
    // Number understands that representation; direct f64 deserialization does not.
    serde_json::Number::deserialize(deserializer)?
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or_else(|| serde::de::Error::custom("legacy number must be finite"))
}
