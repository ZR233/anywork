import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/composer/state/start_backend_view_state.dart';
import 'package:anywork/src/features/conversation/composer/views/start_model_selector_view.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_outcome_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_outcome_card.dart';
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
