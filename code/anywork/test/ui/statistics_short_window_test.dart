import 'package:anywork/src/features/settings/statistics/state/statistics_view_state.dart';
import 'package:anywork/src/features/settings/statistics/views/statistics_view.dart';
import 'package:anywork/src/features/settings/statistics/widgets/statistics_history_widgets.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_previews/src/features/settings/statistics/previews/statistics_previews.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

void main() {
  testWidgets('changing language updates filter text without losing the page', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(420, 520);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(statisticsHistoryShortEnPreview());
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(StudioDriverKeys.statisticsNextPage));
    await tester.pumpAndSettle();
    _expectPageStart(tester);

    await tester.pumpWidget(statisticsHistoryShortZhPreview());
    await tester.pumpAndSettle();
    final view = find.byType(StatisticsView);
    expect(tester.widget<StatisticsView>(view).state.pagination.pageIndex, 1);
    final labels = AppLocalizations.of(tester.element(view));
    expect(labels.localeName, startsWith('zh'));
    for (final entry in {
      StudioDriverKeys.statisticsFilter: labels.settingsStatisticsAllModels,
      StudioDriverKeys.statisticsEffortFilter: labels.statisticsAllEfforts,
      StudioDriverKeys.statisticsServiceTierFilter:
          labels.statisticsAllServiceTiers,
    }.entries) {
      final field = tester.widget<EditableText>(
        find.descendant(
          of: find.byKey(entry.key),
          matching: find.byType(EditableText),
        ),
      );
      expect(field.controller.text, entry.value);
    }
  });

  testWidgets('body drags collapse the heading in history and costs', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(420, 520);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(
      statisticsPaginationPreview(locale: const Locale('en')),
    );
    await tester.pumpAndSettle();
    final refresh = find.byKey(
      StudioDriverKeys.statisticsRefresh,
      skipOffstage: false,
    );
    final body = find.byKey(StudioDriverKeys.statisticsHistory);
    final initialHeadingTop = tester.getTopLeft(refresh).dy;
    final sections = find.byType(StatisticsToolbarView, skipOffstage: false);
    final labels = AppLocalizations.of(tester.element(sections));
    final costs = find.descendant(
      of: sections,
      matching: find.text(labels.statisticsTabCosts, skipOffstage: false),
      skipOffstage: false,
    );
    final history = find.descendant(
      of: sections,
      matching: find.text(labels.statisticsTabHistory, skipOffstage: false),
      skipOffstage: false,
    );
    // At ordinary text size the English tabs should fit one horizontal group.
    final performance = find.descendant(
      of: sections,
      matching: find.text(labels.statisticsTabPerformance, skipOffstage: false),
      skipOffstage: false,
    );
    expect(tester.getCenter(costs).dy, tester.getCenter(history).dy);
    expect(tester.getCenter(costs).dy, tester.getCenter(performance).dy);

    final viewport = find.byType(NestedScrollView);
    // First expose a strip of body beneath the tall history filters, then
    // drag that strip: an independent body controller would leave the heading
    // at its previous position instead of consuming the remaining outer range.
    await tester.drag(viewport, const Offset(0, -200));
    await tester.pumpAndSettle();
    final partiallyCollapsedTop = tester.getTopLeft(refresh).dy;
    await tester.dragFrom(
      tester.getRect(body).intersect(tester.getRect(viewport)).center,
      const Offset(0, -150),
    );
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(refresh).dy, lessThan(partiallyCollapsedTop));
    // A wrapped card's geometric centre can land between its metrics.
    // Drag visible content and verify that the records actually scroll.
    final cards = find.byType(StatisticsCompactHistoryCard);
    final visibleText = find
        .descendant(of: cards, matching: find.byType(Text))
        .hitTestable();
    expect(visibleText, findsWidgets);
    final card = find.ancestor(of: visibleText.first, matching: cards);
    final sample = tester.widget<StatisticsCompactHistoryCard>(card).sample;
    expect(
      find.descendant(of: card, matching: find.text(sample.accountDisplayName)),
      findsOneWidget,
    );
    final inner = tester.state<NestedScrollViewState>(viewport).innerController;
    final before = inner.offset;
    await tester.drag(visibleText.first, const Offset(0, -180));
    await tester.pumpAndSettle();
    expect(inner.offset, greaterThan(before));
    final next = find.byKey(StudioDriverKeys.statisticsNextPage);
    await _revealAndTap(tester, next);
    expect(
      tester
          .widget<StatisticsView>(find.byType(StatisticsView))
          .state
          .pagination
          .pageIndex,
      1,
    );
    expect(tester.getTopLeft(refresh).dy, closeTo(initialHeadingTop, 1));
    _expectPageStart(tester);

    await _revealAndTap(tester, costs);
    _expectPageStart(tester);
    expect(tester.getTopLeft(refresh).dy, closeTo(initialHeadingTop, 1));
    await tester.dragFrom(
      tester.getRect(body).intersect(tester.getRect(viewport)).center,
      const Offset(0, -300),
    );
    await tester.pumpAndSettle();
    expect(tester.getTopLeft(refresh).dy, lessThan(initialHeadingTop));
    await _revealAndTap(tester, history);
    _expectPageStart(tester);
    expect(
      tester.widget<StatisticsView>(find.byType(StatisticsView)).state.section,
      StatisticsSection.history,
    );
    expect(tester.getTopLeft(refresh).dy, closeTo(initialHeadingTop, 1));
    expect(tester.takeException(), isNull);
  });

  for (final locale in ['zh', 'en']) {
    testWidgets(
      'history filters and final page remain operable in a short $locale window',
      (tester) async {
        tester.view.devicePixelRatio = 1;
        tester.view.physicalSize = const Size(420, 520);
        addTearDown(tester.view.reset);
        await tester.pumpWidget(
          locale == 'zh'
              ? statisticsHistoryShortZhPreview()
              : statisticsHistoryShortEnPreview(),
        );
        await tester.pumpAndSettle();

        StatisticsView view() =>
            tester.widget<StatisticsView>(find.byType(StatisticsView));
        expect(view().state.section, StatisticsSection.history);
        final lastPage = view().state.pagination.pageCount - 1;
        expect(lastPage, greaterThan(0));
        final next = find.byKey(StudioDriverKeys.statisticsNextPage);
        for (var page = 1; page <= lastPage; page++) {
          await _revealAndTap(tester, next);
          expect(view().state.pagination.pageIndex, page);
          _expectPageStart(tester);
          expect(tester.takeException(), isNull);
        }
        expect(tester.widget<IconButton>(next).onPressed, isNull);
        expect(
          view().state.pagination.lastItem,
          view().state.pagination.itemCount,
        );

        final mismatch = find.byKey(StudioDriverKeys.statisticsMismatchOnly);
        await _revealAndTap(tester, mismatch);
        expect(view().state.mismatchesOnly, isTrue);
        expect(view().state.pagination.pageIndex, 0);

        tester.view.physicalSize = const Size(900, 560);
        await tester.pumpAndSettle();
        expect(view().state.mismatchesOnly, isTrue);
        tester.view.physicalSize = const Size(380, 520);
        await tester.pumpAndSettle();
        expect(view().state.mismatchesOnly, isTrue);
        await _revealAndTap(tester, mismatch);
        expect(view().state.mismatchesOnly, isFalse);
        expect(tester.takeException(), isNull);
      },
    );
  }
}

Future<void> _revealAndTap(WidgetTester tester, Finder control) async {
  await tester.ensureVisible(control);
  await tester.pumpAndSettle();
  expect(control.hitTestable(), findsOneWidget);
  await tester.tap(control);
  await tester.pumpAndSettle();
}

void _expectPageStart(WidgetTester tester) {
  // At large text scales the filters alone can fill the first viewport.
  final nested = tester.state<NestedScrollViewState>(
    find.ancestor(
      of: find.byType(StatisticsBodyView, skipOffstage: false),
      matching: find.byType(NestedScrollView, skipOffstage: false),
    ),
  );
  expect(nested.outerController.offset, closeTo(0, 0.1));
  expect(nested.innerController.offset, closeTo(0, 0.1));
}
