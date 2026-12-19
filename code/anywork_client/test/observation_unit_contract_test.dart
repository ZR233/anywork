import 'package:anywork_client/statistics.dart';
import 'package:test/test.dart';

/// Contract of the observation unit: a verified ACP generation is its own unit and keeps its
/// own wire label; it never collapses into a prompt.
void main() {
  test('acpGeneration keeps its own identity and wire label', () {
    expect(ObservationUnit.acpGeneration.name, 'acpGeneration');
    expect(
      ObservationUnit.values.byName('acpGeneration'),
      ObservationUnit.acpGeneration,
    );
    expect(ObservationUnit.acpGeneration, isNot(ObservationUnit.acpPrompt));
  });

  test('a history row decodes an acpGeneration observation', () {
    final sample = StatisticsSample.fromJson(<String, Object?>{
      'threadId': 'thread-1',
      'callId': 'acp:generation-1:0',
      'purpose': 'primary',
      'source': 'agYLog',
      'evidence': 'measured',
      'unit': 'acpGeneration',
      'firstOutputSource': 'incremental',
      'usageStatus': 'reported',
      'ttftAvailability': 'available',
      'throughputAvailability': 'available',
      'completedAt': 1700000000,
      'accountId': 'agy-account',
      'accountDisplayName': 'Agy',
      'modelId': 'gemini',
      'sentModel': null,
      'reportedModel': 'gemini',
      'modelMatchState': 'matched',
      'effort': null,
      'completionTokens': 120,
      'ttftMillis': null,
      'decodeMillis': null,
      'totalResponseMillis': 1000,
      'tokensPerSecond': 120.0,
    });
    expect(sample.unit, ObservationUnit.acpGeneration);
    expect(sample.toJson()['unit'], 'acpGeneration');
  });
}
