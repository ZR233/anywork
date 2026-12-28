import 'dart:math' as math;

import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/app_localizations.dart';
import '../state/account_presentations.dart';
import 'account_sections.dart' show AccountSelectableText;

String accountCurrencySymbol(String currency) => switch (currency) {
  'CNY' || 'JPY' => '¥ ',
  'USD' || 'CAD' || 'AUD' => r'$ ',
  'EUR' => '€ ',
  'GBP' => '£ ',
  _ => '',
};

typedef AccountQuotaLine = ({String label, AccountQuotaPresentation quota});

final _groupLabelSeparator = RegExp(r'^[\s·:\-/]+');

String _compactGroupQuotaLabel(String groupName, String quotaLabel) {
  final group = groupName.trim();
  final quota = quotaLabel.trim();
  if (group.isEmpty) return quota;
  if (quota.isEmpty) return group;
  if (quota.toLowerCase().startsWith(group.toLowerCase())) {
    final rest = quota.substring(group.length);
    final match = _groupLabelSeparator.firstMatch(rest);
    if (match != null) {
      final suffix = rest.substring(match.end).trim();
      if (suffix.isNotEmpty) return suffix;
    }
  }
  return '$group · $quota';
}

List<AccountQuotaLine> flattenAcpQuotaGroups(
  List<AccountQuotaGroupPresentation> groups,
) => [
  for (final group in groups)
    if (group.quotas.length == 1)
      (
        label: group.name.isNotEmpty ? group.name : group.quotas.first.label,
        quota: group.quotas.first,
      )
    else
      for (final quota in group.quotas)
        (label: _compactGroupQuotaLabel(group.name, quota.label), quota: quota),
];

/// Compact stacked quota list shared by Native and ACP table rows.
class AccountCompactQuotaList extends StatelessWidget {
  const AccountCompactQuotaList({
    required this.items,
    this.selectedRow = false,
    this.maxVisible = 3,
    super.key,
  });

  final List<AccountQuotaLine> items;
  final bool selectedRow;
  final int maxVisible;

  @override
  Widget build(BuildContext context) {
    final visible = items.take(maxVisible).toList();
    final overflow = items.length - visible.length;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: [
        for (var i = 0; i < visible.length; i++) ...[
          if (i > 0) const SizedBox(height: 6),
          AccountCompactQuotaRow(
            label: visible[i].label,
            remaining: visible[i].quota.remaining,
            remainingFraction: visible[i].quota.remainingFraction,
            low: visible[i].quota.low,
            selectedRow: selectedRow,
          ),
        ],
        if (overflow > 0)
          Padding(
            padding: const EdgeInsets.only(top: 3),
            child: Text(
              '+$overflow',
              style: context.text.labelSmall?.copyWith(
                color: context.colors.onSurfaceVariant,
                fontFeatures: const [FontFeature.tabularFigures()],
              ),
            ),
          ),
      ],
    );
  }
}

/// Single aligned bar row for table summary cells and compact quota displays.
class AccountCompactQuotaRow extends StatelessWidget {
  const AccountCompactQuotaRow({
    required this.label,
    required this.remaining,
    this.remainingFraction,
    this.low = false,
    this.selectedRow = false,
    this.barHeight = 4,
    this.labelWidth,
    this.valueWidth = 42,
    super.key,
  });

  final String label;
  final String remaining;
  final double? remainingFraction;
  final bool low;
  final bool selectedRow;
  final double barHeight;
  final double? labelWidth;
  final double valueWidth;

  @override
  Widget build(BuildContext context) {
    final scheme = context.colors;
    final semantic = context.statusColors;
    final textScale = MediaQuery.textScalerOf(context).scale(1).clamp(1.0, 1.5);
    final labelText = Text(
      label,
      maxLines: 1,
      overflow: TextOverflow.ellipsis,
      style: context.text.bodySmall?.copyWith(
        fontSize: 12.5,
        color: scheme.onSurfaceVariant,
      ),
    );
    final valueText = Text(
      remaining,
      textAlign: TextAlign.end,
      maxLines: 1,
      overflow: TextOverflow.visible,
      style: context.text.bodySmall?.copyWith(
        fontSize: 12.5,
        color: low ? semantic.warning : scheme.onSurface,
        fontWeight: FontWeight.w600,
        fontFeatures: const [FontFeature.tabularFigures()],
      ),
    );
    final track = remainingFraction == null
        ? const SizedBox.shrink()
        : _QuotaProgressBar(
            fraction: remainingFraction!,
            height: barHeight,
            low: low,
            backgroundColor: selectedRow
                ? scheme.surface
                : scheme.surfaceContainer,
          );
    return LayoutBuilder(
      builder: (context, constraints) {
        final effectiveLabel = labelWidth != null
            ? labelWidth! * textScale
            : math.min(118.0 * textScale, constraints.maxWidth * 0.44);
        final effectiveValue = valueWidth * textScale;
        final fitsInline =
            remainingFraction == null ||
            constraints.maxWidth >= effectiveLabel + effectiveValue + 32;
        if (!fitsInline) {
          return Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            mainAxisSize: MainAxisSize.min,
            children: [
              Row(
                children: [
                  Expanded(child: labelText),
                  const SizedBox(width: 8),
                  valueText,
                ],
              ),
              const SizedBox(height: 4),
              track,
            ],
          );
        }
        return Row(
          children: [
            if (remainingFraction == null)
              Expanded(child: labelText)
            else ...[
              SizedBox(width: effectiveLabel, child: labelText),
              const SizedBox(width: 10),
              Expanded(child: track),
              const SizedBox(width: 10),
            ],
            SizedBox(width: effectiveValue, child: valueText),
          ],
        );
      },
    );
  }
}

class AccountBalanceSummaryLine extends StatelessWidget {
  const AccountBalanceSummaryLine({required this.balance, super.key});

  final AccountCurrencyBalance balance;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    final symbol = accountCurrencySymbol(balance.currency);
    final reading = balance.total ?? balance.granted ?? balance.toppedUp;
    final roleLabel = balance.total != null
        ? null
        : balance.granted != null
        ? l10n.settingsUsageGrantedBalance
        : balance.toppedUp != null
        ? l10n.settingsUsageToppedUpBalance
        : null;
    if (reading == null) return const SizedBox.shrink();
    return Wrap(
      spacing: 7,
      runSpacing: 2,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        if (roleLabel != null)
          Text(
            roleLabel,
            style: context.text.bodySmall?.copyWith(
              fontSize: 12,
              color: scheme.onSurfaceVariant,
            ),
          ),
        Text(
          '$symbol$reading',
          style: context.text.titleSmall?.copyWith(
            fontSize: 16,
            fontWeight: FontWeight.w700,
            color: scheme.onSurface,
            fontFeatures: const [FontFeature.tabularFigures()],
          ),
        ),
        if (balance.currency.isNotEmpty)
          Text(
            balance.currency,
            style: context.text.bodySmall?.copyWith(
              fontSize: 12,
              color: scheme.onSurfaceVariant,
              fontWeight: FontWeight.w500,
            ),
          ),
      ],
    );
  }
}

/// Siamese inspector balance card matching surface and hairline styling.
class AccountInspectorBalanceCard extends StatelessWidget {
  const AccountInspectorBalanceCard({
    required this.value,
    this.health = AccountBalanceHealth.unknown,
    super.key,
  });

  final AccountCurrencyBalance value;
  final AccountBalanceHealth health;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    final semantic = context.statusColors;
    final symbol = accountCurrencySymbol(value.currency);
    final details = [
      if (value.granted case final g?)
        (l10n.settingsUsageGrantedBalance, '$symbol$g'),
      if (value.toppedUp case final t?)
        (l10n.settingsUsageToppedUpBalance, '$symbol$t'),
    ];
    return _InspectorCardSurface(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(
            l10n.settingsUsageAvailableBalance,
            style: context.text.bodySmall?.copyWith(
              fontSize: 12.5,
              color: scheme.onSurfaceVariant,
            ),
          ),
          const SizedBox(height: 6),
          Wrap(
            spacing: 8,
            runSpacing: 4,
            crossAxisAlignment: WrapCrossAlignment.center,
            alignment: WrapAlignment.spaceBetween,
            children: [
              Wrap(
                spacing: 6,
                crossAxisAlignment: WrapCrossAlignment.center,
                children: [
                  AccountSelectableText(
                    value.total == null ? '—' : '$symbol${value.total}',
                    style: context.text.headlineSmall?.copyWith(
                      fontSize: 26,
                      fontWeight: FontWeight.w700,
                      color: scheme.onSurface,
                      fontFeatures: const [FontFeature.tabularFigures()],
                    ),
                  ),
                  if (value.currency.isNotEmpty)
                    Text(
                      value.currency,
                      style: context.text.bodySmall?.copyWith(
                        color: scheme.onSurfaceVariant,
                        fontWeight: FontWeight.w500,
                      ),
                    ),
                ],
              ),
              if (health != AccountBalanceHealth.unknown)
                Text(
                  health == AccountBalanceHealth.sufficient
                      ? l10n.settingsUsageBalanceSufficient
                      : l10n.settingsUsageBalanceInsufficient,
                  style: context.text.bodySmall?.copyWith(
                    color: health == AccountBalanceHealth.sufficient
                        ? semantic.success
                        : scheme.error,
                    fontWeight: FontWeight.w500,
                  ),
                ),
            ],
          ),
          if (details.isNotEmpty) ...[
            const SizedBox(height: 14),
            Divider(height: 1, color: scheme.outlineVariant),
            const SizedBox(height: 12),
            for (var i = 0; i < details.length; i++) ...[
              if (i > 0) const SizedBox(height: 10),
              Row(
                children: [
                  Expanded(
                    child: Text(
                      details[i].$1,
                      style: context.text.bodySmall?.copyWith(
                        fontSize: 13,
                        color: scheme.onSurfaceVariant,
                      ),
                    ),
                  ),
                  const SizedBox(width: 12),
                  AccountSelectableText(
                    details[i].$2,
                    style: context.text.bodySmall?.copyWith(
                      fontSize: 13,
                      fontWeight: FontWeight.w600,
                      color: scheme.onSurface,
                      fontFeatures: const [FontFeature.tabularFigures()],
                    ),
                  ),
                ],
              ),
            ],
          ],
        ],
      ),
    );
  }
}

/// Siamese inspector quota group card showing separate windows without merging.
class AccountInspectorQuotaCard extends StatelessWidget {
  const AccountInspectorQuotaCard({
    required this.quotas,
    this.title,
    this.emptyLabel,
    super.key,
  });

  final String? title;
  final List<AccountQuotaPresentation> quotas;
  final String? emptyLabel;

  @override
  Widget build(BuildContext context) {
    final l10n = AppLocalizations.of(context);
    final scheme = context.colors;
    return _InspectorCardSurface(
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        mainAxisSize: MainAxisSize.min,
        children: [
          if (title != null && title!.isNotEmpty) ...[
            Text(
              title!,
              style: context.text.titleSmall?.copyWith(
                fontSize: 14.5,
                fontWeight: FontWeight.w600,
                color: scheme.onSurface,
              ),
            ),
            const SizedBox(height: 12),
          ],
          if (quotas.isEmpty && emptyLabel != null)
            Text(
              emptyLabel!,
              style: context.text.bodySmall?.copyWith(
                color: scheme.onSurfaceVariant,
              ),
            ),
          for (var i = 0; i < quotas.length; i++) ...[
            if (i > 0) const SizedBox(height: 14),
            _InspectorQuotaMeasure(quota: quotas[i], l10n: l10n),
          ],
        ],
      ),
    );
  }
}

class _InspectorCardSurface extends StatelessWidget {
  const _InspectorCardSurface({required this.child});
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final scheme = context.colors;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: scheme.surface,
        borderRadius: BorderRadius.circular(10),
        border: Border.all(
          color: scheme.outlineVariant.withValues(alpha: 0.45),
        ),
      ),
      child: Padding(padding: const EdgeInsets.all(16), child: child),
    );
  }
}

class _QuotaProgressBar extends StatelessWidget {
  const _QuotaProgressBar({
    required this.fraction,
    required this.height,
    required this.low,
    required this.backgroundColor,
  });

  final double fraction;
  final double height;
  final bool low;
  final Color backgroundColor;

  @override
  Widget build(BuildContext context) {
    final semantic = context.statusColors;
    return ClipRRect(
      borderRadius: BorderRadius.circular(height),
      child: LinearProgressIndicator(
        value: fraction.clamp(0.0, 1.0),
        minHeight: height,
        color: low ? semantic.warning : semantic.success,
        backgroundColor: backgroundColor,
      ),
    );
  }
}

class _InspectorQuotaMeasure extends StatelessWidget {
  const _InspectorQuotaMeasure({required this.quota, required this.l10n});

  final AccountQuotaPresentation quota;
  final AppLocalizations l10n;

  @override
  Widget build(BuildContext context) {
    final scheme = context.colors;
    final semantic = context.statusColors;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: [
        Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 8,
          runSpacing: 2,
          children: [
            Text(
              quota.label,
              style: context.text.bodySmall?.copyWith(
                fontSize: 13,
                fontWeight: FontWeight.w500,
                color: scheme.onSurface,
              ),
            ),
            Text(
              '${l10n.accountsRemaining} ${quota.remaining}',
              style: context.text.bodyMedium?.copyWith(
                fontSize: 15,
                fontWeight: FontWeight.w600,
                color: quota.low ? semantic.warning : scheme.onSurface,
                fontFeatures: const [FontFeature.tabularFigures()],
              ),
            ),
          ],
        ),
        if (quota.remainingFraction != null) ...[
          const SizedBox(height: 8),
          _QuotaProgressBar(
            fraction: quota.remainingFraction!,
            height: 5,
            low: quota.low,
            backgroundColor: scheme.surfaceContainer,
          ),
        ],
        if (quota.resetLabel != null) ...[
          const SizedBox(height: 8),
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(
                Icons.schedule_outlined,
                size: 13.5,
                color: scheme.onSurfaceVariant,
              ),
              const SizedBox(width: 5),
              Flexible(
                child: Text(
                  l10n.settingsUsageReset(quota.resetLabel!),
                  style: context.text.bodySmall?.copyWith(
                    fontSize: 12,
                    color: scheme.onSurfaceVariant,
                    fontFeatures: const [FontFeature.tabularFigures()],
                  ),
                ),
              ),
            ],
          ),
        ],
        if (quota.low) ...[
          const SizedBox(height: 3),
          Text(
            l10n.accountsLowQuota,
            style: context.text.bodySmall?.copyWith(
              fontSize: 12,
              color: semantic.warning,
            ),
          ),
        ],
      ],
    );
  }
}
