import 'package:anywork/src/domain/models/cost_ledger.dart';
import 'package:anywork/src/features/settings/statistics/widgets/cost_statistics_panel.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/billing/cost_overview.dart';
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/models.dart';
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

Widget _host(Widget panel) => MaterialApp(
  locale: const Locale('en'),
  supportedLocales: AppLocalizations.supportedLocales,
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  home: Scaffold(body: SingleChildScrollView(child: panel)),
);

CostStatisticsPanel _panel(
  CostLedgerProjection data, {
  bool loading = false,
  UsageCostGroupBy groupBy = UsageCostGroupBy.model,
  CostPeriod period = CostPeriod.lastWeek,
}) => CostStatisticsPanel(
  projection: data,
  loading: loading,
  error: false,
  groupBy: groupBy,
  period: period,
  onGroupByChanged: (_) {},
  onPeriodChanged: (_) {},
);

void main() {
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
    'cost range paginates groups without the performance/history footer',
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
      await tester.pumpWidget(_host(_panel(projection)));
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
}
