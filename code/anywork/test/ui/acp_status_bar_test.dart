import 'package:anywork/src/presentation/providers/typed_observation.dart';
import 'package:anywork/src/features/conversation/acp/acp_views.dart';
import 'package:anywork/src/features/conversation/acp/connectors/acp_status_bar_connector.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_external_history_view_model.dart';
import 'package:anywork/src/features/conversation/acp/view_models/acp_status_bar_view_model.dart';
import 'package:anywork/src/shared/context_technical_summary.dart';
import 'package:anywork/src/shared/studio_context_usage_ring.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/features/status/started_items_state.dart';
import 'package:anywork/src/features/status/started_mcp_section.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/studio_client.dart'
    show
        DomainSyncPhase,
        DomainSyncStatus,
        McpEffectiveSource,
        McpExecutionLocation,
        ThreadMcpLifecycleKind,
        ThreadMcpServerState,
        ThreadMcpStateSnapshot;
import 'package:flutter/gestures.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import 'acp_components_support.dart';

AcpUsageUpdateView _usage(int used, int size, {String? amount}) =>
    AcpUsageUpdateView(
      used: BigInt.from(used),
      size: BigInt.from(size),
      cost: amount == null
          ? null
          : AcpCostView(amount: amount, currency: 'USD'),
    );

const _capabilities = AcpAgentCapabilitiesView(
  image: false,
  audio: false,
  embeddedContext: false,
  loadSession: true,
  listSessions: true,
  resumeSession: true,
);

/// The runtime's answer for one agent: a last completed ACP prompt measured
/// at [tokensPerSecond] and, while a prompt is producing, its [liveRate].
AgentStatisticsSnapshot _agentSnapshot(
  AgentKey agent, {
  int revision = 1,
  double? tokensPerSecond,
  double? liveTokensPerSecond,
  StatisticsEvidence evidence = StatisticsEvidence.measured,
  AgentContextStatistics? context,
  CostSummary? cost,
  AgentUsageTotals totals = const AgentUsageTotals(),
  StatisticsHealth health = const StatisticsHealth(),
}) => AgentStatisticsSnapshot(
  agent: agent,
  ownerEpoch: 'owner-1',
  revision: revision,
  updatedAt: 1700000000,
  active: liveTokensPerSecond == null
      ? null
      : ActiveStatistics(
          instanceId: 'instance',
          runId: 'run',
          transportAttempt: 1,
          phase: StatisticsPhase.running,
          evidence: evidence,
          sourceSequence: 1,
          elapsedMs: 600,
          liveRate: LiveRate(
            tokensPerSecond: liveTokensPerSecond,
            intervalTokens: (liveTokensPerSecond * 0.6).round(),
            intervalMillis: 600,
            evidence: evidence,
          ),
        ),
  lastCompleted: tokensPerSecond == null
      ? null
      : CompletedStatistics(
          recordId: 'record-$revision',
          source: StatisticsSource.acpProtocol,
          unit: ObservationUnit.acpPrompt,
          outcome: ObservationOutcome.succeeded,
          completedAt: 1700000000,
          tokensPerSecond: tokensPerSecond,
          usage: const UsageCounters(),
          usageStatus: UsageReportStatus.reported,
          evidence: evidence,
        ),
  context: context,
  totals: totals,
  costs: cost ?? CostSummary.empty,
  health: health,
);

AgentContextStatistics _context(Object used, int size, {int? previous}) => (
  usedTokens: BigInt.parse(used.toString()),
  sizeTokens: BigInt.from(size),
  previousUsedTokens: previous == null ? null : BigInt.from(previous),
  observedAt: 1700000000,
);

CostSummary _cost(String actual, {bool partial = false}) => CostSummary(
  standard: const CostTotals(
    amounts: [],
    coverage: CostCoverage.empty,
    completeness: CostCompleteness.unknown,
  ),
  actual: CostTotals(
    amounts: [
      CurrencyTotal(
        currency: 'USD',
        knownAmount: actual,
        confirmedAmount: actual,
      ),
    ],
    coverage: CostCoverage.empty,
    completeness: partial
        ? CostCompleteness.partial
        : CostCompleteness.complete,
  ),
);

void main() {
  testWidgets(
    'a physical completion does not replace waiting or resumed status',
    (tester) async {
      final h = await AcpComponentHarness.create();
      addTearDown(() => h.close(tester));
      await tester.pumpWidget(
        h.scope(const AcpStatusBarConnector(threadId: 'thread')),
      );
      await tester.pumpAndSettle();
      final origin = AcpRunIdView(instance: BigInt.one, sequence: BigInt.one);
      final next = AcpRunIdView(instance: BigInt.one, sequence: BigInt.two);
      h.emit(
        AcpActivityUpdatedEventView((
          kind: AcpSessionActivityKind.parked,
          promptRun: null,
          parkedRun: origin,
          detail: null,
        )),
      );
      final completion = AcpCompletedEventView(
        AcpCompletedRunView(
          run: origin,
          completionSequence: BigInt.one,
          result: const AcpSuccessView(
            AcpPromptResponseView(stopReason: AcpStopReasonView.endTurn),
          ),
          summary: '',
          truncated: false,
        ),
      );
      h.emit(completion);
      await tester.pumpAndSettle();
      expect(h.owner.state.lastCompleted?.run, origin);
      expect(find.text('等待唤醒'), findsOneWidget);
      expect(find.text('正在运行'), findsNothing);

      h.emit(
        AcpActivityUpdatedEventView((
          kind: AcpSessionActivityKind.running,
          promptRun: next,
          parkedRun: null,
          detail: null,
        )),
      );
      h.emit(completion);
      await tester.pumpAndSettle();
      expect(find.text('正在运行'), findsOneWidget);
      expect(find.text('等待唤醒'), findsNothing);
    },
  );

  testWidgets(
    'unknown context ring shows neutral fallback and avoids u64 overflow',
    (tester) async {
      final h = await AcpComponentHarness.create();
      addTearDown(() => h.close(tester));
      final semantics = tester.ensureSemantics();
      try {
        await tester.pumpWidget(
          h.scope(const AcpStatusBarConnector(threadId: 'thread')),
        );
        await tester.pumpAndSettle();
        expect(find.byType(ContextUsageRing), findsOneWidget);
        expect(
          tester
              .widget<ContextUsageRing>(find.byType(ContextUsageRing))
              .progress,
          isNull,
        );
        expect(
          tester.getSemantics(find.bySemanticsLabel('上下文')).value,
          '对端暂未报告上下文占用',
        );
        expect(find.textContaining(r'$'), findsNothing);

        final agent = h.agentKeyOf('thread');
        final feed = await h.tokenSpeed.waitForAgentStatistics(agent);
        h.update(_usage(0, 100, amount: '0'));
        await tester.pumpAndSettle();
        expect(
          tester
              .widget<ContextUsageRing>(find.byType(ContextUsageRing))
              .progress,
          isNull,
        );
        feed.emitSnapshot(_agentSnapshot(agent, context: _context(0, 100)));
        await tester.pumpAndSettle();
        expect(
          tester
              .widget<ContextUsageRing>(find.byType(ContextUsageRing))
              .progress,
          0,
        );
        expect(find.textContaining(r'$'), findsNothing);
        expect(find.bySemanticsLabel('上下文'), findsOneWidget);
        expect(
          tester.getSemantics(find.bySemanticsLabel('上下文')).value,
          contains('0%'),
        );

        h.update(_usage(25, 100, amount: '1.5'));
        feed.emitSnapshot(
          _agentSnapshot(agent, revision: 2, context: _context(25, 100)),
        );
        await tester.pumpAndSettle();
        expect(
          tester
              .widget<ContextUsageRing>(find.byType(ContextUsageRing))
              .progress,
          0.25,
        );
        expect(
          tester.getSemantics(find.bySemanticsLabel('上下文')).value,
          contains('25%'),
        );

        h.update(_usage(1, 1000));
        feed.emitSnapshot(
          _agentSnapshot(agent, revision: 3, context: _context(1, 1000)),
        );
        await tester.pumpAndSettle();
        expect(
          tester.getSemantics(find.bySemanticsLabel('上下文')).value,
          contains('<1%'),
        );
        h.update(_usage(999, 1000));
        feed.emitSnapshot(
          _agentSnapshot(agent, revision: 4, context: _context(999, 1000)),
        );
        await tester.pumpAndSettle();
        expect(
          tester.getSemantics(find.bySemanticsLabel('上下文')).value,
          contains('<100%'),
        );

        h.update(_usage(25, 100));
        await tester.pumpAndSettle();
        expect(
          tester
              .widget<ContextUsageRing>(find.byType(ContextUsageRing))
              .progress,
          0.999,
        );

        // Zero capacity falls back to a neutral ring rather than disappearing.
        h.update(_usage(25, 0, amount: '2'));
        feed.emitSnapshot(
          _agentSnapshot(agent, revision: 5, context: _context(25, 0)),
        );
        await tester.pumpAndSettle();
        expect(find.byType(ContextUsageRing), findsOneWidget);
        expect(
          tester
              .widget<ContextUsageRing>(find.byType(ContextUsageRing))
              .progress,
          isNull,
        );
        expect(find.bySemanticsLabel('上下文'), findsOneWidget);

        h.update(
          AcpUsageUpdateView(
            used: BigInt.parse('18446744073709551615'),
            size: BigInt.one,
          ),
        );
        feed.emitSnapshot(
          _agentSnapshot(
            agent,
            revision: 6,
            context: _context('18446744073709551615', 1),
          ),
        );
        await tester.pumpAndSettle();
        expect(
          tester.getSemantics(find.bySemanticsLabel('上下文')).value,
          contains('1844674407370955161500%'),
        );
        expect(
          tester
              .widget<ContextUsageRing>(find.byType(ContextUsageRing))
              .progress,
          1,
        );
        expect(tester.takeException(), isNull);
      } finally {
        semantics.dispose();
      }
    },
  );

  testWidgets('independent VM notifications and component rebuilds', (
    tester,
  ) async {
    final h = await AcpComponentHarness.create(
      updates: [_usage(25, 100, amount: '1')],
    );
    addTearDown(() => h.close(tester));
    await tester.pumpWidget(
      h.scope(const AcpStatusBarConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();
    final agent = h.agentKeyOf('thread');
    final feed = await h.tokenSpeed.waitForAgentStatistics(agent);
    feed.emitSnapshot(_agentSnapshot(agent, context: _context(25, 100)));
    await tester.pumpAndSettle();
    final container = ProviderScope.containerOf(
      tester.element(find.byType(AcpStatusBarConnector)),
    );
    final changes = [0, 0, 0, 0, 0];
    final subscriptions = [
      container.listen(
        acpStatusBarViewModelProvider('thread'),
        (_, _) => changes[0]++,
      ),
      container.listen(
        acpContextUsageViewModelProvider('thread'),
        (_, _) => changes[1]++,
      ),
      container.listen(
        acpCostViewModelProvider('thread'),
        (_, _) => changes[2]++,
      ),
      container.listen(
        acpExternalHistoryButtonViewModelProvider('thread'),
        (_, _) => changes[3]++,
      ),
      container.listen(
        observe<TokenSpeedSnapshot>(agent).select((state) => state.value),
        (_, _) => changes[4]++,
      ),
    ];
    addTearDown(() {
      for (final subscription in subscriptions) {
        subscription.close();
      }
    });
    List<Widget> readouts() => [
      tester.widget(find.byType(AcpConnectionStatusView)),
      tester.widget(find.byType(AcpContextUsageView)),
      tester.widget(find.byType(AcpCostReadoutView)),
      tester.widget(find.byType(AcpExternalHistoryButtonView)),
      tester.widget(find.byType(AcpThroughputReadoutView)),
    ];
    var before = readouts();
    final layout = tester.widget(find.byType(AcpStatusBarView));
    void expectChanges(List<int> expected) {
      expect(changes, expected);
      final after = readouts();
      for (var i = 0; i < expected.length; i++) {
        expect(
          identical(after[i], before[i]),
          expected[i] == 0,
          reason: 'Only dependent component $i may rebuild',
        );
        changes[i] = 0;
      }
      before = after;
      expect(tester.widget(find.byType(AcpStatusBarView)), same(layout));
    }

    h.entry(acpTextEntry(0, 'text'));
    await tester.pumpAndSettle();
    expectChanges([0, 0, 0, 0, 0]);
    expect(find.byType(AcpContextDetailView), findsNothing);
    expect(find.byType(AcpCostDetailView), findsNothing);
    expect(find.byType(AcpSessionDetailView), findsNothing);
    h.update(_usage(25, 100, amount: '2'));
    await tester.pumpAndSettle();
    expectChanges([0, 0, 0, 0, 0]);
    h.update(_usage(50, 100, amount: '2'));
    feed.emitSnapshot(
      _agentSnapshot(agent, revision: 2, context: _context(50, 100)),
    );
    await tester.pumpAndSettle();
    expectChanges([0, 1, 0, 0, 0]);
    h.update(_usage(50, 100));
    await tester.pumpAndSettle();
    // Raw cost is carried only by protocol state.
    expectChanges([0, 0, 0, 0, 0]);
    h.update(_usage(50, 100, amount: '2'));
    await tester.pumpAndSettle();
    expectChanges([0, 0, 0, 0, 0]);
    h.update(_usage(50, 0, amount: '2'));
    feed.emitSnapshot(
      _agentSnapshot(agent, revision: 3, context: _context(50, 0)),
    );
    await tester.pumpAndSettle();
    expectChanges([0, 1, 0, 0, 0]);
    h.update(_usage(50, 100, amount: '2'));
    feed.emitSnapshot(
      _agentSnapshot(agent, revision: 4, context: _context(50, 100)),
    );
    await tester.pumpAndSettle();
    expectChanges([0, 1, 0, 0, 0]);
    h.emit(const AcpInitializedEventView(_capabilities));
    await tester.pumpAndSettle();
    expectChanges([0, 0, 0, 1, 0]);

    // Equal metric values and unrelated capability changes do not notify.
    h.update(_usage(50, 100, amount: '2'));
    h.emit(
      const AcpInitializedEventView(
        AcpAgentCapabilitiesView(
          image: true,
          audio: true,
          embeddedContext: true,
          loadSession: true,
          listSessions: true,
          resumeSession: true,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expectChanges([0, 0, 0, 0, 0]);

    final run = AcpRunIdView(instance: BigInt.one, sequence: BigInt.one);
    h.port.run = run;
    await h.owner.send(const [AcpTextContentView(text: 'question')]);
    await tester.pumpAndSettle();
    expectChanges([0, 0, 0, 0, 0]);
    h.emit(
      AcpActivityUpdatedEventView((
        kind: AcpSessionActivityKind.running,
        promptRun: run,
        parkedRun: null,
        detail: null,
      )),
    );
    await tester.pumpAndSettle();
    expectChanges([1, 0, 0, 0, 0]);
    h.emit(
      const AcpUpdateEventView(
        AcpSessionNotificationView(
          sessionId: AcpRemoteSessionId('remote'),
          update: AcpAgentMessageChunkView(
            AcpContentChunkView(
              content: AcpTextContentView(text: 'streaming text'),
            ),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('40 词元/秒'), findsNothing);
    expectChanges([0, 0, 0, 0, 0]);
    h.tokenSpeed.emit(
      agent,
      const TokenSpeedSnapshot(
        tokensPerSecond: 20,
        source: TokenSpeedSource.lastCompleted,
        evidence: StatisticsEvidence.estimated,
      ),
    );
    await tester.pumpAndSettle();
    expect(
      tester
          .widget<AcpThroughputReadoutView>(
            find.byType(AcpThroughputReadoutView),
          )
          .tokensPerSecond,
      isNull,
    );
    expectChanges([0, 0, 0, 0, 1]);
    feed.emitSnapshot(
      _agentSnapshot(
        agent,
        revision: 5,
        context: _context(50, 100),
        cost: _cost('2'),
        tokensPerSecond: 40,
        evidence: StatisticsEvidence.measured,
      ),
    );
    h.tokenSpeed.emit(
      agent,
      const TokenSpeedSnapshot(
        tokensPerSecond: 40,
        source: TokenSpeedSource.lastCompleted,
        evidence: StatisticsEvidence.measured,
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('40 词元/秒'), findsOneWidget);
    expectChanges([0, 0, 1, 0, 1]);
    // An equal rate at a newer revision does not rebuild the readout.
    h.tokenSpeed.emit(
      agent,
      const TokenSpeedSnapshot(
        tokensPerSecond: 40,
        source: TokenSpeedSource.lastCompleted,
        evidence: StatisticsEvidence.measured,
      ),
    );
    feed.emitSnapshot(
      _agentSnapshot(
        agent,
        revision: 6,
        context: _context(50, 100),
        cost: _cost('2'),
        tokensPerSecond: 40,
        evidence: StatisticsEvidence.measured,
      ),
    );
    await tester.pumpAndSettle();
    expectChanges([0, 0, 0, 0, 0]);
    h.emit(
      AcpCompletedEventView(
        AcpCompletedRunView(
          run: run,
          completionSequence: BigInt.one,
          result: const AcpSuccessView(
            AcpPromptResponseView(stopReason: AcpStopReasonView.maxTokens),
          ),
          summary: 'done',
          truncated: false,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expectChanges([0, 0, 0, 0, 0]);
    h.emit(
      const AcpActivityUpdatedEventView((
        kind: AcpSessionActivityKind.completed,
        promptRun: null,
        parkedRun: null,
        detail: 'max_tokens',
      )),
    );
    await tester.pumpAndSettle();
    // Prompt completion retains the most recent measured generation.
    expectChanges([1, 0, 0, 0, 0]);
    expect(find.text('40 词元/秒'), findsOneWidget);
    expect(
      tester
          .widget<AcpConnectionStatusView>(find.byType(AcpConnectionStatusView))
          .state
          .stopReason,
      AcpStopReasonKind.maxTokens,
    );
    h.emit(const AcpGapEventView(AcpObservationGapView.windowExceeded));
    await tester.pumpAndSettle();
    expectChanges([1, 1, 0, 1, 0]);
    expect(find.byType(ContextUsageRing), findsOneWidget);
    expect(
      tester.widget<ContextUsageRing>(find.byType(ContextUsageRing)).progress,
      0.5,
    );
    expect(find.text(r'$2.00'), findsNothing);
    expect(find.text('40 词元/秒'), findsOneWidget);
    expect(h.port.calls.where((call) => call.$1 == 'open'), hasLength(1));
    expect(h.tokenSpeed.agentStatisticsOpenCount(agent), 1);
  });

  for (final end in ['eof', 'failure']) {
    testWidgets('$end retains last valid metrics in status bar', (
      tester,
    ) async {
      final h = await AcpComponentHarness.create(
        updates: [_usage(25, 100, amount: '1')],
      );
      addTearDown(() => h.close(tester));
      await tester.pumpWidget(
        h.scope(const AcpStatusBarConnector(threadId: 'thread')),
      );
      await tester.pumpAndSettle();
      // A measured completed prompt of the agent is the last known speed;
      // it outlives the conversation stream.
      final agent = h.agentKeyOf('thread');
      final feed = await h.tokenSpeed.waitForAgentStatistics(agent);
      feed.emitSnapshot(
        _agentSnapshot(
          agent,
          tokensPerSecond: 60,
          context: _context(25, 100),
          cost: _cost('1'),
        ),
      );
      h.tokenSpeed.emit(
        agent,
        const TokenSpeedSnapshot(
          tokensPerSecond: 60,
          source: TokenSpeedSource.lastCompleted,
          evidence: StatisticsEvidence.measured,
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byType(ContextUsageRing), findsOneWidget);
      expect(find.text(r'$1.00'), findsNothing);
      expect(find.text('60 词元/秒'), findsOneWidget);
      if (end == 'eof') {
        h.source.read!.complete(null);
      } else {
        h.source.read!.completeError(StateError('disconnected'));
      }
      await tester.pumpAndSettle();
      expect(find.byType(ContextUsageRing), findsOneWidget);
      expect(
        tester.widget<ContextUsageRing>(find.byType(ContextUsageRing)).progress,
        0.25,
      );
      expect(find.text(r'$1.00'), findsNothing);
      expect(find.text('60 词元/秒'), findsOneWidget);
    });
  }

  testWidgets('thread switching borrows owners and never inherits usage', (
    tester,
  ) async {
    final first = await AcpComponentHarness.create(
      updates: [_usage(25, 100, amount: '1')],
    );
    addTearDown(() => first.close(tester));
    final second = await first.openSecondConversation();
    final thread = ValueNotifier('thread');
    addTearDown(thread.dispose);
    await tester.pumpWidget(
      first.scope(
        ValueListenableBuilder<String>(
          valueListenable: thread,
          builder: (context, id, _) => AcpStatusBarConnector(threadId: id),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final firstKey = first.agentKeyOf('thread');
    final firstFeed = await first.tokenSpeed.waitForAgentStatistics(firstKey);
    firstFeed.emitSnapshot(
      _agentSnapshot(firstKey, context: _context(25, 100), cost: _cost('1')),
    );
    await tester.pumpAndSettle();
    expect(find.text(r'$1.00'), findsNothing);
    expect(
      tester.widget<ContextUsageRing>(find.byType(ContextUsageRing)).progress,
      0.25,
    );
    thread.value = 'second';
    await tester.pumpAndSettle();
    expect(
      tester.widget<ContextUsageRing>(find.byType(ContextUsageRing)).progress,
      isNull,
    );
    expect(find.text(r'$1.00'), findsNothing);
    second.source.read!.complete(
      AcpEventFrameView(
        AcpUpdateEventView(
          AcpSessionNotificationView(
            sessionId: const AcpRemoteSessionId('remote-second'),
            update: _usage(80, 100, amount: '3'),
          ),
        ),
      ),
    );
    await tester.pumpAndSettle();
    final secondKey = first.agentKeyOf('second');
    final secondFeed = await first.tokenSpeed.waitForAgentStatistics(secondKey);
    secondFeed.emitSnapshot(
      _agentSnapshot(secondKey, context: _context(80, 100), cost: _cost('3')),
    );
    await tester.pumpAndSettle();
    expect(find.text(r'$3.00'), findsNothing);
    expect(
      tester.widget<ContextUsageRing>(find.byType(ContextUsageRing)).progress,
      0.8,
    );
    thread.value = 'thread';
    await tester.pumpAndSettle();
    final reopenedFeed = await first.tokenSpeed.waitForAgentStatistics(
      firstKey,
      2,
    );
    reopenedFeed.emitSnapshot(
      _agentSnapshot(
        firstKey,
        revision: 2,
        context: _context(25, 100),
        cost: _cost('1'),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text(r'$1.00'), findsNothing);
    expect(
      tester.widget<ContextUsageRing>(find.byType(ContextUsageRing)).progress,
      0.25,
    );
    expect(first.source.closeSignals, 0);
    expect(second.source.closeSignals, 0);
    expect(first.source.closes, 0);
    expect(second.source.closes, 0);
    expect(
      first.client.acpSessions.conversationForThread('thread'),
      first.owner,
    );
    expect(
      first.client.acpSessions.conversationForThread('second'),
      second.owner,
    );
    final opens = first.port.calls
        .where((call) => call.$1 == 'open')
        .map((call) => (call.$2 as OpenAcpSessionRequestView).threadId);
    expect(opens, ['thread', 'second']);
  });

  testWidgets('narrow status bar scrolls horizontally without overflow', (
    tester,
  ) async {
    await tester.pumpWidget(
      acpTestApp(
        Center(
          child: SizedBox(
            width: 150,
            child: AcpStatusBarView(
              status: const AcpConnectionStatusView(
                state: AcpStatusBarViewState(
                  phase: AcpSessionStatusPhase.completed,
                  stopReason: AcpStopReasonKind.maxTokens,
                  provenance: AcpHistoryOriginKind.loadReplay,
                ),
              ),
              contextUsage: AcpContextUsageView(
                state: (used: BigInt.one, size: BigInt.two, isLive: true),
              ),
              cost: AcpCostReadoutView(state: _cost('12')),
              externalHistory: AcpExternalHistoryButtonView(
                threadId: 'thread',
                state: const AcpExternalHistoryButtonState(
                  status: AcpExternalHistoryAvailability.available,
                ),
                onOpen: () {},
              ),
            ),
          ),
        ),
      ),
    );
    expect(tester.getSize(find.byType(AcpStatusBarView)).height, 38);
    expect(tester.takeException(), isNull);
    final scroll = tester.state<ScrollableState>(find.byType(Scrollable));
    expect(scroll.position.maxScrollExtent, greaterThan(0));
    await tester.drag(
      find.byType(SingleChildScrollView),
      const Offset(-600, 0),
    );
    await tester.pumpAndSettle();
    expect(
      find
          .byKey(ValueKey(AcpViewKeyValues.externalHistoryButton('thread')))
          .hitTestable(),
      findsOneWidget,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('ACP capability menu presents the live loaded skills', (
    tester,
  ) async {
    final h = await AcpComponentHarness.create();
    addTearDown(() => h.close(tester));
    await tester.pumpWidget(
      h.scope(const AcpStatusBarConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();

    final menu = find.byKey(StudioDriverKeys.statusStartedItems);
    expect(menu, findsOneWidget);
    await tester.tap(menu);
    await tester.pumpAndSettle();
    expect(find.text('技能'), findsOneWidget);
    expect(find.text('0'), findsOneWidget);

    h.emit(
      AcpActiveSkillsUpdatedEventView([
        ('acp-skill-alpha', 'project'),
        ('acp-skill-beta', 'user'),
      ]),
    );
    await tester.pumpAndSettle();

    expect(find.text('技能'), findsOneWidget);
    expect(find.text('acp-skill-alpha'), findsOneWidget);
    expect(find.text('acp-skill-beta'), findsOneWidget);
    expect(find.text('项目'), findsOneWidget);
    expect(find.text('用户'), findsOneWidget);
    // ACP 菜单只有技能与 MCP：没有 LSP 契约，也不读取 Native 会话源。
    expect(find.text('MCP'), findsOneWidget);
    expect(find.text('LSP'), findsNothing);
    // 该会话此刻没有活动 owner：说明真实状态，不把冷态说成“0 个服务”，也不提供
    // 无从执行的重连入口。
    expect(find.text('未活动'), findsOneWidget);
    expect(find.byKey(StudioDriverKeys.mcpResetAll), findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets('ACP started items follow the authoritative owner fact', (
    tester,
  ) async {
    final h = await AcpComponentHarness.create();
    addTearDown(() => h.close(tester));
    await tester.pumpWidget(
      h.scope(const AcpStatusBarConnector(threadId: 'thread')),
    );
    await tester.pumpAndSettle();

    h.showThreadMcpPage();
    // 活跃 owner 且 0 台 server：这是“已启动但没有配置服务”，不是“没有 owner”。
    await h.emitThreadMcp(
      const ThreadMcpStateSnapshot(
        threadId: 'thread',
        generation: 2,
        active: true,
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(StudioDriverKeys.statusStartedItems));
    await tester.pumpAndSettle();
    expect(find.text('没有 MCP 服务器'), findsOneWidget);
    expect(find.text('未活动'), findsNothing);
    expect(find.byKey(StudioDriverKeys.mcpResetAll), findsOneWidget);
    expect(tester.takeException(), isNull);

    await h.emitThreadMcp(
      const ThreadMcpStateSnapshot(
        threadId: 'thread',
        generation: 3,
        active: true,
        servers: [
          ThreadMcpServerState(
            id: 'postgres',
            effectiveSource: McpEffectiveSource.hostServer,
            executionLocation: McpExecutionLocation.hostLocal(),
            transport: 'stdio',
            endpointSummary: 'uvx mcp-server-postgres',
            lifecycle: ThreadMcpLifecycleKind.available,
            toolCount: 2,
          ),
        ],
      ),
    );
    await tester.pumpAndSettle();
    expect(
      find.byKey(StudioDriverKeys.mcpServerRow('postgres')),
      findsOneWidget,
    );
    expect(
      find.byKey(StudioDriverKeys.mcpResetServer('postgres')),
      findsOneWidget,
    );
    expect(
      find.descendant(
        of: find.byKey(StudioDriverKeys.mcpServerRow('postgres')),
        matching: find.text('主机'),
      ),
      findsOneWidget,
    );
    expect(find.textContaining('2'), findsWidgets);

    // owner 退出：不再显示服务行，也不保留任何重连入口。
    await h.emitThreadMcp(
      const ThreadMcpStateSnapshot(
        threadId: 'thread',
        generation: 4,
        active: false,
      ),
    );
    await tester.pumpAndSettle();
    expect(find.text('未活动'), findsOneWidget);
    expect(find.byKey(StudioDriverKeys.mcpServerRow('postgres')), findsNothing);
    expect(find.byKey(StudioDriverKeys.mcpResetAll), findsNothing);
    expect(
      find.byKey(StudioDriverKeys.mcpResetServer('postgres')),
      findsNothing,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('MCP section keeps observation retry separate from reconnect', (
    tester,
  ) async {
    var retries = 0;
    var reconnects = 0;
    await tester.pumpWidget(
      acpTestApp(
        StartedMcpSection(
          services: const [
            StartedService(
              id: 'postgres',
              name: 'postgres',
              status: StartedServiceStatus.ready,
              toolCount: 2,
            ),
          ],
          sync: const DomainSyncStatus(
            phase: DomainSyncPhase.failed,
            errorMessage: 'thread MCP observation unavailable',
          ),
          total: 1,
          onRetrySync: () => retries += 1,
          onReconnect: (_) => reconnects += 1,
          onReconnectAll: () => reconnects += 1,
        ),
      ),
    );
    await tester.pumpAndSettle();

    // 同步失败入口重新取得分区事实，不冒充重连命令。
    expect(find.byKey(StudioDriverKeys.mcpSyncRetry), findsOneWidget);
    await tester.tap(find.byKey(StudioDriverKeys.mcpSyncRetry));
    await tester.pumpAndSettle();
    expect(retries, 1);
    expect(reconnects, 0);

    // 没有同步失败时不出现重试入口，重连入口仍各自可达。
    await tester.pumpWidget(
      acpTestApp(
        StartedMcpSection(
          services: const [
            StartedService(
              id: 'postgres',
              name: 'postgres',
              status: StartedServiceStatus.ready,
              toolCount: 2,
            ),
          ],
          sync: const DomainSyncStatus(phase: DomainSyncPhase.ready),
          total: 1,
          onReconnect: (_) => reconnects += 1,
          onReconnectAll: () => reconnects += 1,
        ),
      ),
    );
    await tester.pumpAndSettle();
    expect(find.byKey(StudioDriverKeys.mcpSyncRetry), findsNothing);
    expect(find.byKey(StudioDriverKeys.mcpResetAll), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'ACP hover observes committed usage and costs without extra reads',
    (tester) async {
      final h = await AcpComponentHarness.create();
      addTearDown(() => h.close(tester));
      await tester.pumpWidget(
        h.scope(const AcpStatusBarConnector(threadId: 'thread')),
      );
      await tester.pumpAndSettle();
      expect(find.byType(AcpContextDetailView), findsNothing);

      h.emit(
        const AcpInitializedEventView(
          AcpAgentCapabilitiesView(
            image: true,
            audio: false,
            embeddedContext: true,
            loadSession: true,
            listSessions: true,
            resumeSession: true,
          ),
          serverInfo: AcpServerInfoView(
            name: 'codex-acp',
            version: '0.9.4',
            title: 'Codex CLI',
          ),
        ),
      );
      h.update(
        AcpConfigOptionsUpdateView(
          configOptions: [
            AcpSessionConfigOptionView(
              id: const AcpConfigId('model'),
              name: '模型',
              kind: AcpSelectConfigView(
                currentValue: const AcpConfigValueId('gpt-5'),
                options: AcpUngroupedOptionsView(const [
                  AcpSelectOptionView(
                    value: AcpConfigValueId('gpt-5'),
                    name: 'GPT-5',
                  ),
                ]),
              ),
            ),
            acpBooleanFixture,
          ],
        ),
      );
      h.update(_usage(50000, 200000, amount: '0.2'));
      h.update(_usage(64500, 200000, amount: '0.42'));
      final run = AcpRunIdView(instance: BigInt.one, sequence: BigInt.one);
      h.port.run = run;
      await h.owner.send(const [AcpTextContentView(text: 'hi')]);
      h.emit(
        AcpCompletedEventView(
          AcpCompletedRunView(
            run: run,
            completionSequence: BigInt.one,
            result: const AcpSuccessView(
              AcpPromptResponseView(stopReason: AcpStopReasonView.endTurn),
            ),
            summary: 'ok',
            truncated: false,
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byType(AcpContextDetailView), findsNothing);

      final agent = h.agentKeyOf('thread');
      final feed = await h.tokenSpeed.waitForAgentStatistics(agent);
      const totals = AgentUsageTotals(
        measured: TokenCounters(
          inputTokens: KnownCounter(
            known: 183400,
            completeness: StatisticsCompleteness.partial,
            covered: 1,
            applicable: 2,
            reasons: [CoverageReason.providerUnreported],
          ),
          outputTokens: KnownCounter(
            known: 24500,
            completeness: StatisticsCompleteness.complete,
            covered: 2,
            applicable: 2,
          ),
          reasoningTokens: KnownCounter(
            known: 121,
            completeness: StatisticsCompleteness.partial,
            covered: 1,
            applicable: 2,
            reasons: [CoverageReason.providerUnreported],
          ),
        ),
        knownInternalApiCalls: KnownCounter(
          known: 20,
          completeness: StatisticsCompleteness.partial,
          covered: 1,
          applicable: 2,
          reasons: [CoverageReason.providerUnreported],
        ),
      );
      feed.emitSnapshot(
        _agentSnapshot(
          agent,
          context: _context(64500, 200000, previous: 50000),
          totals: totals,
          cost: _cost('0.0000145'),
        ),
      );
      await tester.pumpAndSettle();
      final ring = tester.widget<AcpContextUsageView>(
        find.byType(AcpContextUsageView),
      );
      expect(find.byType(ContextTechnicalSummary), findsNothing);
      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      addTearDown(mouse.removePointer);
      await mouse.addPointer(location: Offset.zero);
      await mouse.moveTo(
        tester.getCenter(
          find.byKey(ValueKey(AcpViewKeyValues.contextUsage('thread'))),
        ),
      );
      await tester.pump(const Duration(milliseconds: 160));
      await tester.pumpAndSettle();

      final detailFinder = find.byKey(
        ValueKey(AcpViewKeyValues.contextUsageDetail('thread')),
      );
      expect(detailFinder, findsOneWidget);
      expect(find.byType(AcpContextDetailView), findsOneWidget);
      expect(find.byType(AcpCostDetailView), findsNothing);
      expect(find.byType(AcpSessionDetailView), findsNothing);

      expect(find.text('64.5k / 200k'), findsOneWidget);
      expect(find.text('32%'), findsOneWidget);
      expect(find.text('剩余可用 135.5k'), findsOneWidget);

      expect(find.text('183.4k'), findsOneWidget);
      expect(find.text('24.5k'), findsOneWidget);
      expect(find.text('121'), findsOneWidget);
      expect(find.text('已核实的内部调用'), findsOneWidget);
      expect(find.text('20'), findsOneWidget);
      expect(find.text('1/2 · 未报告'), findsNothing);
      await mouse.moveTo(tester.getCenter(find.text('24.5k')));
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('1/2 · 未报告'), findsNothing);
      expect(detailFinder, findsOneWidget);
      for (final value in ['183.4k', '121', '20']) {
        await mouse.moveTo(tester.getCenter(find.text(value)));
        await tester.pump(const Duration(milliseconds: 500));
        expect(find.text('1/2 · 未报告'), findsOneWidget);
        final bubble = find.byKey(const ValueKey('context_coverage_tooltip'));
        final bubbleRect = tester.getRect(bubble);
        final viewport =
            tester.view.physicalSize / tester.view.devicePixelRatio;
        expect(bubbleRect.width, lessThan(viewport.width / 2));
        expect(bubbleRect.left, greaterThanOrEqualTo(0));
        expect(bubbleRect.right, lessThanOrEqualTo(viewport.width));
      }
      await mouse.moveTo(tester.getCenter(find.text(r'$0.00')));
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('1/2 · 未报告'), findsNothing);
      expect(detailFinder, findsOneWidget);
      expect(find.text(r'$0.00'), findsOneWidget);
      expect(find.text('缓存命中率'), findsNothing);
      feed.emitSnapshot(
        _agentSnapshot(
          agent,
          revision: 2,
          context: _context(64500, 200000, previous: 50000),
          totals: totals,
          cost: _cost('1.235'),
          health: const StatisticsHealth(statisticsPending: true),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text(r'$1.24'), findsOneWidget);
      expect(find.text('费用账本更新中'), findsOneWidget);
      expect(
        tester.widget<AcpContextUsageView>(find.byType(AcpContextUsageView)),
        same(ring),
      );
      expect(h.agentStatistics.historyQueries, isEmpty);
      expect(h.agentStatistics.costReads, 0);
      expect(h.tokenSpeed.agentStatisticsOpenCount(agent), 1);

      // Only the committed agent totals are used.
      expect(
        find.descendant(of: detailFinder, matching: find.text('80 词元/秒')),
        findsNothing,
      );
      expect(find.text(r'$0.42'), findsNothing);
      expect(find.text('Codex CLI'), findsNothing);
      expect(find.text('GPT-5'), findsNothing);
      expect(find.text('图片输入'), findsNothing);
      expect(find.text(acpRemoteFixture.value), findsNothing);

      h.emit(const AcpGapEventView(AcpObservationGapView.disconnected));
      await tester.pumpAndSettle();
      expect(find.text('上次快照'), findsOneWidget);
      expect(find.text('64.5k / 200k'), findsOneWidget);
      final retainedRing = tester.widget<AcpContextUsageView>(
        find.byType(AcpContextUsageView),
      );
      await mouse.moveTo(const Offset(10, 10));
      await tester.pumpAndSettle();
      expect(find.byType(ContextTechnicalSummary), findsNothing);
      feed.emitSnapshot(
        _agentSnapshot(
          agent,
          revision: 3,
          context: _context(64500, 200000, previous: 50000),
          totals: totals,
          cost: _cost('4'),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        tester.widget<AcpContextUsageView>(find.byType(AcpContextUsageView)),
        same(retainedRing),
      );
      expect(find.text(r'$4.00'), findsNothing);
      expect(h.agentStatistics.historyQueries, isEmpty);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'ACP throughput stays visible and accessible without a hover popover',
    (tester) async {
      final h = await AcpComponentHarness.create();
      addTearDown(() => h.close(tester));
      await tester.pumpWidget(
        h.scope(const AcpStatusBarConnector(threadId: 'thread')),
      );
      final run = AcpRunIdView(instance: BigInt.one, sequence: BigInt.one);
      h.port.run = run;
      await h.owner.send(const [AcpTextContentView(text: 'hi')]);
      h.emit(
        AcpCompletedEventView(
          AcpCompletedRunView(
            run: run,
            completionSequence: BigInt.one,
            result: const AcpSuccessView(
              AcpPromptResponseView(stopReason: AcpStopReasonView.endTurn),
            ),
            summary: 'ok',
            truncated: false,
          ),
        ),
      );
      await tester.pumpAndSettle();
      // Prompt completion alone cannot establish a measured speed.
      expect(find.text('80 词元/秒'), findsNothing);
      final agent = h.agentKeyOf('thread');
      h.tokenSpeed.emit(
        agent,
        const TokenSpeedSnapshot(
          tokensPerSecond: 80,
          source: TokenSpeedSource.lastCompleted,
          evidence: StatisticsEvidence.measured,
        ),
      );
      await tester.pumpAndSettle();

      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      addTearDown(mouse.removePointer);
      await mouse.addPointer(location: Offset.zero);
      final speedItem = find.byKey(
        ValueKey(AcpViewKeyValues.throughput('thread')),
      );
      Future<void> expectSpeedWithoutPopover(String speed) async {
        expect(find.text(speed), findsOneWidget);
        expect(find.bySemanticsLabel('词元速度: $speed'), findsOneWidget);
        await mouse.moveTo(tester.getCenter(speedItem));
        await tester.pump(const Duration(milliseconds: 500));
        await tester.pumpAndSettle();

        expect(find.textContaining(speed, findRichText: true), findsOneWidget);
        expect(find.text('实时'), findsNothing);
        expect(find.text('≈ 320'), findsNothing);
        await mouse.moveTo(Offset.zero);
        await tester.pumpAndSettle();
      }

      await expectSpeedWithoutPopover('80 词元/秒');
      // A producing prompt replaces the last completed rate with its live
      // rate.
      h.tokenSpeed.emit(
        agent,
        const TokenSpeedSnapshot(
          tokensPerSecond: 150,
          source: TokenSpeedSource.live,
          evidence: StatisticsEvidence.measured,
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('80 词元/秒'), findsNothing);
      await expectSpeedWithoutPopover('150 词元/秒');

      h.emit(const AcpGapEventView(AcpObservationGapView.disconnected));
      await tester.pumpAndSettle();
      expect(find.text('150 词元/秒'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'ACP shows ledger dimensions without treating the peer lifetime total as Actual',
    (tester) async {
      final h = await AcpComponentHarness.create();
      addTearDown(() => h.close(tester));
      await tester.pumpWidget(
        h.scope(const AcpStatusBarConnector(threadId: 'thread')),
      );
      h.update(_usage(64500, 200000, amount: '0.42'));
      await tester.pumpAndSettle();
      final trigger = find.byKey(ValueKey(AcpViewKeyValues.cost('thread')));
      expect(trigger, findsNothing);
      final agent = h.agentKeyOf('thread');
      final feed = await h.tokenSpeed.waitForAgentStatistics(agent);
      feed.emitSnapshot(
        _agentSnapshot(agent, cost: _cost('0.15', partial: true)),
      );
      await tester.pumpAndSettle();
      expect(find.text(r'$0.15'), findsNothing);
      expect(find.byType(AcpCostDetailView), findsNothing);
      expect(
        find.descendant(of: trigger, matching: find.text('—')),
        findsOneWidget,
      );

      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      addTearDown(mouse.removePointer);
      await mouse.addPointer(location: Offset.zero);
      await mouse.moveTo(
        tester.getCenter(find.byKey(ValueKey(AcpViewKeyValues.cost('thread')))),
      );
      await tester.pump(const Duration(milliseconds: 160));
      await tester.pumpAndSettle();

      final costDetailFinder = find.byKey(
        ValueKey(AcpViewKeyValues.costDetail('thread')),
      );
      expect(costDetailFinder, findsOneWidget);
      expect(find.byType(AcpCostDetailView), findsOneWidget);
      expect(find.byType(AcpContextDetailView), findsNothing);
      expect(find.byType(AcpSessionDetailView), findsNothing);

      expect(
        find.descendant(of: costDetailFinder, matching: find.text('覆盖不完整')),
        findsNothing,
      );
      expect(
        find.descendant(of: costDetailFinder, matching: find.text('标准费用')),
        findsOneWidget,
      );
      expect(
        find.descendant(of: costDetailFinder, matching: find.text('未知')),
        findsOneWidget,
      );
      expect(
        find.descendant(of: costDetailFinder, matching: find.text(r'$0.15')),
        findsOneWidget,
      );
      expect(
        find.descendant(of: costDetailFinder, matching: find.text('已确认')),
        findsOneWidget,
      );
      expect(find.textContaining('0.42'), findsNothing);
      expect(find.text('64.5k / 200k'), findsNothing);

      await mouse.moveTo(Offset.zero);
      h.emit(const AcpGapEventView(AcpObservationGapView.disconnected));
      await tester.pumpAndSettle();
      expect(costDetailFinder, findsNothing);
      expect(find.text(r'$0.15'), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'hovering ACP connection status mounts session info detail popover',
    (tester) async {
      final h = await AcpComponentHarness.create();
      addTearDown(() => h.close(tester));
      await tester.pumpWidget(
        h.scope(const AcpStatusBarConnector(threadId: 'thread')),
      );
      h.emit(
        const AcpInitializedEventView(
          AcpAgentCapabilitiesView(
            image: true,
            audio: false,
            embeddedContext: true,
            loadSession: true,
            listSessions: true,
            resumeSession: true,
          ),
          serverInfo: AcpServerInfoView(
            name: 'codex-acp',
            version: '0.9.4',
            title: 'Codex CLI',
          ),
        ),
      );
      h.update(
        AcpConfigOptionsUpdateView(
          configOptions: [
            AcpSessionConfigOptionView(
              id: const AcpConfigId('model'),
              name: '模型',
              kind: AcpSelectConfigView(
                currentValue: const AcpConfigValueId('gpt-5'),
                options: AcpUngroupedOptionsView(const [
                  AcpSelectOptionView(
                    value: AcpConfigValueId('gpt-5'),
                    name: 'GPT-5',
                  ),
                ]),
              ),
            ),
            acpBooleanFixture,
          ],
        ),
      );
      final run = AcpRunIdView(instance: BigInt.one, sequence: BigInt.one);
      h.port.run = run;
      await h.owner.send(const [AcpTextContentView(text: 'hi')]);
      h.emit(
        AcpCompletedEventView(
          AcpCompletedRunView(
            run: run,
            completionSequence: BigInt.one,
            result: const AcpSuccessView(
              AcpPromptResponseView(stopReason: AcpStopReasonView.endTurn),
            ),
            summary: 'ok',
            truncated: false,
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byType(AcpSessionDetailView), findsNothing);

      final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
      addTearDown(mouse.removePointer);
      await mouse.addPointer(location: Offset.zero);
      await mouse.moveTo(
        tester.getCenter(
          find.byKey(ValueKey(AcpViewKeyValues.status('thread'))),
        ),
      );
      await tester.pump(const Duration(milliseconds: 160));
      await tester.pumpAndSettle();

      expect(
        find.byKey(ValueKey(AcpViewKeyValues.statusDetail('thread'))),
        findsOneWidget,
      );
      expect(find.byType(AcpSessionDetailView), findsOneWidget);
      expect(find.byType(AcpContextDetailView), findsNothing);
      expect(find.byType(AcpCostDetailView), findsNothing);

      expect(find.text('Codex CLI'), findsOneWidget);
      expect(find.text('v0.9.4'), findsOneWidget);
      expect(find.text('GPT-5'), findsOneWidget);
      expect(find.text('关闭'), findsOneWidget);
      expect(find.text('1 轮'), findsOneWidget);
      expect(find.text('图片输入'), findsOneWidget);
      expect(find.text('加载历史'), findsOneWidget);
      expect(find.text('恢复会话'), findsOneWidget);
      expect(find.text(acpRemoteFixture.value), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'ACP detail views handle narrow width, high text scale and over-capacity cleanly',
    (tester) async {
      await tester.pumpWidget(
        acpTestApp(
          MediaQuery(
            data: const MediaQueryData(textScaler: TextScaler.linear(1.3)),
            child: SingleChildScrollView(
              child: Center(
                child: SizedBox(
                  width: 280,
                  child: Padding(
                    padding: const EdgeInsets.all(14),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        AcpContextDetailView(
                          state: AcpContextDetailViewState(
                            used: BigInt.from(215000),
                            size: BigInt.from(200000),
                            isLive: false,
                          ),
                        ),
                        const SizedBox(height: 12),
                        AcpCostDetailView(state: _cost('12.85')),
                        const SizedBox(height: 12),
                        AcpSessionDetailView(
                          state: AcpSessionDetailViewState(
                            phase: AcpSessionStatusPhase.disconnected,
                            isLive: false,
                            serviceName:
                                'Workstation Enterprise ACP Proxy Long Name',
                            serverName: 'claude-agent-acp',
                            serverVersion: 'v2.4.1',
                            remoteSessionId:
                                'session_01JXYZLONGIDENTIFIER99887766',
                            lastStopReason: AcpStopReasonKind.maxTokens,
                            completedTurns: 6,
                            updatedAt: DateTime.utc(2026, 11, 23, 8, 15, 30),
                            configItems: const [
                              AcpConfigReadoutItem(
                                label: '',
                                value: 'Plan Mode',
                                useModeFallbackLabel: true,
                              ),
                            ],
                            capabilities: const [
                              AcpCapabilityKind.image,
                              AcpCapabilityKind.loadSession,
                              AcpCapabilityKind.resumeSession,
                            ],
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('上次快照'), findsOneWidget);
      expect(find.text('超出容量 15k'), findsOneWidget);
      expect(find.text(r'$12.85'), findsOneWidget);
      expect(find.text('6 轮'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );
}
