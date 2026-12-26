import 'package:material_ui/material_ui.dart';

import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import 'account_identity.dart';
import 'account_menu_button.dart';
import 'account_sections.dart' show AccountInlineError;
import 'account_usage_metrics.dart';
import 'account_usage_refresh_frame.dart';
import 'account_usage_view.dart';
import 'acp_upgrade_banner.dart';
import 'chatgpt_connection_labels.dart';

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
      NativeAccountRowContent(
        :final accountLabel,
        chatGptConnection: Object(),
      ) =>
        accountLabel,
      NativeAccountRowContent(:final accountLabel, :final displayEndpoint) =>
        accountLabel ?? displayEndpoint,
      AcpAccountRowContent(:final sourceLabel, :final versionLabel) => [
        if (sourceLabel case final source? when source.isNotEmpty) source,
        if (versionLabel case final version? when version.isNotEmpty) version,
      ].join(' · '),
    };

    final identity = AccountIdentity(
      name: value.name,
      iconKey: value.iconKey,
      isDefault: value.isDefault,
      subtitle: subtitle,
      subtitleLayout: AccountIdentitySubtitleLayout.singleLine,
    );

    final billing = switch (value.content) {
      NativeAccountRowContent(:final billing) => billing,
      AcpAccountRowContent(:final billing) => billing,
    };
    final connectionBadge = value.enabled == false
        ? AccountStatusBadge(
            label: l10n.accountsDisabled,
            background: scheme.surfaceContainerHighest,
            indicator: scheme.onSurfaceVariant,
            labelLayout: AccountStatusLabelLayout.wrap,
          )
        : switch (value.content) {
            NativeAccountRowContent(:final chatGptConnection?) =>
              AccountStatusBadge(
                label: chatGptConnectionLabel(l10n, chatGptConnection),
                background: scheme.surfaceContainerHighest,
                indicator: scheme.onSurfaceVariant,
                labelLayout: AccountStatusLabelLayout.wrap,
              ),
            NativeAccountRowContent() => null,
            AcpAccountRowContent(:final status, :final phase) => () {
              final style = acpPhaseStyle(context, phase);
              return AccountStatusBadge(
                label: status,
                foreground: style.accent,
                background: style.background,
                indicator: style.accent,
                labelLayout: AccountStatusLabelLayout.wrap,
              );
            }(),
          };
    final missingCredentialLabel = switch (value.content) {
      NativeAccountRowContent(:final usage) =>
        AccountUsageView.standaloneMissingCredentialLabel(l10n, usage),
      AcpAccountRowContent() => null,
    };
    final wide = layout == AccountItemLayout.columns;
    final billingBadge = AccountBillingBadge(
      billing: billing,
      labelLayout: AccountStatusLabelLayout.wrap,
    );
    final statuses = [
      ?connectionBadge,
      if (missingCredentialLabel != null)
        AccountStatusBadge(
          label: missingCredentialLabel,
          background: scheme.surfaceContainerHighest,
          labelLayout: AccountStatusLabelLayout.wrap,
        ),
    ];
    final columnScale = MediaQuery.textScalerOf(context).scale(1).clamp(1, 1.3);

    final actions = value.actions;
    final canToggle =
        actions.contains(AccountRowAction.edit) && onEnabledChanged != null;
    MenuItemButton item(IconData icon, String label, VoidCallback onPressed) =>
        MenuItemButton(
          leadingIcon: Icon(icon, size: 18),
          onPressed: onPressed,
          child: Text(label),
        );

    // 行内操作位于整卡详情热区之内，各自的手势先赢得竞技场，因此操作不会导航。
    final menu = AccountMenuButton(
      buttonKey: ValueKey<String>(
        AccountViewKeyValues.rowMenu(value.key.kind.name, value.key.id),
      ),
      tooltip: l10n.settingsAccountActions,
      menuChildren: [
        if (value.enabled == false && canToggle)
          item(
            Icons.play_arrow_outlined,
            l10n.accountsEnableAccount,
            () => onEnabledChanged!(true),
          ),
        if (value.enabled != false) ...[
          if (actions.contains(AccountRowAction.refresh))
            item(
              Icons.refresh,
              l10n.settingsRefreshUsage,
              () => onAction(AccountRowAction.refresh),
            ),
          if (actions.contains(AccountRowAction.checkUpdate))
            item(
              Icons.system_update_alt,
              l10n.acpUpgradeCheck,
              () => onAction(AccountRowAction.checkUpdate),
            ),
          if (actions.contains(AccountRowAction.setDefault))
            item(
              Icons.star_outline,
              l10n.settingsSetAsDefaultAccount,
              () => onAction(AccountRowAction.setDefault),
            ),
        ],
        if (actions.contains(AccountRowAction.edit))
          item(
            Icons.edit_outlined,
            l10n.settingsEditAccount,
            () => onAction(AccountRowAction.edit),
          ),
        if ((value.enabled == true && canToggle ||
                actions.contains(AccountRowAction.delete)) &&
            actions.contains(AccountRowAction.edit))
          const Divider(),
        if (value.enabled == true && canToggle)
          item(
            Icons.pause_outlined,
            l10n.accountsDisableAccount,
            () => onEnabledChanged!(false),
          ),
        if (actions.contains(AccountRowAction.delete))
          item(
            Icons.delete_outline,
            l10n.settingsDeleteAccount,
            () => onAction(AccountRowAction.delete),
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
      NativeAccountRowContent(:final usage) =>
        usage.phase != AccountQueryPhase.unsupported &&
            missingCredentialLabel == null,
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
      child: InkWell(
        key: ValueKey<String>(
          AccountViewKeyValues.row(value.key.kind.name, value.key.id),
        ),
        borderRadius: BorderRadius.circular(16),
        onTap: onOpen,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 12),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Row(
                children: [
                  Expanded(child: identity),
                  if (wide) ...[
                    const SizedBox(width: 16),
                    SizedBox(width: 128.0 * columnScale, child: billingBadge),
                    const SizedBox(width: 12),
                    SizedBox(
                      width: 152.0 * columnScale,
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        spacing: 4,
                        children: statuses,
                      ),
                    ),
                  ],
                  const SizedBox(width: 8),
                  menu,
                ],
              ),
              if (!wide) ...[
                const SizedBox(height: 8),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [billingBadge, ...statuses],
                ),
              ],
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
              if (actions.contains(AccountRowAction.manageChatGptUsage))
                Align(
                  alignment: AlignmentDirectional.centerStart,
                  child: TextButton.icon(
                    onPressed: () =>
                        onAction(AccountRowAction.manageChatGptUsage),
                    icon: const Icon(Icons.open_in_new, size: 16),
                    label: Text(l10n.accountsChatGptUsage),
                  ),
                ),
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
      ),
    );
  }
}
