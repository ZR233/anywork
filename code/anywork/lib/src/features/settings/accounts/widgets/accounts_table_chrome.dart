import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../state/account_inspector_selection.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import 'account_sections.dart';

class AccountsListHeader extends StatelessWidget {
  const AccountsListHeader({
    required this.value,
    required this.horizontalPadding,
    required this.compact,
    required this.onRefreshAll,
    required this.onAdd,
    super.key,
  });

  final AccountsListPresentation value;
  final double horizontalPadding;
  final bool compact;
  final VoidCallback onRefreshAll;
  final VoidCallback onAdd;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    final refreshing =
        value.refreshing || value.phase == AccountListPhase.loading;
    final shape = RoundedRectangleBorder(
      borderRadius: BorderRadius.circular(StudioRadii.sm),
    );
    final refreshButton = compact
        ? IconButton.filledTonal(
            key: const ValueKey<String>(AccountViewKeyValues.refreshAll),
            tooltip: l10n.settingsRefreshUsage,
            style: IconButton.styleFrom(
              backgroundColor: scheme.surfaceContainerHigh,
              foregroundColor: scheme.onSurface,
              minimumSize: const Size(38, 38),
              shape: shape,
            ),
            onPressed: value.canRefresh ? onRefreshAll : null,
            icon: _AccountRefreshIcon(refreshing: refreshing, size: 18),
          )
        : FilledButton.tonalIcon(
            key: const ValueKey<String>(AccountViewKeyValues.refreshAll),
            style: FilledButton.styleFrom(
              minimumSize: const Size(0, 38),
              padding: const EdgeInsets.symmetric(horizontal: 14),
              backgroundColor: scheme.surfaceContainerHigh,
              foregroundColor: scheme.onSurface,
              shape: shape,
            ),
            onPressed: value.canRefresh ? onRefreshAll : null,
            icon: _AccountRefreshIcon(refreshing: refreshing, size: 17),
            label: Text(l10n.settingsRefreshUsage),
          );
    final addButton = FilledButton.icon(
      key: const ValueKey<String>('account-add'),
      style: FilledButton.styleFrom(
        minimumSize: const Size(0, 38),
        padding: EdgeInsets.symmetric(horizontal: compact ? 12 : 16),
        backgroundColor: scheme.primary,
        foregroundColor: scheme.onPrimary,
        shape: shape,
      ),
      onPressed: value.canAdd ? onAdd : null,
      icon: const Icon(Icons.add, size: 18),
      label: Text(l10n.settingsAddAccount),
    );
    return DecoratedBox(
      decoration: BoxDecoration(
        color: scheme.surface,
        border: Border(
          bottom: BorderSide(
            color: scheme.outlineVariant.withValues(alpha: 0.65),
          ),
        ),
      ),
      child: Padding(
        padding: EdgeInsets.symmetric(
          horizontal: horizontalPadding,
          vertical: compact ? 12 : 16,
        ),
        child: Row(
          children: [
            Expanded(
              child: Text(
                l10n.settingsAccountsTitle,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: context.text.headlineSmall?.copyWith(
                  fontSize: compact ? 20 : 24,
                  color: scheme.onSurface,
                  fontWeight: FontWeight.w600,
                  height: 1.15,
                ),
              ),
            ),
            const SizedBox(width: 12),
            refreshButton,
            const SizedBox(width: 8),
            addButton,
          ],
        ),
      ),
    );
  }
}

class AccountsSearchToolbar extends StatelessWidget {
  const AccountsSearchToolbar({
    required this.value,
    required this.searchFocusNode,
    required this.isApple,
    required this.showReopenInspector,
    required this.onSearchChanged,
    this.onCategoryChanged,
    this.onInspectorOpen,
    super.key,
  });

  final AccountsListPresentation value;
  final FocusNode searchFocusNode;
  final bool isApple;
  final bool showReopenInspector;
  final ValueChanged<String> onSearchChanged;
  final ValueChanged<AccountListCategory>? onCategoryChanged;
  final VoidCallback? onInspectorOpen;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    return LayoutBuilder(
      builder: (context, constraints) {
        final textScale = MediaQuery.textScalerOf(context).scale(1);
        final compact = constraints.maxWidth < 680 * textScale;
        final searchBox = AccountRawTextField(
          key: const ValueKey<String>('accounts-search'),
          focusNode: searchFocusNode,
          value: AccountTextPresentation(raw: value.search),
          label: l10n.settingsSearchAccounts,
          onChanged: onSearchChanged,
          decoration: _searchDecoration(context, l10n, scheme, compact),
        );
        final filters = _buildFilters(context, l10n, scheme, compact);
        const gap = 16.0;
        final minSearchWidth = 176 * textScale;
        return Flex(
          direction: compact ? Axis.vertical : Axis.horizontal,
          spacing: gap,
          children: [
            Flexible(
              flex: compact ? 0 : 1,
              fit: FlexFit.tight,
              child: SizedBox(
                width: compact ? constraints.maxWidth : null,
                child: searchBox,
              ),
            ),
            if (filters.children.isNotEmpty)
              ConstrainedBox(
                constraints: compact
                    ? BoxConstraints.tightFor(width: constraints.maxWidth)
                    : BoxConstraints(
                        maxWidth: math.max(
                          0,
                          constraints.maxWidth - gap - minSearchWidth,
                        ),
                      ),
                child: filters,
              ),
          ],
        );
      },
    );
  }

  InputDecoration _searchDecoration(
    BuildContext context,
    AppLocalizations l10n,
    ColorScheme scheme,
    bool compact,
  ) {
    final semantic = context.statusColors;
    OutlineInputBorder border(Color color, [double width = 1]) =>
        OutlineInputBorder(
          borderRadius: BorderRadius.circular(StudioRadii.sm),
          borderSide: BorderSide(color: color, width: width),
        );
    return InputDecoration(
      hintText: l10n.settingsSearchAccounts,
      isDense: true,
      filled: true,
      fillColor: scheme.surfaceBright,
      contentPadding: const EdgeInsets.symmetric(horizontal: 10, vertical: 10),
      prefixIcon: Icon(Icons.search, size: 18, color: scheme.onSurfaceVariant),
      prefixIconConstraints: const BoxConstraints(minWidth: 36, minHeight: 36),
      suffixIcon: value.search.isNotEmpty
          ? IconButton(
              tooltip: l10n.accountsClearSearch,
              visualDensity: VisualDensity.compact,
              constraints: const BoxConstraints.tightFor(width: 30, height: 30),
              padding: EdgeInsets.zero,
              onPressed: () => onSearchChanged(''),
              icon: Icon(Icons.close, size: 16, color: scheme.onSurfaceVariant),
            )
          : !compact
          ? Padding(
              padding: const EdgeInsetsDirectional.only(end: 8),
              child: Center(
                widthFactor: 1,
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    color: scheme.surface,
                    borderRadius: BorderRadius.circular(4),
                    border: Border.all(color: scheme.outlineVariant),
                  ),
                  child: Padding(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 5,
                      vertical: 1,
                    ),
                    child: Text(
                      isApple ? '⌘ K' : 'Ctrl K',
                      style: context.text.labelSmall?.copyWith(
                        fontSize: 11,
                        color: scheme.onSurfaceVariant,
                      ),
                    ),
                  ),
                ),
              ),
            )
          : null,
      suffixIconConstraints: const BoxConstraints(minWidth: 28, minHeight: 28),
      border: border(scheme.outline),
      enabledBorder: border(scheme.outline.withValues(alpha: 0.72)),
      focusedBorder: border(semantic.activeIndicator, 1.5),
    );
  }

  Wrap _buildFilters(
    BuildContext context,
    AppLocalizations l10n,
    ColorScheme scheme,
    bool compact,
  ) {
    final showCounts = value.totalCount > 0;
    Widget chip(
      AccountListCategory category,
      String label,
      int count, {
      bool alwaysShowCount = false,
    }) {
      final selected = value.category == category;
      return ChoiceChip(
        key: ValueKey<String>(AccountViewKeyValues.categoryChip(category.name)),
        label: Text.rich(
          TextSpan(
            children: [
              TextSpan(text: label),
              if (showCounts && (alwaysShowCount || count > 0)) ...[
                const TextSpan(text: '  '),
                TextSpan(
                  text: '$count',
                  style: TextStyle(
                    color: scheme.onSurfaceVariant,
                    fontSize: 12,
                    fontWeight: FontWeight.w500,
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ],
            ],
          ),
          style: TextStyle(
            fontSize: 13,
            color: scheme.onSurface,
            fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
          ),
        ),
        selected: selected,
        showCheckmark: false,
        materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
        visualDensity: VisualDensity.compact,
        selectedColor: scheme.surfaceContainerHigh,
        backgroundColor: scheme.surfaceContainerLow,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(StudioRadii.sm),
        ),
        side: BorderSide(
          color: selected
              ? scheme.outline
              : scheme.outlineVariant.withValues(alpha: 0.65),
        ),
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 4),
        onSelected: onCategoryChanged == null
            ? null
            : (_) => onCategoryChanged!(category),
      );
    }

    return Wrap(
      alignment: compact ? WrapAlignment.start : WrapAlignment.end,
      spacing: 6,
      runSpacing: 6,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        if (showCounts || onCategoryChanged != null) ...[
          chip(
            AccountListCategory.all,
            l10n.accountsCategoryAll,
            value.totalCount,
            alwaysShowCount: true,
          ),
          chip(
            AccountListCategory.subscription,
            l10n.settingsBillingSubscription,
            value.subscriptionCount,
          ),
          chip(
            AccountListCategory.metered,
            l10n.settingsBillingMetered,
            value.meteredCount,
          ),
          chip(
            AccountListCategory.noCharge,
            l10n.settingsNoCharge,
            value.noChargeCount,
          ),
          chip(
            AccountListCategory.unknown,
            l10n.settingsBillingUnknown,
            value.unknownBillingCount,
          ),
        ],
        if (value.upgradableCount > 0)
          Container(
            padding: const EdgeInsets.symmetric(horizontal: 9, vertical: 4),
            decoration: BoxDecoration(
              color: Color.alphaBlend(
                scheme.primary.withValues(alpha: 0.12),
                scheme.surfaceContainerHigh,
              ),
              borderRadius: BorderRadius.circular(StudioRadii.pill),
              border: Border.all(color: scheme.primary.withValues(alpha: 0.3)),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(
                  Icons.system_update_alt_rounded,
                  size: 13,
                  color: scheme.primary,
                ),
                const SizedBox(width: 5),
                Flexible(
                  child: Text(
                    l10n.accountsUpgradableCount(value.upgradableCount),
                    style: context.text.labelSmall?.copyWith(
                      color: scheme.primary,
                      fontWeight: FontWeight.w600,
                      fontFeatures: const [FontFeature.tabularFigures()],
                    ),
                  ),
                ),
              ],
            ),
          ),
        if (value.phase == AccountListPhase.ready &&
            value.search.trim().isNotEmpty)
          Text(
            l10n.accountsVisibleCount(value.members.length),
            style: context.text.bodySmall?.copyWith(
              color: scheme.onSurfaceVariant,
              fontFeatures: const [FontFeature.tabularFigures()],
            ),
          ),
        if (showReopenInspector && onInspectorOpen != null)
          IconButton(
            key: const ValueKey<String>(AccountViewKeyValues.inspectorReopen),
            tooltip: l10n.accountsInspectorOpen,
            visualDensity: VisualDensity.compact,
            constraints: const BoxConstraints.tightFor(width: 30, height: 30),
            padding: EdgeInsets.zero,
            onPressed: onInspectorOpen,
            icon: Icon(
              Icons.view_sidebar_outlined,
              size: 17,
              color: scheme.onSurfaceVariant,
            ),
          ),
      ],
    );
  }
}

class AccountsTableHeader extends StatelessWidget {
  const AccountsTableHeader({
    required this.width,
    required this.textScale,
    super.key,
  });

  final double width;
  final double textScale;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    final geo = accountTableGeometry(width, textScale);
    final style = context.text.bodySmall?.copyWith(
      fontSize: 12.5,
      color: scheme.onSurfaceVariant,
      fontWeight: FontWeight.w500,
    );
    return DecoratedBox(
      decoration: BoxDecoration(
        color: scheme.surfaceContainer,
        border: Border(bottom: BorderSide(color: scheme.outlineVariant)),
      ),
      child: Padding(
        padding: EdgeInsetsDirectional.fromSTEB(
          geo.horizontalStart,
          12,
          geo.horizontalEnd,
          12,
        ),
        child: Row(
          children: [
            Expanded(
              flex: 15,
              child: Text(l10n.accountsNameColumn, style: style),
            ),
            SizedBox(width: geo.gap),
            SizedBox(
              width: geo.billingWidth,
              child: Text(l10n.accountsBillingColumn, style: style),
            ),
            SizedBox(width: geo.gap),
            SizedBox(
              width: geo.statusWidth,
              child: Text(l10n.accountsStateColumn, style: style),
            ),
            SizedBox(width: geo.gap),
            Expanded(
              flex: 14,
              child: Text(l10n.accountsUsageColumn, style: style),
            ),
            SizedBox(width: geo.gap * 0.6),
            SizedBox(width: geo.menuWidth),
          ],
        ),
      ),
    );
  }
}

class AccountsDisabledGroupHeader extends StatelessWidget {
  const AccountsDisabledGroupHeader({
    required this.count,
    required this.expanded,
    required this.onToggle,
    required this.horizontalStart,
    super.key,
  });

  final int count;
  final bool expanded;
  final VoidCallback onToggle;
  final double horizontalStart;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    return DecoratedBox(
      position: DecorationPosition.foreground,
      decoration: BoxDecoration(
        border: Border(
          top: BorderSide(color: scheme.outlineVariant),
          bottom: expanded
              ? BorderSide(color: scheme.outlineVariant)
              : BorderSide.none,
        ),
      ),
      child: Material(
        color: scheme.surfaceContainer,
        child: InkWell(
          key: const ValueKey<String>(AccountViewKeyValues.disabledGroupToggle),
          onTap: onToggle,
          child: Padding(
            padding: EdgeInsetsDirectional.fromSTEB(
              horizontalStart - 2,
              9,
              16,
              9,
            ),
            child: Row(
              children: [
                Icon(
                  expanded
                      ? Icons.keyboard_arrow_down
                      : Icons.keyboard_arrow_right,
                  size: 18,
                  color: scheme.onSurfaceVariant,
                ),
                const SizedBox(width: 6),
                Text(
                  l10n.accountsDisabledGroup,
                  style: context.text.bodySmall?.copyWith(
                    fontSize: 12.5,
                    color: scheme.onSurfaceVariant,
                    fontWeight: FontWeight.w500,
                  ),
                ),
                const SizedBox(width: 8),
                Text(
                  '$count',
                  style: context.text.bodySmall?.copyWith(
                    fontSize: 12,
                    color: scheme.onSurfaceVariant,
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _AccountRefreshIcon extends StatefulWidget {
  const _AccountRefreshIcon({required this.refreshing, this.size = 18});

  final bool refreshing;
  final double size;

  @override
  State<_AccountRefreshIcon> createState() => _AccountRefreshIconState();
}

class _AccountRefreshIconState extends State<_AccountRefreshIcon>
    with SingleTickerProviderStateMixin {
  late final _rotation = AnimationController(
    vsync: this,
    duration: const Duration(milliseconds: 900),
  );

  @override
  void initState() {
    super.initState();
    if (widget.refreshing) _rotation.repeat();
  }

  @override
  void didUpdateWidget(covariant _AccountRefreshIcon oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.refreshing == oldWidget.refreshing) return;
    if (widget.refreshing) {
      _rotation.repeat();
    } else {
      _rotation.reset();
    }
  }

  @override
  void dispose() {
    _rotation.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => RotationTransition(
    turns: _rotation,
    child: Icon(Icons.refresh, size: widget.size),
  );
}
