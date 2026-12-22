import 'dart:async';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/composer/state/start_backend_view_state.dart';
import 'package:anywork/src/features/conversation/composer/views/start_model_selector_view.dart';
import 'package:anywork/src/features/conversation/timeline/state/timeline_outcome_presentation.dart';
import 'package:anywork/src/features/conversation/timeline/widgets/timeline_outcome_card.dart';
import 'package:anywork/src/features/settings/statistics/widgets/cost_statistics_panel.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/platform/chatgpt_usage_launcher.dart';
import 'package:anywork/src/platform/external_url_launcher.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/models.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

Widget _host(
  Widget Function(VoidCallback onManageUsage) build,
  ExternalUrlLauncher launcher,
) => ProviderScope(
  overrides: [externalUrlLauncherProvider.overrideWithValue(launcher)],
  child: MaterialApp(
    locale: const Locale('en'),
    localizationsDelegates: AppLocalizations.localizationsDelegates,
    supportedLocales: AppLocalizations.supportedLocales,
    home: Scaffold(
      body: Consumer(
        builder: (context, ref, _) =>
            build(() => unawaited(openChatGptUsage(context, ref))),
      ),
    ),
  ),
);

void main() {
  testWidgets('composer follows the selected admitted route', (tester) async {
    final urls = <String>[];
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
        (onManageUsage) => Align(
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
              onManageChatGptUsage: onManageUsage,
            ),
          ),
        ),
        (url) async => urls.add(url),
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
    expect(usingPlan, findsOneWidget);
    expect(manage, findsOneWidget);
    await tester.tap(manage);
    expect(urls, ['https://chatgpt.com/settings/usage']);
    await select('API model');
    expect(usingPlan, findsNothing);
    expect(manage, findsNothing);
    route.value = 'unadmitted';
    await tester.pumpAndSettle();
    expect(usingPlan, findsNothing);
    expect(manage, findsNothing);
  });

  testWidgets('cost summary exposes a single ChatGPT usage action', (
    tester,
  ) async {
    final urls = <String>[];
    var refuseLaunch = false;
    Future<void> launch(String url) async {
      if (refuseLaunch) throw StateError('Cannot open browser');
      urls.add(url);
    }

    Widget panel(VoidCallback? onManageUsage) => CostStatisticsPanel(
      projection: null,
      loading: false,
      error: false,
      groupBy: UsageCostGroupBy.account,
      period: CostPeriod.lastWeek,
      onManageChatGptUsage: onManageUsage,
      onGroupByChanged: (_) {},
      onPeriodChanged: (_) {},
    );
    await tester.pumpWidget(_host((_) => panel(null), launch));
    expect(find.text('Manage usage'), findsNothing);
    await tester.pumpWidget(_host(panel, launch));
    expect(find.text('ChatGPT plan usage'), findsOneWidget);
    expect(find.text('Manage usage'), findsOneWidget);
    await tester.tap(find.text('Manage usage'));
    expect(urls, ['https://chatgpt.com/settings/usage']);
    refuseLaunch = true;
    await tester.tap(find.text('Manage usage'));
    await tester.pumpAndSettle();
    expect(find.text('Could not open ChatGPT usage settings.'), findsOneWidget);
  });

  testWidgets('typed plan limits make Manage usage the primary action', (
    tester,
  ) async {
    final urls = <String>[];
    final theme = pureStudioTheme(locale: const Locale('en'));
    Future<void> showQuotaError(String code) async {
      // Match the timeline JSON produced from a permanent provider failure.
      final summary = parseTimelineOutcome({
        'kind': 'failed',
        'data': {
          'failure': {
            'category': 'provider',
            'providerKind': 'quota',
            'code': code,
            'httpStatus': 429,
            'message': 'Provider quota reached',
            'retry': {'kind': 'permanent'},
          },
        },
      });
      expect(summary.failure?.retryKind, StudioRetryDisposition.permanent.name);
      await tester.pumpWidget(
        _host(
          (onManageUsage) => Theme(
            data: theme,
            child: TimelineErrorCard.failure(
              itemId: code,
              summary: summary,
              onManageChatGptUsage: onManageUsage,
            ),
          ),
          (url) async => urls.add(url),
        ),
      );
      expect(tester.takeException(), isNull, reason: 'rendering $code');
    }

    // Ordinary API quota is not an indication of ChatGPT plan usage.
    await showQuotaError('insufficient_quota');
    expect(find.text('Manage usage'), findsNothing);
    for (final code in [
      'subscription_sharing_usage_limit_exceeded',
      'subscription_sharing_workplace_individual_usage_limit_exceeded',
    ]) {
      await showQuotaError(code);
      expect(find.text('ChatGPT plan usage limit reached'), findsOneWidget);
      final manage = find.widgetWithText(FilledButton, 'Manage usage');
      expect(manage, findsOneWidget);
      await tester.tap(manage);
    }
    expect(urls, List.filled(2, 'https://chatgpt.com/settings/usage'));
  });
}
