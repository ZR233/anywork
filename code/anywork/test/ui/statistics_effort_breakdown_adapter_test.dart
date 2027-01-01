import 'dart:async';

import '../support/test_app_lifecycle.dart';

import 'package:anywork/src/presentation/providers/cost_ledger_provider.dart';
import 'package:anywork/src/presentation/providers/account_domains.dart';
import 'package:anywork/src/domain/models/cost_ledger.dart';
import 'package:anywork/src/features/settings/statistics/widgets/cost_statistics_panel.dart';
import 'package:anywork/src/features/settings/settings_common.dart';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/statistics/connectors/statistics_connector.dart';
import 'package:anywork/src/features/settings/statistics/view_models/statistics_repository_provider.dart';
import 'package:anywork/src/features/settings/statistics/view_models/statistics_view_model.dart';
import 'package:anywork/src/features/settings/statistics/widgets/statistics_formatters.dart';
import 'package:anywork/src/features/settings/statistics/widgets/statistics_history_widgets.dart';
import 'package:anywork/src/features/settings/statistics/widgets/statistics_summary_widgets.dart';
import 'package:anywork/src/features/settings/statistics/state/statistics_view_state.dart';
import 'package:anywork/src/features/settings/statistics/views/statistics_view.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/statistics.dart';
import 'package:anywork_previews/src/features/settings/statistics/previews/statistics_preview_fixtures.dart';
import 'package:anywork_previews/src/features/settings/statistics/previews/statistics_previews.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

/// 统计页的顶层身份是 (accountId, 配置 modelId)，effort 是组内细分筛选。
///
/// 该适配测试从公共 StatisticsRepository 边界注入完整快照，不再通过旧 Client store 或
/// bootstrap fixture 构造 GUI 数据。它保护 view model 到纯 View 的筛选与身份映射。
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  testWidgets(
    'costs is default, scopes local today and stops ledger demand when hidden',
    (tester) async {
      final queries = <CostLedgerQuery>[];
      final repository = _FixtureStatisticsRepository(_snapshot());
      final container = ProviderContainer(
        overrides: [
          statisticsRepositoryProvider.overrideWithValue(repository),
          accountDisplayNamesProvider.overrideWithValue(const {}),
          costLedgerProvider.overrideWith((ref, query) async {
            queries.add(query);
            return (
              revision: BigInt.one,
              costs: CostSummary.empty,
              health: const StatisticsHealth(),
              groups: <CostLedgerGroup>[],
            );
          }),
        ],
      );
      addTearDown(container.dispose);
      await tester.pumpWidget(_connectorHost(container, visible: false));
      await tester.pumpAndSettle();
      expect(queries, isEmpty);
      expect(repository.visibleDemands, 0);
      await tester.pumpWidget(_connectorHost(container));
      await tester.pumpAndSettle();
      expect(
        container.read(statisticsViewModelProvider).section,
        StatisticsSection.costs,
      );
      expect(queries, hasLength(1));
      // Costs have their own ledger query; they do not lease the statistics
      // feed or its performance/history material.
      expect(repository.visibleDemands, 0);
      expect(queries.single.endUtc, greaterThan(queries.single.startUtc!));
      expect(
        queries.single.endUtc! - queries.single.startUtc!,
        lessThanOrEqualTo(const Duration(days: 1).inSeconds),
      );
      expect(find.byKey(StudioDriverKeys.statisticsPageNumber), findsNothing);
      expect(
        find.byKey(const ValueKey('statistics-cost-range')),
        findsOneWidget,
      );
      final l10n = AppLocalizations.of(
        tester.element(find.byType(StatisticsConnector)),
      );
      await tester.tap(find.text(l10n.costLastMonth));
      await tester.pumpAndSettle();
      expect(queries, hasLength(2));
      expect(
        queries.last.endUtc! - queries.last.startUtc!,
        const Duration(days: 30).inSeconds,
      );
      await tester.tap(find.text(l10n.costAllTime));
      await tester.pumpAndSettle();
      expect(queries, hasLength(3));
      expect(queries.last.startUtc, isNull);
      expect(queries.last.endUtc, isNull);
      await _selectStatisticsSection(tester, StatisticsSection.summaries);
      expect(repository.visibleDemands, 1);
      expect(find.byKey(const ValueKey('statistics-cost-range')), findsNothing);
      expect(find.byKey(StudioDriverKeys.statisticsPageNumber), findsOneWidget);
      final requestCount = queries.length;
      container.read(statisticsViewModelProvider.notifier).refresh();
      await tester.pump();
      expect(queries.length, requestCount);
      // The repository's refreshing animation is bounded by the fixture publish.
      repository.publish(_snapshot());
      await tester.pumpAndSettle();
      await _selectStatisticsSection(tester, StatisticsSection.history);
      expect(repository.visibleDemands, 1);
      expect(find.byType(StatisticsSummarySection), findsNothing);
      expect(find.byKey(StudioDriverKeys.statisticsPageNumber), findsOneWidget);
      expect(queries.length, requestCount);
      await _selectStatisticsSection(tester, StatisticsSection.costs);
      expect(repository.visibleDemands, 0);
    },
  );

  testWidgets(
    'period and grouping queries retain the last complete costs until replacement',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(1200, 1600);
      addTearDown(tester.view.reset);
      final requests = <Completer<CostLedgerProjection>>[];
      final container = ProviderContainer(
        overrides: [
          statisticsRepositoryProvider.overrideWithValue(
            _FixtureStatisticsRepository(_snapshot()),
          ),
          accountDisplayNamesProvider.overrideWithValue(const {}),
          costLedgerProvider.overrideWith((ref, query) {
            final result = Completer<CostLedgerProjection>();
            requests.add(result);
            return result.future;
          }),
        ],
      );
      addTearDown(container.dispose);
      CostLedgerProjection result(String name) => (
        revision: BigInt.one,
        costs: CostSummary.empty,
        health: const StatisticsHealth(),
        groups: [
          (
            id: name,
            agent: null,
            utcDay: null,
            costs: const CostSummary(
              standard: CostTotals(
                amounts: [CurrencyTotal(currency: 'USD', knownAmount: '1')],
                coverage: CostCoverage.empty,
                completeness: CostCompleteness.complete,
              ),
              actual: CostTotals.empty,
            ),
          ),
        ],
      );
      await tester.pumpWidget(_connectorHost(container));
      await tester.pump();
      requests.single.complete(result('Old snapshot'));
      await tester.pumpAndSettle();
      final range = find.byKey(const ValueKey('statistics-cost-range'));
      final position = tester.getTopLeft(range);
      final l10n = AppLocalizations.of(
        tester.element(find.byType(StatisticsConnector)),
      );
      await tester.tap(find.text(l10n.costLastMonth));
      await tester.pump();
      expect(requests, hasLength(2));
      expect(find.text('Old snapshot'), findsOneWidget);
      expect(tester.getTopLeft(range), position);
      expect(tester.getSize(find.byType(LinearProgressIndicator)).height, 2);
      requests.last.complete(result('30 days snapshot'));
      await tester.pumpAndSettle();
      expect(find.text('Old snapshot'), findsNothing);
      expect(find.text('30 days snapshot'), findsOneWidget);
      expect(find.byType(LinearProgressIndicator), findsNothing);
      await tester.tap(
        find.byKey(const ValueKey('statistics-cost-group-purpose')),
      );
      await tester.pump();
      expect(requests, hasLength(3));
      expect(find.text('30 days snapshot'), findsOneWidget);
      expect(tester.getTopLeft(range), position);
      requests.last.complete(result('Purpose snapshot'));
      await tester.pumpAndSettle();
      expect(find.text('30 days snapshot'), findsNothing);
      expect(find.text('Purpose snapshot'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'cost previews use the production three-pane view without overflow',
    (tester) async {
      for (final preview in [
        statisticsCostsPreview,
        statisticsDailyCostsPreview,
      ]) {
        tester.view.devicePixelRatio = 1;
        tester.view.physicalSize = const Size(420, 1000);
        await tester.pumpWidget(preview());
        await tester.pumpAndSettle();
        expect(find.byType(StatisticsView), findsOneWidget);
        expect(find.byType(CostStatisticsPanel), findsOneWidget);
        expect(find.byType(StatisticsSummarySection), findsNothing);
        expect(find.byKey(StudioDriverKeys.statisticsPageNumber), findsNothing);
        expect(tester.takeException(), isNull);
        await tester.pumpWidget(const SizedBox.shrink());
      }
      tester.view.reset();
    },
  );

  testWidgets(
    'performance metrics summarize the full snapshot with sample-weighted throughput',
    (tester) async {
      StatisticsSummary summary(
        String model,
        int samples,
        int output,
        double speed,
      ) => StatisticsSummary(
        accountId: 'a',
        accountDisplayName: 'Account',
        modelId: model,
        sampleCount: samples,
        completionTokens: output,
        totalTtftMillis: 0,
        ttftSampleCount: 0,
        totalResponseMillis: 0,
        tokensPerSecond: speed,
        averageTtftMillis: null,
        averageResponseMillis: 0,
      );
      final summaries = [summary('m1', 1, 100, 20), summary('m2', 3, 600, 100)];
      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('en'),
          theme: pureStudioTheme(),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: StatisticsPerformanceMetrics(summaries: summaries),
          ),
        ),
      );
      final metrics = tester
          .widgetList<SettingsMetric>(find.byType(SettingsMetric))
          .toList();
      expect(metrics.map((metric) => metric.value), [
        '2',
        '4',
        '700',
        '80 t/s',
      ]);
      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('en'),
          theme: pureStudioTheme(),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: const Scaffold(
            body: StatisticsPerformanceMetrics(summaries: []),
          ),
        ),
      );
      expect(
        tester
            .widgetList<SettingsMetric>(find.byType(SettingsMetric))
            .map((metric) => metric.value),
        ['0', '0', '0'],
      );
      expect(find.text('—'), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('call usage details preserve unknown and explicit zero', (
    tester,
  ) async {
    await _pumpStatistics(
      tester,
      _FixtureStatisticsRepository(statisticsUsageSnapshot()),
      logicalSize: const Size(1320, 1400),
    );
    await _selectStatisticsSection(tester, StatisticsSection.history);
    await tester.pumpAndSettle();

    final row = find.byType(StatisticsWideHistoryRow).first;
    expect(find.descendant(of: row, matching: find.text('0')), findsNothing);
    expect(find.text('260'), findsOneWidget);
    expect(find.text('180'), findsOneWidget);
    expect(find.text('10'), findsOneWidget);
    expect(find.text('30'), findsOneWidget);
    expect(find.text('380'), findsOneWidget);
    expect(find.text('Unknown'), findsNothing);
    final calls = find.byType(StatisticsWideHistoryRow);
    expect(calls, findsNWidgets(3));
    for (var index = 0; index < 3; index++) {
      expect(
        find.descendant(
          of: calls.at(index),
          matching: find.text('AGY archive · synthetic'),
        ),
        findsOneWidget,
      );
    }
    expect(find.text('synthetic-agy-archive'), findsNothing);
    final zeroCounterRow = find.byType(StatisticsWideHistoryRow).at(1);
    expect(
      find.descendant(of: zeroCounterRow, matching: find.text('0')),
      findsNWidgets(2),
    );
    expect(
      find.descendant(of: row, matching: find.text('120')),
      findsOneWidget,
    ); // Existing output column is retained; usage.output is not duplicated.
    final noUsageRow = find.byType(StatisticsWideHistoryRow).at(2);
    expect(
      find.descendant(of: noUsageRow, matching: find.text('Input tokens')),
      findsNothing,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'empty history columns disappear and reappear for explicit zero',
    (tester) async {
      final missing = StatisticsSample.fromJson({
        ..._snapshot().history.first.toJson(),
        'unit': null,
        'usage': null,
        'effort': null,
        'accountDisplayName': 'account-a',
        'completionTokens': null,
        'ttftMillis': null,
        'decodeMillis': null,
        'totalResponseMillis': null,
        'tokensPerSecond': null,
      });
      final zero = StatisticsSample.fromJson({
        ...missing.toJson(),
        'callId': 'call-zero',
        'completionTokens': 0,
        'ttftMillis': 0,
      });
      StatisticsSnapshot publication(int revision) => StatisticsSnapshot(
        ownerEpoch: 'owner',
        feedId: 'feed',
        publicationRevision: revision,
        summariesRevision: 1,
        historyRevision: revision,
        summaries: const [],
        history: [missing, if (revision == 2) zero],
        statisticsPending: false,
        statisticsGap: false,
        readFailed: false,
      );
      final repository = _FixtureStatisticsRepository(publication(1));
      await _pumpStatistics(
        tester,
        repository,
        logicalSize: const Size(1320, 1400),
        section: StatisticsSection.history,
      );
      await tester.pumpAndSettle();
      final header = find.byType(StatisticsWideHistoryHeader);
      expect(header, findsOneWidget);
      final l10n = AppLocalizations.of(tester.element(header));
      for (final label in [
        l10n.statisticsOutputTokens,
        l10n.statisticsUnit,
        l10n.statisticsReasoningEffort,
        l10n.statisticsRequestedServiceTier,
        l10n.statisticsSpeed,
        l10n.statisticsTotalResponse,
        l10n.statisticsDecode,
        'TTFT',
      ]) {
        expect(
          find.descendant(of: header, matching: find.text(label)),
          findsNothing,
        );
      }
      expect(find.textContaining('account-a'), findsNothing);
      expect(find.text('0'), findsNothing);
      repository.publish(publication(2));
      await tester.pumpAndSettle();
      expect(find.text(l10n.statisticsOutputTokens), findsOneWidget);
      expect(find.text('TTFT'), findsOneWidget);
      expect(find.text('0'), findsOneWidget);
      expect(find.text('0 ms'), findsOneWidget);
      expect(
        tester.getCenter(find.text('0')).dx,
        closeTo(
          tester.getCenter(find.text(l10n.statisticsOutputTokens)).dx,
          50,
        ),
      );
      final first = find.byKey(
        StudioDriverKeys.statisticsHistoryCall(missing.callKey),
      );
      expect(first, findsOneWidget);
      expect(
        find.descendant(of: first, matching: find.text('0')),
        findsNothing,
      );
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'renaming an account refreshes selected filters without changing the calls',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(1320, 1400);
      addTearDown(tester.view.reset);
      var names = const <String, String>{'account-a': 'Original'};
      final snapshot = _snapshot();
      final repository = _FixtureStatisticsRepository(snapshot);
      final container = ProviderContainer(
        overrides: [
          statisticsRepositoryProvider.overrideWithValue(repository),
          accountDisplayNamesProvider.overrideWith((ref) => names),
        ],
      );
      addTearDown(container.dispose);
      final subscription = container.listen(
        statisticsViewModelProvider,
        (_, _) {},
      );
      addTearDown(subscription.close);
      final vm = container.read(statisticsViewModelProvider.notifier);
      vm.selectSection(StatisticsSection.history);
      await tester.pumpWidget(_connectorHost(container));
      await tester.pumpAndSettle();
      final model = snapshot.summaries.single.filterKey;
      vm.selectModel(model);
      vm.selectObservations((
        source: null,
        evidence: null,
        account: 'account-a',
        agent: null,
      ));
      await tester.pumpAndSettle();
      final selected = container
          .read(statisticsViewModelProvider)
          .filteredHistory;
      expect(selected.map((call) => call.callId), ['call-1', 'call-2']);

      void expectLabels(String expected) {
        final fields = tester
            .widgetList<EditableText>(
              find.descendant(
                of: find.byType(StatisticsHistoryHeader),
                matching: find.byType(EditableText),
              ),
            )
            .map((field) => field.controller.text);
        expect(fields, containsAll([expected, '$expected · shared-model']));
        final calls = find.byType(StatisticsWideHistoryRow);
        expect(
          find.descendant(of: calls, matching: find.text(expected)),
          findsNWidgets(2),
        );
        final state = container.read(statisticsViewModelProvider);
        expect(state.modelFilter, model);
        expect(state.observationFilters.account, 'account-a');
        expect(state.filteredHistory, same(selected));
      }

      expectLabels('Original');
      names = const {'account-a': 'Renamed'};
      container.invalidate(accountDisplayNamesProvider);
      await tester.pumpAndSettle();
      expectLabels('Renamed');
      names = const {};
      container.invalidate(accountDisplayNamesProvider);
      await tester.pumpAndSettle();
      expectLabels('Alpha');
      expect(find.textContaining('account-a'), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'history and summary labels follow renamed accounts and fallback after removal',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(420, 1400);
      addTearDown(tester.view.reset);
      final names = ValueNotifier<Map<String, String>>({
        'account-a': 'Current Account',
        'synthetic-agy-archive': 'Current AGY Account',
      });
      addTearDown(names.dispose);
      final summary = _snapshot().summaries.single;
      final sample = statisticsUsageSnapshot().history.first;

      Widget app() => MaterialApp(
        locale: const Locale('en'),
        theme: pureStudioTheme(),
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: ValueListenableBuilder<Map<String, String>>(
            valueListenable: names,
            builder: (context, currentNames, _) => Column(
              children: [
                StatisticsSummarySection(
                  compact: true,
                  summaries: [summary],
                  showEmptyState: false,
                  accountNames: currentNames,
                ),
                StatisticsCompactHistoryCard(
                  sample: sample,
                  currentAccountName: currentNames[sample.accountId],
                ),
              ],
            ),
          ),
        ),
      );

      await tester.pumpWidget(app());
      expect(find.text('Current Account'), findsOneWidget);
      expect(find.text('Current AGY Account'), findsOneWidget);
      expect(find.text('account-a'), findsNothing);
      expect(find.text('synthetic-agy-archive'), findsNothing);

      names.value = {
        'account-a': 'Renamed Account',
        'synthetic-agy-archive': 'Renamed AGY Account',
      };
      await tester.pump();
      expect(find.text('Renamed Account'), findsOneWidget);
      expect(find.text('Renamed AGY Account'), findsOneWidget);
      expect(find.text('Current Account'), findsNothing);

      names.value = const {};
      await tester.pump();
      expect(find.text('Alpha'), findsOneWidget);
      expect(find.text('AGY archive · synthetic'), findsOneWidget);
      expect(find.text('account-a'), findsNothing);
      expect(find.text('synthetic-agy-archive'), findsNothing);
    },
  );

  for (final locale in [const Locale('en'), const Locale('zh')]) {
    for (final compact in [false, true]) {
      testWidgets(
        'request tiers stay distinct in ${locale.languageCode} ${compact ? 'cards' : 'table'}',
        (tester) async {
          final snapshot = _serviceTierSnapshot();
          await _pumpStatistics(
            tester,
            _FixtureStatisticsRepository(snapshot),
            logicalSize: Size(compact ? 420 : 1320, 2400),
            locale: locale,
          );
          await tester.pumpAndSettle();
          final l10n = AppLocalizations.of(
            tester.element(find.byType(StatisticsConnector)),
          );
          await tester.tap(
            find.byKey(
              ValueKey(
                'statistics-summary-expand:${snapshot.summaries.single.filterKey}',
              ),
            ),
          );
          await tester.pumpAndSettle();
          final summary = find.byKey(StudioDriverKeys.statisticsSummary);
          const tiers = [
            null,
            'standard',
            'tier:priority',
            'tier:ultrafast',
            'notApplicable',
            'tier:experimental',
          ];
          final labels = [
            l10n.statisticsServiceTierUnrecorded,
            l10n.statisticsServiceTierStandard,
            'Fast',
            'Ultrafast',
            l10n.statisticsServiceTierNotApplicable,
            'experimental',
          ];
          for (var index = 0; index < tiers.length; index++) {
            final key = StudioDriverKeys.statisticsSummaryEffortRow(
              'account-a',
              'shared-model',
              'high',
              requestedServiceTier: tiers[index],
            );
            final row = find.descendant(of: summary, matching: find.byKey(key));
            expect(row, findsOneWidget);
            if (compact) {
              expect(
                find.descendant(of: row, matching: find.text('high')),
                findsOneWidget,
              );
              expect(
                find.descendant(of: row, matching: find.text(labels[index])),
                findsOneWidget,
              );
            } else {
              expect(
                find.descendant(of: row, matching: find.text(labels[index])),
                findsOneWidget,
              );
            }
          }
          if (!compact) {
            final table = tester.widget<DataTable>(find.byType(DataTable));
            expect(
              table.rows,
              hasLength(8),
            ); // One total plus seven independent combinations.
            // The total row keeps its own sample count in the rendered cell;
            // the breakdown rows below it never merge into that number.
            expect(
              table.rows.every(
                (row) => row.cells.length == table.columns.length,
              ),
              isTrue,
            );
            expect(
              find.descendant(of: summary, matching: find.text('7')),
              findsOneWidget,
            );
          }
          await _selectStatisticsSection(tester, StatisticsSection.history);
          expect(find.byType(StatisticsSummarySection), findsNothing);
          expect(find.byKey(StudioDriverKeys.statisticsSummary), findsNothing);
          expect(
            find.byKey(StudioDriverKeys.statisticsServiceTierFilter),
            findsOneWidget,
          );
          final history = compact
              ? find.byType(StatisticsCompactHistoryCard)
              : find.byType(StatisticsWideHistoryRow);
          expect(
            find.descendant(
              of: history,
              matching: find.text(l10n.statisticsServiceTierStandard),
            ),
            findsWidgets,
          );
          expect(
            find.descendant(of: history, matching: find.text('Fast')),
            findsWidgets,
          );
          expect(
            find.descendant(of: history, matching: find.text('Ultrafast')),
            findsWidgets,
          );
          expect(tester.takeException(), isNull);
        },
      );
    }
  }

  testWidgets(
    'request tier composes with model effort and mismatch filters and survives failed publication',
    (tester) async {
      final snapshot = _serviceTierSnapshot();
      final repository = _FixtureStatisticsRepository(snapshot);
      await _pumpStatistics(
        tester,
        repository,
        logicalSize: const Size(1320, 2000),
      );
      await tester.pumpAndSettle();
      final context = tester.element(find.byType(StatisticsConnector));
      final container = ProviderScope.containerOf(context);
      final vm = container.read(statisticsViewModelProvider.notifier);
      vm.selectSection(StatisticsSection.history);
      vm.selectModel(snapshot.summaries.first.filterKey);
      vm.selectEffort(snapshot.history.first.effortKey);
      await tester.pumpAndSettle();
      await _selectStatisticsFilter(
        tester,
        StudioDriverKeys.statisticsServiceTierFilter,
        'Fast',
      );
      var state = container.read(statisticsViewModelProvider);
      expect(state.filteredHistory.map((sample) => sample.callId), [
        'window-call-2',
      ]);
      expect(state.modelFilter, snapshot.summaries.first.filterKey);
      expect(state.effortFilter, snapshot.history.first.effortKey);
      expect(state.serviceTierFilter, '["tier:priority"]');
      await tester.tap(find.byKey(StudioDriverKeys.statisticsMismatchOnly));
      await tester.pumpAndSettle();
      expect(
        container.read(statisticsViewModelProvider).filteredHistory,
        isEmpty,
      );
      repository.fail();
      await tester.pumpAndSettle();
      state = container.read(statisticsViewModelProvider);
      expect(state.serviceTierFilter, '["tier:priority"]');
      expect(state.modelFilter, snapshot.summaries.first.filterKey);
      expect(state.effortFilter, snapshot.history.first.effortKey);
      expect(state.mismatchesOnly, isTrue);
      expect(state.snapshot, same(snapshot));
      expect(state.filteredHistory, isEmpty);
      vm.setMismatchesOnly(false);
      vm.selectEffort(null);
      vm.selectModel(null);
      await tester.pumpAndSettle();
      expect(
        container
            .read(statisticsViewModelProvider)
            .filteredHistory
            .map((sample) => sample.callId),
        ['window-call-2', 'window-call-6', 'window-call-7'],
      );
      await _selectStatisticsFilter(
        tester,
        StudioDriverKeys.statisticsServiceTierFilter,
        'Not recorded',
      );
      expect(
        container
            .read(statisticsViewModelProvider)
            .filteredHistory
            .single
            .callId,
        'window-call-0',
      );
      await _selectStatisticsFilter(
        tester,
        StudioDriverKeys.statisticsServiceTierFilter,
        'Not applicable',
      );
      expect(
        container
            .read(statisticsViewModelProvider)
            .filteredHistory
            .single
            .callId,
        'window-call-4',
      );
      await _selectStatisticsFilter(
        tester,
        StudioDriverKeys.statisticsServiceTierFilter,
        'All request tiers',
      );
      expect(
        container.read(statisticsViewModelProvider).filteredHistory,
        same(snapshot.history),
      );
      vm.selectServiceTier('["tier:priority"]');
      repository.publish(
        _snapshot(),
      ); // Only a complete authoritative replacement clears stale tiers.
      await tester.pumpAndSettle();
      expect(
        container.read(statisticsViewModelProvider).serviceTierFilter,
        isNull,
      );
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'permanent three-tier preview uses the production view and fixture',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(1320, 1000);
      addTearDown(tester.view.reset);
      await tester.pumpWidget(statisticsServiceTiersEnWidePreview());
      await tester.pumpAndSettle();
      tester
          .widget<StatisticsView>(find.byType(StatisticsView))
          .onSectionChanged(StatisticsSection.history);
      await tester.pumpAndSettle();
      final view = tester.widget<StatisticsView>(find.byType(StatisticsView));
      expect(
        view.state.snapshot!.history,
        statisticsServiceTierSnapshot().history,
      );
      expect(find.byType(StatisticsWideHistoryRow), findsNWidgets(3));
      await _selectStatisticsFilter(
        tester,
        StudioDriverKeys.statisticsServiceTierFilter,
        'Ultrafast',
      );
      expect(
        tester
            .widget<StatisticsView>(find.byType(StatisticsView))
            .state
            .filteredHistory
            .single
            .requestedServiceTier,
        'tier:ultrafast',
      );
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'View keeps history isolated and reuses options and scroll body for status-only publications',
    (tester) async {
      tester.view.devicePixelRatio = 1;
      tester.view.physicalSize = const Size(1200, 1600);
      addTearDown(tester.view.reset);
      final base = _snapshot();
      final initial = StatisticsSnapshot(
        ownerEpoch: base.ownerEpoch,
        feedId: base.feedId,
        publicationRevision: 1,
        summariesRevision: 1,
        historyRevision: 1,
        summaries: base.summaries,
        history: List.generate(
          3000,
          (index) =>
              _windowSample(index, base.history[index % base.history.length]),
        ),
        statisticsPending: false,
        statisticsGap: false,
        readFailed: false,
      );
      final theme = pureStudioTheme();
      var oldCallbacks = 0;
      var newCallbacks = 0;
      Future<void> pump(
        StatisticsSnapshot snapshot, {
        Locale locale = const Locale('en'),
        ThemeData? presentationTheme,
        String? modelFilter,
        List<StatisticsSample>? filtered,
        ValueChanged<String?>? onModelChanged,
        StatisticsSection section = StatisticsSection.history,
      }) async {
        await tester.pumpWidget(
          MaterialApp(
            locale: locale,
            theme: presentationTheme ?? theme,
            localizationsDelegates: [
              AppLocalizations.delegate,
              ...GlobalMaterialLocalizations.delegates,
            ],
            supportedLocales: AppLocalizations.supportedLocales,
            home: Scaffold(
              body: StatisticsView(
                state: StatisticsViewState(
                  repository: StatisticsRepositoryState(
                    snapshot: snapshot,
                    connection: const StatisticsConnectionState(
                      phase: StatisticsConnectionPhase.ready,
                    ),
                  ),
                  modelFilter: modelFilter,
                  effortFilter: null,
                  mismatchesOnly: false,
                  filteredHistory: filtered ?? snapshot.history,
                  section: section,
                ),
                visible: true,
                onModelChanged: onModelChanged ?? (_) {},
                onEffortChanged: (_) {},
                onMismatchesOnlyChanged: (_) {},
                onRefresh: () {},
                onSectionChanged: (_) {},
                onPageChanged: (_) {},
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
      }

      await pump(initial, onModelChanged: (_) => oldCallbacks++);
      final header = tester.widget<StatisticsHistoryHeader>(
        find.byType(StatisticsHistoryHeader),
      );
      final scrollController = _statisticsScrollController(tester);
      expect(header.options.models, hasLength(2));
      expect(header.options.efforts, hasLength(2));
      expect(() => header.options.models.clear(), throwsUnsupportedError);
      final list = tester.widget<SliverList>(find.byType(SliverList));
      expect((list.delegate as SliverChildBuilderDelegate).childCount, 50);

      final statusOnly = initial.withPublication(
        StatisticsFeedIdentity(
          ownerEpoch: initial.ownerEpoch,
          feedId: initial.feedId,
          deliverySequence: 2,
          publicationRevision: 2,
          summariesRevision: initial.summariesRevision,
          historyRevision: initial.historyRevision,
          summaryCount: initial.summaries.length,
          historyCount: initial.history.length,
          statisticsPending: true,
          statisticsGap: true,
          readFailed: true,
        ),
      );
      await pump(statusOnly, onModelChanged: (_) => newCallbacks++);
      expect(
        find.byKey(const ValueKey('statistics-status-gap')),
        findsOneWidget,
      );
      final updatedHeader = tester.widget<StatisticsHistoryHeader>(
        find.byType(StatisticsHistoryHeader),
      );
      expect(updatedHeader.options, equals(header.options));
      expect(find.byType(StatisticsSummarySection), findsNothing);
      expect(find.byType(DataTable), findsNothing);
      expect(_statisticsScrollController(tester), same(scrollController));
      // The current View header must dispatch through the latest callback.
      updatedHeader.onChanged(initial.history.first.filterKey);
      expect(oldCallbacks, 0);
      expect(newCallbacks, 1);

      final filtered = StatisticsMaterial.freeze(
        initial.history.where(
          (sample) => sample.filterKey == initial.history.first.filterKey,
        ),
      );
      await pump(
        statusOnly,
        modelFilter: initial.history.first.filterKey,
        filtered: filtered,
      );
      final selectedHeader = tester.widget<StatisticsHistoryHeader>(
        find.byType(StatisticsHistoryHeader),
      );
      expect(selectedHeader.value, initial.history.first.filterKey);
      expect(selectedHeader.options, equals(header.options));

      await pump(initial, locale: const Locale('zh'));
      final localizedHeader = tester.widget<StatisticsHistoryHeader>(
        find.byType(StatisticsHistoryHeader),
      );
      expect(localizedHeader.options, equals(header.options));
      final localized = AppLocalizations.of(
        tester.element(find.byType(StatisticsHistoryHeader)),
      );
      expect(
        find.text(localized.settingsStatisticsHistoryTitle),
        findsOneWidget,
      );
      expect(find.byType(StatisticsSummarySection), findsNothing);

      final changedTheme = theme.copyWith(
        textTheme: theme.textTheme.copyWith(
          titleMedium: theme.textTheme.titleMedium!.copyWith(letterSpacing: 3),
        ),
      );
      await pump(
        initial,
        locale: const Locale('zh'),
        presentationTheme: changedTheme,
      );
      expect(
        tester
            .widget<StatisticsHistoryHeader>(
              find.byType(StatisticsHistoryHeader),
            )
            .options,
        equals(header.options),
      );
      expect(
        find.text(localized.settingsStatisticsHistoryTitle),
        findsOneWidget,
      );

      tester.view.physicalSize = const Size(360, 1600);
      await tester.pumpAndSettle();
      expect(
        tester
            .widget<StatisticsHistoryHeader>(
              find.byType(StatisticsHistoryHeader),
            )
            .options,
        equals(header.options),
      );
      expect(find.byType(StatisticsSummarySection), findsNothing);
      tester.view.physicalSize = const Size(1200, 1600);
      await tester.pumpAndSettle();
      expect(find.byType(StatisticsSummarySection), findsNothing);

      final revisionOnly = StatisticsSnapshot(
        ownerEpoch: initial.ownerEpoch,
        feedId: initial.feedId,
        publicationRevision: 3,
        summariesRevision: initial.summariesRevision,
        historyRevision: 2,
        summaries: initial.summaries,
        history: initial.history,
        statisticsPending: false,
        statisticsGap: false,
        readFailed: false,
      );
      await pump(revisionOnly);
      final revisedOptions = tester
          .widget<StatisticsHistoryHeader>(find.byType(StatisticsHistoryHeader))
          .options;
      expect(revisedOptions, equals(header.options));
      expect(find.byType(StatisticsSummarySection), findsNothing);
      await pump(
        StatisticsSnapshot(
          ownerEpoch: 'new-view-owner',
          feedId: 'new-view-feed',
          publicationRevision: 1,
          summariesRevision: 1,
          historyRevision: 2,
          summaries: initial.summaries,
          history: initial.history,
          statisticsPending: false,
          statisticsGap: false,
          readFailed: false,
        ),
      );
      expect(
        tester
            .widget<StatisticsHistoryHeader>(
              find.byType(StatisticsHistoryHeader),
            )
            .options,
        equals(revisedOptions),
      );
      expect(find.byType(StatisticsSummarySection), findsNothing);

      final changed = StatisticsSnapshot(
        ownerEpoch: initial.ownerEpoch,
        feedId: initial.feedId,
        publicationRevision: 3,
        summariesRevision: 2,
        historyRevision: 2,
        summaries: const [],
        history: [initial.history.first],
        statisticsPending: false,
        statisticsGap: false,
        readFailed: false,
      );
      await pump(changed);
      final changedHeader = tester.widget<StatisticsHistoryHeader>(
        find.byType(StatisticsHistoryHeader),
      );
      expect(changedHeader.options, isNot(equals(header.options)));
      expect(changedHeader.options.models, hasLength(1));
      expect(changedHeader.options.efforts, hasLength(1));
      expect(find.byType(StatisticsSummarySection), findsNothing);
      expect(find.byType(DataTable), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  for (final wide in [false, true]) {
    testWidgets(
      '${wide ? "wide" : "compact"} history renders only performance readings',
      (tester) async {
        tester.view.devicePixelRatio = 1;
        tester.view.physicalSize = Size(wide ? 1100 : 360, 1000);
        addTearDown(tester.view.reset);
        final sample = _windowSample(
          0,
          _snapshot().history.first,
          firstOutputSource: FirstOutputSource.completedToolInput,
        );
        await tester.pumpWidget(
          MaterialApp(
            locale: const Locale('en'),
            theme: pureStudioTheme(),
            localizationsDelegates: [
              AppLocalizations.delegate,
              ...GlobalMaterialLocalizations.delegates,
            ],
            supportedLocales: AppLocalizations.supportedLocales,
            home: Scaffold(
              body: SingleChildScrollView(
                child: wide
                    ? StatisticsWideHistoryRow(sample: sample)
                    : StatisticsCompactHistoryCard(sample: sample),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
        // 样本仍保留真实诊断事实，但历史行只呈现性能读数。
        expect(sample.threadId, 'thread-statistics');
        expect(sample.callId, 'window-call-0');
        expect(sample.purpose, 'primary');
        expect(sample.firstOutputSource, FirstOutputSource.completedToolInput);
        expect(find.textContaining('Purpose:'), findsNothing);
        expect(find.textContaining('First content source'), findsNothing);
        expect(find.textContaining('Thread:'), findsNothing);
        expect(find.textContaining('Call:'), findsNothing);
        expect(
          find.byWidgetPredicate((widget) => widget is SelectableText),
          findsNothing,
        );
        expect(find.text('100'), findsWidgets);
        expect(tester.takeException(), isNull);
      },
    );
  }

  test('AGY history filters by reported model and keeps unknown separate', () {
    final original = _snapshot();
    StatisticsSample sample(String callId, String? model) =>
        StatisticsSample.fromJson({
          ...original.history.last.toJson(),
          'callId': callId,
          'source': 'agYLog',
          'modelId': null,
          'sentModel': null,
          'reportedModel': model,
        });
    final neon = sample('agy-neon', 'gemini-4-neon');
    final other = sample('agy-other', 'gemini-other');
    final unknown = sample('agy-unknown', null);
    final repository = _FixtureStatisticsRepository(
      StatisticsSnapshot(
        ownerEpoch: original.ownerEpoch,
        feedId: original.feedId,
        publicationRevision: 1,
        summariesRevision: 1,
        historyRevision: 1,
        summaries: const [],
        history: [neon, other, unknown],
        statisticsPending: false,
        statisticsGap: false,
        readFailed: false,
      ),
    );
    final container = ProviderContainer(
      overrides: [statisticsRepositoryProvider.overrideWithValue(repository)],
    );
    addTearDown(container.dispose);
    final subscription = container.listen(
      statisticsViewModelProvider,
      (_, _) {},
    );
    addTearDown(subscription.close);
    final notifier = container.read(statisticsViewModelProvider.notifier);
    // The costs partition never reads performance material.
    notifier.selectSection(StatisticsSection.history);

    expect(neon.displayModel, 'gemini-4-neon');
    expect(neon.modelId, isNull);
    expect(unknown.displayModel, isEmpty);
    for (final selected in [neon, other, unknown]) {
      notifier.selectModel(selected.filterKey);
      expect(container.read(statisticsViewModelProvider).filteredHistory, [
        selected,
      ]);
    }
  });

  test('status publications reuse filtered materials, filter and epoch changes do not', () {
    final snapshot = _snapshot();
    final repository = _FixtureStatisticsRepository(snapshot);
    final container = ProviderContainer(
      overrides: [statisticsRepositoryProvider.overrideWithValue(repository)],
    );
    addTearDown(container.dispose);
    final subscription = container.listen(
      statisticsViewModelProvider,
      (_, _) {},
    );
    addTearDown(subscription.close);
    final model = container.read(statisticsViewModelProvider.notifier);
    // History projections exist only while a performance partition is shown.
    model.selectSection(StatisticsSection.history);
    expect(
      container.read(statisticsViewModelProvider).filteredHistory,
      same(snapshot.history),
    );

    final first = snapshot.history.first;
    model.selectModel(first.filterKey);
    final modelOnly = container
        .read(statisticsViewModelProvider)
        .filteredHistory;
    // Same account/model, two distinct efforts remain separate calls.
    expect(modelOnly.map((item) => item.callId), ['call-1', 'call-2']);
    model.selectEffort(first.effortKey);
    final filtered = container
        .read(statisticsViewModelProvider)
        .filteredHistory;
    expect(filtered.map((item) => item.callId), ['call-1']);

    final statusOnly = snapshot.withPublication(
      StatisticsFeedIdentity(
        ownerEpoch: snapshot.ownerEpoch,
        feedId: snapshot.feedId,
        deliverySequence: 2,
        publicationRevision: 2,
        summariesRevision: snapshot.summariesRevision,
        historyRevision: snapshot.historyRevision,
        summaryCount: snapshot.summaries.length,
        historyCount: snapshot.history.length,
        statisticsPending: true,
        statisticsGap: true,
        readFailed: false,
      ),
    );
    repository.publish(statusOnly);
    expect(
      container.read(statisticsViewModelProvider).filteredHistory,
      same(filtered),
    );
    expect(() => filtered.clear(), throwsUnsupportedError);

    model.selectEffort(snapshot.history[1].effortKey);
    final unspecified = container
        .read(statisticsViewModelProvider)
        .filteredHistory;
    expect(unspecified.map((item) => item.callId), ['call-2']);
    expect(unspecified, isNot(same(filtered)));
    model.selectEffort(first.effortKey);
    final selectedAgain = container
        .read(statisticsViewModelProvider)
        .filteredHistory;

    // Even deliberately reused material objects may not carry a cache across an owner epoch.
    repository.publish(
      StatisticsSnapshot(
        ownerEpoch: 'new-owner',
        feedId: 'new-feed',
        publicationRevision: 1,
        summariesRevision: 1,
        historyRevision: 1,
        summaries: snapshot.summaries,
        history: snapshot.history,
        statisticsPending: false,
        statisticsGap: false,
        readFailed: false,
      ),
    );
    final newOwner = container
        .read(statisticsViewModelProvider)
        .filteredHistory;
    expect(newOwner, isNot(same(selectedAgain)));
    expect(newOwner.map((item) => item.callId), ['call-1']);

    repository.publish(
      StatisticsSnapshot(
        ownerEpoch: 'new-owner',
        feedId: 'new-feed',
        publicationRevision: 2,
        summariesRevision: 1,
        historyRevision: 2,
        summaries: snapshot.summaries,
        history: [snapshot.history[1]],
        statisticsPending: false,
        statisticsGap: false,
        readFailed: false,
      ),
    );
    final replaced = container.read(statisticsViewModelProvider);
    expect(replaced.effortFilter, isNull);
    expect(replaced.filteredHistory.map((item) => item.callId), ['call-2']);
    expect(replaced.filteredHistory, isNot(same(newOwner)));
  });

  testWidgets(
    'history preserves typed unknown versus zero without sample diagnostics',
    (tester) async {
      Future<void> pump(
        int? output,
        MetricAvailability availability, {
        bool acp = false,
      }) async {
        final sample = StatisticsSample(
          threadId: 'thread-observed',
          callId: 'call-observed',
          purpose: acp ? 'acpTextEstimate' : 'compaction',
          source: acp
              ? StatisticsSource.acpTextEstimate
              : StatisticsSource.nativeApi,
          evidence: acp
              ? StatisticsEvidence.estimated
              : StatisticsEvidence.measured,
          unit: acp ? ObservationUnit.acpPrompt : ObservationUnit.apiAttempt,
          firstOutputSource: FirstOutputSource.completedToolInput,
          usageStatus: UsageReportStatus.partial,
          ttftAvailability: MetricAvailability.available,
          throughputAvailability: availability,
          completedAt: DateTime.utc(2026, 2, 1),
          accountId: 'account-a',
          accountDisplayName: 'Alpha',
          modelId: 'shared-model',
          sentModel: 'shared-model',
          reportedModel: 'shared-model',
          modelMatchState: StatisticsModelMatchState.matched,
          effort: 'high',
          completionTokens: output,
          ttftMillis: 100,
          decodeMillis: 0,
          totalResponseMillis: 100,
          tokensPerSecond: acp ? 50 : null,
        );
        await tester.pumpWidget(
          MaterialApp(
            locale: const Locale('en'),
            theme: pureStudioTheme(),
            localizationsDelegates: [
              AppLocalizations.delegate,
              ...GlobalMaterialLocalizations.delegates,
            ],
            supportedLocales: AppLocalizations.supportedLocales,
            home: Scaffold(
              body: SingleChildScrollView(
                child: SizedBox(
                  width: 320,
                  child: StatisticsCompactHistoryCard(sample: sample),
                ),
              ),
            ),
          ),
        );
        await tester.pump();
      }

      await pump(null, MetricAvailability.missingOutput);
      expect(find.text('Unknown'), findsNothing);
      expect(find.text('Output tokens'), findsNothing);
      expect(find.text('0'), findsNothing);
      expect(find.textContaining('Output usage unknown'), findsNothing);
      expect(
        find.byWidgetPredicate(
          (widget) =>
              widget is SelectableText &&
              widget.data?.contains('First complete tool input observed') ==
                  true,
        ),
        findsNothing,
      );
      expect(find.textContaining('compaction'), findsNothing);
      expect(find.textContaining('Thread: thread-observed'), findsNothing);
      expect(find.textContaining('Call: call-observed'), findsNothing);
      expect(
        find.byWidgetPredicate((widget) => widget is SelectableText),
        findsNothing,
      );
      expect(tester.takeException(), isNull);

      await pump(0, MetricAvailability.invalidUsage);
      expect(find.text('Unknown'), findsNothing);
      expect(find.text('Output tokens'), findsOneWidget);
      expect(find.text('0'), findsOneWidget);
      // 诊断事实不从输出值反推，也不在历史行内联展示。
      expect(
        find.textContaining('Inconsistent or overflowing usage'),
        findsNothing,
      );
      expect(find.textContaining('Reported output is 0'), findsNothing);
      expect(tester.takeException(), isNull);

      await pump(5, MetricAvailability.available, acp: true);
      expect(find.text('ACP text estimate'), findsOneWidget);
      expect(find.text('≈ 5'), findsOneWidget);
      final context = tester.element(find.byType(StatisticsCompactHistoryCard));
      final speed = AppLocalizations.of(context).statusThroughputValue('50');
      expect(find.text('≈ $speed'), findsOneWidget);
    },
  );

  testWidgets(
    'statistics groups by account model and filters effort separately',
    (tester) async {
      final repository = _FixtureStatisticsRepository(_snapshot());
      await _pumpStatistics(tester, repository);
      await tester.tap(
        find.byKey(
          ValueKey(
            'statistics-summary-expand:${_snapshot().summaries.single.filterKey}',
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(
        find.byKey(
          StudioDriverKeys.statisticsSummaryRow('account-a', 'shared-model'),
        ),
        findsOneWidget,
      );
      expect(
        find.byKey(
          StudioDriverKeys.statisticsSummaryEffortRow(
            'account-a',
            'shared-model',
            'high',
          ),
        ),
        findsOneWidget,
      );
      expect(
        find.byKey(
          StudioDriverKeys.statisticsSummaryEffortRow(
            'account-a',
            'shared-model',
            null,
          ),
        ),
        findsOneWidget,
      );
      await _selectStatisticsSection(tester, StatisticsSection.history);
      expect(find.byKey(StudioDriverKeys.statisticsFilter), findsOneWidget);
      expect(
        find.byKey(StudioDriverKeys.statisticsEffortFilter),
        findsOneWidget,
      );
      expect(
        find.byKey(StudioDriverKeys.statisticsMismatchOnly),
        findsOneWidget,
      );
      expect(repository.visibleDemands, 1);
    },
  );

  testWidgets('summary model label expands the effort breakdown ', (
    tester,
  ) async {
    final snapshot = _snapshot();
    final summary = snapshot.summaries.single;
    await _pumpStatistics(
      tester,
      _FixtureStatisticsRepository(snapshot),
      logicalSize: const Size(1320, 2400),
    );
    await tester.pumpAndSettle();
    Finder effortRow(String? effort) => find.byKey(
      StudioDriverKeys.statisticsSummaryEffortRow(
        'account-a',
        'shared-model',
        effort,
      ),
    );
    expect(effortRow('high'), findsNothing);

    await tester.tap(find.text('shared-model'));
    await tester.pumpAndSettle();
    expect(effortRow('high'), findsOneWidget, reason: '点击模型名称即可展开明细');

    await tester.tap(find.text('shared-model'));
    await tester.pumpAndSettle();
    expect(effortRow('high'), findsNothing, reason: '再次点击模型名称收起明细');

    final expand = find.byKey(
      ValueKey('statistics-summary-expand:${summary.filterKey}'),
    );
    final records = find.byKey(
      ValueKey('statistics-summary-history:${summary.filterKey}'),
    );
    expect(records, findsOneWidget);
    expect(
      find.descendant(of: expand, matching: records),
      findsNothing,
      reason: '查看记录是同一行的独立动作，不在展开热区内',
    );
    expect(tester.takeException(), isNull);
  });

  for (final wide in [false, true]) {
    testWidgets(
      'summary action opens only that account model history and clears filters '
      '(${wide ? 'wide' : 'compact'})',
      (tester) async {
        final base = _snapshot();
        final baseSummary = base.summaries.single;
        final accountB = StatisticsSummary(
          accountId: 'account-b',
          accountDisplayName: 'Beta',
          modelId: baseSummary.modelId,
          sampleCount: baseSummary.sampleCount,
          completionTokens: baseSummary.completionTokens,
          totalTtftMillis: baseSummary.totalTtftMillis,
          ttftSampleCount: baseSummary.ttftSampleCount,
          totalResponseMillis: baseSummary.totalResponseMillis,
          tokensPerSecond: baseSummary.tokensPerSecond,
          averageTtftMillis: baseSummary.averageTtftMillis,
          averageResponseMillis: baseSummary.averageResponseMillis,
          effortBreakdowns: baseSummary.effortBreakdowns,
        );
        final snapshot = StatisticsSnapshot(
          ownerEpoch: base.ownerEpoch,
          feedId: base.feedId,
          publicationRevision: base.publicationRevision,
          summariesRevision: base.summariesRevision,
          historyRevision: base.historyRevision,
          summaries: [...base.summaries, accountB],
          history: [
            ...base.history,
            _windowSample(4, base.history.first, accountId: 'account-b'),
          ],
          statisticsPending: false,
          statisticsGap: false,
          readFailed: false,
        );
        final repository = _FixtureStatisticsRepository(snapshot);
        await _pumpStatistics(
          tester,
          repository,
          logicalSize: Size(wide ? 1320 : 420, 1000),
        );
        await tester.pumpAndSettle();
        final container = ProviderScope.containerOf(
          tester.element(find.byType(StatisticsConnector)),
        );
        final vm = container.read(statisticsViewModelProvider.notifier);
        vm.selectModel('stale-model');
        vm.selectEffort('stale-effort');
        vm.selectServiceTier('stale-tier');
        vm.selectObservations((
          source: StatisticsSource.nativeApi,
          evidence: StatisticsEvidence.measured,
          account: 'account-b',
          agent: const AgentKey(
            sessionId: 'stale-session',
            agentId: 'stale-agent',
          ),
        ));
        vm.setMismatchesOnly(true);
        vm.selectSection(StatisticsSection.summaries);
        expect(repository.refreshCalls, 0);

        final action = find.byKey(
          wide
              ? ValueKey('statistics-summary-history:${baseSummary.filterKey}')
              : const ValueKey(
                  'statistics-summary-history-account-a-shared-model',
                ),
        );
        final summaryLabel = find.byKey(
          StudioDriverKeys.statisticsSummaryRow('account-a', 'shared-model'),
        );
        expect(action, findsOneWidget);
        if (wide) {
          final historyButton = tester.widget<IconButton>(action);
          expect(historyButton.onPressed, isNotNull);
          expect(historyButton.tooltip, 'Records');
          expect(
            find.descendant(of: summaryLabel, matching: find.text('Alpha')),
            findsOneWidget,
          );
          expect(
            find.descendant(of: summaryLabel, matching: find.text('account-a')),
            findsNothing,
          );
        } else {
          expect(
            find.descendant(of: summaryLabel, matching: find.text('2')),
            findsOneWidget,
          );
        }
        expect(tester.takeException(), isNull);
        await tester.ensureVisible(action);
        await tester.tap(action);
        await tester.pumpAndSettle();

        final state = container.read(statisticsViewModelProvider);
        expect(state.section, StatisticsSection.history);
        expect(state.modelFilter, baseSummary.filterKey);
        expect(state.effortFilter, isNull);
        expect(state.serviceTierFilter, isNull);
        expect(state.observationFilters, emptyObservationFilters);
        expect(state.mismatchesOnly, isFalse);
        expect(state.historyPageIndex, 0);
        expect(state.filteredHistory.map((sample) => sample.callId), [
          'call-1',
          'call-2',
        ]);
        expect(
          find.byKey(
            StudioDriverKeys.statisticsHistoryCall(
              snapshot.history.first.callKey,
            ),
          ),
          findsOneWidget,
        );
        expect(repository.refreshCalls, 0);
        expect(tester.takeException(), isNull);
      },
    );
  }

  testWidgets('narrow width keeps filters visible without overflow', (
    tester,
  ) async {
    final repository = _FixtureStatisticsRepository(_snapshot());
    await _pumpStatistics(
      tester,
      repository,
      logicalSize: const Size(420, 800),
    );

    expect(tester.takeException(), isNull);
    expect(
      find.byKey(
        StudioDriverKeys.statisticsSummaryRow('account-a', 'shared-model'),
      ),
      findsOneWidget,
    );
    expect(
      find.byKey(
        StudioDriverKeys.statisticsSummaryEffortRow(
          'account-a',
          'shared-model',
          'high',
        ),
      ),
      findsNothing,
    );
    await _selectStatisticsSection(tester, StatisticsSection.history);
    expect(find.byType(StatisticsSummarySection), findsNothing);
    expect(find.byKey(StudioDriverKeys.statisticsFilter), findsOneWidget);
    expect(find.byKey(StudioDriverKeys.statisticsEffortFilter), findsOneWidget);
    expect(find.byKey(StudioDriverKeys.statisticsMismatchOnly), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('connecting without a snapshot does not claim empty statistics', (
    tester,
  ) async {
    final repository = _FixtureStatisticsRepository(
      null,
      phase: StatisticsConnectionPhase.connecting,
    );
    await _pumpStatistics(tester, repository);

    final context = tester.element(find.byType(StatisticsConnector));
    final l10n = AppLocalizations.of(context);
    expect(find.text(l10n.settingsStatisticsSummaryEmpty), findsNothing);
    expect(find.text(l10n.settingsStatisticsEmpty), findsNothing);
    expect(repository.visibleDemands, 1);
  });

  testWidgets(
    'failed statistics keeps the established topic retry affordance',
    (tester) async {
      final repository = _FixtureStatisticsRepository(
        null,
        phase: StatisticsConnectionPhase.failed,
        failure: StatisticsFailure.local(
          category: StatisticsFailureCategory.connection,
          code: StudioFailureCode.unavailable,
          message: 'Statistics source is unavailable',
          retryable: true,
        ),
      );
      await _pumpStatistics(tester, repository);

      final retry = find.byKey(
        const ValueKey('settings-topic-retry-ModelPerformanceTopic'),
      );
      expect(retry, findsOneWidget);
      await tester.tap(retry);
      await tester.pump();
      expect(repository.refreshCalls, 1);
    },
  );

  testWidgets('effort filter narrows history without touching the model key', (
    tester,
  ) async {
    await _pumpStatistics(tester, _FixtureStatisticsRepository(_snapshot()));
    await _selectStatisticsSection(tester, StatisticsSection.history);

    await tester.tap(
      find.descendant(
        of: find.byKey(StudioDriverKeys.statisticsEffortFilter),
        matching: find.byType(TextField),
      ),
    );
    await tester.pumpAndSettle();
    await tester.tap(
      find.descendant(
        of: find.byType(MenuItemButton),
        matching: find.text('high'),
      ),
    );
    await tester.pumpAndSettle();

    expect(
      find.byKey(
        const ValueKey(
          'statistics-history-call:["thread-statistics","call-1"]',
        ),
      ),
      findsOneWidget,
    );
    expect(
      find.byWidgetPredicate(
        (widget) =>
            widget is StatisticsCompactHistoryCard ||
            widget is StatisticsWideHistoryRow,
      ),
      findsOneWidget,
    );
    expect(find.byKey(StudioDriverKeys.statisticsFilter), findsOneWidget);
    expect(find.byKey(StudioDriverKeys.statisticsMismatchOnly), findsOneWidget);
  });

  for (final count in [0, 1, 50, 51, 125]) {
    test('summary and history pagination covers $count entries exactly', () {
      final snapshot = _pagedSnapshot(summaryCount: count, historyCount: count);
      final repository = _FixtureStatisticsRepository(snapshot);
      final container = ProviderContainer(
        overrides: [statisticsRepositoryProvider.overrideWithValue(repository)],
      );
      addTearDown(container.dispose);
      final subscription = container.listen(
        statisticsViewModelProvider,
        (_, _) {},
      );
      addTearDown(subscription.close);
      final vm = container.read(statisticsViewModelProvider.notifier);

      expect(
        container.read(statisticsViewModelProvider).section,
        StatisticsSection.costs,
      );
      vm.selectSection(StatisticsSection.summaries);
      var state = container.read(statisticsViewModelProvider);
      expect(state.section, StatisticsSection.summaries);
      expect(state.itemCount, count);
      expect(state.pageCount, count == 0 ? 1 : (count + 49) ~/ 50);
      expect(state.firstItem, count == 0 ? 0 : 1);
      expect(state.lastItem, count < 50 ? count : 50);
      final summaryModelIds = <String>[];
      for (var page = 0; page < state.pageCount; page++) {
        vm.selectPage(page);
        state = container.read(statisticsViewModelProvider);
        summaryModelIds.addAll(
          state.pageSummaries.map((summary) => summary.modelId),
        );
      }
      expect(summaryModelIds, [
        for (var index = 0; index < count; index++) 'model-$index',
      ]);
      expect(summaryModelIds.toSet(), hasLength(count));

      vm.selectSection(StatisticsSection.history);
      state = container.read(statisticsViewModelProvider);
      expect(state.pageIndex, 0);
      expect(state.itemCount, count);
      final historyCallIds = <String>[];
      for (var page = 0; page < state.pageCount; page++) {
        vm.selectPage(page);
        state = container.read(statisticsViewModelProvider);
        historyCallIds.addAll(state.pageHistory.map((sample) => sample.callId));
      }
      expect(historyCallIds, [
        for (var index = 0; index < count; index++) 'window-call-$index',
      ]);
      expect(historyCallIds.toSet(), hasLength(count));

      if (count > 50) {
        vm.selectModel(snapshot.history.first.filterKey);
        expect(container.read(statisticsViewModelProvider).historyPageIndex, 0);
      }
    });
  }

  test('refresh retains valid filters and independently clamps both pages', () {
    final snapshot = _pagedSnapshot(summaryCount: 125, historyCount: 125);
    final repository = _FixtureStatisticsRepository(snapshot);
    final container = ProviderContainer(
      overrides: [statisticsRepositoryProvider.overrideWithValue(repository)],
    );
    addTearDown(container.dispose);
    final subscription = container.listen(
      statisticsViewModelProvider,
      (_, _) {},
    );
    addTearDown(subscription.close);
    final vm = container.read(statisticsViewModelProvider.notifier);

    vm.selectModel(snapshot.history.first.filterKey);
    vm.selectEffort(snapshot.history.first.effortKey);
    vm.selectSection(StatisticsSection.history);
    vm.selectPage(2);
    expect(container.read(statisticsViewModelProvider).historyPageIndex, 2);
    vm.selectSection(StatisticsSection.summaries);
    vm.selectPage(2);
    expect(container.read(statisticsViewModelProvider).summaryPageIndex, 2);

    vm.refresh();
    var state = container.read(statisticsViewModelProvider);
    expect(repository.refreshCalls, 1);
    expect(state.isRefreshing, isTrue);
    expect(state.pageSummaries, hasLength(25));
    expect(state.modelFilter, isNotNull);
    expect(state.effortFilter, snapshot.history.first.effortKey);
    expect(state.summaryPageIndex, 2);
    expect(state.historyPageIndex, 2);

    repository.publish(_pagedSnapshot(summaryCount: 51, historyCount: 51));
    state = container.read(statisticsViewModelProvider);
    expect(state.isRefreshing, isFalse);
    expect(state.modelFilter, isNotNull);
    expect(state.effortFilter, snapshot.history.first.effortKey);
    expect(state.summaryPageIndex, 1);
    expect(state.historyPageIndex, 1);
    expect(state.pageSummaries.map((item) => item.modelId), ['model-50']);
    expect(state.pageHistory.map((item) => item.callId), ['window-call-50']);
  });

  testWidgets(
    'connector refresh disables repeat action and retains visible page data',
    (tester) async {
      final repository = _FixtureStatisticsRepository(
        _pagedSnapshot(summaryCount: 51, historyCount: 1),
      );
      await _pumpStatistics(
        tester,
        repository,
        logicalSize: const Size(1200, 1000),
      );

      await tester.tap(find.byKey(StudioDriverKeys.statisticsNextPage));
      await tester.pump();
      expect(
        find.byKey(
          StudioDriverKeys.statisticsSummaryRow('account-a', 'model-50'),
        ),
        findsOneWidget,
      );

      await tester.tap(find.byKey(StudioDriverKeys.statisticsRefresh));
      await tester.pump();
      var refreshButton = tester.widget<FilledButton>(
        find.byKey(StudioDriverKeys.statisticsRefresh),
      );
      expect(refreshButton.onPressed, isNull);
      expect(repository.refreshCalls, 1);
      expect(
        find.byKey(
          StudioDriverKeys.statisticsSummaryRow('account-a', 'model-50'),
        ),
        findsOneWidget,
      );

      await tester.tap(find.byKey(StudioDriverKeys.statisticsRefresh));
      await tester.pump();
      refreshButton = tester.widget<FilledButton>(
        find.byKey(StudioDriverKeys.statisticsRefresh),
      );
      expect(refreshButton.onPressed, isNull);
      expect(repository.refreshCalls, 1);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('one changed row rebuilds only that row and keeps the page', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1200, 1600);
    addTearDown(tester.view.reset);
    final base = _pagedSnapshot(summaryCount: 1, historyCount: 120);
    final repository = _FixtureStatisticsRepository(base);
    await _pumpStatistics(
      tester,
      repository,
      section: StatisticsSection.history,
    );
    await tester.pumpAndSettle();
    final context = tester.element(find.byType(StatisticsConnector));
    final container = ProviderScope.containerOf(context);
    final before = container.read(statisticsViewModelProvider);

    Widget row(int index) => tester.widget(
      find.byKey(
        StudioDriverKeys.statisticsHistoryCall(base.history[index].callKey),
      ),
    );
    final filtersBefore = tester.widget(find.byType(StatisticsHistoryHeader));
    final untouched = [row(0), row(1), row(3)];
    final changed = row(2);

    repository.publish(_withChangedRow(base, 2));
    await tester.pumpAndSettle();

    // Unchanged rows keep the very instance the owner already built, so the
    // framework skips their rebuild; only the published row is rebuilt.
    expect(row(0), same(untouched[0]));
    expect(row(1), same(untouched[1]));
    expect(row(3), same(untouched[2]));
    expect(row(2), isNot(same(changed)));
    // The filter bar and the page window belong to other panels and stay put.
    expect(
      tester.widget(find.byType(StatisticsHistoryHeader)),
      same(filtersBefore),
    );
    final after = container.read(statisticsViewModelProvider);
    expect(after.status, same(before.status));
    expect(after.filters, same(before.filters));
    expect(after.pagination, same(before.pagination));
    expect(after.summaries, same(before.summaries));

    // The same window keeps its scroll position across another delivery.
    final controller = _statisticsScrollController(tester);
    controller.jumpTo(240);
    await tester.pumpAndSettle();
    final outer = tester
        .state<NestedScrollViewState>(find.byType(NestedScrollView))
        .outerController;
    final outerOffset = outer.offset;
    repository.publish(_withChangedRow(base, 5));
    await tester.pumpAndSettle();
    expect(controller.offset, 240);
    expect(outer.offset, outerOffset);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a changed model leaves the other model rows mounted', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1320, 1600);
    addTearDown(tester.view.reset);
    final base = _pagedSnapshot(summaryCount: 3, historyCount: 3);
    final repository = _FixtureStatisticsRepository(base);
    await _pumpStatistics(tester, repository);
    await tester.pumpAndSettle();
    final context = tester.element(find.byType(StatisticsConnector));
    final container = ProviderScope.containerOf(context);
    final before = container.read(statisticsViewModelProvider);

    Widget label(String model) => tester.widget(
      find.byKey(StudioDriverKeys.statisticsSummaryRow('account-a', model)),
    );
    final untouched = [label('model-0'), label('model-2')];
    final changed = label('model-1');

    repository.publish(_withChangedSummary(base, 'model-1'));
    await tester.pumpAndSettle();

    expect(label('model-0'), same(untouched[0]));
    expect(label('model-2'), same(untouched[1]));
    expect(label('model-1'), isNot(same(changed)));
    // History rows and the filter bar belong to another partition.
    final after = container.read(statisticsViewModelProvider);
    expect(after.history, same(before.history));
    expect(after.filters, same(before.filters));
    expect(tester.takeException(), isNull);
  });

  testWidgets('a newly visible TTFT column refreshes cached sibling rows', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1320, 1600);
    addTearDown(tester.view.reset);
    final base = _pagedSnapshot(
      summaryCount: 3,
      historyCount: 3,
      includeTtft: false,
    );
    final repository = _FixtureStatisticsRepository(base);
    await _pumpStatistics(tester, repository);
    await tester.pumpAndSettle();

    repository.publish(
      _withChangedSummary(base, 'model-1', ttftSampleCount: 1),
    );
    await tester.pumpAndSettle();

    final table = tester.widget<DataTable>(find.byType(DataTable).first);
    expect(
      table.rows.every((row) => row.cells.length == table.columns.length),
      isTrue,
    );
    expect(tester.takeException(), isNull);
  });

  for (final width in [900.0, 956.0, 1180.0]) {
    for (final textScale in [1.0, 1.5]) {
      testWidgets(
        'performance layout fits ${width.toInt()}px at ${textScale}x text scale',
        (tester) async {
          final base = _pagedSnapshot(
            summaryCount: 2,
            historyCount: 2,
            accountDisplayName: 'A long friendly account name · 用于检查缩放和列宽',
          );
          await _pumpStatistics(
            tester,
            _FixtureStatisticsRepository(base),
            logicalSize: Size(width, 1400),
            textScale: textScale,
          );
          await tester.pumpAndSettle();
          // The settings page has a 28px gutter on either side.
          final shouldBeCompact = width - 56 < 900 * textScale;
          expect(
            find.byType(DataTable),
            shouldBeCompact ? findsNothing : findsOneWidget,
          );
          if (!shouldBeCompact) {
            final table = tester.widget<DataTable>(
              find.byType(DataTable).first,
            );
            expect(
              table.rows.every(
                (row) => row.cells.length == table.columns.length,
              ),
              isTrue,
            );
            final bounds = tester.getRect(find.byType(DataTable));
            expect(bounds.width, lessThanOrEqualTo(width - 56));
            final l10n = AppLocalizations.of(
              tester.element(find.byType(DataTable)),
            );
            for (final title in [
              l10n.statisticsSpeed,
              l10n.statisticsAverageTtft,
              l10n.statisticsAverageResponse,
            ]) {
              final rect = tester.getRect(find.text(title));
              expect(rect.left, greaterThanOrEqualTo(bounds.left));
              expect(rect.right, lessThanOrEqualTo(bounds.right));
            }
          }
          expect(tester.takeException(), isNull);
        },
      );
    }
  }

  testWidgets('a publication keeps the expanded breakdown mounted', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(1320, 1600);
    addTearDown(tester.view.reset);
    final base = _pagedSnapshot(summaryCount: 3, historyCount: 3);
    final repository = _FixtureStatisticsRepository(base);
    await _pumpStatistics(tester, repository);
    await tester.pumpAndSettle();
    await tester.tap(
      find.byKey(
        ValueKey('statistics-summary-expand:${base.summaries.first.filterKey}'),
      ),
    );
    await tester.pumpAndSettle();
    final effortRow = find.byKey(
      StudioDriverKeys.statisticsSummaryEffortRow(
        'account-a',
        'model-0',
        'high',
      ),
    );
    expect(effortRow, findsOneWidget);

    repository.publish(_withChangedSummary(base, 'model-1'));
    await tester.pumpAndSettle();

    expect(effortRow, findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('the costs partition leases no feed and reads no history', (
    tester,
  ) async {
    final base = _pagedSnapshot(summaryCount: 2, historyCount: 40);
    final repository = _FixtureStatisticsRepository(base);
    final container = ProviderContainer(
      overrides: [
        statisticsRepositoryProvider.overrideWithValue(repository),
        accountDisplayNamesProvider.overrideWithValue(const {}),
        costLedgerProvider.overrideWith((ref, query) async {
          return (
            revision: BigInt.one,
            costs: CostSummary.empty,
            health: const StatisticsHealth(),
            groups: <CostLedgerGroup>[],
          );
        }),
      ],
    );
    addTearDown(container.dispose);
    await tester.pumpWidget(_connectorHost(container));
    await tester.pumpAndSettle();

    expect(repository.visibleDemands, 0);
    var state = container.read(statisticsViewModelProvider);
    expect(state.section, StatisticsSection.costs);
    expect(state.filteredHistory, isEmpty);
    expect(state.pageSummaries, isEmpty);
    expect(find.byType(StatisticsHistoryHeader), findsNothing);
    expect(find.byType(StatisticsSummarySection), findsNothing);

    // A publication while costs are shown still derives no performance
    // material, so the costs page never reads history.
    repository.publish(_withChangedRow(base, 0));
    await tester.pumpAndSettle();
    state = container.read(statisticsViewModelProvider);
    expect(state.filteredHistory, isEmpty);
    expect(state.pageSummaries, isEmpty);
    expect(repository.visibleDemands, 0);

    await _selectStatisticsSection(tester, StatisticsSection.history);
    expect(repository.visibleDemands, 1);
    expect(
      container.read(statisticsViewModelProvider).filteredHistory,
      hasLength(40),
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('paging and filtering reuse the open feed', (tester) async {
    final base = _pagedSnapshot(summaryCount: 120, historyCount: 120);
    final repository = _FixtureStatisticsRepository(base);
    await _pumpStatistics(
      tester,
      repository,
      section: StatisticsSection.history,
    );
    await tester.pumpAndSettle();
    final context = tester.element(find.byType(StatisticsConnector));
    final container = ProviderScope.containerOf(context);
    final vm = container.read(statisticsViewModelProvider.notifier);
    final demands = repository.visibleDemands;
    final observations = repository.observations;
    final refreshes = repository.refreshCalls;

    vm.selectModel(base.history.first.filterKey);
    vm.selectPage(1);
    await tester.pumpAndSettle();

    expect(container.read(statisticsViewModelProvider).historyPageIndex, 1);
    expect(repository.visibleDemands, demands);
    expect(repository.observations, observations);
    expect(repository.refreshCalls, refreshes);
    expect(tester.takeException(), isNull);
  });

  testWidgets('a verified generation row names its own unit and step count', (
    tester,
  ) async {
    final base = _snapshot().history.first;
    StatisticsSample generation({int? callCount}) => StatisticsSample(
      threadId: base.threadId,
      callId: 'generation-1',
      purpose: base.purpose,
      source: StatisticsSource.agYLog,
      evidence: StatisticsEvidence.measured,
      unit: ObservationUnit.acpGeneration,
      callCount: callCount,
      firstOutputSource: base.firstOutputSource,
      usageStatus: base.usageStatus,
      ttftAvailability: base.ttftAvailability,
      throughputAvailability: base.throughputAvailability,
      completedAt: base.completedAt,
      accountId: base.accountId,
      accountDisplayName: base.accountDisplayName,
      modelId: base.modelId,
      sentModel: base.sentModel,
      reportedModel: base.reportedModel,
      modelMatchState: base.modelMatchState,
      effort: base.effort,
      completionTokens: 10,
      ttftMillis: 1,
      decodeMillis: 1,
      totalResponseMillis: 2,
      tokensPerSecond: 5,
    );

    Future<void> pump(StatisticsSample sample) async {
      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('en'),
          theme: pureStudioTheme(),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: SingleChildScrollView(
              child: SizedBox(
                width: 1100,
                child: StatisticsWideHistoryRow(sample: sample),
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
    }

    await pump(generation());
    var context = tester.element(find.byType(StatisticsWideHistoryRow));
    expect(
      find.text(AppLocalizations.of(context).statisticsUnitAcpGeneration),
      findsOneWidget,
    );

    await pump(generation(callCount: 3));
    context = tester.element(find.byType(StatisticsWideHistoryRow));
    expect(
      find.text(
        AppLocalizations.of(context).statisticsUnitAcpGenerationCalls(3),
      ),
      findsOneWidget,
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'a row without sent evidence never shows a false model mismatch',
    (tester) async {
      final base = _snapshot().history.first;
      StatisticsSample row({
        String? accountDisplayName,
        String? modelId,
        String? sentModel,
        String? reportedModel,
        // 无发送证据但有报告模型的行由账本保持未知状态。
        StatisticsModelMatchState state =
            StatisticsModelMatchState.legacyUnknown,
      }) => StatisticsSample(
        threadId: base.threadId,
        callId: 'identity-call',
        purpose: base.purpose,
        source: StatisticsSource.agYLog,
        evidence: StatisticsEvidence.measured,
        unit: ObservationUnit.acpGeneration,
        firstOutputSource: base.firstOutputSource,
        usageStatus: base.usageStatus,
        ttftAvailability: base.ttftAvailability,
        throughputAvailability: base.throughputAvailability,
        completedAt: base.completedAt,
        accountId: base.accountId,
        accountDisplayName: accountDisplayName ?? base.accountDisplayName,
        modelId: modelId,
        sentModel: sentModel,
        reportedModel: reportedModel,
        modelMatchState: state,
        effort: base.effort,
        completionTokens: 10,
        ttftMillis: 1,
        decodeMillis: 1,
        totalResponseMillis: 2,
        tokensPerSecond: 5,
      );

      Future<void> pump(StatisticsSample sample) async {
        await tester.pumpWidget(
          MaterialApp(
            locale: const Locale('en'),
            theme: pureStudioTheme(),
            localizationsDelegates: [
              AppLocalizations.delegate,
              ...GlobalMaterialLocalizations.delegates,
            ],
            supportedLocales: AppLocalizations.supportedLocales,
            home: Scaffold(
              body: SingleChildScrollView(
                child: SizedBox(
                  width: 1100,
                  child: StatisticsWideHistoryRow(sample: sample),
                ),
              ),
            ),
          ),
        );
        await tester.pumpAndSettle();
      }

      // 无发送证据 + 报告与配置不同：仍展示报告值，但不得误标不匹配。
      await pump(
        row(modelId: 'configured-model', reportedModel: 'other-upstream'),
      );
      var context = tester.element(find.byType(StatisticsWideHistoryRow));
      var l10n = AppLocalizations.of(context);
      expect(
        find.textContaining(l10n.statisticsUpstreamReportedModel),
        findsOneWidget,
      );
      expect(find.text(l10n.statisticsModelMismatchBadge), findsNothing);
      final identityTooltip = tester.widget<Tooltip>(
        find.byType(Tooltip).first,
      );
      expect(identityTooltip.message, contains('configured-model'));
      expect(identityTooltip.message, isNot(contains(base.accountId)));
      expect(identityTooltip.message, isNot(contains('Unavailable')));

      // 无发送证据 + 报告与配置相同：不展示上游行，也无误报徽标。
      await pump(
        row(modelId: 'configured-model', reportedModel: 'configured-model'),
      );
      context = tester.element(find.byType(StatisticsWideHistoryRow));
      l10n = AppLocalizations.of(context);
      expect(
        find.textContaining(l10n.statisticsUpstreamReportedModel),
        findsNothing,
      );
      expect(find.text(l10n.statisticsModelMismatchBadge), findsNothing);
      expect(find.textContaining('↳'), findsNothing);

      // 空串发送模型与缺失等价：不推算发送模型映射行，也无误报徽标。
      await pump(
        row(
          modelId: 'configured-model',
          sentModel: '',
          reportedModel: 'configured-model',
        ),
      );
      context = tester.element(find.byType(StatisticsWideHistoryRow));
      l10n = AppLocalizations.of(context);
      expect(
        find.textContaining(l10n.statisticsUpstreamReportedModel),
        findsNothing,
      );
      expect(find.text(l10n.statisticsModelMismatchBadge), findsNothing);
      expect(find.textContaining('↳'), findsNothing);

      // 有发送证据且真实不匹配：真实诊断仍展示徽标与上游行，不因修复而弱化。
      await pump(
        row(
          modelId: 'configured-model',
          sentModel: 'sent-model',
          reportedModel: 'other-upstream',
          state: StatisticsModelMatchState.mismatched,
        ),
      );
      context = tester.element(find.byType(StatisticsWideHistoryRow));
      l10n = AppLocalizations.of(context);
      expect(
        find.textContaining(l10n.statisticsUpstreamReportedModel),
        findsOneWidget,
      );
      expect(find.text(l10n.statisticsModelMismatchBadge), findsOneWidget);
      expect(tester.takeException(), isNull);

      // A legacy sample without account or model facts has no invented
      // "not collected" values, ID fallback, or empty accessible tooltip.
      await pump(
        row(
          accountDisplayName: base.accountId,
          modelId: null,
          sentModel: null,
          reportedModel: null,
        ),
      );
      context = tester.element(find.byType(StatisticsWideHistoryRow));
      l10n = AppLocalizations.of(context);
      expect(find.text('Not collected'), findsNothing);
      expect(find.text('Unavailable'), findsNothing);
      expect(find.text(base.accountId), findsNothing);
      expect(find.byType(Tooltip), findsNothing);

      await pump(
        row(
          modelId: 'configured-model',
          state: StatisticsModelMatchState.unreported,
        ),
      );
      context = tester.element(find.byType(StatisticsWideHistoryRow));
      l10n = AppLocalizations.of(context);
      expect(find.text(l10n.statisticsModelUnreported), findsOneWidget);
      expect(find.text('Unavailable'), findsNothing);
    },
  );

  testWidgets(
    'wide performance table aligns numeric columns, indents breakdowns, fixes record axis, and trims full TTFT suffix',
    (tester) async {
      final base = _snapshot();
      final shortRow = base.summaries.single;
      final fullCoverage = StatisticsSummary(
        accountId: 'account-a',
        accountDisplayName: 'Alpha',
        modelId: 'gpt-4.1-mini-with-a-very-long-model-identifier',
        sampleCount: 46,
        completionTokens: 12000,
        totalTtftMillis: 46000,
        ttftSampleCount: 46,
        totalResponseMillis: 184000,
        tokensPerSecond: 92,
        averageTtftMillis: 1000,
        averageResponseMillis: 4000,
        effortBreakdowns: const [],
      );
      final partialCoverage = StatisticsSummary(
        accountId: 'account-b',
        accountDisplayName: 'Beta',
        modelId: 'm-short',
        sampleCount: 10,
        completionTokens: 4000,
        totalTtftMillis: 4800,
        ttftSampleCount: 4,
        totalResponseMillis: 25000,
        tokensPerSecond: 64,
        averageTtftMillis: 1200,
        averageResponseMillis: 2500,
        effortBreakdowns: shortRow.effortBreakdowns,
      );
      final snapshot = StatisticsSnapshot(
        ownerEpoch: base.ownerEpoch,
        feedId: base.feedId,
        publicationRevision: base.publicationRevision,
        summariesRevision: base.summariesRevision,
        historyRevision: base.historyRevision,
        summaries: [fullCoverage, partialCoverage],
        history: base.history,
        statisticsPending: false,
        statisticsGap: false,
        readFailed: false,
      );
      await _pumpStatistics(
        tester,
        _FixtureStatisticsRepository(snapshot),
        logicalSize: const Size(1320, 1400),
      );
      await tester.pumpAndSettle();
      final l10n = AppLocalizations.of(tester.element(find.byType(DataTable)));
      final speedLeft = tester.getTopLeft(find.text(l10n.statisticsSpeed)).dx;
      final ttftLeft = tester
          .getTopLeft(find.text(l10n.statisticsAverageTtft))
          .dx;
      final responseLeft = tester
          .getTopLeft(find.text(l10n.statisticsAverageResponse))
          .dx;
      final outputLeft = tester
          .getTopLeft(find.text(l10n.statisticsOutputTokens))
          .dx;
      final samplesLeft = tester
          .getTopLeft(find.text(l10n.statisticsSamples))
          .dx;
      expect(speedLeft, lessThan(ttftLeft));
      expect(ttftLeft, lessThan(responseLeft));
      expect(responseLeft, lessThan(outputLeft));
      expect(outputLeft, lessThan(samplesLeft));

      // Full coverage omits redundant "46 first-content samples"; partial keeps it.
      expect(find.text(l10n.statisticsTtftSampleCount(46)), findsNothing);
      expect(find.text(l10n.statisticsTtftSampleCount(4)), findsOneWidget);

      // Records icon column stays fixed regardless of model name length.
      final longRecords = tester.getRect(
        find.byKey(
          ValueKey('statistics-summary-history:${fullCoverage.filterKey}'),
        ),
      );
      final shortRecords = tester.getRect(
        find.byKey(
          ValueKey('statistics-summary-history:${partialCoverage.filterKey}'),
        ),
      );
      expect(longRecords.right, closeTo(shortRecords.right, 0.5));

      // Model names share the same vertical axis with or without expand arrow.
      final longModelLeft = tester
          .getTopLeft(find.text(fullCoverage.modelId))
          .dx;
      final shortModelLeft = tester
          .getTopLeft(find.text(partialCoverage.modelId))
          .dx;
      expect(longModelLeft, closeTo(shortModelLeft, 0.5));

      // Expand child row and verify >= 16px indentation right of model name.
      await tester.tap(
        find.byKey(
          ValueKey('statistics-summary-expand:${partialCoverage.filterKey}'),
        ),
      );
      await tester.pumpAndSettle();
      final childRow = find.byKey(
        StudioDriverKeys.statisticsSummaryEffortRow(
          partialCoverage.accountId,
          partialCoverage.modelId,
          'high',
        ),
      );
      final childLabelLeft = tester
          .getTopLeft(
            find.descendant(of: childRow, matching: find.text('high')),
          )
          .dx;
      expect(childLabelLeft - shortModelLeft, greaterThanOrEqualTo(16));

      // Numeric cells align right edges with their headers.
      final speedHeaderRight = tester
          .getTopRight(find.text(l10n.statisticsSpeed))
          .dx;
      final speedCellRight = tester
          .getTopRight(find.text('92 t/s', findRichText: true))
          .dx;
      expect(speedCellRight, closeTo(speedHeaderRight, 1.0));

      // First column header reads "Model / Account" and aligns with model names.
      final modelHeaderFinder = find.text(l10n.statisticsModel);
      expect(modelHeaderFinder, findsOneWidget);
      expect(
        tester.getTopLeft(modelHeaderFinder).dx,
        closeTo(longModelLeft, 0.5),
      );
      final modelText = tester.widget<Text>(find.text(fullCoverage.modelId));
      expect(modelText.style?.fontSize, greaterThanOrEqualTo(15));
      final accountText = tester.widget<Text>(find.text('Alpha'));
      expect(accountText.style?.fontSize, greaterThanOrEqualTo(12));

      // Level-1 selected tab uses solid primary/onPrimary contrast.
      final theme = Theme.of(
        tester.element(find.byType(SegmentedButton<StatisticsSection>)),
      );
      final segButton = tester.widget<SegmentedButton<StatisticsSection>>(
        find.byType(SegmentedButton<StatisticsSection>),
      );
      expect(
        segButton.style?.backgroundColor?.resolve({WidgetState.selected}),
        theme.colorScheme.primary,
      );
      expect(
        segButton.style?.foregroundColor?.resolve({WidgetState.selected}),
        theme.colorScheme.onPrimary,
      );
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'compact 420px performance and history cards place model above account and pair primary readings',
    (tester) async {
      final base = _snapshot();
      final summary = base.summaries.single;
      await _pumpStatistics(
        tester,
        _FixtureStatisticsRepository(base),
        logicalSize: const Size(420, 1000),
      );
      await tester.pumpAndSettle();

      final rowKey = StudioDriverKeys.statisticsSummaryRow(
        summary.accountId,
        summary.modelId,
      );
      final card = find.byKey(rowKey);
      final modelTop = tester
          .getTopLeft(
            find.descendant(of: card, matching: find.text(summary.modelId)),
          )
          .dy;
      final accountTop = tester
          .getTopLeft(find.descendant(of: card, matching: find.text('Alpha')))
          .dy;
      expect(modelTop, lessThan(accountTop));

      final l10n = AppLocalizations.of(tester.element(card));
      final speedTop = tester
          .getTopLeft(
            find.descendant(
              of: card,
              matching: find.text(l10n.statisticsSpeed),
            ),
          )
          .dy;
      final responseTop = tester
          .getTopLeft(
            find.descendant(
              of: card,
              matching: find.text(l10n.statisticsAverageResponse),
            ),
          )
          .dy;
      expect(speedTop, closeTo(responseTop, 0.5));
      // Even when the English throughput label wraps to multiple lines, both
      // primary value tops and secondary value tops stay horizontally aligned.
      final speedValueTop = tester
          .getTopLeft(
            find.descendant(
              of: card,
              matching: find.text('100 t/s', findRichText: true),
            ),
          )
          .dy;
      final responseValueTop = tester
          .getTopLeft(
            find.descendant(
              of: card,
              matching: find.text('1.3 s', findRichText: true),
            ),
          )
          .dy;
      expect(speedValueTop, closeTo(responseValueTop, 0.5));
      final ttftValueTop = tester
          .getTopLeft(find.descendant(of: card, matching: find.text('300 ms')))
          .dy;
      final outputValueTop = tester
          .getTopLeft(find.descendant(of: card, matching: find.text('200')))
          .dy;
      final samplesValueTop = tester
          .getTopLeft(find.descendant(of: card, matching: find.text('2')))
          .dy;
      expect(ttftValueTop, closeTo(outputValueTop, 0.5));
      expect(outputValueTop, closeTo(samplesValueTop, 0.5));

      final recordsRect = tester.getRect(
        find.byKey(
          ValueKey(
            'statistics-summary-history-${summary.accountId}-${summary.modelId}',
          ),
        ),
      );
      final cardRect = tester.getRect(card);
      expect(recordsRect.center.dx, greaterThan(cardRect.center.dx));

      // Expanding the compact breakdown shows all three aligned column headers.
      await tester.tap(
        find.byKey(ValueKey('statistics-summary-expand:${summary.filterKey}')),
      );
      await tester.pumpAndSettle();
      expect(
        find.descendant(
          of: card,
          matching: find.text(l10n.statisticsBreakdownEffortTier),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: card,
          matching: find.text(l10n.statisticsBreakdownThroughput),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(of: card, matching: find.text(l10n.statisticsSamples)),
        findsAtLeastNWidgets(2),
      );

      await _selectStatisticsSection(tester, StatisticsSection.history);
      final historyCard = find.byType(StatisticsCompactHistoryCard).first;
      final hModelTop = tester
          .getTopLeft(
            find.descendant(
              of: historyCard,
              matching: find.text(summary.modelId),
            ),
          )
          .dy;
      final hAccountTop = tester
          .getTopLeft(
            find.descendant(of: historyCard, matching: find.text('Alpha')),
          )
          .dy;
      expect(hModelTop, lessThan(hAccountTop));

      final hSpeedTop = tester
          .getTopLeft(
            find.descendant(
              of: historyCard,
              matching: find.text(l10n.statisticsSpeed),
            ),
          )
          .dy;
      final hResponseTop = tester
          .getTopLeft(
            find.descendant(
              of: historyCard,
              matching: find.text(l10n.statisticsTotalResponse),
            ),
          )
          .dy;
      expect(hSpeedTop, closeTo(hResponseTop, 0.5));
      final hSpeedValueTop = tester
          .getTopLeft(
            find.descendant(
              of: historyCard,
              matching: find.text('100 t/s', findRichText: true),
            ),
          )
          .dy;
      final hResponseValueTop = tester
          .getTopLeft(
            find.descendant(
              of: historyCard,
              matching: find.text('1.3 s', findRichText: true),
            ),
          )
          .dy;
      expect(hSpeedValueTop, closeTo(hResponseValueTop, 0.5));
      final hTtftValueTop = tester
          .getTopLeft(
            find.descendant(of: historyCard, matching: find.text('300 ms')),
          )
          .dy;
      final hDecodeValueTop = tester
          .getTopLeft(
            find.descendant(of: historyCard, matching: find.text('1.0 s')),
          )
          .dy;
      final hOutputValueTop = tester
          .getTopLeft(
            find.descendant(of: historyCard, matching: find.text('100')),
          )
          .dy;
      expect(hTtftValueTop, closeTo(hDecodeValueTop, 0.5));
      expect(hDecodeValueTop, closeTo(hOutputValueTop, 0.5));
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'default SettingsMetric allows wrapping and does not split arbitrary values',
    (tester) async {
      await tester.pumpWidget(
        MaterialApp(
          theme: pureStudioTheme(),
          home: const Scaffold(
            body: SizedBox(
              width: 120,
              child: SettingsMetric(
                'A long metric label that should wrap naturally',
                'Custom note value',
              ),
            ),
          ),
        ),
      );
      final labelText = tester.widget<Text>(
        find.text('A long metric label that should wrap naturally'),
      );
      final valueText = tester.widget<Text>(find.text('Custom note value'));
      expect(labelText.maxLines, isNull);
      expect(labelText.overflow, isNull);
      expect(valueText.maxLines, isNull);
      expect(valueText.overflow, isNull);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'intermediate width at 1.5x text scale handles zero, missing TTFT, long names, and mismatch safely',
    (tester) async {
      final base = _snapshot();
      final zeroSummary = StatisticsSummary(
        accountId: 'account-z',
        accountDisplayName: 'Zero account with a long descriptive label',
        modelId: 'very-long-zero-sample-model-identifier-for-wrap-check',
        sampleCount: 0,
        completionTokens: 0,
        totalTtftMillis: 0,
        ttftSampleCount: 0,
        totalResponseMillis: 0,
        tokensPerSecond: 0,
        averageTtftMillis: null,
        averageResponseMillis: 0,
        effortBreakdowns: const [],
      );
      final missingTtft = StatisticsSummary(
        accountId: 'account-m',
        accountDisplayName: 'Missing TTFT',
        modelId: 'missing-ttft-model',
        sampleCount: 3,
        completionTokens: 900,
        totalTtftMillis: 0,
        ttftSampleCount: 0,
        totalResponseMillis: 3000,
        tokensPerSecond: 45,
        averageTtftMillis: null,
        averageResponseMillis: 1000,
        effortBreakdowns: const [],
      );
      final snapshot = StatisticsSnapshot(
        ownerEpoch: base.ownerEpoch,
        feedId: base.feedId,
        publicationRevision: base.publicationRevision,
        summariesRevision: base.summariesRevision,
        historyRevision: base.historyRevision,
        summaries: [zeroSummary, missingTtft],
        history: base.history,
        statisticsPending: false,
        statisticsGap: false,
        readFailed: false,
      );
      await _pumpStatistics(
        tester,
        _FixtureStatisticsRepository(snapshot),
        logicalSize: const Size(760, 1200),
        textScale: 1.5,
      );
      await tester.pumpAndSettle();
      expect(find.text(zeroSummary.modelId), findsOneWidget);
      expect(find.text(missingTtft.modelId), findsOneWidget);
      expect(find.text('0'), findsAtLeastNWidgets(1));
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'expanded wide table child row fill follows light/dark theme switches',
    (tester) async {
      tester.view.devicePixelRatio = 1.0;
      tester.view.physicalSize = const Size(1180, 900);
      addTearDown(tester.view.reset);

      final summary = _snapshot().summaries.single;
      final summaries = [summary];
      final lightTheme = pureStudioTheme();
      final darkTheme = ThemeData(
        useMaterial3: true,
        colorScheme: ColorScheme.fromSeed(
          seedColor: lightTheme.colorScheme.primary,
          brightness: Brightness.dark,
        ),
      );

      Widget host(ThemeData theme) => MaterialApp(
        locale: const Locale('en'),
        theme: theme,
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: StatisticsSummarySection(
            compact: false,
            summaries: summaries,
            showEmptyState: false,
          ),
        ),
      );

      await tester.pumpWidget(host(lightTheme));
      await tester.pumpAndSettle();

      await tester.tap(
        find.byKey(ValueKey('statistics-summary-expand:${summary.filterKey}')),
      );
      await tester.pumpAndSettle();

      final childKey = StudioDriverKeys.statisticsSummaryEffortRow(
        summary.accountId,
        summary.modelId,
        'high',
      );
      expect(find.byKey(childKey), findsOneWidget);
      final lightFill = tester
          .widget<DataTable>(find.byType(DataTable))
          .rows[1]
          .color
          ?.resolve(const {});
      expect(lightFill, statisticsSubtleSurface(lightTheme.colorScheme));

      // Keep same summary identity, expansion state, and window width while toggling theme.
      await tester.pumpWidget(host(darkTheme));
      await tester.pumpAndSettle();

      expect(find.byKey(childKey), findsOneWidget);
      final darkFill = tester
          .widget<DataTable>(find.byType(DataTable))
          .rows[1]
          .color
          ?.resolve(const {});
      expect(darkFill, statisticsSubtleSurface(darkTheme.colorScheme));
      expect(darkFill, isNot(equals(lightFill)));

      await tester.pumpWidget(host(lightTheme));
      await tester.pumpAndSettle();

      expect(find.byKey(childKey), findsOneWidget);
      final restoredFill = tester
          .widget<DataTable>(find.byType(DataTable))
          .rows[1]
          .color
          ?.resolve(const {});
      expect(restoredFill, statisticsSubtleSurface(lightTheme.colorScheme));
      expect(tester.takeException(), isNull);
    },
  );
}

/// One delivery that changes exactly one row and keeps every other row object.
StatisticsSnapshot _withChangedRow(StatisticsSnapshot base, int index) {
  final history = [...base.history];
  history[index] = StatisticsSample.fromJson({
    ...history[index].toJson(),
    'completionTokens': 4242,
  });
  return StatisticsSnapshot(
    ownerEpoch: base.ownerEpoch,
    feedId: base.feedId,
    publicationRevision: base.publicationRevision + 1,
    summariesRevision: base.summariesRevision,
    historyRevision: base.historyRevision + 1,
    summaries: base.summaries,
    history: history,
    statisticsPending: false,
    statisticsGap: false,
    readFailed: false,
  );
}

/// One delivery that changes exactly one aggregate and keeps the other objects.
StatisticsSnapshot _withChangedSummary(
  StatisticsSnapshot base,
  String modelId, {
  int? ttftSampleCount,
}) {
  return StatisticsSnapshot(
    ownerEpoch: base.ownerEpoch,
    feedId: base.feedId,
    publicationRevision: base.publicationRevision + 1,
    summariesRevision: base.summariesRevision + 1,
    historyRevision: base.historyRevision,
    summaries: [
      for (final summary in base.summaries)
        if (summary.modelId == modelId)
          StatisticsSummary(
            accountId: summary.accountId,
            accountDisplayName: summary.accountDisplayName,
            modelId: summary.modelId,
            sampleCount: summary.sampleCount + 5,
            completionTokens: summary.completionTokens,
            totalTtftMillis: ttftSampleCount == null
                ? summary.totalTtftMillis
                : 300,
            ttftSampleCount: ttftSampleCount ?? summary.ttftSampleCount,
            totalResponseMillis: summary.totalResponseMillis,
            tokensPerSecond: summary.tokensPerSecond,
            averageTtftMillis: ttftSampleCount == null
                ? summary.averageTtftMillis
                : 300,
            averageResponseMillis: summary.averageResponseMillis,
            effortBreakdowns: summary.effortBreakdowns,
          )
        else
          summary,
    ],
    history: base.history,
    statisticsPending: false,
    statisticsGap: false,
    readFailed: false,
  );
}

Future<void> _selectStatisticsSection(
  WidgetTester tester,
  StatisticsSection section,
) async {
  final context = tester.element(find.byType(StatisticsConnector));
  final l10n = AppLocalizations.of(context);
  final label = switch (section) {
    StatisticsSection.costs => l10n.statisticsTabCosts,
    StatisticsSection.summaries => l10n.statisticsTabPerformance,
    StatisticsSection.history => l10n.statisticsTabHistory,
  };
  final action = find.descendant(
    of: find.byType(StatisticsToolbarView, skipOffstage: false),
    matching: find.text(label, skipOffstage: false),
    skipOffstage: false,
  );
  await tester.ensureVisible(action);
  await tester.pumpAndSettle();
  await tester.tap(action);
  await tester.pumpAndSettle();
}

StatisticsSnapshot _pagedSnapshot({
  required int summaryCount,
  required int historyCount,
  bool includeTtft = true,
  String? accountDisplayName,
}) {
  final base = _snapshot();
  final baseSummary = base.summaries.single;
  return StatisticsSnapshot(
    ownerEpoch: 'owner-paged',
    feedId: 'feed-paged',
    publicationRevision: 1,
    summariesRevision: 1,
    historyRevision: 1,
    summaries: [
      for (var index = 0; index < summaryCount; index++)
        StatisticsSummary(
          accountId: baseSummary.accountId,
          accountDisplayName:
              accountDisplayName ?? baseSummary.accountDisplayName,
          modelId: 'model-$index',
          sampleCount: baseSummary.sampleCount,
          completionTokens: baseSummary.completionTokens,
          totalTtftMillis: includeTtft ? baseSummary.totalTtftMillis : 0,
          ttftSampleCount: includeTtft ? baseSummary.ttftSampleCount : 0,
          totalResponseMillis: baseSummary.totalResponseMillis,
          tokensPerSecond: baseSummary.tokensPerSecond,
          averageTtftMillis: includeTtft ? baseSummary.averageTtftMillis : null,
          averageResponseMillis: baseSummary.averageResponseMillis,
          effortBreakdowns: baseSummary.effortBreakdowns,
        ),
    ],
    history: [
      for (var index = 0; index < historyCount; index++)
        _windowSample(index, base.history.first),
    ],
    statisticsPending: false,
    statisticsGap: false,
    readFailed: false,
  );
}

ScrollController _statisticsScrollController(WidgetTester tester) {
  final finder = find.byKey(StudioDriverKeys.statisticsHistory);
  final body = tester.widget<CustomScrollView>(finder);
  return body.controller ?? PrimaryScrollController.of(tester.element(finder));
}

Future<void> _selectStatisticsFilter(
  WidgetTester tester,
  Key key,
  String label,
) async {
  final field = find.descendant(
    of: find.byKey(key, skipOffstage: false),
    matching: find.byType(TextField, skipOffstage: false),
    skipOffstage: false,
  );
  await tester.ensureVisible(field);
  await tester.pumpAndSettle();
  await tester.tap(field);
  await tester.pumpAndSettle();
  await tester.tap(
    find.descendant(
      of: find.byType(MenuItemButton),
      matching: find.text(label),
    ),
  );
  await tester.pumpAndSettle();
}

StatisticsSnapshot _serviceTierSnapshot() {
  const tiers = [
    null,
    'standard',
    'tier:priority',
    'tier:ultrafast',
    'notApplicable',
    'tier:experimental',
  ];
  final source = _snapshot().history.first;
  return StatisticsSnapshot(
    ownerEpoch: 'owner-tiers',
    feedId: 'feed-tiers',
    publicationRevision: 1,
    summariesRevision: 1,
    historyRevision: 1,
    summaries: [
      StatisticsSummary(
        accountId: 'account-a',
        accountDisplayName: 'Alpha',
        modelId: 'shared-model',
        sampleCount: 7,
        completionTokens: 700,
        totalTtftMillis: 2100,
        ttftSampleCount: 7,
        totalResponseMillis: 9100,
        tokensPerSecond: 100,
        averageTtftMillis: 300,
        averageResponseMillis: 1300,
        effortBreakdowns: [
          for (var index = 0; index < 7; index++)
            StatisticsEffortSummary(
              effort: index == 6 ? 'low' : 'high',
              requestedServiceTier: index == 6 ? 'tier:priority' : tiers[index],
              sampleCount: 1,
              completionTokens: 100,
              totalTtftMillis: 300,
              ttftSampleCount: 1,
              totalResponseMillis: 1300,
              tokensPerSecond: 100,
              averageTtftMillis: 300,
              averageResponseMillis: 1300,
            ),
        ],
      ),
    ],
    history: [
      for (var index = 0; index < tiers.length; index++)
        _windowSample(index, source, requestedServiceTier: tiers[index]),
      _windowSample(
        6,
        source,
        requestedServiceTier: 'tier:priority',
        effort: 'low',
      ),
      _windowSample(
        7,
        source,
        requestedServiceTier: 'tier:priority',
        accountId: 'account-b',
        mismatched: true,
      ),
    ],
    statisticsPending: false,
    statisticsGap: false,
    readFailed: false,
  );
}

StatisticsSample _windowSample(
  int index,
  StatisticsSample source, {
  FirstOutputSource? firstOutputSource,
  String? requestedServiceTier,
  String? effort,
  String? accountId,
  bool mismatched = false,
}) => StatisticsSample(
  threadId: source.threadId,
  callId: 'window-call-$index',
  purpose: source.purpose,
  source: source.source,
  evidence: source.evidence,
  unit: source.unit,
  callCount: source.callCount,
  firstOutputSource: firstOutputSource ?? source.firstOutputSource,
  usageStatus: source.usageStatus,
  ttftAvailability: source.ttftAvailability,
  throughputAvailability: source.throughputAvailability,
  completedAt: source.completedAt,
  accountId: accountId ?? source.accountId,
  accountDisplayName: source.accountDisplayName,
  modelId: source.modelId,
  sentModel: source.sentModel,
  reportedModel: mismatched ? 'other-upstream-model' : source.reportedModel,
  modelMatchState: mismatched
      ? StatisticsModelMatchState.mismatched
      : source.modelMatchState,
  effort: effort ?? source.effort,
  requestedServiceTier: requestedServiceTier ?? source.requestedServiceTier,
  completionTokens: source.completionTokens,
  ttftMillis: source.ttftMillis,
  decodeMillis: source.decodeMillis,
  totalResponseMillis: source.totalResponseMillis,
  tokensPerSecond: source.tokensPerSecond,
);

Future<void> _pumpStatistics(
  WidgetTester tester,
  _FixtureStatisticsRepository repository, {
  Size? logicalSize,
  Locale locale = const Locale('en'),
  StatisticsSection section = StatisticsSection.summaries,
  double textScale = 1.0,
}) async {
  if (logicalSize != null) {
    tester.view.devicePixelRatio = 1.0;
    tester.view.physicalSize = logicalSize;
    addTearDown(tester.view.reset);
  }
  final container = ProviderContainer(
    overrides: [
      statisticsRepositoryProvider.overrideWithValue(repository),
      accountDisplayNamesProvider.overrideWithValue(const {}),
    ],
  );
  addTearDown(container.dispose);
  final subscription = container.listen(statisticsViewModelProvider, (_, _) {});
  addTearDown(subscription.close);
  container.read(statisticsViewModelProvider.notifier).selectSection(section);

  await tester.pumpWidget(
    UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        locale: locale,
        theme: pureStudioTheme(),
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        home: Builder(
          builder: (context) => MediaQuery(
            data: MediaQuery.of(context)
                .copyWith(textScaler: TextScaler.linear(textScale)),
            child: const Scaffold(body: StatisticsConnector(visible: true)),
          ),
        ),
      ),
    ),
  );
  await tester.pump();
}

StatisticsSnapshot _snapshot() {
  final now = DateTime.utc(2026, 2, 1);
  final summary = StatisticsSummary(
    accountId: 'account-a',
    accountDisplayName: 'Alpha',
    modelId: 'shared-model',
    sampleCount: 2,
    completionTokens: 200,
    totalTtftMillis: 600,
    ttftSampleCount: 2,
    totalResponseMillis: 2600,
    tokensPerSecond: 100,
    averageTtftMillis: 300,
    averageResponseMillis: 1300,
    effortBreakdowns: const [
      StatisticsEffortSummary(
        effort: 'high',
        sampleCount: 1,
        completionTokens: 100,
        totalTtftMillis: 300,
        ttftSampleCount: 1,
        totalResponseMillis: 1300,
        tokensPerSecond: 100,
        averageTtftMillis: 300,
        averageResponseMillis: 1300,
      ),
      StatisticsEffortSummary(
        effort: null,
        sampleCount: 1,
        completionTokens: 100,
        totalTtftMillis: 300,
        ttftSampleCount: 1,
        totalResponseMillis: 1300,
        tokensPerSecond: 100,
        averageTtftMillis: 300,
        averageResponseMillis: 1300,
      ),
    ],
  );
  return StatisticsSnapshot(
    ownerEpoch: 'owner-test',
    feedId: 'feed-test',
    publicationRevision: 1,
    summariesRevision: 1,
    historyRevision: 1,
    summaries: [summary],
    history: [
      StatisticsSample(
        threadId: 'thread-statistics',
        callId: 'call-1',
        purpose: 'primary',
        source: StatisticsSource.nativeApi,
        evidence: StatisticsEvidence.measured,
        unit: ObservationUnit.apiAttempt,
        firstOutputSource: FirstOutputSource.incremental,
        usageStatus: UsageReportStatus.reported,
        ttftAvailability: MetricAvailability.available,
        throughputAvailability: MetricAvailability.available,
        completedAt: now,
        accountId: 'account-a',
        accountDisplayName: 'Alpha',
        modelId: 'shared-model',
        sentModel: 'shared-model',
        reportedModel: 'shared-model',
        modelMatchState: StatisticsModelMatchState.matched,
        effort: 'high',
        usage: const UsageCounters(
          inputTokens: 0,
          outputTokens: 42,
          cacheReadTokens: 11,
          cacheWriteTokens: null,
          reasoningTokens: 7,
          totalTokens: null,
        ),
        completionTokens: 100,
        ttftMillis: 300,
        decodeMillis: 1000,
        totalResponseMillis: 1300,
        tokensPerSecond: 100,
      ),
      StatisticsSample(
        threadId: 'thread-statistics',
        callId: 'call-2',
        purpose: 'primary',
        source: StatisticsSource.nativeApi,
        evidence: StatisticsEvidence.measured,
        unit: ObservationUnit.apiAttempt,
        firstOutputSource: FirstOutputSource.incremental,
        usageStatus: UsageReportStatus.reported,
        ttftAvailability: MetricAvailability.available,
        throughputAvailability: MetricAvailability.available,
        completedAt: now.subtract(const Duration(minutes: 1)),
        accountId: 'account-a',
        accountDisplayName: 'Alpha',
        modelId: 'shared-model',
        sentModel: 'shared-model',
        reportedModel: 'shared-model',
        modelMatchState: StatisticsModelMatchState.matched,
        effort: null,
        completionTokens: 100,
        ttftMillis: 300,
        decodeMillis: 1000,
        totalResponseMillis: 1300,
        tokensPerSecond: 100,
      ),
      // 缺失配置模型的旧记录只用发送别名显示，不得合并进配置模型汇总。
      StatisticsSample(
        threadId: 'thread-statistics',
        callId: 'call-3',
        purpose: null,
        firstOutputSource: FirstOutputSource.legacyUnknown,
        usageStatus: UsageReportStatus.legacyUnknown,
        ttftAvailability: MetricAvailability.legacyUnknown,
        throughputAvailability: MetricAvailability.legacyUnknown,
        completedAt: now.subtract(const Duration(minutes: 2)),
        accountId: 'account-a',
        accountDisplayName: 'Alpha',
        modelId: null,
        sentModel: 'legacy-alias',
        reportedModel: null,
        modelMatchState: StatisticsModelMatchState.legacyUnknown,
        effort: null,
        completionTokens: 10,
        ttftMillis: null,
        decodeMillis: null,
        totalResponseMillis: null,
        tokensPerSecond: null,
      ),
    ],
    statisticsPending: false,
    statisticsGap: false,
    readFailed: false,
  );
}

final class _FixtureStatisticsRepository implements StatisticsRepository {
  _FixtureStatisticsRepository(
    StatisticsSnapshot? snapshot, {
    StatisticsConnectionPhase phase = StatisticsConnectionPhase.ready,
    StatisticsFailure? failure,
  }) : _state = StatisticsRepositoryState(
         snapshot: snapshot,
         connection: StatisticsConnectionState(phase: phase, failure: failure),
       );

  StatisticsRepositoryState _state;
  final _listeners = <void Function(StatisticsRepositoryState)>{};
  int visibleDemands = 0;
  int refreshCalls = 0;
  int observations = 0;

  @override
  StatisticsRepositoryState get state => _state;

  @override
  StatisticsObservation observe(
    void Function(StatisticsRepositoryState state) listener,
  ) {
    observations++;
    _listeners.add(listener);
    return _FixtureObservation(_state, () => _listeners.remove(listener));
  }

  void publish(StatisticsSnapshot snapshot) {
    _state = StatisticsRepositoryState(
      snapshot: snapshot,
      connection: const StatisticsConnectionState(
        phase: StatisticsConnectionPhase.ready,
      ),
    );
    for (final listener in _listeners.toList()) {
      listener(_state);
    }
  }

  void fail() {
    _state = StatisticsRepositoryState(
      snapshot: _state.snapshot,
      connection: StatisticsConnectionState(
        phase: StatisticsConnectionPhase.failed,
        failure: StatisticsFailure.local(
          category: StatisticsFailureCategory.connection,
          code: StudioFailureCode.unavailable,
          message: 'Fixture read failed; retaining last complete material',
          retryable: true,
        ),
      ),
    );
    for (final listener in _listeners.toList()) {
      listener(_state);
    }
  }

  @override
  StatisticsVisibilityLease acquireVisibleDemand() {
    visibleDemands++;
    return _FixtureVisibilityLease(() => visibleDemands--);
  }

  @override
  Future<CloseReport> close({ClientCloseBudget? budget}) async => CloseReport();

  @override
  Future<CloseReport> retryCleanup({ClientCloseBudget? budget}) async =>
      CloseReport();

  @override
  void refresh() {
    refreshCalls++;
    _state = StatisticsRepositoryState(
      snapshot: _state.snapshot,
      connection: const StatisticsConnectionState(
        phase: StatisticsConnectionPhase.reconnecting,
      ),
    );
    for (final listener in _listeners.toList()) {
      listener(_state);
    }
  }
}

final class _FixtureObservation implements StatisticsObservation {
  const _FixtureObservation(this.initialState, this._onCancel);

  final void Function() _onCancel;

  @override
  final StatisticsRepositoryState initialState;

  @override
  void cancel() => _onCancel();
}

final class _FixtureVisibilityLease implements StatisticsVisibilityLease {
  _FixtureVisibilityLease(this._onRelease);

  final void Function() _onRelease;
  bool _released = false;

  @override
  bool get isReleased => _released;

  @override
  void release() {
    if (_released) return;
    _released = true;
    _onRelease();
  }
}

Widget _connectorHost(ProviderContainer container, {bool visible = true}) =>
    UncontrolledProviderScope(
      container: container,
      child: MaterialApp(
        locale: const Locale('en'),
        theme: pureStudioTheme(),
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(body: StatisticsConnector(visible: visible)),
      ),
    );
