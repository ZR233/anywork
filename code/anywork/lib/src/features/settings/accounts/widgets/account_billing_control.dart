import 'package:anywork_client/models.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/widgets/studio_menu_button.dart';
import '../state/account_presentations.dart';
import 'account_editor_grid.dart';
import 'account_menu_button.dart';
import 'account_sections.dart' show AccountInlineError, accountBillingLabel;

class AccountBillingControl extends StatelessWidget {
  const AccountBillingControl({
    required this.value,
    required this.onChanged,
    required this.onReset,
    this.fieldLayout = false,
    super.key,
  });
  final AccountBillingPresentation value;
  final ValueChanged<BillingPolicy> onChanged;
  final VoidCallback onReset;
  final bool fieldLayout;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final policy = value.effective;
    final tariff = policy.tariff ?? policy.overage?.value;
    final canEdit = !value.saving && value.allowedOverrides.isNotEmpty;
    final override = value.billingPolicyOverride;
    final policyLabel = _kindLabel(context, policy.kind);
    final source = override == null
        ? l10n.settingsBillingAutomatic
        : l10n.settingsBillingOverride;
    final policyMenu = _BillingMenu(
      buttonKey: const ValueKey('account-billing-menu'),
      label: l10n.costCurrentPolicy,
      selectedLabel: policyLabel,
      fieldLayout: fieldLayout,
      isPolicy: true,
      menuChildren: [
        if (value.allowedOverrides.isNotEmpty) ...[
          MenuItemButton(
            key: const ValueKey('account-billing-automatic'),
            onPressed: canEdit && override != null ? onReset : null,
            leadingIcon: _selectionIcon(override == null, fieldLayout),
            style: fieldLayout ? _itemStyle : null,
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
                      AccountBilling.subscription => BillingPolicy.subscription(
                        policy.overage ?? const OveragePolicy.unknown(),
                      ),
                      AccountBilling.noCharge => const BillingPolicy.noCharge(),
                      AccountBilling.unknown => const BillingPolicy.unknown(),
                    })
                  : null,
              leadingIcon: _selectionIcon(
                override?.kind.name == option.name,
                fieldLayout,
              ),
              style: fieldLayout ? _itemStyle : null,
              child: Text(accountBillingLabel(l10n, option)),
            ),
        ],
      ],
    );
    final options = <Widget>[
      if (policy.kind == BillingKind.subscription)
        _PolicyMenu<OveragePolicyKind>(
          label: l10n.costOverage,
          fieldLayout: fieldLayout,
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
          fieldLayout: fieldLayout,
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
                  : BillingPolicy.subscription(OveragePolicy.metered(changed)),
            );
          },
        ),
    ];
    final theme = Theme.of(context);
    final sourceLabel = Text(
      source,
      style: theme.textTheme.labelMedium?.copyWith(
        color: fieldLayout ? theme.colorScheme.onSurfaceVariant : null,
      ),
    );
    return Column(
      crossAxisAlignment: fieldLayout
          ? CrossAxisAlignment.stretch
          : CrossAxisAlignment.start,
      spacing: 8,
      children: [
        if (fieldLayout)
          AccountEditorGrid(
            fields: [
              Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                spacing: 4,
                children: [
                  policyMenu,
                  Padding(
                    padding: const EdgeInsetsDirectional.only(start: 12),
                    child: sourceLabel,
                  ),
                ],
              ),
              ...options,
            ],
          )
        else ...[
          Text(l10n.costCurrentPolicy, style: theme.textTheme.titleSmall),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [policyMenu, sourceLabel],
          ),
          ...options,
        ],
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
    required this.fieldLayout,
  });
  final String label;
  final T selected;
  final List<T> values;
  final String Function(T) choiceLabel;
  final bool enabled;
  final ValueChanged<T> onChanged;
  final bool fieldLayout;

  @override
  Widget build(BuildContext context) => _BillingMenu(
    buttonKey: ValueKey('account-billing-options-${selected.runtimeType}'),
    label: label,
    selectedLabel: choiceLabel(selected),
    fieldLayout: fieldLayout,
    menuChildren: [
      for (final value in values)
        MenuItemButton(
          key: ValueKey(
            'account-billing-option-${value.runtimeType}-${value.name}',
          ),
          leadingIcon: _selectionIcon(value == selected, fieldLayout),
          style: fieldLayout ? _itemStyle : null,
          onPressed: enabled ? () => onChanged(value) : null,
          child: Text(choiceLabel(value)),
        ),
    ],
  );
}

const _itemStyle = ButtonStyle(
  padding: WidgetStatePropertyAll(EdgeInsets.symmetric(horizontal: 16)),
);

Widget? _selectionIcon(bool selected, bool fieldLayout) => selected
    ? Icon(Icons.check, size: fieldLayout ? 20 : null)
    : fieldLayout
    ? const SizedBox(width: 20)
    : null;

class _BillingMenu extends StatelessWidget {
  const _BillingMenu({
    required this.buttonKey,
    required this.label,
    required this.selectedLabel,
    required this.fieldLayout,
    required this.menuChildren,
    this.isPolicy = false,
  });

  final Key buttonKey;
  final String label;
  final String selectedLabel;
  final bool fieldLayout;
  final List<Widget> menuChildren;
  final bool isPolicy;

  @override
  Widget build(BuildContext context) {
    final hasMenu = menuChildren.isNotEmpty;
    if (!fieldLayout) {
      return hasMenu
          ? AccountMenuButton(
              buttonKey: buttonKey,
              tooltip: label,
              label: isPolicy ? selectedLabel : '$label: $selectedLabel',
              menuChildren: menuChildren,
            )
          : Text(selectedLabel);
    }
    final theme = Theme.of(context);
    final field = InputDecorator(
      decoration: InputDecoration(
        labelText: label,
        // Let the button paint the field surface so its focus/hover ink stays visible.
        filled: !hasMenu && theme.inputDecorationTheme.filled,
        floatingLabelBehavior: FloatingLabelBehavior.always,
        border: theme.inputDecorationTheme.border ?? const OutlineInputBorder(),
        contentPadding: const EdgeInsets.symmetric(
          horizontal: 12,
          vertical: 12,
        ),
      ),
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 24),
        child: Row(
          children: [
            Expanded(
              child: Text(
                selectedLabel,
                style: theme.textTheme.bodyLarge,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
            ),
            if (hasMenu) ...[
              const SizedBox(width: 8),
              const Icon(Icons.arrow_drop_down, size: 24),
            ],
          ],
        ),
      ),
    );
    if (!hasMenu) return field;
    return LayoutBuilder(
      builder: (context, constraints) {
        final width = constraints.maxWidth;
        return StudioMenuButton(
          buttonKey: buttonKey,
          tooltip: label,
          consumeOutsideTap: true,
          crossAxisUnconstrained: false,
          // The scrollable menu uses intrinsic cross-axis sizing. Give each
          // item the full interior width; its button owns the side padding
          // and check slot, so neither needs to be subtracted from this box.
          menuChildren: [
            for (final item in menuChildren)
              SizedBox(width: width, child: item),
          ],
          menuStyle: const MenuStyle(
            padding: WidgetStatePropertyAll(EdgeInsets.symmetric(vertical: 4)),
          ),
          buttonStyle: TextButton.styleFrom(
            padding: EdgeInsets.zero,
            minimumSize: const Size(0, 40),
            tapTargetSize: MaterialTapTargetSize.shrinkWrap,
            visualDensity: VisualDensity.standard,
            backgroundColor: theme.inputDecorationTheme.filled
                ? theme.inputDecorationTheme.fillColor
                : null,
            foregroundColor: theme.colorScheme.onSurfaceVariant,
          ),
          child: field,
        );
      },
    );
  }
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
