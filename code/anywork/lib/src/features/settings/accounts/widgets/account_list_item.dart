import 'package:material_ui/material_ui.dart';

import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import 'account_identity.dart';
import 'account_sections.dart';
import 'account_usage_metrics.dart';
import 'account_usage_view.dart';
import 'account_usage_refresh_frame.dart';
import 'acp_upgrade_banner.dart';

class AccountListItem extends StatelessWidget {
  const AccountListItem({
    required this.value,
    required this.layout,
    this.selected = false,
    this.onEnabledChanged,
    super.key,
    required this.onOpen,
    required this.onAction,
  });

  final AccountRowPresentation value;
  final AccountItemLayout layout;
  final bool selected;
  final ValueChanged<bool>? onEnabledChanged;
  final VoidCallback onOpen;
  final ValueChanged<AccountRowAction> onAction;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;

    final acpContent = switch (value.content) {
      final AcpAccountRowContent acp => acp,
      _ => null,
    };
    final upgradeAvailable =
        acpContent?.upgrade?.phase == AcpUpgradePhase.updateAvailable;

    final subtitle = switch (value.content) {
      NativeAccountRowContent(:final accountLabel, :final displayEndpoint) =>
        accountLabel ?? displayEndpoint,
      AcpAccountRowContent(:final sourceLabel, :final versionLabel) => [
        if (sourceLabel case final source? when source.isNotEmpty) source,
        if (versionLabel case final version? when version.isNotEmpty) version,
      ].join(' · '),
    };

    final detailTarget = InkWell(
      key: ValueKey<String>(
        AccountViewKeyValues.row(value.key.kind.name, value.key.id),
      ),
      borderRadius: BorderRadius.circular(12),
      onTap: onOpen,
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 4),
        child: AccountIdentity(
          name: value.name,
          iconKey: value.iconKey,
          isDefault: value.isDefault,
          subtitle: subtitle,
          subtitleLayout: AccountIdentitySubtitleLayout.singleLine,
        ),
      ),
    );

    final statusBadge = switch (value.content) {
      NativeAccountRowContent(:final billing) => AccountBillingBadge(
        billing: billing,
        labelLayout: AccountStatusLabelLayout.singleLine,
      ),
      AcpAccountRowContent(:final status, :final phase) => () {
        final style = acpPhaseStyle(context, phase);
        return AccountStatusBadge(
          label: status,
          foreground: style.accent,
          background: style.background,
          indicator: style.accent,
          labelLayout: AccountStatusLabelLayout.singleLine,
        );
      }(),
    };

    final menuActions = [
      for (final action in value.actions)
        if (action != AccountRowAction.upgrade &&
            action != AccountRowAction.cancelUpgrade)
          action,
    ];

    // Menu is a sibling of the detail target: opening/actions never bubble to it.
    final menu = AccountMenuButton(
      buttonKey: ValueKey<String>(
        AccountViewKeyValues.rowMenu(value.key.kind.name, value.key.id),
      ),
      tooltip: l10n.settingsAccountActions,
      menuChildren: [
        for (final action in menuActions)
          MenuItemButton(
            onPressed: () => onAction(action),
            child: Text(switch (action) {
              AccountRowAction.refresh => l10n.settingsRefreshUsage,
              AccountRowAction.checkUpdate => l10n.acpUpgradeCheck,
              AccountRowAction.setDefault => l10n.settingsSetAsDefaultAccount,
              AccountRowAction.edit => l10n.settingsEditAccount,
              AccountRowAction.delete => l10n.settingsDeleteAccount,
              AccountRowAction.upgrade => l10n.acpUpgradeActionGeneric,
              AccountRowAction.cancelUpgrade => l10n.acpInstallCancel,
            }),
          ),
      ],
    );

    final usage = switch (value.content) {
      NativeAccountRowContent(:final usage) => AccountUsageView(
        value: usage,
        density: AccountMetricDensity.summary,
        showUpdated: false,
        onRetry: () => onAction(AccountRowAction.refresh),
      ),
      AcpAccountRowContent(:final usage) =>
        usage == null
            ? const SizedBox.shrink()
            : AcpUsageMetrics(
                value: usage,
                density: AccountMetricDensity.summary,
              ),
    };

    final hasUsage = switch (value.content) {
      NativeAccountRowContent() => true,
      AcpAccountRowContent(:final usage) => usage != null,
    };

    final showUpgradeBanner = switch (acpContent?.upgrade?.phase) {
      AcpUpgradePhase.checking ||
      AcpUpgradePhase.updateAvailable ||
      AcpUpgradePhase.upgrading ||
      AcpUpgradePhase.pendingSwitch ||
      AcpUpgradePhase.incompatibleMajor ||
      AcpUpgradePhase.failed => true,
      _ => false,
    };

    final cardColor = selected
        ? scheme.surfaceContainerHigh
        : scheme.surfaceContainerLow;
    final borderColor = selected
        ? scheme.primary.withValues(alpha: 0.45)
        : upgradeAvailable
        ? scheme.primary.withValues(alpha: 0.35)
        : scheme.outlineVariant.withValues(alpha: 0.48);

    return Card(
      margin: EdgeInsets.zero,
      elevation: 0,
      color: cardColor,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: BorderSide(color: borderColor, width: selected ? 1.5 : 1),
      ),
      clipBehavior: Clip.antiAlias,
      child: Padding(
        padding: EdgeInsets.symmetric(
          horizontal: layout == AccountItemLayout.columns ? 20 : 16,
          vertical: 16,
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Row(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Expanded(
                  child: layout == AccountItemLayout.columns
                      ? Row(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Expanded(child: detailTarget),
                            const SizedBox(width: 12),
                            Padding(
                              padding: const EdgeInsets.only(top: 6),
                              child: statusBadge,
                            ),
                          ],
                        )
                      : Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            detailTarget,
                            const SizedBox(height: 8),
                            Padding(
                              padding: const EdgeInsets.only(left: 4),
                              child: Wrap(
                                spacing: 8,
                                crossAxisAlignment: WrapCrossAlignment.center,
                                children: [
                                  statusBadge,
                                  if (value.enabled == false)
                                    Text(
                                      l10n.settingsStateDisabled,
                                      style: theme.textTheme.labelMedium,
                                    ),
                                ],
                              ),
                            ),
                          ],
                        ),
                ),
                const SizedBox(width: 8),
                if (value.enabled case final enabled?)
                  AccountEnabledSwitch(
                    name: value.name,
                    enabled: enabled,
                    showLabel: layout == AccountItemLayout.columns,
                    onChanged: value.actions.contains(AccountRowAction.edit)
                        ? onEnabledChanged
                        : null,
                  ),
                menu,
              ],
            ),
            if (value.operationError case final error?) ...[
              const SizedBox(height: 10),
              AccountInlineError(message: error),
            ],
            if (showUpgradeBanner && acpContent?.upgrade != null) ...[
              const SizedBox(height: 12),
              AcpUpgradeBanner(
                upgrade: acpContent!.upgrade!,
                compact: true,
                upgradeButtonKey: ValueKey<String>(
                  AccountViewKeyValues.rowUpgrade(
                    value.key.kind.name,
                    value.key.id,
                  ),
                ),
                cancelButtonKey: ValueKey<String>(
                  AccountViewKeyValues.rowCancelUpgrade(
                    value.key.kind.name,
                    value.key.id,
                  ),
                ),
                checkButtonKey: ValueKey<String>(
                  AccountViewKeyValues.rowCheckUpdate(
                    value.key.kind.name,
                    value.key.id,
                  ),
                ),
                onUpgrade: () => onAction(AccountRowAction.upgrade),
                onCancel: () => onAction(AccountRowAction.cancelUpgrade),
                onCheckUpdate: () => onAction(AccountRowAction.checkUpdate),
              ),
            ],
            if (hasUsage) ...[
              const SizedBox(height: 12),
              AccountUsageRefreshFrame(
                refreshing: switch (value.content) {
                  NativeAccountRowContent(:final usage) =>
                    usage.phase == AccountQueryPhase.loading,
                  AcpAccountRowContent(:final usage) => usage?.busy ?? false,
                },
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    color: scheme.surfaceContainerLowest.withValues(
                      alpha: 0.72,
                    ),
                    borderRadius: BorderRadius.circular(12),
                    border: Border.all(
                      color: scheme.outlineVariant.withValues(alpha: 0.35),
                    ),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 14,
                      vertical: 12,
                    ),
                    child: usage,
                  ),
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }
}
