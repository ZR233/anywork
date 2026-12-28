import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_semantic_colors.dart';
import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import 'account_quota_restrictions.dart';
import 'account_sections.dart';
import 'account_usage_metrics.dart';

enum AccountStatusLabelLayout { singleLine, wrap }

/// The main billing label and query health deliberately use separate channels.
class AccountBillingBadge extends StatelessWidget {
  const AccountBillingBadge({
    required this.billing,
    this.health = AccountBalanceHealth.unknown,
    this.labelLayout = AccountStatusLabelLayout.singleLine,
    super.key,
  });
  final AccountBilling billing;
  final AccountBalanceHealth health;
  final AccountStatusLabelLayout labelLayout;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = Theme.of(context).colorScheme;
    final semantic = Theme.of(context).extension<StudioSemanticColors>()!;
    final label = accountBillingLabel(l10n, billing);
    // Billing category stays visually independent from query/balance health.
    final (foreground, background, indicator) = switch (billing) {
      AccountBilling.subscription => (
        scheme.onSurface,
        Color.alphaBlend(
          semantic.eyeAccent.withValues(alpha: 0.14),
          scheme.surfaceContainerLow,
        ),
        semantic.activeIndicator,
      ),
      AccountBilling.metered => (
        scheme.onSurface,
        scheme.surfaceContainer,
        scheme.onSurfaceVariant,
      ),
      AccountBilling.noCharge => (
        scheme.onTertiaryContainer,
        scheme.tertiaryContainer,
        scheme.onSurfaceVariant,
      ),
      AccountBilling.unknown => (
        scheme.onSurfaceVariant,
        scheme.surfaceContainer,
        scheme.onSurfaceVariant,
      ),
    };
    return AccountStatusBadge(
      label: label,
      labelLayout: labelLayout,
      foreground: foreground,
      background: background,
      indicator: indicator,
    );
  }
}

/// ACP can share the status geometry without pretending to have Native billing.
class AccountStatusBadge extends StatelessWidget {
  const AccountStatusBadge({
    required this.label,
    this.foreground,
    this.background,
    this.indicator,
    this.labelLayout = AccountStatusLabelLayout.singleLine,
    super.key,
  });
  final String label;
  final Color? foreground;
  final Color? background;
  final Color? indicator;
  final AccountStatusLabelLayout labelLayout;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final textColor = foreground ?? scheme.onSurfaceVariant;
    return Align(
      widthFactor: 1,
      heightFactor: 1,
      alignment: AlignmentDirectional.centerStart,
      child: Chip(
        avatar:
            labelLayout == AccountStatusLabelLayout.wrap || indicator == null
            ? null
            : Icon(Icons.circle, size: 6, color: indicator),
        labelPadding: labelLayout == AccountStatusLabelLayout.wrap
            ? EdgeInsets.zero
            : null,
        label: switch (labelLayout) {
          AccountStatusLabelLayout.singleLine => Text(label),
          AccountStatusLabelLayout.wrap => Builder(
            builder: (labelContext) => Padding(
              padding: const EdgeInsets.symmetric(horizontal: 8),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (indicator != null) ...[
                    Icon(Icons.circle, size: 6, color: indicator),
                    const SizedBox(width: 6),
                  ],
                  Flexible(
                    fit: FlexFit.loose,
                    // Keep the chip's label style, without inheriting a
                    // surrounding single-line limit.
                    child: DefaultTextStyle(
                      style: DefaultTextStyle.of(labelContext).style,
                      child: Text(
                        label,
                        softWrap: true,
                        overflow: TextOverflow.clip,
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ),
        },
        side: BorderSide.none,
        shape: RoundedRectangleBorder(borderRadius: BorderRadius.circular(6)),
        materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
        visualDensity: VisualDensity.compact,
        padding: EdgeInsets.zero,
        labelStyle: Theme.of(context).textTheme.labelSmall?.copyWith(
          color: textColor,
          fontSize: 12,
          fontWeight: FontWeight.w500,
        ),
        backgroundColor: background ?? scheme.surfaceContainerLow,
      ),
    );
  }
}

class AccountUsageView extends StatelessWidget {
  const AccountUsageView({
    required this.value,
    this.onRetry,
    this.density = AccountMetricDensity.detailed,
    this.showUpdated = true,
    this.showHealth = true,
    super.key,
  });
  final AccountUsagePresentation value;
  final VoidCallback? onRetry;
  final AccountMetricDensity density;
  final bool showUpdated;
  final bool showHealth;

  /// A list row can display the bare credential prompt alongside its statuses.
  /// Anything with retained query details still belongs in the usage section.
  static String? standaloneMissingCredentialLabel(
    AppLocalizations l10n,
    AccountUsagePresentation value,
  ) {
    if (value.phase != AccountQueryPhase.missingCredential ||
        _hasContent(value) ||
        value.balanceHealth != AccountBalanceHealth.unknown ||
        value.hasLastGood ||
        value.updatedLabel != null ||
        value.error != null ||
        value.canRetry ||
        value.quotaRestrictions.isNotEmpty) {
      return null;
    }
    return _missingCredentialLabel(l10n, value);
  }

  static bool _hasContent(AccountUsagePresentation value) =>
      value.balances.isNotEmpty ||
      value.quotas.isNotEmpty ||
      value.levelLabel != null ||
      value.emptyLabel != null;

  static String _missingCredentialLabel(
    AppLocalizations l10n,
    AccountUsagePresentation value,
  ) => value.missingCredentialLabel ?? l10n.settingsUsageApiKeyMissing;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final refreshing = value.phase == AccountQueryPhase.loading;
    final hasContent = _hasContent(value);
    final phaseLabel = switch (value.phase) {
      AccountQueryPhase.idle => l10n.accountsQueryIdle,
      AccountQueryPhase.loading =>
        hasContent ? null : l10n.settingsUsageRefreshing,
      AccountQueryPhase.unsupported => l10n.accountsQueryUnsupported,
      AccountQueryPhase.missingCredential => _missingCredentialLabel(
        l10n,
        value,
      ),
      AccountQueryPhase.failed => l10n.accountsQueryFailed,
      AccountQueryPhase.ready => null,
    };
    return AnimatedOpacity(
      opacity: refreshing && hasContent ? .62 : 1,
      duration: const Duration(milliseconds: 180),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          if (value.quotaRestrictions.isNotEmpty) ...[
            AccountQuotaRestrictionsCallout(
              restrictions: value.quotaRestrictions,
            ),
            if (hasContent ||
                phaseLabel != null ||
                value.phase == AccountQueryPhase.failed)
              const SizedBox(height: 12),
          ],
          if (showHealth && value.balanceHealth != AccountBalanceHealth.unknown)
            Padding(
              padding: const EdgeInsets.only(bottom: 4),
              child: Text(
                value.balanceHealth == AccountBalanceHealth.sufficient
                    ? l10n.settingsUsageBalanceSufficient
                    : l10n.settingsUsageBalanceInsufficient,
                style: Theme.of(context).textTheme.labelSmall?.copyWith(
                  color: value.balanceHealth == AccountBalanceHealth.sufficient
                      ? Theme.of(context)
                            .extension<StudioSemanticColors>()!
                            .success
                      : Theme.of(context).colorScheme.error,
                ),
              ),
            ),
          for (final balance in value.balances)
            Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: AccountBalanceMetrics(value: balance, density: density),
            ),
          if (value.levelLabel case final level?)
            Padding(
              padding: const EdgeInsets.only(bottom: 8),
              child: Text(level, style: Theme.of(context).textTheme.labelLarge),
            ),
          if (value.emptyLabel case final label?) Text(label),
          if (value.quotas.isNotEmpty)
            AccountQuotaMetrics(values: value.quotas, density: density),
          if (phaseLabel != null && value.phase != AccountQueryPhase.failed)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 4),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    phaseLabel,
                    style: Theme.of(context).textTheme.bodyMedium,
                  ),
                ],
              ),
            ),
          if (value.phase == AccountQueryPhase.failed)
            AccountInlineError(
              message: [
                l10n.accountsQueryFailed,
                if (value.hasLastGood) l10n.accountsUsageLastGood,
                ?value.error,
              ].join('\n'),
              onRetry: value.canRetry ? onRetry : null,
            ),
          if ((showUpdated ||
                  value.phase == AccountQueryPhase.failed &&
                      value.hasLastGood) &&
              value.updatedLabel != null)
            Padding(
              padding: const EdgeInsets.only(top: 4),
              child: Text(
                l10n.settingsUsageUpdated(value.updatedLabel!),
                style: Theme.of(context).textTheme.bodyMedium
                    ?.copyWith(fontSize: 14),
              ),
            ),
        ],
      ),
    );
  }
}
