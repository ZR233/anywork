import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observation_composition.dart';

import '../../../anywork_client/test/support/studio_observation_fixture.dart';
import '../support/test_app_lifecycle.dart';
import '../support/chat_fixtures.dart';

import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/composer/composer.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_statistics_feed.dart';

const _rootId = 'thread-main';
const _questionChild = 'thread-child-q';
const _approvalChild = 'thread-child-a';
const _staleChild = 'thread-child-s';
const _alternateChild = 'thread-alt-child';

/// 目录里真实存在的成员会话：直达入口必须能把它切过去。
const _reviewerChild = 'thread-reviewer';

/// 不在本会话成员目录里的来源：只能保留只读标识。
const _unknownChild = 'thread-child-unknown';

const _reviewerApproval = PendingInteraction(
  id: 'interaction-r',
  threadId: _reviewerChild,
  turnId: 'child-turn-r',
  kind: InteractionKind.toolApproval,
  title: 'Review the diff',
  body: 'The reviewer agent wants to review the diff',
  payload: ToolApprovalInteractionPayload(
    toolName: 'shell',
    arguments: {'command': 'git diff'},
    workingDirectory: '/tmp',
  ),
  revision: 3,
);

const _unknownApproval = PendingInteraction(
  id: 'interaction-u',
  threadId: _unknownChild,
  turnId: 'child-turn-u',
  kind: InteractionKind.toolApproval,
  title: 'Run the cleanup',
  body: 'The unknown member wants to run a command',
  payload: ToolApprovalInteractionPayload(
    toolName: 'shell',
    arguments: {'command': 'rm -rf build'},
    workingDirectory: '/tmp',
  ),
  revision: 1,
);

/// 本会话的成员之一，且目录里存在对应会话。
StudioAgentView _reviewerMember() => StudioAgentView(
  agentId: _reviewerChild,
  sessionId: _rootId,
  parentAgentId: _rootId,
  threadId: _reviewerChild,
  role: 'executor',
  delegationMode: DelegationMode.profile,
  delegationPreference: DelegationPreference.balanced,
  task: 'Reviewer member',
  activity: const NativeStudioAgentActivity(
    state: WaitingInteractionStudioAgent('child-turn', 'interaction'),
  ),
  updatedAt: DateTime.utc(2026, 1, 1),
);

const _question = PendingInteraction(
  id: 'interaction-q',
  threadId: _questionChild,
  turnId: 'child-turn-q',
  kind: InteractionKind.userInput,
  title: 'Choose the next step',
  body: 'Which module should change first?',
  payload: UserInputInteractionPayload(
    questions: [
      UserQuestionView(
        id: 'q1',
        header: 'Scope',
        question: 'Which module should change first?',

        options: [
          UserQuestionOptionView(
            label: 'Runtime',
            description: 'Change the runtime module',
          ),
          UserQuestionOptionView(
            label: 'Client',
            description: 'Change the client module',
          ),
        ],
      ),
    ],
  ),
  revision: 4,
);

const _approval = PendingInteraction(
  id: 'interaction-a',
  threadId: _approvalChild,
  turnId: 'child-turn-a',
  kind: InteractionKind.toolApproval,
  title: 'Run the shell command',
  body: 'The child agent wants to run a command',
  payload: ToolApprovalInteractionPayload(
    toolName: 'shell',
    arguments: {'command': 'ls'},
    workingDirectory: '/tmp',
  ),
  revision: 7,
);

const _stale = PendingInteraction(
  id: 'interaction-s',
  threadId: _staleChild,
  turnId: 'child-turn-s',
  kind: InteractionKind.toolApproval,
  title: 'Run the tests',
  body: 'The child agent wants to run the tests',
  payload: ToolApprovalInteractionPayload(
    toolName: 'shell',
    arguments: {'command': 'flutter test'},
    workingDirectory: '/tmp',
  ),
  revision: 2,
);

const _alternate = PendingInteraction(
  id: 'interaction-alt',
  threadId: _alternateChild,
  turnId: 'child-turn-alt',
  kind: InteractionKind.toolApproval,
  title: 'Run in alternate host',
  body: 'The alternate member wants to run a command',
  payload: ToolApprovalInteractionPayload(
    toolName: 'shell',
    arguments: {'command': 'pwd'},
    workingDirectory: '/tmp',
  ),
  revision: 9,
);

const _alternateSummary = ChildInteractionSummary(
  childThreadId: _alternateChild,
  interactionId: 'interaction-alt',
  kind: InteractionKind.toolApproval,
  revision: 9,
  interaction: _alternate,
);

/// 子会话的计划请求：它是子会话自身的诊断事实，不进入主会话的可决议投影。
const _childPlan = PendingInteraction(
  id: 'interaction-p',
  threadId: _staleChild,
  turnId: 'child-turn-p',
  kind: InteractionKind.userInput,
  title: 'Plan',
  body: 'Child plan document',
  payload: UserInputInteractionPayload(
    questions: [
      UserQuestionView(
        id: agentSessionPlanConfirmationQuestionId,
        header: 'Plan',
        question: 'Child plan document',

        options: [
          UserQuestionOptionView(
            label: agentSessionPlanApproveAnswer,
            description: 'Approve this plan.',
          ),
        ],
      ),
    ],
  ),
  revision: 1,
);

/// 主会话可见的 child 待决交互由这里按脚本经 `ChildInteractions` 主题发布。
///
/// 替身只位于 transport 输入：基线与事件帧走真实 SDK 订阅与归约路径；
/// `readChildInteractions` 保持显式只读查询入口并计数（新契约下页面不应
/// 再调用它）。
final class _ChildCardTransport extends RecordingDemoTransport {
  _ChildCardTransport()
    : summaries = [
        const ChildInteractionSummary(
          childThreadId: _questionChild,
          interactionId: 'interaction-q',
          kind: InteractionKind.userInput,
          revision: 4,
          interaction: _question,
        ),
        const ChildInteractionSummary(
          childThreadId: _approvalChild,
          interactionId: 'interaction-a',
          kind: InteractionKind.toolApproval,
          revision: 7,
          interaction: _approval,
        ),
        const ChildInteractionSummary(
          childThreadId: _staleChild,
          interactionId: 'interaction-s',
          kind: InteractionKind.toolApproval,
          revision: 2,
          interaction: _stale,
        ),
      ];

  List<ChildInteractionSummary> summaries;

  /// 额外的会话成员：只改变成员身份目录，不改变交互集合。
  List<StudioAgentView> extraMembers = const [];

  final List<
    ({
      String host,
      String interactionId,
      int revision,
      OperationId operationId,
      InteractionResolutionCommand resolution,
    })
  >
  decisions = [];
  Object? respondError;

  /// 受理后是否保留原摘要：用于观察「已受理但 canonical 未确认」。
  bool keepAfterDecision = false;

  /// 非空时挂起决议，用于观察迟到回调与宿主切换。
  Completer<void>? decisionGate;

  /// 决议 API 真正返回（或抛出）的次数，用于区分「未恢复」与「回调未触发」。
  int respondCompletions = 0;

  /// 非空时 ChildInteractions 订阅以传输错误失败；从第 [failTopicFrom] 次
  /// 订阅起生效（1 表示初次订阅就失败）。
  Object? topicError;
  int? failTopicFrom;

  int topicSubscriptions = 0;

  final List<String> readHosts = [];

  int get readCalls => readHosts.length;

  final Map<String, StreamController<ObservationRawFrame>> _childSinks = {};
  final Map<String, int> _childRevisions = {};

  Completer<void>? _topicReady;

  /// 等待某宿主的 ChildInteractions 订阅真正建立（baseline 已排定）。
  Future<void> childTopicSubscribed(String hostThreadId) {
    if (_childSinks.containsKey(hostThreadId)) return Future<void>.value();
    return (_topicReady ??= Completer<void>()).future;
  }

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> request, {
    required ClientResourceId resourceId,
  }) async {
    if (StudioObservation.of(request) == StudioObservation.childInteractions) {
      topicSubscriptions++;
      if (topicError case final failure?
          when topicSubscriptions >= (failTopicFrom ?? 1)) {
        throw failure;
      }
      final host = request.key as String;
      final sink = StreamController<ObservationRawFrame>(sync: true);
      _childSinks[host] = sink;
      sink.add(_baselineFrame(host));
      _topicReady?.complete();
      _topicReady = null;
      return TestObservationSource(resourceId, sink);
    }
    return super.open(request, resourceId: resourceId);
  }

  @override
  TestObservationFrames testObservationFrames(
    ObservationRequest<Object?> topic,
    TestObservationFrames upstream,
  ) {
    if (StudioObservation.of(topic) == StudioObservation.sessionAgents) {
      final sessionId = topic.key as String;
      return TestObservationFrames.stream(
        upstream.frames.map((frame) {
          if (frame is! ObservationRawSnapshot) return frame;
          return observationSnapshot(
            topic,
            SessionAgentsState(
              sessionId,
              AgentDirectoryState(
                revision: frame.stamp.revision,
                values: [
                  ..._members(),
                  ...extraMembers,
                ].where((member) => member.sessionId == sessionId).toList(),
              ),
            ),
            frame.stamp.revision,
          );
        }),
      );
    }
    return upstream;
  }

  ObservationRawFrame _baselineFrame(String hostThreadId) {
    final revision = _childRevisions[hostThreadId] ?? 0;
    return observationSnapshot(
      StudioObservation.childInteractions.requestFor(hostThreadId),
      ChildInteractionsStateView(
        hostThreadId: hostThreadId,
        state: ReadyObservedResource(
          revision: revision,
          updatedAt: DateTime.now().millisecondsSinceEpoch,
          lastCheckedAt: null,
          value: ChildInteractionsData(items: summaries),
        ),
      ),
      revision,
    );
  }

  /// 测试脚本：推进宿主集合并发布 `ChildInteractionsChanged`。
  ///
  /// 无活跃订阅时仍推进领域 revision，模拟后端在离线窗口内的事实演进；
  /// 重新订阅的基线因此能覆盖本地最后已知值。
  void publishChildInteractions(
    String hostThreadId, [
    List<ChildInteractionSummary>? next,
  ]) {
    if (next != null) summaries = next;
    final revision = (_childRevisions[hostThreadId] ?? 0) + 1;
    _childRevisions[hostThreadId] = revision;
    final sink = _childSinks[hostThreadId];
    if (sink == null || sink.isClosed) return;
    sink.add(
      observationSnapshot(
        StudioObservation.childInteractions.requestFor(hostThreadId),
        ChildInteractionsStateView(
          hostThreadId: hostThreadId,
          state: ReadyObservedResource(
            revision: revision,
            updatedAt: DateTime.now().millisecondsSinceEpoch,
            lastCheckedAt: null,
            value: ChildInteractionsData(items: summaries),
          ),
        ),
      ),
    );
  }

  @override
  Future<List<ChildInteractionSummary>> readChildInteractions(
    String hostThreadId,
  ) async {
    readHosts.add(hostThreadId);
    return List<ChildInteractionSummary>.of(summaries);
  }

  @override
  Future<InteractionCommandReply> respondInteraction(
    String hostThreadId,
    String interactionId,
    int expectedRevision,
    InteractionResolutionCommand resolution, {
    required OperationId operationId,
  }) async {
    decisions.add((
      host: hostThreadId,
      interactionId: interactionId,
      revision: expectedRevision,
      operationId: operationId,
      resolution: resolution,
    ));
    final summary = summaries.firstWhere(
      (item) => item.interactionId == interactionId,
    );
    final error = respondError;
    final gate = decisionGate;
    if (gate != null) await gate.future;
    respondCompletions++;
    if (error != null) throw error;
    // The production owner stops offering a decided interaction; the scripted
    // transport mirrors that as a real ChildInteractionsChanged frame.
    if (!keepAfterDecision) {
      publishChildInteractions(hostThreadId, [
        for (final item in summaries)
          if (item.interactionId != interactionId) item,
      ]);
    }
    return InteractionCommandReply(
      interaction: summary.interaction,
      receipt: StudioCommandReceipt(
        operationId: operationId,
        disposition: CommitDisposition.applied,
        targets: const [],
        effect: EffectPoint.immediate,
        effective: true,
        durable: false,
        requiresIdentityObservation: true,
      ),
    );
  }
}

List<StudioAgentView> _members() => [
  for (final entry in const [
    (_questionChild, 'QA member'),
    (_approvalChild, 'Approval member'),
    (_staleChild, 'Stale member'),
  ])
    StudioAgentView(
      agentId: entry.$1,
      sessionId: _rootId,
      parentAgentId: _rootId,
      threadId: entry.$1,
      role: 'executor',
      delegationMode: DelegationMode.profile,
      delegationPreference: DelegationPreference.balanced,
      task: entry.$2,
      activity: const NativeStudioAgentActivity(
        state: WaitingInteractionStudioAgent('child-turn', 'interaction'),
      ),
      updatedAt: DateTime.utc(2026, 1, 1),
    ),
  StudioAgentView(
    agentId: _alternateChild,
    sessionId: 'thread-alt',
    parentAgentId: 'thread-alt',
    threadId: _alternateChild,
    role: 'executor',
    delegationMode: DelegationMode.profile,
    delegationPreference: DelegationPreference.balanced,
    task: 'Alternate member',
    activity: const NativeStudioAgentActivity(
      state: WaitingInteractionStudioAgent('child-turn', 'interaction'),
    ),
    updatedAt: DateTime.utc(2026, 1, 1),
  ),
];

final class _Fixture {
  _Fixture(this.graph, this.transport);

  final AppGraph graph;
  final _ChildCardTransport transport;
}

Future<_Fixture> _fixture(
  WidgetTester tester, {
  void Function(_ChildCardTransport)? configure,
}) async {
  final transport = _ChildCardTransport();
  configure?.call(transport);
  final graph = testAppGraph(
    transport: transport,
    clientId: 'child-cards',
    statisticsFeed: const TestStatisticsFeedPort(),
  );
  addTearDown(() async {
    final readGate = transport.decisionGate;
    if (readGate != null && !readGate.isCompleted) readGate.complete();
    await tester.pumpWidget(const SizedBox.shrink());
    await pumpClientFuture(
      tester,
      graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
      'child cards teardown',
    );
  });
  await pumpClientFuture(tester, graph.client.bootstrap(), 'cards bootstrap');
  await pumpClientFuture(
    tester,
    (graph
          ..timeline.updateReadDemand(chatDemand)
          ..setConversationPageVisible(true))
        .client
        .directoryCommands
        .selectThread(_rootId),
    'select root for cards',
  );
  return _Fixture(graph, transport);
}

Future<void> _pump(
  WidgetTester tester,
  _Fixture fixture, {
  String host = _rootId,
}) async {
  // 三张卡片同屏出现：测试画布按内容放大，避免把画布不足当成产品溢出。
  tester.view.physicalSize = const Size(1200, 2400);
  tester.view.devicePixelRatio = 1.0;
  addTearDown(() {
    tester.view.resetPhysicalSize();
    tester.view.resetDevicePixelRatio();
  });
  await tester.pumpWidget(
    ProviderScope(
      overrides: [appGraphProvider.overrideWithValue(fixture.graph)],
      child: MaterialApp(
        theme: pureStudioTheme(),
        locale: const Locale('en'),
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: SizedBox(
            width: 1000,
            height: 2300,
            child: Composer(target: ComposerTarget.thread(threadId: host)),
          ),
        ),
      ),
    ),
  );
  // 卡片面板只消费主题基线；挂载不发起任何查询。
  await tester.pumpAndSettle();
}

Future<void> _waitForTopicExhaustion(
  WidgetTester tester,
  _Fixture fixture, {
  required int firstSubscription,
}) async {
  DomainSyncPhase? phase() => fixture.graph.client
      .existingChildInteractions(_rootId)
      ?.state
      .canonical
      .sync
      .phase;

  // One initial subscription followed by the registry's five retries. Wait
  // for each actual subscription and failure before advancing its retry timer;
  // lifecycle cleanup can span both the real and Flutter test event queues.
  for (var retry = 0; retry <= 5; retry++) {
    await pumpClientUntil(
      tester,
      () =>
          phase() == DomainSyncPhase.failed ||
          (fixture.transport.topicSubscriptions >= firstSubscription + retry &&
              phase() == DomainSyncPhase.reconnecting),
      'child topic failure for subscription ${firstSubscription + retry}',
    );
    if (phase() == DomainSyncPhase.failed) return;
    await tester.pump(const Duration(seconds: 5));
  }
  expect(phase(), DomainSyncPhase.failed);
}

Future<void> _close(WidgetTester tester, _Fixture fixture) async {
  await tester.pumpWidget(const SizedBox.shrink());
  await pumpClientFuture(
    tester,
    fixture.graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
    'child cards close',
  );
}

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets('root 展示来源明确的 child 待决交互并按类型提交决定', (tester) async {
    final fixture = await _fixture(tester);
    await _pump(tester, fixture);
    final transport = fixture.transport;
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-a'))
          .evaluate()
          .isNotEmpty,
      'child interaction cards render',
    );

    // 来源成员与 revision 来自主题投影，不被本地推断补齐。
    expect(find.text('From Approval member'), findsOneWidget);
    expect(find.text('From QA member'), findsOneWidget);
    expect(find.text('Revision 7'), findsOneWidget);
    expect(find.text('Revision 4'), findsOneWidget);
    expect(transport.readCalls, 0, reason: '挂载与决议都不再发起查询');

    // 审批：决定经主会话提交，host/revision 原样来自投影。
    await tester.tap(
      find.descendant(
        of: find.byKey(StudioDriverKeys.childInteractionCard('interaction-a')),
        matching: find.byKey(StudioDriverKeys.toolApprove),
      ),
    );
    await pumpClientUntil(
      tester,
      () => transport.decisions.isNotEmpty,
      'approve',
    );
    final approvalDecision = transport.decisions.last;
    expect(approvalDecision.host, _rootId);
    expect(approvalDecision.interactionId, 'interaction-a');
    expect(approvalDecision.revision, 7);
    expect(approvalDecision.resolution, isA<ToolApprovalResolutionCommand>());
    await pumpClientUntil(
      tester,
      () => find
          .byKey(const ValueKey('child-interaction-notice-interaction-a'))
          .evaluate()
          .isNotEmpty,
      'approval notice',
    );
    expect(
      find.text(
        'The original permission wait is decided. The original call may continue when it was approved, and is not executed when it was denied.',
      ),
      findsOneWidget,
      reason: '审批文案必须区分原权限已决议与原调用可能继续',
    );
    expect(
      find.textContaining('waiting for the main agent to schedule'),
      findsNothing,
      reason: '审批不得写成等待重新调度',
    );
    // canonical 确认后才从“已受理、等待确认”切换为成功通知。
    expect(
      find.byKey(const ValueKey('child-interaction-accepted-interaction-a')),
      findsNothing,
    );
    expect(
      find.text(
        'The decision was accepted. Waiting for the session to confirm it.',
      ),
      findsNothing,
    );
    expect(
      find.byKey(StudioDriverKeys.childInteractionCard('interaction-a')),
      findsNothing,
    );

    // 普通问题：答案保存，是否继续由主智能体决定。
    await tester.tap(find.byKey(StudioDriverKeys.userInputSubmit));
    await pumpClientUntil(
      tester,
      () => transport.decisions.length == 2,
      'answer question',
    );
    final questionDecision = transport.decisions.last;
    expect(questionDecision.host, _rootId);
    expect(questionDecision.interactionId, 'interaction-q');
    expect(questionDecision.revision, 4);
    expect(questionDecision.resolution, isA<UserInputResolutionCommand>());
    await pumpClientUntil(
      tester,
      () => find
          .byKey(const ValueKey('child-interaction-notice-interaction-q'))
          .evaluate()
          .isNotEmpty,
      'answer notice',
    );
    expect(
      find.text(
        'The answer is saved. The main agent decides whether this member continues.',
      ),
      findsOneWidget,
    );

    // 主题与决议都不激活 child 会话，也不为它建立草稿。
    for (final childId in [_questionChild, _approvalChild, _staleChild]) {
      expect(fixture.graph.client.drafts.existingComposer(childId), isNull);
      expect(
        fixture.graph.client.conversations.sessionStates.map(
          (state) => state.threadId,
        ),
        isNot(contains(childId)),
      );
    }
    await _close(tester, fixture);
  });

  testWidgets('决定被拒绝时显示 typed 原因并保留卡片', (tester) async {
    final fixture = await _fixture(tester);
    fixture.transport.respondError = const StudioFailure(
      code: StudioFailureCode.conflict,
      message: 'raw interaction conflict',
      retryable: false,
      correlationId: 'child-interaction-stale',
      reason: StudioFailureReason.staleInteraction,
    );
    await _pump(tester, fixture);
    final transport = fixture.transport;
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-s'))
          .evaluate()
          .isNotEmpty,
      'stale card renders',
    );
    await tester.tap(
      find.descendant(
        of: find.byKey(StudioDriverKeys.childInteractionCard('interaction-s')),
        matching: find.byKey(StudioDriverKeys.toolApprove),
      ),
    );
    await pumpClientUntil(
      tester,
      () => find
          .byKey(const ValueKey('child-interaction-failure-interaction-s'))
          .evaluate()
          .isNotEmpty,
      'stale failure visible',
    );
    expect(
      find.text(
        'The decision was not accepted: This interaction was already updated. Open it again.',
      ),
      findsOneWidget,
    );
    expect(
      find.byKey(StudioDriverKeys.childInteractionCard('interaction-s')),
      findsOneWidget,
      reason: '未被接受的决定不清除原卡片',
    );
    expect(transport.readCalls, 0, reason: '决定失败不触发回查，等待主题事实');
    await _close(tester, fixture);
  });

  testWidgets('受理但 canonical 未确认时不宣告已保存或已决议', (tester) async {
    final fixture = await _fixture(tester);
    fixture.transport.keepAfterDecision = true;
    final gate = Completer<void>();
    addTearDown(() {
      if (!gate.isCompleted) gate.complete();
    });
    fixture.transport.decisionGate = gate;
    await _pump(tester, fixture);
    final transport = fixture.transport;
    final currentApprove = find.descendant(
      of: find.byKey(StudioDriverKeys.childInteractionCard('interaction-a')),
      matching: find.byKey(StudioDriverKeys.toolApprove),
    );
    final otherApprove = find.descendant(
      of: find.byKey(StudioDriverKeys.childInteractionCard('interaction-s')),
      matching: find.byKey(StudioDriverKeys.toolApprove),
    );
    final currentDeny = find.descendant(
      of: find.byKey(StudioDriverKeys.childInteractionCard('interaction-a')),
      matching: find.byKey(StudioDriverKeys.toolDeny),
    );
    final otherDeny = find.descendant(
      of: find.byKey(StudioDriverKeys.childInteractionCard('interaction-s')),
      matching: find.byKey(StudioDriverKeys.toolDeny),
    );
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-a'))
          .evaluate()
          .isNotEmpty,
      'approval card renders',
    );
    expect(
      find.byKey(StudioDriverKeys.childInteractionCard('interaction-s')),
      findsOneWidget,
    );
    expect(tester.widget<FilledButton>(otherApprove).onPressed, isNotNull);
    await tester.tap(currentApprove);
    await pumpClientUntil(
      tester,
      () =>
          transport.decisions.length == 1 &&
          find
              .byKey(const ValueKey('child-interaction-awaiting-interaction-a'))
              .evaluate()
              .isNotEmpty,
      'approval pending before transport response',
    );
    expect(
      find.byKey(const ValueKey('child-interaction-accepted-interaction-a')),
      findsNothing,
    );
    expect(tester.widget<FilledButton>(currentApprove).onPressed, isNull);
    expect(tester.widget<FilledButton>(otherApprove).onPressed, isNull);
    expect(tester.widget<TextButton>(currentDeny).onPressed, isNull);
    expect(tester.widget<TextButton>(otherDeny).onPressed, isNull);
    await tester.tap(currentApprove);
    await tester.tap(otherApprove);
    await tester.pump();
    expect(transport.decisions.length, 1, reason: '在途期间不能重复派发或派发其他交互');
    gate.complete();
    await pumpClientUntil(
      tester,
      () =>
          fixture.graph.client.mutations
              .latest('interaction:$_rootId')
              ?.state
              .value
              .receipt !=
          null,
      'decision receipt received',
    );
    final operation = fixture.graph.client.mutations
        .latest('interaction:$_rootId')!
        .state
        .value;
    expect(operation.id, transport.decisions.single.operationId);
    expect(operation.receipt!.operationId, operation.id);
    expect(operation.receipt!.requiresIdentityObservation, isTrue);
    expect(operation.observed, isFalse);
    expect(operation.failurePhase, isNull);
    expect(
      fixture
          .graph
          .client
          .threadCommands
          .state
          .commands['interaction:$_rootId']
          ?.accepted,
      isTrue,
      reason: '真实回执已受理而 canonical 尚未确认，命令看板必须发布受理事实',
    );
    await pumpClientUntil(
      tester,
      () => find
          .byKey(const ValueKey('child-interaction-accepted-interaction-a'))
          .evaluate()
          .isNotEmpty,
      'approval accepted',
    );
    // 受理回执到达，但集合投影仍保留原 pending 触：不显示成功说明。
    await pumpClientUntil(
      tester,
      () => find
          .byKey(const ValueKey('child-interaction-awaiting-interaction-a'))
          .evaluate()
          .isNotEmpty,
      'awaiting canonical confirmation',
    );
    await tester.pump();
    expect(
      find.byKey(const ValueKey('child-interaction-notice-interaction-a')),
      findsNothing,
      reason: '命令受理不等于已保存/已决议',
    );
    expect(
      find.textContaining('The original permission wait is decided'),
      findsNothing,
    );
    expect(
      find.byKey(StudioDriverKeys.childInteractionCard('interaction-a')),
      findsOneWidget,
      reason: '未确认前保留卡片',
    );
    // 中间态同时有文字与进度指示，且文字只表达“已受理、等待确认”。
    expect(
      find.byKey(const ValueKey('child-interaction-accepted-interaction-a')),
      findsOneWidget,
    );
    expect(
      find.text(
        'The decision was accepted. Waiting for the session to confirm it.',
      ),
      findsOneWidget,
    );
    expect(
      find.textContaining('saved'),
      findsNothing,
      reason: '等待确认期间不出现“已保存”',
    );
    expect(
      tester
          .widget<FilledButton>(
            find.descendant(
              of: find.byKey(
                StudioDriverKeys.childInteractionCard('interaction-a'),
              ),
              matching: find.byKey(StudioDriverKeys.toolApprove),
            ),
          )
          .onPressed,
      isNull,
      reason: '等待确认期间禁止重复提交',
    );
    expect(
      tester.widget<FilledButton>(otherApprove).onPressed,
      isNull,
      reason: '受理但未确认期间同一宿主的其他决定仍被阻塞',
    );
    expect(tester.widget<TextButton>(otherDeny).onPressed, isNull);
    await tester.tap(otherApprove);
    await tester.pump();
    expect(transport.decisions.length, 1);
    expect(transport.readCalls, 0);
    await _close(tester, fixture);
  });

  testWidgets('决议后集合仍未确认期间不宣告成功', (tester) async {
    final fixture = await _fixture(tester);
    fixture.transport.keepAfterDecision = true;
    await _pump(tester, fixture);
    final transport = fixture.transport;
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-a'))
          .evaluate()
          .isNotEmpty,
      'approval card renders',
    );
    await tester.tap(
      find.descendant(
        of: find.byKey(StudioDriverKeys.childInteractionCard('interaction-a')),
        matching: find.byKey(StudioDriverKeys.toolApprove),
      ),
    );
    await pumpClientUntil(
      tester,
      () =>
          fixture.graph.client.mutations
              .latest('interaction:$_rootId')
              ?.state
              .value
              .receipt !=
          null,
      'decision receipt received',
    );
    final operation = fixture.graph.client.mutations
        .latest('interaction:$_rootId')!
        .state
        .value;
    expect(operation.id, transport.decisions.single.operationId);
    expect(operation.receipt!.operationId, operation.id);
    expect(operation.receipt!.requiresIdentityObservation, isTrue);
    expect(operation.observed, isFalse);
    expect(operation.failurePhase, isNull);
    expect(
      fixture
          .graph
          .client
          .threadCommands
          .state
          .commands['interaction:$_rootId']
          ?.accepted,
      isTrue,
      reason: '集合未确认不能抹去已受理回执',
    );
    // 等待确认的进度指示是持续动画，用固定帧推进而不是 pumpAndSettle。
    await tester.pump();
    expect(
      find.byKey(const ValueKey('child-interaction-load-failure')),
      findsNothing,
      reason: '主题通道正常，不出现读取失败',
    );
    expect(
      find.byKey(const ValueKey('child-interaction-notice-interaction-a')),
      findsNothing,
    );
    expect(
      find.byKey(const ValueKey('child-interaction-awaiting-interaction-a')),
      findsOneWidget,
      reason: '未确认的决定保持等待状态',
    );
    expect(
      find.text(
        'The decision was accepted. Waiting for the session to confirm it.',
      ),
      findsOneWidget,
    );
    expect(transport.readCalls, 0);
    await _close(tester, fixture);
  });

  testWidgets('初次订阅失败后可经主题重试恢复', (tester) async {
    final fixture = await _fixture(
      tester,
      configure: (transport) {
        // The first subscription happens while the fixture selects the root;
        // inject the transport failure before that demand starts.
        transport.failTopicFrom = 1;
        transport.topicError = const StudioFailure(
          code: StudioFailureCode.unavailable,
          message: 'child interactions unavailable',
          retryable: true,
          correlationId: 'child-observation-test',
        );
      },
    );
    await _pump(tester, fixture);
    final transport = fixture.transport;
    await _waitForTopicExhaustion(tester, fixture, firstSubscription: 1);
    expect(
      fixture.graph.client
          .existingChildInteractions(_rootId)
          ?.state
          .canonical
          .sync
          .phase,
      DomainSyncPhase.failed,
      reason: '失败行必须来自真实重试预算耗尽，而不是伪造相位',
    );
    await pumpClientUntil(
      tester,
      () => find
          .byKey(const ValueKey('child-interaction-load-failure'))
          .evaluate()
          .isNotEmpty,
      'initial topic failure',
    );
    expect(
      find.byKey(const ValueKey('child-interaction-retry')),
      findsOneWidget,
    );
    expect(
      find.textContaining('Child interactions could not be read'),
      findsOneWidget,
    );
    expect(transport.readCalls, 0);

    transport.topicError = null;
    transport.failTopicFrom = null;
    await tester.tap(find.byKey(const ValueKey('child-interaction-retry')));
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-a'))
          .evaluate()
          .isNotEmpty,
      'retry lists interactions',
    );
    expect(
      find.byKey(const ValueKey('child-interaction-load-failure')),
      findsNothing,
    );
    expect(transport.readCalls, 0, reason: '重试走主题订阅，不是查询');
    await _close(tester, fixture);
  });

  testWidgets('A→B→A 旧失败不回显，返回页面经主题基线恢复', (tester) async {
    final fixture = await _fixture(tester);
    final transport = fixture.transport;
    final client = fixture.graph.client;
    const hostB = 'thread-alt';
    final metadata = client.threadDirectory.observeThread(hostB);
    final metadataState = await pumpClientFuture(
      tester,
      metadata.state.waitFor((state) => state.frame != null),
      'alternate thread metadata',
    );
    expect(metadataState.frame?.row?.threadId, hostB);
    await _pump(tester, fixture);
    await pumpClientFuture(tester, metadata.release(), 'release metadata');
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-a'))
          .evaluate()
          .isNotEmpty,
      'initial A baseline',
    );

    // B 页面：脚本文集经 B 主题基线交付。
    transport.summaries = const [_alternateSummary];
    await pumpClientFuture(
      tester,
      client.directoryCommands.selectThread(hostB),
      'select B in the visible conversation page',
    );
    await _pump(tester, fixture, host: hostB);
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-alt'))
          .evaluate()
          .isNotEmpty,
      'B baseline',
    );
    expect(find.text('From Alternate member'), findsOneWidget);
    // 页面份额的释放跨越真实事件循环缝隙：用官方 runAsync 排干 native 取消
    // 链，直到 idle 真正撤销 A 的本代资格，才允许返回 A。
    for (var drain = 0; drain < 8; drain++) {
      if (fixture.graph.client
              .existingChildInteractions(_rootId)
              ?.state
              .hasCurrentBaseline ==
          false) {
        break;
      }
      await tester.runAsync(() => Future<void>.delayed(Duration.zero));
      await tester.pump();
    }
    expect(
      fixture.graph.client
          .existingChildInteractions(_rootId)
          ?.state
          .hasCurrentBaseline,
      isFalse,
      reason: 'A 离开页面后 idle 必须撤销展示资格，返回页面不借旧卡',
    );

    // 返回 A 时订阅失败：失败来自真实 topic 状态，而不是查询错误。
    final firstFailedSubscription = transport.topicSubscriptions + 1;
    transport.topicError = const StudioFailure(
      code: StudioFailureCode.unavailable,
      message: 'current A2 failure',
      retryable: true,
      correlationId: 'child-observation-test',
    );
    await pumpClientFuture(
      tester,
      client.directoryCommands.selectThread(_rootId),
      'return to A in the visible conversation page',
    );
    await _pump(tester, fixture);
    await _waitForTopicExhaustion(
      tester,
      fixture,
      firstSubscription: firstFailedSubscription,
    );
    expect(
      fixture.graph.client
          .existingChildInteractions(_rootId)
          ?.state
          .canonical
          .sync
          .phase,
      DomainSyncPhase.failed,
    );
    await pumpClientUntil(
      tester,
      () => find
          .byKey(const ValueKey('child-interaction-load-failure'))
          .evaluate()
          .isNotEmpty,
      'A2 failure',
    );
    expect(
      find.byKey(StudioDriverKeys.childInteractionCard('interaction-a')),
      findsNothing,
    );

    // 离线窗口内集合演进：重试后的新基线覆盖最后已知值。
    transport.topicError = null;
    transport.publishChildInteractions(_rootId, [
      const ChildInteractionSummary(
        childThreadId: _staleChild,
        interactionId: 'interaction-s',
        kind: InteractionKind.toolApproval,
        revision: 2,
        interaction: _stale,
      ),
    ]);
    await tester.tap(find.byKey(const ValueKey('child-interaction-retry')));
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-s'))
          .evaluate()
          .isNotEmpty,
      'A2 retry card',
    );
    expect(find.text('From Stale member'), findsOneWidget);
    expect(
      find.byKey(const ValueKey('child-interaction-load-failure')),
      findsNothing,
    );
    expect(
      find.byKey(StudioDriverKeys.childInteractionCard('interaction-a')),
      findsNothing,
    );
    expect(transport.readCalls, 0, reason: '换代与重试都不发起查询');
    expect(transport.decisions, isEmpty);
    await _close(tester, fixture);
  });

  testWidgets('迟到的决议完成不污染已切换的主会话', (tester) async {
    final fixture = await _fixture(tester);
    final transport = fixture.transport;
    final gate = Completer<void>();
    addTearDown(() {
      if (!gate.isCompleted) gate.complete();
    });
    transport.decisionGate = gate;
    const hostA = _rootId;
    const hostB = 'thread-alt';
    final client = fixture.graph.client;
    final metadata = client.threadDirectory.observeThread(hostB);
    final metadataState = await pumpClientFuture(
      tester,
      metadata.state.waitFor((state) => state.frame != null),
      'host B metadata',
    );
    expect(metadataState.frame?.row?.threadId, hostB);
    await _pump(tester, fixture);
    await pumpClientFuture(
      tester,
      metadata.release(),
      'release host B metadata',
    );
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-a'))
          .evaluate()
          .isNotEmpty,
      'host A canonical card',
    );
    await tester.tap(
      find.descendant(
        of: find.byKey(StudioDriverKeys.childInteractionCard('interaction-a')),
        matching: find.byKey(StudioDriverKeys.toolApprove),
      ),
    );
    await pumpClientUntil(
      tester,
      () => transport.decisions.length == 1,
      'host A decision started',
    );
    expect(transport.decisions.single.host, hostA);

    // B 的集合与卡片来自 B 主题基线，而非手工传入。
    transport.summaries = const [_alternateSummary];
    client.conversations.setVisibleThread(hostB);
    await _pump(tester, fixture, host: hostB);
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-alt'))
          .evaluate()
          .isNotEmpty,
      'host B canonical card',
    );
    final approveB = find.descendant(
      of: find.byKey(StudioDriverKeys.childInteractionCard('interaction-alt')),
      matching: find.byKey(StudioDriverKeys.toolApprove),
    );
    expect(tester.widget<FilledButton>(approveB).onPressed, isNotNull);

    // A 的决议在切走后完成：命令与观察仍按原宿主收束，不污染 B 页面。
    gate.complete();
    await pumpClientUntil(
      tester,
      () => transport.respondCompletions == 1,
      'host A decision completes',
    );
    await pumpClientUntil(
      tester,
      () =>
          client.mutations.latest('interaction:$hostA')?.state.value.observed ==
          true,
      'host A decision observed away from its page',
    );
    await tester.pump();
    expect(
      find.byKey(const ValueKey('child-interaction-notice-interaction-a')),
      findsNothing,
    );
    expect(
      find.byKey(const ValueKey('child-interaction-accepted-interaction-a')),
      findsNothing,
    );
    expect(
      find.textContaining('Waiting for the session to confirm'),
      findsNothing,
    );
    expect(
      find.textContaining('The original permission wait is decided'),
      findsNothing,
    );
    expect(
      find.byKey(StudioDriverKeys.childInteractionCard('interaction-alt')),
      findsOneWidget,
    );

    transport.decisionGate = null;
    await tester.tap(approveB);
    await pumpClientUntil(
      tester,
      () => transport.decisions.length == 2,
      'host B decision submitted',
    );
    expect(transport.decisions.last.host, hostB);
    expect(transport.decisions.last.interactionId, 'interaction-alt');
    expect(transport.decisions.last.revision, 9);
    await pumpClientUntil(
      tester,
      () => find
          .byKey(const ValueKey('child-interaction-notice-interaction-alt'))
          .evaluate()
          .isNotEmpty,
      'host B canonical confirmation',
    );
    expect(
      find.byKey(const ValueKey('child-interaction-notice-interaction-alt')),
      findsOneWidget,
    );
    expect(transport.readCalls, 0);
    await _close(tester, fixture);
  });

  testWidgets('child 计划请求不作为主会话可决议卡片出现', (tester) async {
    final fixture = await _fixture(tester);
    fixture.transport.summaries = const [
      ChildInteractionSummary(
        childThreadId: _staleChild,
        interactionId: 'interaction-p',
        kind: InteractionKind.userInput,
        revision: 1,
        interaction: _childPlan,
      ),
    ];
    await _pump(tester, fixture);
    await pumpClientUntil(
      tester,
      () =>
          fixture.graph.client
              .existingChildInteractions(_rootId)
              ?.state
              .canonical
              .loaded ==
          true,
      'child plan projection delivered',
    );
    await tester.pump();
    expect(
      find.byKey(StudioDriverKeys.childInteractionCard('interaction-p')),
      findsNothing,
      reason: '子计划是诊断事实，不能转成可决议卡片',
    );
    expect(fixture.transport.decisions, isEmpty);
    expect(fixture.transport.readCalls, 0);
    await _close(tester, fixture);
  });

  testWidgets('来源成员可确认时直达其会话，且不提交任何决议', (tester) async {
    final fixture = await _fixture(
      tester,
      configure: (transport) {
        transport.extraMembers = [_reviewerMember()];
        // 首次订阅在选定根会话时就已投递基线，交互集合必须在订阅前排定。
        transport.summaries = const [
          ChildInteractionSummary(
            childThreadId: _reviewerChild,
            interactionId: 'interaction-r',
            kind: InteractionKind.toolApproval,
            revision: 3,
            interaction: _reviewerApproval,
          ),
        ];
      },
    );
    await _pump(tester, fixture);
    final source = find.byKey(
      const ValueKey('child-interaction-source-interaction-r'),
    );
    await pumpClientUntil(
      tester,
      () => source.evaluate().isNotEmpty,
      'source entry renders',
    );
    expect(
      find.descendant(of: source, matching: find.byType(TextButton)),
      findsOneWidget,
      reason: '能确认的来源成员给直达入口',
    );
    expect(
      find.descendant(of: source, matching: find.textContaining('From ')),
      findsOneWidget,
      reason: '直达入口仍然说明来源是谁',
    );

    await tester.tap(
      find.descendant(of: source, matching: find.byType(TextButton)),
    );
    await pumpClientUntil(
      tester,
      () =>
          fixture.graph.client.selection.state.selectedThreadId ==
          _reviewerChild,
      'member session selected',
    );
    expect(fixture.transport.decisions, isEmpty, reason: '直达来源不提交任何待决交互的决议');
    expect(fixture.transport.readCalls, 0);
    await _close(tester, fixture);
  });

  testWidgets('来源身份无法确认时只保留只读标识', (tester) async {
    final fixture = await _fixture(
      tester,
      configure: (transport) => transport.summaries = const [
        ChildInteractionSummary(
          childThreadId: _unknownChild,
          interactionId: 'interaction-u',
          kind: InteractionKind.toolApproval,
          revision: 1,
          interaction: _unknownApproval,
        ),
      ],
    );
    await _pump(tester, fixture);
    await pumpClientUntil(
      tester,
      () => find
          .byKey(StudioDriverKeys.childInteractionCard('interaction-u'))
          .evaluate()
          .isNotEmpty,
      'unknown source card renders',
    );
    expect(
      find.byKey(const ValueKey('child-interaction-source-interaction-u')),
      findsNothing,
      reason: '无法确认成员身份时不给出直达入口',
    );
    expect(find.text('From $_unknownChild'), findsOneWidget);
    await _close(tester, fixture);
  });

  testWidgets('来源会话打不开时保留提示且不切换会话', (tester) async {
    final fixture = await _fixture(
      tester,
      configure: (transport) => transport.summaries = const [
        ChildInteractionSummary(
          childThreadId: _questionChild,
          interactionId: 'interaction-q',
          kind: InteractionKind.userInput,
          revision: 4,
          interaction: _question,
        ),
      ],
    );
    await _pump(tester, fixture);
    final source = find.byKey(
      const ValueKey('child-interaction-source-interaction-q'),
    );
    await pumpClientUntil(
      tester,
      () => source.evaluate().isNotEmpty,
      'source entry renders',
    );
    await tester.tap(
      find.descendant(of: source, matching: find.byType(TextButton)),
    );
    await pumpClientUntil(
      tester,
      () => find.byType(SnackBar).evaluate().isNotEmpty,
      'failure hint visible',
    );
    expect(find.textContaining(_questionChild), findsOneWidget);
    expect(
      fixture.graph.client.selection.state.selectedThreadId,
      _rootId,
      reason: '打不开来源会话时不切换当前会话',
    );
    expect(fixture.transport.decisions, isEmpty);
    await _close(tester, fixture);
  });
}
