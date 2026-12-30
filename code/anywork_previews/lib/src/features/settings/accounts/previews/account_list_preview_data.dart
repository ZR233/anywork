import 'package:anywork/src/features/settings/accounts/state/account_presentations.dart';

/// Static preview inputs, composed into the same production list and cards.
/// Row fixtures are deliberately not part of the list owner's runtime state.
final class AccountListPreviewData {
  const AccountListPreviewData({
    this.rows = const [],
    this.acpInspectors = const {},
    this.chatGptCatalogs = const {},
    this.phase = AccountListPhase.ready,
    this.search = '',
    this.category = AccountListCategory.all,
    this.searchHasNoResults = false,
    this.refreshing = false,
    this.canAdd = true,
    this.canRefresh = false,
    this.error,
    this.selected,
    this.drawerOpen = false,
    this.disabledExpanded = true,
  });

  final List<AccountRowPresentation> rows;
  final Map<AccountDisplayKey, AcpAccountPresentation> acpInspectors;
  final Map<AccountDisplayKey, AccountCatalogPresentation> chatGptCatalogs;
  final AccountListPhase phase;
  final String search;
  final AccountListCategory category;
  final bool searchHasNoResults;
  final bool refreshing;
  final bool canAdd;
  final bool canRefresh;
  final String? error;
  final AccountDisplayKey? selected;
  final bool drawerOpen;
  final bool disabledExpanded;

  AccountsListPresentation get presentation {
    final enabledMembers = <AccountDisplayKey>[];
    final disabledMembers = <AccountDisplayKey>[];
    var acpCount = 0;
    var nativeCount = 0;
    var subscriptionCount = 0;
    var meteredCount = 0;
    var noChargeCount = 0;
    var unknownBillingCount = 0;
    var upgradableCount = 0;
    for (final row in rows) {
      if (row.enabled == false) {
        disabledMembers.add(row.key);
      } else {
        enabledMembers.add(row.key);
      }
      if (row.key.kind == AccountKind.acp) {
        acpCount++;
      } else {
        nativeCount++;
      }
      final billing = switch (row.content) {
        NativeAccountRowContent(:final billing) => billing,
        AcpAccountRowContent(:final billing) => billing,
      };
      switch (billing) {
        case AccountBilling.subscription:
          subscriptionCount++;
        case AccountBilling.metered:
          meteredCount++;
        case AccountBilling.noCharge:
          noChargeCount++;
        case AccountBilling.unknown:
          unknownBillingCount++;
      }
      final upgradable = switch (row.content) {
        AcpAccountRowContent(:final upgrade) =>
          upgrade?.phase == AcpUpgradePhase.updateAvailable,
        _ => false,
      };
      if (upgradable) upgradableCount++;
    }
    return AccountsListPresentation(
      members: [...enabledMembers, ...disabledMembers],
      disabledMembers: disabledMembers,
      phase: phase,
      search: search,
      category: category,
      totalCount: rows.length,
      acpCount: acpCount,
      nativeCount: nativeCount,
      subscriptionCount: subscriptionCount,
      meteredCount: meteredCount,
      noChargeCount: noChargeCount,
      unknownBillingCount: unknownBillingCount,
      disabledCount: disabledMembers.length,
      upgradableCount: upgradableCount,
      searchHasNoResults: searchHasNoResults,
      refreshing: refreshing,
      canAdd: canAdd,
      canRefresh: canRefresh,
      error: error,
    );
  }

  AccountListPreviewData copyWith({
    List<AccountRowPresentation>? rows,
    AccountListCategory? category,
    bool? refreshing,
    AccountDisplayKey? selected,
    bool clearSelected = false,
    bool? drawerOpen,
    bool? disabledExpanded,
  }) => AccountListPreviewData(
    rows: rows ?? this.rows,
    acpInspectors: acpInspectors,
    chatGptCatalogs: chatGptCatalogs,
    phase: phase,
    search: search,
    category: category ?? this.category,
    searchHasNoResults: searchHasNoResults,
    refreshing: refreshing ?? this.refreshing,
    canAdd: canAdd,
    canRefresh: canRefresh,
    error: error,
    selected: clearSelected ? null : (selected ?? this.selected),
    drawerOpen: drawerOpen ?? this.drawerOpen,
    disabledExpanded: disabledExpanded ?? this.disabledExpanded,
  );
}
