import 'package:anywork_client/models.dart'
    show formatTokenCount, tokenCountUnknown;
import 'package:anywork_client/statistics.dart';

import '../l10n/app_localizations.dart';

typedef CounterDisplayParts = ({String value, String? meta});

String coverageReasonLabel(
  AppLocalizations l10n,
  CoverageReason reason,
) => switch (reason) {
  CoverageReason.providerUnreported => l10n.coverageReasonProviderUnreported,
  CoverageReason.notApplicable => l10n.coverageReasonNotApplicable,
  CoverageReason.nonTerminal => l10n.coverageReasonNonTerminal,
  CoverageReason.cancelledBeforeUsage =>
    l10n.coverageReasonCancelledBeforeUsage,
  CoverageReason.invalid => l10n.coverageReasonInvalid,
  CoverageReason.legacyUnknown => l10n.coverageReasonLegacyUnknown,
  CoverageReason.ledgerAdmissionGap => l10n.coverageReasonLedgerAdmissionGap,
  CoverageReason.overflow => l10n.coverageReasonOverflow,
};

String admissionGapReasonLabel(
  AppLocalizations l10n,
  AdmissionGapReason reason,
) => switch (reason) {
  AdmissionGapReason.queueFull => l10n.admissionGapQueueFull,
  AdmissionGapReason.queueBytes => l10n.admissionGapQueueBytes,
  AdmissionGapReason.writerClosed => l10n.admissionGapWriterClosed,
  AdmissionGapReason.unattributed => l10n.admissionGapUnattributed,
  AdmissionGapReason.invalid => l10n.admissionGapInvalid,
  AdmissionGapReason.conflict => l10n.admissionGapConflict,
  AdmissionGapReason.overflow => l10n.admissionGapOverflow,
  AdmissionGapReason.writerPanic => l10n.admissionGapWriterPanic,
  AdmissionGapReason.postLeaseRejected => l10n.admissionGapPostLeaseRejected,
};

String? admissionGapScopeLabel(
  AppLocalizations l10n,
  AdmissionGapScope scope,
) => switch (scope) {
  AdmissionGapScope.agent => null,
  AdmissionGapScope.session => l10n.admissionGapScopeSession,
  AdmissionGapScope.global => l10n.admissionGapScopeGlobal,
};

String admissionGapHeading(AppLocalizations l10n, AdmissionGapSummary gap) {
  final scope = admissionGapScopeLabel(l10n, gap.scope);
  return [
    l10n.contextAdmissionGap('${gap.count}'),
    ?scope,
    admissionGapReasonLabel(l10n, gap.reason),
  ].join(' · ');
}

String usageFieldLabel(AppLocalizations l10n, UsageField field) =>
    switch (field) {
      UsageField.input => l10n.statsFieldInput,
      UsageField.output => l10n.statsFieldOutput,
      UsageField.cacheRead => l10n.statsFieldCacheRead,
      UsageField.cacheWrite => l10n.statsFieldCacheWrite,
      UsageField.reasoning => l10n.statsFieldReasoning,
      UsageField.total => l10n.statsFieldTotal,
      UsageField.inferenceCount => l10n.statsFieldInferenceCount,
      UsageField.cachePair => l10n.statsFieldCachePair,
      UsageField.throughputPair => l10n.statsFieldThroughputPair,
    };

String observationOutcomeLabel(
  AppLocalizations l10n,
  ObservationOutcome outcome,
) => switch (outcome) {
  ObservationOutcome.succeeded => l10n.statsOutcomeSucceeded,
  ObservationOutcome.failed => l10n.statsOutcomeFailed,
  ObservationOutcome.cancelled => l10n.statsOutcomeCancelled,
  ObservationOutcome.unknown => l10n.statsOutcomeUnknown,
};

/// Formats a single [KnownCounter] into a clean primary [value] and optional
/// secondary coverage [meta] line (`n/m · reason`).
///
/// Never fabricates `0` for unknown values or saturates overflow. When a
/// counter is only affected by `ledgerAdmissionGap` and `covered == applicable`,
/// the ratio is omitted so `4/4` is not misread as including dropped calls.
CounterDisplayParts formatKnownCounterParts(
  AppLocalizations l10n,
  KnownCounter counter,
) {
  if (counter.overflow) {
    final reasons = _uniqueReasonLabels(l10n, [
      CoverageReason.overflow,
      ...counter.reasons,
    ]);
    final meta = [
      if (counter.applicable > 0)
        l10n.contextCoverageRatio(
          '${counter.covered}',
          '${counter.applicable}',
        ),
      ...reasons,
    ];
    return (
      value: tokenCountUnknown,
      meta: meta.isEmpty ? null : meta.join(' · '),
    );
  }
  if (counter.completeness == StatisticsCompleteness.complete) {
    return (value: formatTokenCount(counter.known), meta: null);
  }
  if (counter.isNotApplicable) {
    return (value: l10n.contextNotApplicable, meta: null);
  }
  final valueText = counter.isKnown
      ? formatTokenCount(counter.known)
      : tokenCountUnknown;
  final omitMisleadingRatio =
      counter.reasons.contains(CoverageReason.ledgerAdmissionGap) &&
      counter.covered == counter.applicable;
  final showRatio = counter.applicable > 0 && !omitMisleadingRatio;
  final reasonLabels = _uniqueReasonLabels(l10n, counter.reasons);
  final meta = [
    if (showRatio)
      l10n.contextCoverageRatio('${counter.covered}', '${counter.applicable}'),
    if (!showRatio && counter.applicable == 0 && reasonLabels.isEmpty)
      l10n.contextNoSamples,
    ...reasonLabels,
  ];
  return (value: valueText, meta: meta.isEmpty ? null : meta.join(' · '));
}

/// Formats [NativeCacheUsage] strictly from valid final `(input, cache_read)`
/// pairs into a primary hit rate [value] and optional secondary [meta] line.
/// Returns `null` when there is no cache sample or applicability to display.
CounterDisplayParts? formatNativeCacheUsageParts(
  AppLocalizations l10n,
  NativeCacheUsage? cache,
) {
  if (cache == null) return null;
  final hasEvidence =
      cache.sampleCount > 0 ||
      cache.applicableCount > 0 ||
      cache.incomplete ||
      cache.overflow ||
      cache.reasons.isNotEmpty;
  if (!hasEvidence) return null;
  final rate = cache.hitRate;
  final rateText = rate != null
      ? '${(rate * 100).round()}%'
      : tokenCountUnknown;
  final showRatio =
      cache.incomplete && cache.applicableCount > 0 ||
      (cache.applicableCount > 0 && cache.sampleCount < cache.applicableCount);
  final reasons = _uniqueReasonLabels(l10n, cache.reasons);
  final meta = [
    if (showRatio)
      l10n.contextCoverageRatio(
        '${cache.sampleCount}',
        '${cache.applicableCount}',
      ),
    ...reasons,
    if (reasons.isEmpty && cache.incomplete) l10n.contextPartial,
  ];
  return (value: rateText, meta: meta.isEmpty ? null : meta.join(' · '));
}

List<String> _uniqueReasonLabels(
  AppLocalizations l10n,
  List<CoverageReason> reasons,
) {
  final seen = <CoverageReason>{};
  return [
    for (final reason in reasons)
      if (seen.add(reason)) coverageReasonLabel(l10n, reason),
  ];
}
