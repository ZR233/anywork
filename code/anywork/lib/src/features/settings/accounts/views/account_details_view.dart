import 'package:anywork_client/models.dart' show BillingPolicy;
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import '../widgets/account_details_header.dart';
import '../widgets/account_models_view.dart';
import '../widgets/account_quota_restrictions.dart';
import '../widgets/account_sections.dart';
import '../widgets/chatgpt_account_recovery.dart';
import '../widgets/account_usage_metrics.dart';
import '../widgets/account_usage_view.dart';
import '../widgets/account_usage_refresh_frame.dart';
import '../widgets/acp_account_panel.dart';

/// Full main-area details at every width; navigation/scroll ownership is external.
class AccountDetailsView extends StatelessWidget {
  const AccountDetailsView({
    required this.value,
    required this.onBack,
    required this.onEdit,
    required this.onDelete,
    required this.onSetDefault,
    this.onEnabledChanged,
    required this.onRefreshUsage,
    required this.onBillingChanged,
    required this.onResetBilling,
    required this.onSyncModels,
    this.onManageChatGptUsage,
    this.onAddModel,
    required this.modelActions,
    required this.onAcpAction,
    required this.onLoginMethodChanged,
    required this.onRetry,
    this.scrollController,
    super.key,
  });
  final AccountDetailsPresentation value;
  final VoidCallback onBack;
  final VoidCallback onEdit;
  final VoidCallback onDelete;
  final VoidCallback onSetDefault;
  final ValueChanged<bool>? onEnabledChanged;
  final VoidCallback onRefreshUsage;
  final ValueChanged<BillingPolicy> onBillingChanged;
  final VoidCallback onResetBilling;
  final VoidCallback onSyncModels;
  final VoidCallback? onManageChatGptUsage;
  final VoidCallback? onAddModel;
  final AccountModelActions modelActions;
  final ValueChanged<AcpAccountAction> onAcpAction;
  final ValueChanged<String> onLoginMethodChanged;
  final VoidCallback onRetry;
  final ScrollController? scrollController;

  @override
  Widget build(BuildContext context) {
    final secondaryRestart = switch (value.content) {
      AcpAccountDetailsContent(:final value)
          when value.primaryAction != AcpAccountAction.restart &&
              value.availableActions.contains(AcpAccountAction.restart) =>
        () => onAcpAction(AcpAccountAction.restart),
      _ => null,
    };
    return ListView(
      key: PageStorageKey<String>(
        AccountViewKeyValues.detailsScroll(value.key.kind.name, value.key.id),
      ),
      controller: scrollController,
      padding: const EdgeInsets.all(24),
      children: [
        AccountDetailsHeader(
          value: value,
          onBack: onBack,
          onEdit: onEdit,
          onDelete: onDelete,
          onSetDefault: onSetDefault,
          onEnabledChanged: onEnabledChanged,
          onRestart: secondaryRestart,
        ),
        const SizedBox(height: 24),
        if (value.loading) const LinearProgressIndicator(minHeight: 2),
        if (value.error != null)
          AccountInlineError(message: value.error!, onRetry: onRetry),
        switch (value.content) {
          NativeAccountDetailsContent(:final value) => _NativeDetails(
            value: value,
            enabled: this.value.enabled != false,
            onEdit: this.value.canEdit ? onEdit : null,
            onRefreshUsage: onRefreshUsage,
            onBillingChanged: onBillingChanged,
            onResetBilling: onResetBilling,
            onSyncModels: onSyncModels,
            onManageChatGptUsage: onManageChatGptUsage,
            onAddModel: onAddModel,
            modelActions: modelActions,
          ),
          AcpAccountDetailsContent(:final value) => _AcpDetails(
            accountKey: this.value.key,
            value: value,
            onAcpAction: onAcpAction,
            onLoginMethodChanged: onLoginMethodChanged,
          ),
        },
      ],
    );
  }
}

class _AcpDetails extends StatelessWidget {
  const _AcpDetails({
    required this.accountKey,
    required this.value,
    required this.onAcpAction,
    required this.onLoginMethodChanged,
  });

  final AccountDisplayKey accountKey;
  final AcpAccountPresentation value;
  final ValueChanged<AcpAccountAction> onAcpAction;
  final ValueChanged<String> onLoginMethodChanged;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final theme = Theme.of(context);
    final canQueryUsage = value.availableActions.contains(
      AcpAccountAction.queryUsage,
    );
    final showUsageSection =
        value.supportsUsage ||
        canQueryUsage ||
        value.usage.queried ||
        value.usage.busy ||
        value.usage.failed ||
        value.usage.lastSuccessfulUsage != null ||
        value.usage.quotaRestrictions.isNotEmpty;
    final usageSection = Card(
      elevation: 0,
      color: theme.colorScheme.surfaceContainerLow,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(16),
        side: BorderSide(
          color: theme.colorScheme.outlineVariant.withValues(alpha: 0.48),
        ),
      ),
      child: AccountUsageRefreshFrame(
        refreshing: value.usage.busy,
        borderRadius: BorderRadius.circular(16),
        child: Padding(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              AccountActionLayout(
                minInlineWidth: 290,
                information: Row(
                  spacing: 8,
                  children: [
                    Icon(
                      Icons.pie_chart_outline,
                      size: 20,
                      color: theme.colorScheme.primary,
                    ),
                    Flexible(
                      child: Text(
                        l10n.acpUsageTitle,
                        style: theme.textTheme.titleMedium?.copyWith(
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                  ],
                ),
                actions: [
                  if (canQueryUsage || value.usage.busy)
                    _quotaAction(context, l10n, canQueryUsage: canQueryUsage),
                ],
              ),
              const SizedBox(height: 16),
              AcpUsageMetrics(value: value.usage),
            ],
          ),
        ),
      ),
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      spacing: 16,
      children: [
        AccountSection(
          title: l10n.acpAccountConnectionTitle,
          child: AcpAccountPanel(
            value: value,
            onAction: onAcpAction,
            onLoginMethodChanged: onLoginMethodChanged,
            omitQueryUsageAction: true,
            showMaintenance: false,
            showSecondaryRestart: false,
          ),
        ),
        if (showUsageSection) usageSection,
        if (value.upgrade != null ||
            value.availableActions.contains(AcpAccountAction.openGuide) ||
            value.availableActions.contains(AcpAccountAction.openTerms))
          AcpAccountMaintenance(
            value: value.copyWith(facts: const []),
            onAction: onAcpAction,
          ),
        AccountSection(
          title: l10n.costCurrentPolicy,
          child: BillingPolicySummary(
            policy: value.billingPolicy ?? const BillingPolicy.unknown(),
            explicit: value.billingPolicy != null,
          ),
        ),
        ExpansionTile(
          key: const PageStorageKey<String>('account-advanced-expanded'),
          title: Text(l10n.accountsAdvancedSection),
          children: [
            AccountFacts(
              facts: [
                AccountDisplayFact(
                  label: l10n.settingsAccountId,
                  value: accountKey.id,
                ),
                AccountDisplayFact(
                  label: l10n.settingsAccountProtocol,
                  value: 'ACP',
                ),
              ],
            ),
            AcpAccountMaintenance(
              value: value.copyWith(upgrade: null, availableActions: const []),
              onAction: onAcpAction,
            ),
          ],
        ),
      ],
    );
  }

  Widget _quotaAction(
    BuildContext context,
    AppLocalizations l10n, {
    required bool canQueryUsage,
  }) {
    final style = accountActionButtonStyle(context);
    const action = AcpAccountAction.queryUsage;
    final key = ValueKey<String>(AccountViewKeyValues.acpAction(action.name));
    final onPressed = canQueryUsage && !value.usage.busy
        ? () => onAcpAction(action)
        : null;
    const icon = Icon(Icons.refresh, size: 18);
    if (value.usage.failed) {
      return FilledButton.tonalIcon(
        style: style,
        key: key,
        onPressed: onPressed,
        icon: icon,
        label: Text(l10n.accountsRetry),
      );
    }
    return OutlinedButton.icon(
      style: style,
      key: key,
      onPressed: onPressed,
      icon: icon,
      label: Text(
        value.usage.queried ? l10n.acpUsageRefresh : l10n.acpUsageQuery,
      ),
    );
  }
}

class _NativeDetails extends StatelessWidget {
  const _NativeDetails({
    required this.value,
    required this.enabled,
    required this.onEdit,
    required this.onRefreshUsage,
    required this.onBillingChanged,
    required this.onResetBilling,
    required this.onSyncModels,
    this.onManageChatGptUsage,
    this.onAddModel,
    required this.modelActions,
  });
  final NativeAccountDetailsPresentation value;
  final bool enabled;
  final VoidCallback? onEdit;
  final VoidCallback onRefreshUsage;
  final ValueChanged<BillingPolicy> onBillingChanged;
  final VoidCallback onResetBilling;
  final VoidCallback onSyncModels;
  final VoidCallback? onManageChatGptUsage;
  final VoidCallback? onAddModel;
  final AccountModelActions modelActions;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final connection =
        value.authentication == AccountAuthenticationMethod.chatGpt
        ? value.chatGptConnection ?? ChatGptConnectionState.unregistered
        : value.chatGptConnection;
    final showUsageCard =
        connection == null &&
        value.usage.phase != AccountQueryPhase.unsupported;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (connection != null)
          AccountSection(
            title: l10n.accountsChatGptIdentity,
            child: ChatGptAccountRecovery(
              connection: connection,
              catalog: value.catalog,
              enabled: enabled,
              identity: value.identityLabel,
              onRefresh: onSyncModels,
              onSignIn: onEdit,
              onManageUsage:
                  connection == ChatGptConnectionState.connectedWithSubscription
                  ? onManageChatGptUsage
                  : null,
            ),
          ),
        if (!showUsageCard && value.usage.quotaRestrictions.isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(bottom: 24),
            child: AccountQuotaRestrictionsCallout(
              restrictions: value.usage.quotaRestrictions,
            ),
          ),
        if (showUsageCard)
          Padding(
            padding: const EdgeInsets.only(bottom: 24),
            child: Card(
              elevation: 0,
              color: Theme.of(context).colorScheme.surfaceContainerLow,
              shape: RoundedRectangleBorder(
                borderRadius: BorderRadius.circular(16),
                side: BorderSide(
                  color: Theme.of(context).colorScheme.outlineVariant
                      .withValues(alpha: 0.48),
                ),
              ),
              child: AccountUsageRefreshFrame(
                refreshing: value.usage.phase == AccountQueryPhase.loading,
                borderRadius: BorderRadius.circular(16),
                child: Padding(
                  padding: const EdgeInsets.all(16),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      _usageHeading(context, l10n),
                      const SizedBox(height: 16),
                      AccountUsageView(
                        value: value.usage,
                        showUpdated: false,
                        showHealth: false,
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
        AccountSection(
          title: l10n.accountsSettingsSection,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              if (connection == null) ...[
                AccountFacts(
                  facts: [
                    AccountDisplayFact(
                      label: l10n.settingsApiKey,
                      value: value.credentialReady
                          ? l10n.settingsConfigured
                          : l10n.settingsMissing,
                    ),
                  ],
                ),
                const Divider(),
              ],
              AccountBillingControl(
                value: value.billing,
                onChanged: onBillingChanged,
                onReset: onResetBilling,
              ),
              if (value.advanced.isNotEmpty) const Divider(),
              if (value.advanced.isNotEmpty)
                ExpansionTile(
                  // The typed details-page ancestor key scopes this per account.
                  key: const PageStorageKey<String>(
                    'account-advanced-expanded',
                  ),
                  title: Text(
                    l10n.accountsAdvancedSection,
                    style: Theme.of(context).textTheme.bodyLarge
                        ?.copyWith(fontSize: 16),
                  ),
                  tilePadding: EdgeInsets.zero,
                  children: [AccountFacts(facts: value.advanced)],
                ),
            ],
          ),
        ),
        AccountModelsView(
          value: value.catalog,
          showCatalogControls: connection == null,
          actions: modelActions,
          onSync: onSyncModels,
          onAddModel: onAddModel,
        ),
      ],
    );
  }

  Widget _usageHeading(BuildContext context, AppLocalizations l10n) {
    const key = ValueKey<String>('account-usage-check');
    const icon = Icon(Icons.refresh, size: 18);
    final theme = Theme.of(context);
    final failed = value.usage.phase == AccountQueryPhase.failed;
    return AccountActionLayout(
      minInlineWidth: 280,
      information: Column(
        spacing: 4,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            l10n.accountsBalanceColumn,
            style: theme.textTheme.titleMedium?.copyWith(
              fontWeight: FontWeight.w700,
            ),
          ),
          if (value.usage.balanceHealth != AccountBalanceHealth.unknown)
            Text(
              value.usage.balanceHealth == AccountBalanceHealth.sufficient
                  ? l10n.settingsUsageBalanceSufficient
                  : l10n.settingsUsageBalanceInsufficient,
              style: theme.textTheme.labelSmall,
            ),
          if ((!failed || !value.usage.hasLastGood) &&
              value.usage.updatedLabel != null)
            Text(
              l10n.settingsUsageUpdated(value.usage.updatedLabel!),
              style: theme.textTheme.bodySmall,
            ),
        ],
      ),
      actions: [
        if (failed && value.usage.canRetry)
          FilledButton.tonalIcon(
            key: key,
            style: accountActionButtonStyle(context),
            onPressed: onRefreshUsage,
            icon: icon,
            label: Text(l10n.accountsRetry),
          )
        else
          IconButton(
            key: key,
            style: accountToolbarIconStyle,
            tooltip: l10n.settingsRefreshUsage,
            onPressed: value.usage.canRefresh ? onRefreshUsage : null,
            icon: icon,
          ),
      ],
    );
  }
}
