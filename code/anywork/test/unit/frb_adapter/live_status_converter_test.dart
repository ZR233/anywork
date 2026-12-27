import 'package:anywork/src/infrastructure/frb/studio_api.dart' as adapter;
import 'package:anywork/src/rust/api/studio/types/presentation.dart' as frb;
import 'package:anywork_client/models.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('converts the provider-wait start independently of group start', () {
    final snapshot = adapter.liveStatusFromFrb(
      frb.BridgeLiveStatusSnapshot(
        revision: BigInt.one,
        phase: frb.BridgeLiveStatusPhase.working(
          items: const [],
          waitingForEvent: false,
          reasoningPreview: '本组最新摘要',
          startedAtMs: 10_000,
          waitingApiStartedAtMs: 25_000,
        ),
      ),
    );

    expect(
      snapshot.phase,
      isA<LiveStatusWorking>()
          .having((phase) => phase.startedAtMs, 'work-group start', 10_000)
          .having(
            (phase) => phase.waitingApiStartedAtMs,
            'current request wait start',
            25_000,
          )
          .having(
            (phase) => phase.reasoningPreview,
            'retained group summary',
            '本组最新摘要',
          ),
    );
  });
}
