import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_composer_connector.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_workspace_connector.dart';
import 'package:anywork/src/features/conversation/acp/state/acp_view_state.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_composer_view_model.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_session_view_model.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_status_bar_view_model.dart';
import 'package:anywork/src/features/conversation/acp/views/acp_conversation_content_view.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/accounts_ports.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../../../anywork_client/test/support/acp_business_port.dart';
import '../../../anywork_client/test/support/accounts_test_runtime.dart';
import '../../../anywork_client/test/support/directory_feed.dart';
import '../support/pump_client_future.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';
import 'acp_components_support.dart';

final class _ColdTransport extends AccountsTestTransport
    with DirectoryFeedFixture
    implements TestLifecycleOwner {
  @override
  ClientScope get lifecycleRoot => lifecycleScope;
}

void _push(ControlledAcpObservation source, AcpSessionFrameView frame) {
  final pending = source.read;
  if (pending != null && !pending.isCompleted) {
    pending.complete(frame);
  } else {
    source.frames.add(frame);
  }
}

AppGraph _coldGraph(
  WidgetTester tester,
  ControlledAcpBusinessPort port, {
  bool child = false,
}) {
  final transport = _ColdTransport();
  transport.seedThread(
    SessionDirectoryRow(
      sessionId: 'session',
      agentId: 'agent',
      parentAgentId: child ? 'root-agent' : null,
      threadId: 'thread',
      workspaceId: 'workspace',
      title: 'ACP',
      mode: null,
      delegationMode: DelegationMode.profile,
      delegationPreference: DelegationPreference.balanced,
      workspacePath: '/project',
      role: child ? 'executor' : 'root',
      backend: const AcpAgentBackendView(
        reference: AcpSessionReferenceView(
          accountId: 'account',
          acpSessionId: 'remote',
          cwd: '/project',
        ),
      ),
      updatedAt: DateTime.utc(2026),
    ),
  );
  transport.baselines[const AccountSummariesTarget()] = AccountSummariesFrame(
    testStamp('settings', 1),
    const [
      AccountSummary(
        identity: AcpAccountIdentity('account'),
        name: 'ACP',
        isDefault: false,
        acpEnabled: true,
        acpConnectionRevision: 1,
        capabilities: AccountCapabilities(
          setDefault: false,
          edit: true,
          remove: true,
          queryUsage: false,
          syncModels: false,
          editModels: false,
          acpAuth: true,
        ),
      ),
    ],
  );
  final graph = testAppGraph(
    transport: transport,
    statisticsFeed: const TestStatisticsFeedPort(),
    accountFeed: transport,
    accountConfiguration: transport,
    accountModels: transport,
    accountUsage: transport,
    acpPort: transport,
    acpBusinessPort: port,
  );
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    final budget = testCloseBudget();
    final report = await pumpClientFuture(
      tester,
      graph.close(budget: budget),
      'close cold ACP graph',
    );
    expect(report.complete, isTrue, reason: '${report.unresolved}');
    final root = await pumpClientFuture(
      tester,
      graph.closeLifecycleRoot(budget),
      'close cold ACP lifecycle root',
    );
    expect(root.complete, isTrue, reason: '${root.unresolved}');
  });
  return graph;
}

Future<void> _showColdWorkspace(WidgetTester tester, AppGraph graph) =>
    tester.pumpWidget(
      ProviderScope(
        overrides: [appGraphProvider.overrideWithValue(graph)],
        child: acpTestApp(const AcpWorkspaceConnector(threadId: 'thread')),
      ),
    );

void _publishMember(
  AppGraph graph, {
  required bool child,
  required bool closed,
}) {
  graph.client.applySessionAgents(
    'session',
    AgentDirectoryState(
      revision: 1,
      values: [
        StudioAgentView(
          agentId: 'agent',
          sessionId: 'session',
          parentAgentId: child ? 'root-agent' : null,
          threadId: 'thread',
          role: child ? 'executor' : 'root',
          delegationMode: DelegationMode.profile,
          delegationPreference: DelegationPreference.balanced,
          task: 'ACP member',
          activity: AcpStudioAgentActivity(explicitlyClosed: closed),
          updatedAt: DateTime.utc(2026),
        ),
      ],
    ),
  );
}

void _expectClosedChild(WidgetTester tester) {
  final finder = find.byType(AcpConversationContentView);
  final l10n = tester.element(finder).l10n;
  expect(find.text(l10n.composerAgentReadOnlyTitle), findsOneWidget);
  expect(find.text(l10n.acpStatusObservationEnded), findsOneWidget);
  expect(find.text(l10n.acpClosedHistoryTitle), findsOneWidget);
  expect(find.text(l10n.acpClosedHistoryUnavailable), findsOneWidget);
  expect(find.text(l10n.acpNoticeErrorTitle), findsNothing);
  expect(find.byKey(const ValueKey('acp-reconnect-button')), findsNothing);
}

void main() {
  testWidgets('显式关闭的冷 ACP 子成员只读，不发出 open', (tester) async {
    final port = ControlledAcpBusinessPort();
    final graph = _coldGraph(tester, port, child: true);
    graph.client.admitSessionAgents('session');

    await _showColdWorkspace(tester, graph);
    await tester.pump();
    _publishMember(graph, child: true, closed: true);
    await tester.pumpAndSettle();

    expect(port.calls.where((call) => call.$1 == 'open'), isEmpty);
    _expectClosedChild(tester);
  });

  testWidgets('冷打开遇到类型化 closed 时不显示错误卡或 Reconnect', (tester) async {
    final admission = Completer<AcpSessionObservationPort>();
    final port = ControlledAcpBusinessPort()..admission = admission;
    final graph = _coldGraph(tester, port, child: true);
    graph.client.admitSessionAgents('session');
    _publishMember(graph, child: true, closed: false);
    const errorMessage = 'Studio could not complete the operation';

    await _showColdWorkspace(tester, graph);
    await pumpClientFuture(tester, port.enteredOpen.future, 'ACP open sent');
    admission.completeError(
      AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.closed,
        message: errorMessage,
      ),
    );
    await tester.pumpAndSettle();

    expect(port.calls.where((call) => call.$1 == 'open'), hasLength(1));
    expect(find.text(errorMessage), findsNothing);
    _expectClosedChild(tester);
  });

  for (final child in [false, true]) {
    testWidgets('未关闭的冷 ACP ${child ? '子' : '根'}成员恢复原会话历史', (tester) async {
      final source = ControlledAcpObservation([
        AcpAcceptedFrameView(
          target: AcpSessionTargetView(
            sessionId: 'session',
            agentId: 'agent',
            threadId: 'thread',
            instance: BigInt.one,
          ),
          hasObservation: true,
        ),
        AcpEventFrameView(
          AcpEntryPageEventView([acpTextEntry(0, 'Restored ACP history')]),
        ),
        AcpEventFrameView(
          AcpReadyEventView(
            AcpNewSessionResponseView(sessionId: acpRemoteFixture),
          ),
        ),
        const AcpSettledFrameView(AcpSuccessView<void>(null)),
      ]);
      final port = ControlledAcpBusinessPort()..sources.add(source);
      final graph = _coldGraph(tester, port, child: child);
      graph.client.admitSessionAgents('session');
      _publishMember(graph, child: child, closed: false);

      await _showColdWorkspace(tester, graph);
      await tester.pumpAndSettle();

      final request =
          port.calls.singleWhere((call) => call.$1 == 'open').$2
              as OpenAcpSessionRequestView;
      expect(request.threadId, 'thread');
      expect(request.intent, isA<AcpRecoverIntentView>());
      expect(find.text('Restored ACP history'), findsOneWidget);
    });
  }

  testWidgets('Accepted 前失败不由 Riverpod 自动重试同一次打开', (tester) async {
    final source = ControlledAcpObservation([])
      ..readError = AcpBusinessFailureView(
        kind: AcpBusinessFailureKindView.notReady,
        message: 'failed before Accepted',
      );
    final port = ControlledAcpBusinessPort()..sources.add(source);
    final graph = _coldGraph(tester, port);
    final container = ProviderContainer(
      overrides: [appGraphProvider.overrideWithValue(graph)],
    );
    final listener = container.listen(
      acpConversationOwnerProvider('thread'),
      (_, _) {},
    );
    addTearDown(() {
      listener.close();
      container.dispose();
    });
    await pumpClientFuture(
      tester,
      expectLater(
        container.read(acpConversationOwnerProvider('thread').future),
        throwsA(isA<AcpBusinessFailureView>()),
      ),
      'initial ACP open failure',
    );
    await tester.pump(const Duration(seconds: 10));
    expect(port.calls.where((call) => call.$1 == 'open'), hasLength(1));
    expect(source.closes, 1);
    expect(
      container.read(acpConversationOwnerProvider('thread')).hasError,
      isTrue,
    );
  });

  testWidgets('观察失效保留草稿，原发送动作恢复一次，组件继续观察替代 owner', (tester) async {
    AcpSessionActivityView running(AcpRunIdView run) => (
      kind: AcpSessionActivityKind.running,
      promptRun: run,
      parkedRun: null,
      detail: null,
    );
    final h = await AcpComponentHarness.create();
    addTearDown(() => h.close(tester));
    h.graph.accountDomains.adoptOwnerEpoch('composer-recovery');
    h.graph.accountDomains.acceptFrame(
      AccountSummariesFrame(
        const ResourceStamp(
          resourceKey: 'settings',
          ownerEpoch: 'composer-recovery',
          revision: 1,
        ),
        const [
          AccountSummary(
            identity: AcpAccountIdentity('account'),
            name: 'ACP',
            isDefault: false,
            acpEnabled: true,
            acpConnectionRevision: 1,
            capabilities: AccountCapabilities(
              setDefault: false,
              edit: true,
              remove: true,
              queryUsage: false,
              syncModels: false,
              editModels: false,
              acpAuth: true,
            ),
          ),
        ],
      ),
    );
    h.port.run = AcpRunIdView(instance: BigInt.one, sequence: BigInt.one);
    await pumpClientFuture(
      tester,
      h.owner.source.waitFor((state) => state.ready && !state.openPending),
      'original ACP Ready and Settled',
    );
    await pumpClientFuture(
      tester,
      h.owner.send([const AcpTextContentView(text: 'previous prompt')]),
      'original ACP prompt',
    );
    h.emit(AcpActivityUpdatedEventView(running(h.port.run)));
    h.emit(const AcpGapEventView(AcpObservationGapView.disconnected));
    await pumpClientFuture(
      tester,
      h.owner.source.waitFor((state) => state.observationEnded),
      'original ACP observation gap',
    );
    await tester.pumpWidget(
      h.scope(const AcpComposerConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    final container = ProviderScope.containerOf(
      tester.element(find.byType(AcpComposerConnector)),
    );
    final draft = h.client.drafts.composer('thread');
    await tester.enterText(find.byType(TextField), 'frozen recovery prompt');
    await tester.pumpAndSettle();
    IconButton button() => tester.widget<IconButton>(
      find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction('thread'))),
    );
    expect(button().onPressed, isNotNull);
    expect(
      container.read(acpComposerViewModelProvider('thread')).isRunning,
      isFalse,
      reason: 'the stale run must not hide recovery behind disabled Stop',
    );

    final nextTarget = AcpSessionTargetView(
      sessionId: 'session',
      agentId: 'agent',
      threadId: 'thread',
      instance: BigInt.from(20),
    );
    final recoveredRun = AcpRunIdView(
      instance: BigInt.two,
      sequence: BigInt.one,
    );
    final replacement = ControlledAcpObservation([
      AcpAcceptedFrameView(
        target: nextTarget,
        hasObservation: true,
        activeRun: recoveredRun,
        activity: running(recoveredRun),
      ),
    ]);
    h.port.sources.add(replacement);
    final submittedRun = AcpRunIdView(
      instance: BigInt.two,
      sequence: BigInt.two,
    );
    h.port.run = submittedRun;
    final changed = h.client.acpSessions.conversationOwners.waitFor(
      (owners) => owners['thread'] != h.owner,
    );
    await tester.tap(
      find.byKey(ValueKey(AcpViewKeyValues.composerPrimaryAction('thread'))),
    );
    await pumpClientFuture(tester, changed, 'replacement owner Accepted');
    await tester.pump();
    expect(button().onPressed, isNotNull);
    expect(button().tooltip, '取消发送准备');
    expect(
      container.read(acpStatusBarViewModelProvider('thread')).phase,
      AcpSessionStatusPhase.connecting,
    );
    await tester.enterText(find.byType(TextField), 'later edit');
    await tester.pump();
    expect(button().onPressed, isNotNull);
    expect(button().tooltip, '取消发送准备');
    await tester.testTextInput.receiveAction(TextInputAction.send);
    await tester.pump();
    expect(h.port.calls.where((call) => call.$1 == 'open'), hasLength(2));
    expect(h.port.calls.where((call) => call.$1 == 'prompt'), hasLength(1));
    expect(
      h.port.calls.where(
        (call) =>
            call.$1 == 'submitComposer' ||
            call.$1 == 'cancelComposer' ||
            call.$1 == 'interrupt',
      ),
      isEmpty,
    );

    _push(
      replacement,
      AcpEventFrameView(
        AcpReadyEventView(
          AcpNewSessionResponseView(sessionId: acpRemoteFixture),
        ),
      ),
    );
    final next = h.client.acpSessions.conversationForThread('thread')!;
    await pumpClientFuture(
      tester,
      next.source.waitFor((state) => state.ready),
      'replacement Ready',
    );
    expect(h.port.calls.where((call) => call.$1 == 'prompt'), hasLength(1));
    final sent = draft.source.waitFor((state) => !state.isSubmissionPending);
    _push(replacement, const AcpSettledFrameView(AcpSuccessView<void>(null)));
    await pumpClientFuture(tester, sent, 'recovered prompt admission');
    _push(
      replacement,
      AcpEventFrameView(AcpActivityUpdatedEventView(running(submittedRun))),
    );
    await pumpClientFuture(
      tester,
      next.source.waitFor((state) => state.activity.promptRun == submittedRun),
      'replacement owner observes the submitted run',
    );
    await tester.pumpAndSettle();
    final prompts = h.port.calls
        .where((call) => call.$1 == 'submitComposer')
        .toList();
    expect(prompts, hasLength(1));
    final request = prompts.last.$2 as AcpComposerRequest;
    expect(request.target, nextTarget);
    expect(request.expectedActiveRun, recoveredRun);
    expect(request.text, 'frozen recovery prompt');
    expect(draft.state.draft, 'later edit');
    expect(
      container.read(acpConversationStateProvider('thread')).value?.target,
      nextTarget,
    );
    expect(
      await container.read(acpConversationOwnerProvider('thread').future),
      same(next),
    );
    expect(
      container.read(acpStatusBarViewModelProvider('thread')).phase,
      AcpSessionStatusPhase.running,
    );
    expect(h.source.closes, 1);
  });
}
