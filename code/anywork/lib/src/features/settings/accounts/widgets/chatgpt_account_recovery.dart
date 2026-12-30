import 'package:material_ui/material_ui.dart';

import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import 'account_row_helpers.dart' show ChatGptUsageActionButton;
import 'account_sections.dart';
import 'chatgpt_connection_labels.dart';

/// Shows the saved account observation separately from this online check.
class ChatGptAccountRecovery extends StatelessWidget {
  const ChatGptAccountRecovery({
    required this.connection,
    required this.catalog,
    this.enabled = true,
    this.identity,
    this.onRefresh,
    this.onSignIn,
    this.onManageUsage,
    super.key,
  });

  final ChatGptConnectionState connection;
  final AccountCatalogPresentation catalog;
  final bool enabled;
  final String? identity;
  final VoidCallback? onRefresh;
  final VoidCallback? onSignIn;
  final VoidCallback? onManageUsage;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final theme = Theme.of(context);
    final canCheckLogin =
        connection == ChatGptConnectionState.connectedWithSubscription ||
        connection == ChatGptConnectionState.connectedWithoutSubscription;
    final showRefresh =
        enabled &&
        canCheckLogin &&
        onRefresh != null &&
        (catalog.canSync || catalog.canRetry || catalog.syncing);
    final signInLabel = switch (connection) {
      ChatGptConnectionState.unregistered => l10n.accountsChatGptLogin,
      ChatGptConnectionState.pendingVerification => l10n.settingsEditAccount,
      ChatGptConnectionState.needsMigration => l10n.accountsChatGptMigrate,
      ChatGptConnectionState.reauthorizationRequired ||
      ChatGptConnectionState.signedOut => l10n.accountsChatGptSignInAgain,
      ChatGptConnectionState.connectedWithoutSubscription =>
        l10n.accountsChatGptEnablePlanUsage,
      ChatGptConnectionState.connectedWithSubscription =>
        showRefresh ? null : l10n.settingsEditAccount,
    };
    // The saved authorization determines the next action. An older check
    // must not suggest a refresh when that action is no longer available.
    final result = showRefresh ? _resultLabel(l10n) : null;
    final style = accountActionButtonStyle(context);
    return AccountActionLayout(
      minInlineWidth: 510,
      information: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        spacing: 5,
        children: [
          if (identity case final email? when email.isNotEmpty)
            SelectableText(email, style: theme.textTheme.bodyLarge),
          Text(
            chatGptConnectionLabel(l10n, connection),
            style: theme.textTheme.titleSmall,
          ),
          if (catalog.syncing && showRefresh)
            const LinearProgressIndicator(minHeight: 2),
          if (result != null)
            if (catalog.loginRefreshResult ==
                ChatGptLoginRefreshResult.succeeded)
              Semantics(liveRegion: true, child: Text(result))
            else
              Semantics(
                liveRegion: true,
                child: AccountInlineError(message: result),
              ),
          if (catalog.loginRefreshCheckedLabel case final checked?
              when showRefresh)
            Text(
              '${l10n.settingsModelCatalogChecked} $checked',
              style: theme.textTheme.bodySmall,
            ),
        ],
      ),
      actions: [
        if (onManageUsage != null)
          ChatGptUsageActionButton(
            onPressed: onManageUsage!,
            buttonStyle: style,
          ),
        if (showRefresh)
          OutlinedButton.icon(
            style: style,
            key: const ValueKey('account-chatgpt-refresh-login'),
            onPressed: catalog.syncing ? null : onRefresh,
            icon: const Icon(Icons.sync, size: 18),
            label: Text(
              catalog.syncing
                  ? l10n.accountsChatGptRefreshingLogin
                  : l10n.accountsChatGptRefreshLogin,
            ),
          ),
        if (enabled && signInLabel != null && onSignIn != null)
          if (connection == ChatGptConnectionState.connectedWithSubscription ||
              connection == ChatGptConnectionState.pendingVerification)
            TextButton.icon(
              style: style,
              key: const ValueKey('account-chatgpt-sign-in'),
              onPressed: onSignIn,
              icon: const Icon(Icons.edit_outlined, size: 18),
              label: Text(signInLabel),
            )
          else
            FilledButton.icon(
              style: style,
              key: const ValueKey('account-chatgpt-sign-in'),
              onPressed: onSignIn,
              icon: const Icon(Icons.login, size: 18),
              label: Text(signInLabel),
            ),
      ],
    );
  }

  String? _resultLabel(AppLocalizations l10n) => catalog.syncing
      ? null
      : switch (catalog.loginRefreshResult) {
          ChatGptLoginRefreshResult.succeeded =>
            l10n.accountsChatGptLoginRefreshed,
          ChatGptLoginRefreshResult.unauthorized =>
            l10n.accountsChatGptRefreshUnauthorized,
          ChatGptLoginRefreshResult.forbidden =>
            l10n.accountsChatGptRefreshForbidden,
          ChatGptLoginRefreshResult.network =>
            l10n.accountsChatGptRefreshNetwork,
          null => catalog.error,
        };
}
