import 'package:anywork_client/statistics.dart';
import 'package:test/test.dart';

void main() {
  const historyRow = {
    'threadId': 'thread',
    'callId': 'call',
    'purpose': null,
    'firstOutputSource': 'unobserved',
    'usageStatus': 'partial',
    'ttftAvailability': 'notCollected',
    'throughputAvailability': 'available',
    'completedAt': 1700000000,
    'accountId': 'agy',
    'accountDisplayName': 'Antigravity',
    'modelMatchState': 'legacyUnknown',
    'completionTokens': 375,
    'totalResponseMillis': 7739,
  };

  test('AGY evidence survives global history with an unreported model', () {
    final sample = StatisticsSample.fromJson({
      ...historyRow,
      'source': 'agYLog',
      'evidence': 'measured',
      'unit': 'acpPrompt',
      'callCount': 1,
    });
    expect(sample.reportedModel, isNull);
    expect(sample.source, StatisticsSource.agYLog);
    expect(sample.evidence, StatisticsEvidence.measured);
    expect(sample.unit, ObservationUnit.acpPrompt);
    expect(sample.callCount, 1);
    expect(StatisticsSample.fromJson(sample.toJson()), sample);
  });

  test('old wire without observation fields preserves unknowns', () {
    final sample = StatisticsSample.fromJson({
      ...historyRow,
      'purpose': 'acpTextEstimate',
      'modelMatchState': 'matched',
    });
    expect(sample.source, StatisticsSource.legacyUnknown);
    expect(sample.evidence, StatisticsEvidence.unknown);
    expect(sample.unit, isNull);
    expect(sample.callCount, isNull);
  });
}
