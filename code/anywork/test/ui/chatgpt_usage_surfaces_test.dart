import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/composer/state/start_backend_view_state.dart';
import 'package:anywork/src/features/conversation/composer/views/start_model_selector_view.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_outcome_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_outcome_card.dart';
import 'package:anywork/src/features/settings/accounts/state/account_presentations.dart'
    show
        AccountCatalogPresentation,
        ChatGptConnectionState,
        ChatGptLoginRefreshResult;
import 'package:anywork/src/features/settings/accounts/widgets/chatgpt_account_recovery.dart';
import 'package:anywork/src/features/settings/accounts/widgets/chatgpt_connection_labels.dart';
import 'package:anywork/src/features/settings/statistics/widgets/cost_statistics_panel.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

Widget _host(Widget child) => MaterialApp(
  locale: const Locale('en'),
  localizationsDelegates: AppLocalizations.localizationsDelegates,
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: child),
);

void main() {
  testWidgets('unregistered ChatGPT account label is localized', (
    tester,
  ) async {
    for (final locale in const [Locale('zh'), Locale('en')]) {
      await tester.pumpWidget(
        MaterialApp(
          locale: locale,
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: const SizedBox(),
        ),
      );
      final context = tester.element(find.byType(SizedBox));
      final l10n = AppLocalizations.of(context);
      expect(
        chatGptConnectionLabel(l10n, ChatGptConnectionState.unregistered),
        locale.languageCode == 'zh'
            ? '尚未关联 ChatGPT 账号'
            : 'No ChatGPT account linked',
      );
    }
  });

  testWidgets('login check failures do not replace the saved login state', (
    tester,
  ) async {
    var signIns = 0;
    var refreshes = 0;
    const refreshKey = ValueKey('account-chatgpt-refresh-login');
    const signInKey = ValueKey('account-chatgpt-sign-in');

    Future<void> show(
      ChatGptConnectionState connection,
      ChatGptLoginRefreshResult result,
    ) => tester.pumpWidget(
      _host(
        ChatGptAccountRecovery(
          connection: connection,
          catalog: AccountCatalogPresentation(
            canSync: true,
            loginRefreshResult: result,
          ),
          onRefresh: () => refreshes++,
          onSignIn: () => signIns++,
          onManageUsage: () {},
        ),
      ),
    );

    for (final result in [
      ChatGptLoginRefreshResult.unauthorized,
      ChatGptLoginRefreshResult.forbidden,
      ChatGptLoginRefreshResult.network,
    ]) {
      await show(ChatGptConnectionState.connectedWithSubscription, result);
      final l10n = AppLocalizations.of(
        tester.element(find.byType(ChatGptAccountRecovery)),
      );
      final expected = switch (result) {
        ChatGptLoginRefreshResult.unauthorized =>
          l10n.accountsChatGptRefreshUnauthorized,
        ChatGptLoginRefreshResult.forbidden =>
          l10n.accountsChatGptRefreshForbidden,
        ChatGptLoginRefreshResult.network => l10n.accountsChatGptRefreshNetwork,
        _ => fail('Unexpected check result $result'),
      };
      expect(find.text(expected), findsOneWidget);
      expect(find.byKey(signInKey), findsNothing);
      expect(find.byKey(refreshKey), findsOneWidget);
      await tester.tap(find.byKey(refreshKey));
    }
    expect(refreshes, 3);

    await show(
      ChatGptConnectionState.reauthorizationRequired,
      ChatGptLoginRefreshResult.unauthorized,
    );
    final l10n = AppLocalizations.of(
      tester.element(find.byType(ChatGptAccountRecovery)),
    );
    expect(find.byKey(refreshKey), findsNothing);
    expect(find.text(l10n.accountsChatGptRefreshUnauthorized), findsNothing);
    expect(find.textContaining('Refresh again to retry'), findsNothing);
    await tester.tap(find.byKey(signInKey));
    expect(signIns, 1);

    await show(
      ChatGptConnectionState.reauthorizationRequired,
      ChatGptLoginRefreshResult.succeeded,
    );
    expect(find.text(l10n.accountsChatGptLoginRefreshed), findsNothing);
    expect(find.text(l10n.accountsChatGptSignInAgain), findsOneWidget);

    for (final state in [
      ChatGptConnectionState.unregistered,
      ChatGptConnectionState.pendingVerification,
      ChatGptConnectionState.connectedWithoutSubscription,
    ]) {
      await show(state, ChatGptLoginRefreshResult.forbidden);
      expect(find.byKey(signInKey), findsOneWidget);
      if (state != ChatGptConnectionState.connectedWithoutSubscription) {
        expect(find.byKey(refreshKey), findsNothing);
      }
      await tester.tap(find.byKey(signInKey));
    }
    expect(signIns, 4);
    expect(refreshes, 3);
  });

  testWidgets('login refresh and manage usage share a row only when they fit', (
    tester,
  ) async {
    Future<void> show(double width) => tester.pumpWidget(
      _host(
        Align(
          alignment: Alignment.topLeft,
          child: SizedBox(
            width: width,
            child: ChatGptAccountRecovery(
              connection: ChatGptConnectionState.connectedWithSubscription,
              catalog: const AccountCatalogPresentation(canSync: true),
              onRefresh: () {},
              onManageUsage: () {},
            ),
          ),
        ),
      ),
    );
    await tester.binding.setSurfaceSize(const Size(960, 800));
    addTearDown(() => tester.binding.setSurfaceSize(null));
    await show(960);
    final l10n = AppLocalizations.of(
      tester.element(find.byType(ChatGptAccountRecovery)),
    );
    final refresh = find.text(l10n.accountsChatGptRefreshLogin);
    final usage = find.text(l10n.accountsChatGptUsage);
    expect(
      tester.getCenter(usage).dy,
      closeTo(tester.getCenter(refresh).dy, 4),
    );
    expect(tester.getCenter(usage).dx, lessThan(tester.getCenter(refresh).dx));

    await show(245);
    expect(
      tester.getCenter(refresh).dy,
      greaterThan(tester.getCenter(usage).dy),
    );
    expect(tester.takeException(), isNull);
  });

  testWidgets('composer follows the selected admitted route', (tester) async {
    ModelSelectionAccount account(
      String id,
      String name, {
      bool plan = false,
    }) => ModelSelectionAccount(
      id: id,
      name: '$name account',
      billingKind: null,
      usesChatGptPlan: plan,
      models: [
        AccountModelView(
          modelId: id,
          displayName: name,
          reasoningEfforts: const [],
          typeSupport: const [ModelTypeSupportView(modelType: ModelType.text)],
        ),
      ],
    );
    final accounts = [
      account('api', 'API model'),
      account('plan', 'Plan model', plan: true),
      ModelSelectionAccount(
        id: 'unadmitted',
        name: 'Unadmitted model',
        billingKind: null,
        usesChatGptPlan: true,
        models: [],
      ),
    ];
    final route = ValueNotifier('api');
    addTearDown(route.dispose);
    await tester.pumpWidget(
      _host(
        Align(
          alignment: Alignment.topLeft,
          child: ValueListenableBuilder(
            valueListenable: route,
            builder: (context, selected, _) => StartModelSelectorView(
              state: StartBackendViewState(
                modelAccounts: accounts,
                modelAccountId: selected,
                modelId: selected,
                enabled: true,
                nativeEnabled: true,
                loading: false,
              ),
              onSelectModel: (id, _) => route.value = id,
              onSelectService: (_) {},
              onManageServices: () {},
            ),
          ),
        ),
      ),
    );
    final usingPlan = find.text('Using ChatGPT plan');
    final manage = find.text('Manage usage');
    expect(usingPlan, findsNothing);
    expect(manage, findsNothing);
    Future<void> select(String label) async {
      await tester.tap(find.byKey(StudioDriverKeys.model));
      await tester.pumpAndSettle();
      await tester.tap(find.text(label).hitTestable());
      await tester.pumpAndSettle();
    }

    await select('Plan model');
    expect(route.value, 'plan');
    expect(usingPlan, findsNothing);
    expect(manage, findsNothing);
    await select('API model');
    expect(usingPlan, findsNothing);
    expect(manage, findsNothing);
    route.value = 'unadmitted';
    await tester.pumpAndSettle();
    expect(usingPlan, findsNothing);
    expect(manage, findsNothing);
  });

  testWidgets('cost summary keeps account actions on the account card', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        CostStatisticsPanel(
          projection: null,
          loading: false,
          error: false,
          groupBy: UsageCostGroupBy.account,
          period: CostPeriod.lastWeek,
          onGroupByChanged: (_) {},
          onPeriodChanged: (_) {},
        ),
      ),
    );
    expect(find.byType(CostStatisticsPanel), findsOneWidget);
    expect(find.text('Manage usage'), findsNothing);
  });

  testWidgets(
    'typed plan limits explain recovery without another usage action',
    (tester) async {
      final theme = pureStudioTheme(locale: const Locale('en'));
      Future<void> showError(
        String code, {
        String kind = 'quota',
        int status = 429,
      }) async {
        // Match the timeline JSON produced from a permanent provider failure.
        final summary = parseTimelineOutcome({
          'kind': 'failed',
          'data': {
            'failure': {
              'category': 'provider',
              'providerKind': kind,
              'code': code,
              'httpStatus': status,
              'message': 'Provider quota reached',
              'retry': {'kind': 'permanent'},
            },
          },
        });
        expect(
          summary.failure?.retryKind,
          StudioRetryDisposition.permanent.name,
        );
        await tester.pumpWidget(
          _host(
            Theme(
              data: theme,
              child: TimelineErrorCard.failure(itemId: code, summary: summary),
            ),
          ),
        );
        expect(tester.takeException(), isNull, reason: 'rendering $code');
      }

      await showError(
        'subscription_sharing_user_not_eligible',
        kind: 'authorization',
        status: 403,
      );
      expect(find.textContaining('Switch accounts.'), findsOneWidget);
      expect(find.text('Manage usage'), findsNothing);
      // Ordinary API quota is not an indication of ChatGPT plan usage.
      await showError('insufficient_quota');
      expect(find.text('Manage usage'), findsNothing);
      for (final code in [
        'subscription_sharing_usage_limit_exceeded',
        'subscription_sharing_workplace_individual_usage_limit_exceeded',
      ]) {
        await showError(code);
        expect(find.text('ChatGPT plan usage limit reached'), findsOneWidget);
        expect(find.text('Manage usage'), findsNothing);
        expect(
          find.textContaining('Manage usage from Accounts'),
          findsOneWidget,
        );
      }
    },
  );
}
