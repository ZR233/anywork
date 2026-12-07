//! Pure v35 account policy conversion; document version admission belongs to the product owner.
use crate::config::BillingKind;
use crate::model::{AccountTariff, AccountTariffDefinition, BillingPolicy, OveragePolicy};

/// Uses only as-recorded evidence. `official_endpoint` means a verified template canonical endpoint,
/// never merely a wire protocol. Authentication does not prove subscription inclusion.
pub fn legacy_billing_policy(
    kind: BillingKind,
    official_endpoint: bool,
    actual_tariff: Option<AccountTariffDefinition>,
) -> BillingPolicy {
    match kind {
        BillingKind::Metered => match actual_tariff {
            Some(tariff) => BillingPolicy::Metered {
                tariff: AccountTariff::Custom(Box::new(tariff)),
            },
            None if official_endpoint => BillingPolicy::Metered {
                tariff: AccountTariff::Standard,
            },
            None => BillingPolicy::Unknown,
        },
        BillingKind::Subscription => BillingPolicy::Subscription {
            overage: OveragePolicy::Unknown,
        },
        BillingKind::NoCharge => BillingPolicy::NoCharge,
        BillingKind::Unknown => BillingPolicy::Unknown,
    }
}

/// `None` stays automatic; explicit Unknown remains explicit. Never pass inferred as explicit.
pub fn migrate_legacy_billing_override(
    explicit: Option<BillingKind>,
    official_endpoint: bool,
    actual_tariff: Option<AccountTariffDefinition>,
) -> Option<BillingPolicy> {
    explicit.map(|kind| legacy_billing_policy(kind, official_endpoint, actual_tariff))
}

/// Converts a v35 override using the account's existing verified template/endpoint inference.
/// Construct `account` from the old non-billing fields; no current credentials, network, or
/// configuration store is consulted. A custom endpoint is not a canonical official sale.
pub fn migrate_legacy_account_billing(
    account: &super::AccountConfig,
    explicit: Option<BillingKind>,
    actual_tariff: Option<AccountTariffDefinition>,
) -> crate::Result<Option<BillingPolicy>> {
    Ok(migrate_legacy_billing_override(
        explicit,
        account.inferred_billing_kind()? == BillingKind::Metered
            || account
                .minimax_template()
                .is_some_and(|(region, _)| region.matches_base_url(&account.base_url)),
        actual_tariff,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_categories_preserve_intent_without_inventing_subscription_coverage() {
        for (kind, official, expected) in [
            (
                BillingKind::Metered,
                true,
                BillingPolicy::Metered {
                    tariff: AccountTariff::Standard,
                },
            ),
            (BillingKind::Metered, false, BillingPolicy::Unknown),
            (
                BillingKind::Subscription,
                true,
                BillingPolicy::Subscription {
                    overage: OveragePolicy::Unknown,
                },
            ),
            (
                BillingKind::Subscription,
                false,
                BillingPolicy::Subscription {
                    overage: OveragePolicy::Unknown,
                },
            ),
            (BillingKind::NoCharge, false, BillingPolicy::NoCharge),
            (BillingKind::Unknown, true, BillingPolicy::Unknown),
        ] {
            assert_eq!(legacy_billing_policy(kind, official, None), expected);
            assert_eq!(
                migrate_legacy_billing_override(Some(kind), official, None),
                Some(expected)
            );
            assert_eq!(migrate_legacy_billing_override(None, official, None), None);
        }
        let tariff = AccountTariffDefinition {
            pricing: crate::model::ModelPricing::rates(
                crate::model::Currency::new("USD").unwrap(),
                vec![crate::model::TokenPriceTier::flat(
                    crate::model::Decimal::ONE,
                    crate::model::Decimal::ONE,
                    None,
                    None,
                )],
            ),
            source: crate::model::TariffSource {
                kind: crate::model::TariffSourceKind::AccountConfiguration,
                reference: "old account rate".into(),
                verified_at: 1,
                service_tier: None,
                version: None,
                effective_from: None,
                effective_until: None,
            },
        };
        assert_eq!(
            legacy_billing_policy(BillingKind::Metered, false, Some(tariff.clone())),
            BillingPolicy::Metered {
                tariff: AccountTariff::Custom(Box::new(tariff))
            }
        );
    }
}

#[cfg(test)]
mod account_migration_tests {
    use super::*;
    #[test]
    fn migration_uses_template_endpoint_not_protocol_or_login_as_sales_evidence() {
        let catalog = super::super::builtin_account_catalog().unwrap();
        let mut account = catalog
            .templates
            .into_iter()
            .find(|entry| entry.id.as_str() == "openai")
            .unwrap()
            .account;
        assert_eq!(
            migrate_legacy_account_billing(&account, Some(BillingKind::Metered), None).unwrap(),
            Some(BillingPolicy::Metered {
                tariff: AccountTariff::Standard
            })
        );
        assert_eq!(
            migrate_legacy_account_billing(&account, None, None).unwrap(),
            None
        );
        account.base_url = "https://reseller.test/v1".into();
        assert_eq!(
            migrate_legacy_account_billing(&account, Some(BillingKind::Metered), None).unwrap(),
            Some(BillingPolicy::Unknown)
        );
        account.authentication = super::super::AccountAuthenticationMethod::ChatGpt;
        assert_eq!(
            migrate_legacy_account_billing(&account, Some(BillingKind::Subscription), None)
                .unwrap(),
            Some(BillingPolicy::Subscription {
                overage: OveragePolicy::Unknown
            })
        );
        for kind in [BillingKind::NoCharge, BillingKind::Unknown] {
            let migrated = migrate_legacy_account_billing(&account, Some(kind), None)
                .unwrap()
                .unwrap();
            assert_eq!(migrated.billing_kind(), kind);
        }
    }
}
