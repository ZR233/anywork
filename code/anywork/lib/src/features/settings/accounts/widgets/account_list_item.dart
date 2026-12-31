import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../state/account_inspector_selection.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import 'account_identity.dart';
import 'account_menu_button.dart';
import 'account_quota_display.dart';
import 'account_quota_restrictions.dart';
import 'account_row_helpers.dart';
import 'account_usage_refresh_frame.dart';
import 'account_usage_view.dart';
import 'acp_upgrade_banner.dart';

class AccountListItem extends StatelessWidget {
  const AccountListItem({
    required this.value,
    required this.layout,
    this.selected = false,
    this.inTable = false,
    this.onEnabledChanged,
    super.key,
    required this.onOpen,
    required this.onAction,
  });

  final AccountRowPresentation value;
  final AccountItemLayout layout;
  final bool selected;
  final bool inTable;
  final ValueChanged<bool>? onEnabledChanged;
  final VoidCallback onOpen;
  final ValueChanged<AccountRowAction> onAction;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    final semantic = context.statusColors;
    final acp = value.content is AcpAccountRowContent
        ? value.content as AcpAccountRowContent
        : null;
    final caps = accountRowCapabilities(value, onEnabledChanged);
    final billing = accountRowBilling(value);
    final restrictions = accountRowRestrictions(value);
    final refreshing = accountRowRefreshing(value);
    final missingCredentialLabel = switch (value.content) {
      NativeAccountRowContent(:final usage) =>
        AccountUsageView.standaloneMissingCredentialLabel(l10n, usage),
      AcpAccountRowContent() => null,
    };
    final rowBg = selected
        ? scheme.surfaceContainerHigh
        : inTable
        ? Colors.transparent
        : scheme.surfaceContainerLow;

    return Semantics(
      selected: selected,
      child: Material(
        color: rowBg,
        shape: inTable
            ? null
            : RoundedRectangleBorder(
                borderRadius: BorderRadius.circular(14),
                side: BorderSide(
                  color: selected
                      ? semantic.eyeAccent.withValues(alpha: 0.65)
                      : scheme.outlineVariant.withValues(alpha: 0.68),
                ),
              ),
        clipBehavior: inTable ? Clip.none : Clip.antiAlias,
        child: Stack(
          children: [
            InkWell(
              key: ValueKey<String>(
                AccountViewKeyValues.row(value.key.kind.name, value.key.id),
              ),
              hoverColor: scheme.onSurface.withValues(alpha: 0.035),
              onTap: onOpen,
              child: LayoutBuilder(
                builder: (context, constraints) => _buildContent(
                  context,
                  l10n,
                  constraints.maxWidth,
                  acp: acp,
                  caps: caps,
                  billing: billing,
                  restrictions: restrictions,
                  refreshing: refreshing,
                  missingCredentialLabel: missingCredentialLabel,
                ),
              ),
            ),
            if (selected)
              PositionedDirectional(
                start: 0,
                top: 0,
                bottom: 0,
                width: 2.5,
                child: IgnorePointer(
                  child: ColoredBox(color: semantic.eyeAccent),
                ),
              ),
          ],
        ),
      ),
    );
  }

  Widget _buildContent(
    BuildContext context,
    AppLocalizations l10n,
    double width, {
    required AcpAccountRowContent? acp,
    required AccountRowCapabilities caps,
    required AccountBilling billing,
    required List<AccountQuotaRestrictionPresentation> restrictions,
    required bool refreshing,
    required String? missingCredentialLabel,
  }) {
    final semantic = context.statusColors;
    final textScale = MediaQuery.textScalerOf(context).scale(1);
    final wide = layout == AccountItemLayout.columns;
    final geo = accountTableGeometry(width, textScale);
    final identity = Opacity(
      opacity: value.enabled == false ? 0.84 : 1,
      child: AccountIdentity(
        name: value.name,
        iconKey: value.iconKey,
        isDefault: value.isDefault,
        subtitle: accountRowSubtitle(value),
        subtitleLayout: AccountIdentitySubtitleLayout.singleLine,
      ),
    );
    final connectionBadge = buildAccountConnectionBadge(
      context,
      l10n,
      value,
      selectedSurface: selected,
    );
    final billingBadge = AccountBillingBadge(
      billing: billing,
      labelLayout: AccountStatusLabelLayout.wrap,
    );
    final missingBadge = missingCredentialLabel == null
        ? null
        : AccountStatusBadge(
            label: missingCredentialLabel,
            foreground: semantic.warning,
            background: semantic.warningContainer,
            indicator: semantic.warning,
            labelLayout: AccountStatusLabelLayout.wrap,
          );
    final menu = _buildMenu(l10n, caps);
    final usageCell = _RowUsageCell(
      value: value,
      restrictions: restrictions,
      selectedRow: selected,
      compactMode: wide,
      refreshing: refreshing,
      missingCredentialLabel: missingCredentialLabel,
      canManageChatGptUsage: caps.canManageChatGptUsage,
      canRefresh: caps.canRefresh,
      onAction: onAction,
    );
    final scale = textScale.clamp(1.0, 1.3);
    final inlineConnectionBadge = width >= 460 * scale;
    final stackedBadgeRow =
        !inlineConnectionBadge ||
        missingBadge != null ||
        restrictions.isNotEmpty ||
        billing != AccountBilling.unknown;

    return Padding(
      padding: wide
          ? EdgeInsetsDirectional.fromSTEB(
              geo.horizontalStart,
              14,
              geo.horizontalEnd,
              14,
            )
          : const EdgeInsets.symmetric(horizontal: 14, vertical: 14),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          if (wide)
            Row(
              crossAxisAlignment: CrossAxisAlignment.center,
              children: [
                Expanded(flex: 15, child: identity),
                SizedBox(width: geo.gap),
                SizedBox(width: geo.billingWidth, child: billingBadge),
                SizedBox(width: geo.gap),
                SizedBox(
                  width: geo.statusWidth,
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    spacing: 4,
                    children: [
                      connectionBadge,
                      ?missingBadge,
                      if (restrictions.isNotEmpty)
                        AccountQuotaRestrictionBadges(
                          restrictions: restrictions,
                        ),
                    ],
                  ),
                ),
                SizedBox(width: geo.gap),
                Expanded(flex: 14, child: usageCell),
                SizedBox(width: geo.gap * 0.6),
                SizedBox(
                  width: geo.menuWidth,
                  child: Center(child: menu),
                ),
              ],
            )
          else ...[
            Row(
              crossAxisAlignment: CrossAxisAlignment.center,
              children: [
                Expanded(child: identity),
                const SizedBox(width: 8),
                if (inlineConnectionBadge) ...[
                  ConstrainedBox(
                    constraints: BoxConstraints(maxWidth: width * 0.36),
                    child: connectionBadge,
                  ),
                  const SizedBox(width: 2),
                ],
                menu,
              ],
            ),
            if (stackedBadgeRow) ...[
              const SizedBox(height: 8),
              Wrap(
                spacing: 6,
                runSpacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  if (!inlineConnectionBadge) connectionBadge,
                  billingBadge,
                  ?missingBadge,
                  if (restrictions.isNotEmpty)
                    AccountQuotaRestrictionBadges(restrictions: restrictions),
                ],
              ),
            ],
            if (usageCell.hasVisibleContent || caps.canManageChatGptUsage) ...[
              const SizedBox(height: 10),
              usageCell,
            ],
          ],
          if (value.operationError case final error?) ...[
            const SizedBox(height: 10),
            Tooltip(
              message: error,
              child: Text(
                error,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: context.text.bodySmall?.copyWith(
                  color: context.colors.error,
                ),
              ),
            ),
          ],
          if (accountShowUpgradeBanner(acp?.upgrade) &&
              acp?.upgrade != null &&
              !AccountSelectedInspectorScope.isDisplayed(
                context,
                value.key,
              )) ...[
            const SizedBox(height: 12),
            AcpUpgradeBanner(
              upgrade: acp!.upgrade!,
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
        ],
      ),
    );
  }

  Widget _buildMenu(AppLocalizations l10n, AccountRowCapabilities caps) {
    final disabled = value.enabled == false;
    MenuItemButton item(IconData icon, String label, VoidCallback onPressed) =>
        MenuItemButton(
          leadingIcon: Icon(icon, size: 18),
          onPressed: onPressed,
          child: Text(label),
        );
    final showDivider =
        caps.canEdit &&
        ((value.enabled == true && caps.canToggle) || caps.canDelete);
    return AccountMenuButton(
      buttonKey: ValueKey<String>(
        AccountViewKeyValues.rowMenu(value.key.kind.name, value.key.id),
      ),
      tooltip: l10n.settingsAccountActions,
      menuChildren: [
        if (disabled && caps.canToggle)
          item(
            Icons.play_arrow_outlined,
            l10n.accountsEnableAccount,
            () => onEnabledChanged!(true),
          ),
        if (!disabled) ...[
          if (caps.canRefresh)
            item(
              Icons.refresh,
              l10n.settingsRefreshUsage,
              () => onAction(AccountRowAction.refresh),
            ),
          if (caps.canCheckUpdate)
            item(
              Icons.system_update_alt,
              l10n.acpUpgradeCheck,
              () => onAction(AccountRowAction.checkUpdate),
            ),
          if (caps.canSetDefault)
            item(
              Icons.star_outline,
              l10n.settingsSetAsDefaultAccount,
              () => onAction(AccountRowAction.setDefault),
            ),
        ],
        if (caps.canEdit)
          item(
            Icons.edit_outlined,
            l10n.settingsEditAccount,
            () => onAction(AccountRowAction.edit),
          ),
        if (showDivider) const Divider(),
        if (value.enabled == true && caps.canToggle)
          item(
            Icons.pause_outlined,
            l10n.accountsDisableAccount,
            () => onEnabledChanged!(false),
          ),
        if (caps.canDelete)
          item(
            Icons.delete_outline,
            l10n.settingsDeleteAccount,
            () => onAction(AccountRowAction.delete),
          ),
      ],
    );
  }
}

class _RowUsageCell extends StatelessWidget {
  const _RowUsageCell({
    required this.value,
    required this.restrictions,
    required this.selectedRow,
    required this.compactMode,
    required this.refreshing,
    required this.missingCredentialLabel,
    required this.canManageChatGptUsage,
    required this.canRefresh,
    required this.onAction,
  });

  final AccountRowPresentation value;
  final List<AccountQuotaRestrictionPresentation> restrictions;
  final bool selectedRow;
  final bool compactMode;
  final bool refreshing;
  final String? missingCredentialLabel;
  final bool canManageChatGptUsage;
  final bool canRefresh;
  final ValueChanged<AccountRowAction> onAction;

  bool get _hasData => switch (value.content) {
    NativeAccountRowContent(:final usage) =>
      usage.balances.isNotEmpty ||
          usage.quotas.isNotEmpty ||
          usage.levelLabel != null ||
          usage.emptyLabel != null,
    AcpAccountRowContent(:final usage) =>
      usage != null &&
          (usage.groups.isNotEmpty || usage.lastSuccessfulUsage != null),
  };

  bool get hasVisibleContent {
    if (restrictions.isNotEmpty || refreshing) return true;
    return switch (value.content) {
      NativeAccountRowContent(:final usage) =>
        _hasData ||
            usage.phase == AccountQueryPhase.failed ||
            (usage.phase != AccountQueryPhase.unsupported &&
                usage.phase != AccountQueryPhase.idle &&
                missingCredentialLabel == null),
      AcpAccountRowContent(:final usage) =>
        usage != null &&
            (usage.groups.isNotEmpty ||
                usage.lastSuccessfulUsage != null ||
                usage.failed ||
                usage.status != null ||
                usage.busy ||
                usage.queried),
    };
  }

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    final hasData = _hasData;
    final manageButton = canManageChatGptUsage
        ? ChatGptUsageActionButton(
            onPressed: () => onAction(AccountRowAction.manageChatGptUsage),
          )
        : null;
    if (manageButton != null &&
        !hasData &&
        restrictions.isEmpty &&
        !refreshing) {
      return manageButton;
    }

    final readout = switch (value.content) {
      NativeAccountRowContent(:final usage) => _nativeReadout(
        context,
        l10n,
        scheme,
        usage,
        hasData,
      ),
      AcpAccountRowContent(:final usage) => _acpReadout(
        context,
        l10n,
        scheme,
        usage,
        hasData,
      ),
    };
    final shouldFrame = switch (value.content) {
      NativeAccountRowContent(:final usage) =>
        refreshing ||
            (usage.phase != AccountQueryPhase.unsupported &&
                missingCredentialLabel == null),
      AcpAccountRowContent(:final usage) => usage != null,
    };

    final body = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: [
        ?manageButton,
        if (restrictions.isNotEmpty) ...[
          AccountQuotaRestrictionsSummary(
            restrictions: restrictions,
            omitFirstReason: true,
          ),
          if (readout != null) const SizedBox(height: 6),
        ],
        if (readout != null)
          readout
        else if (restrictions.isEmpty && manageButton == null && compactMode)
          Text(
            '—',
            style: context.text.bodySmall?.copyWith(color: scheme.outline),
          ),
      ],
    );
    if (!shouldFrame) return body;
    return AccountUsageRefreshFrame(
      refreshing: refreshing,
      borderRadius: BorderRadius.circular(8),
      child: AnimatedOpacity(
        opacity: refreshing && hasData ? .62 : 1,
        duration: const Duration(milliseconds: 180),
        child: Padding(
          padding: const EdgeInsets.symmetric(vertical: 2),
          child: body,
        ),
      ),
    );
  }

  Widget? _nativeReadout(
    BuildContext context,
    AppLocalizations l10n,
    ColorScheme scheme,
    AccountUsagePresentation usage,
    bool hasData,
  ) {
    if (usage.phase == AccountQueryPhase.failed) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(Icons.error_outline, size: 14.5, color: scheme.error),
              const SizedBox(width: 5),
              Flexible(
                child: Text(
                  l10n.accountsQueryFailed,
                  style: context.text.bodySmall?.copyWith(
                    fontSize: 12.5,
                    color: scheme.error,
                    fontWeight: FontWeight.w500,
                  ),
                ),
              ),
              if (usage.canRetry && !usage.hasLastGood) ...[
                const SizedBox(width: 6),
                InkWell(
                  onTap: () => onAction(AccountRowAction.refresh),
                  child: Text(
                    l10n.accountsRetry,
                    style: context.text.bodySmall?.copyWith(
                      fontSize: 12.5,
                      color: scheme.error,
                      decoration: TextDecoration.underline,
                      decorationColor: scheme.error,
                    ),
                  ),
                ),
              ],
            ],
          ),
          if (usage.hasLastGood) ...[
            const SizedBox(height: 2),
            Text(
              l10n.accountsUsageRetainedShort,
              style: context.text.bodySmall?.copyWith(
                fontSize: 12,
                color: scheme.onSurfaceVariant,
              ),
            ),
          ],
        ],
      );
    }
    if (refreshing && !hasData) {
      return Text(
        l10n.settingsUsageRefreshing,
        style: context.text.bodySmall?.copyWith(color: scheme.onSurfaceVariant),
      );
    }
    if (usage.balances.isNotEmpty) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          for (var i = 0; i < usage.balances.length; i++) ...[
            if (i > 0) const SizedBox(height: 4),
            AccountBalanceSummaryLine(balance: usage.balances[i]),
          ],
        ],
      );
    }
    if (usage.quotas.isNotEmpty) {
      return AccountCompactQuotaList(
        items: [for (final q in usage.quotas) (label: q.label, quota: q)],
        selectedRow: selectedRow,
      );
    }
    final fallback =
        usage.levelLabel ??
        usage.emptyLabel ??
        (usage.phase == AccountQueryPhase.missingCredential &&
                missingCredentialLabel == null
            ? (usage.missingCredentialLabel ?? l10n.settingsUsageApiKeyMissing)
            : null);
    return fallback == null
        ? null
        : Text(
            fallback,
            style: context.text.bodySmall?.copyWith(
              color: scheme.onSurfaceVariant,
            ),
          );
  }

  Widget? _acpReadout(
    BuildContext context,
    AppLocalizations l10n,
    ColorScheme scheme,
    AcpUsagePresentation? usage,
    bool hasData,
  ) {
    if (usage == null) return null;
    if (usage.busy && !hasData) {
      return Text(
        l10n.settingsUsageRefreshing,
        style: context.text.bodySmall?.copyWith(color: scheme.onSurfaceVariant),
      );
    }
    final lastGood = usage.lastSuccessfulUsage;
    if (usage.failed || lastGood != null) {
      final fg = usage.failed ? scheme.error : scheme.onSurfaceVariant;
      final icon = usage.failed ? Icons.error_outline : Icons.info_outline;
      final statusLabel = usage.status ?? l10n.acpUsageFailed;
      final retainedLines = lastGood == null
          ? const <AccountQuotaLine>[]
          : flattenAcpQuotaGroups(lastGood.groups);
      return Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(icon, size: 14.5, color: fg),
              const SizedBox(width: 5),
              Flexible(
                child: Text(
                  statusLabel,
                  style: context.text.bodySmall?.copyWith(
                    fontSize: 12.5,
                    color: fg,
                    fontWeight: FontWeight.w500,
                  ),
                ),
              ),
              if (usage.failed &&
                  canRefresh &&
                  !usage.busy &&
                  lastGood == null) ...[
                const SizedBox(width: 6),
                InkWell(
                  onTap: () => onAction(AccountRowAction.refresh),
                  child: Text(
                    l10n.accountsRetry,
                    style: context.text.bodySmall?.copyWith(
                      fontSize: 12.5,
                      color: scheme.error,
                      decoration: TextDecoration.underline,
                      decorationColor: scheme.error,
                    ),
                  ),
                ),
              ],
            ],
          ),
          if (lastGood != null) ...[
            const SizedBox(height: 2),
            Text(
              '${l10n.accountsUsageRetainedShort} · ${lastGood.updatedLabel}',
              style: context.text.bodySmall?.copyWith(
                fontSize: 12,
                color: scheme.onSurfaceVariant,
                fontFeatures: const [FontFeature.tabularFigures()],
              ),
            ),
            const SizedBox(height: 4),
            if (retainedLines.isEmpty)
              Text(
                l10n.acpUsageNoLimits,
                style: context.text.bodySmall?.copyWith(
                  fontSize: 12,
                  color: scheme.onSurfaceVariant,
                ),
              )
            else
              AccountCompactQuotaList(
                items: retainedLines,
                selectedRow: selectedRow,
              ),
          ],
        ],
      );
    }
    if (hasData) {
      final lines = flattenAcpQuotaGroups(usage.groups);
      if (lines.isNotEmpty) {
        return AccountCompactQuotaList(items: lines, selectedRow: selectedRow);
      }
    }
    return usage.status == null
        ? null
        : Text(
            usage.status!,
            style: context.text.bodySmall?.copyWith(
              color: scheme.onSurfaceVariant,
            ),
          );
  }
}
