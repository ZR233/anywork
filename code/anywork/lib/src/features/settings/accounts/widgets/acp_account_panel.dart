import 'package:material_ui/material_ui.dart';

import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import 'account_sections.dart';
import 'account_usage_metrics.dart';
import 'account_usage_refresh_frame.dart';
import 'acp_upgrade_banner.dart';

class AcpAccountPanel extends StatelessWidget {
  const AcpAccountPanel({
    required this.value,
    required this.onAction,
    required this.onLoginMethodChanged,
    this.showUsage = false,
    this.omitQueryUsageAction = false,
    this.showMaintenance = true,
    this.showSecondaryRestart = true,
    super.key,
  });
  final AcpAccountPresentation value;
  final ValueChanged<AcpAccountAction> onAction;
  final ValueChanged<String> onLoginMethodChanged;
  final bool showUsage;
  final bool omitQueryUsageAction;
  final bool showMaintenance;
  final bool showSecondaryRestart;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final theme = Theme.of(context);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 12,
      children: [
        _connection(context, l10n),
        if (showUsage) ...[
          Text(
            l10n.acpUsageTitle,
            style: theme.textTheme.titleMedium?.copyWith(
              fontWeight: FontWeight.w700,
            ),
          ),
          AccountUsageRefreshFrame(
            refreshing: value.usage.busy,
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: theme.colorScheme.surfaceContainerLow,
                borderRadius: BorderRadius.circular(12),
              ),
              child: Padding(
                padding: const EdgeInsets.all(12),
                child: AcpUsageMetrics(value: value.usage),
              ),
            ),
          ),
        ],
        if (showMaintenance)
          AcpAccountMaintenance(value: value, onAction: onAction),
      ],
    );
  }

  Widget _connection(BuildContext context, AppLocalizations l10n) {
    final actions = _connectionActions(context, l10n);
    final status = _connectionStatus(context);
    final hasMethods = value.loginMethods.isNotEmpty;
    return AccountActionLayout(
      minInlineWidth: hasMethods
          ? double.infinity
          : actions.length <= 1 && value.error == null && value.message == null
          ? 308
          : 500,
      information: hasMethods
          ? Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              spacing: 8,
              children: [status, ..._loginMethods(context, l10n)],
            )
          : status,
      actions: actions,
    );
  }

  List<Widget> _connectionActions(BuildContext context, AppLocalizations l10n) {
    final primary = value.hasPrimaryAction ? value.primaryAction : null;
    final showUpgrade = value.upgrade == null && showMaintenance;
    final showCancelPreparation =
        value.upgrade?.phase != AcpUpgradePhase.upgrading;
    final actions = value.availableActions.where(
      (action) => switch (action) {
        AcpAccountAction.openGuide || AcpAccountAction.openTerms => false,
        AcpAccountAction.upgrade || AcpAccountAction.checkUpdate => showUpgrade,
        AcpAccountAction.cancelPreparation => showCancelPreparation,
        AcpAccountAction.queryUsage => !omitQueryUsageAction,
        AcpAccountAction.restart =>
          showSecondaryRestart || primary == AcpAccountAction.restart,
        _ => true,
      },
    );
    return [
      for (final action in actions)
        if (action != primary) _actionButton(context, l10n, action),
      if (primary != null && actions.contains(primary))
        _actionButton(context, l10n, primary, primary: true),
    ];
  }

  Widget _actionButton(
    BuildContext context,
    AppLocalizations l10n,
    AcpAccountAction action, {
    bool primary = false,
  }) {
    final style = accountActionButtonStyle(context);
    final key = ValueKey<String>(AccountViewKeyValues.acpAction(action.name));
    final icon = Icon(_acpActionIcon(action), size: 18);
    final label = Text(
      action == AcpAccountAction.queryUsage && value.usage.queried
          ? l10n.acpUsageRefresh
          : acpActionLabel(l10n, action),
    );
    void press() => onAction(action);
    if (primary && action != AcpAccountAction.check) {
      return FilledButton.icon(
        style: style,
        key: key,
        onPressed: press,
        icon: icon,
        label: label,
      );
    }
    if (action == AcpAccountAction.restart ||
        (action == AcpAccountAction.check &&
            value.primaryAction == AcpAccountAction.restart)) {
      return TextButton.icon(
        style: style,
        key: key,
        onPressed: press,
        icon: icon,
        label: label,
      );
    }
    return OutlinedButton.icon(
      style: style,
      key: key,
      onPressed: press,
      icon: icon,
      label: label,
    );
  }

  Widget _connectionStatus(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final style = acpPhaseStyle(context, value.phase);
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      spacing: 10,
      children: [
        Padding(
          padding: const EdgeInsets.only(top: 2),
          child: Icon(style.icon, size: 20, color: style.accent),
        ),
        Expanded(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.stretch,
            spacing: 5,
            children: [
              Text(
                value.status,
                style: theme.textTheme.titleSmall?.copyWith(
                  fontWeight: FontWeight.w700,
                ),
              ),
              if (value.message case final message?)
                AccountSelectableText(
                  message,
                  style: theme.textTheme.bodySmall?.copyWith(
                    color: scheme.onSurfaceVariant,
                  ),
                ),
              if (value.error case final error?)
                Semantics(
                  liveRegion: true,
                  child: AccountSelectableText(
                    error,
                    style: theme.textTheme.bodySmall?.copyWith(
                      color: scheme.error,
                    ),
                  ),
                ),
              if (value.phase == AcpPresentationPhase.preparing ||
                  value.progress != null)
                LinearProgressIndicator(value: value.progress, minHeight: 4),
              if (value.progressLabel case final label?)
                Text(
                  label,
                  style: theme.textTheme.labelMedium?.copyWith(
                    color: scheme.onSurfaceVariant,
                  ),
                ),
            ],
          ),
        ),
      ],
    );
  }

  List<Widget> _loginMethods(BuildContext context, AppLocalizations l10n) => [
    Text(
      l10n.acpAuthMethodSelectHint,
      style: Theme.of(context).textTheme.titleSmall,
    ),
    for (final method in value.loginMethods)
      _AcpLoginMethodCard(
        method: method,
        selected: value.selectedLoginMethod == method.id,
        enabled: value.canSelectLoginMethod,
        recommendedLabel: l10n.acpAuthRecommendedBadge,
        onTap: () => onLoginMethodChanged(method.id),
      ),
  ];
}

IconData _acpActionIcon(AcpAccountAction action) => switch (action) {
  AcpAccountAction.prepare => Icons.download_outlined,
  AcpAccountAction.cancelPreparation => Icons.close,
  AcpAccountAction.usePrepared => Icons.check_circle_outline,
  AcpAccountAction.upgrade => Icons.upgrade_rounded,
  AcpAccountAction.checkUpdate => Icons.update_rounded,
  AcpAccountAction.check => Icons.sync,
  AcpAccountAction.login => Icons.open_in_browser,
  AcpAccountAction.cancelAuthentication => Icons.close,
  AcpAccountAction.restart => Icons.restart_alt,
  AcpAccountAction.retry => Icons.refresh,
  AcpAccountAction.queryUsage => Icons.pie_chart_outline,
  AcpAccountAction.openGuide => Icons.open_in_new,
  AcpAccountAction.openTerms => Icons.open_in_new,
};

String acpActionLabel(AppLocalizations l10n, AcpAccountAction action) =>
    switch (action) {
      AcpAccountAction.prepare => l10n.acpInstallStart,
      AcpAccountAction.cancelPreparation => l10n.acpInstallCancel,
      AcpAccountAction.usePrepared => l10n.acpInstallUsePrepared,
      AcpAccountAction.upgrade => l10n.acpUpgradeActionGeneric,
      AcpAccountAction.checkUpdate => l10n.acpUpgradeCheck,
      AcpAccountAction.check => l10n.acpAuthCheck,
      AcpAccountAction.login => l10n.acpAuthLogin,
      AcpAccountAction.cancelAuthentication => l10n.acpAuthCancel,
      AcpAccountAction.restart => l10n.acpAccountRestart,
      AcpAccountAction.retry => l10n.acpAuthRetry,
      AcpAccountAction.queryUsage => l10n.acpUsageQuery,
      AcpAccountAction.openGuide => l10n.acpAccountInstallOpen,
      AcpAccountAction.openTerms => l10n.acpAccountTermsOpen,
    };

/// Version, documentation and diagnostic facts below the connection/usage.
class AcpAccountMaintenance extends StatelessWidget {
  const AcpAccountMaintenance({
    required this.value,
    required this.onAction,
    super.key,
  });

  final AcpAccountPresentation value;
  final ValueChanged<AcpAccountAction> onAction;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final docs = value.availableActions.where(
      (action) =>
          action == AcpAccountAction.openGuide ||
          action == AcpAccountAction.openTerms,
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 12,
      children: [
        if (value.upgrade case final upgrade?)
          AcpManagedVersionCard(upgrade: upgrade, onAction: onAction),
        if (value.facts.isNotEmpty) AccountFacts(facts: value.facts),
        if (docs.isNotEmpty)
          Wrap(
            spacing: 8,
            children: [
              for (final action in docs)
                TextButton.icon(
                  key: ValueKey<String>(
                    AccountViewKeyValues.acpAction(action.name),
                  ),
                  onPressed: () => onAction(action),
                  icon: const Icon(Icons.open_in_new, size: 16),
                  label: Text(acpActionLabel(l10n, action)),
                ),
            ],
          ),
      ],
    );
  }
}

class _AcpLoginMethodCard extends StatelessWidget {
  const _AcpLoginMethodCard({
    required this.method,
    required this.selected,
    required this.enabled,
    required this.recommendedLabel,
    required this.onTap,
  });

  final AcpLoginMethodPresentation method;
  final bool selected;
  final bool enabled;
  final String recommendedLabel;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final borderColor = selected ? scheme.primary : scheme.outlineVariant;
    final backgroundColor = selected
        ? Color.alphaBlend(
            scheme.primary.withValues(alpha: 0.08),
            scheme.surfaceContainerLowest,
          )
        : scheme.surfaceContainerLowest;
    return OutlinedButton(
      onPressed: enabled ? onTap : null,
      style: OutlinedButton.styleFrom(
        alignment: AlignmentDirectional.centerStart,
        backgroundColor: backgroundColor,
        side: BorderSide(color: borderColor, width: selected ? 1.5 : 1),
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(10)),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Padding(
            padding: const EdgeInsets.only(top: 2),
            child: Icon(
              selected
                  ? Icons.radio_button_checked
                  : Icons.radio_button_unchecked,
              size: 20,
              color: selected ? scheme.primary : scheme.onSurfaceVariant,
            ),
          ),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Wrap(
                  spacing: 8,
                  runSpacing: 4,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Text(
                      method.label,
                      style: theme.textTheme.bodyLarge?.copyWith(
                        fontWeight: selected
                            ? FontWeight.w600
                            : FontWeight.w500,
                        color: scheme.onSurface,
                      ),
                    ),
                    if (method.recommended)
                      DecoratedBox(
                        decoration: BoxDecoration(
                          color: scheme.primaryContainer,
                          borderRadius: BorderRadius.circular(999),
                        ),
                        child: Padding(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 8,
                            vertical: 2,
                          ),
                          child: Text(
                            recommendedLabel,
                            style: theme.textTheme.labelSmall?.copyWith(
                              color: scheme.onPrimaryContainer,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
