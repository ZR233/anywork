import 'package:anywork_client/models.dart' show formatTokenThroughputValue;
import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/account_display_label.dart';

/// Structured value and unit pair so statistics typography never guesses units
/// by splitting arbitrary localized strings.
typedef StatisticsMetricParts = ({String value, String unit});

/// Lifted grouping surface over the page canvas, compatible with light and
/// dark Material 3 schemes without adding extra borders.
Color statisticsGroupSurface(ColorScheme scheme) =>
    scheme.brightness == Brightness.light
    ? Color.alphaBlend(
        Colors.white.withValues(alpha: 0.68),
        scheme.surfaceContainerLowest,
      )
    : scheme.surfaceContainerHigh;

/// Subtle inset surface for child breakdown rows and compact metadata footers.
Color statisticsSubtleSurface(ColorScheme scheme) =>
    scheme.brightness == Brightness.light
    ? Color.alphaBlend(
        scheme.surfaceContainerLow.withValues(alpha: 0.58),
        statisticsGroupSurface(scheme),
      )
    : scheme.surfaceContainer;

StatisticsMetricParts formatStatisticsMillisParts(double millis) {
  if (millis < 1_000) return (value: '${millis.round()}', unit: ' ms');
  return (value: (millis / 1_000).toStringAsFixed(1), unit: ' s');
}

String formatStatisticsMillis(double millis) {
  final parts = formatStatisticsMillisParts(millis);
  return '${parts.value}${parts.unit}';
}

StatisticsMetricParts formatStatisticsThroughputParts(
  BuildContext context,
  double? tokensPerSecond, {
  bool estimated = false,
}) {
  final raw = formatTokenThroughputValue(tokensPerSecond);
  if (raw == null) {
    return (value: context.l10n.statusThroughputUnavailable, unit: '');
  }
  final formatted = context.l10n.statusThroughputValue(raw);
  final marker = estimated ? '≈ ' : '';
  final index = formatted.indexOf(raw);
  if (index < 0) return (value: '$marker$formatted', unit: '');
  final prefix = formatted.substring(0, index);
  final suffix = formatted.substring(index + raw.length);
  return (value: '$marker$prefix$raw', unit: suffix);
}

/// 平均首字只在真正测得首字的样本上求平均，并同时给出独立样本数。
String formatStatisticsAverageTtft(
  BuildContext context,
  double? averageMillis,
  int sampleCount, {
  int? totalSampleCount,
}) {
  if (averageMillis == null || sampleCount == 0) {
    return '';
  }
  if (totalSampleCount != null &&
      !hasPartialStatisticsTtftCoverage(sampleCount, totalSampleCount)) {
    return formatStatisticsMillis(averageMillis);
  }
  return '${formatStatisticsMillis(averageMillis)} · '
      '${context.l10n.statisticsTtftSampleCount(sampleCount)}';
}

bool hasPartialStatisticsTtftCoverage(
  int ttftSampleCount,
  int totalSampleCount,
) => totalSampleCount <= 0 || ttftSampleCount < totalSampleCount;

String formatStatisticsSampleMillis(BuildContext context, int? millis) {
  return millis == null ? '' : formatStatisticsMillis(millis.toDouble());
}

/// Speed with its evidence marker; an estimated rate reads as `≈`.
String formatStatisticsSampleSpeed(
  BuildContext context,
  double? tokensPerSecond, {
  StatisticsEvidence evidence = StatisticsEvidence.unknown,
}) {
  return tokensPerSecond == null
      ? ''
      : context.tokenThroughputLabel(
          tokensPerSecond,
          estimated: evidence == StatisticsEvidence.estimated,
        );
}

/// Producer that observed the sample; the runtime classifies legacy rows.
String formatStatisticsSource(BuildContext context, StatisticsSource source) {
  return switch (source) {
    StatisticsSource.nativeApi => context.l10n.statisticsSourceNativeApi,
    StatisticsSource.acpProtocol => context.l10n.statisticsSourceAcpProtocol,
    StatisticsSource.acpTextEstimate => context.l10n.statisticsAcpTextEstimate,
    StatisticsSource.agYLog => context.l10n.statisticsSourceAgyLog,
    StatisticsSource.legacyUnknown => context.l10n.usageUnknown,
  };
}

/// Whether the sample was measured, estimated or its quality is unknown.
String formatStatisticsEvidence(
  BuildContext context,
  StatisticsEvidence evidence,
) {
  return switch (evidence) {
    StatisticsEvidence.measured => context.l10n.statisticsEvidenceMeasured,
    StatisticsEvidence.estimated => context.l10n.statisticsEvidenceEstimated,
    StatisticsEvidence.unknown => context.l10n.usageUnknown,
  };
}

/// What one terminal of the sample counts as.
String formatStatisticsUnit(
  BuildContext context,
  ObservationUnit? unit, {
  int? callCount,
}) {
  return switch (unit) {
    null => '',
    ObservationUnit.apiAttempt => context.l10n.statisticsUnitApiAttempt,
    ObservationUnit.acpPrompt =>
      callCount == null
          ? context.l10n.statisticsUnitAcpPrompt
          : context.l10n.statisticsUnitAcpPromptCalls(callCount),
    // One verified generation of a prompt; its own step count stays visible
    // when the archive verified it, and a prompt row keeps its own count.
    ObservationUnit.acpGeneration =>
      callCount == null
          ? context.l10n.statisticsUnitAcpGeneration
          : context.l10n.statisticsUnitAcpGenerationCalls(callCount),
  };
}

String formatStatisticsReasoningEffort(BuildContext context, String? effort) {
  return effort ?? context.l10n.statisticsReasoningEffortUnspecified;
}

String formatStatisticsRequestedServiceTier(
  BuildContext context,
  String? tier,
) {
  return switch (tier) {
    null => context.l10n.statisticsServiceTierUnrecorded,
    'standard' => context.l10n.statisticsServiceTierStandard,
    'notApplicable' => context.l10n.statisticsServiceTierNotApplicable,
    'tier:priority' => 'Fast',
    'tier:ultrafast' => 'Ultrafast',
    final String value when value.startsWith('tier:') => value.substring(5),
    final String value => value,
  };
}

String describeStatisticsModelIdentity(
  BuildContext context,
  StatisticsSample sample, {
  String? currentAccountName,
}) {
  final status = switch (sample.modelMatchState) {
    StatisticsModelMatchState.matched => context.l10n.statisticsModelMatched,
    StatisticsModelMatchState.mismatched =>
      context.l10n.statisticsModelMismatched,
    StatisticsModelMatchState.unreported =>
      context.l10n.statisticsModelUnreported,
    StatisticsModelMatchState.legacyUnknown => null,
  };
  final account = accountDisplayLabel(
    accountId: sample.accountId,
    currentName: currentAccountName,
    historicalName: sample.accountDisplayName,
  );
  final lines = <String>[
    ?account,
    if (sample.modelId?.trim() case final model? when model.isNotEmpty)
      '${context.l10n.statisticsConfiguredModel}: $model',
    if (sample.sentModel?.trim() case final sent? when sent.isNotEmpty)
      '${context.l10n.statisticsSentModel}: $sent',
    if (sample.reportedModel?.trim() case final reported?
        when reported.isNotEmpty)
      '${context.l10n.statisticsReportedModel}: $reported',
    ?status,
  ];
  return lines.join('\n');
}

String formatStatisticsPerformanceIdentity(
  BuildContext context,
  String accountDisplayName,
  String accountId,
  String modelId, {
  String? currentAccountName,
}) {
  final account = accountDisplayLabel(
    accountId: accountId,
    currentName: currentAccountName,
    historicalName: accountDisplayName,
  );
  final visibleAccount = account ?? context.l10n.accountUnavailable;
  return [visibleAccount, modelId].join(' · ');
}

String formatStatisticsCompletedAt(BuildContext context, DateTime value) {
  final local = MaterialLocalizations.of(context);
  return '${local.formatShortDate(value)} ${TimeOfDay.fromDateTime(value).format(context)}';
}
