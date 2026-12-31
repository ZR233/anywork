import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/timeline/timeline_views.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_resting_cat.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/work_group_member_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_chrome.dart';
import 'package:anywork_client/models.dart' as feed;
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

TimelineActivityRow _workingHeader(WidgetTester tester) =>
    tester.widget<TimelineActivityRow>(
      find.descendant(
        of: find.byKey(const ValueKey('live-work-header:thread-1')),
        matching: find.byType(TimelineActivityRow),
      ),
    );

Widget _host(
  LiveStatusState state, {
  bool reducedMotion = false,
  bool expanded = true,
  DateTime Function()? now,
  Widget Function(String, String)? bodyBuilder,
}) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('zh'),
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  builder: (context, child) => MediaQuery(
    data: MediaQuery.of(context).copyWith(disableAnimations: reducedMotion),
    child: child!,
  ),
  home: Scaffold(
    body: Center(
      child: SizedBox(
        width: 760,
        child: LiveStatusSurfaceView(
          state: state,
          liveWorkInitiallyExpanded: expanded,
          now: now,
          bodyBuilder: bodyBuilder,
        ),
      ),
    ),
  ),
);

LiveStatusState _project(
  feed.LiveStatusPhase phase, {
  String threadId = 'thread-1',
  feed.ThreadStorageStateView? storageState,
  feed.ThreadActivityView? activity,
  feed.PendingInteraction? interaction,
}) => LiveStatusMachine.project(
  threadId,
  feed.LiveStatusSnapshot(revision: 1, phase: phase),
  receivedAt: DateTime.utc(2026),
  storageState: storageState,
  activity: activity,
  interaction: interaction,
).state;

void main() {
  testWidgets(
    'running Program and Process fold into Working card and hide outside Working',
    (tester) async {
      const program = feed.ThreadActivityToolEntry(
        callId: 'run-code-call',
        taskId: 'program-a',
        name: 'run_code',
        summary: 'chromium --version',
        arguments: feed.ThreadActivityArgumentsKind.opaque,
        state: feed.ThreadActivityToolState.running,
        kind: feed.ThreadActivityTaskKind.program,
        originTurnId: 'turn-a',
        wakeIntervalMs: -1,
      );
      const process = feed.ThreadActivityToolEntry(
        callId: 'exec-call',
        taskId: 'pid-a',
        name: 'exec',
        summary: 'chromium --version',
        arguments: feed.ThreadActivityArgumentsKind.commandLine,
        state: feed.ThreadActivityToolState.running,
        kind: feed.ThreadActivityTaskKind.process,
        originProgramId: 'program-a',
        originTurnId: 'turn-a',
        domain: 'workspace',
        outputPreview: 'Chromium 135',
      );
      final activeActivity = feed.ThreadActivityView(
        threadId: 'thread-1',
        identity: 'thread-1',
        revision: 1,
        turnId: 'turn-a',
        kind: feed.ThreadActivityKind.thinking,
        summary: '',
        tools: feed.ThreadActivityTools(
          count: 2,
          active: const [program, process],
        ),
      );

      // In Working: folded into a single LiveStatusWorking card (zero second stacked card).
      await tester.pumpWidget(
        _host(
          _project(
            feed.LiveStatusWorking(items: const [], startedAtMs: 100000),
            activity: activeActivity,
          ),
          reducedMotion: true,
          expanded: true,
        ),
      );
      expect(
        find.byKey(const ValueKey('conversation-activity')),
        findsOneWidget,
      );
      expect(find.text('等待中'), findsNothing);
      expect(find.text('空闲'), findsNothing);
      expect(find.text('思考中'), findsOneWidget);
      expect(find.byType(WorkGroupMemberView), findsNWidgets(2));
      expect(find.textContaining('chromium --version'), findsWidgets);

      // In Streaming: detached processes are hidden (not rendered below).
      await tester.pumpWidget(
        _host(
          _project(
            const feed.LiveStatusStreamingText(
              attemptId: 'att-1',
              itemId: 'reply-1',
              text: 'Streaming output',
            ),
            activity: activeActivity,
          ),
        ),
      );
      expect(find.byType(WorkGroupMemberView), findsNothing);
      expect(find.textContaining('chromium --version'), findsNothing);
      expect(find.text('正在输出'), findsOneWidget);

      // In Idle with detached process still active: status bar stays hidden.
      await tester.pumpWidget(
        _host(
          _project(
            const feed.LiveStatusIdle(),
            activity: feed.ThreadActivityView(
              threadId: 'thread-1',
              identity: 'thread-1',
              revision: 2,
              turnId: null,
              kind: feed.ThreadActivityKind.idle,
              summary: '',
              tools: feed.ThreadActivityTools(
                count: 1,
                active: const [process],
              ),
            ),
          ),
        ),
      );
      expect(find.byKey(const ValueKey('conversation-activity')), findsNothing);
      expect(find.text('空闲'), findsNothing);
      expect(find.textContaining('chromium --version'), findsNothing);

      // Next Working turn automatically brings the still-running process back into Working.
      await tester.pumpWidget(
        _host(
          _project(
            feed.LiveStatusWorking(items: const [], startedAtMs: 200000),
            activity: feed.ThreadActivityView(
              threadId: 'thread-1',
              identity: 'thread-1',
              revision: 3,
              turnId: 'turn-b',
              kind: feed.ThreadActivityKind.thinking,
              summary: '',
              tools: feed.ThreadActivityTools(
                count: 1,
                active: const [process],
              ),
            ),
          ),
          reducedMotion: true,
          expanded: true,
        ),
      );
      expect(find.byType(WorkGroupMemberView), findsOneWidget);
      expect(find.textContaining('chromium --version'), findsWidgets);
    },
  );

  testWidgets('streaming owns one header, clock, and growing response body', (
    tester,
  ) async {
    LiveStatusState streaming(String text, {bool steering = false}) => _project(
      feed.LiveStatusStreamingText(
        attemptId: 'attempt-1',
        itemId: 'response-1',
        text: text,
        startedAtMs: DateTime.utc(2026).millisecondsSinceEpoch,
      ),
      activity: steering
          ? feed.ThreadActivityView(
              threadId: 'thread-1',
              identity: 'thread-1',
              revision: 2,
              turnId: 'turn-a',
              kind: feed.ThreadActivityKind.steering,
              summary: '',
            )
          : null,
    );
    final title = find.text('正在输出');
    final body = find.byType(ConversationCurrentWindowView);

    await tester.pumpWidget(_host(streaming('')));
    expect(title, findsOneWidget);
    final titleElement = tester.element(title);
    expect(tester.widget<ConversationCurrentWindowView>(body).text, isEmpty);

    await tester.pumpWidget(_host(streaming('Beacon')));
    expect(title, findsOneWidget);
    expect(tester.element(title), same(titleElement));
    final header = find.ancestor(
      of: title,
      matching: find.byType(TimelineActivityRow),
    );
    expect(tester.widget<TimelineActivityRow>(header).meta, isNotEmpty);
    expect(tester.widget<ConversationCurrentWindowView>(body).text, 'Beacon');

    await tester.pumpWidget(_host(streaming('Beacon', steering: true)));
    expect(title, findsNothing);
    expect(find.text('正在接续'), findsOneWidget);
    expect(tester.widget<ConversationCurrentWindowView>(body).text, 'Beacon');

    await tester.pumpWidget(_host(_project(const feed.LiveStatusIdle())));
    expect(title, findsNothing);
    expect(body, findsNothing);
  });

  testWidgets(
    'working empty shows resting cat + 思考中 without disclosure and folds items cleanly',
    (tester) async {
      await tester.pumpWidget(
        _host(
          _project(
            feed.LiveStatusWorking(items: const [], startedAtMs: 100000),
          ),
        ),
      );
      expect(find.text('思考中'), findsOneWidget);
      expect(find.byType(TimelineRestingCat), findsOneWidget);
      final emptyHeader = _workingHeader(tester);
      expect(emptyHeader.expandable, isFalse);
      expect(
        find.descendant(
          of: find.byKey(const ValueKey('live-work-header:thread-1')),
          matching: find.byIcon(Icons.chevron_right_rounded),
        ),
        findsNothing,
      );

      await tester.pumpWidget(
        _host(
          _project(
            feed.LiveStatusWorking(
              items: [
                const feed.WorkGroupReasoning(
                  payloadJson: '{}',
                  id: 'reasoning:1',
                  seq: 1,
                  text: '推理正文 **Markdown**',
                  summary: '**梳理依赖**',
                  outcome: 'completed',
                  startedAtMs: 100000,
                  finishedAtMs: 102000,
                ),
                feed.WorkGroupToolCall(
                  id: 'call:1',
                  seq: 2,
                  callId: '1',
                  toolName: 'exec',
                  presentationContract: 'builtin.exec@2',
                  status: 'running',
                  summary: 'exec',
                  arguments: '{"command":"cargo test"}',
                  payloadJson: '{}',
                  startedAtMs: 102000,
                ),
              ],
              reasoningPreview: '**Header****Summary**',
              startedAtMs: 100000,
            ),
          ),
          expanded: true,
        ),
      );
      expect(
        find.byKey(const ValueKey('live-work-disclosure:thread-1')),
        findsOneWidget,
      );
      expect(find.byType(WorkGroupMemberView), findsNWidgets(2));
      expect(find.text('梳理依赖', findRichText: true), findsOneWidget);
      final command = tester.widget<TimelineActivityRow>(
        find.ancestor(
          of: find.text('cargo test'),
          matching: find.byType(TimelineActivityRow),
        ),
      );
      expect(command.active, isTrue);
      expect(command.essentialMeta, '运行中');
      expect(
        find.descendant(
          of: find.byKey(const ValueKey('live-work-header:thread-1')),
          matching: find.byType(ListTile),
        ),
        findsNothing,
      );

      final headerRow = _workingHeader(tester);
      expect(
        headerRow.indicatorStyle,
        TimelineActivityIndicatorStyle.restingCat,
      );
      expect(headerRow.label, 'Header Summary');
      expect(headerRow.semanticsLabel, isNot(contains('**')));
      expect(find.byType(Tooltip), findsNothing);
    },
  );

  testWidgets(
    'working header always shows resting cat + 思考中 when items exist without reasoningPreview',
    (tester) async {
      await tester.pumpWidget(
        _host(
          _project(
            feed.LiveStatusWorking(
              items: [
                feed.WorkGroupToolCall(
                  id: 'call:1',
                  seq: 1,
                  callId: '1',
                  toolName: 'exec',
                  presentationContract: 'builtin.exec@2',
                  status: 'running',
                  summary: 'exec',
                  arguments: '{"command":"flutter analyze"}',
                  payloadJson: '{}',
                  startedAtMs: 100000,
                ),
              ],
              startedAtMs: 100000,
            ),
          ),
          expanded: false,
        ),
      );
      final headerRow = _workingHeader(tester);
      expect(headerRow.label, '思考中');
      expect(
        headerRow.indicatorStyle,
        TimelineActivityIndicatorStyle.restingCat,
      );
      expect(find.byType(TimelineRestingCat), findsOneWidget);
      expect(
        find.descendant(
          of: find.byKey(const ValueKey('live-work-header:thread-1')),
          matching: find.byType(CircularProgressIndicator),
        ),
        findsNothing,
      );
    },
  );

  testWidgets(
    'request phases replace stale reasoning and loop wait has priority',
    (tester) async {
      for (final (kind, title) in [
        (feed.ThreadActivityKind.waitingApi, '等待响应'),
        (feed.ThreadActivityKind.steering, '正在接续'),
        (feed.ThreadActivityKind.preparing, '准备中'),
        (feed.ThreadActivityKind.thinking, '推理摘要'),
      ]) {
        await tester.pumpWidget(
          _host(
            _project(
              feed.LiveStatusWorking(items: const [], reasoningPreview: '推理摘要'),
              activity: feed.ThreadActivityView(
                threadId: 'thread-1',
                identity: 'thread-1',
                revision: 1,
                turnId: 'turn-a',
                kind: kind,
                summary: '',
              ),
            ),
          ),
        );
        expect(find.text(title), findsOneWidget);
      }
      await tester.pumpWidget(
        _host(
          _project(
            feed.LiveStatusWorking(items: const [], waitingForEvent: true),
          ),
        ),
      );
      expect(find.text('等待中'), findsOneWidget);
      final header = _workingHeader(tester);
      expect(header.expandable, isFalse);
    },
  );

  testWidgets(
    'API wait keeps this group summary until its own 60-second limit',
    (tester) async {
      const summary = '本组最新推理摘要';
      const member = feed.WorkGroupReasoning(
        payloadJson: '{}',
        id: 'reasoning:attempt',
        seq: 1,
        text: '当前组内的推理正文',
        summary: summary,
        outcome: 'completed',
      );
      var currentMillis = 159_999;
      Future<void> show({
        String threadId = 'thread-1',
        String attemptId = 'attempt-1',
        required String? reasoningPreview,
        required int? waitingStartedAt,
        required DateTime Function() now,
      }) async {
        await tester.pumpWidget(
          _host(
            _project(
              feed.LiveStatusWorking(
                items: const [member],
                reasoningPreview: reasoningPreview,
                waitingApiStartedAtMs: waitingStartedAt,
                startedAtMs: 10_000,
              ),
              threadId: threadId,
              activity: feed.ThreadActivityView(
                threadId: threadId,
                identity: attemptId,
                revision: 1,
                turnId: 'turn-a',
                attemptId: attemptId,
                kind: feed.ThreadActivityKind.waitingApi,
                summary: '',
              ),
            ),
            expanded: true,
            now: now,
          ),
        );
      }

      await show(
        reasoningPreview: summary,
        waitingStartedAt: 100_000,
        now: () => DateTime.fromMillisecondsSinceEpoch(currentMillis),
      );
      expect(_workingHeader(tester).label, summary);
      expect(find.byType(WorkGroupMemberView), findsOneWidget);
      currentMillis = 160_000;
      await tester.pump(const Duration(seconds: 1));
      expect(find.text('等待响应'), findsOneWidget);
      expect(find.byType(WorkGroupMemberView), findsOneWidget);

      await show(
        attemptId: 'attempt-2',
        reasoningPreview: summary,
        waitingStartedAt: 200_000,
        now: () => DateTime.fromMillisecondsSinceEpoch(200_001),
      );
      expect(_workingHeader(tester).label, summary);
      expect(find.byType(WorkGroupMemberView), findsOneWidget);

      await show(
        threadId: 'thread-2',
        attemptId: 'new-group-attempt',
        reasoningPreview: null,
        waitingStartedAt: 200_000,
        now: () => DateTime.fromMillisecondsSinceEpoch(200_001),
      );
      expect(find.text('等待响应'), findsOneWidget);
    },
  );

  testWidgets(
    'API wait past 60s shows per-attempt wait duration distinct from work group elapsed',
    (tester) async {
      const summary = '本组最新推理摘要';
      const member = feed.WorkGroupReasoning(
        payloadJson: '{}',
        id: 'reasoning:attempt',
        seq: 1,
        text: '当前组内的推理正文',
        summary: summary,
        outcome: 'completed',
      );
      var currentMillis = 159_999;
      DateTime now() => DateTime.fromMillisecondsSinceEpoch(currentMillis);
      Future<void> show({
        required int? waitingStartedAt,
        int? startedAtMs = 50_000,
        String attemptId = 'attempt-1',
        String? reasoningPreview = summary,
      }) => tester.pumpWidget(
        _host(
          _project(
            feed.LiveStatusWorking(
              items: const [member],
              reasoningPreview: reasoningPreview,
              waitingApiStartedAtMs: waitingStartedAt,
              startedAtMs: startedAtMs,
            ),
            activity: feed.ThreadActivityView(
              threadId: 'thread-1',
              identity: attemptId,
              revision: 1,
              turnId: 'turn-a',
              attemptId: attemptId,
              kind: feed.ThreadActivityKind.waitingApi,
              summary: '',
            ),
          ),
          expanded: true,
          now: now,
        ),
      );

      await show(waitingStartedAt: 100_000);
      final before = _workingHeader(tester);
      expect(before.label, summary);
      expect(before.meta, '执行了 1 分 49 秒');
      expect(find.textContaining('已等待'), findsNothing);

      currentMillis = 160_000;
      await tester.pump(const Duration(seconds: 1));
      final timedOut = _workingHeader(tester);
      expect(timedOut.label, '等待响应');
      expect(timedOut.meta, '已等待 1 分 0 秒 · 执行了 1 分 50 秒');
      expect(find.text('已等待 1 分 0 秒 · 执行了 1 分 50 秒'), findsOneWidget);
      expect(timedOut.semanticsLabel, '等待响应，已等待 1 分 0 秒，执行了 1 分 50 秒');

      currentMillis = 185_000;
      await tester.pump(const Duration(seconds: 1));
      expect(_workingHeader(tester).meta, '已等待 1 分 25 秒 · 执行了 2 分 15 秒');
      expect(find.text('已等待 1 分 25 秒 · 执行了 2 分 15 秒'), findsOneWidget);

      currentMillis = 200_001;
      await show(waitingStartedAt: 200_000, attemptId: 'attempt-2');
      expect(_workingHeader(tester).label, summary);
      expect(_workingHeader(tester).meta, '执行了 2 分 30 秒');
      expect(find.textContaining('已等待'), findsNothing);

      currentMillis = 260_000;
      await show(
        waitingStartedAt: null,
        attemptId: 'attempt-3',
        reasoningPreview: null,
      );
      expect(_workingHeader(tester).label, '等待响应');
      expect(_workingHeader(tester).meta, '执行了 3 分 30 秒');
      expect(find.textContaining('已等待'), findsNothing);

      await show(
        waitingStartedAt: 300_000,
        attemptId: 'attempt-4',
        reasoningPreview: summary,
      );
      expect(_workingHeader(tester).meta, '执行了 3 分 30 秒');
      expect(find.textContaining('已等待'), findsNothing);

      await show(
        waitingStartedAt: 200_000,
        startedAtMs: null,
        attemptId: 'attempt-5',
        reasoningPreview: null,
      );
      expect(_workingHeader(tester).label, '等待响应');
      expect(_workingHeader(tester).meta, '已等待 1 分 0 秒');
      currentMillis = 265_000;
      await tester.pump(const Duration(seconds: 1));
      expect(_workingHeader(tester).meta, '已等待 1 分 5 秒');
      expect(find.text('已等待 1 分 5 秒'), findsOneWidget);
      expect(find.textContaining('执行了'), findsNothing);
    },
  );

  testWidgets('event wait overrides the summary until the loop resumes', (
    tester,
  ) async {
    const member = feed.WorkGroupReasoning(
      payloadJson: '{}',
      id: 'reasoning:1',
      seq: 1,
      text: '整理结果',
      summary: '整理结果',
      outcome: 'completed',
    );
    Future<void> show(bool waiting) => tester.pumpWidget(
      _host(
        _project(
          feed.LiveStatusWorking(
            items: const [member],
            waitingForEvent: waiting,
            reasoningPreview: '整理结果',
            startedAtMs: 100000,
          ),
        ),
        now: () => DateTime.fromMillisecondsSinceEpoch(115000),
      ),
    );
    TimelineActivityRow header() => _workingHeader(tester);
    await show(false);
    final original = header();
    expect(original.label, '整理结果');
    final shell = tester.element(find.byType(TimelineWorkGroupShell));
    await show(true);
    expect(find.text('等待中'), findsOneWidget);
    expect(header().semanticsLabel, startsWith('等待中'));
    expect(header().labelWidget, isNull);
    expect(header().meta, original.meta);
    expect(header().indicatorStyle, TimelineActivityIndicatorStyle.restingCat);
    expect(find.byType(WorkGroupMemberView), findsOneWidget);
    await show(false);
    expect(header().label, '整理结果');
    expect(tester.element(find.byType(TimelineWorkGroupShell)), same(shell));
  });

  testWidgets(
    'expanded Working keeps shell Element, expansion, details, and 0 rebuilds on untouched siblings',
    (tester) async {
      final bodyBuildCounts = <String, int>{};
      Widget countingBody(String id, String text) {
        bodyBuildCounts[id] = (bodyBuildCounts[id] ?? 0) + 1;
        return Text('$id: $text');
      }

      const r1 = feed.WorkGroupReasoning(
        payloadJson: '{}',
        id: 'reasoning:1',
        seq: 1,
        text: 'First reasoning body',
        summary: '**第一步分析**',
        outcome: 'completed',
        startedAtMs: 100000,
        finishedAtMs: 101000,
      );
      final tool1 = feed.WorkGroupToolCall(
        id: 'call:1',
        seq: 2,
        callId: '1',
        toolName: 'exec',
        presentationContract: 'builtin.exec@2',
        status: 'running',
        summary: 'exec',
        arguments: '{"command":"cargo test"}',
        payloadJson: '{}',
        startedAtMs: 101000,
      );

      await tester.pumpWidget(
        _host(
          _project(
            feed.LiveStatusWorking(
              items: [r1],
              reasoningPreview: '第一步分析',
              startedAtMs: 100000,
            ),
          ),
          reducedMotion: true,
          expanded: true,
          bodyBuilder: countingBody,
        ),
      );

      final shellFinder = find.byType(TimelineWorkGroupShell);
      final shellElement = tester.element(shellFinder);
      final firstMemberElement = tester.element(
        find.byKey(const ValueKey('reasoning:1')),
      );

      // Disclose the inner reasoning body of r1.
      await tester.tap(
        find.descendant(
          of: find.byKey(const ValueKey('reasoning:1')),
          matching: find.text('第一步分析', findRichText: true),
        ),
      );
      await tester.pump();
      expect(
        find.text('reasoning:1:body: First reasoning body'),
        findsOneWidget,
      );
      final countBeforeInsert = bodyBuildCounts['reasoning:1:body'] ?? 0;

      // Append a new tool call AND update header reasoningPreview.
      await tester.pumpWidget(
        _host(
          _project(
            feed.LiveStatusWorking(
              items: [r1, tool1],
              reasoningPreview: '运行测试中',
              startedAtMs: 100000,
            ),
          ),
          reducedMotion: true,
          expanded: true,
          bodyBuilder: countingBody,
        ),
      );
      await tester.pump();

      expect(tester.element(shellFinder), same(shellElement));
      expect(find.byType(WorkGroupMemberView), findsNWidgets(2));
      expect(
        tester.element(find.byKey(const ValueKey('reasoning:1'))),
        same(firstMemberElement),
      );
      // Inner disclosure remains open and untouched sibling body did NOT rebuild.
      expect(
        find.text('reasoning:1:body: First reasoning body'),
        findsOneWidget,
      );
      expect(bodyBuildCounts['reasoning:1:body'], countBeforeInsert);
      expect(find.text('运行测试中', findRichText: true), findsOneWidget);
    },
  );

  testWidgets('reconnect replaces work and updates the existing retry row', (
    tester,
  ) async {
    final work = _project(
      feed.LiveStatusWorking(items: const [], startedAtMs: 100000),
    );
    await tester.pumpWidget(_host(work));
    expect(find.text('思考中'), findsOneWidget);

    feed.LiveStatusReconnecting retry(String reason) =>
        feed.LiveStatusReconnecting(
          attemptId: 'retry',
          message: reason,
          attempt: 2,
          maxAttempts: 5,
        );
    final label = find.text('模型连接中断，正在重连');
    final row = find.ancestor(
      of: label,
      matching: find.byType(TimelineActivityRow),
    );
    await tester.pumpWidget(_host(_project(retry('first failure'))));
    expect(find.text('思考中'), findsNothing);
    expect(find.text('第 2/5 次重连'), findsNothing);
    final element = tester.element(row);
    expect(
      tester.widget<TimelineActivityRow>(row).semanticsLabel,
      isNot(contains('first failure')),
    );
    expect(find.byType(Tooltip), findsNothing);

    await tester.pumpWidget(_host(_project(retry('second failure'))));
    expect(tester.element(row), same(element));
    expect(
      tester.widget<TimelineActivityRow>(row).semanticsLabel,
      isNot(contains('second failure')),
    );
    expect(find.byType(CircularProgressIndicator), findsOneWidget);

    await tester.pumpWidget(
      _host(_project(retry('second failure')), reducedMotion: true),
    );
    expect(find.byIcon(Icons.sync_outlined), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsNothing);

    await tester.pumpWidget(_host(work));
    expect(label, findsNothing);
    expect(find.text('思考中'), findsOneWidget);
  });

  testWidgets('stopping has a static alternative under reduced motion', (
    tester,
  ) async {
    final stopping = _project(
      const feed.LiveStatusStopping(startedAtMs: 100000),
    );
    await tester.pumpWidget(_host(stopping));
    expect(find.text('停止中'), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsOneWidget);

    await tester.pumpWidget(_host(stopping, reducedMotion: true));
    expect(find.byIcon(Icons.stop_circle_outlined), findsOneWidget);
    expect(find.byType(CircularProgressIndicator), findsNothing);
  });

  testWidgets('storage ready and fault show their distinct status', (
    tester,
  ) async {
    Future<void> show(feed.ThreadStorageStateView storage) => tester.pumpWidget(
      _host(_project(const feed.LiveStatusIdle(), storageState: storage)),
    );

    await show(
      const feed.ThreadStorageStateView(resumeRequired: true, canResume: true),
    );
    expect(find.byIcon(Icons.check_circle_outline), findsOneWidget);
    expect(find.text('已保存，等待继续执行'), findsOneWidget);

    await show(
      const feed.ThreadStorageStateView(
        fault: feed.ThreadHistoryFault.writeFailed,
        faultGeneration: 2,
        execution: feed.ThreadStorageExecution.paused,
        lastError: '写入失败',
      ),
    );
    expect(find.byIcon(Icons.error_outline), findsOneWidget);
    expect(find.text('写入失败'), findsOneWidget);
  });

  testWidgets(
    'single-line reasoning summary and markdown never render StudioCodeBlock containers',
    (tester) async {
      Future<void> pumpSummary(String text) => tester.pumpWidget(
        MaterialApp(
          theme: pureStudioTheme(),
          home: Scaffold(
            body: Center(
              child: SizedBox(
                width: 480,
                child: TimelineReasoningSummary(text: text),
              ),
            ),
          ),
        ),
      );

      await pumpSummary('```lua');
      expect(find.byType(StudioCodeBlock), findsNothing);

      await pumpSummary('```lua\nlocal r = 1\n```');
      expect(find.byType(StudioCodeBlock), findsNothing);
      expect(
        find.textContaining('local r = 1', findRichText: true),
        findsOneWidget,
      );

      await pumpSummary('---');
      expect(find.byType(StudioCodeBlock), findsNothing);

      await tester.pumpWidget(
        MaterialApp(
          theme: pureStudioTheme(),
          home: Scaffold(
            body: Center(
              child: SizedBox(
                width: 480,
                child: StudioMarkdown(
                  id: 'single-line-fenced',
                  text: '```lua\nlocal r = 1\n```',
                  variant: StudioMarkdownVariant.singleLineSummary,
                  imageBuilder: (_, url) => Text(url),
                ),
              ),
            ),
          ),
        ),
      );
      expect(find.byType(StudioCodeBlock), findsNothing);
      expect(
        find.textContaining('local r = 1', findRichText: true),
        findsOneWidget,
      );
    },
  );

  testWidgets(
    'model recovery shows concise localized pills and expands raw diagnostic on demand',
    (tester) async {
      final projected = _project(
        const feed.LiveStatusReconnecting(
          attemptId: 'att-1',
          message: 'Responses websocket connection limit reached (60 minutes). Create a new websocket connection to continue.',
          attempt: 1,
          maxAttempts: 5,
          transport: 'ws',
          fallbackTransport: 'http',
          reasonKind: 'connectionLimitReached',
          startedAtMs: 1_700_000_000_000,
        ),
      );
      await tester.pumpWidget(
        _host(
          projected,
          now: () => DateTime.fromMillisecondsSinceEpoch(1_700_000_002_000),
        ),
      );

      expect(find.text('模型连接中断，正在重连'), findsOneWidget);
      expect(find.text('第 1/5 次重连'), findsNothing);
      expect(find.text('WS → HTTP'), findsNothing);
      expect(find.text('· WebSocket 连接已达时长上限'), findsNothing);
      expect(find.text('2 秒'), findsOneWidget);
      expect(
        find.textContaining('Responses websocket connection limit reached'),
        findsNothing,
      );

      await tester.tap(find.byKey(const ValueKey('live-reconnecting-toggle')));
      await tester.pump();

      expect(
        find.byKey(const ValueKey('live-reconnecting-details')),
        findsOneWidget,
      );
      expect(find.text('原始诊断信息'), findsOneWidget);
      expect(find.text('复制诊断信息'), findsOneWidget);
      expect(
        find.textContaining('Responses websocket connection limit reached'),
        findsOneWidget,
      );
    },
  );
}
