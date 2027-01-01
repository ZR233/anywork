import 'package:flutter/foundation.dart'
    show TargetPlatform, defaultTargetPlatform;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../state/account_list_layout.dart';
import '../state/account_presentations.dart';
import '../widgets/account_sections.dart';
import '../widgets/accounts_table_chrome.dart';

typedef AccountCardBuilder = Widget Function(
  BuildContext context,
  AccountDisplayKey account,
  AccountItemLayout layout,
  VoidCallback onOpen,
  ValueChanged<AccountRowAction> onAction,
);

/// Presents the searchable account list. Opening a row is owned by its route.
class AccountsListView extends StatefulWidget {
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
    this.disabledExpanded,
    this.onDisabledExpandedChanged,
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
  final AccountCardBuilder cardBuilder;
  final bool? disabledExpanded;
  final ValueChanged<bool>? onDisabledExpandedChanged;
  final ScrollController? scrollController;

  @override
  State<AccountsListView> createState() => _AccountsListViewState();
}

class _AccountsListViewState extends State<AccountsListView> {
  final FocusNode _searchFocusNode = FocusNode(debugLabel: 'accounts-search');
  bool _localDisabledExpanded = true;

  bool get _isDisabledExpanded =>
      widget.disabledExpanded ?? _localDisabledExpanded;

  @override
  void dispose() {
    _searchFocusNode.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final isApple =
        defaultTargetPlatform == TargetPlatform.macOS ||
        defaultTargetPlatform == TargetPlatform.iOS;
    return CallbackShortcuts(
      bindings: {
        SingleActivator(
          LogicalKeyboardKey.keyK,
          control: !isApple,
          meta: isApple,
        ): () {
          if (_searchFocusNode.canRequestFocus) {
            _searchFocusNode.requestFocus();
          }
        },
      },
      child: LayoutBuilder(
        builder: (context, constraints) =>
            _buildWorkspace(context, constraints.maxWidth, isApple: isApple),
      ),
    );
  }

  Widget _buildWorkspace(
    BuildContext context,
    double availableWidth, {
    required bool isApple,
  }) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    final scale = MediaQuery.textScalerOf(context).scale(1).clamp(1.0, 1.3);
    final horizontalPadding = availableWidth < 700 ? 16.0 : 28.0;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        AccountsListHeader(
          value: widget.value,
          horizontalPadding: horizontalPadding,
          compact: availableWidth < 500 * scale,
          onRefreshAll: widget.onRefreshAll,
          onAdd: widget.onAdd,
        ),
        Expanded(
          child: Padding(
            padding: EdgeInsets.symmetric(horizontal: horizontalPadding),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: [
                Padding(
                  padding: const EdgeInsets.only(top: 16, bottom: 14),
                  child: AccountsSearchToolbar(
                    value: widget.value,
                    searchFocusNode: _searchFocusNode,
                    isApple: isApple,
                    onSearchChanged: widget.onSearchChanged,
                    onCategoryChanged: widget.onCategoryChanged,
                  ),
                ),
                if (widget.value.error != null ||
                    widget.value.phase == AccountListPhase.failed)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 12),
                    child: AccountInlineError(
                      callout: true,
                      message:
                          widget.value.error ??
                          l10n.settingsAccountCatalogUnavailable,
                      onRetry: widget.onRetry,
                    ),
                  ),
                Expanded(
                  child:
                      widget.value.members.isEmpty &&
                          widget.value.phase != AccountListPhase.failed
                      ? _buildEmptyState(context, l10n, scheme)
                      : widget.value.members.isEmpty
                      ? const SizedBox.shrink()
                      : _buildTableArea(context, scheme),
                ),
              ],
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildTableArea(BuildContext context, ColorScheme scheme) =>
      LayoutBuilder(
        builder: (context, constraints) {
          final textScale = MediaQuery.textScalerOf(context).scale(1);
          final wide = constraints.maxWidth >= 660 * textScale.clamp(1.0, 1.3);
          final layout = wide
              ? AccountItemLayout.columns
              : AccountItemLayout.stacked;
          final disabledSet = widget.value.disabledMembers.toSet();
          final enabledMembers = widget.value.members
              .where((member) => !disabledSet.contains(member))
              .toList(growable: false);
          final disabledMembers = widget.value.members
              .where(disabledSet.contains)
              .toList(growable: false);
          final divider = Divider(
            height: 1,
            color: scheme.outlineVariant.withValues(alpha: 0.65),
          );

          Widget buildRow(AccountDisplayKey key) => widget.cardBuilder(
            context,
            key,
            layout,
            () => widget.onOpen(key),
            (action) => widget.onRowAction(key, action),
          );

          return Padding(
            padding: const EdgeInsets.only(bottom: 18),
            child: Align(
              alignment: Alignment.topCenter,
              child: DecoratedBox(
                decoration: BoxDecoration(
                  color: scheme.surfaceContainerLow,
                  borderRadius: BorderRadius.circular(14),
                  border: Border.all(
                    color: scheme.outlineVariant.withValues(alpha: 0.72),
                  ),
                ),
                child: ClipRRect(
                  borderRadius: BorderRadius.circular(14),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      if (wide)
                        AccountsTableHeader(
                          width: constraints.maxWidth,
                          textScale: textScale,
                        ),
                      Flexible(
                        fit: FlexFit.loose,
                        child: ListView(
                          key: const PageStorageKey<String>('accounts-list'),
                          controller: widget.scrollController,
                          shrinkWrap: true,
                          padding: EdgeInsets.zero,
                          children: [
                            for (var i = 0; i < enabledMembers.length; i++) ...[
                              if (i > 0) divider,
                              buildRow(enabledMembers[i]),
                            ],
                            if (disabledMembers.isNotEmpty) ...[
                              AccountsDisabledGroupHeader(
                                count: disabledMembers.length,
                                expanded: _isDisabledExpanded,
                                onToggle: _toggleDisabledGroup,
                                horizontalStart: wide
                                    ? accountTableGeometry(
                                        constraints.maxWidth,
                                        textScale,
                                      ).horizontalStart
                                    : 14,
                              ),
                              if (_isDisabledExpanded)
                                for (
                                  var i = 0;
                                  i < disabledMembers.length;
                                  i++
                                ) ...[
                                  if (i > 0) divider,
                                  buildRow(disabledMembers[i]),
                                ],
                            ],
                          ],
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          );
        },
      );

  Widget _buildEmptyState(
    BuildContext context,
    AppLocalizations l10n,
    ColorScheme scheme,
  ) {
    final value = widget.value;
    final semantic = context.statusColors;
    return Center(
      child: SingleChildScrollView(
        padding: const EdgeInsets.symmetric(vertical: 48, horizontal: 16),
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              value.searchHasNoResults
                  ? Icons.search_off
                  : Icons.cloud_outlined,
              size: 40,
              color: semantic.eyeAccent,
            ),
            const SizedBox(height: 16),
            Text(
              value.phase == AccountListPhase.loading
                  ? l10n.accountsLoading
                  : value.searchHasNoResults
                  ? l10n.settingsNoAccountsMatchTitle
                  : l10n.settingsNoAccountsTitle,
              style: context.text.titleMedium,
            ),
            if (value.phase != AccountListPhase.loading) ...[
              const SizedBox(height: 8),
              Text(
                value.searchHasNoResults
                    ? l10n.settingsNoAccountsMatchMessage
                    : l10n.settingsNoAccountsMessage,
                textAlign: TextAlign.center,
                style: context.text.bodyMedium?.copyWith(
                  color: scheme.onSurfaceVariant,
                ),
              ),
              if (value.searchHasNoResults) ...[
                const SizedBox(height: 8),
                TextButton(
                  onPressed: () {
                    if (value.search.isNotEmpty) widget.onSearchChanged('');
                    if (value.category != AccountListCategory.all) {
                      widget.onCategoryChanged?.call(AccountListCategory.all);
                    }
                  },
                  child: Text(l10n.accountsClearSearch),
                ),
              ],
            ],
          ],
        ),
      ),
    );
  }

  void _toggleDisabledGroup() {
    final next = !_isDisabledExpanded;
    if (widget.onDisabledExpandedChanged != null) {
      widget.onDisabledExpandedChanged!(next);
    } else {
      setState(() => _localDisabledExpanded = next);
    }
  }
}
