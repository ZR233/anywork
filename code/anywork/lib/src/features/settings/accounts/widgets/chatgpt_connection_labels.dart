import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';

String chatGptConnectionLabel(
  AppLocalizations l10n,
  ChatGptConnectionState connection,
) => switch (connection) {
  ChatGptConnectionState.unregistered => l10n.accountsChatGptNotConnected,
  ChatGptConnectionState.pendingVerification => l10n.accountsChatGptPending,
  ChatGptConnectionState.connectedWithoutSubscription =>
    l10n.accountsChatGptPermissionMissing,
  ChatGptConnectionState.connectedWithSubscription =>
    l10n.accountsChatGptConnected,
  ChatGptConnectionState.reauthorizationRequired =>
    l10n.accountsChatGptNeedsReauthorization,
  ChatGptConnectionState.signedOut => l10n.accountsChatGptSignedOut,
  ChatGptConnectionState.needsMigration => l10n.accountsChatGptNeedsMigration,
};
