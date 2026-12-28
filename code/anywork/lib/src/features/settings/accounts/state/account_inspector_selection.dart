import 'account_presentations.dart';

/// Shared breakpoint above which the inspector docks beside the table.
const accountInspectorDockedBreakpoint = 1000.0;

typedef AccountTableGeometry = ({
  double horizontalStart,
  double horizontalEnd,
  double gap,
  double billingWidth,
  double statusWidth,
  double menuWidth,
});

/// Column geometry shared by the sticky table header and every wide row.
AccountTableGeometry accountTableGeometry(double width, double textScale) {
  final scale = textScale.clamp(1.0, 1.3);
  final compact = width < 760 * scale;
  return (
    horizontalStart: compact ? 14.0 : 22.0,
    horizontalEnd: compact ? 8.0 : 14.0,
    gap: compact ? 10.0 : 16.0,
    billingWidth: (compact ? 90.0 : 102.0) * scale,
    statusWidth: (compact ? 130.0 : 184.0) * scale,
    menuWidth: 36.0,
  );
}

bool isAccountsInspectorDocked(double availableWidth, double textScale) =>
    availableWidth >=
    accountInspectorDockedBreakpoint * textScale.clamp(1.0, 1.3);

/// Raw user intent for row selection and inspector visibility.
/// Effective visibility is derived against the current visible rows and layout.
final class AccountInspectorSelection {
  const AccountInspectorSelection({
    this.selected,
    this.dismissed = false,
    this.drawerOpen = false,
  });

  final AccountDisplayKey? selected;
  final bool dismissed;
  final bool drawerOpen;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AccountInspectorSelection &&
          selected == other.selected &&
          dismissed == other.dismissed &&
          drawerOpen == other.drawerOpen;

  @override
  int get hashCode => Object.hash(selected, dismissed, drawerOpen);
}

/// Resolved list partitioning and inspector targets for the current build.
final class AccountInspectorResolution {
  const AccountInspectorResolution({
    required this.enabledMembers,
    required this.disabledMembers,
    required this.visibleMembers,
    required this.selected,
    required this.inspectorOpen,
    required this.showReopen,
    required this.prevTarget,
    required this.nextTarget,
  });

  final List<AccountDisplayKey> enabledMembers;
  final List<AccountDisplayKey> disabledMembers;
  final List<AccountDisplayKey> visibleMembers;
  final AccountDisplayKey? selected;
  final bool inspectorOpen;
  final bool showReopen;
  final AccountDisplayKey? prevTarget;
  final AccountDisplayKey? nextTarget;
}

List<AccountDisplayKey> partitionDisabledMembers(
  AccountsListPresentation list,
) {
  final disabledSet = list.disabledMembers.toSet();
  return [
    for (final key in list.members)
      if (disabledSet.contains(key)) key,
  ];
}

List<AccountDisplayKey> partitionEnabledMembers(AccountsListPresentation list) {
  final disabledSet = list.disabledMembers.toSet();
  return [
    for (final key in list.members)
      if (!disabledSet.contains(key)) key,
  ];
}

List<AccountDisplayKey> visibleAccountMembers(
  AccountsListPresentation list, {
  required bool disabledExpanded,
}) {
  final enabled = partitionEnabledMembers(list);
  final disabled = partitionDisabledMembers(list);
  return [...enabled, if (disabledExpanded) ...disabled];
}

/// Resolves default selection (first visible enabled, else first visible) on
/// docked wide viewports while keeping narrow drawers strictly opt-in.
AccountInspectorResolution resolveAccountInspector({
  required AccountsListPresentation list,
  required AccountInspectorSelection state,
  required bool disabledExpanded,
  required bool docked,
}) {
  final enabled = partitionEnabledMembers(list);
  final disabled = partitionDisabledMembers(list);
  final visible = [...enabled, if (disabledExpanded) ...disabled];
  final validSelected =
      state.selected != null && visible.contains(state.selected)
      ? state.selected
      : null;
  final effectiveSelected =
      validSelected ??
      (docked && !state.dismissed && visible.isNotEmpty ? visible.first : null);
  final inspectorOpen =
      effectiveSelected != null &&
      !state.dismissed &&
      (docked || state.drawerOpen);
  final index = effectiveSelected == null
      ? -1
      : visible.indexOf(effectiveSelected);
  final prevTarget = index > 0 ? visible[index - 1] : null;
  final nextTarget = index >= 0 && index < visible.length - 1
      ? visible[index + 1]
      : null;
  final showReopen =
      !inspectorOpen && (validSelected ?? visible.firstOrNull) != null;
  return AccountInspectorResolution(
    enabledMembers: enabled,
    disabledMembers: disabled,
    visibleMembers: visible,
    selected: effectiveSelected,
    inspectorOpen: inspectorOpen,
    showReopen: showReopen,
    prevTarget: prevTarget,
    nextTarget: nextTarget,
  );
}

AccountInspectorSelection selectAccount(
  AccountDisplayKey key, {
  required bool docked,
}) => AccountInspectorSelection(
  selected: key,
  dismissed: false,
  drawerOpen: !docked,
);

AccountInspectorSelection cycleInspector(
  AccountInspectorSelection current,
  AccountDisplayKey target,
) => AccountInspectorSelection(
  selected: target,
  dismissed: false,
  drawerOpen: current.drawerOpen,
);

AccountInspectorSelection closeInspector(
  AccountInspectorSelection current,
  List<AccountDisplayKey> visibleMembers,
) => AccountInspectorSelection(
  selected:
      current.selected != null && visibleMembers.contains(current.selected)
      ? current.selected
      : null,
  dismissed: true,
  drawerOpen: false,
);

AccountInspectorSelection reopenInspector(
  AccountInspectorSelection current,
  List<AccountDisplayKey> visibleMembers, {
  required bool docked,
}) {
  final target =
      current.selected != null && visibleMembers.contains(current.selected)
      ? current.selected
      : visibleMembers.firstOrNull;
  return AccountInspectorSelection(
    selected: target,
    dismissed: false,
    drawerOpen: !docked && target != null,
  );
}

AccountInspectorSelection pruneHiddenSelection(
  AccountInspectorSelection current,
  List<AccountDisplayKey> visibleMembers,
) {
  if (current.selected == null || visibleMembers.contains(current.selected)) {
    return current;
  }
  return AccountInspectorSelection(
    selected: null,
    dismissed: current.dismissed,
    drawerOpen: false,
  );
}

AccountInspectorSelection clearInspectorDrawer(
  AccountInspectorSelection current,
) => current.drawerOpen
    ? AccountInspectorSelection(
        selected: current.selected,
        dismissed: current.dismissed,
        drawerOpen: false,
      )
    : current;
