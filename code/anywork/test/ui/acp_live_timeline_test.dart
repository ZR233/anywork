import 'package:anywork/src/features/conversation/acp/state/acp_live_timeline.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_timeline_row.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  final run = AcpRunIdView(instance: BigInt.one, sequence: BigInt.one);
  final first = _group('first');
  const reply = AcpTimelineMessageRow(
    AcpTimelineAssistantMessage(id: 'reply', blocks: []),
  );
  final second = _group('second');
  late AcpWorkSegments segments;

  setUp(() => segments = AcpWorkSegments());

  AcpTimelineSplit frame(
    int? millis,
    List<AcpTimelineRow> rows, {
    int generation = 1,
    AcpLivePhase phase = AcpLivePhase.generating,
  }) => segments.resolve(
    generation: generation,
    run: phase == AcpLivePhase.sealed ? null : run,
    rows: rows,
    phase: phase,
    observedAt: millis,
  );

  test('每个工作段单独计时，重复刷新、交互让位和流式回答不会重启工作段', () {
    frame(100, []);
    expect(frame(200, [first]).live, same(first));
    final paused = frame(500, [first], phase: AcpLivePhase.yielding);
    expect(paused.barVisible, isFalse);
    expect(paused.history, [first]);
    expect(paused.live, isNull);
    expect(segments.timingOf(first.id).finishedAtMillis, isNull);
    expect(frame(800, [first]).live, same(first));
    final response = frame(2300, [first, reply]);
    expect(response.live, same(reply));
    expect(response.history, [first]);
    final timing = segments.timingOf(first.id);
    expect(timing.finishedAtMillis! - timing.startedAtMillis!, 1800);
    expect(segments.timingOf(first.id).finishedAtMillis, 2300);

    final rows = [first, reply, second];
    expect(frame(3100, rows).live, same(second));
    final end = frame(5800, rows, phase: AcpLivePhase.sealed);
    expect(end.history, rows);
    expect(end.live, isNull);
    expect(segments.timingOf(second.id).startedAtMillis, 3100);
    expect(segments.timingOf(second.id).finishedAtMillis, 5800);
    expect(segments.timingOf(first.id).finishedAtMillis, 2300);
    expect(frame(6000, rows).live, isNull);
  });

  test('暂时失去观察不封死当前工作，恢复后不补猜缺失耗时', () {
    frame(0, []);
    frame(400, [first]);
    final lost = frame(null, [first]);
    expect(lost.barVisible, isFalse);
    expect(lost.history, [first]);
    expect(frame(1400, [first]).live, same(first));
    final prompt = frame(1600, [first, reply], phase: AcpLivePhase.yielding);
    expect(prompt.live, isNull);
    expect(prompt.history, [first, reply]);
    expect(segments.timingOf(first.id).startedAtMillis, isNull);
    expect(frame(1700, [first, reply]).live, same(reply));
  });

  test('首帧已在工作、观察缺口和倒序时钟不构造时长；切换会话丢弃旧计时', () {
    frame(400, [first]);
    frame(2000, [first, reply]);
    expect(segments.timingOf(first.id).startedAtMillis, isNull);
    frame(2300, [first, reply, second]);
    frame(null, [first, reply, second], phase: AcpLivePhase.sealed);
    expect(segments.timingOf(second.id).startedAtMillis, isNull);
    frame(3000, [], generation: 2);
    frame(4000, [second], generation: 2);
    frame(3900, [second], phase: AcpLivePhase.sealed, generation: 2);
    expect(segments.timingOf(second.id).startedAtMillis, isNull);
    frame(4000, [], generation: 3);
    frame(4100, [first], generation: 3);
    frame(6400, [first], phase: AcpLivePhase.sealed, generation: 3);
    expect(segments.timingOf(first.id).finishedAtMillis, 6400);
    frame(6500, [first], phase: AcpLivePhase.sealed, generation: 4);
    expect(segments.timingOf(first.id).finishedAtMillis, isNull);
  });
}

AcpTimelineProcessRow _group(String id) => AcpTimelineProcessRow(
  id: id,
  items: [
    AcpTimelineThoughtItem(id: '$id:thought', summary: '核对', blocks: const []),
  ],
);
