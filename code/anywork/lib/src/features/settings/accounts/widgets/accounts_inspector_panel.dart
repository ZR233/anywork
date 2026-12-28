import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../../../../shared/widgets/account_brand.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import 'account_quota_display.dart';
import 'account_quota_restrictions.dart';
import 'account_row_helpers.dart';
import 'account_sections.dart' show AccountInlineError;
import 'account_usage_refresh_frame.dart';
import 'account_usage_view.dart'
    show AccountBillingBadge, AccountStatusLabelLayout;
import 'acp_upgrade_banner.dart';

/// Right-hand inspector sharing the exact same [AccountRowPresentation] owner
/// as the table row. Never creates a second observation or initial refresh.
class AccountsInspectorPanel extends StatelessWidget {
  const AccountsInspectorPanel({
    required this.value,
    required this.canSelectPrev,
    required this.canSelectNext,
    required this.onPrev,
    required this.onNext,
    required this.onClose,
    required this.onAction,
    this.onEnabledChanged,
    this.onOpenDetails,
    this.horizontalPadding = 22,
    super.key,
  });

  final AccountRowPresentation value;
  final bool canSelectPrev;
  final bool canSelectNext;
  final VoidCallback onPrev;
  final VoidCallback onNext;
  final VoidCallback onClose;
  final ValueChanged<AccountRowAction> onAction;
  final ValueChanged<bool>? onEnabledChanged;
  final VoidCallback? onOpenDetails;
  final double horizontalPadding;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    final caps = accountRowCapabilities(value, onEnabledChanged);
    final restrictions = accountRowRestrictions(value);
    final refreshing = accountRowRefreshing(value);
    final updatedLabel = accountRowUpdatedLabel(value);
    final acp = value.content is AcpAccountRowContent
        ? value.content as AcpAccountRowContent
        : null;
    final isMeteredBalance = switch (value.content) {
      NativeAccountRowContent(:final usage) =>
        usage.balances.isNotEmpty && usage.quotas.isEmpty,
      AcpAccountRowContent() => false,
    };
    final showUsageSection = switch (value.content) {
      NativeAccountRowContent(:final usage) =>
        caps.canManageChatGptUsage ||
            usage.phase != AccountQueryPhase.unsupported ||
            usage.balances.isNotEmpty ||
            usage.quotas.isNotEmpty ||
            usage.error != null,
      AcpAccountRowContent(:final usage) =>
        caps.canRefresh ||
            (usage != null &&
                (usage.queried ||
                    usage.busy ||
                    usage.failed ||
                    usage.groups.isNotEmpty ||
                    usage.lastSuccessfulUsage != null ||
                    usage.status != null)),
    };
    final showActions =
        onOpenDetails != null ||
        caps.canSetDefault ||
        caps.canToggle ||
        caps.canCheckUpdate ||
        caps.canDelete;

    return Semantics(
      container: true,
      label: '${l10n.accountsInspectorTitle} · ${value.name}',
      child: Material(
        key: const ValueKey<String>(AccountViewKeyValues.inspector),
        color: scheme.surfaceContainerLow,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            _InspectorHeaderBar(
              title: l10n.accountsInspectorTitle,
              horizontalPadding: horizontalPadding,
              canSelectPrev: canSelectPrev,
              canSelectNext: canSelectNext,
              onPrev: onPrev,
              onNext: onNext,
              onClose: onClose,
            ),
            Expanded(
              child: ListView(
                padding: EdgeInsets.fromLTRB(
                  horizontalPadding,
                  4,
                  horizontalPadding,
                  24,
                ),
                children: [
                  _InspectorProfile(
                    value: value,
                    onEdit: caps.canEdit
                        ? () => onAction(AccountRowAction.edit)
                        : null,
                  ),
                  const SizedBox(height: 18),
                  Divider(height: 1, color: scheme.outlineVariant),
                  if (value.operationError case final error?) ...[
                    const SizedBox(height: 14),
                    AccountInlineError(message: error, callout: true),
                  ],
                  if (restrictions.isNotEmpty) ...[
                    const SizedBox(height: 14),
                    AccountQuotaRestrictionsCallout(restrictions: restrictions),
                  ],
                  if (accountShowUpgradeBanner(acp?.upgrade) &&
                      acp?.upgrade != null) ...[
                    const SizedBox(height: 14),
                    AcpUpgradeBanner(
                      upgrade: acp!.upgrade!,
                      compact: true,
                      upgradeButtonKey: ValueKey<String>(
                        AccountViewKeyValues.inspectorUpgrade(
                          value.key.kind.name,
                          value.key.id,
                        ),
                      ),
                      cancelButtonKey: ValueKey<String>(
                        AccountViewKeyValues.inspectorCancelUpgrade(
                          value.key.kind.name,
                          value.key.id,
                        ),
                      ),
                      checkButtonKey: ValueKey<String>(
                        AccountViewKeyValues.inspectorCheckUpdate(
                          value.key.kind.name,
                          value.key.id,
                        ),
                      ),
                      onUpgrade: () => onAction(AccountRowAction.upgrade),
                      onCancel: () => onAction(AccountRowAction.cancelUpgrade),
                      onCheckUpdate: () =>
                          onAction(AccountRowAction.checkUpdate),
                    ),
                  ],
                  if (showUsageSection) ...[
                    const SizedBox(height: 18),
                    _InspectorUsageSection(
                      value: value,
                      isMeteredBalance: isMeteredBalance,
                      canRefresh: caps.canRefresh,
                      canManageChatGptUsage: caps.canManageChatGptUsage,
                      refreshing: refreshing,
                      onAction: onAction,
                    ),
                  ],
                  if (updatedLabel != null) ...[
                    const SizedBox(height: 14),
                    Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Icon(
                          Icons.schedule_outlined,
                          size: 14,
                          color: scheme.onSurfaceVariant,
                        ),
                        const SizedBox(width: 6),
                        Flexible(
                          child: Text(
                            l10n.settingsUsageUpdated(updatedLabel),
                            style: context.text.bodySmall?.copyWith(
                              fontSize: 12,
                              color: scheme.onSurfaceVariant,
                              fontFeatures: const [
                                FontFeature.tabularFigures(),
                              ],
                            ),
                          ),
                        ),
                      ],
                    ),
                  ],
                  if (showActions) ...[
                    const SizedBox(height: 20),
                    Divider(height: 1, color: scheme.outlineVariant),
                    const SizedBox(height: 14),
                    _InspectorActions(
                      value: value,
                      caps: caps,
                      onAction: onAction,
                      onEnabledChanged: onEnabledChanged,
                      onOpenDetails: onOpenDetails,
                    ),
                  ],
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _InspectorHeaderBar extends StatelessWidget {
  const _InspectorHeaderBar({
    required this.title,
    required this.horizontalPadding,
    required this.canSelectPrev,
    required this.canSelectNext,
    required this.onPrev,
    required this.onNext,
    required this.onClose,
  });

  final String title;
  final double horizontalPadding;
  final bool canSelectPrev;
  final bool canSelectNext;
  final VoidCallback onPrev;
  final VoidCallback onNext;
  final VoidCallback onClose;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    IconButton iconBtn(
      String key,
      String tooltip,
      IconData icon,
      VoidCallback? onPressed, [
      double size = 18,
    ]) => IconButton(
      key: ValueKey<String>(key),
      tooltip: tooltip,
      visualDensity: VisualDensity.compact,
      constraints: const BoxConstraints.tightFor(width: 28, height: 28),
      padding: EdgeInsets.zero,
      onPressed: onPressed,
      icon: Icon(icon, size: size),
    );
    return Padding(
      padding: EdgeInsets.fromLTRB(
        horizontalPadding,
        14,
        horizontalPadding - 8,
        10,
      ),
      child: Row(
        children: [
          Expanded(
            child: Text(
              title,
              style: context.text.bodyMedium?.copyWith(
                fontSize: 14,
                fontWeight: FontWeight.w600,
                color: scheme.onSurface,
              ),
            ),
          ),
          iconBtn(
            AccountViewKeyValues.inspectorPrev,
            l10n.accountsInspectorPrev,
            Icons.keyboard_arrow_up,
            canSelectPrev ? onPrev : null,
          ),
          iconBtn(
            AccountViewKeyValues.inspectorNext,
            l10n.accountsInspectorNext,
            Icons.keyboard_arrow_down,
            canSelectNext ? onNext : null,
          ),
          Container(
            width: 1,
            height: 14,
            margin: const EdgeInsets.symmetric(horizontal: 6),
            color: scheme.outlineVariant,
          ),
          iconBtn(
            AccountViewKeyValues.inspectorClose,
            l10n.accountsInspectorClose,
            Icons.close,
            onClose,
            17,
          ),
        ],
      ),
    );
  }
}

class _InspectorProfile extends StatelessWidget {
  const _InspectorProfile({required this.value, this.onEdit});

  final AccountRowPresentation value;
  final VoidCallback? onEdit;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    final subtitle = accountRowSubtitle(value);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          crossAxisAlignment: CrossAxisAlignment.center,
          children: [
            AccountBrandMark(
              fallbackName: value.name,
              iconKey: value.iconKey,
              size: 48,
              active: value.isDefault,
            ),
            const SizedBox(width: 13),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Wrap(
                    spacing: 6,
                    runSpacing: 4,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text(
                        value.name,
                        style: context.text.titleLarge?.copyWith(
                          fontSize: 18,
                          fontWeight: FontWeight.w600,
                          color: scheme.onSurface,
                        ),
                      ),
                      if (value.isDefault)
                        DecoratedBox(
                          decoration: BoxDecoration(
                            color: scheme.surface,
                            borderRadius: BorderRadius.circular(StudioRadii.xs),
                            border: Border.all(color: scheme.outlineVariant),
                          ),
                          child: Padding(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 6,
                              vertical: 1,
                            ),
                            child: Text(
                              l10n.settingsDefaultBadge,
                              style: context.text.labelSmall?.copyWith(
                                color: scheme.primary,
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                  if (subtitle != null && subtitle.isNotEmpty) ...[
                    const SizedBox(height: 3),
                    Tooltip(
                      message: subtitle,
                      child: Text(
                        subtitle,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: context.text.bodySmall?.copyWith(
                          fontSize: 12.5,
                          color: scheme.onSurfaceVariant,
                        ),
                      ),
                    ),
                  ],
                ],
              ),
            ),
            if (onEdit != null) ...[
              const SizedBox(width: 8),
              IconButton.filledTonal(
                key: const ValueKey<String>(AccountViewKeyValues.inspectorEdit),
                tooltip: l10n.settingsEditAccount,
                style: IconButton.styleFrom(
                  backgroundColor: scheme.surfaceContainerHigh,
                  foregroundColor: scheme.onSurfaceVariant,
                  minimumSize: const Size(34, 34),
                  shape: RoundedRectangleBorder(
                    borderRadius: BorderRadius.circular(StudioRadii.sm),
                  ),
                ),
                onPressed: onEdit,
                icon: const Icon(Icons.edit_outlined, size: 17),
              ),
            ],
          ],
        ),
        const SizedBox(height: 14),
        Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 8,
          runSpacing: 8,
          children: [
            buildAccountConnectionBadge(context, l10n, value),
            AccountBillingBadge(
              billing: accountRowBilling(value),
              labelLayout: AccountStatusLabelLayout.wrap,
            ),
          ],
        ),
      ],
    );
  }
}

class _InspectorUsageSection extends StatelessWidget {
  const _InspectorUsageSection({
    required this.value,
    required this.isMeteredBalance,
    required this.canRefresh,
    required this.canManageChatGptUsage,
    required this.refreshing,
    required this.onAction,
  });

  final AccountRowPresentation value;
  final bool isMeteredBalance;
  final bool canRefresh;
  final bool canManageChatGptUsage;
  final bool refreshing;
  final ValueChanged<AccountRowAction> onAction;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Row(
          children: [
            Expanded(
              child: Text(
                isMeteredBalance
                    ? l10n.settingsUsageAvailableBalance
                    : l10n.accountsInspectorRemainingQuota,
                style: context.text.titleSmall?.copyWith(
                  fontSize: 15,
                  fontWeight: FontWeight.w600,
                  color: scheme.onSurface,
                ),
              ),
            ),
            if (canRefresh)
              IconButton(
                key: const ValueKey<String>(
                  AccountViewKeyValues.inspectorRefresh,
                ),
                tooltip: l10n.settingsRefreshUsage,
                visualDensity: VisualDensity.compact,
                constraints: const BoxConstraints.tightFor(
                  width: 30,
                  height: 30,
                ),
                padding: EdgeInsets.zero,
                onPressed: refreshing
                    ? null
                    : () => onAction(AccountRowAction.refresh),
                icon: Icon(
                  Icons.refresh,
                  size: 16,
                  color: scheme.onSurfaceVariant,
                ),
              ),
          ],
        ),
        const SizedBox(height: 12),
        switch (value.content) {
          NativeAccountRowContent(:final usage) => _buildNativeBody(
            context,
            l10n,
            scheme,
            usage,
          ),
          AcpAccountRowContent(:final usage) => _buildAcpBody(
            context,
            l10n,
            scheme,
            usage,
          ),
        },
      ],
    );
  }

  Widget _buildNativeBody(
    BuildContext context,
    AppLocalizations l10n,
    ColorScheme scheme,
    AccountUsagePresentation usage,
  ) {
    final hasContent =
        usage.balances.isNotEmpty ||
        usage.quotas.isNotEmpty ||
        usage.levelLabel != null ||
        usage.emptyLabel != null;
    return AccountUsageRefreshFrame(
      refreshing: refreshing,
      borderRadius: BorderRadius.circular(10),
      child: AnimatedOpacity(
        opacity: refreshing && hasContent ? .62 : 1,
        duration: const Duration(milliseconds: 180),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (canManageChatGptUsage)
              ChatGptUsageActionButton(
                outlined: true,
                onPressed: () => onAction(AccountRowAction.manageChatGptUsage),
              ),
            if (usage.phase == AccountQueryPhase.failed) ...[
              AccountInlineError(
                callout: true,
                message: [
                  l10n.accountsQueryFailed,
                  if (usage.hasLastGood) l10n.accountsUsageLastGood,
                  ?usage.error,
                ].join('\n'),
                onRetry: usage.canRetry
                    ? () => onAction(AccountRowAction.refresh)
                    : null,
              ),
              if (hasContent) const SizedBox(height: 12),
            ],
            for (var i = 0; i < usage.balances.length; i++) ...[
              if (i > 0) const SizedBox(height: 10),
              AccountInspectorBalanceCard(
                value: usage.balances[i],
                health: usage.balanceHealth,
              ),
            ],
            if (usage.quotas.isNotEmpty ||
                usage.levelLabel != null ||
                usage.emptyLabel != null) ...[
              if (usage.balances.isNotEmpty) const SizedBox(height: 10),
              AccountInspectorQuotaCard(
                title: usage.levelLabel,
                quotas: usage.quotas,
                emptyLabel: usage.quotas.isEmpty ? usage.emptyLabel : null,
              ),
            ],
            if (!hasContent &&
                usage.phase != AccountQueryPhase.failed &&
                !canManageChatGptUsage)
              Text(
                switch (usage.phase) {
                  AccountQueryPhase.idle => l10n.accountsQueryIdle,
                  AccountQueryPhase.loading => l10n.settingsUsageRefreshing,
                  AccountQueryPhase.missingCredential =>
                    usage.missingCredentialLabel ??
                        l10n.settingsUsageApiKeyMissing,
                  AccountQueryPhase.unsupported =>
                    l10n.accountsQueryUnsupported,
                  AccountQueryPhase.ready => l10n.settingsUsageNoQuota,
                  AccountQueryPhase.failed => l10n.accountsQueryFailed,
                },
                style: context.text.bodySmall?.copyWith(
                  color: scheme.onSurfaceVariant,
                ),
              ),
          ],
        ),
      ),
    );
  }

  Widget _buildAcpBody(
    BuildContext context,
    AppLocalizations l10n,
    ColorScheme scheme,
    AcpUsagePresentation? usage,
  ) {
    if (usage == null) return const SizedBox.shrink();
    final lastGood = usage.lastSuccessfulUsage;
    final hasContent = usage.groups.isNotEmpty || lastGood != null;
    final showStatus = usage.status != null && (!usage.busy || hasContent);
    final groupsToShow = lastGood?.groups ?? usage.groups;
    return AccountUsageRefreshFrame(
      refreshing: usage.busy,
      borderRadius: BorderRadius.circular(10),
      child: AnimatedOpacity(
        opacity: usage.busy && hasContent ? .62 : 1,
        duration: const Duration(milliseconds: 180),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            if (usage.busy && !hasContent)
              Text(
                l10n.settingsUsageRefreshing,
                style: context.text.bodySmall?.copyWith(
                  color: scheme.onSurfaceVariant,
                ),
              ),
            if (showStatus && usage.failed) ...[
              AccountInlineError(
                callout: true,
                message: [
                  usage.status!,
                  if (lastGood != null && usage.updatedLabel != null)
                    l10n.settingsUsageUpdated(usage.updatedLabel!),
                ].join('\n'),
                onRetry: canRefresh && !usage.busy
                    ? () => onAction(AccountRowAction.refresh)
                    : null,
              ),
              if (hasContent) const SizedBox(height: 12),
            ] else if (showStatus) ...[
              Text(
                usage.status!,
                style: context.text.bodySmall?.copyWith(
                  color: scheme.onSurfaceVariant,
                ),
              ),
              if (lastGood != null && usage.updatedLabel != null) ...[
                const SizedBox(height: 2),
                Text(
                  l10n.settingsUsageUpdated(usage.updatedLabel!),
                  style: context.text.bodySmall?.copyWith(
                    fontSize: 12,
                    color: scheme.onSurfaceVariant,
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ],
              if (hasContent) const SizedBox(height: 10),
            ],
            if (lastGood != null) ...[
              Text(
                l10n.accountsUsageLastGood,
                style: context.text.bodySmall?.copyWith(
                  fontSize: 12,
                  color: scheme.onSurfaceVariant,
                  fontWeight: FontWeight.w500,
                ),
              ),
              const SizedBox(height: 2),
              Text(
                l10n.settingsUsageUpdated(lastGood.updatedLabel),
                style: context.text.bodySmall?.copyWith(
                  fontSize: 12,
                  color: scheme.onSurfaceVariant,
                  fontFeatures: const [FontFeature.tabularFigures()],
                ),
              ),
              const SizedBox(height: 8),
              if (groupsToShow.isEmpty)
                Text(
                  l10n.acpUsageNoLimits,
                  style: context.text.bodySmall?.copyWith(
                    color: scheme.onSurfaceVariant,
                  ),
                ),
            ],
            for (var i = 0; i < groupsToShow.length; i++) ...[
              if (i > 0) const SizedBox(height: 12),
              AccountInspectorQuotaCard(
                title: groupsToShow[i].name,
                quotas: groupsToShow[i].quotas,
                emptyLabel: groupsToShow[i].emptyLabel,
              ),
            ],
          ],
        ),
      ),
    );
  }
}

class _InspectorActions extends StatelessWidget {
  const _InspectorActions({
    required this.value,
    required this.caps,
    required this.onAction,
    this.onEnabledChanged,
    this.onOpenDetails,
  });

  final AccountRowPresentation value;
  final AccountRowCapabilities caps;
  final ValueChanged<AccountRowAction> onAction;
  final ValueChanged<bool>? onEnabledChanged;
  final VoidCallback? onOpenDetails;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (onOpenDetails != null)
          Align(
            alignment: AlignmentDirectional.centerStart,
            child: FilledButton.tonalIcon(
              key: const ValueKey<String>(
                AccountViewKeyValues.inspectorOpenDetails,
              ),
              style: FilledButton.styleFrom(
                visualDensity: VisualDensity.compact,
                minimumSize: const Size(0, 36),
                backgroundColor: scheme.surfaceContainerHigh,
                foregroundColor: scheme.onSurface,
                shape: RoundedRectangleBorder(
                  borderRadius: BorderRadius.circular(StudioRadii.sm),
                ),
              ),
              onPressed: onOpenDetails,
              icon: const Icon(Icons.open_in_new, size: 15),
              label: Text(l10n.accountsInspectorOpenDetails),
            ),
          ),
        if (caps.canSetDefault ||
            caps.canCheckUpdate ||
            caps.canToggle ||
            caps.canDelete) ...[
          if (onOpenDetails != null) const SizedBox(height: 10),
          Wrap(
            spacing: 6,
            runSpacing: 6,
            children: [
              if (caps.canSetDefault)
                TextButton.icon(
                  onPressed: () => onAction(AccountRowAction.setDefault),
                  icon: const Icon(Icons.star_outline, size: 16),
                  label: Text(l10n.settingsSetAsDefaultAccount),
                ),
              if (caps.canCheckUpdate)
                TextButton.icon(
                  onPressed: () => onAction(AccountRowAction.checkUpdate),
                  icon: const Icon(Icons.system_update_alt, size: 16),
                  label: Text(l10n.acpUpgradeCheck),
                ),
              if (caps.canToggle && value.enabled != null)
                TextButton.icon(
                  onPressed: () => onEnabledChanged!(!value.enabled!),
                  icon: Icon(
                    value.enabled!
                        ? Icons.pause_outlined
                        : Icons.play_arrow_outlined,
                    size: 16,
                  ),
                  label: Text(
                    value.enabled!
                        ? l10n.accountsDisableAccount
                        : l10n.accountsEnableAccount,
                  ),
                ),
              if (caps.canDelete)
                TextButton.icon(
                  style: TextButton.styleFrom(foregroundColor: scheme.error),
                  onPressed: () => onAction(AccountRowAction.delete),
                  icon: const Icon(Icons.delete_outline, size: 16),
                  label: Text(l10n.settingsDeleteAccount),
                ),
            ],
          ),
        ],
      ],
    );
  }
}
