import 'package:anywork_client/models.dart' show BillingPolicy;
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import '../state/account_view_key_values.dart';
import '../widgets/account_details_header.dart';
import '../widgets/account_models_view.dart';
import '../widgets/account_quota_restrictions.dart';
import '../widgets/account_sections.dart';
import '../widgets/chatgpt_connection_labels.dart';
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
  final VoidCallback? onAddModel;
  final AccountModelActions modelActions;
  final ValueChanged<AcpAccountAction> onAcpAction;
  final ValueChanged<String> onLoginMethodChanged;
  final VoidCallback onRetry;
  final ScrollController? scrollController;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    return ListView(
      key: PageStorageKey<String>(
        AccountViewKeyValues.detailsScroll(value.key.kind.name, value.key.id),
      ),
      controller: scrollController,
      padding: const EdgeInsets.all(24),
      children: [
        Align(
          alignment: AlignmentDirectional.centerStart,
          child: TextButton.icon(
            key: const ValueKey<String>('account-back'),
            onPressed: onBack,
            icon: const Icon(Icons.arrow_back),
            label: Text(l10n.accountsBack),
          ),
        ),
        const SizedBox(height: 16),
        AccountDetailsHeader(
          value: value,
          onEdit: onEdit,
          onDelete: onDelete,
          onSetDefault: onSetDefault,
          onEnabledChanged: onEnabledChanged,
        ),
        const SizedBox(height: 24),
        if (value.loading) const LinearProgressIndicator(minHeight: 2),
        if (value.error != null)
          AccountInlineError(message: value.error!, onRetry: onRetry),
        switch (value.content) {
          NativeAccountDetailsContent(:final value) => _NativeDetails(
            value: value,
            onEdit: this.value.canEdit ? onEdit : null,
            onRefreshUsage: onRefreshUsage,
            onBillingChanged: onBillingChanged,
            onResetBilling: onResetBilling,
            onSyncModels: onSyncModels,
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
    final hasUsageDataOrAction =
        canQueryUsage ||
        value.usage.queried ||
        value.usage.busy ||
        value.usage.failed ||
        value.usage.groups.isNotEmpty ||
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
              Wrap(
                alignment: WrapAlignment.spaceBetween,
                crossAxisAlignment: WrapCrossAlignment.center,
                spacing: 16,
                runSpacing: 8,
                children: [
                  Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Icon(
                        Icons.pie_chart_outline,
                        size: 20,
                        color: theme.colorScheme.primary,
                      ),
                      const SizedBox(width: 10),
                      Text(
                        l10n.acpUsageTitle,
                        style: theme.textTheme.titleMedium?.copyWith(
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ],
                  ),
                  if (canQueryUsage || value.usage.busy)
                    OutlinedButton.icon(
                      style: accountActionButtonStyle(context),
                      key: ValueKey<String>(
                        AccountViewKeyValues.acpAction(
                          AcpAccountAction.queryUsage.name,
                        ),
                      ),
                      onPressed: canQueryUsage && !value.usage.busy
                          ? () => onAcpAction(AcpAccountAction.queryUsage)
                          : null,
                      icon: const Icon(Icons.refresh, size: 18),
                      label: Text(
                        value.usage.queried
                            ? l10n.acpUsageRefresh
                            : l10n.acpUsageQuery,
                      ),
                    ),
                ],
              ),
              const SizedBox(height: 16),
              AcpUsageMetrics(
                value: value.usage,
                onRetry: canQueryUsage && !value.usage.busy
                    ? () => onAcpAction(AcpAccountAction.queryUsage)
                    : null,
              ),
            ],
          ),
        ),
      ),
    );
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        AccountSection(
          title: l10n.costCurrentPolicy,
          child: BillingPolicySummary(
            policy: value.billingPolicy ?? const BillingPolicy.unknown(),
            explicit: value.billingPolicy != null,
          ),
        ),
        const SizedBox(height: 16),
        if (showUsageSection && hasUsageDataOrAction)
          Padding(
            padding: const EdgeInsets.only(bottom: 24),
            child: usageSection,
          ),
        AccountSection(
          title: l10n.acpServiceInfoSectionTitle,
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              AcpAccountPanel(
                value: value,
                onAction: onAcpAction,
                onLoginMethodChanged: onLoginMethodChanged,
                showUsage: false,
                omitQueryUsageAction: true,
              ),
              const Divider(height: 24),
              ExpansionTile(
                key: const PageStorageKey<String>('account-advanced-expanded'),
                title: Text(
                  l10n.accountsAdvancedSection,
                  style: theme.textTheme.bodyLarge?.copyWith(fontSize: 16),
                ),
                tilePadding: EdgeInsets.zero,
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
                ],
              ),
            ],
          ),
        ),
        if (showUsageSection && !hasUsageDataOrAction)
          Padding(padding: const EdgeInsets.only(top: 24), child: usageSection),
      ],
    );
  }
}

class _NativeDetails extends StatelessWidget {
  const _NativeDetails({
    required this.value,
    required this.onEdit,
    required this.onRefreshUsage,
    required this.onBillingChanged,
    required this.onResetBilling,
    required this.onSyncModels,
    this.onAddModel,
    required this.modelActions,
  });
  final NativeAccountDetailsPresentation value;
  final VoidCallback? onEdit;
  final VoidCallback onRefreshUsage;
  final ValueChanged<BillingPolicy> onBillingChanged;
  final VoidCallback onResetBilling;
  final VoidCallback onSyncModels;
  final VoidCallback? onAddModel;
  final AccountModelActions modelActions;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final connection = value.chatGptConnection;
    final showUsageCard =
        connection == null &&
        value.usage.phase != AccountQueryPhase.unsupported;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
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
                      Wrap(
                        alignment: WrapAlignment.spaceBetween,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        spacing: 16,
                        runSpacing: 8,
                        children: [
                          Wrap(
                            spacing: 16,
                            runSpacing: 8,
                            crossAxisAlignment: WrapCrossAlignment.center,
                            children: [
                              Text(
                                l10n.accountsBalanceColumn,
                                style: Theme.of(context).textTheme.titleMedium
                                    ?.copyWith(fontWeight: FontWeight.w700),
                              ),
                              if (value.usage.balanceHealth !=
                                  AccountBalanceHealth.unknown)
                                Text(
                                  value.usage.balanceHealth ==
                                          AccountBalanceHealth.sufficient
                                      ? l10n.settingsUsageBalanceSufficient
                                      : l10n.settingsUsageBalanceInsufficient,
                                  style: Theme.of(context).textTheme.labelSmall,
                                ),
                            ],
                          ),
                          Wrap(
                            spacing: 12,
                            crossAxisAlignment: WrapCrossAlignment.center,
                            children: [
                              if (value.usage.updatedLabel != null)
                                Text(
                                  l10n.settingsUsageUpdated(
                                    value.usage.updatedLabel!,
                                  ),
                                  style: Theme.of(context).textTheme.bodyMedium
                                      ?.copyWith(fontSize: 14),
                                ),
                              IconButton(
                                key: const ValueKey<String>(
                                  'account-usage-check',
                                ),
                                tooltip: l10n.settingsRefreshUsage,
                                onPressed: value.usage.canRefresh
                                    ? onRefreshUsage
                                    : null,
                                icon: const Icon(Icons.refresh),
                              ),
                            ],
                          ),
                        ],
                      ),
                      const SizedBox(height: 16),
                      AccountUsageView(
                        value: value.usage,
                        onRetry: onRefreshUsage,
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
              Row(
                crossAxisAlignment: CrossAxisAlignment.center,
                children: [
                  Icon(
                    value.authentication == AccountAuthenticationMethod.chatGpt
                        ? Icons.account_circle_outlined
                        : Icons.key_outlined,
                    size: 20,
                  ),
                  const SizedBox(width: 16),
                  Expanded(
                    child: AccountFacts(
                      facts: [
                        AccountDisplayFact(
                          label: connection != null
                              ? l10n.accountsAuthChatGpt
                              : l10n.settingsApiKey,
                          value: connection == null
                              ? (value.credentialReady
                                    ? l10n.settingsConfigured
                                    : l10n.settingsMissing)
                              : chatGptConnectionLabel(l10n, connection),
                        ),
                        if (value.identityLabel case final identity?)
                          AccountDisplayFact(
                            label: l10n.accountsChatGptIdentity,
                            value: identity,
                          ),
                      ],
                    ),
                  ),
                  IconButton(
                    key: const ValueKey('account-details-edit'),
                    tooltip: l10n.settingsEditAccount,
                    onPressed: onEdit,
                    icon: const Icon(Icons.edit_outlined),
                  ),
                ],
              ),
              const Divider(),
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
          actions: modelActions,
          onSync: onSyncModels,
          onAddModel: onAddModel,
        ),
      ],
    );
  }
}
