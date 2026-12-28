import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import 'account_usage_view.dart'
    show AccountStatusBadge, AccountStatusLabelLayout;

String accountQuotaRestrictionReasonLabel(
  AppLocalizations l10n,
  AccountQuotaRestrictionReasonPresentation reason,
) => switch (reason) {
  AccountQuotaRestrictionReasonPresentation.exhausted =>
    l10n.accountsQuotaExhausted,
  AccountQuotaRestrictionReasonPresentation.expired =>
    l10n.accountsQuotaExpired,
  AccountQuotaRestrictionReasonPresentation.insufficientBalance =>
    l10n.accountsQuotaInsufficientBalance,
};

String accountQuotaRestrictionScopeLabel(
  AppLocalizations l10n,
  String? modelId,
) => modelId == null || modelId.isEmpty
    ? l10n.accountsQuotaScopeAccount
    : l10n.accountsQuotaScopeModel(modelId);

({Color fg, Color bg, Color summaryFg, IconData icon}) _restrictionStyle(
  BuildContext context,
  AccountQuotaRestrictionPresentation item,
) {
  final scheme = context.colors;
  final semantic = context.statusColors;
  final pending = item.pendingVerification;
  final icon = pending
      ? Icons.hourglass_top_rounded
      : switch (item.reason) {
          AccountQuotaRestrictionReasonPresentation.exhausted =>
            Icons.block_outlined,
          AccountQuotaRestrictionReasonPresentation.expired =>
            Icons.event_busy_outlined,
          AccountQuotaRestrictionReasonPresentation.insufficientBalance =>
            Icons.account_balance_wallet_outlined,
        };
  return (
    fg: pending ? semantic.warning : scheme.onErrorContainer,
    bg: pending ? semantic.warningContainer : scheme.errorContainer,
    summaryFg: pending ? semantic.warning : scheme.error,
    icon: icon,
  );
}

/// Compact restriction pills for status columns and stacked rows.
class AccountQuotaRestrictionBadges extends StatelessWidget {
  const AccountQuotaRestrictionBadges({required this.restrictions, super.key});

  final List<AccountQuotaRestrictionPresentation> restrictions;

  @override
  Widget build(BuildContext context) {
    if (restrictions.isEmpty) return const SizedBox.shrink();
    final l10n = AppLocalizations.of(context);
    final first = restrictions.first;
    final style = _restrictionStyle(context, first);
    final label = first.pendingVerification
        ? l10n.accountsQuotaPendingVerification
        : accountQuotaRestrictionReasonLabel(l10n, first.reason);
    final overflow = restrictions.length - 1;
    return Wrap(
      spacing: 4,
      runSpacing: 4,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        AccountStatusBadge(
          label: label,
          foreground: style.fg,
          background: style.bg,
          indicator: style.fg,
          labelLayout: AccountStatusLabelLayout.wrap,
        ),
        if (overflow > 0)
          Text(
            '+$overflow',
            style: context.text.labelSmall?.copyWith(
              color: style.fg,
              fontWeight: FontWeight.w600,
              fontFeatures: const [FontFeature.tabularFigures()],
            ),
          ),
      ],
    );
  }
}

/// Compact summary lines rendered in the balance/quota column.
class AccountQuotaRestrictionsSummary extends StatelessWidget {
  const AccountQuotaRestrictionsSummary({
    required this.restrictions,
    this.omitFirstReason = false,
    super.key,
  });

  final List<AccountQuotaRestrictionPresentation> restrictions;
  final bool omitFirstReason;

  @override
  Widget build(BuildContext context) {
    if (restrictions.isEmpty) return const SizedBox.shrink();
    final l10n = AppLocalizations.of(context);
    final visible = restrictions.take(2).toList();
    final remaining = restrictions.length - visible.length;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        for (var i = 0; i < visible.length; i++) ...[
          if (i > 0) const SizedBox(height: 3),
          _SummaryLine(
            restriction: visible[i],
            l10n: l10n,
            omitReason:
                omitFirstReason && i == 0 && !visible[i].pendingVerification,
          ),
        ],
        if (remaining > 0) ...[
          const SizedBox(height: 2),
          Text(
            '+$remaining',
            style: context.text.bodySmall?.copyWith(
              fontSize: 12,
              color: context.colors.onSurfaceVariant,
              fontFeatures: const [FontFeature.tabularFigures()],
            ),
          ),
        ],
      ],
    );
  }
}

class _SummaryLine extends StatelessWidget {
  const _SummaryLine({
    required this.restriction,
    required this.l10n,
    this.omitReason = false,
  });

  final AccountQuotaRestrictionPresentation restriction;
  final AppLocalizations l10n;
  final bool omitReason;

  @override
  Widget build(BuildContext context) {
    final style = _restrictionStyle(context, restriction);
    final reasonLabel = accountQuotaRestrictionReasonLabel(
      l10n,
      restriction.reason,
    );
    final scope = restriction.modelId == null || restriction.modelId!.isEmpty
        ? l10n.accountsQuotaScopeAccount
        : restriction.modelId!;
    final label = omitReason
        ? scope
        : restriction.pendingVerification
        ? '${l10n.accountsQuotaPendingVerification} · $reasonLabel · $scope'
        : '$reasonLabel · $scope';
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Row(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Icon(style.icon, size: 13, color: style.summaryFg),
            ),
            const SizedBox(width: 4),
            Flexible(
              child: Text(
                label,
                style: context.text.bodySmall?.copyWith(
                  fontSize: 12,
                  color: style.summaryFg,
                  fontWeight: FontWeight.w500,
                ),
              ),
            ),
          ],
        ),
        if (restriction.nextCheckLabel case final time?)
          Padding(
            padding: const EdgeInsets.only(left: 17, top: 1),
            child: Text(
              l10n.accountsQuotaNextCheck(time),
              style: context.text.bodySmall?.copyWith(
                fontSize: 11.5,
                color: context.colors.onSurfaceVariant,
                fontFeatures: const [FontFeature.tabularFigures()],
              ),
            ),
          ),
      ],
    );
  }
}

/// Detailed restriction callouts for the inspector and account details views.
class AccountQuotaRestrictionsCallout extends StatelessWidget {
  const AccountQuotaRestrictionsCallout({
    required this.restrictions,
    super.key,
  });

  final List<AccountQuotaRestrictionPresentation> restrictions;

  @override
  Widget build(BuildContext context) {
    if (restrictions.isEmpty) return const SizedBox.shrink();
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: [
        for (var i = 0; i < restrictions.length; i++) ...[
          if (i > 0) const SizedBox(height: 8),
          _RestrictionCard(restriction: restrictions[i]),
        ],
      ],
    );
  }
}

class _RestrictionCard extends StatelessWidget {
  const _RestrictionCard({required this.restriction});

  final AccountQuotaRestrictionPresentation restriction;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final style = _restrictionStyle(context, restriction);
    final pending = restriction.pendingVerification;
    final fg = style.fg;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: style.bg,
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: fg.withValues(alpha: 0.25)),
      ),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Row(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Padding(
              padding: const EdgeInsets.only(top: 1),
              child: Icon(style.icon, size: 17, color: fg),
            ),
            const SizedBox(width: 9),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Wrap(
                    spacing: 6,
                    runSpacing: 4,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      Text(
                        accountQuotaRestrictionReasonLabel(
                          l10n,
                          restriction.reason,
                        ),
                        style: context.text.bodySmall?.copyWith(
                          fontSize: 13,
                          color: fg,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      if (pending)
                        DecoratedBox(
                          decoration: BoxDecoration(
                            color: fg.withValues(alpha: 0.12),
                            borderRadius: BorderRadius.circular(StudioRadii.xs),
                            border: Border.all(
                              color: fg.withValues(alpha: 0.30),
                            ),
                          ),
                          child: Padding(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 6,
                              vertical: 1,
                            ),
                            child: Text(
                              l10n.accountsQuotaPendingVerification,
                              style: context.text.labelSmall?.copyWith(
                                color: fg,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                  const SizedBox(height: 4),
                  Text(
                    accountQuotaRestrictionScopeLabel(
                      l10n,
                      restriction.modelId,
                    ),
                    style: context.text.bodySmall?.copyWith(
                      fontSize: 12.5,
                      color: fg.withValues(alpha: 0.92),
                    ),
                  ),
                  if (pending) ...[
                    const SizedBox(height: 3),
                    Text(
                      l10n.accountsQuotaPendingVerificationHint,
                      style: context.text.bodySmall?.copyWith(
                        fontSize: 12,
                        color: fg.withValues(alpha: 0.85),
                      ),
                    ),
                  ],
                  if (restriction.nextCheckLabel case final time?) ...[
                    const SizedBox(height: 5),
                    Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Icon(
                          Icons.schedule_outlined,
                          size: 13,
                          color: fg.withValues(alpha: 0.85),
                        ),
                        const SizedBox(width: 4),
                        Flexible(
                          child: Text(
                            l10n.accountsQuotaNextCheck(time),
                            style: context.text.bodySmall?.copyWith(
                              fontSize: 12,
                              color: fg.withValues(alpha: 0.9),
                              fontFeatures: const [
                                FontFeature.tabularFigures(),
                              ],
                            ),
                          ),
                        ),
                      ],
                    ),
                  ],
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}
