import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/observations.dart'
    show ObservationProtocolMismatch;
import 'package:test/test.dart';

void main() {
  const exportId = 'example.state.v1';

  test('resource identity preserves field boundaries and exact strings', () {
    expect(
      encodeObservationResourceKey(exportId, [' a:"雪" ', r'b\c']),
      r'["example.state.v1"," a:\"雪\" ","b\\c"]',
    );
    final requested = encodeObservationResourceKey(exportId, ['a:b', 'c']);
    final received = encodeObservationResourceKey(exportId, ['a', 'b:c']);
    expect(requested, isNot(received));
  });

  test(
    'unit identity cannot collide with another export or a keyed identity',
    () {
      final unit = encodeObservationResourceKey(exportId);
      expect(unit, '["example.state.v1"]');
      expect(unit, isNot(encodeObservationResourceKey('$exportId:agent')));
      expect(unit, isNot(encodeObservationResourceKey(exportId, ['agent'])));
      expect(
        encodeObservationResourceKey(exportId, ['agent']),
        isNot(encodeObservationResourceKey('$exportId:agent')),
      );
    },
  );

  test('zero and ordinary revisions are converted exactly', () {
    expect(exactObservationRevision(exportId, BigInt.zero), 0);
    expect(
      exactObservationRevision(exportId, BigInt.from(123456789)),
      123456789,
    );
  });

  test('negative and unrepresentable revisions report a protocol mismatch', () {
    for (final revision in [-BigInt.one, (BigInt.one << 64) - BigInt.one]) {
      expect(
        () => exactObservationRevision(exportId, revision),
        throwsA(
          isA<ObservationProtocolMismatch>().having(
            (error) => error.exportId,
            'exportId',
            exportId,
          ),
        ),
      );
    }
  });
}
