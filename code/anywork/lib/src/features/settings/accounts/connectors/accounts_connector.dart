import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../../../platform/chatgpt_usage_launcher.dart';
import '../../../../l10n/app_localizations.dart';
import '../../../../app/routing/app_route.dart';
import '../state/account_inspector_selection.dart';
import '../state/account_presentations.dart';
import '../state/account_view_state.dart' show AccountAcpKey;
import '../view_models/account_details_view_model.dart';
import '../view_models/account_models_view_model.dart';
import '../view_models/acp_account_view_model.dart';
import '../view_models/accounts_view_model.dart';
import '../view_models/account_card_view_model.dart';
import '../views/accounts_list_view.dart';
import '../widgets/account_list_item.dart';
import '../widgets/accounts_inspector_panel.dart';
import 'account_actions.dart';
import 'account_strings.dart';

class AccountsConnector extends ConsumerStatefulWidget {
  const AccountsConnector({required this.visible, super.key});
  final bool visible;
  @override
  ConsumerState<AccountsConnector> createState() => _AccountsConnectorState();
}

class _AccountsConnectorState extends ConsumerState<AccountsConnector> {
  final _listScroll = ScrollController();
  AccountsViewModel? _owner;
  String? _locale;
  AccountInspectorSelection _inspectorState = const AccountInspectorSelection();
  bool _disabledExpanded = true;

  @override
  void initState() {
    super.initState();
    scheduleMicrotask(() {
      if (mounted) {
        _owner = ref.read(accountsViewModelProvider.notifier);
        _owner!.setVisible(widget.visible);
      }
    });
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final l10n = AppLocalizations.of(context);
    if (_locale == l10n.localeName) return;
    _locale = l10n.localeName;
    scheduleMicrotask(() {
      if (mounted) {
        ref
            .read(accountsViewModelProvider.notifier)
            .setStrings(accountStrings(l10n));
      }
    });
  }

  @override
  void didUpdateWidget(covariant AccountsConnector oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.visible != widget.visible) {
      if (!widget.visible) {
        _owner?.setVisible(false);
        return;
      }
      scheduleMicrotask(() {
        if (mounted) {
          ref
              .read(accountsViewModelProvider.notifier)
              .setVisible(widget.visible);
        }
      });
    }
  }

  @override
  void dispose() {
    _owner?.setVisible(false);
    _listScroll.dispose();
    super.dispose();
  }

  void _updateInspector(AccountInspectorSelection next) {
    if (next == _inspectorState) return;
    setState(() => _inspectorState = next);
  }

  void _setDisabledExpanded(AccountsListPresentation list, bool expanded) {
    final visible = visibleAccountMembers(list, disabledExpanded: expanded);
    setState(() {
      _disabledExpanded = expanded;
      _inspectorState = pruneHiddenSelection(_inspectorState, visible);
    });
  }

  void _handleRowAction(
    AccountsViewModel owner,
    AccountDisplayKey key,
    AccountRowAction action,
  ) {
    switch (action) {
      case AccountRowAction.manageChatGptUsage:
        unawaited(openChatGptUsage(context, ref));
      case AccountRowAction.refresh:
        unawaited(owner.refresh(key));
      case AccountRowAction.upgrade:
        unawaited(owner.upgrade(key));
      case AccountRowAction.cancelUpgrade:
        unawaited(owner.cancelUpgrade(key));
      case AccountRowAction.checkUpdate:
        unawaited(owner.checkUpdate(key));
      case AccountRowAction.setDefault:
        unawaited(owner.setDefault(key));
      case AccountRowAction.edit:
        AccountEditRoute(kind: key.kind, accountId: key.id).go(context);
      case AccountRowAction.delete:
        unawaited(deleteAccount(context, ref, key));
    }
  }

  @override
  Widget build(BuildContext context) => ref
      .watch(
        accountsViewModelProvider.select(
          (value) => value.whenData((state) => state.list),
        ),
      )
      .when(
        loading: () => const Center(child: CircularProgressIndicator()),
        error: (_, _) => Center(
          child: Text(AppLocalizations.of(context).accountsQueryFailed),
        ),
        data: (value) {
          if (!widget.visible) return const SizedBox.shrink();
          final owner = ref.read(accountsViewModelProvider.notifier);
          return AccountsListView(
            value: value,
            inspectorState: _inspectorState,
            onInspectorStateChanged: _updateInspector,
            disabledExpanded: _disabledExpanded,
            onDisabledExpandedChanged: (expanded) =>
                _setDisabledExpanded(value, expanded),
            cardBuilder: (context, key, layout, selected, onOpen, onAction) =>
                _AccountCardConnector(
                  key: ValueKey(key),
                  account: key,
                  layout: layout,
                  selected: selected,
                  onOpen: onOpen,
                  onAction: onAction,
                ),
            inspectorBuilder:
                (
                  context,
                  key,
                  canSelectPrev,
                  canSelectNext,
                  onPrev,
                  onNext,
                  onClose,
                ) => _AccountInspectorConnector(
                  key: ValueKey(('inspector', key)),
                  account: key,
                  canSelectPrev: canSelectPrev,
                  canSelectNext: canSelectNext,
                  onPrev: onPrev,
                  onNext: onNext,
                  onClose: onClose,
                  onOpenDetails: () => AccountDetailsRoute(
                    kind: key.kind,
                    accountId: key.id,
                  ).go(context),
                  onAction: (action) => _handleRowAction(owner, key, action),
                ),
            scrollController: _listScroll,
            onSearchChanged: owner.search,
            onCategoryChanged: owner.selectCategory,
            onAdd: () => const AccountCreateRoute().go(context),
            onRefreshAll: owner.refreshAll,
            onRetry: owner.retryObservation,
            onRowAction: (key, action) => _handleRowAction(owner, key, action),
          );
        },
      );
}

class _AccountCardConnector extends ConsumerWidget {
  const _AccountCardConnector({
    required this.account,
    required this.layout,
    required this.selected,
    required this.onOpen,
    required this.onAction,
    super.key,
  });
  final AccountDisplayKey account;
  final AccountItemLayout layout;
  final bool selected;
  final VoidCallback onOpen;
  final ValueChanged<AccountRowAction> onAction;

  @override
  Widget build(BuildContext context, WidgetRef ref) => ref
      .watch(accountCardViewModelProvider(account))
      .when(
        loading: () => const SizedBox.shrink(),
        error: (_, _) => Center(
          child: Text(AppLocalizations.of(context).accountsQueryFailed),
        ),
        data: (value) => value == null
            ? const SizedBox.shrink()
            : AccountListItem(
                value: value,
                selected: selected,
                inTable: true,
                onEnabledChanged: (enabled) => ref
                    .read(accountsViewModelProvider.notifier)
                    .setEnabled(account, enabled),
                layout: layout,
                onOpen: onOpen,
                onAction: onAction,
              ),
      );
}

class _AccountInspectorConnector extends ConsumerStatefulWidget {
  const _AccountInspectorConnector({
    required this.account,
    required this.canSelectPrev,
    required this.canSelectNext,
    required this.onPrev,
    required this.onNext,
    required this.onClose,
    required this.onOpenDetails,
    required this.onAction,
    super.key,
  });

  final AccountDisplayKey account;
  final bool canSelectPrev;
  final bool canSelectNext;
  final VoidCallback onPrev;
  final VoidCallback onNext;
  final VoidCallback onClose;
  final VoidCallback onOpenDetails;
  final ValueChanged<AccountRowAction> onAction;

  @override
  ConsumerState<_AccountInspectorConnector> createState() =>
      _AccountInspectorConnectorState();
}

class _AccountInspectorConnectorState
    extends ConsumerState<_AccountInspectorConnector> {
  ({
    String locale,
    AccountDisplayKey account,
    AccountAcpKey? acp,
    bool chatGpt,
  })?
  _localized;

  @override
  Widget build(BuildContext context) {
    final account = widget.account;
    return ref
        .watch(accountCardViewModelProvider(account))
        .when(
          loading: () => const Center(child: CircularProgressIndicator()),
          error: (_, _) => Center(
            child: Text(AppLocalizations.of(context).accountsQueryFailed),
          ),
          data: (row) =>
              row == null ? const SizedBox.shrink() : _buildPanel(context, row),
        );
  }

  Widget _buildPanel(BuildContext context, AccountRowPresentation row) {
    final account = widget.account;
    final isChatGpt = switch (row.content) {
      NativeAccountRowContent(chatGptConnection: Object()) => true,
      _ => false,
    };
    final acpKey = account.kind == AccountKind.acp
        ? ref
              .watch(accountDetailsViewModelProvider(account))
              .asData
              ?.value
              .acpKey
        : null;
    final acpProvider = acpKey == null
        ? null
        : acpAccountViewModelProvider(acpKey);
    final modelsProvider = isChatGpt
        ? accountModelsViewModelProvider(account)
        : null;
    final acp = acpProvider == null
        ? null
        : ref.watch(acpProvider).asData?.value.panel;
    final catalog = modelsProvider == null
        ? null
        : ref.watch(modelsProvider).asData?.value.catalog;
    _localizeRecovery(AppLocalizations.of(context), account, acpKey, isChatGpt);
    return AccountsInspectorPanel(
      value: row,
      acp: acp,
      chatGptCatalog: catalog,
      canSelectPrev: widget.canSelectPrev,
      canSelectNext: widget.canSelectNext,
      onPrev: widget.onPrev,
      onNext: widget.onNext,
      onClose: widget.onClose,
      onOpenDetails: widget.onOpenDetails,
      onEnabledChanged: (enabled) => ref
          .read(accountsViewModelProvider.notifier)
          .setEnabled(account, enabled),
      onAction: widget.onAction,
      onAcpAction: acpKey == null
          ? null
          : (action) =>
                unawaited(performAcpAction(context, ref, acpKey, action)),
      onLoginMethodChanged: acpProvider == null
          ? null
          : (method) => ref.read(acpProvider.notifier).selectMethod(method),
      onRefreshChatGptLogin: modelsProvider == null
          ? null
          : () => ref.read(modelsProvider.notifier).sync(refreshLogin: true),
    );
  }

  void _localizeRecovery(
    AppLocalizations l10n,
    AccountDisplayKey account,
    AccountAcpKey? acp,
    bool isChatGpt,
  ) {
    final key = (
      locale: l10n.localeName,
      account: account,
      acp: acp,
      chatGpt: isChatGpt,
    );
    if (_localized == key) return;
    _localized = key;
    scheduleMicrotask(() {
      if (!mounted || _localized != key) return;
      final strings = accountStrings(l10n);
      if (acp != null) {
        ref.read(acpAccountViewModelProvider(acp).notifier).setStrings(strings);
      }
      if (isChatGpt) {
        ref
            .read(accountModelsViewModelProvider(account).notifier)
            .setStrings(strings);
      }
    });
  }
}
