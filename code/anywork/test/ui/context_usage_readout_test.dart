import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/domain/models/studio_reactive_projections.dart';
import 'package:anywork/src/features/status/context_usage_readout.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/agent_statistics_providers.dart';
import 'package:anywork/src/shared/status_detail_panel.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork/src/shared/studio_hover_detail.dart';
import 'package:anywork_client/models.dart';
import 'package:anywork_client/statistics.dart'
    show
        AgentKey,
        AgentStatisticsFound,
        AgentStatisticsPage,
        AgentStatisticsPhase,
        AgentStatisticsQueryResult,
        AgentStatisticsRecord,
        AgentStatisticsRepository,
        AgentStatisticsSnapshot,
        AgentStatisticsState,
        AgentUsageTotals,
        CompletedStatistics,
        CostAssessment,
        CostBreakdown,
        CostEvidence,
        CostValue,
        HistoryQuery,
        ObservationOutcome,
        ObservationUnit,
        StatisticsEvidence,
        StatisticsHealth,
        StatisticsRecordKind,
        StatisticsSource,
        TerminalObservation,
        TimingObservation,
        UsageCounters;
import 'package:flutter/gestures.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  for (final brightness in Brightness.values) {
    testWidgets('hover detail uses card text colors in $brightness', (
      tester,
    ) async {
      const trigger = Key('hover-trigger');
      final theme = ThemeData(
        colorScheme: ColorScheme.fromSeed(
          seedColor: Colors.blue,
          brightness: brightness,
        ),
      );
      await tester.pumpWidget(
        MaterialApp(
          theme: theme,
          home: Scaffold(
            body: Center(
              child: StudioHoverDetail(
                detailBuilder: (_) => const Text('Unstyled detail'),
                child: const Text('Readout', key: trigger),
              ),
            ),
          ),
        ),
      );
      expect(find.text('Unstyled detail'), findsNothing);
      await _hover(tester, find.byKey(trigger));
      _expectReadableCardText(tester, find.text('Unstyled detail'));
    });
  }

  for (final phase in [
    AgentStatisticsPhase.connecting,
    AgentStatisticsPhase.ready,
  ]) {
    testWidgets('history loads the latest saved call when the feed is $phase', (
      tester,
    ) async {
      const threadId = 'closed-thread';
      const agent = AgentKey(sessionId: 'closed-session', agentId: 'member');
      final repository = _SavedHistory(agent);
      final providers = ProviderContainer(
        overrides: [
          agentKeyForThreadProvider(threadId).overrideWithValue(agent),
          agentStatisticsRepositoryProvider.overrideWithValue(repository),
          agentStatisticsStateProvider(threadId).overrideWithValue(
            AgentStatisticsState(
              agent: agent,
              phase: phase,
              snapshot: phase == AgentStatisticsPhase.connecting
                  ? null
                  : _snapshotWithOlderCall(agent),
            ),
          ),
        ],
      );
      addTearDown(providers.dispose);
      await _showDetail(
        tester,
        const StudioContextProjection(
          threadId: threadId,
          modelId: 'saved-model',
          contextTokens: 20,
          contextWindow: 100,
          maxContextWindow: 100,
          autoCompactLimit: 80,
          totalTokens: 20,
          promptTokens: 16,
          completionTokens: 4,
          cachedPromptTokens: 12,
          cacheWriteTokens: 0,
          reasoningTokens: 0,
          inferenceCount: 1,
          cacheUsage: CacheUsageView(),
          hasIncompleteUsage: false,
        ),
        historyThreadId: threadId,
        providers: providers,
      );
      final detail = find.byKey(StudioDriverKeys.contextUsageDetail());
      final l10n = AppLocalizations.of(tester.element(detail));
      expect(find.text(l10n.costLatestCall), findsNWidgets(2));
      for (final label in [
        '${l10n.costInput}: USD 0.02',
        '${l10n.costOutput}: USD 0.03',
        '${l10n.costCacheRead}: USD 0.01',
      ]) {
        _expectReadableCardText(tester, find.text(label));
      }
      _expectReadableCardText(tester, find.text(l10n.costLatestCall));
    });
  }

  testWidgets(
    'diagnostic-rich context keeps costs visible and compaction actionable',
    (tester) async {
      final gaps = List.generate(
        7,
        (index) => _call('gap-$index', cancelled: true),
      );
      final projection = StudioContextProjection(
        threadId: 'thread-observed',
        modelId: 'model-under-test',
        contextTokens: 409780,
        contextWindow: 1050000,
        maxContextWindow: 1050000,
        autoCompactLimit: 475000,
        totalTokens: 71321660,
        promptTokens: 71111000,
        completionTokens: 210660,
        cachedPromptTokens: 70030000,
        cacheWriteTokens: 0,
        reasoningTokens: 84320,
        inferenceCount: 285,
        cacheUsage: const CacheUsageView(
          sampleCount: 282,
          legacySampleCountUnknown: true,
          inputTokens: 71100000,
          cacheReadTokens: 70030000,
          hitRate: 0.98,
          hasIncompleteUsage: true,
        ),
        costs: const CostSummary(
          standard: CostTotals(
            amounts: [
              CurrencyTotal(currency: 'USD', knownAmount: '2.50'),
              CurrencyTotal(currency: 'CNY', knownAmount: '1.20'),
            ],
            coverage: CostCoverage.empty,
            completeness: CostCompleteness.partial,
          ),
          actual: CostTotals(
            amounts: [],
            coverage: CostCoverage.empty,
            completeness: CostCompleteness.unknown,
          ),
        ),
        pricing: const UsagePricingSummary(
          standard: UsageCostSummary(
            incomplete: false,
            knownCalls: 1,
            unknownCalls: 0,
            zeroCalls: 0,
            estimates: [],
            confirmations: [],
            cacheSavings: [Money(currency: 'USD', amount: '12')],
          ),
          actual: UsageCostSummary.empty,
        ),
        hasIncompleteUsage: true,
        usageDiagnostics: ThreadUsageDiagnostics(
          incompleteCalls: 8,
          missingCalls: 7,
          partialCalls: 1,
          invalidCalls: 0,
          overflowCalls: 0,
          byPurpose: const [
            UsagePurposeCountSnapshot(
              purpose: 'turn',
              calls: 285,
              incompleteCalls: 8,
            ),
          ],
          otherPurposeCalls: 0,
          byIssue: const [
            UsageIssueCountSnapshot(
              issue: UsageGapIssue(
                field: UsageCounterField.total,
                reason: UsageGapReason.nonTerminalSample,
              ),
              calls: 1,
            ),
          ],
          recentGaps: gaps,
          latestCall: _call('latest-success', cancelled: false),
          legacyUnknown: true,
          countsOverflowed: false,
        ),
      );
      var compactCalls = 0;
      await _showDetail(tester, projection, onCompact: () => compactCalls++);
      final detail = find.byKey(StudioDriverKeys.contextUsageDetail());
      final l10n = AppLocalizations.of(tester.element(detail));
      final trigger = find.byKey(StudioDriverKeys.contextUsage());
      expect(tester.getSize(trigger), const Size(32, 32));
      expect(
        tester
            .widgetList<StatusDetailPanel>(
              find.descendant(
                of: detail,
                matching: find.byType(StatusDetailPanel),
              ),
            )
            .map((panel) => panel.title),
        [
          l10n.statusContextLabel,
          l10n.statusModelLabel,
          l10n.statusSessionUsageSection,
        ],
      );
      expect(find.text('model-under-test'), findsOneWidget);
      expect(find.text('409.78k / 475k'), findsOneWidget);
      expect(find.text(l10n.statusAutoCompactLimitLabel), findsNothing);
      expect(
        find.text('71.32m · Incomplete · Missing final usage reports'),
        findsOneWidget,
      );
      expect(find.text('98% · Incomplete'), findsOneWidget);
      expect(find.text('282'), findsNothing);
      expect(find.textContaining('thread-observed'), findsNothing);
      expect(find.textContaining('latest-success'), findsNothing);
      expect(find.textContaining('gap-'), findsNothing);
      expect(find.text('USD 2.50'), findsOneWidget);
      expect(find.text('CNY 1.20'), findsOneWidget);
      expect(find.text(l10n.costPartial), findsOneWidget);
      expect(find.text(l10n.costUnknown), findsOneWidget);
      expect(find.text(l10n.costThreadUsage), findsNWidgets(2));
      _expectReadableCardText(tester, find.text(l10n.costThreadUsage));
      _expectReadableCardText(
        tester,
        find.text('${l10n.costCacheSavings}: USD 12.00'),
      );

      await tester.tap(find.byKey(StudioDriverKeys.compactContext()));
      expect(compactCalls, 1);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('unknown usage stays unknown and cannot trigger compaction', (
    tester,
  ) async {
    await _showDetail(
      tester,
      const StudioContextProjection(
        threadId: 'thread-empty',
        modelId: '',
        contextTokens: 0,
        contextWindow: 0,
        maxContextWindow: null,
        autoCompactLimit: null,
        totalTokens: 0,
        promptTokens: 0,
        completionTokens: 0,
        cachedPromptTokens: 0,
        cacheWriteTokens: 0,
        reasoningTokens: 0,
        inferenceCount: 0,
        cacheUsage: CacheUsageView(),
        hasIncompleteUsage: false,
      ),
    );
    final detail = find.byKey(StudioDriverKeys.contextUsageDetail());
    final l10n = AppLocalizations.of(tester.element(detail));
    for (final label in [
      l10n.statusModelMaxContextLabel,
      l10n.statusInputTokensLabel,
      l10n.statusOutputTokensLabel,
      l10n.statusTotalTokensLabel,
      l10n.statusCacheLabel,
    ]) {
      final row = find
          .ancestor(of: find.text(label), matching: find.byType(Row))
          .first;
      expect(
        find.descendant(of: row, matching: find.text('—')),
        findsOneWidget,
      );
    }
    expect(find.text(l10n.costNoRecords), findsNWidgets(2));
    expect(find.text('0 / —'), findsOneWidget);
    expect(find.text('0%'), findsNothing);
    expect(find.text(l10n.statusInferenceCountLabel), findsNothing);
    expect(find.text(l10n.statusCacheHitTokensLabel), findsNothing);
    expect(
      tester
          .widget<TextButton>(find.byKey(StudioDriverKeys.compactContext()))
          .onPressed,
      isNull,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('narrow scaled detail keeps the full model name accessible', (
    tester,
  ) async {
    const modelId = 'provider/a-model-with-an-extraordinarily-long-name';
    final mouse = await _showDetail(
      tester,
      const StudioContextProjection(
        threadId: 'thread-narrow',
        modelId: modelId,
        contextTokens: 0,
        contextWindow: 160000,
        maxContextWindow: 200000,
        autoCompactLimit: 120000,
        totalTokens: 0,
        promptTokens: 0,
        completionTokens: 0,
        cachedPromptTokens: 0,
        cacheWriteTokens: 0,
        reasoningTokens: 0,
        inferenceCount: 0,
        cacheUsage: CacheUsageView(),
        hasIncompleteUsage: false,
      ),
      viewport: const Size(260, 720),
      textScaler: const TextScaler.linear(2),
    );
    final detail = find.byKey(StudioDriverKeys.contextUsageDetail());
    final name = find.descendant(of: detail, matching: find.text(modelId));
    expect(tester.widget<Text>(name).maxLines, 1);
    expect(tester.widget<Text>(name).overflow, TextOverflow.ellipsis);
    expect(find.text('0%'), findsOneWidget);
    expect(find.text('160k'), findsOneWidget);
    expect(find.text('200k'), findsOneWidget);

    await mouse.moveTo(tester.getCenter(name));
    await tester.pump(const Duration(milliseconds: 250));
    expect(detail, findsOneWidget);
    expect(find.text(modelId), findsOneWidget);

    await tester.sendKeyEvent(LogicalKeyboardKey.tab);
    await tester.pump();
    await tester.sendKeyEvent(LogicalKeyboardKey.enter);
    await tester.pumpAndSettle();
    expect(detail, findsOneWidget);
    expect(find.text(modelId), findsNWidgets(2));
    expect(tester.takeException(), isNull);
  });
}

Future<TestGesture> _showDetail(
  WidgetTester tester,
  StudioContextProjection projection, {
  VoidCallback? onCompact,
  String? historyThreadId,
  ProviderContainer? providers,
  Size viewport = const Size(1280, 720),
  TextScaler textScaler = TextScaler.noScaling,
}) async {
  tester.view.devicePixelRatio = 1;
  tester.view.physicalSize = viewport;
  addTearDown(tester.view.reset);
  final app = MaterialApp(
    locale: const Locale('en'),
    theme: pureStudioTheme(),
    localizationsDelegates: [
      AppLocalizations.delegate,
      ...GlobalMaterialLocalizations.delegates,
    ],
    supportedLocales: AppLocalizations.supportedLocales,
    builder: (context, child) => MediaQuery(
      data: MediaQuery.of(context).copyWith(textScaler: textScaler),
      child: child!,
    ),
    home: Scaffold(
      body: Align(
        alignment: Alignment.bottomRight,
        child: ContextUsageReadout(
          projection: projection,
          onCompact: onCompact,
          historyThreadId: historyThreadId,
        ),
      ),
    ),
  );
  await tester.pumpWidget(
    providers == null
        ? app
        : UncontrolledProviderScope(container: providers, child: app),
  );
  return _hover(tester, find.byKey(StudioDriverKeys.contextUsage()));
}

Future<TestGesture> _hover(WidgetTester tester, Finder trigger) async {
  final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
  addTearDown(mouse.removePointer);
  await mouse.addPointer(location: Offset.zero);
  await mouse.moveTo(tester.getCenter(trigger));
  await tester.pump(const Duration(milliseconds: 121));
  await tester.pumpAndSettle();
  return mouse;
}

void _expectReadableCardText(WidgetTester tester, Finder finder) {
  expect(finder, findsWidgets);
  for (var index = 0; index < finder.evaluate().length; index++) {
    final text = finder.at(index);
    final colors = Theme.of(tester.element(text)).colorScheme;
    final rendered = tester.widget<RichText>(
      find.descendant(of: text, matching: find.byType(RichText)),
    );
    final card = find
        .ancestor(
          of: text,
          matching: find.byWidgetPredicate(
            (widget) =>
                widget is DecoratedBox &&
                widget.decoration is BoxDecoration &&
                (widget.decoration as BoxDecoration).color != null,
          ),
        )
        .first;
    final foreground = rendered.text.style!.color!;
    final background =
        (tester.widget<DecoratedBox>(card).decoration as BoxDecoration).color!;
    final foregroundLuminance = foreground.computeLuminance() + 0.05;
    final backgroundLuminance = background.computeLuminance() + 0.05;
    final ratio = foregroundLuminance > backgroundLuminance
        ? foregroundLuminance / backgroundLuminance
        : backgroundLuminance / foregroundLuminance;
    expect(foreground, colors.onSurface, reason: rendered.text.toPlainText());
    expect(foreground, isNot(colors.onInverseSurface));
    expect(background, colors.surfaceContainerLowest);
    expect(ratio, greaterThanOrEqualTo(4.5));
  }
}

AgentStatisticsSnapshot _snapshotWithOlderCall(AgentKey agent) =>
    AgentStatisticsSnapshot(
      agent: agent,
      ownerEpoch: 'epoch',
      revision: 1,
      updatedAt: 1,
      totals: const AgentUsageTotals(),
      costs: CostSummary.empty,
      health: const StatisticsHealth(),
      lastCompleted: const CompletedStatistics(
        recordId: 'older-call',
        source: StatisticsSource.nativeApi,
        unit: ObservationUnit.apiAttempt,
        outcome: ObservationOutcome.succeeded,
        completedAt: 1,
        usage: UsageCounters(),
        usageStatus: UsageReportStatus.reported,
        evidence: StatisticsEvidence.measured,
      ),
    );

class _SavedHistory extends Fake implements AgentStatisticsRepository {
  _SavedHistory(this.agent);
  final AgentKey agent;

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> queryHistory(
    AgentKey agent,
    HistoryQuery query,
  ) async {
    expect(agent, this.agent);
    expect(query.cursor, isNull);
    return AgentStatisticsFound(
      AgentStatisticsPage(
        items: const [
          AgentStatisticsRecord(
            recordedAt: 2,
            kind: StatisticsRecordKind.native,
            observation: TerminalObservation(
              recordId: 'saved-call',
              unit: ObservationUnit.apiAttempt,
              source: StatisticsSource.nativeApi,
              outcome: ObservationOutcome.succeeded,
              completedAt: 2,
              usage: UsageCounters(),
              timing: TimingObservation(),
              usageStatus: UsageReportStatus.reported,
              evidence: StatisticsEvidence.measured,
              costs: UsageCosts(
                standard: CostAssessment(
                  value: CostValue.known(
                    Money(currency: 'USD', amount: '0.06'),
                    CostEvidence.officialTariff,
                  ),
                  breakdown: CostBreakdown(
                    input: '0.02',
                    output: '0.03',
                    cacheRead: '0.01',
                    total: '0.06',
                  ),
                ),
                actual: CostAssessment.empty,
              ),
            ),
          ),
        ],
      ),
    );
  }
}

UsageCallSnapshot _call(String callId, {required bool cancelled}) =>
    UsageCallSnapshot(
      threadId: 'thread-observed',
      callId: callId,
      turnId: 'turn-observed',
      effectSequence: 3,
      observedAt: 1700000000,
      purpose: 'turn',
      outcome: cancelled
          ? UsageTerminalStatus.cancelled
          : UsageTerminalStatus.succeeded,
      status: cancelled
          ? UsageReportStatus.missing
          : UsageReportStatus.reported,
      usage: UsageReport(
        inputTokens: cancelled ? null : 10,
        outputTokens: cancelled ? null : 0,
        cacheReadTokens: null,
        cacheWriteTokens: null,
        reasoningTokens: null,
        totalTokens: cancelled ? null : 10,
      ),
    );
