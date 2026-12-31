import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import 'account_usage_view.dart'
    show AccountStatusBadge, AccountStatusLabelLayout;
import 'acp_upgrade_banner.dart' show acpPhaseStyle;
import 'chatgpt_connection_labels.dart';

/// Publishes the row shown inside an open docked inspector so row chrome can
/// avoid duplicating inspector-owned upgrade banners.
class AccountSelectedInspectorScope extends InheritedWidget {
  const AccountSelectedInspectorScope({
    required this.activeKey,
    required super.child,
    super.key,
  });

  final AccountDisplayKey? activeKey;

  static bool isDisplayed(BuildContext context, AccountDisplayKey key) =>
      context
          .dependOnInheritedWidgetOfExactType<AccountSelectedInspectorScope>()
          ?.activeKey ==
      key;

  @override
  bool updateShouldNotify(AccountSelectedInspectorScope oldWidget) =>
      activeKey != oldWidget.activeKey;
}

typedef AccountRowCapabilities = ({
  bool canRefresh,
  bool canEdit,
  bool canToggle,
  bool canDelete,
  bool canSetDefault,
  bool canCheckUpdate,
  bool canManageChatGptUsage,
});

AccountRowCapabilities accountRowCapabilities(
  AccountRowPresentation value,
  ValueChanged<bool>? onEnabledChanged,
) {
  final actions = value.actions;
  final canEdit = actions.contains(AccountRowAction.edit);
  return (
    canRefresh: actions.contains(AccountRowAction.refresh),
    canEdit: canEdit,
    canToggle: canEdit && onEnabledChanged != null,
    canDelete: actions.contains(AccountRowAction.delete),
    canSetDefault: actions.contains(AccountRowAction.setDefault),
    canCheckUpdate: actions.contains(AccountRowAction.checkUpdate),
    canManageChatGptUsage: actions.contains(
      AccountRowAction.manageChatGptUsage,
    ),
  );
}

String? accountRowSubtitle(AccountRowPresentation value) =>
    switch (value.content) {
      NativeAccountRowContent(
        :final accountLabel,
        chatGptConnection: Object(),
      ) =>
        accountLabel,
      NativeAccountRowContent(:final accountLabel, :final displayEndpoint) =>
        accountLabel ?? displayEndpoint,
      AcpAccountRowContent(:final sourceLabel, :final versionLabel) => [
        if (sourceLabel case final source? when source.isNotEmpty) source,
        if (versionLabel case final version? when version.isNotEmpty) version,
      ].join(' · '),
    };

AccountBilling accountRowBilling(AccountRowPresentation value) =>
    switch (value.content) {
      NativeAccountRowContent(:final billing) => billing,
      AcpAccountRowContent(:final billing) => billing,
    };

List<AccountQuotaRestrictionPresentation> accountRowRestrictions(
  AccountRowPresentation value,
) => switch (value.content) {
  NativeAccountRowContent(:final usage) => usage.quotaRestrictions,
  AcpAccountRowContent(:final usage) =>
    usage?.quotaRestrictions ?? const <AccountQuotaRestrictionPresentation>[],
};

bool accountRowRefreshing(AccountRowPresentation value) =>
    switch (value.content) {
      NativeAccountRowContent(:final usage) =>
        usage.phase == AccountQueryPhase.loading,
      AcpAccountRowContent(:final usage) => usage?.busy ?? false,
    };

String? accountRowUpdatedLabel(AccountRowPresentation value) =>
    switch (value.content) {
      NativeAccountRowContent(:final usage) => usage.updatedLabel,
      AcpAccountRowContent(:final usage) =>
        usage?.lastSuccessfulUsage != null ? null : usage?.updatedLabel,
    };

bool accountShowUpgradeBanner(AcpCardUpgradePresentation? upgrade) =>
    switch (upgrade?.phase) {
      AcpUpgradePhase.checking ||
      AcpUpgradePhase.updateAvailable ||
      AcpUpgradePhase.upgrading ||
      AcpUpgradePhase.pendingSwitch ||
      AcpUpgradePhase.incompatibleMajor ||
      AcpUpgradePhase.failed => true,
      _ => false,
    };

Widget buildAccountConnectionBadge(
  BuildContext context,
  AppLocalizations l10n,
  AccountRowPresentation value, {
  bool selectedSurface = false,
}) {
  final scheme = context.colors;
  final semantic = context.statusColors;
  if (value.enabled == false) {
    return AccountStatusBadge(
      label: l10n.accountsDisabled,
      foreground: scheme.onSurfaceVariant,
      background: selectedSurface
          ? scheme.surface
          : scheme.surfaceContainerHigh,
      indicator: scheme.onSurfaceVariant,
      labelLayout: AccountStatusLabelLayout.wrap,
    );
  }
  final (label, fg, bg) = switch (value.content) {
    NativeAccountRowContent(:final chatGptConnection?) =>
      switch (chatGptConnection) {
        ChatGptConnectionState.connectedWithSubscription => (
          l10n.accountsAuthorizedBadge,
          semantic.success,
          semantic.successContainer,
        ),
        ChatGptConnectionState.pendingVerification ||
        ChatGptConnectionState.connectedWithoutSubscription ||
        ChatGptConnectionState.reauthorizationRequired ||
        ChatGptConnectionState.needsMigration => (
          chatGptConnectionLabel(l10n, chatGptConnection),
          semantic.warning,
          semantic.warningContainer,
        ),
        ChatGptConnectionState.unregistered ||
        ChatGptConnectionState.signedOut => (
          chatGptConnectionLabel(l10n, chatGptConnection),
          scheme.onSurfaceVariant,
          scheme.surfaceContainerHigh,
        ),
      },
    NativeAccountRowContent() => (
      l10n.settingsCapabilityEnabled,
      semantic.success,
      semantic.successContainer,
    ),
    AcpAccountRowContent(:final status, :final phase) => () {
      final style = acpPhaseStyle(context, phase);
      return (status, style.accent, style.background);
    }(),
  };
  return AccountStatusBadge(
    label: label,
    foreground: fg,
    background: bg,
    indicator: fg,
    labelLayout: AccountStatusLabelLayout.wrap,
  );
}

class ChatGptUsageActionButton extends StatelessWidget {
  const ChatGptUsageActionButton({
    required this.onPressed,
    this.outlined = false,
    this.buttonStyle,
    super.key,
  });

  final VoidCallback onPressed;
  final bool outlined;
  final ButtonStyle? buttonStyle;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final child = outlined
        ? OutlinedButton.icon(
            style: buttonStyle,
            onPressed: onPressed,
            icon: const Icon(Icons.open_in_new, size: 16),
            label: Text(l10n.accountsChatGptUsage),
          )
        : TextButton.icon(
            style:
                buttonStyle ??
                TextButton.styleFrom(
                  visualDensity: VisualDensity.compact,
                  padding: const EdgeInsets.symmetric(
                    horizontal: 6,
                    vertical: 4,
                  ),
                  foregroundColor: context.colors.primary,
                ),
            onPressed: onPressed,
            icon: const Icon(Icons.open_in_new, size: 15),
            label: Text(l10n.accountsChatGptUsage),
          );
    return Align(
      alignment: AlignmentDirectional.centerStart,
      widthFactor: 1,
      child: child,
    );
  }
}
