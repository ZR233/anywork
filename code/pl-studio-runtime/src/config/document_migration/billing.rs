//! Historical price decoding. The original document is still owned by the config journal.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use pl_model::model::{ModelPricing, TariffSource, TariffSourceKind, parse_decimal};
use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Deserialize)]
struct MainPrices {
    models: Accounts,
}

#[derive(Deserialize)]
struct Accounts {
    #[serde(default)]
    providers: BTreeMap<String, Account>,
    #[serde(default)]
    accounts: BTreeMap<String, Account>,
}

#[derive(Deserialize)]
struct Account {
    catalog: Catalog,
}

#[derive(Deserialize)]
struct Catalog {
    #[serde(default)]
    additional_models: Vec<Model>,
    #[serde(default)]
    models: Vec<Model>,
}

#[derive(Deserialize)]
struct Model {
    pricing: Option<RateSpans>,
    extra: Option<Extra>,
}

#[derive(Deserialize)]
struct Extra {
    pricing: Option<RateSpans>,
}

type SpannedFields = BTreeMap<String, toml::Spanned<toml::Value>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateSpans {
    #[serde(default)]
    tiers: Vec<SpannedFields>,
    weekly_adjustment: Option<SpannedFields>,
}

const TIER_RATES: &[&str] = &[
    "inputPerMtok",
    "outputPerMtok",
    "cacheReadPerMtok",
    "cacheWritePerMtok",
];

/// The account override map holds JSON values, whose arbitrary-precision numbers
/// are not native TOML integers. Encode the billing fields through their typed
/// representations while leaving unrelated sparse override fields untouched.
pub(super) fn main_toml<'a>(
    document: &impl serde::Serialize,
    accounts: impl Iterator<Item = (&'a str, &'a pl_model::config::AccountConfig)>,
) -> Result<toml::Value> {
    let mut value = toml::Value::try_from(document)?;
    for (id, account) in accounts {
        let overrides = account.model_overrides();
        if overrides.is_empty() {
            continue;
        }
        let catalog = value
            .get_mut("models")
            .and_then(|models| models.get_mut("accounts"))
            .and_then(|accounts| accounts.get_mut(id))
            .and_then(|account| account.get_mut("catalog"))
            .context("account model catalog")?;
        let list = if catalog.get("additional_models").is_some() {
            "additional_models"
        } else {
            "models"
        };
        let models = catalog
            .get_mut(list)
            .and_then(toml::Value::as_array_mut)
            .context("model override list")?;
        ensure!(
            models.len() == overrides.len(),
            "model override count differs"
        );
        for (entry, declaration) in models.iter_mut().zip(overrides) {
            let source = declaration.extra.get("account_pricing_source");
            let pricing = declaration.extra.get("pricing");
            if source.is_none() && pricing.is_none() {
                continue;
            }
            let extra = entry
                .get_mut("extra")
                .and_then(toml::Value::as_table_mut)
                .context("model override extra fields")?;
            if let Some(source) = source {
                let source: TariffSource = serde_json::from_value(source.clone())?;
                extra.insert(
                    "account_pricing_source".into(),
                    toml::Value::try_from(source)?,
                );
            }
            if let Some(pricing) = pricing {
                let pricing: ModelPricing = serde_json::from_value(pricing.clone())?;
                extra.insert("pricing".into(), toml::Value::try_from(pricing)?);
            }
        }
    }
    Ok(value)
}

/// Change only historical rate values, using the TOML parser's spans rather than float values.
/// All structure, duplicate keys and non-billing fields are still checked by the regular loader.
pub(super) fn exact_price_tokens(content: &str) -> Result<String> {
    let document: MainPrices = toml::from_str(content).map_err(|mut error: toml::de::Error| {
        error.set_input(None);
        error
    })?;
    let mut edits = Vec::new();
    for account in document
        .models
        .providers
        .into_values()
        .chain(document.models.accounts.into_values())
    {
        for model in account
            .catalog
            .models
            .into_iter()
            .chain(account.catalog.additional_models)
        {
            for pricing in model
                .pricing
                .into_iter()
                .chain(model.extra.and_then(|extra| extra.pricing))
            {
                for fields in &pricing.tiers {
                    for key in TIER_RATES {
                        if let Some(value) = fields.get(*key) {
                            edits.push(rate_edit(content, value)?);
                        }
                    }
                }
                if let Some(value) = pricing
                    .weekly_adjustment
                    .as_ref()
                    .and_then(|fields| fields.get("multiplier"))
                {
                    edits.push(rate_edit(content, value)?);
                }
            }
        }
    }
    edits.sort_unstable_by_key(|(span, _)| std::cmp::Reverse(span.start));
    let mut adapted = content.to_owned();
    for (span, text) in edits {
        adapted.replace_range(span, &text);
    }
    Ok(adapted)
}

fn rate_edit(
    content: &str,
    value: &toml::Spanned<toml::Value>,
) -> Result<(std::ops::Range<usize>, String)> {
    let span = value.span();
    let exact = match value.get_ref() {
        toml::Value::Integer(value) => value.to_string(),
        toml::Value::Float(_) => normalize_legacy_rate(&content[span.clone()])?,
        _ => anyhow::bail!("historical rate must be a TOML number"),
    };
    Ok((span, format!("\"{exact}\"")))
}

/// An exponent belonged to the old number syntax, not to the current money format.
/// Shift the decimal point on text, then require exact Decimal representation.
fn normalize_legacy_rate(text: &str) -> Result<String> {
    let text = text.replace('_', "");
    let negative = text.starts_with('-');
    let number = text.strip_prefix(['+', '-']).unwrap_or(&text);
    let (base, exponent) = match number.split_once(['e', 'E']) {
        Some((base, exponent)) => (
            base,
            exponent
                .parse::<i64>()
                .context("invalid legacy rate exponent")?,
        ),
        None => (number, 0),
    };
    let (whole, fraction) = base.split_once('.').unwrap_or((base, ""));
    let mut digits = format!("{whole}{fraction}");
    ensure!(
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()),
        "invalid historical rate"
    );
    let leading = digits.len() - digits.trim_start_matches('0').len();
    if leading == digits.len() {
        return Ok("0".into());
    }
    digits = digits
        .trim_start_matches('0')
        .trim_end_matches('0')
        .to_owned();
    let point = i64::try_from(whole.len())?
        .checked_sub(i64::try_from(leading)?)
        .and_then(|point| point.checked_add(exponent))
        .context("historical rate exponent overflows")?;
    // Decimal cannot represent more than 29 integer digits or 28 fractional digits.
    ensure!(
        (-27..=29).contains(&point) && digits.len() <= 29,
        "historical rate exceeds Decimal precision"
    );
    let mut plain = if negative {
        "-".to_owned()
    } else {
        String::new()
    };
    if point <= 0 {
        plain.push_str("0.");
        plain.extend(std::iter::repeat_n('0', usize::try_from(-point)?));
        plain.push_str(&digits);
    } else {
        let point = usize::try_from(point)?;
        if point >= digits.len() {
            plain.push_str(&digits);
            plain.extend(std::iter::repeat_n('0', point - digits.len()));
        } else {
            plain.push_str(&digits[..point]);
            plain.push('.');
            plain.push_str(&digits[point..]);
        }
    }
    Ok(parse_decimal(&plain)
        .context("historical rate is not representable exactly")?
        .normalize()
        .to_string())
}

/// Convert an explicitly stored model declaration (or a detached discovery-cache record).
/// Neither route can create an official directory tariff.
pub(super) fn migrate_model_price(
    extra: &mut Map<String, Value>,
    kind: TariffSourceKind,
) -> Result<()> {
    let Some(price) = extra.get_mut("pricing").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    if price.get("kind").and_then(Value::as_str) != Some("rates") {
        return Ok(());
    }
    for tier in price
        .get_mut("tiers")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        for key in TIER_RATES {
            normalize_json_rate(tier.get_mut(*key))?;
        }
    }
    normalize_json_rate(
        price
            .get_mut("weeklyAdjustment")
            .and_then(|rule| rule.get_mut("multiplier")),
    )?;
    let reference = price
        .remove("source")
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|reference| !reference.trim().is_empty())
        .unwrap_or_else(|| "legacy model price declaration".into());
    let verified_at = price
        .remove("verifiedAt")
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    let pricing: ModelPricing = serde_json::from_value(Value::Object(price.clone()))?;
    pricing.validate()?;
    let mut source = serde_json::to_value(TariffSource {
        kind,
        reference,
        verified_at,
        service_tier: None,
        version: None,
    })?;
    // This payload is stored inside an untyped TOML map. Missing optional source fields
    // deserialize as None, while JSON null cannot be represented by TOML.
    source
        .as_object_mut()
        .context("tariff source must serialize as an object")?
        .retain(|_, value| !value.is_null());
    extra.insert("account_pricing_source".into(), source);
    Ok(())
}

fn normalize_json_rate(value: Option<&mut Value>) -> Result<()> {
    match value {
        Some(value @ Value::Number(_)) => {
            *value = Value::String(normalize_legacy_rate(&value.to_string())?);
        }
        Some(Value::String(text)) => *text = normalize_legacy_rate(text)?,
        Some(Value::Null) | None => {}
        _ => anyhow::bail!("invalid historical rate type"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_raw_toml_rate_digits_under_the_model_catalog_only() -> Result<()> {
        let source = r#"
            [models.accounts.custom.catalog]
            [[models.accounts.custom.catalog.models]]
            [models.accounts.custom.catalog.models.extra.pricing]
            kind = "rates"
            [[models.accounts.custom.catalog.models.extra.pricing.tiers]]
            inputPerMtok = 0.1234_5678_9012_3456_7890_1234_5678
            outputPerMtok = +12.300e-4
            [models.accounts.custom.catalog.models.extra.pricing.weeklyAdjustment]
            multiplier = 1.2500
            [unrelated]
            multiplier = 1.2500
        "#;
        let adapted = exact_price_tokens(source)?;
        let value: toml::Value = toml::from_str(&adapted)?;
        let model = &value["models"]["accounts"]["custom"]["catalog"]["models"][0];
        let price = &model["extra"]["pricing"];
        assert_eq!(
            price["tiers"][0]["inputPerMtok"].as_str(),
            Some("0.1234567890123456789012345678")
        );
        assert_eq!(price["tiers"][0]["outputPerMtok"].as_str(), Some("0.00123"));
        assert_eq!(
            price["weeklyAdjustment"]["multiplier"].as_str(),
            Some("1.25")
        );
        assert_eq!(value["unrelated"]["multiplier"].as_float(), Some(1.25));
        assert!(normalize_legacy_rate("1e-29").is_err());
        Ok(())
    }
}
