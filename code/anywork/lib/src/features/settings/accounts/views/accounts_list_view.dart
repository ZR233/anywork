import 'dart:math' as math;

import 'package:flutter/foundation.dart'
    show TargetPlatform, defaultTargetPlatform;
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../state/account_inspector_selection.dart';
import '../state/account_presentations.dart';
import '../widgets/account_row_helpers.dart' show AccountSelectedInspectorScope;
import '../widgets/account_sections.dart';
import '../widgets/accounts_table_chrome.dart';

typedef AccountCardBuilder = Widget Function(
  BuildContext context,
  AccountDisplayKey account,
  AccountItemLayout layout,
  bool selected,
  VoidCallback onOpen,
  ValueChanged<AccountRowAction> onAction,
);

typedef AccountInspectorBuilder = Widget Function(
  BuildContext context,
  AccountDisplayKey account,
  bool canSelectPrev,
  bool canSelectNext,
  VoidCallback onPrev,
  VoidCallback onNext,
  VoidCallback onClose,
);

/// Full-width Siamese accounts workspace orchestrating header, search toolbar,
/// aligned table, collapsible disabled group, and docked/overlay inspector.
///
/// The list pane keeps slot 0 across every viewport width so search focus,
/// IME composing, active filter, and scroll offset survive resize.
class AccountsListView extends StatefulWidget {
  const AccountsListView({
    required this.value,
    required this.onSearchChanged,
    this.onCategoryChanged,
    required this.onAdd,
    required this.onRefreshAll,
    this.onOpen,
    required this.onRowAction,
    required this.onRetry,
    required this.cardBuilder,
    this.inspectorState = const AccountInspectorSelection(),
    this.onInspectorStateChanged,
    this.disabledExpanded,
    this.onDisabledExpandedChanged,
    this.inspectorBuilder,
    this.scrollController,
    super.key,
  });

  final AccountsListPresentation value;
  final ValueChanged<String> onSearchChanged;
  final ValueChanged<AccountListCategory>? onCategoryChanged;
  final VoidCallback onAdd;
  final VoidCallback onRefreshAll;
  final ValueChanged<AccountDisplayKey>? onOpen;
  final void Function(AccountDisplayKey, AccountRowAction) onRowAction;
  final VoidCallback onRetry;
  final AccountCardBuilder cardBuilder;
  final AccountInspectorSelection inspectorState;
  final ValueChanged<AccountInspectorSelection>? onInspectorStateChanged;
  final bool? disabledExpanded;
  final ValueChanged<bool>? onDisabledExpandedChanged;
  final AccountInspectorBuilder? inspectorBuilder;
  final ScrollController? scrollController;

  @override
  State<AccountsListView> createState() => _AccountsListViewState();
}

class _AccountsListViewState extends State<AccountsListView> {
  final FocusNode _searchFocusNode = FocusNode(debugLabel: 'accounts-search');
  bool _localDisabledExpanded = true;
  bool _syncScheduled = false;

  bool get _isDisabledExpanded =>
      widget.disabledExpanded ?? _localDisabledExpanded;

  void _toggleDisabledGroup() {
    final next = !_isDisabledExpanded;
    if (widget.onDisabledExpandedChanged != null) {
      widget.onDisabledExpandedChanged!(next);
    } else {
      setState(() => _localDisabledExpanded = next);
    }
  }

  void _focusSearch() {
    if (_searchFocusNode.canRequestFocus) _searchFocusNode.requestFocus();
  }

  void _scheduleReconcile(List<AccountDisplayKey> visibleMembers, bool docked) {
    final callback = widget.onInspectorStateChanged;
    if (callback == null || _syncScheduled) return;
    var next = pruneHiddenSelection(widget.inspectorState, visibleMembers);
    if (docked) next = clearInspectorDrawer(next);
    if (next == widget.inspectorState) return;
    _syncScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _syncScheduled = false;
      if (!mounted) return;
      final latest = widget.onInspectorStateChanged;
      if (latest == null) return;
      if (next != widget.inspectorState) latest(next);
    });
  }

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
        ): _focusSearch,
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
    final textScale = MediaQuery.textScalerOf(context).scale(1);
    final scale = textScale.clamp(1.0, 1.3);
    final docked = isAccountsInspectorDocked(availableWidth, textScale);
    final resolution = resolveAccountInspector(
      list: widget.value,
      state: widget.inspectorState,
      disabledExpanded: _isDisabledExpanded,
      docked: docked,
    );
    final hasInspector = widget.inspectorBuilder != null;
    if (hasInspector) _scheduleReconcile(resolution.visibleMembers, docked);

    final inspectorVisible = hasInspector && resolution.inspectorOpen;
    final inspectorWidth = (availableWidth * 0.30).clamp(320.0, 420.0);
    final horizontalPadding = availableWidth < 700 ? 16.0 : 28.0;
    final compactHeader = availableWidth < 500 * scale;

    void selectRow(AccountDisplayKey key) {
      if (hasInspector) {
        widget.onInspectorStateChanged?.call(
          selectAccount(key, docked: docked),
        );
      }
      widget.onOpen?.call(key);
    }

    void closePanel() => widget.onInspectorStateChanged?.call(
      closeInspector(widget.inspectorState, resolution.visibleMembers),
    );

    void reopenPanel() => widget.onInspectorStateChanged?.call(
      reopenInspector(
        widget.inspectorState,
        resolution.visibleMembers,
        docked: docked,
      ),
    );

    Widget buildInspector() => widget.inspectorBuilder!(
      context,
      resolution.selected!,
      resolution.prevTarget != null,
      resolution.nextTarget != null,
      () {
        if (resolution.prevTarget case final target?) {
          widget.onInspectorStateChanged?.call(
            cycleInspector(widget.inspectorState, target),
          );
        }
      },
      () {
        if (resolution.nextTarget case final target?) {
          widget.onInspectorStateChanged?.call(
            cycleInspector(widget.inspectorState, target),
          );
        }
      },
      closePanel,
    );

    final listPane = _buildListPane(
      context,
      l10n,
      scheme,
      resolution: resolution,
      hasInspector: hasInspector,
      dockedInspectorKey: docked && inspectorVisible
          ? resolution.selected
          : null,
      horizontalPadding: horizontalPadding,
      isApple: isApple,
      onSelectRow: selectRow,
      onReopen: reopenPanel,
    );

    return Stack(
      fit: StackFit.expand,
      children: [
        Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            AccountsListHeader(
              value: widget.value,
              horizontalPadding: horizontalPadding,
              compact: compactHeader,
              onRefreshAll: widget.onRefreshAll,
              onAdd: widget.onAdd,
            ),
            Expanded(
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  Expanded(child: listPane),
                  if (docked && inspectorVisible) ...[
                    VerticalDivider(
                      width: 1,
                      thickness: 1,
                      color: scheme.outlineVariant.withValues(alpha: 0.72),
                    ),
                    SizedBox(width: inspectorWidth, child: buildInspector()),
                  ],
                ],
              ),
            ),
          ],
        ),
        if (!docked && inspectorVisible) ...[
          Positioned.fill(
            child: GestureDetector(
              behavior: HitTestBehavior.opaque,
              onTap: closePanel,
              child: ColoredBox(color: scheme.scrim.withValues(alpha: 0.22)),
            ),
          ),
          PositionedDirectional(
            top: 0,
            bottom: 0,
            end: 0,
            width: math.min(availableWidth * 0.94, 410.0),
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: scheme.surfaceContainerLow,
                border: BorderDirectional(
                  start: BorderSide(color: scheme.outlineVariant),
                ),
                boxShadow: [
                  BoxShadow(
                    color: scheme.shadow.withValues(alpha: 0.14),
                    blurRadius: 28,
                    offset: const Offset(-8, 0),
                  ),
                ],
              ),
              child: buildInspector(),
            ),
          ),
        ],
      ],
    );
  }

  Widget _buildListPane(
    BuildContext context,
    AppLocalizations l10n,
    ColorScheme scheme, {
    required AccountInspectorResolution resolution,
    required bool hasInspector,
    required AccountDisplayKey? dockedInspectorKey,
    required double horizontalPadding,
    required bool isApple,
    required ValueChanged<AccountDisplayKey> onSelectRow,
    required VoidCallback onReopen,
  }) {
    final value = widget.value;
    return Padding(
      padding: EdgeInsets.symmetric(horizontal: horizontalPadding),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          Padding(
            padding: const EdgeInsets.only(top: 16, bottom: 14),
            child: AccountsSearchToolbar(
              value: value,
              searchFocusNode: _searchFocusNode,
              isApple: isApple,
              showReopenInspector:
                  hasInspector &&
                  resolution.showReopen &&
                  widget.onInspectorStateChanged != null,
              onSearchChanged: widget.onSearchChanged,
              onCategoryChanged: widget.onCategoryChanged,
              onInspectorOpen: onReopen,
            ),
          ),
          if (value.error != null || value.phase == AccountListPhase.failed)
            Padding(
              padding: const EdgeInsets.only(bottom: 12),
              child: AccountInlineError(
                callout: true,
                message: value.error ?? l10n.settingsAccountCatalogUnavailable,
                onRetry: widget.onRetry,
              ),
            ),
          Expanded(
            child:
                value.members.isEmpty && value.phase != AccountListPhase.failed
                ? _buildEmptyState(context, l10n, scheme)
                : value.members.isEmpty
                ? const SizedBox.shrink()
                : _buildTableArea(
                    context,
                    scheme,
                    resolution: resolution,
                    hasInspector: hasInspector,
                    dockedInspectorKey: dockedInspectorKey,
                    onSelectRow: onSelectRow,
                  ),
          ),
        ],
      ),
    );
  }

  Widget _buildTableArea(
    BuildContext context,
    ColorScheme scheme, {
    required AccountInspectorResolution resolution,
    required bool hasInspector,
    required AccountDisplayKey? dockedInspectorKey,
    required ValueChanged<AccountDisplayKey> onSelectRow,
  }) => LayoutBuilder(
    builder: (context, constraints) {
      final textScale = MediaQuery.textScalerOf(context).scale(1);
      final wide = constraints.maxWidth >= 660 * textScale.clamp(1.0, 1.3);
      final layout = wide
          ? AccountItemLayout.columns
          : AccountItemLayout.stacked;
      final divider = Divider(
        height: 1,
        color: scheme.outlineVariant.withValues(alpha: 0.65),
      );
      Widget buildRow(AccountDisplayKey key) => widget.cardBuilder(
        context,
        key,
        layout,
        hasInspector && resolution.selected == key,
        () => onSelectRow(key),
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
                    child: AccountSelectedInspectorScope(
                      activeKey: dockedInspectorKey,
                      child: ListView(
                        key: const PageStorageKey<String>('accounts-list'),
                        controller: widget.scrollController,
                        shrinkWrap: true,
                        padding: EdgeInsets.zero,
                        children: [
                          for (
                            var i = 0;
                            i < resolution.enabledMembers.length;
                            i++
                          ) ...[
                            if (i > 0) divider,
                            buildRow(resolution.enabledMembers[i]),
                          ],
                          if (resolution.disabledMembers.isNotEmpty) ...[
                            AccountsDisabledGroupHeader(
                              count: resolution.disabledMembers.length,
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
                                i < resolution.disabledMembers.length;
                                i++
                              ) ...[
                                if (i > 0) divider,
                                buildRow(resolution.disabledMembers[i]),
                              ],
                          ],
                        ],
                      ),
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
}
