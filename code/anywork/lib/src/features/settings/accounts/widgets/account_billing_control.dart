import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../state/account_presentations.dart';
import 'account_menu_button.dart';
import 'account_sections.dart' show AccountInlineError, accountBillingLabel;

class AccountBillingControl extends StatelessWidget {
  const AccountBillingControl({
    required this.value,
    required this.onChanged,
    required this.onReset,
    super.key,
  });
  final AccountBillingPresentation value;
  final ValueChanged<BillingPolicy> onChanged;
  final VoidCallback onReset;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final policy = value.effective;
    final tariff = policy.tariff ?? policy.overage?.value;
    final canEdit = !value.saving && value.allowedOverrides.isNotEmpty;
    final override = value.billingPolicyOverride;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 8,
      children: [
        Text(
          l10n.costCurrentPolicy,
          style: Theme.of(context).textTheme.titleSmall,
        ),
        Wrap(
          spacing: 8,
          crossAxisAlignment: WrapCrossAlignment.center,
          runSpacing: 8,
          children: [
            if (value.allowedOverrides.isNotEmpty)
              AccountMenuButton(
                buttonKey: const ValueKey('account-billing-menu'),
                tooltip: l10n.costCurrentPolicy,
                label: _kindLabel(context, policy.kind),
                menuChildren: [
                  MenuItemButton(
                    key: const ValueKey('account-billing-automatic'),
                    onPressed: canEdit && override != null ? onReset : null,
                    leadingIcon: override == null
                        ? const Icon(Icons.check)
                        : null,
                    child: Text(
                      value.inferred == null
                          ? l10n.accountsAutomatic
                          : '${l10n.accountsAutomatic} · ${_kindLabel(context, value.inferred!.kind)}',
                    ),
                  ),
                  const Divider(),
                  for (final option in value.allowedOverrides)
                    MenuItemButton(
                      key: ValueKey('account-billing-${option.name}'),
                      onPressed: canEdit
                          ? () => onChanged(switch (option) {
                              AccountBilling.metered => BillingPolicy.metered(
                                policy.tariff ??
                                    policy.overage?.value ??
                                    const AccountTariff.unknown(),
                              ),
                              AccountBilling.subscription =>
                                BillingPolicy.subscription(
                                  policy.overage ??
                                      const OveragePolicy.unknown(),
                                ),
                              AccountBilling.noCharge =>
                                const BillingPolicy.noCharge(),
                              AccountBilling.unknown =>
                                const BillingPolicy.unknown(),
                            })
                          : null,
                      leadingIcon: override?.kind.name == option.name
                          ? const Icon(Icons.check)
                          : null,
                      child: Text(accountBillingLabel(l10n, option)),
                    ),
                ],
              )
            else
              Text(_kindLabel(context, policy.kind)),
            Text(
              override == null
                  ? l10n.settingsBillingAutomatic
                  : l10n.settingsBillingOverride,
              style: Theme.of(context).textTheme.labelMedium,
            ),
          ],
        ),
        if (policy.kind == BillingKind.subscription)
          _PolicyMenu<OveragePolicyKind>(
            label: l10n.costOverage,
            selected: policy.overage!.kind,
            values: OveragePolicyKind.values,
            choiceLabel: (kind) => _overageLabel(context, kind),
            enabled: canEdit,
            onChanged: (kind) => onChanged(
              BillingPolicy.subscription(switch (kind) {
                OveragePolicyKind.included => const OveragePolicy.included(),
                OveragePolicyKind.unknown => const OveragePolicy.unknown(),
                OveragePolicyKind.metered => OveragePolicy.metered(
                  tariff ?? const AccountTariff.unknown(),
                ),
              }),
            ),
          ),
        if (tariff != null)
          _PolicyMenu<AccountTariffKind>(
            label: l10n.costAccountRates,
            selected: tariff.kind,
            values: [
              AccountTariffKind.unknown,
              AccountTariffKind.standard,
              if (tariff.kind == AccountTariffKind.custom)
                AccountTariffKind.custom,
            ],
            choiceLabel: (kind) => _tariffLabel(context, kind),
            enabled: canEdit,
            onChanged: (kind) {
              final changed = switch (kind) {
                AccountTariffKind.standard => const AccountTariff.standard(),
                AccountTariffKind.unknown => const AccountTariff.unknown(),
                AccountTariffKind.custom => tariff,
              };
              onChanged(
                policy.kind == BillingKind.metered
                    ? BillingPolicy.metered(changed)
                    : BillingPolicy.subscription(
                        OveragePolicy.metered(changed),
                      ),
              );
            },
          ),
        if (tariff?.value case final definition?)
          Text(definition.source.reference),
        if (value.saving) const LinearProgressIndicator(minHeight: 2),
        if (value.error case final error?) AccountInlineError(message: error),
      ],
    );
  }
}

class _PolicyMenu<T extends Enum> extends StatelessWidget {
  const _PolicyMenu({
    required this.label,
    required this.selected,
    required this.values,
    required this.choiceLabel,
    required this.enabled,
    required this.onChanged,
  });
  final String label;
  final T selected;
  final List<T> values;
  final String Function(T) choiceLabel;
  final bool enabled;
  final ValueChanged<T> onChanged;

  @override
  Widget build(BuildContext context) => AccountMenuButton(
    buttonKey: ValueKey('account-billing-options-${selected.runtimeType}'),
    tooltip: label,
    label: '$label: ${choiceLabel(selected)}',
    menuChildren: [
      for (final value in values)
        MenuItemButton(
          key: ValueKey(
            'account-billing-option-${value.runtimeType}-${value.name}',
          ),
          leadingIcon: value == selected ? const Icon(Icons.check) : null,
          onPressed: enabled ? () => onChanged(value) : null,
          child: Text(choiceLabel(value)),
        ),
    ],
  );
}

String _kindLabel(BuildContext context, BillingKind kind) =>
    accountBillingLabel(context.l10n, AccountBilling.values.byName(kind.name));

String _overageLabel(BuildContext context, OveragePolicyKind kind) =>
    switch (kind) {
      OveragePolicyKind.unknown => context.l10n.costOverageUnknown,
      OveragePolicyKind.included => context.l10n.costOverageIncluded,
      OveragePolicyKind.metered => context.l10n.costOverageMetered,
    };

String _tariffLabel(BuildContext context, AccountTariffKind kind) =>
    switch (kind) {
      AccountTariffKind.unknown => context.l10n.costTariffUnknown,
      AccountTariffKind.standard => context.l10n.costTariffStandard,
      AccountTariffKind.custom => context.l10n.costTariffCustom,
    };

String billingPolicyLabel(
  BuildContext context,
  BillingPolicy policy, {
  required bool explicit,
}) =>
    '${_kindLabel(context, policy.kind)} · ${explicit ? context.l10n.settingsBillingOverride : context.l10n.settingsBillingAutomatic}';

class BillingPolicySummary extends StatelessWidget {
  const BillingPolicySummary({
    super.key,
    required this.policy,
    required this.explicit,
  });
  final BillingPolicy policy;
  final bool explicit;
  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final tariff = policy.tariff ?? policy.overage?.value;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(billingPolicyLabel(context, policy, explicit: explicit)),
        if (policy.overage case final overage?)
          Text('${l10n.costOverage}: ${_overageLabel(context, overage.kind)}'),
        if (tariff != null) Text(_tariffLabel(context, tariff.kind)),
        if (tariff?.value case final definition?)
          Text(definition.source.reference),
      ],
    );
  }
}
