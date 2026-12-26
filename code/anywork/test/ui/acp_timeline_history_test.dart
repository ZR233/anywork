import 'package:anywork/src/features/conversation/timeline/tools/tool_item_view.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_timeline_connector.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_content_view.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_activity_row.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../../anywork_client/test/support/acp_business_port.dart';
import '../support/pump_client_future.dart';
import 'acp_components_support.dart';

const _initialized = AcpEventFrameView(
  AcpInitializedEventView(
    AcpAgentCapabilitiesView(
      image: false,
      audio: false,
      embeddedContext: false,
      loadSession: true,
      listSessions: false,
      resumeSession: false,
    ),
  ),
);
const _settled = AcpSettledFrameView(AcpSuccessView<void>(null));
final _ready = AcpEventFrameView(
  AcpReadyEventView(AcpNewSessionResponseView(sessionId: acpRemoteFixture)),
);

void _push(ControlledAcpObservation source, AcpSessionFrameView frame) {
  final pending = source.read;
  if (pending != null && !pending.isCompleted) {
    pending.complete(frame);
  } else {
    source.frames.add(frame);
  }
}

AcpEventFrameView _page(Iterable<AcpEntryChangeView> changes) =>
    AcpEventFrameView(AcpEntryPageEventView(changes));

Iterable<AcpEntryChangeView> _turns(int from, int to) sync* {
  for (var turn = from; turn < to; turn++) {
    yield acpTextEntry(turn * 2, '问题 $turn', kind: AcpEntryKindView.user);
    yield acpTextEntry(turn * 2 + 1, '回答 $turn');
  }
}

AcpToolEntryChangeView _tool(String title) => AcpToolEntryChangeView(
  index: 0,
  call: AcpToolCallView(
    toolCallId: AcpToolCallId(title),
    title: title,
    kind: AcpToolKindView.execute,
    status: AcpToolCallStatusView.completed,
  ),
);

List<String> _rowIds(WidgetTester tester) => tester
    .widget<AcpConversationContentView>(find.byType(AcpConversationContentView))
    .rows
    .map((row) => row.id)
    .toList();

Future<AcpConversationSession> _open(
  WidgetTester tester,
  AcpComponentHarness harness,
  ControlledAcpObservation source,
  AcpSessionTargetView target,
  AcpOpenIntentView intent,
) {
  harness.port.sources.add(source);
  return pumpClientFuture(
    tester,
    harness.client.acpSessions.openConversation(
      OpenAcpSessionRequestView(
        accountId: 'account',
        expectedConnectionRevision: BigInt.one,
        workspaceId: 'workspace',
        threadId: target.threadId,
        intent: intent,
      ),
    ),
    'ACP ${target.threadId} Accepted',
  );
}

void main() {
  for (final input in ['拖动', '滚轮']) {
    testWidgets('ACP $input 向上翻页时加载旧消息并保留阅读位置', (tester) async {
      final harness = await AcpComponentHarness.create(
        entries: _turns(0, 22).toList(),
      );
      addTearDown(() => harness.close(tester));
      await tester.pumpWidget(
        harness.scope(const AcpTimelineConnector(threadId: 'thread')),
      );
      await tester.pumpAndSettle();

      final content = find.byType(AcpConversationContentView);
      expect(harness.owner.state.content, hasLength(44));
      final initialIds = _rowIds(tester);
      expect(initialIds, isNot(contains('thread:0')));
      expect(find.text('回答 21'), findsOneWidget);
      final callsBeforeScroll = harness.port.calls.toList();

      final scrollable = find
          .descendant(of: content, matching: find.byType(Scrollable))
          .first;
      final position = tester.state<ScrollableState>(scrollable).position;
      // Position the test near the old edge. Only the real upward-reading
      // gesture should request the next page.
      position.jumpTo(position.maxScrollExtent);
      await tester.pumpAndSettle();
      // The lazy list first estimates the extent from the visible messages.
      // Align the actual oldest row once its variable height is known.
      await tester.ensureVisible(find.byKey(ValueKey(initialIds.first)));
      await tester.pumpAndSettle();
      expect(_rowIds(tester), initialIds);
      expect(position.extentAfter, 0);
      final initialExtent = position.maxScrollExtent;
      final viewport = tester.getRect(scrollable);
      final anchor = initialIds
          .map((id) => find.byKey(ValueKey(id)))
          .firstWhere(
            (candidate) =>
                candidate.evaluate().isNotEmpty &&
                viewport.deflate(70).contains(tester.getCenter(candidate)),
          );
      final beforeY = tester.getTopLeft(anchor).dy;
      final beforeScroll = position.pixels;
      if (input == '拖动') {
        await tester.dragFrom(viewport.center, const Offset(0, 36));
      } else {
        await tester.sendEventToBinding(
          PointerScrollEvent(
            position: viewport.center,
            scrollDelta: const Offset(0, -36),
          ),
        );
      }
      await tester.pumpAndSettle();

      final expandedIds = _rowIds(tester);
      expect(expandedIds, contains('thread:0'));
      expect(
        expandedIds.skip(expandedIds.length - initialIds.length),
        initialIds,
      );
      expect(position.maxScrollExtent, greaterThan(initialExtent));
      expect(position.pixels - beforeScroll, inInclusiveRange(0, 36));
      expect(
        tester.getTopLeft(anchor).dy - beforeY,
        closeTo(position.pixels - beforeScroll, 1),
      );
      expect(harness.port.calls, callsBeforeScroll);

      await tester.sendEventToBinding(
        PointerScrollEvent(
          position: viewport.center,
          scrollDelta: Offset(0, -position.maxScrollExtent),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('问题 0').hitTestable(), findsOneWidget);
    });
  }

  testWidgets('Settled 先到时，Load 回放仍保留近端页和用户打开的历史边界', (tester) async {
    final harness = await AcpComponentHarness.create(threadId: 'seed');
    addTearDown(() => harness.close(tester));
    final target = AcpSessionTargetView(
      sessionId: 'replay-session',
      agentId: 'replay-agent',
      threadId: 'thread',
      instance: BigInt.from(20),
    );
    final source = ControlledAcpObservation([
      AcpAcceptedFrameView(target: target, hasObservation: true),
      _initialized,
      _settled,
    ]);
    final owner = await _open(
      tester,
      harness,
      source,
      target,
      const AcpLoadIntentView(acpRemoteFixture),
    );
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    expect(owner.state.openPending, isFalse);
    expect(owner.state.ready, isFalse);

    Future<void> replay(int from, int to) async {
      _push(source, _page(_turns(from, to)));
      await pumpClientUntil(
        tester,
        () => owner.state.content.length == to * 2,
        'Load replay through turn $to',
      );
      await tester.pumpAndSettle();
    }

    await replay(0, 20);
    expect(_rowIds(tester), hasLength(30));
    expect(_rowIds(tester).first, 'thread:10');
    await replay(20, 40);
    expect(owner.state.ready, isFalse);
    expect(_rowIds(tester), hasLength(30));
    expect(_rowIds(tester).first, 'thread:50');
    expect(find.text('回答 39'), findsOneWidget);

    final scrollable = find
        .descendant(
          of: find.byType(AcpConversationContentView),
          matching: find.byType(Scrollable),
        )
        .first;
    final position = tester.state<ScrollableState>(scrollable).position;
    position.jumpTo(position.maxScrollExtent);
    await tester.pumpAndSettle();
    await tester.drag(scrollable, const Offset(0, 36));
    await tester.pumpAndSettle();
    final readingBoundary = _rowIds(tester).first;
    expect(readingBoundary, 'thread:20');

    await replay(40, 45);
    expect(_rowIds(tester).first, readingBoundary);
    _push(source, _ready);
    await pumpClientUntil(tester, () => owner.state.ready, 'Load Ready');
    await tester.pumpAndSettle();
    expect(_rowIds(tester).first, readingBoundary);
    expect(_rowIds(tester).last, 'thread:89');
    _push(source, _page(_turns(45, 46)));
    await pumpClientUntil(
      tester,
      () => owner.state.content.length == 92,
      'ACP live updates after replay',
    );
    await tester.pumpAndSettle();
    expect(_rowIds(tester).first, readingBoundary);
    expect(_rowIds(tester).last, 'thread:91');
  });

  testWidgets('同一助手条目按 Rust 的正文和思考分段显示', (tester) async {
    final harness = await AcpComponentHarness.create(
      entries: [
        acpTextEntry(0, '正文前段'),
        acpTextEntry(0, '思考片段', part: 1, kind: AcpEntryKindView.thought),
        acpTextEntry(0, '正文后段', part: 2),
      ],
    );
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(const AcpTimelineConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    final rows = _rowIds(tester);
    expect(rows, hasLength(3));
    expect(rows.first, 'thread:0');
    expect(rows.last, 'thread:0:2');
    expect(find.text('正文前段'), findsOneWidget);
    expect(find.text('正文后段'), findsOneWidget);
    await tester.tap(find.byType(TimelineActivityRow).first);
    await tester.pumpAndSettle();
    expect(find.text('思考片段'), findsWidgets);
    harness.entry(acpTextEntry(0, '继续', part: 2));
    harness.entry(acpTextEntry(0, '继续', part: 2));
    await tester.pumpAndSettle();
    expect(_rowIds(tester), rows);
    expect(find.text('正文后段继续继续'), findsOneWidget);
    expect(harness.owner.state.content, hasLength(1));
  });

  testWidgets('ACP 过程组在同实例重新观察时保留展开，冷替换从折叠开始', (tester) async {
    final harness = await AcpComponentHarness.create(entries: [_tool('原工具')]);
    final visible = ValueNotifier(true);
    addTearDown(visible.dispose);
    addTearDown(() => harness.close(tester));
    await tester.pumpWidget(
      harness.scope(
        ValueListenableBuilder(
          valueListenable: visible,
          builder: (_, show, _) => show
              ? const AcpTimelineConnector(threadId: 'thread')
              : const SizedBox.shrink(),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final originalId = _rowIds(tester).single;
    final header = find.byType(TimelineActivityRow);
    final tool = find.byType(TimelineToolItemView);
    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(tool, findsOneWidget);

    Future<void> disconnect(
      ControlledAcpObservation source,
      AcpConversationSession owner,
    ) async {
      source.requestClose();
      await pumpClientUntil(
        tester,
        () => owner.state.observationEnded,
        'ACP observation ended',
      );
    }

    await disconnect(harness.source, harness.owner);
    final target = harness.owner.state.target!;
    final reattached = ControlledAcpObservation([
      AcpAcceptedFrameView(target: target, hasObservation: true),
      _page([_tool('原工具')]),
    ]);
    final owner = await _open(
      tester,
      harness,
      reattached,
      target,
      const AcpRecoverIntentView(acpRemoteFixture),
    );
    await tester.pumpAndSettle();
    expect(owner.state.content, same(harness.owner.state.content));
    expect(_rowIds(tester), [originalId]);
    expect(tool, findsOneWidget);
    _push(reattached, _ready);
    await pumpClientUntil(tester, () => owner.state.ready, 'reattached Ready');
    expect(owner.state.content, same(harness.owner.state.content));
    _push(reattached, _settled);
    await pumpClientUntil(
      tester,
      () => !owner.state.openPending,
      'reattached Settled',
    );
    expect(owner.state.content, isNot(same(harness.owner.state.content)));
    expect(owner.state.content, hasLength(1));
    await tester.pumpAndSettle();
    visible.value = false;
    await tester.pumpAndSettle();
    visible.value = true;
    await tester.pumpAndSettle();
    expect(_rowIds(tester), [originalId]);
    expect(tool, findsOneWidget);

    await disconnect(reattached, owner);
    final replacementTarget = AcpSessionTargetView(
      sessionId: target.sessionId,
      agentId: target.agentId,
      threadId: target.threadId,
      instance: target.instance + BigInt.one,
    );
    final replacement = ControlledAcpObservation([
      AcpAcceptedFrameView(target: replacementTarget, hasObservation: true),
      _initialized,
      _settled,
      _page([_tool('新工具')]),
    ]);
    final replacementOwner = await _open(
      tester,
      harness,
      replacement,
      replacementTarget,
      const AcpRecoverIntentView(acpRemoteFixture),
    );
    await tester.pumpAndSettle();
    expect(_rowIds(tester), [originalId]);
    expect(tool, findsOneWidget);

    _push(replacement, _ready);
    await pumpClientUntil(
      tester,
      () => replacementOwner.state.ready,
      'cold replacement Ready',
    );
    await tester.pumpAndSettle();
    expect(_rowIds(tester).single, isNot(originalId));
    expect(header, findsOneWidget);
    expect(tool, findsNothing);
    await tester.tap(header);
    await tester.pumpAndSettle();
    expect(tester.widget<TimelineToolItemView>(tool).item.name, '新工具');
  });
}
