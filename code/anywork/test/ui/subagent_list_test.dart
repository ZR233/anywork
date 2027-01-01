import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/agent_info/agent_info_views.dart';
import 'package:anywork/src/features/agent_info/view_models/subagent_list_view_model.dart';
import 'package:anywork/src/features/agent_info/widgets/subagent_cat.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

StudioAgentView _agent(
  String id, {
  String? parent = 'root',
  String session = 'search',
  String role = 'explorer',
  String? task,
  NewThreadModelRoute? route,
  StudioAgentState state = const IdleStudioAgent(),
  AgentExecutionPhase? phase,
  bool scheduled = false,
  StudioAgentActivity? activity,
}) => StudioAgentView(
  agentId: id,
  frozenModel: route,
  sessionId: session,
  threadId: 'thread-$id',
  parentAgentId: parent,
  task: task ?? '任务 $id',
  role: role,
  summary: '摘要 $id',
  delegationMode: DelegationMode.profile,
  delegationPreference: DelegationPreference.balanced,
  activity:
      activity ??
      NativeStudioAgentActivity(
        state: state,
        execution: phase == null
            ? null
            : AgentExecutionView(id: 'run', phase: phase),
        awaitingScheduling: scheduled,
      ),
  updatedAt: DateTime.utc(2026),
);

final _root = _agent('root', parent: null, role: 'root');

SubagentListData _list(
  List<StudioAgentView> agents, {
  bool current = true,
  List<ChildInteractionSummary> interactions = const [],
}) => subagentListData(
  threadId: _root.threadId,
  agents: [_root, ...agents],
  current: current,
  interactions: interactions,
);

void main() {
  test('subagent model details show a current account name, never its ID', () {
    final route = NewThreadModelRoute(
      accountId: 'account-1',
      modelId: 'model-1',
    );
    final root = _agent('root', parent: null, role: 'root', route: route);

    final named = subagentListData(
      threadId: root.threadId,
      agents: [root],
      nativeAccountNames: const {'account-1': 'Friendly account'},
    ).members.single;
    expect(named.modelIdentity?.account, 'Friendly account');

    final unnamed = subagentListData(
      threadId: root.threadId,
      agents: [root],
    ).members.single;
    expect(unnamed.modelIdentity?.account, isEmpty);
  });

  test(
    'member projection separates activity, close intent and stop target',
    () {
      final native = _agent(
        'native',
        activity: const NativeStudioAgentActivity(
          state: IdleStudioAgent(),
          execution: AgentExecutionView(
            id: 'native-run',
            phase: AgentExecutionPhase.preparing,
          ),
          canStop: true,
        ),
      ).memberProjection;
      expect(native.status, AgentMemberStatus.preparing);
      expect(native.stopTarget?.executionId, 'native-run');
      expect(native.closeState, AgentMemberCloseState.open);

      final frozenOnly = _agent(
        'frozen-only',
        activity: const NativeStudioAgentActivity(
          state: RunningStudioAgent('turn'),
          canStop: true,
        ),
      ).memberProjection;
      expect(frozenOnly.canSubmitFrozenStop, isTrue);
      expect(frozenOnly.stopTarget, isNull);

      final unqualified = _agent(
        'unqualified',
        activity: const NativeStudioAgentActivity(
          state: RunningStudioAgent('turn'),
          execution: AgentExecutionView(
            id: 'not-stoppable',
            phase: AgentExecutionPhase.running,
          ),
        ),
      ).memberProjection;
      expect(unqualified.status, AgentMemberStatus.running);
      expect(unqualified.stopTarget, isNull);

      final acpUnknown = _agent(
        'acp-unknown',
        activity: const AcpStudioAgentActivity(explicitlyClosed: false),
      ).memberProjection;
      expect(acpUnknown.status, AgentMemberStatus.unknown);
      expect(acpUnknown.stopTarget, isNull);

      final external = _agent(
        'acp-running',
        activity: const AcpStudioAgentActivity(explicitlyClosed: false),
      );
      final idle = projectAgentMember(
        external,
        directoryRow: _externalRow(external, null),
      );
      expect(idle.status, AgentMemberStatus.idle);
      expect(idle.stopTarget, isNull);
      final active = _externalRow(external, AcpDirectoryActivity.running);
      final acpRunning = projectAgentMember(external, directoryRow: active);
      expect(acpRunning.status, AgentMemberStatus.running);
      expect(acpRunning.stopTarget, isNull);

      final staleExternal = projectAgentMember(
        external,
        isCurrent: false,
        directoryRow: active,
      );
      expect(staleExternal.status, AgentMemberStatus.unknown);
      expect(
        projectAgentMember(
          external,
          directoryRow: _externalRow(_root, null),
        ).status,
        AgentMemberStatus.unknown,
      );

      final acpStopping = projectAgentMember(
        external,
        directoryRow: _externalRow(external, AcpDirectoryActivity.cancelling),
      );
      expect(acpStopping.status, AgentMemberStatus.stopping);
      expect(acpStopping.stopTarget, isNull);

      final closeRequested = _agent(
        'acp-close',
        activity: const AcpStudioAgentActivity(explicitlyClosed: true),
      ).memberProjection;
      expect(closeRequested.status, AgentMemberStatus.closeRequested);
      expect(closeRequested.closeState, AgentMemberCloseState.requested);
      expect(closeRequested.stopTarget, isNull);

      for (final (progress, expected) in [
        (ThreadStatusView.closing, AgentMemberStatus.closing),
        (ThreadStatusView.closeFailed, AgentMemberStatus.closeFailed),
        (ThreadStatusView.closed, AgentMemberStatus.closed),
      ]) {
        final member = _agent(
          'acp-progress',
          activity: AcpStudioAgentActivity(
            explicitlyClosed: true,
            closeStatus: progress,
          ),
        );
        expect(member.memberProjection.status, expected);
        expect(member.memberProjection.canSubmit, isFalse);
        expect(member.memberProjection.stopTarget, isNull);
        expect(
          _list([member]).closed,
          hasLength(progress == ThreadStatusView.closed ? 1 : 0),
        );
      }

      final closing = _agent(
        'native-closing',
        activity: const NativeStudioAgentActivity(
          state: ClosingStudioAgent(),
          execution: AgentExecutionView(
            id: 'closing-run',
            phase: AgentExecutionPhase.running,
          ),
          canStop: true,
        ),
      ).memberProjection;
      expect(closing.status, AgentMemberStatus.closing);
      expect(closing.closeState, AgentMemberCloseState.closing);
      expect(closing.canSubmitFrozenStop, isFalse);
      expect(closing.stopTarget, isNull);

      final staleScheduled = projectAgentMember(
        _agent(
          'stale-scheduled',
          activity: const NativeStudioAgentActivity(
            state: RunningStudioAgent('old-turn'),
            execution: AgentExecutionView(
              id: 'old-run',
              phase: AgentExecutionPhase.running,
            ),
            canStop: true,
            awaitingScheduling: true,
          ),
        ),
        isCurrent: false,
      );
      expect(staleScheduled.status, AgentMemberStatus.unknown);
      expect(staleScheduled.canSubmitFrozenStop, isFalse);
      expect(staleScheduled.stopTarget, isNull);

      final cleaned = _agent(
        'native-closed',
        activity: const NativeStudioAgentActivity(state: ClosedStudioAgent()),
      ).memberProjection;
      expect(cleaned.status, AgentMemberStatus.closed);
      expect(cleaned.closeState, AgentMemberCloseState.closed);
    },
  );

  testWidgets('main section omits the conversation title and absent metadata', (
    tester,
  ) async {
    for (final (model, effort, label) in [
      ('GPT-5.4', 'high', 'GPT-5.4 · 高推理强度'),
      ('GPT-5.4', ' ', 'GPT-5.4'),
      ('', 'medium', '中等推理强度'),
      ('', null, null),
    ]) {
      final root = _agent(
        'root',
        parent: null,
        route: model.isEmpty && effort == null
            ? null
            : NewThreadModelRoute(
                accountId: 'account',
                modelId: model,
                effort: effort,
              ),
      );
      await tester.pumpWidget(
        _view(subagentListData(threadId: root.threadId, agents: [root])),
      );
      expect(find.text('主智能体'), findsOneWidget);
      expect(find.text(root.task), findsNothing);
      expect(find.textContaining('子智能体'), findsNothing);
      if (label != null) {
        expect(find.text(label), findsOneWidget);
      } else {
        expect(
          find.byKey(StudioDriverKeys.agentModel(root.threadId)),
          findsNothing,
        );
      }
    }
  });

  testWidgets(
    'status changes reorder children while keeping main and current identities',
    (tester) async {
      Future<void> render(String idle) => tester.pumpWidget(
        _view(
          subagentListData(
            threadId: 'thread-b',
            agents: [
              _root,
              for (final id in ['a', 'b', 'c'])
                _agent(
                  id,
                  state: id == idle
                      ? const IdleStudioAgent()
                      : const RunningStudioAgent('t'),
                ),
            ],
          ),
        ),
      );
      await render('b');
      expect(find.text('子智能体 · 3'), findsOneWidget);
      double top(String text) => tester.getTopLeft(find.text(text)).dy;
      expect(top('主智能体'), lessThan(top('子智能体 · 3')));
      expect(top('任务 a'), lessThan(top('任务 c')));
      expect(top('任务 c'), lessThan(top('任务 b')));
      await render('a');
      expect(top('任务 b'), lessThan(top('任务 c')));
      expect(top('任务 c'), lessThan(top('任务 a')));
      // 当前成员行不重复加载，但仍可单独打开详情。
      expect(
        tester
            .widget<InkWell>(find.byKey(const ValueKey('agent-enter-thread-b')))
            .onTap,
        isNull,
      );
      expect(
        find.byKey(const ValueKey('agent-details-thread-b')),
        findsOneWidget,
      );
    },
  );

  test('creation identity survives cold reconstruction, changed task, role, order and phase', () {
    final initial = _list([_agent('agent-5'), _agent('other')]);
    final reopened = _list([
      _agent('other'),
      _agent(
        'agent-5',
        task: '新任务',
        role: 'reviewer',
        phase: AgentExecutionPhase.running,
      ),
    ]);
    final cat = initial.members[1].appearance;
    expect(cat, (breed: 0, coat: 3, hat: 1, collar: 2, dye: 5, offset: 4));
    expect(reopened.members[1].appearance, cat);
    expect(reopened.members[1].action, CatAction.read);
    expect(reopened.members.last.appearance, isNot(cat));
    expect(catAppearance('other-session', 'agent-5'), isNot(cat));
  });

  test('a child sees the whole session once, including siblings and detached members', () {
    final rows = [
      _root,
      _agent('grandchild', parent: 'child'),
      _agent('sibling'),
      _agent('foreign', parent: 'child', session: 'other'),
      _agent('orphan', parent: 'unknown'),
      _agent('child'),
      _agent('nested', parent: 'grandchild'),
      _agent('nested', parent: 'grandchild'),
    ];
    final data = subagentListData(threadId: 'thread-child', agents: rows);
    expect(data.members.map((row) => row.task), [
      '任务 root',
      '任务 sibling',
      '任务 child',
      '任务 grandchild',
      '任务 nested',
      '任务 orphan',
    ]);
    expect(
      data.members.singleWhere((row) => row.current).threadId,
      'thread-child',
    );
    expect(data.members[4].parentTask, '任务 grandchild');
    expect(subagentListData(threadId: 'missing', agents: rows).isEmpty, isTrue);
  });

  test('only current running executions work, stopped and external states remain distinct', () {
    const running = RunningStudioAgent('turn');
    const waiting = WaitingInteractionStudioAgent('turn', 'interaction');
    final data = _list([
      _agent('prepare', phase: AgentExecutionPhase.preparing),
      _agent(
        'save',
        state: running,
        phase: AgentExecutionPhase.awaitingStorage,
      ),
      _agent('schedule', scheduled: true),
      _agent('stop', state: waiting, phase: AgentExecutionPhase.stopping),
      _agent('closing', state: const ClosingStudioAgent()),
      _agent('failed', state: const CloseFailedStudioAgent()),
      _agent('closed', state: const ClosedStudioAgent()),
      _agent(
        'external',
        activity: const AcpStudioAgentActivity(explicitlyClosed: false),
      ),
      _agent(
        'requested',
        activity: const AcpStudioAgentActivity(explicitlyClosed: true),
      ),
    ]);
    expect(data.members.skip(1).map((row) => row.status), [
      SubagentStatus.closeFailed,
      SubagentStatus.preparing,
      SubagentStatus.awaitingStorage,
      SubagentStatus.scheduled,
      SubagentStatus.stopping,
      SubagentStatus.closing,
      SubagentStatus.closeRequested,
      SubagentStatus.unknown,
    ]);
    expect(data.closed.single.action, CatAction.rest);
    final roles = [
      'explorer',
      'executor',
      'worktree_executor',
      'reviewer',
      'custom',
    ];
    final jobs = [
      for (final role in roles) _agent(role, role: role, state: running),
    ];
    expect(_list(jobs).members.skip(1).map((row) => row.action), [
      CatAction.search,
      CatAction.type,
      CatAction.repair,
      CatAction.read,
      CatAction.write,
    ]);
    expect(
      _list(jobs, current: false).members.skip(1).map((row) => row.action),
      everyElement(CatAction.rest),
    );
  });

  test(
    'ACP rows distinguish known idle, active work and permanent input closure',
    () {
      final member = _agent(
        'acp',
        activity: const AcpStudioAgentActivity(explicitlyClosed: false),
      );
      final closed = _agent(
        'acp',
        activity: const AcpStudioAgentActivity(explicitlyClosed: true),
      );
      SubagentStatus status(
        StudioAgentView agent,
        AcpDirectoryActivity? activity, {
        bool current = true,
      }) => subagentListData(
        threadId: _root.threadId,
        agents: [_root, agent],
        current: current,
        directoryRow: (id) =>
            id == agent.threadId ? _externalRow(agent, activity) : null,
      ).members.last.status;

      expect(status(member, null), SubagentStatus.idle);
      expect(
        status(member, AcpDirectoryActivity.running),
        SubagentStatus.running,
      );
      expect(
        status(member, AcpDirectoryActivity.parked),
        SubagentStatus.parked,
      );
      expect(
        status(member, AcpDirectoryActivity.running, current: false),
        SubagentStatus.unknown,
      );
      expect(
        status(closed, AcpDirectoryActivity.running),
        SubagentStatus.closeRequested,
      );
    },
  );

  test('waiting labels require the same child and interaction', () {
    const waiting = WaitingInteractionStudioAgent('turn', 'interaction');
    final rows = [
      _agent('a', state: waiting),
      _agent('b', state: waiting),
      _agent('c', state: const WaitingInteractionStudioAgent('turn', 'new')),
    ];
    final data = _list(
      rows,
      interactions: [
        for (final (id, kind) in [
          ('a', InteractionKind.userInput),
          ('b', InteractionKind.toolApproval),
          ('c', InteractionKind.toolApproval),
        ])
          ChildInteractionSummary(
            childThreadId: 'thread-$id',
            interactionId: 'interaction',
            kind: kind,
            revision: 1,
            interaction: PendingInteraction(
              id: 'interaction',
              threadId: 'thread-$id',
              turnId: 'turn',
              kind: kind,
              title: '',
              body: '',
            ),
          ),
      ],
    );
    expect(data.members.skip(1).map((row) => row.status), [
      SubagentStatus.input,
      SubagentStatus.approval,
      SubagentStatus.waiting,
    ]);
    expect(
      data.members.skip(1).map((row) => row.action),
      everyElement(CatAction.drink),
    );
  });

  testWidgets(
    'list and individual detail are exclusive, history stays expanded on return',
    (tester) async {
      final active = _agent('work', state: const RunningStudioAgent('t'));
      final idle = _agent('idle');
      final closed = _agent('closed', state: const ClosedStudioAgent());
      await tester.pumpWidget(_view(_list([active, idle, closed])));
      expect(find.text('任务 closed'), findsNothing);
      await tester.tap(find.byKey(const ValueKey('agent-details-thread-work')));
      await tester.pump();
      expect(find.text('摘要 work'), findsOneWidget);
      await tester.pumpWidget(_view(_list([idle, active, closed])));
      expect(find.text('摘要 work'), findsOneWidget);
      expect(find.text('任务 idle'), findsNothing);
      expect(find.text('当前智能体'), findsNothing);
      await tester.tap(find.text('返回列表'));
      await tester.pump();
      await tester.tap(find.byKey(const ValueKey('agent-details-thread-idle')));
      await tester.pump();
      expect(find.text('摘要 work'), findsNothing);
      expect(find.text('摘要 idle'), findsOneWidget);
      await tester.tap(find.text('返回列表'));
      await tester.pump();
      expect(find.text('运行中'), findsOneWidget);
      await tester.tap(find.text('已关闭'));
      await tester.pump();
      expect(find.text('任务 closed'), findsOneWidget);
      await tester.tap(
        find.byKey(const ValueKey('agent-details-thread-closed')),
      );
      await tester.pump();
      expect(find.text('任务 work'), findsNothing);
      await tester.tap(find.text('返回列表'));
      await tester.pump();
      expect(find.text('任务 closed'), findsOneWidget);
      await tester.tap(find.byKey(const ValueKey('agent-details-thread-idle')));
      await tester.pump();
      await tester.pumpWidget(_view(_list([closed])));
      expect(find.text('任务 closed'), findsOneWidget);
    },
  );

  testWidgets('root keeps its cat in the directory and member details', (
    tester,
  ) async {
    final data = subagentListData(
      threadId: 'thread-first',
      agents: [_root, _agent('first')],
    );
    await tester.pumpWidget(_view(data));
    final root = data.members.singleWhere((row) => row.root);
    final avatar = find.descendant(
      of: find.byKey(ValueKey('agent-selection-slot-${root.threadId}')),
      matching: find.byType(SubagentCat),
    );
    expect(tester.widget<SubagentCat>(avatar).appearance, root.appearance);
    await tester.tap(find.byKey(ValueKey('agent-details-${root.threadId}')));
    await tester.pump();
    expect(
      tester.widget<SubagentCat>(find.byType(SubagentCat)).appearance,
      root.appearance,
    );
  });

  testWidgets('a row enters its session while the info button opens details', (
    tester,
  ) async {
    final data = subagentListData(
      threadId: 'thread-first',
      agents: [_root, _agent('first'), _agent('second')],
    );
    final opened = <String>[];
    await tester.pumpWidget(_view(data, onOpen: opened.add));
    // 当前成员不重复加载。
    await tester.tap(find.byKey(const ValueKey('agent-enter-thread-first')));
    await tester.pump();
    expect(opened, isEmpty);
    // 行尾信息按钮单独打开成员详情，不切换会话。
    await tester.tap(find.byKey(const ValueKey('agent-details-thread-first')));
    await tester.pump();
    // 当前成员直接展示当前会话详情，不重建成子成员详情。
    expect(find.text('当前会话详情'), findsOneWidget);
    expect(find.text('摘要 first'), findsNothing);
    expect(opened, isEmpty);
    await tester.tap(find.text('返回列表'));
    await tester.pump();
    // 点击成员行直接进入对应会话。
    await tester.tap(find.byKey(const ValueKey('agent-enter-thread-second')));
    await tester.pump();
    expect(opened, ['thread-second']);
    expect(find.text('摘要 second'), findsNothing);
  });

  testWidgets('returning from details restores the list position', (
    tester,
  ) async {
    final data = _list([
      for (var index = 0; index < 25; index++) _agent('item-$index'),
    ]);
    await tester.pumpWidget(_view(data));
    await tester.tap(find.byKey(const ValueKey('agent-details-thread-root')));
    await tester.pump();
    expect(find.text('当前会话详情'), findsOneWidget);
    expect(find.text('打开子会话'), findsNothing);
    await tester.tap(find.text('返回列表'));
    await tester.pump();
    final task = find.text('任务 item-15');
    await tester.scrollUntilVisible(task, 240);
    await tester.pumpAndSettle();
    final before = tester.getTopLeft(task);
    await tester.tap(
      find.byKey(const ValueKey('agent-details-thread-item-15')),
    );
    await tester.pump();
    expect(find.text('摘要 item-15'), findsOneWidget);
    await tester.tap(find.text('返回列表'));
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(task), before);
  });

  testWidgets(
    'narrow layout keeps long tasks and state readable with reduced motion',
    (tester) async {
      const title = '检查文件搜索快捷键和跨工作区索引更新策略以及兼容性 VeryLongUnbrokenIdentifier';
      final member = _agent(
        'a',
        task: title,
        phase: AgentExecutionPhase.running,
      );
      await tester.pumpWidget(_view(_list([member]), compact: true));
      final cats = tester.widgetList<SubagentCat>(find.byType(SubagentCat));
      expect(cats, hasLength(2));
      expect(cats.map((cat) => cat.clock), everyElement(isNull));
      await tester.tap(find.byKey(const ValueKey('agent-details-thread-a')));
      await tester.pump();
      expect(tester.widget<Text>(find.text(title)).maxLines, isNull);
      expect(find.text('运行中'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );
}

Widget _view(
  SubagentListData data, {
  bool compact = false,
  ValueChanged<String>? onOpen,
}) => MaterialApp(
  theme: pureStudioTheme(),
  locale: const Locale('zh'),
  supportedLocales: AppLocalizations.supportedLocales,
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  home: Scaffold(
    body: MediaQuery(
      data: MediaQueryData(
        disableAnimations: compact,
        textScaler: TextScaler.linear(compact ? 1.6 : 1),
      ),
      child: SizedBox(
        width: compact ? 320 : 480,
        child: SubagentList(
          data: data,
          currentDetails: const Text('当前会话详情'),
          childDetails: (_, overview) =>
              SingleChildScrollView(child: overview(null)),
          onOpen: onOpen ?? (_) {},
        ),
      ),
    ),
  ),
);

SessionDirectoryRow _externalRow(
  StudioAgentView agent,
  AcpDirectoryActivity? activity,
) => SessionDirectoryRow(
  sessionId: agent.sessionId,
  agentId: agent.agentId,
  parentAgentId: agent.parentAgentId,
  threadId: agent.threadId,
  workspaceId: 'workspace',
  title: 'ACP',
  mode: null,
  delegationMode: DelegationMode.profile,
  delegationPreference: DelegationPreference.balanced,
  workspacePath: '/project',
  backend: const AcpAgentBackendView(
    reference: AcpSessionReferenceView(
      accountId: 'account',
      acpSessionId: 'remote',
      cwd: '/project',
    ),
  ),
  acpActivity: activity,
  updatedAt: agent.updatedAt,
);
