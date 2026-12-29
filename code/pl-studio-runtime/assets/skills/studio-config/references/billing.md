# Native account prices and billing

## Account billing policy

The optional `billing_policy` is an actual-charge policy, not the model's official
standard price. On a Native account, omitting it selects the current inferred
template/endpoint policy. ChatGPT subscription sign-in defaults to subscription
with unknown overage. An explicit policy overrides either default, including for
ChatGPT accounts. Changing billing never switches authentication, purchases a
plan, or recalculates old calls. For example,
merge this into an existing account only when the subscription really includes
the calls without additional charges:

```toml
[models.accounts.deepseek.billing_policy]
kind = "subscription"

[models.accounts.deepseek.billing_policy.overage]
kind = "included"
```

The supported `kind` values are `metered`, `subscription`, `noCharge`, and
`unknown`. A `metered` policy requires a `tariff` object with `kind` of
`standard`, `custom`, or `unknown`; custom tariffs also require their typed
pricing and source. A `subscription` requires an `overage` object: its `kind`
is `unknown`, `included`, or `metered` (the latter carries a tariff in `value`).
Use the account editor for custom tariff declarations. `noCharge` explicitly
declares no incremental charge; `unknown` explicitly says the policy is unknown.
Neither changes official standard pricing. Subscription, authentication and a
model listing alone do not establish included coverage or a zero charge.

Official catalog prices are a list of independently sourced currency tables.
Delegation prefers the current official USD unit rates at the base tier
(zero tokens for tier matching). For a manual entry in an explicit catalog,
the first candidate list can include a short `description` and, when
official USD rates are unavailable, a public comparison price. Both are
visible to the deciding model. Keep private account rates out of these fields.
Merge the relevant fields into the existing model entry. This example uses
illustrative nonnegative decimal strings in USD per million tokens.

```toml
[models.accounts.example.catalog.models."example-small"]
manual = true
description = "Lightweight model for search and summarization."
reference_usd_per_mtok = { input = "0.20", output = "0.80", cacheRead = "0.02" }
```

Omit `cacheRead` and `cacheWrite` when unknown. Without both `input` and
`output`, omit the whole price field. Reference prices only inform selection.
The priority remains no-charge, subscription, then metered; comparing USD prices
does not change the account's billing category or actual-charge currency.
Official tariffs are read-only. Account `pricing` and custom `billing_policy`
tariffs are private rate declarations.

For an existing `metered` policy with `tariff.kind = "custom"` and its complete
typed `tariff.value.pricing`, optional source validity and weekly conditions can
be merged as follows. This is a shape example, not a provider offer or a complete
standalone account; retain the existing currency and tiers:

```toml
[models.accounts.example.billing_policy.tariff.value.source]
kind = "accountConfiguration"
reference = "Example account contract"
verifiedAt = 1796601600
effectiveFrom = 1796601600
effectiveUntil = 1798732800

[models.accounts.example.billing_policy.tariff.value.pricing.weeklyAdjustment]
timeZone = "Asia/Shanghai"
weekdays = [1, 2, 3, 4, 5]
windows = [{ startMinute = 1320, endMinute = 120 }]
excludedDates = ["2026-12-25"]
multiplier = "0.5"
```

Source validity uses Unix seconds with an inclusive start and exclusive end.
Weekly adjustments also accept optional `effectiveFrom` and `effectiveUntil`.
Use an IANA `timeZone`, or a fixed `utcOffsetMinutes`; do not combine a zone
with a nonzero fixed offset. Weekdays use Monday = 1 through Sunday = 7.
The example's Monday window extends from Monday 22:00 to Tuesday 02:00,
excluding the endpoint; `excludedDates` checks the window's starting local
date. Monetary rates and multipliers are exact decimal strings. Validate the
saved tariff in Settings and inspect the matched rates; a reference estimate
is not proof of the provider's final charge.

To restore automatic inference, clear the override in Settings or remove
the entire `billing_policy` table and its child tables from TOML. Setting
`kind = "unknown"` instead is an explicit override and does not restore inference.
Save through the existing settings flow and inspect the effective and inferred
policies; a saved policy is not proof of a provider's actual settlement.
