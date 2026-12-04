//! Exact money and the canonical decimal wire format used by billing contracts.

use std::{fmt, str::FromStr};

pub use rust_decimal::Decimal;
use rust_decimal::RoundingStrategy;
use serde::{Deserialize, Serialize};

/// An uppercase, three-letter currency code, without assuming a default or converting currencies.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Currency(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("currency code must contain exactly three ASCII letters")]
pub struct CurrencyError;

impl Currency {
    pub fn new(code: impl AsRef<str>) -> Result<Self, CurrencyError> {
        let code = code.as_ref().trim();
        if code.len() != 3 || !code.bytes().all(|byte| byte.is_ascii_alphabetic()) {
            return Err(CurrencyError);
        }
        Ok(Self(code.to_ascii_uppercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for Currency {
    type Err = CurrencyError;

    fn from_str(code: &str) -> Result<Self, Self::Err> {
        Self::new(code)
    }
}

impl TryFrom<String> for Currency {
    type Error = CurrencyError;

    fn try_from(code: String) -> Result<Self, Self::Error> {
        Self::new(code)
    }
}

impl From<Currency> for String {
    fn from(code: Currency) -> Self {
        code.0
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Money {
    pub currency: Currency,
    #[serde(with = "decimal_string")]
    pub amount: Decimal,
}

/// Formats a decimal without exponents, redundant trailing zeros or negative zero.
pub fn format_decimal(value: Decimal) -> String {
    value.normalize().to_string()
}

/// Parses plain decimal text exactly. JSON numbers and scientific notation are not wire amounts.
pub fn parse_decimal(text: &str) -> Result<Decimal, rust_decimal::Error> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = digits
        .split_once('.')
        .map_or((digits, None), |(whole, fraction)| (whole, Some(fraction)));
    if whole.is_empty()
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || fraction.is_some_and(|digits| {
            digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        return Err(rust_decimal::Error::ErrorString(
            "expected plain decimal text".into(),
        ));
    }

    // Trailing zeros are not significant, including when supplied at a scale > MAX_SCALE.
    let significant = if fraction.is_some() {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        text
    };
    Decimal::from_str_exact(significant).map(|value| value.normalize())
}

/// Applies the sole monetary rounding step for a single assessed amount.
pub fn round_cost(value: Decimal) -> Decimal {
    value
        .round_dp_with_strategy(12, RoundingStrategy::MidpointNearestEven)
        .normalize()
}

/// Serde adapters for canonical decimal strings, independent of dependency feature unification.
pub mod decimal_string {
    use serde::{Deserialize, Deserializer, Serializer, de};

    use super::{Decimal, format_decimal, parse_decimal};

    pub fn serialize<S: Serializer>(amount: &Decimal, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format_decimal(*amount))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
        let text = String::deserialize(deserializer)?;
        parse_decimal(&text).map_err(de::Error::custom)
    }

    pub mod option {
        use super::*;

        pub fn serialize<S: Serializer>(
            amount: &Option<Decimal>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match amount {
                Some(value) => serializer.serialize_some(&format_decimal(*value)),
                None => serializer.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Decimal>, D::Error> {
            Option::<String>::deserialize(deserializer)?
                .as_deref()
                .map(parse_decimal)
                .transpose()
                .map_err(de::Error::custom)
        }
    }
}

/// Exact addition for monetary aggregates. Returns `None` instead of rounding an
/// unrepresentable sum; check currency equality separately before aggregating.
pub fn checked_add_decimal(left: Decimal, right: Decimal) -> Option<Decimal> {
    checked_sum(left, right, i128::checked_add)
}

pub(super) fn checked_sub_decimal(left: Decimal, right: Decimal) -> Option<Decimal> {
    checked_sum(left, right, i128::checked_sub)
}

fn checked_sum(
    left: Decimal,
    right: Decimal,
    operation: fn(i128, i128) -> Option<i128>,
) -> Option<Decimal> {
    let left = left.normalize();
    let right = right.normalize();
    let scale = left.scale().max(right.scale());
    let align = |value: Decimal| {
        value
            .mantissa()
            .checked_mul(10_i128.checked_pow(scale.checked_sub(value.scale())?)?)
    };
    // At least one operand is already aligned (96 bits). If alignment or summation exceeds
    // i128 it cannot be cancelled down to 96 bits. With unlike normalized scales the
    // aligned coarser operand ends in zero and the finer one does not, so scale cannot fall.
    decimal_from_parts(operation(align(left)?, align(right)?)?, scale)
}

/// Exact product optionally scaled by `10^-extra_scale` (e.g. per-million rates).
/// Decimal::checked_mul can round itself and return Some, so preserve the exact coefficients.
pub(super) fn checked_product<const N: usize>(
    factors: [Decimal; N],
    extra_scale: u32,
) -> Option<Decimal> {
    if factors.iter().any(Decimal::is_zero) {
        return Some(Decimal::ZERO);
    }
    let mut scale = factors.iter().try_fold(extra_scale, |scale, factor| {
        scale.checked_add(factor.scale())
    })?;
    let mut mantissas = factors.map(|factor| factor.mantissa());
    // Cancel factors of ten before multiplying. This also handles rates whose raw product
    // would overflow but whose exact per-million charge is representable.
    while scale > 0 {
        let Some(two) = mantissas.iter().position(|factor| factor % 2 == 0) else {
            break;
        };
        let Some(five) = mantissas.iter().position(|factor| factor % 5 == 0) else {
            break;
        };
        mantissas[two] /= 2;
        mantissas[five] /= 5;
        scale = scale.checked_sub(1)?;
    }
    let mantissa = mantissas.into_iter().try_fold(1_i128, i128::checked_mul)?;
    decimal_from_parts(mantissa, scale)
}

fn decimal_from_parts(mut mantissa: i128, mut scale: u32) -> Option<Decimal> {
    if mantissa == 0 {
        return Some(Decimal::ZERO);
    }
    while scale > 0 && mantissa % 10 == 0 {
        mantissa /= 10;
        scale = scale.checked_sub(1)?;
    }
    Decimal::try_from_i128_with_scale(mantissa, scale).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_uses_exact_decimal_strings_and_canonical_currency() {
        for (input, expected) in [
            ("12.340000", "12.34"),
            ("-0.0000", "0"),
            (
                "0.0000000000000000000000000001",
                "0.0000000000000000000000000001",
            ),
            (
                "79228162514264337593543950335.00",
                "79228162514264337593543950335",
            ),
        ] {
            let money: Money = serde_json::from_value(serde_json::json!({
                "amount": input, "currency": " usd "
            }))
            .unwrap();
            assert_eq!(
                serde_json::to_value(money).unwrap(),
                serde_json::json!({
                    "amount": expected, "currency": "USD"
                })
            );
        }
        for invalid in [
            serde_json::json!(1.5),
            serde_json::json!("1e-6"),
            serde_json::json!("0.00000000000000000000000000001"),
            serde_json::json!("1_000"),
        ] {
            assert!(
                serde_json::from_value::<Money>(serde_json::json!({
                    "amount": invalid, "currency": "USD"
                }))
                .is_err()
            );
        }
        for invalid in ["", "US", "US0", "US$"] {
            assert!(serde_json::from_value::<Currency>(serde_json::json!(invalid)).is_err());
        }
    }
}
