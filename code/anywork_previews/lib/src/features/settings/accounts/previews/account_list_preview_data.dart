import 'package:anywork/src/features/settings/accounts/state/account_presentations.dart';

/// Static preview inputs, composed into the production list and row cards.
final class AccountListPreviewData {
  const AccountListPreviewData({
    this.rows = const [],
    this.phase = AccountListPhase.ready,
    this.search = '',
    this.category = AccountListCategory.all,
    this.searchHasNoResults = false,
    this.refreshing = false,
    this.canAdd = true,
    this.canRefresh = false,
    this.error,
    this.disabledExpanded = true,
  });

  final List<AccountRowPresentation> rows;
  final AccountListPhase phase;
  final String search;
  final AccountListCategory category;
  final bool searchHasNoResults;
  final bool refreshing;
  final bool canAdd;
  final bool canRefresh;
  final String? error;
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
    bool? disabledExpanded,
  }) => AccountListPreviewData(
    rows: rows ?? this.rows,
    phase: phase,
    search: search,
    category: category ?? this.category,
    searchHasNoResults: searchHasNoResults,
    refreshing: refreshing ?? this.refreshing,
    canAdd: canAdd,
    canRefresh: canRefresh,
    error: error,
    disabledExpanded: disabledExpanded ?? this.disabledExpanded,
  );
}
