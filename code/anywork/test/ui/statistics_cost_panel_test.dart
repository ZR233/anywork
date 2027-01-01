import 'dart:async';

import 'package:anywork/src/domain/models/cost_ledger.dart';
import 'package:anywork/src/features/settings/statistics/connectors/statistics_connector.dart';
import 'package:anywork/src/features/settings/statistics/view_models/statistics_repository_provider.dart';
import 'package:anywork/src/features/settings/statistics/widgets/cost_statistics_panel.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/cost_ledger_provider.dart';
import 'package:anywork/src/presentation/providers/account_domains.dart';
import 'package:anywork/src/shared/billing/cost_overview.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/models.dart';
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart'
    show
        StatisticsFeedConnection,
        StatisticsFeedPort,
        createStatisticsRepository;
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _unknown = CostTotals(
  amounts: [],
  coverage: CostCoverage.empty,
  completeness: CostCompleteness.unknown,
);
CostTotals _priced(String amount, {String currency = 'USD'}) => CostTotals(
  amounts: [
    CurrencyTotal(
      currency: currency,
      knownAmount: amount,
      confirmedAmount: amount,
    ),
  ],
  coverage: CostCoverage.empty,
  completeness: CostCompleteness.complete,
);
CostLedgerProjection _projection(List<CostLedgerGroup> groups) => (
  revision: BigInt.one,
  costs: CostSummary(standard: _priced('11'), actual: _priced('0.03')),
  health: const StatisticsHealth(statisticsPending: true),
  groups: groups,
);

Widget _host(
  Widget panel, {
  Locale locale = const Locale('en'),
  double textScale = 1.0,
}) => MaterialApp(
  locale: locale,
  supportedLocales: AppLocalizations.supportedLocales,
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  home: Builder(
    builder: (context) => MediaQuery(
      data: MediaQuery.of(context)
          .copyWith(textScaler: TextScaler.linear(textScale)),
      child: Scaffold(body: SingleChildScrollView(child: panel)),
    ),
  ),
);

CostStatisticsPanel _panel(
  CostLedgerProjection data, {
  bool loading = false,
  UsageCostGroupBy groupBy = UsageCostGroupBy.model,
  CostPeriod period = CostPeriod.lastWeek,
  ValueChanged<CostPeriod>? onPeriodChanged,
}) => CostStatisticsPanel(
  projection: data,
  loading: loading,
  error: false,
  groupBy: groupBy,
  period: period,
  onGroupByChanged: (_) {},
  onPeriodChanged: onPeriodChanged ?? (_) {},
);

int _epochSeconds(DateTime time) => time.millisecondsSinceEpoch ~/ 1000;

const _periodKey = ValueKey('statistics-cost-period');

Finder _periodLabel(String label) =>
    find.descendant(of: find.byKey(_periodKey), matching: find.text(label));

final class _UnusedStatisticsFeed implements StatisticsFeedPort {
  @override
  Future<StatisticsFeedConnection> open() =>
      throw StateError('The costs section must not open the performance feed');
}

ProviderContainer _ledgerContainer(
  Future<CostLedgerProjection> Function(CostLedgerQuery) read,
) {
  final repository = createStatisticsRepository(
    feed: _UnusedStatisticsFeed(),
    owner: 'cost-period-test',
  );
  addTearDown(repository.close);
  final container = ProviderContainer(
    retry: (_, _) => null,
    overrides: [
      statisticsRepositoryProvider.overrideWithValue(repository),
      accountDisplayNamesProvider.overrideWithValue(const {}),
      costLedgerProvider.overrideWith((ref, query) => read(query)),
    ],
  );
  addTearDown(container.dispose);
  return container;
}

Future<void> _showConnector(
  WidgetTester tester,
  ProviderContainer container, {
  required DateTime Function() now,
  bool visible = true,
}) async {
  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        locale: const Locale('en'),
        supportedLocales: AppLocalizations.supportedLocales,
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        home: Scaffold(
          body: StatisticsConnector(visible: visible, now: now),
        ),
      ),
    ),
  );
  // The connector can keep a loading shimmer alive while a query is pending;
  // advance the fixture without waiting for every animation to settle.
  await tester.pump();
  await tester.pump(const Duration(milliseconds: 300));
}

void main() {
  group('cost period ranges', () {
    // March 8 is the 2026 spring-forward date in America/New_York.
    final midnight = _epochSeconds(DateTime(2026, 3, 8));
    final nextMidnight = _epochSeconds(DateTime(2026, 3, 9));
    final afternoon = DateTime(2026, 3, 8, 17, 14, 52);
    final lastMoment = DateTime(2026, 3, 8, 23, 59, 59, 999);
    final cases = <(String, DateTime, int)>[
      ('local afternoon', afternoon, _epochSeconds(afternoon) + 1),
      ('exact midnight', DateTime(2026, 3, 8), midnight + 1),
      ('last millisecond of the local day', lastMoment, nextMidnight),
      // Exercise both sides of UTC date rollover across the test timezones.
      ('UTC at local midnight', DateTime(2026, 3, 8).toUtc(), midnight + 1),
      ('UTC just before local midnight', lastMoment.toUtc(), nextMidnight),
    ];
    for (final (label, now, endUtc) in cases) {
      test('today uses the local calendar at $label', () {
        final range = costPeriodTimeRange(CostPeriod.today, now);
        expect(range, (startUtc: midnight, endUtc: endUtc));
        expect(range.endUtc!, greaterThan(range.startUtc!));
      });
    }

    test('existing periods keep the rolling UTC windows or no bounds', () {
      final nowUtc = _epochSeconds(afternoon);
      expect(costPeriodTimeRange(CostPeriod.lastWeek, afternoon), (
        startUtc: nowUtc - 604800,
        endUtc: nowUtc,
      ));
      expect(costPeriodTimeRange(CostPeriod.last30Days, afternoon), (
        startUtc: nowUtc - 2592000,
        endUtc: nowUtc,
      ));
      expect(costPeriodTimeRange(CostPeriod.allTime, afternoon), (
        startUtc: null,
        endUtc: null,
      ));
    });
  });

  for (final (locale, labels) in [
    (const Locale('en'), ['Today', 'Last 7 days', 'Last 30 days', 'All time']),
    (const Locale('zh'), ['今天', '最近 7 天', '最近 30 天', '全部时间']),
  ]) {
    testWidgets('all four periods fit or scroll at 420px ($locale)', (
      tester,
    ) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(420, 1000);
      addTearDown(tester.view.reset);
      final selections = <CostPeriod>[];
      await tester.pumpWidget(
        _host(
          _panel(_projection([]), onPeriodChanged: selections.add),
          locale: locale,
        ),
      );
      await tester.pumpAndSettle();

      final positions = <double>[];
      for (final label in labels) {
        final segment = _periodLabel(label);
        expect(segment, findsOneWidget);
        positions.add(tester.getCenter(segment).dx);
      }
      for (var i = 1; i < positions.length; i++) {
        expect(positions[i], greaterThan(positions[i - 1]));
      }
      final today = _periodLabel(labels.first);
      final allTime = _periodLabel(labels.last);
      await tester.tap(today);
      await tester.ensureVisible(allTime);
      await tester.pumpAndSettle();
      await tester.tap(allTime);
      expect(selections, [CostPeriod.today, CostPeriod.allTime]);
      expect(tester.takeException(), isNull);
    });
  }

  for (final trigger in ['period change', 'refresh', 'showing again']) {
    testWidgets('today advances after midnight on $trigger', (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(1100, 1000);
      addTearDown(tester.view.reset);
      final queries = <CostLedgerQuery>[];
      final container = _ledgerContainer((query) async {
        queries.add(query);
        return _projection([]);
      });
      var now = DateTime(2026, 3, 7, 23, 59, 59, 999);
      Future<void> show({bool visible = true}) =>
          _showConnector(tester, container, now: () => now, visible: visible);

      await show();
      expect(queries.single, (
        sessionId: null,
        groupBy: UsageCostGroupBy.model,
        startUtc: _epochSeconds(DateTime(2026, 3, 7)),
        endUtc: _epochSeconds(DateTime(2026, 3, 8)),
      ));
      final today = _periodLabel('Today');
      if (trigger == 'period change') {
        await tester.tap(_periodLabel('Last 7 days'));
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 300));
      } else {
        await tester.tap(today);
        await tester.pump();
        await tester.pump(const Duration(milliseconds: 300));
        expect(queries.last.startUtc, _epochSeconds(DateTime(2026, 3, 7)));
        expect(queries.last.endUtc, _epochSeconds(DateTime(2026, 3, 8)));
      }
      if (trigger == 'showing again') await show(visible: false);
      if (trigger == 'refresh') {
        // Model another observer of the old day so a wrong invalidation
        // cannot be hidden by the connector unsubscribing from the old key.
        final oldDay = container.listen(
          costLedgerProvider(queries.last),
          (_, _) {},
        );
        addTearDown(oldDay.close);
      }

      final before = queries.length;
      final midnight = DateTime(2026, 3, 8);
      now = midnight;
      final refresh = find.byKey(StudioDriverKeys.statisticsRefresh);
      switch (trigger) {
        case 'period change':
          await tester.tap(today);
        case 'refresh':
          await tester.tap(refresh);
        case 'showing again':
          expect(find.byKey(_periodKey), findsNothing);
          await show();
      }
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      final expectedQuery = (
        sessionId: null,
        groupBy: UsageCostGroupBy.model,
        startUtc: _epochSeconds(midnight),
        endUtc: _epochSeconds(midnight) + 1,
      );
      expect(queries.skip(before), [expectedQuery]);

      if (trigger == 'refresh') {
        // The clock still returns the same second, so invalidation must issue
        // another read even though the query key does not change.
        queries.clear();
        await tester.tap(refresh);
        await tester.pumpAndSettle();
        expect(queries, [expectedQuery]);
      }
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('a failed Today query removes the previous period totals', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1100, 1000);
    addTearDown(tester.view.reset);
    final now = DateTime(2026, 3, 8, 17, 14, 52);
    final todayRequest = Completer<CostLedgerProjection>();
    final todayStart = _epochSeconds(DateTime(2026, 3, 8));
    final container = _ledgerContainer((query) async {
      if (query.startUtc == todayStart) return todayRequest.future;
      return _projection([]);
    });
    await _showConnector(tester, container, now: () => now);
    await tester.tap(_periodLabel('Last 7 days'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));

    final previousAmount = find.text(r'$11.00', findRichText: true);
    final failed = find.text('Unable to read cost ledger');
    expect(previousAmount, findsOneWidget);
    await tester.tap(_periodLabel('Today'));
    await tester.pump();
    expect(previousAmount, findsOneWidget);
    expect(failed, findsNothing);

    todayRequest.completeError(StateError('Today query failed'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 500));
    expect(
      tester
          .widget<SegmentedButton<CostPeriod>>(find.byKey(_periodKey))
          .selected,
      {CostPeriod.today},
    );
    expect(failed, findsOneWidget);
    expect(previousAmount, findsNothing);
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'dimension toggle reverses USD ranks, preserves both totals and leaves unknown distinct',
    (tester) async {
      tester.view.physicalSize = const Size(1100, 1600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      // The larger exact decimal belongs to Model B. A floating-point tie
      // would incorrectly put Model A first by name.
      final projection = _projection([
        (
          id: 'Model A',
          utcDay: null,
          agent: null,
          costs: CostSummary(
            standard: _priced('9007199254740992.001'),
            actual: _priced('0.02'),
          ),
        ),
        (
          id: 'Model B',
          utcDay: null,
          agent: null,
          costs: CostSummary(
            standard: _priced('9007199254740992.002'),
            actual: _priced('0.01'),
          ),
        ),
        (
          id: null,
          utcDay: null,
          agent: null,
          costs: CostSummary(
            standard: _unknown,
            actual: _priced('4', currency: 'CNY'),
          ),
        ),
      ]);
      await tester.pumpWidget(_host(_panel(projection)));
      expect(
        tester.getTopLeft(find.text('Model B')).dy,
        lessThan(tester.getTopLeft(find.text('Model A')).dy),
      );
      // Unknown is collapsed, never silently presented as zero.
      expect(
        find.textContaining('Unattributed cumulative reports'),
        findsNothing,
      );
      final bars = tester.widget<CostBreakdownBarList>(
        find.byType(CostBreakdownBarList),
      );
      expect(bars.collapseUnpriced, isTrue);
      final unpriced = find.textContaining('Unpriced ·');
      expect(unpriced, findsOneWidget);
      await tester.tap(unpriced);
      await tester.pumpAndSettle();
      expect(
        find.textContaining('Unattributed cumulative reports'),
        findsOneWidget,
      );
      expect(find.text('Unpriced · 1 items · 0 calls'), findsOneWidget);
      expect(
        find.text('Unattributed cumulative reports · 0 calls'),
        findsOneWidget,
      );
      expect(find.text(r'$0.00'), findsNothing);
      final overview = find.byKey(
        const ValueKey('statistics-dual-cost-overview'),
      );
      final stable = tester.widget<CostDualKpiStrip>(overview).costs;
      expect(find.text(r'$11.00', findRichText: true), findsOneWidget);
      expect(
        find.descendant(
          of: overview,
          matching: find.text(r'$0.03', findRichText: true),
        ),
        findsOneWidget,
      );
      await tester.tap(find.text('Actual Cost'));
      await tester.pumpAndSettle();
      expect(
        tester.getTopLeft(find.text('Model A')).dy,
        lessThan(tester.getTopLeft(find.text('Model B')).dy),
      );
      expect(tester.widget<CostDualKpiStrip>(overview).costs, same(stable));
      expect(find.text(r'$11.00', findRichText: true), findsOneWidget);
      expect(
        find.descendant(
          of: overview,
          matching: find.text(r'$0.03', findRichText: true),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: find.byKey(const ValueKey('CNY/unattributed-2')),
          matching: find.text('¥4.00'),
        ),
        findsOneWidget,
      );
      expect(find.text('Unknown'), findsNothing);
      // Diagnostics stay folded until explicitly requested.
      expect(find.text('Ledger update pending'), findsNothing);
      await tester.tap(find.text('Ledger diagnostics'));
      await tester.pumpAndSettle();
      expect(find.text('Ledger update pending'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'account names and structured agent keys resolve without confusing sessions',
    (tester) async {
      tester.view.physicalSize = const Size(1100, 1600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final costs = CostSummary(standard: _priced('1'), actual: _unknown);
      final accountProjection = _projection([
        (id: 'account-id', utcDay: null, agent: null, costs: costs),
      ]);
      await tester.pumpWidget(
        _host(
          CostStatisticsPanel(
            projection: accountProjection,
            loading: false,
            error: false,
            groupBy: UsageCostGroupBy.account,
            period: CostPeriod.allTime,
            accountNames: const {'account-id': 'Friendly Account'},
            onGroupByChanged: (_) {},
            onPeriodChanged: (_) {},
          ),
        ),
      );
      expect(find.text('Friendly Account'), findsOneWidget);
      expect(find.text('account-id'), findsNothing);
      await tester.pumpWidget(
        _host(
          CostStatisticsPanel(
            projection: accountProjection,
            loading: false,
            error: false,
            groupBy: UsageCostGroupBy.account,
            period: CostPeriod.allTime,
            onGroupByChanged: (_) {},
            onPeriodChanged: (_) {},
          ),
        ),
      );
      final unavailable = AppLocalizations.of(
        tester.element(find.byType(CostStatisticsPanel)),
      ).accountUnavailable;
      expect(find.text(unavailable), findsOneWidget);
      expect(find.text('account-id'), findsNothing);
      StudioAgentView agent(
        String session,
        String id,
        String task, {
        String? parent,
      }) => StudioAgentView(
        agentId: id,
        sessionId: session,
        threadId: '$session/$id',
        parentAgentId: parent,
        task: task,
        role: parent == null ? 'main' : 'review',
        delegationMode: DelegationMode.profile,
        delegationPreference: DelegationPreference.balanced,
        frozenModel: const NewThreadModelRoute(
          accountId: 'a',
          modelId: 'model-a',
        ),
        activity: const NativeStudioAgentActivity(state: IdleStudioAgent()),
        updatedAt: DateTime.utc(2026),
      );
      await tester.pumpWidget(
        _host(
          CostStatisticsPanel(
            projection: _projection([
              (
                id: 'session/root',
                utcDay: null,
                agent: const AgentKey(sessionId: 'session', agentId: 'root'),
                costs: costs,
              ),
              (
                id: 'session/child',
                utcDay: null,
                agent: const AgentKey(sessionId: 'session', agentId: 'child'),
                costs: costs,
              ),
              (
                id: 'historical-agent',
                utcDay: null,
                agent: const AgentKey(sessionId: 'gone', agentId: 'root'),
                costs: costs,
              ),
            ]),
            loading: false,
            error: false,
            groupBy: UsageCostGroupBy.agent,
            period: CostPeriod.allTime,
            agents: [
              agent('another-session', 'root', 'Wrong task'),
              agent('session', 'root', 'Main task'),
              agent('session', 'child', 'Review task', parent: 'root'),
            ],
            onGroupByChanged: (_) {},
            onPeriodChanged: (_) {},
          ),
        ),
      );
      expect(find.text('Wrong task'), findsNothing);
      expect(find.text('Main task'), findsOneWidget);
      expect(find.text('Review task'), findsOneWidget);
      expect(find.text('historical-agent'), findsOneWidget);
      expect(find.text('Main'), findsOneWidget);
      expect(find.text('↳'), findsOneWidget);
      final child = find.byKey(const ValueKey('USD/session/child'));
      // The role and model are separately legible on the same child row.
      final childRow = find.ancestor(
        of: find.text('Review task'),
        matching: child,
      );
      expect(childRow, findsOneWidget);
      for (final label in ['review', 'model-a']) {
        expect(
          find.descendant(of: childRow, matching: find.text(label)),
          findsOneWidget,
        );
      }
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'refresh overlay retains content and does not move the range footer',
    (tester) async {
      tester.view.physicalSize = const Size(1100, 1600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final projection = _projection([
        (
          id: 'Model A',
          utcDay: null,
          agent: null,
          costs: CostSummary(standard: _priced('4'), actual: _priced('2')),
        ),
      ]);
      await tester.pumpWidget(_host(_panel(projection)));
      final range = find.byKey(const ValueKey('statistics-cost-range'));
      final before = tester.getTopLeft(range);
      await tester.pumpWidget(
        _host(_panel(projection, loading: true, period: CostPeriod.last30Days)),
      );
      await tester.pump(const Duration(milliseconds: 200));
      expect(find.text('Model A'), findsOneWidget);
      expect(tester.getTopLeft(range), before);
      final progress = find.byType(LinearProgressIndicator);
      expect(tester.getSize(progress).height, 2);
      expect(
        tester
            .widget<Positioned>(
              find
                  .ancestor(of: progress, matching: find.byType(Positioned))
                  .first,
            )
            .top,
        0,
      );
      await tester.pumpWidget(
        _host(_panel(projection, period: CostPeriod.last30Days)),
      );
      await tester.pumpAndSettle();
      expect(find.byType(LinearProgressIndicator), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'daily chart has independent currency scales, UTC tooltips and chronological dates',
    (tester) async {
      final projection = _projection([
        (
          id: null,
          utcDay: 20751,
          agent: null,
          costs: CostSummary(standard: _priced('2'), actual: _unknown),
        ),
        (
          id: null,
          utcDay: 20750,
          agent: null,
          costs: CostSummary(standard: _priced('4'), actual: _unknown),
        ),
        (
          id: null,
          utcDay: 20750,
          agent: null,
          costs: CostSummary(
            standard: _priced('100', currency: 'CNY'),
            actual: _unknown,
          ),
        ),
      ]);
      await tester.pumpWidget(
        _host(_panel(projection, groupBy: UsageCostGroupBy.utcDay)),
      );
      final usdFirst = find.byKey(const ValueKey('statistics-day:USD/20750'));
      final usdSecond = find.byKey(const ValueKey('statistics-day:USD/20751'));
      final cny = find.byKey(const ValueKey('statistics-day:CNY/20750'));
      expect(
        tester.getTopLeft(usdFirst).dx,
        lessThan(tester.getTopLeft(usdSecond).dx),
      );
      expect(tester.getSize(usdFirst).height, 144);
      expect(tester.getSize(usdSecond).height, 72);
      expect(tester.getSize(cny).height, 144);
      final tooltip = find
          .ancestor(of: usdFirst, matching: find.byType(Tooltip))
          .first;
      final message = tester.widget<Tooltip>(tooltip).message!;
      expect(message, contains(r'$4.00'));
      expect(message, contains('Oct 24, 2026'));
      tester.state<TooltipState>(tooltip).ensureTooltipVisible();
      await tester.pumpAndSettle();
      expect(find.text(message), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'cost range paginates groups and changing the period returns to page one',
    (tester) async {
      tester.view.physicalSize = const Size(1100, 2600);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.reset);
      final projection = _projection([
        for (var i = 0; i < 51; i++)
          (
            id: 'Model ${i.toString().padLeft(2, '0')}',
            utcDay: null,
            agent: null,
            costs: CostSummary(standard: _priced('1'), actual: _unknown),
          ),
      ]);
      var period = CostPeriod.lastWeek;
      await tester.pumpWidget(
        _host(
          StatefulBuilder(
            builder: (context, setState) => _panel(
              projection,
              period: period,
              onPeriodChanged: (value) => setState(() => period = value),
            ),
          ),
        ),
      );
      expect(find.text('Model 00'), findsOneWidget);
      expect(find.text('Model 50'), findsNothing);
      final next = find.widgetWithIcon(IconButton, Icons.chevron_right);
      await tester.ensureVisible(next);
      await tester.tap(next);
      await tester.pumpAndSettle();
      expect(find.text('Model 00'), findsNothing);
      expect(find.text('Model 50'), findsOneWidget);
      final range = find.byKey(const ValueKey('statistics-cost-range'));
      expect(
        find.descendant(of: range, matching: find.text('51–51 of 51')),
        findsOneWidget,
      );
      final today = _periodLabel('Today');
      await tester.ensureVisible(today);
      await tester.tap(today);
      await tester.pumpAndSettle();
      expect(period, CostPeriod.today);
      expect(find.text('Model 00'), findsOneWidget);
      expect(find.text('Model 50'), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('遥测覆盖标题整块可切换开关', (tester) async {
    await tester.pumpWidget(_host(_panel(_projection([]))));
    await tester.pumpAndSettle();
    final panel = find.byType(CostStatisticsPanel);
    final toggle = find.descendant(of: panel, matching: find.byType(Switch));
    final l10n = AppLocalizations.of(tester.element(panel));
    expect(tester.widget<Switch>(toggle).value, isFalse);

    await tester.tap(find.text(l10n.costTelemetryTitle));
    await tester.pumpAndSettle();
    expect(tester.widget<Switch>(toggle).value, isTrue, reason: '点击标题即可打开覆盖说明');

    await tester.tap(find.text(l10n.costTelemetryTitle));
    await tester.pumpAndSettle();
    expect(tester.widget<Switch>(toggle).value, isFalse);
    expect(tester.takeException(), isNull);
  });

  testWidgets('费用页不使用外层Card.outlined并保持分组和覆盖开关同行', (tester) async {
    final data = _projection([
      (
        id: 'm1',
        utcDay: null,
        agent: null,
        costs: CostSummary(standard: _priced('1.20'), actual: _priced('0.50')),
      ),
    ]);
    await tester.pumpWidget(_host(_panel(data)));
    await tester.pumpAndSettle();
    final panel = find.byType(CostStatisticsPanel);
    expect(
      find.descendant(of: panel, matching: find.byType(Card)),
      findsNothing,
    );
    final groupRow = find.byKey(const ValueKey('statistics-cost-group'));
    final toggle = find.descendant(of: panel, matching: find.byType(Switch));
    expect(
      tester.getCenter(toggle).dy,
      closeTo(tester.getCenter(groupRow).dy, 24),
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('长币种金额在中间宽度和大字号下不截断且保留未计价项', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(540, 1000);
    addTearDown(tester.view.reset);
    final data = _projection([
      (
        id: 'very-long-model-name-for-currency-wrapping-check',
        utcDay: null,
        agent: null,
        costs: CostSummary(
          standard: _priced('98765432.10', currency: 'CHF'),
          actual: _priced('123456.78', currency: 'CHF'),
        ),
      ),
      (
        id: 'unpriced-model',
        utcDay: null,
        agent: null,
        costs: const CostSummary(standard: _unknown, actual: _unknown),
      ),
    ]);
    await tester.pumpWidget(_host(_panel(data), textScale: 1.5));
    await tester.pumpAndSettle();
    final panelContext = tester.element(find.byType(CostStatisticsPanel));
    expect(MediaQuery.textScalerOf(panelContext).scale(14), closeTo(21, 0.01));
    final amountFinder = find.textContaining('98,765,432.10');
    expect(amountFinder, findsOneWidget);
    final amountText = tester.widget<Text>(amountFinder);
    expect(amountText.maxLines, isNull);
    expect(amountText.overflow, isNot(TextOverflow.ellipsis));
    expect(find.textContaining('Unpriced ·'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('420px中文下标准费用与计价覆盖同行且5个分组同排', (tester) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(420, 1000);
    addTearDown(tester.view.reset);
    final data = _projection([
      (
        id: 'm1',
        utcDay: null,
        agent: null,
        costs: CostSummary(standard: _priced('1.20'), actual: _priced('0.50')),
      ),
    ]);
    await tester.pumpWidget(_host(_panel(data), locale: const Locale('zh')));
    await tester.pumpAndSettle();
    final panel = find.byType(CostStatisticsPanel);
    final l10n = AppLocalizations.of(tester.element(panel));
    final standardInToolbar = find.descendant(
      of: find.byType(CostStatisticsPanel),
      matching: find.text(l10n.costStandard),
    );
    final toggle = find.descendant(of: panel, matching: find.byType(Switch));
    expect(
      tester.getCenter(standardInToolbar.last).dy,
      closeTo(tester.getCenter(toggle).dy, 24),
    );
    final chipCenters = [
      for (final group in [
        UsageCostGroupBy.model,
        UsageCostGroupBy.account,
        UsageCostGroupBy.purpose,
        UsageCostGroupBy.agent,
        UsageCostGroupBy.utcDay,
      ])
        tester
            .getCenter(
              find.byKey(ValueKey('statistics-cost-group-${group.name}')),
            )
            .dy,
    ];
    for (final dy in chipCenters.skip(1)) {
      expect(dy, closeTo(chipCenters.first, 2));
    }
    expect(chipCenters.first, greaterThan(tester.getCenter(toggle).dy));
    expect(tester.takeException(), isNull);
  });
}
