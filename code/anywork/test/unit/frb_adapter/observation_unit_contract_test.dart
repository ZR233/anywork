import 'package:anywork/src/infrastructure/frb/statistics/frb_agent_statistics_converters.dart';
import 'package:anywork/src/rust/api/studio/statistics/types/agent.dart' as frb;
import 'package:anywork_client/statistics.dart';
import 'package:flutter_test/flutter_test.dart';

/// Every bridge unit maps to its own domain unit; a new unit must never fall back to an
/// existing one.
void main() {
  test('every bridge observation unit maps to its own domain unit', () {
    expect(
      unitFromFrb(frb.BridgeStatisticsUnit.apiAttempt),
      ObservationUnit.apiAttempt,
    );
    expect(
      unitFromFrb(frb.BridgeStatisticsUnit.acpPrompt),
      ObservationUnit.acpPrompt,
    );
    expect(
      unitFromFrb(frb.BridgeStatisticsUnit.acpGeneration),
      ObservationUnit.acpGeneration,
    );
  });
}
