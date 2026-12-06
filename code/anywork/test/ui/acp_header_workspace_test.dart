import 'dart:async';

import '../support/cost_fixtures.dart';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/domain/models/cost_ledger.dart';
import 'package:anywork/src/domain/models/studio_models.dart';
import 'package:anywork_client/statistics.dart' show StatisticsHealth;
import 'package:anywork/src/features/shell/agent_switcher_menu.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/platform/terminal_launcher.dart';
import 'package:anywork/src/platform/vscode_launcher.dart';
import 'package:anywork/src/platform/zed_launcher.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart'
    show DomainSyncPhase, DomainSyncStatus, ProductTopicObservation;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_statistics_feed.dart';

final _project = StudioProject(id: 'project', name: 'Demo', path: '/workspace');

SessionDirectoryRow _root({required bool acp}) => SessionDirectoryRow(
  sessionId: 'session',
  agentId: 'root-agent',
  threadId: 'root-thread',
  workspaceId: _project.id,
  title: '根会话',
  mode: null,
  delegationMode: DelegationMode.automatic,
  delegationPreference: DelegationPreference.fast,
  workspacePath: '/workspace',
  role: 'root',
  backend: acp
      ? const AcpAgentBackendView(
          reference: AcpSessionReferenceView(
            accountId: 'account',
            acpSessionId: 'remote',
            cwd: '/should-not-be-inferred',
          ),
        )
      : const NativeAgentBackendView(
          config: NativeAgentConfigView(),
          status: ThreadStatusView.idle,
        ),
  updatedAt: DateTime.utc(2025),
);

final _nativeAgent = StudioAgentView(
  agentId: 'root-agent',
  sessionId: 'session',
  threadId: 'root-thread',
  role: 'root',
  delegationMode: DelegationMode.automatic,
  delegationPreference: DelegationPreference.fast,
  task: 'root',
  activity: const NativeStudioAgentActivity(state: IdleStudioAgent()),
  updatedAt: DateTime.utc(2025),
);

HeaderView _header({
  required SessionDirectoryRow? row,
  required StudioProject? project,
  List<StudioAgentView> agents = const [],
  String? selectedThreadId,
}) => HeaderView(
  selectedRootRow: row,
  selectedProject: project,
  selectedProjectId: project?.id,
  workspaceRows: [?row],
  agents: agents,
  selectedThreadId: selectedThreadId ?? row?.threadId,
  runtime: const ThreadRuntimeView(
    modelId: '',
    contextTokens: 0,
    contextWindow: 0,
    totalTokens: 0,
    activeSkills: [],
    activeMcpServers: [],
    activeLspServers: [],
  ),
  pendingInteractions: const [],
);

Widget _host(HeaderView state, {double width = 900, required AppGraph graph}) =>
    ProviderScope(
      overrides: [
        appGraphProvider.overrideWithValue(graph),
        vsCodeAvailabilityProvider.overrideWith((ref) async => true),
        zedAvailabilityProvider.overrideWith((ref) async => true),
        terminalAvailabilityProvider.overrideWith((ref) async => true),
      ],
      child: MaterialApp(
        theme: pureStudioTheme(),
        locale: const Locale('zh'),
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: SizedBox(
            width: width,
            child: SessionHeader(state: state),
          ),
        ),
      ),
    );

class _HeaderCostTransport extends RecordingDemoTransport {
  _HeaderCostTransport({super.lifecycleRoot});

  final reads =
      <({CostLedgerQuery query, Completer<CostLedgerProjection> result})>[];

  final rootCostOpens = <ClientResourceId>[];

  @override
  Future<ProductTopicObservation> openProductTopic(
    ProductTopic topic, {
    required ClientResourceId resourceId,
  }) {
    if (topic is SessionCostsTopic && topic.sessionId == 'session') {
      rootCostOpens.add(resourceId);
    }
    return super.openProductTopic(topic, resourceId: resourceId);
  }

  @override
  Future<CostLedgerProjection> readCostLedger(CostLedgerQuery query) {
    final result = Completer<CostLedgerProjection>();
    reads.add((query: query, result: result));
    return result.future;
  }
}

AppGraph _testGraph(WidgetTester tester, {RecordingDemoTransport? transport}) {
  final graph = testAppGraph(
    transport: transport ?? RecordingDemoTransport(),
    clientId: 'acp-header-test',
    statisticsFeed: const TestStatisticsFeedPort(),
  );
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    final report = await pumpClientFuture(
      tester,
      graph.close(budget: testCloseBudget()),
      'ACP header graph teardown',
    );
    expect(report.complete, isTrue, reason: describeTestCloseReport(report));
  });
  return graph;
}

void main() {
  testWidgets(
    'ACP root without members retains workspace entry and no Native details',
    (tester) async {
      final graph = _testGraph(tester);
      await tester.pumpWidget(
        _host(
          _header(row: _root(acp: true), project: _project),
          graph: graph,
        ),
      );
      await tester.pump();
      expect(
        find.byKey(StudioDriverKeys.sessionOpenWorkspaceMenu),
        findsOneWidget,
      );
      expect(find.byType(AgentSwitcherMenu), findsNothing);
      expect(find.textContaining('自动选模'), findsNothing);
      expect(find.textContaining('快速'), findsNothing);
      expect(find.textContaining('Native'), findsNothing);
      expect(find.textContaining('/should-not-be-inferred'), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'Native root retains member menu and workspace entry at narrow and wide widths',
    (tester) async {
      final graph = _testGraph(tester);
      final state = _header(
        row: _root(acp: false),
        project: _project,
        agents: [_nativeAgent],
      );
      await tester.pumpWidget(_host(state, width: 360, graph: graph));
      await tester.pump();
      expect(
        find.byKey(StudioDriverKeys.sessionOpenWorkspaceMenu),
        findsOneWidget,
      );
      expect(find.byType(AgentSwitcherMenu), findsOneWidget);
      expect(find.textContaining('自动选模'), findsOneWidget);
      expect(find.textContaining('快速'), findsOneWidget);
      expect(tester.takeException(), isNull);

      for (final screenWidth in [1280.0, 1440.0, 2048.0]) {
        tester.view
          ..devicePixelRatio = 1
          ..physicalSize = Size(screenWidth, 800);
        await tester.pumpWidget(
          _host(state, width: screenWidth - 320, graph: graph),
        );
        await tester.pump();
        final workspace = find.byKey(StudioDriverKeys.sessionOpenWorkspaceMenu);
        final cost = find.byKey(StudioDriverKeys.sessionCost);
        final agents = find.byType(AgentSwitcherMenu);
        expect(tester.getCenter(agents).dy, tester.getCenter(cost).dy);
        expect(tester.getCenter(workspace).dy, tester.getCenter(cost).dy);
        expect(tester.takeException(), isNull);
      }
      addTearDown(tester.view.reset);
    },
  );

  testWidgets(
    'session costs update an open dialog while account grouping stays on demand',
    (tester) async {
      final detailsPhases = <ClientResourcePhase>[];
      final transportPhases = <ClientResourceId, List<ClientResourcePhase>>{};
      final transport = _HeaderCostTransport(
        lifecycleRoot: ClientScope(
          owner: 'header-test',
          resourceTrace: (id, _, owner, _, phase) {
            if (owner == 'costs:session') detailsPhases.add(phase);
            if (owner == 'scripted-topic-owner') {
              (transportPhases[id] ??= []).add(phase);
            }
          },
        ),
      );
      final graph = _testGraph(tester, transport: transport);
      final chip = find.byKey(StudioDriverKeys.sessionCost);
      final dialog = find.byType(AlertDialog);
      final agents = find.byType(AgentSwitcherMenu);
      final root = _root(acp: false);
      const refreshed = CostSummary(
        standard: CostTotals(
          amounts: [CurrencyTotal(currency: 'USD', knownAmount: '12.375')],
          completeness: CostCompleteness.complete,
          coverage: CostCoverage.empty,
        ),
        actual: CostTotals.empty,
      );
      void publish(
        int revision,
        CostSummary costs, {
        bool pending = false,
        int? ledgerRevision,
        String ownerEpoch = 'fixture',
      }) {
        graph.client
            .sessionCosts(root.sessionId)
            .apply(
              SessionCostsStateView(
                sessionId: root.sessionId,
                revision: revision,
                statisticsPending: pending,
                source: (
                  ownerEpoch: ownerEpoch,
                  sessionId: root.sessionId,
                  archived: false,
                  ledgerRevision: BigInt.from(ledgerRevision ?? revision),
                  directoryRevision: BigInt.zero,
                  admittedTicket: BigInt.zero,
                  processedTicket: BigInt.zero,
                  writerStatusRevision: BigInt.zero,
                ),
                cost: SessionCostView(
                  sessionId: root.sessionId,
                  costs: costs,
                  purposeCosts: [
                    PurposeCostView(purpose: 'turn', costs: costs),
                  ],
                ),
              ),
            );
      }

      CostLedgerProjection groups(CostSummary costs, String name) => (
        revision: BigInt.one,
        costs: costs,
        health: const StatisticsHealth(),
        groups: [(id: name, utcDay: null, agent: null, costs: costs)],
      );

      await tester.pumpWidget(
        _host(
          _header(row: root, project: _project, agents: [_nativeAgent]),
          width: 360,
          graph: graph,
        ),
      );
      await tester.pump();
      final l10n = AppLocalizations.of(tester.element(chip));
      final originalAgents = tester.widget<AgentSwitcherMenu>(agents);
      expect(
        graph.client.channels
            .activeTopicRefCountViews()['sessionCosts:session'],
        1,
      );
      publish(10, partialUsdCosts);
      await tester.pump();
      expect(
        find.descendant(of: chip, matching: find.text(r'$0.25')),
        findsOneWidget,
      );
      expect(
        find.descendant(of: chip, matching: find.text(l10n.costPartialShort)),
        findsOneWidget,
      );
      expect(find.text(l10n.costActual), findsNothing);
      const materialUpdates = 100;
      final chipBeforeUpdates = tester.widget<TextButton>(chip);
      for (var offset = 1; offset <= materialUpdates; offset++) {
        publish(10 + offset, partialUsdCosts);
        await tester.pump();
      }
      expect(transport.rootCostOpens, hasLength(1));
      final originalTopic = transport.rootCostOpens.single;
      expect(transportPhases[originalTopic], [
        ClientResourcePhase.registered,
        ClientResourcePhase.acquired,
      ]);
      expect(detailsPhases, [
        ClientResourcePhase.registered,
        ClientResourcePhase.acquired,
      ]);
      expect(tester.widget<TextButton>(chip), same(chipBeforeUpdates));

      await tester.tap(chip);
      await tester.pumpAndSettle();
      expect(transport.reads, isEmpty);
      expect(
        graph.client.channels
            .activeTopicRefCountViews()['sessionCosts:session'],
        1,
      );
      expect(detailsPhases, [
        ClientResourcePhase.registered,
        ClientResourcePhase.acquired,
      ]);
      for (final label in [
        l10n.costStandard,
        l10n.costActual,
        l10n.costPartial,
        l10n.costPurposeMain,
      ]) {
        expect(
          find.descendant(of: dialog, matching: find.text(label)),
          findsOneWidget,
        );
      }
      await tester.tap(find.text(l10n.costAccountTotals));
      await tester.pump();
      expect(transport.reads.single.query.sessionId, root.sessionId);
      transport.reads.single.result.complete(
        groups(partialUsdCosts, 'FIRST ACCOUNT'),
      );
      await tester.pumpAndSettle();
      expect(find.text('FIRST ACCOUNT'), findsOneWidget);

      publish(11 + materialUpdates, refreshed, pending: true);
      await tester.pump();
      expect(detailsPhases, [
        ClientResourcePhase.registered,
        ClientResourcePhase.acquired,
      ]);
      expect(tester.widget<AgentSwitcherMenu>(agents), same(originalAgents));
      expect(
        find.descendant(of: dialog, matching: find.text(r'$12.38')),
        findsOneWidget,
      );
      expect(find.text(l10n.costPending), findsOneWidget);
      expect(find.text(l10n.costAccountGroupsRefreshing), findsOneWidget);
      expect(transport.reads, hasLength(2));
      transport.reads.last.result.complete(
        groups(refreshed, 'UPDATED ACCOUNT'),
      );
      await tester.pumpAndSettle();
      expect(find.text('FIRST ACCOUNT'), findsNothing);
      expect(find.text('UPDATED ACCOUNT'), findsOneWidget);
      expect(find.text(l10n.costAccountGroupsUnaligned), findsNothing);
      publish(
        12 + materialUpdates,
        refreshed,
        ledgerRevision: 11 + materialUpdates,
      );
      await tester.pump();
      expect(transport.reads, hasLength(2));
      final chipBeforeAccountChange = tester.widget<TextButton>(chip);
      publish(
        13 + materialUpdates,
        refreshed,
        ledgerRevision: 12 + materialUpdates,
      );
      await tester.pump();
      expect(transport.reads, hasLength(3));
      transport.reads.last.result.complete(
        groups(refreshed, 'MATERIAL ACCOUNT'),
      );
      await tester.pumpAndSettle();
      expect(find.text('MATERIAL ACCOUNT'), findsOneWidget);
      expect(tester.widget<TextButton>(chip), same(chipBeforeAccountChange));
      expect(tester.widget<AgentSwitcherMenu>(agents), same(originalAgents));
      expect(
        find.descendant(of: chip, matching: find.text(r'$12.38')),
        findsOneWidget,
      );

      publish(
        14 + materialUpdates,
        refreshed,
        ledgerRevision: 12 + materialUpdates,
        ownerEpoch: 'restarted',
      );
      await tester.pump();
      expect(transport.reads, hasLength(4));
      transport.reads.last.result.complete(
        groups(refreshed, 'RESTART ACCOUNT'),
      );
      await tester.pumpAndSettle();
      expect(find.text('RESTART ACCOUNT'), findsOneWidget);

      await tester.tap(find.text(l10n.costPurposeMain));
      await tester.pumpAndSettle();
      expect(
        find.descendant(of: dialog, matching: find.text(r'$12.38')),
        findsNWidgets(3),
      );
      await tester.pumpWidget(
        _host(
          _header(
            row: root,
            project: _project,
            agents: [_nativeAgent],
            selectedThreadId: 'child-thread',
          ),
          graph: graph,
        ),
      );
      expect(
        graph.client.channels
            .activeTopicRefCountViews()['sessionCosts:session'],
        1,
      );
      expect(detailsPhases, [
        ClientResourcePhase.registered,
        ClientResourcePhase.acquired,
      ]);

      await tester.pumpWidget(
        _host(
          _header(
            row: root.copyWith(threadId: 'other-thread', sessionId: 'other'),
            project: _project,
          ),
          graph: graph,
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('RESTART ACCOUNT'), findsOneWidget);
      expect(
        transport.reads.every((read) => read.query.sessionId == root.sessionId),
        isTrue,
      );
      publish(15 + materialUpdates, partialUsdCosts, ownerEpoch: 'restarted');
      await tester.pump();
      expect(transport.reads, hasLength(5));
      final late = transport.reads.last.result;
      await tester.tapAt(const Offset(5, 5));
      await tester.pumpAndSettle();
      late.complete(groups(partialUsdCosts, 'LATE ACCOUNT'));
      await tester.pumpAndSettle();
      expect(find.text('LATE ACCOUNT'), findsNothing);
      expect(
        find.descendant(of: chip, matching: find.text(r'$0.25')),
        findsNothing,
      );
      await pumpClientUntil(
        tester,
        () =>
            !graph.client.channels.activeTopicRefCountViews().containsKey(
              'sessionCosts:session',
            ) &&
            detailsPhases.last == ClientResourcePhase.releaseCompleted &&
            transportPhases[originalTopic]?.last ==
                ClientResourcePhase.releaseCompleted,
        'dialog releases its session topic',
      );
      expect(detailsPhases, [
        ClientResourcePhase.registered,
        ClientResourcePhase.acquired,
        ClientResourcePhase.releaseRequested,
        ClientResourcePhase.releaseCompleted,
      ]);
      expect(transport.rootCostOpens, [originalTopic]);
      expect(transportPhases[originalTopic], [
        ClientResourcePhase.registered,
        ClientResourcePhase.acquired,
        ClientResourcePhase.releaseRequested,
        ClientResourcePhase.releaseCompleted,
      ]);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('cost trigger distinguishes absence, loading and failed reads', (
    tester,
  ) async {
    final graph = _testGraph(tester);
    final root = _root(acp: false);
    final chip = find.byKey(StudioDriverKeys.sessionCost);
    await tester.pumpWidget(
      _host(
        _header(row: root, project: _project, agents: [_nativeAgent]),
        graph: graph,
      ),
    );
    await tester.pumpAndSettle();
    final store = graph.client.existingSessionCosts(root.sessionId)!;
    final l10n = AppLocalizations.of(tester.element(chip));
    final agents = tester.widget<AgentSwitcherMenu>(
      find.byType(AgentSwitcherMenu),
    );
    Finder insideChip(Finder child) =>
        find.descendant(of: chip, matching: child);
    void expectUnresolved(String label) {
      final readout = tester.widget<Text>(insideChip(find.text('—')));
      expect(readout.semanticsLabel, label);
    }

    store.apply(
      SessionCostsStateView(
        sessionId: root.sessionId,
        revision: 5,
        statisticsGap: true,
      ),
    );
    await tester.pump();
    expectUnresolved(l10n.sessionCostUnavailable);
    store.applyTransport(
      const DomainSyncStatus(phase: DomainSyncPhase.connecting),
    );
    await tester.pump();
    expectUnresolved(l10n.sessionCostLoading);
    store.applyTransport(const DomainSyncStatus(phase: DomainSyncPhase.failed));
    await tester.pump();
    expectUnresolved(l10n.sessionCostReadFailed);
    expect(insideChip(find.text(l10n.statusCost)), findsNothing);
    store.apply(SessionCostsStateView(sessionId: root.sessionId, revision: 10));
    await tester.pump();
    expect(insideChip(find.text(l10n.statusCost)), findsOneWidget);
    expect(
      tester.widget<AgentSwitcherMenu>(find.byType(AgentSwitcherMenu)),
      same(agents),
    );

    await tester.pumpWidget(
      _host(
        _header(
          row: root.copyWith(threadId: 'next', sessionId: 'next-session'),
          project: _project,
        ),
        graph: graph,
      ),
    );
    await pumpClientUntil(
      tester,
      () => graph.client.existingSessionCosts(root.sessionId) == null,
      'retire the previous top-bar session topic',
    );
    expect(insideChip(find.text(l10n.statusCost)), findsOneWidget);

    // The button and details share the one mounted demand for this session.
    await tester.tap(chip);
    await tester.pump();
    final next = graph.client.existingSessionCosts('next-session')!;
    next.apply(
      const SessionCostsStateView(
        sessionId: 'next-session',
        revision: 5,
        cost: SessionCostView(
          sessionId: 'next-session',
          costs: partialUsdCosts,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.text(r'$0.25'),
      ),
      findsOneWidget,
    );

    final replacement = _testGraph(tester);
    replacement.client
        .sessionCosts('next-session')
        .apply(
          const SessionCostsStateView(sessionId: 'next-session', revision: 10),
        );
    await tester.pumpWidget(
      _host(
        _header(
          row: root.copyWith(threadId: 'next', sessionId: 'next-session'),
          project: _project,
        ),
        graph: replacement,
      ),
    );
    await pumpClientUntil(
      tester,
      () => !graph.client.channels.activeTopicRefCountViews().containsKey(
        'sessionCosts:next-session',
      ),
      'retire old Client cost topic while the dialog remains mounted',
    );
    expect(
      replacement.client.channels
          .activeTopicRefCountViews()['sessionCosts:next-session'],
      1,
    );
    expect(graph.client.existingSessionCosts('next-session'), isNull);
    graph.client.applySessionCosts(
      const SessionCostsStateView(
        sessionId: 'next-session',
        revision: 12,
        cost: SessionCostView(
          sessionId: 'next-session',
          costs: partialUsdCosts,
        ),
      ),
    );
    await tester.pump();
    expect(find.byType(AlertDialog), findsOneWidget);
    expect(
      find.descendant(
        of: find.byType(AlertDialog),
        matching: find.text(r'$0.25'),
      ),
      findsNothing,
    );
  });

  testWidgets('workspace menu is absent without project qualification', (
    tester,
  ) async {
    final graph = _testGraph(tester);
    await tester.pumpWidget(
      _host(_header(row: _root(acp: true), project: null), graph: graph),
    );
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.sessionOpenWorkspaceMenu), findsNothing);
    await tester.pumpWidget(
      _host(_header(row: null, project: _project), graph: graph),
    );
    await tester.pump();
    expect(find.byKey(StudioDriverKeys.sessionOpenWorkspaceMenu), findsNothing);
  });

  testWidgets('workspace click uses the canonical selected workspace path', (
    tester,
  ) async {
    final graph = _testGraph(tester);
    String? openedUri;
    await tester.pumpWidget(
      ProviderScope(
        overrides: [
          appGraphProvider.overrideWithValue(graph),
          vsCodeAvailabilityProvider.overrideWith((ref) async => true),
          zedAvailabilityProvider.overrideWith((ref) async => false),
          terminalAvailabilityProvider.overrideWith((ref) async => false),
          vsCodeLauncherProvider.overrideWith(
            (ref) => (uri) async {
              openedUri = uri;
            },
          ),
        ],
        child: MaterialApp(
          theme: pureStudioTheme(),
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: SessionHeader(
              state: _header(row: _root(acp: true), project: _project),
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    await tester.tap(find.byKey(StudioDriverKeys.sessionOpenWorkspaceMenu));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(StudioDriverKeys.sessionOpenWorkspaceVsCode));
    await tester.pumpAndSettle();
    expect(openedUri, 'file:///workspace/');
    expect(tester.takeException(), isNull);
  });
}
