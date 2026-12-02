import 'package:anywork_client/statistics.dart';
import 'package:test/test.dart';

StatisticsSample _sample({
  required String? purpose,
  required String? modelId,
  StatisticsModelMatchState modelMatchState = StatisticsModelMatchState.matched,
}) => StatisticsSample(
  threadId: 'thread',
  callId: 'call',
  purpose: purpose,
  firstOutputSource: FirstOutputSource.unobserved,
  usageStatus: UsageReportStatus.reported,
  ttftAvailability: MetricAvailability.notCollected,
  throughputAvailability: MetricAvailability.notCollected,
  completedAt: DateTime.utc(2025),
  accountId: 'account',
  accountDisplayName: 'Account',
  modelId: modelId,
  sentModel: null,
  reportedModel: null,
  modelMatchState: modelMatchState,
  effort: null,
  completionTokens: null,
  ttftMillis: null,
  decodeMillis: null,
  totalResponseMillis: null,
  tokensPerSecond: null,
);

void main() {
  test('a legacy ACP text estimate is an estimated ACP prompt', () {
    final sample = _sample(
      purpose: 'acpTextEstimate',
      modelId: 'legacy-model',
      modelMatchState: StatisticsModelMatchState.legacyUnknown,
    );
    expect(sample.source, StatisticsSource.acpTextEstimate);
    expect(sample.unit, ObservationUnit.acpPrompt);
    expect(sample.evidence, StatisticsEvidence.estimated);
  });

  test('a row without a configured model keeps an unknown source', () {
    final sample = _sample(
      purpose: null,
      modelId: null,
      modelMatchState: StatisticsModelMatchState.legacyUnknown,
    );
    expect(sample.source, StatisticsSource.legacyUnknown);
    expect(sample.unit, ObservationUnit.apiAttempt);
    expect(sample.evidence, StatisticsEvidence.unknown);
  });

  test('a Native API attempt with a configured model is measured', () {
    for (final state in StatisticsModelMatchState.values) {
      if (state == StatisticsModelMatchState.legacyUnknown) continue;
      final sample = _sample(
        purpose: 'primary',
        modelId: 'model',
        modelMatchState: state,
      );
      expect(sample.source, StatisticsSource.nativeApi, reason: '$state');
      expect(sample.unit, ObservationUnit.apiAttempt, reason: '$state');
      expect(sample.evidence, StatisticsEvidence.measured, reason: '$state');
    }
  });
}
