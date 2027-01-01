import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/accounts/accounts_views.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_previews/src/features/settings/accounts/previews/account_list_preview_data.dart';
import 'package:anywork_previews/src/features/settings/accounts/previews/account_preview_fixtures.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

class _SiameseScene {
  _SiameseScene({required this.initial, this.textScale = 1})
    : search = initial.search,
      category = initial.category,
      disabledExpanded = initial.disabledExpanded;

  final AccountListPreviewData initial;
  final double textScale;
  final Locale locale = const Locale('zh');

  String search;
  AccountListCategory category;
  bool disabledExpanded;
  final List<String> events = [];

  Widget buildApp() => _SiameseTestHost(scene: this);
}

class _SiameseTestHost extends StatefulWidget {
  const _SiameseTestHost({required this.scene});
  final _SiameseScene scene;

  @override
  State<_SiameseTestHost> createState() => _SiameseTestHostState();
}

class _SiameseTestHostState extends State<_SiameseTestHost> {
  @override
  Widget build(BuildContext context) {
    final s = widget.scene;
    final query = s.search.trim().toLowerCase();
    final rows = s.initial.rows.where((row) {
      final billing = switch (row.content) {
        NativeAccountRowContent(:final billing) => billing,
        AcpAccountRowContent(:final billing) => billing,
      };
      final matchesCategory =
          s.category == AccountListCategory.all ||
          s.category.name == billing.name;
      if (!matchesCategory) return false;
      if (query.isEmpty) return true;
      return row.name.toLowerCase().contains(query);
    }).toList();
    final enabledMembers = [
      for (final row in rows)
        if (row.enabled != false) row.key,
    ];
    final disabledMembers = [
      for (final row in rows)
        if (row.enabled == false) row.key,
    ];
    final presentation = s.initial.presentation.copyWith(
      search: s.search,
      category: s.category,
      members: [...enabledMembers, ...disabledMembers],
      disabledMembers: disabledMembers,
      searchHasNoResults:
          (query.isNotEmpty || s.category != AccountListCategory.all) &&
          rows.isEmpty,
    );
    return MaterialApp(
      locale: s.locale,
      theme: pureStudioTheme(locale: s.locale),
      localizationsDelegates: [
        AppLocalizations.delegate,
        ...GlobalMaterialLocalizations.delegates,
      ],
      supportedLocales: AppLocalizations.supportedLocales,
      builder: (context, child) => MediaQuery(
        data: MediaQuery.of(context)
            .copyWith(textScaler: TextScaler.linear(s.textScale)),
        child: child!,
      ),
      home: Scaffold(
        body: AccountsListView(
          value: presentation,
          disabledExpanded: s.disabledExpanded,
          onDisabledExpandedChanged: (expanded) => setState(() {
            s.disabledExpanded = expanded;
            s.events.add('disabled:$expanded');
          }),
          onSearchChanged: (raw) => setState(() => s.search = raw),
          onCategoryChanged: (category) =>
              setState(() => s.category = category),
          onAdd: () => s.events.add('add'),
          onRefreshAll: () => s.events.add('refreshAll'),
          onOpen: (key) => s.events.add('open:${key.kind.name}/${key.id}'),
          onRowAction: (key, action) =>
              s.events.add('row:${key.kind.name}/${key.id}:${action.name}'),
          onRetry: () => s.events.add('retry'),
          cardBuilder: (context, key, layout, onOpen, onAction) =>
              AccountListItem(
                value: rows.singleWhere((row) => row.key == key),
                layout: layout,
                inTable: true,
                onEnabledChanged: (enabled) =>
                    s.events.add('enabled:${key.id}:$enabled'),
                onOpen: onOpen,
                onAction: onAction,
              ),
        ),
      ),
    );
  }
}

void main() {
  void setViewport(WidgetTester tester, Size size) {
    tester.view.physicalSize = size;
    tester.view.devicePixelRatio = 1;
    addTearDown(tester.view.resetPhysicalSize);
    addTearDown(tester.view.resetDevicePixelRatio);
  }

  testWidgets(
    'wide 3-column layout lifts 1040 cap, aligns columns, shows filter counts, and collapses disabled group',
    (tester) async {
      setViewport(tester, const Size(1600, 900));
      final scene = _SiameseScene(
        initial: AccountPreviewFixtures.siamesePopulatedList,
      );
      await tester.pumpWidget(scene.buildApp());
      await tester.pumpAndSettle();

      final l10n = AppLocalizations.of(
        tester.element(find.byType(AccountsListView)),
      );
      final firstRow = find.byKey(
        ValueKey(
          AccountViewKeyValues.row(
            AccountPreviewFixtures.siameseDeepSeekKey.kind.name,
            AccountPreviewFixtures.siameseDeepSeekKey.id,
          ),
        ),
      );
      final listWidth = tester
          .getSize(find.byKey(const PageStorageKey<String>('accounts-list')))
          .width;
      expect(listWidth, greaterThan(1040));
      expect(find.text(l10n.accountsAuthorizedBadge), findsOneWidget);
      expect(find.text(l10n.accountsChatGptConnected), findsNothing);

      final billingHeader = find.text(l10n.accountsBillingColumn);
      final rowBilling = find.descendant(
        of: firstRow,
        matching: find.byType(AccountBillingBadge),
      );
      expect(
        tester.getTopLeft(rowBilling).dx,
        closeTo(tester.getTopLeft(billingHeader).dx, 1.5),
      );

      String chipText(String category) {
        final chip = find.byKey(
          ValueKey(AccountViewKeyValues.categoryChip(category)),
        );
        final text = tester.widget<Text>(
          find.descendant(of: chip, matching: find.byType(Text)),
        );
        return text.textSpan?.toPlainText() ?? text.data ?? '';
      }

      expect(chipText('all'), contains('7'));
      expect(chipText('subscription'), contains('4'));
      expect(chipText('metered'), contains('2'));
      expect(chipText('unknown'), contains('1'));

      expect(find.text('智谱 Coding Plan'), findsOneWidget);
      await tester.tap(
        find.byKey(
          const ValueKey<String>(AccountViewKeyValues.disabledGroupToggle),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('智谱 Coding Plan'), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'resize preserves list focus and filter without changing the row layout',
    (tester) async {
      setViewport(tester, const Size(1440, 900));
      final initial = AccountPreviewFixtures.siamesePopulatedList;
      final scene = _SiameseScene(initial: initial);
      await tester.pumpWidget(scene.buildApp());
      await tester.pumpAndSettle();

      await tester.tap(
        find.byKey(ValueKey(AccountViewKeyValues.categoryChip('subscription'))),
      );
      await tester.pumpAndSettle();
      await tester.tap(
        find.byKey(
          const ValueKey<String>(AccountViewKeyValues.disabledGroupToggle),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey<String>('accounts-search')));
      await tester.enterText(
        find.byKey(const ValueKey<String>('accounts-search')),
        'a',
      );
      await tester.pumpAndSettle();

      FocusNode searchFocus() =>
          tester.widget<TextField>(find.byType(TextField)).focusNode!;
      expect(searchFocus().hasFocus, isTrue);

      for (final size in const [
        Size(680, 844),
        Size(390, 844),
        Size(1440, 900),
      ]) {
        tester.view.physicalSize = size;
        await tester.pumpAndSettle();
        expect(tester.takeException(), isNull, reason: 'overflow at $size');
        expect(searchFocus().hasFocus, isTrue, reason: 'focus lost at $size');
        expect(scene.search, 'a');
        expect(scene.category, AccountListCategory.subscription);
        expect(scene.disabledExpanded, isFalse);
        expect(
          find.byType(AccountListItem),
          findsWidgets,
          reason: 'list rows disappeared at $size',
        );
        // Single-line input scrolls its text, not the surrounding layout.
        final horizontalScrolls = tester
            .elementList(find.byType(Scrollable))
            .where(
              (element) =>
                  (element.widget as Scrollable).axis == Axis.horizontal &&
                  element.findAncestorWidgetOfExactType<EditableText>() == null,
            );
        expect(
          horizontalScrolls,
          isEmpty,
          reason: 'unexpected horizontal scrolling at $size',
        );
      }
    },
  );

  testWidgets(
    'all-disabled list stays visible until the disabled group is collapsed',
    (tester) async {
      setViewport(tester, const Size(1440, 900));
      const onlyDisabled = AccountDisplayKey(
        kind: AccountKind.native,
        id: 'synthetic-only-disabled',
      );
      final scene = _SiameseScene(
        initial: const AccountListPreviewData(
          rows: [
            AccountRowPresentation(
              key: onlyDisabled,
              name: 'Only Disabled',
              enabled: false,
              content: AccountRowContent.native(
                billing: AccountBilling.metered,
                usage: AccountUsagePresentation(
                  phase: AccountQueryPhase.unsupported,
                ),
              ),
              actions: [AccountRowAction.edit],
            ),
          ],
        ),
      );
      await tester.pumpWidget(scene.buildApp());
      await tester.pumpAndSettle();
      final disabledRow = find.byKey(
        ValueKey(AccountViewKeyValues.row('native', onlyDisabled.id)),
      );
      expect(
        find.descendant(of: disabledRow, matching: find.text('Only Disabled')),
        findsOneWidget,
      );
      await tester.tap(
        find.byKey(
          const ValueKey<String>(AccountViewKeyValues.disabledGroupToggle),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.byType(AccountListItem), findsNothing);
    },
  );

  testWidgets(
    'text scaling 1.5x stays exception-free at narrow and wide widths',
    (tester) async {
      setViewport(tester, const Size(390, 844));
      final scene = _SiameseScene(
        initial: AccountPreviewFixtures.siameseRestrictedList,
        textScale: 1.5,
      );
      for (final size in const [Size(390, 844), Size(1280, 900)]) {
        tester.view.physicalSize = size;
        await tester.pumpWidget(scene.buildApp());
        await tester.pumpAndSettle();
        expect(tester.takeException(), isNull, reason: 'overflow at $size');
      }
    },
  );

  testWidgets(
    'stale error preserves last-good reading and row actions remain reachable',
    (tester) async {
      setViewport(tester, const Size(1440, 900));
      final scene = _SiameseScene(
        initial: AccountPreviewFixtures.siameseStaleList,
      );
      await tester.pumpWidget(scene.buildApp());
      await tester.pumpAndSettle();

      final staleRow = find.byKey(
        ValueKey(
          AccountViewKeyValues.row(
            AccountPreviewFixtures.siameseDisabledZhipuStaleKey.kind.name,
            AccountPreviewFixtures.siameseDisabledZhipuStaleKey.id,
          ),
        ),
      );
      final l10n = AppLocalizations.of(tester.element(staleRow));
      for (final label in [
        l10n.accountsQueryFailed,
        l10n.accountsUsageRetainedShort,
      ]) {
        expect(
          find.descendant(of: staleRow, matching: find.text(label)),
          findsOneWidget,
        );
      }
      await tester.tap(
        find.byKey(
          ValueKey(
            AccountViewKeyValues.rowMenu(
              AccountPreviewFixtures.siameseDisabledZhipuStaleKey.kind.name,
              AccountPreviewFixtures.siameseDisabledZhipuStaleKey.id,
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(
        find.widgetWithText(MenuItemButton, l10n.settingsEditAccount),
      );
      await tester.pump();
      expect(
        scene.events,
        contains(
          'row:native/${AccountPreviewFixtures.siameseDisabledZhipuStaleKey.id}:edit',
        ),
      );

      await tester.tap(
        find.byKey(
          ValueKey(
            AccountViewKeyValues.row(
              AccountPreviewFixtures.siameseChatGptKey.kind.name,
              AccountPreviewFixtures.siameseChatGptKey.id,
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      await tester.tap(
        find.descendant(
          of: find.byKey(
            ValueKey(
              AccountViewKeyValues.row(
                AccountPreviewFixtures.siameseChatGptKey.kind.name,
                AccountPreviewFixtures.siameseChatGptKey.id,
              ),
            ),
          ),
          matching: find.text(l10n.accountsChatGptUsage),
        ),
      );
      await tester.pump();
      expect(
        scene.events,
        contains(
          'row:native/${AccountPreviewFixtures.siameseChatGptKey.id}:manageChatGptUsage',
        ),
      );
      expect(scene.events.where((event) => event.startsWith('open:')), [
        'open:native/${AccountPreviewFixtures.siameseChatGptKey.id}',
      ]);
      final staleUsage = switch (AccountPreviewFixtures.siameseStaleList.rows
          .singleWhere(
            (row) =>
                row.key == AccountPreviewFixtures.siameseDisabledZhipuStaleKey,
          )
          .content) {
        NativeAccountRowContent(:final usage) => usage,
        _ => throw StateError('Stale quota fixture must be Native'),
      };
      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('zh'),
          theme: pureStudioTheme(locale: const Locale('zh')),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(body: AccountUsageView(value: staleUsage)),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('72%'), findsOneWidget);
      expect(find.textContaining('10/25 18:10'), findsOneWidget);
      expect(find.textContaining('保留上次成功用量'), findsOneWidget);

      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'quotaRestrictions are never inferred from zero balance, 0%, low, or reset labels',
    (tester) async {
      setViewport(tester, const Size(1440, 900));
      const key = AccountDisplayKey(
        kind: AccountKind.native,
        id: 'synthetic-zero-no-restriction',
      );
      final scene = _SiameseScene(
        initial: const AccountListPreviewData(
          canRefresh: true,
          rows: [
            AccountRowPresentation(
              key: key,
              name: 'Zero Reading Unmarked',
              content: AccountRowContent.native(
                billing: AccountBilling.subscription,
                usage: AccountUsagePresentation(
                  phase: AccountQueryPhase.ready,
                  hasLastGood: true,
                  balanceHealth: AccountBalanceHealth.sufficient,
                  balances: [
                    AccountCurrencyBalance(currency: 'CNY', total: '0.00'),
                  ],
                  quotas: [
                    AccountQuotaPresentation(
                      label: '5 小时额度',
                      remaining: '0%',
                      remainingFraction: 0,
                      resetLabel: '00:00',
                      low: true,
                    ),
                  ],
                ),
              ),
              actions: [AccountRowAction.refresh, AccountRowAction.edit],
            ),
          ],
        ),
      );
      await tester.pumpWidget(scene.buildApp());
      await tester.pumpAndSettle();

      final l10n = AppLocalizations.of(
        tester.element(find.byType(AccountsListView)),
      );
      expect(find.text(l10n.accountsQuotaExhausted), findsNothing);
      expect(find.text(l10n.accountsQuotaExpired), findsNothing);
      expect(find.text(l10n.accountsQuotaInsufficientBalance), findsNothing);
      expect(find.text(l10n.accountsQuotaPendingVerification), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'quotaRestrictions render verbatim in the list, recovered state, and unsupported ACP details',
    (tester) async {
      setViewport(tester, const Size(1440, 900));
      final restrictedScene = _SiameseScene(
        initial: AccountPreviewFixtures.siameseRestrictedList,
      );
      await tester.pumpWidget(restrictedScene.buildApp());
      await tester.pumpAndSettle();

      final l10n = AppLocalizations.of(
        tester.element(find.byType(AccountsListView)),
      );
      expect(find.text(l10n.accountsQuotaExhausted), findsWidgets);
      expect(find.text(l10n.accountsQuotaExpired), findsWidgets);
      expect(find.text(l10n.accountsQuotaInsufficientBalance), findsWidgets);
      expect(find.text(l10n.accountsQuotaPendingVerification), findsWidgets);
      final exhaustedRow = find.byKey(
        ValueKey(
          AccountViewKeyValues.row(
            AccountPreviewFixtures.siameseRestrictedExhaustedKey.kind.name,
            AccountPreviewFixtures.siameseRestrictedExhaustedKey.id,
          ),
        ),
      );
      expect(
        find.descendant(
          of: exhaustedRow,
          matching: find.text('智谱 Coding Plan'),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(of: exhaustedRow, matching: find.text('0%')),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: exhaustedRow,
          matching: find.text(l10n.accountsQuotaExhausted),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: exhaustedRow,
          matching: find.text(l10n.accountsQuotaScopeAccount),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(
          of: exhaustedRow,
          matching: find.text(l10n.accountsQuotaNextCheck('14:30')),
        ),
        findsOneWidget,
      );
      final modelRow = find.byKey(
        ValueKey(
          AccountViewKeyValues.row(
            AccountPreviewFixtures.siameseRestrictedModelKey.kind.name,
            AccountPreviewFixtures.siameseRestrictedModelKey.id,
          ),
        ),
      );
      await tester.tap(modelRow);
      await tester.pumpAndSettle();
      expect(
        find.descendant(
          of: modelRow,
          matching: find.text(l10n.accountsQuotaExhausted),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(of: modelRow, matching: find.text('MiniMax-M4')),
        findsOneWidget,
      );
      await tester.tap(
        find.byKey(
          ValueKey(
            AccountViewKeyValues.row(
              AccountPreviewFixtures.siameseRestrictedPendingKey.kind.name,
              AccountPreviewFixtures.siameseRestrictedPendingKey.id,
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text(l10n.accountsQuotaPendingVerification), findsWidgets);
      expect(find.text(l10n.accountsDisabled), findsNothing);

      final recoveredScene = _SiameseScene(
        initial: AccountPreviewFixtures.siameseRecoveredList,
      );
      await tester.pumpWidget(recoveredScene.buildApp());
      await tester.pumpAndSettle();
      expect(
        find.descendant(
          of: exhaustedRow,
          matching: find.text('智谱 Coding Plan'),
        ),
        findsOneWidget,
      );
      expect(
        find.descendant(of: exhaustedRow, matching: find.text('100%')),
        findsOneWidget,
      );
      expect(find.text(l10n.accountsQuotaExhausted), findsNothing);
      expect(find.text(l10n.accountsQuotaExpired), findsNothing);
      expect(find.text(l10n.accountsQuotaInsufficientBalance), findsNothing);
      expect(find.text(l10n.accountsQuotaPendingVerification), findsNothing);

      final recoveredUsage = switch (AccountPreviewFixtures
          .siameseRecoveredList
          .rows
          .first
          .content) {
        NativeAccountRowContent(:final usage) => usage,
        _ => throw StateError('Recovered quota fixture must be Native'),
      };
      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('zh'),
          theme: pureStudioTheme(locale: const Locale('zh')),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(body: AccountUsageView(value: recoveredUsage)),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('100%'), findsOneWidget);
      expect(find.textContaining('10/26 14:32'), findsOneWidget);

      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('zh'),
          theme: pureStudioTheme(locale: const Locale('zh')),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: AccountDetailsView(
              value: AccountPreviewFixtures.siameseRestrictedAcpDetails,
              onBack: () {},
              onEdit: () {},
              onDelete: () {},
              onEnabledChanged: (_) {},
              onSetDefault: () {},
              onAddModel: () {},
              onRefreshUsage: () {},
              onBillingChanged: (_) {},
              onResetBilling: () {},
              onSyncModels: () {},
              modelActions: AccountModelActions(
                onCompactPreset: (_, _) {},
                onEnabledChanged: (_, _) {},
                onConnectionChanged: (_, _) {},
                onCompactChanged: (_, _) {},
                onAction: (_, _) {},
              ),
              onAcpAction: (_) {},
              onLoginMethodChanged: (_) {},
              onRetry: () {},
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text(l10n.accountsQuotaPendingVerification), findsWidgets);
      expect(find.text(l10n.accountsQuotaNextCheck('14:45')), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets(
    'ACP upgrade banner stays in its row and compact quota labels stay distinct',
    (tester) async {
      setViewport(tester, const Size(1440, 900));
      final scene = _SiameseScene(
        initial: AccountPreviewFixtures.siamesePopulatedList,
      );
      await tester.pumpWidget(scene.buildApp());
      await tester.pumpAndSettle();

      final agyId = AccountPreviewFixtures.siameseAgyKey.id;
      final agyRow = find.byKey(
        ValueKey(
          AccountViewKeyValues.row(
            AccountPreviewFixtures.siameseAgyKey.kind.name,
            agyId,
          ),
        ),
      );
      expect(
        find.byKey(ValueKey(AccountViewKeyValues.rowUpgrade('acp', agyId))),
        findsOneWidget,
      );
      expect(
        find.descendant(of: agyRow, matching: find.text('3.1 Pro (High)')),
        findsOneWidget,
      );
      expect(
        find.descendant(of: agyRow, matching: find.text('3 Flash')),
        findsOneWidget,
      );
      expect(find.text('Gemini · Gemini 3.1 Pro (High)'), findsNothing);
      expect(find.text('Gemini · Gemini 3 Flash'), findsNothing);

      await tester.tap(
        find.byKey(ValueKey(AccountViewKeyValues.rowUpgrade('acp', agyId))),
      );
      await tester.pumpAndSettle();
      expect(scene.events, contains('row:acp/$agyId:upgrade'));
      expect(tester.takeException(), isNull);
    },
  );
}
