import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../l10n/studio_l10n.dart';

String formatStatisticsMillis(double millis) {
  if (millis < 1_000) return '${millis.round()} ms';
  return '${(millis / 1_000).toStringAsFixed(1)} s';
}

/// 平均首字只在真正测得首字的样本上求平均，并同时给出独立样本数。
String formatStatisticsAverageTtft(
  BuildContext context,
  double? averageMillis,
  int sampleCount,
) {
  if (averageMillis == null || sampleCount == 0) {
    return context.l10n.statisticsMetricNotCollected;
  }
  return '${formatStatisticsMillis(averageMillis)} · '
      '${context.l10n.statisticsTtftSampleCount(sampleCount)}';
}

String formatStatisticsSampleMillis(BuildContext context, int? millis) {
  return millis == null
      ? context.l10n.statisticsMetricNotCollected
      : formatStatisticsMillis(millis.toDouble());
}

/// Speed with its evidence marker; an estimated rate reads as `≈`.
String formatStatisticsSampleSpeed(
  BuildContext context,
  double? tokensPerSecond, {
  StatisticsEvidence evidence = StatisticsEvidence.unknown,
}) {
  return tokensPerSecond == null
      ? context.l10n.statisticsMetricNotCollected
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
    null => context.l10n.usageUnknown,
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

String statisticsIdentityLabel(BuildContext context, String value) {
  return value.isEmpty ? context.l10n.statisticsMetricNotCollected : value;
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
  StatisticsSample sample,
) {
  final status = switch (sample.modelMatchState) {
    StatisticsModelMatchState.matched => context.l10n.statisticsModelMatched,
    StatisticsModelMatchState.mismatched =>
      context.l10n.statisticsModelMismatched,
    StatisticsModelMatchState.unreported =>
      context.l10n.statisticsModelUnreported,
    StatisticsModelMatchState.legacyUnknown when sample.reportedModel == null =>
      context.l10n.statisticsModelLegacyUnknown,
    StatisticsModelMatchState.legacyUnknown => null,
  };
  final accountName = statisticsIdentityLabel(
    context,
    sample.accountDisplayName,
  );
  final instanceId = statisticsIdentityLabel(context, sample.accountId);
  final account = sample.accountDisplayName == sample.accountId
      ? accountName
      : '$accountName · $instanceId';
  final unavailable = context.l10n.statisticsModelUnavailable;
  return [
    account,
    '${context.l10n.statisticsConfiguredModel}: ${sample.modelId == null ? unavailable : statisticsIdentityLabel(context, sample.modelId!)}',
    '${context.l10n.statisticsSentModel}: ${sample.sentModel == null ? unavailable : statisticsIdentityLabel(context, sample.sentModel!)}',
    '${context.l10n.statisticsReportedModel}: ${sample.reportedModel == null ? unavailable : statisticsIdentityLabel(context, sample.reportedModel!)}',
    ?status,
  ].join('\n');
}

String formatStatisticsPerformanceIdentity(
  BuildContext context,
  String accountDisplayName,
  String accountId,
  String modelId,
) {
  return [
    statisticsIdentityLabel(context, accountDisplayName),
    statisticsIdentityLabel(context, accountId),
    statisticsIdentityLabel(context, modelId),
  ].join(' · ');
}

String formatStatisticsCompletedAt(BuildContext context, DateTime value) {
  final local = MaterialLocalizations.of(context);
  return '${local.formatShortDate(value)} ${TimeOfDay.fromDateTime(value).format(context)}';
}
