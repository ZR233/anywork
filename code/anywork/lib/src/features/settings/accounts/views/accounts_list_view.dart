import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_semantic_colors.dart';
import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import '../widgets/account_sections.dart';

/// Main settings content only. Search, category filter, and scroll restoration are caller-owned.
class AccountsListView extends StatelessWidget {
  const AccountsListView({
    required this.value,
    required this.onSearchChanged,
    this.onCategoryChanged,
    required this.onAdd,
    required this.onRefreshAll,
    required this.onOpen,
    required this.onRowAction,
    required this.onRetry,
    required this.cardBuilder,
    this.scrollController,
    super.key,
  });

  final AccountsListPresentation value;
  final ValueChanged<String> onSearchChanged;
  final ValueChanged<AccountListCategory>? onCategoryChanged;
  final VoidCallback onAdd;
  final VoidCallback onRefreshAll;
  final ValueChanged<AccountDisplayKey> onOpen;
  final void Function(AccountDisplayKey, AccountRowAction) onRowAction;
  final VoidCallback onRetry;
  final ScrollController? scrollController;
  final Widget Function(
    BuildContext context,
    AccountDisplayKey account,
    AccountItemLayout layout,
    VoidCallback onOpen,
    ValueChanged<AccountRowAction> onAction,
  )
  cardBuilder;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) =>
        _buildList(context, constraints.maxWidth),
  );

  Widget _buildList(BuildContext context, double panelWidth) {
    final l10n = AppLocalizations.of(context);
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final semantic = theme.extension<StudioSemanticColors>();

    final heading = Text(
      l10n.settingsAccountsTitle,
      style: theme.textTheme.headlineSmall?.copyWith(
        color: scheme.onSurface,
        fontWeight: FontWeight.w600,
        height: 1.12,
      ),
    );

    final actions = Wrap(
      spacing: 8,
      runSpacing: 8,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        FilledButton.tonalIcon(
          style: accountActionButtonStyle(context),
          onPressed: value.canRefresh ? onRefreshAll : null,
          icon: _AccountRefreshIcon(
            refreshing:
                value.refreshing || value.phase == AccountListPhase.loading,
          ),
          label: Text(l10n.settingsRefreshUsage),
        ),
        FilledButton.icon(
          style: accountActionButtonStyle(context),
          key: const ValueKey<String>('account-add'),
          onPressed: value.canAdd ? onAdd : null,
          icon: const Icon(Icons.add),
          label: Text(l10n.settingsAddAccount),
        ),
      ],
    );

    final showCategoryCounts = value.totalCount > 0;
    Widget categoryChip(
      AccountListCategory category,
      String label, [
      int? count,
    ]) {
      final selected = value.category == category;
      final text = showCategoryCounts && count != null
          ? '$label · $count'
          : label;
      return ChoiceChip(
        key: ValueKey<String>(AccountViewKeyValues.categoryChip(category.name)),
        label: Text(
          text,
          style: TextStyle(
            fontWeight: selected ? FontWeight.w600 : FontWeight.w500,
            fontFeatures: const [FontFeature.tabularFigures()],
          ),
        ),
        selected: selected,
        showCheckmark: false,
        visualDensity: VisualDensity.compact,
        side: BorderSide(
          color: selected
              ? scheme.primary.withValues(alpha: 0.45)
              : scheme.outlineVariant.withValues(alpha: 0.55),
        ),
        onSelected: onCategoryChanged == null
            ? null
            : (_) => onCategoryChanged!(category),
      );
    }

    final horizontalPadding = panelWidth < 700 ? 16.0 : 28.0;
    return Align(
      alignment: Alignment.topCenter,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 1040),
        child: ListView(
          key: const PageStorageKey<String>('accounts-list'),
          controller: scrollController,
          padding: EdgeInsets.fromLTRB(
            horizontalPadding,
            22,
            horizontalPadding,
            24,
          ),
          children: [
            LayoutBuilder(
              builder: (context, constraints) =>
                  constraints.maxWidth >=
                      760 * MediaQuery.textScalerOf(context).scale(1)
                  ? Row(
                      children: [
                        Expanded(child: heading),
                        const SizedBox(width: 16),
                        Expanded(
                          child: Align(
                            alignment: AlignmentDirectional.centerEnd,
                            child: actions,
                          ),
                        ),
                      ],
                    )
                  : Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [heading, const SizedBox(height: 16), actions],
                    ),
            ),
            const SizedBox(height: 16),
            LayoutBuilder(
              builder: (context, constraints) {
                final textScale = MediaQuery.textScalerOf(context).scale(1);
                final compact = constraints.maxWidth < 680 * textScale;
                final searchBox = AccountRawTextField(
                  key: const ValueKey<String>('accounts-search'),
                  value: AccountTextPresentation(raw: value.search),
                  label: l10n.settingsSearchAccounts,
                  prefixIcon: const Icon(Icons.search),
                  onChanged: onSearchChanged,
                );
                final filters = Wrap(
                  alignment: compact ? WrapAlignment.start : WrapAlignment.end,
                  spacing: 8,
                  runSpacing: 8,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    if (showCategoryCounts || onCategoryChanged != null) ...[
                      categoryChip(
                        AccountListCategory.all,
                        l10n.accountsCategoryAll,
                        value.totalCount,
                      ),
                      categoryChip(
                        AccountListCategory.subscription,
                        l10n.settingsBillingSubscription,
                      ),
                      categoryChip(
                        AccountListCategory.metered,
                        l10n.settingsBillingMetered,
                      ),
                      categoryChip(
                        AccountListCategory.noCharge,
                        l10n.settingsNoCharge,
                      ),
                      categoryChip(
                        AccountListCategory.unknown,
                        l10n.settingsBillingUnknown,
                      ),
                    ],
                    if (value.upgradableCount > 0)
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 10,
                          vertical: 5,
                        ),
                        decoration: BoxDecoration(
                          color: Color.alphaBlend(
                            scheme.primary.withValues(alpha: 0.12),
                            scheme.surfaceContainerHigh,
                          ),
                          borderRadius: BorderRadius.circular(999),
                          border: Border.all(
                            color: scheme.primary.withValues(alpha: 0.3),
                          ),
                        ),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Icon(
                              Icons.system_update_alt_rounded,
                              size: 14,
                              color: scheme.primary,
                            ),
                            const SizedBox(width: 6),
                            Flexible(
                              child: Text(
                                l10n.accountsUpgradableCount(
                                  value.upgradableCount,
                                ),
                                style: theme.textTheme.labelMedium?.copyWith(
                                  color: scheme.primary,
                                  fontWeight: FontWeight.w600,
                                  fontFeatures: const [
                                    FontFeature.tabularFigures(),
                                  ],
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
                        style: theme.textTheme.bodySmall?.copyWith(
                          color: scheme.onSurfaceVariant,
                          fontFeatures: const [FontFeature.tabularFigures()],
                        ),
                      ),
                  ],
                );
                const gap = 16.0;
                // Let the filters use their natural width while reserving
                // enough room to type before they need to wrap.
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
                            ? BoxConstraints.tightFor(
                                width: constraints.maxWidth,
                              )
                            : BoxConstraints(
                                maxWidth:
                                    constraints.maxWidth - gap - minSearchWidth,
                              ),
                        child: filters,
                      ),
                  ],
                );
              },
            ),
            const SizedBox(height: 16),
            if (value.error != null || value.phase == AccountListPhase.failed)
              Padding(
                padding: const EdgeInsets.only(bottom: 12),
                child: AccountInlineError(
                  message:
                      value.error ?? l10n.settingsAccountCatalogUnavailable,
                  onRetry: onRetry,
                ),
              ),
            if (value.members.isEmpty && value.phase != AccountListPhase.failed)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 48),
                child: Column(
                  children: [
                    Icon(
                      value.searchHasNoResults
                          ? Icons.search_off
                          : Icons.cloud_outlined,
                      size: 40,
                      color: semantic?.eyeAccent ?? scheme.onSurfaceVariant,
                    ),
                    const SizedBox(height: 16),
                    Text(
                      value.phase == AccountListPhase.loading
                          ? l10n.accountsLoading
                          : value.searchHasNoResults
                          ? l10n.settingsNoAccountsMatchTitle
                          : l10n.settingsNoAccountsTitle,
                      style: theme.textTheme.titleMedium,
                    ),
                    if (value.phase != AccountListPhase.loading) ...[
                      const SizedBox(height: 8),
                      Text(
                        value.searchHasNoResults
                            ? l10n.settingsNoAccountsMatchMessage
                            : l10n.settingsNoAccountsMessage,
                        textAlign: TextAlign.center,
                        style: theme.textTheme.bodyMedium?.copyWith(
                          color: scheme.onSurfaceVariant,
                        ),
                      ),
                      if (value.searchHasNoResults) ...[
                        const SizedBox(height: 8),
                        TextButton(
                          onPressed: () {
                            if (value.search.isNotEmpty) {
                              onSearchChanged('');
                            }
                            if (value.category != AccountListCategory.all) {
                              onCategoryChanged?.call(AccountListCategory.all);
                            }
                          },
                          child: Text(l10n.accountsClearSearch),
                        ),
                      ],
                    ],
                  ],
                ),
              ),
            if (value.members.isNotEmpty)
              LayoutBuilder(
                builder: (context, constraints) {
                  // Main-area width, not window width: the settings sidebar is external.
                  final wide =
                      constraints.maxWidth >=
                      760 *
                          MediaQuery.textScalerOf(context)
                              .scale(1)
                              .clamp(1, 1.3);
                  final itemLayout = wide
                      ? AccountItemLayout.columns
                      : AccountItemLayout.stacked;
                  return Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      for (var i = 0; i < value.members.length; i++) ...[
                        if (i > 0) const SizedBox(height: 10),
                        cardBuilder(
                          context,
                          value.members[i],
                          itemLayout,
                          () => onOpen(value.members[i]),
                          (action) => onRowAction(value.members[i], action),
                        ),
                      ],
                    ],
                  );
                },
              ),
          ],
        ),
      ),
    );
  }
}

class _AccountRefreshIcon extends StatefulWidget {
  const _AccountRefreshIcon({required this.refreshing});

  final bool refreshing;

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
  Widget build(BuildContext context) =>
      RotationTransition(turns: _rotation, child: const Icon(Icons.refresh));
}
