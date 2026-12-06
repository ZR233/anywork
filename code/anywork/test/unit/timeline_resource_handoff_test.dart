import 'package:anywork/src/features/conversation/timeline/state/timeline_resource_handoff.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('call identity carries window state only within a live lease', () {
    final handoff = TimelineResourceHandoff();
    final live = timelineHandoffId('live-row', 'call');
    final archived = timelineHandoffId('history-row', 'call');
    expect(live, archived);
    const saved = (
      expanded: true,
      resourceId: 'resource',
      offset: 8192,
      scrollOffset: 41.0,
    );
    handoff.write(live, 'stdout', saved);
    handoff.write(live, 'stdout', (
      expanded: false,
      resourceId: null,
      offset: 0,
      scrollOffset: 0.0,
    ));
    expect(handoff.read(archived, 'stdout'), saved);
    handoff.retire();
    expect(handoff.read(archived, 'stdout'), isNull);
    handoff.write(archived, 'stdout', saved);
    expect(handoff.read(archived, 'stdout'), isNull);
    expect(TimelineResourceHandoff().read(archived, 'stdout'), isNull);
  });
}
