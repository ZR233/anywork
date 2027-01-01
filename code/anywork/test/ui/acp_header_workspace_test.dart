import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observation_composition.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/accounts_ports.dart';

import 'dart:async';

import '../support/cost_fixtures.dart';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/domain/models/cost_ledger.dart';
import 'package:anywork/src/domain/models/studio_models.dart';
import 'package:anywork_client/statistics.dart' show StatisticsHealth;
import 'package:anywork/src/features/shell/agent_list_button.dart';
import 'package:anywork/src/features/shell/studio_shell.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/platform/terminal_launcher.dart';
import 'package:anywork/src/platform/vscode_launcher.dart';
import 'package:anywork/src/platform/zed_launcher.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart'
    show DomainSyncPhase, DomainSyncStatus;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import '../support/recording_demo_transport.dart';
import '../support/test_app_lifecycle.dart';
import '../support/test_resource_owners.dart';
import '../support/test_statistics_feed.dart';

final _project = StudioProject(id: 'project', name: 'Demo', path: '/workspace');

SessionDirectoryRow _root({
  required bool acp,
  ThreadWorkspaceMode workspaceMode = ThreadWorkspaceMode.local,
  DelegationMode delegationMode = DelegationMode.automatic,
  DelegationPreference delegationPreference = DelegationPreference.fast,
}) => SessionDirectoryRow(
  sessionId: 'session',
  agentId: 'root-agent',
  threadId: 'root-thread',
  workspaceId: _project.id,
  title: '根会话',
  mode: null,
  delegationMode: delegationMode,
  delegationPreference: delegationPreference,
  workspaceMode: workspaceMode,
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
  late StreamController<ObservationRawFrame> costFrames;

  @override
  Future<ObservationSource> open(
    ObservationRequest<Object?> topic, {
    required ClientResourceId resourceId,
  }) {
    if (StudioObservation.of(topic) == StudioObservation.sessionCosts &&
        topic.key == 'session') {
      rootCostOpens.add(resourceId);
      final frames = costFrames = StreamController<ObservationRawFrame>();
      return ownTestObservation(
        contentScope,
        resourceId,
        frames.stream,
        requestSource: () => unawaited(frames.close()),
        closeSource: frames.close,
        retrySource: frames.close,
      );
    }
    return super.open(topic, resourceId: resourceId);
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
    'ACP root without members retains workspace entry and frozen directory facts',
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
      expect(find.byType(AgentListButton), findsNothing);
      // ACP 根会话的目录事实同样冻结真实，不因后端类型隐藏。
      expect(find.textContaining('项目目录'), findsOneWidget);
      expect(find.textContaining('自动选模'), findsOneWidget);
      expect(find.textContaining('快速'), findsOneWidget);
      expect(find.textContaining('Native'), findsNothing);
      expect(find.textContaining('/should-not-be-inferred'), findsNothing);
      final tooltip = tester.widget<Tooltip>(
        find.ancestor(
          of: find.textContaining('自动选模'),
          matching: find.byType(Tooltip),
        ),
      );
      expect(tooltip.richMessage?.toPlainText(), contains('创建会话时已保存 · 只读'));
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'ACP worktree root presents frozen worktree mode and delegation facts',
    (tester) async {
      final graph = _testGraph(tester);
      final row = _root(
        acp: true,
        workspaceMode: ThreadWorkspaceMode.worktree,
        delegationMode: DelegationMode.profile,
        delegationPreference: DelegationPreference.balanced,
      );
      await tester.pumpWidget(
        _host(
          _header(row: row, project: _project),
          graph: graph,
        ),
      );
      await tester.pump();
      expect(find.textContaining('新建工作树'), findsOneWidget);
      expect(find.textContaining('固定配置模板'), findsOneWidget);
      expect(find.textContaining('平衡'), findsOneWidget);
      final tooltip = tester.widget<Tooltip>(
        find.ancestor(
          of: find.textContaining('新建工作树'),
          matching: find.byType(Tooltip),
        ),
      );
      final message = tooltip.richMessage!.toPlainText();
      expect(message, contains('/workspace'));
      expect(message, contains('创建会话时已保存 · 只读'));
      expect(message, isNot(contains('/should-not-be-inferred')));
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
      expect(find.byType(AgentListButton), findsOneWidget);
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
        final agents = find.byType(AgentListButton);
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
            if (owner.contains(StudioObservation.sessionCosts.exportId)) {
              (transportPhases[id] ??= []).add(phase);
            }
          },
        ),
      );
      final owner = (await transport.readBootstrap()).ownerEpoch;
      final graph = _testGraph(tester, transport: transport);
      graph.accountDomains.adoptOwnerEpoch(owner);
      graph.accountDomains.acceptFrame(
        AccountSummariesFrame(
          ResourceStamp(
            resourceKey: 'settings',
            ownerEpoch: owner,
            revision: 1,
          ),
          [
            for (final (id, name) in const [
              ('account-original-key', 'FIRST ACCOUNT'),
              ('account-updated-key', 'UPDATED ACCOUNT'),
              ('account-material-key', 'MATERIAL ACCOUNT'),
              ('account-restart-key', 'RESTART ACCOUNT'),
            ])
              AccountSummary(
                identity: NativeAccountIdentity(id),
                name: name,
                isDefault: false,
                capabilities: const AccountCapabilities(
                  setDefault: false,
                  edit: false,
                  remove: false,
                  queryUsage: false,
                  syncModels: false,
                  editModels: false,
                  acpAuth: false,
                ),
              ),
          ],
        ),
      );
      final chip = find.byKey(StudioDriverKeys.sessionCost);
      final dialog = find.byType(AlertDialog);
      final agents = find.byType(AgentListButton);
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
        String? ownerEpoch,
      }) {
        transport.costFrames.add(
          ObservationRawFrame.snapshot(
            stamp: ResourceStamp(
              resourceKey: StudioObservation.sessionCosts
                  .requestFor(root.sessionId)
                  .resourceKey,
              ownerEpoch: ownerEpoch ?? owner,
              revision: revision,
            ),
            payload: SessionCostsStateView(
              sessionId: root.sessionId,
              rootAgentId: root.agentId,
              rootThreadId: root.threadId,
              archived: false,
              ledgerRevision: ledgerRevision ?? revision,
              statisticsPending: pending,
              statisticsGap: false,
              cost: SessionCostView(
                sessionId: root.sessionId,
                costs: costs,
                purposeCosts: [PurposeCostView(purpose: 'turn', costs: costs)],
              ),
            ),
          ),
        );
      }

      CostLedgerProjection groups(CostSummary costs, String id) => (
        revision: BigInt.one,
        costs: costs,
        health: const StatisticsHealth(),
        groups: [(id: id, utcDay: null, agent: null, costs: costs)],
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
      final originalAgents = tester.widget<AgentListButton>(agents);
      expect(
        graph.client.observations.demandCount<SessionCostsStateView>('session'),
        1,
      );
      publish(10, partialUsdCosts);
      await pumpClientUntil(
        tester,
        () =>
            graph.client.existingSessionCosts(root.sessionId)?.state.revision ==
            10,
        'apply the first fee snapshot from the observation source',
      );
      await tester.pump();
      expect(
        find.descendant(of: chip, matching: find.text(r'$0.25')),
        findsOneWidget,
      );
      expect(
        find.descendant(of: chip, matching: find.text(l10n.costPartialShort)),
        findsNothing,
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
      await tester.pump();
      // The dialog asks the ledger for the default agent grouping right away.
      expect(transport.reads, hasLength(1));
      expect(transport.reads.single.query.sessionId, root.sessionId);
      expect(transport.reads.single.query.groupBy, UsageCostGroupBy.agent);
      expect(
        graph.client.observations.demandCount<SessionCostsStateView>('session'),
        1,
      );
      expect(detailsPhases, [
        ClientResourcePhase.registered,
        ClientResourcePhase.acquired,
      ]);
      for (final label in [l10n.costStandard, l10n.costActual]) {
        expect(
          find.descendant(of: dialog, matching: find.text(label)),
          findsWidgets,
        );
      }
      transport.reads.single.result.complete(
        groups(partialUsdCosts, 'MAIN AGENT'),
      );
      await tester.pumpAndSettle();
      expect(find.text('MAIN AGENT'), findsOneWidget);

      // Switching the grouping reads only that dimension.
      await tester.tap(find.text(l10n.costGroupAccount));
      await tester.pump();
      expect(transport.reads, hasLength(2));
      expect(transport.reads.last.query.groupBy, UsageCostGroupBy.account);
      transport.reads.last.result.complete(
        groups(partialUsdCosts, 'account-original-key'),
      );
      await tester.pumpAndSettle();
      expect(find.text('FIRST ACCOUNT'), findsOneWidget);
      expect(find.text('account-original-key'), findsNothing);

      publish(11 + materialUpdates, refreshed, pending: true);
      await pumpClientUntil(
        tester,
        () => transport.reads.length == 3,
        'query the changed ledger',
      );
      await tester.pump();
      expect(detailsPhases, [
        ClientResourcePhase.registered,
        ClientResourcePhase.acquired,
      ]);
      expect(tester.widget<AgentListButton>(agents), same(originalAgents));
      expect(
        find.descendant(of: dialog, matching: find.text(r'$12.38')),
        findsWidgets,
      );
      expect(find.text(l10n.costAccountGroupsRefreshing), findsOneWidget);
      expect(transport.reads, hasLength(3));
      transport.reads.last.result.complete(
        groups(refreshed, 'account-updated-key'),
      );
      await tester.pumpAndSettle();
      expect(find.text('FIRST ACCOUNT'), findsNothing);
      expect(find.text('UPDATED ACCOUNT'), findsOneWidget);
      expect(find.text(l10n.costAccountGroupsUnaligned), findsNothing);
      expect(
        find.descendant(of: chip, matching: find.text(r'$12.38')),
        findsOneWidget,
      );

      // An unchanged ledger revision keeps the current grouping in place.
      publish(
        12 + materialUpdates,
        refreshed,
        ledgerRevision: 11 + materialUpdates,
      );
      await pumpClientUntil(
        tester,
        () =>
            graph.client.existingSessionCosts(root.sessionId)?.state.revision ==
            12 + materialUpdates,
        'adopt the publication without changing the ledger cut',
      );
      await tester.pump();
      expect(transport.reads, hasLength(3));

      publish(
        13 + materialUpdates,
        refreshed,
        ledgerRevision: 12 + materialUpdates,
      );
      await pumpClientUntil(
        tester,
        () => transport.reads.length == 4,
        'query the next ledger revision',
      );
      expect(transport.reads, hasLength(4));
      transport.reads.last.result.complete(
        groups(refreshed, 'account-material-key'),
      );
      await tester.pumpAndSettle();
      expect(find.text('MATERIAL ACCOUNT'), findsOneWidget);
      expect(tester.widget<AgentListButton>(agents), same(originalAgents));

      graph.client.retryResource<SessionCostsStateView>(root.sessionId);
      await pumpClientUntil(
        tester,
        () => transport.rootCostOpens.length == 2,
        'open replacement cost source',
      );
      publish(
        14 + materialUpdates,
        refreshed,
        ledgerRevision: 12 + materialUpdates,
        ownerEpoch: 'restarted',
      );
      await pumpClientUntil(
        tester,
        () => transport.reads.length == 5,
        'query the replacement owner at the same ledger revision',
      );
      expect(transport.reads, hasLength(5));
      transport.reads.last.result.complete(
        groups(refreshed, 'account-restart-key'),
      );
      await tester.pumpAndSettle();
      expect(find.text('RESTART ACCOUNT'), findsOneWidget);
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
    final agents = tester.widget<AgentListButton>(find.byType(AgentListButton));
    Finder insideChip(Finder child) =>
        find.descendant(of: chip, matching: child);
    void expectUnresolved(String label) {
      final readout = tester.widget<Text>(insideChip(find.text('—')));
      expect(readout.semanticsLabel, label);
    }

    store.apply(
      SessionCostsStateView(
        sessionId: root.sessionId,
        rootAgentId: root.agentId,
        rootThreadId: root.threadId,
        archived: false,
        ledgerRevision: 0,
        statisticsPending: false,
        statisticsGap: true,
        cost: null,
      ),
      revision: 5,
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
    store.apply(
      SessionCostsStateView(
        sessionId: root.sessionId,
        rootAgentId: root.agentId,
        rootThreadId: root.threadId,
        archived: false,
        ledgerRevision: 0,
        statisticsPending: false,
        statisticsGap: false,
        cost: null,
      ),
      revision: 10,
    );
    await tester.pump();
    // Empty costs read as a plain dash: the main surface carries no status word.
    expect(
      tester.widget<Text>(insideChip(find.text('—'))).semanticsLabel,
      isNull,
    );
    expect(
      tester.widget<AgentListButton>(find.byType(AgentListButton)),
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
    expect(insideChip(find.text('—')), findsOneWidget);

    // The button and details share the one mounted demand for this session.
    await tester.tap(chip);
    await tester.pump();
    final next = graph.client.existingSessionCosts('next-session')!;
    next.apply(
      const SessionCostsStateView(
        sessionId: 'next-session',
        rootAgentId: 'next-agent',
        rootThreadId: 'next',
        archived: false,
        ledgerRevision: 5,
        statisticsPending: false,
        statisticsGap: false,
        cost: SessionCostView(
          sessionId: 'next-session',
          costs: partialUsdCosts,
        ),
      ),
      revision: 5,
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
          const SessionCostsStateView(
            sessionId: 'next-session',
            rootAgentId: 'next-agent',
            rootThreadId: 'next',
            archived: false,
            ledgerRevision: 0,
            statisticsPending: false,
            statisticsGap: false,
            cost: null,
          ),
          revision: 10,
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
      () =>
          graph.client.observations.demandCount<SessionCostsStateView>(
            'next-session',
          ) ==
          0,
      'retire old Client cost topic while the dialog remains mounted',
    );
    expect(
      replacement.client.observations.demandCount<SessionCostsStateView>(
        'next-session',
      ),
      1,
    );
    expect(graph.client.existingSessionCosts('next-session'), isNull);
    graph.client.applySessionCosts(
      const SessionCostsStateView(
        sessionId: 'next-session',
        rootAgentId: 'next-agent',
        rootThreadId: 'next',
        archived: false,
        ledgerRevision: 12,
        statisticsPending: false,
        statisticsGap: false,
        cost: SessionCostView(
          sessionId: 'next-session',
          costs: partialUsdCosts,
        ),
      ),
      stamp: ResourceStamp(
        resourceKey: StudioObservation.sessionCosts
            .requestFor('next-session')
            .resourceKey,
        ownerEpoch: 'fixture',
        revision: 12,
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
