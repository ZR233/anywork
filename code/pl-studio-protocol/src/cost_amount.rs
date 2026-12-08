/// A historic SQLite/JSONL amount, never used as a current billing dimension.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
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
