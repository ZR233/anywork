import '../support/test_app_lifecycle.dart';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/app/routing/application_router.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/app/theme/studio_semantic_colors.dart';
import 'package:anywork/src/features/settings/accounts/state/account_presentations.dart';
import 'package:anywork/src/features/settings/accounts/state/account_view_key_values.dart';
import 'package:anywork/src/features/settings/accounts/views/account_details_view.dart';
import 'package:anywork/src/features/settings/accounts/views/acp_account_editor_view.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_models_view.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_list_item.dart';
import 'package:anywork/src/features/settings/accounts/views/accounts_list_view.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_usage_metrics.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_usage_view.dart';
import 'package:anywork/src/features/settings/accounts/widgets/accounts_inspector_panel.dart';
import 'package:anywork/src/features/settings/statistics/view_models/statistics_repository_provider.dart';

import '../support/fake_studio/statistics/demo_statistics_feed.dart';

import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork_client/acp.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../support/acp_scene_transport.dart';
import '../support/pump_client_future.dart';

void main() {
  testWidgets(
    'inspector offers restart in More when connected and directly after a connection failure',
    (tester) async {
      final actions = <AcpAccountAction>[];
      const account = AccountDisplayKey(kind: AccountKind.acp, id: 'recovery');

      Future<void> show({
        required AcpPresentationPhase phase,
        required AcpAccountAction primary,
        required String status,
        String? error,
        Locale locale = const Locale('en'),
        double scale = 1,
      }) => tester.pumpWidget(
        MaterialApp(
          theme: pureStudioTheme(),
          locale: locale,
          builder: (context, child) => MediaQuery(
            data: MediaQuery.of(context)
                .copyWith(textScaler: TextScaler.linear(scale)),
            child: child!,
          ),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: AccountsInspectorPanel(
              value: AccountRowPresentation(
                key: account,
                name: 'Antigravity',
                enabled: true,
                content: AccountRowContent.acp(status: status, phase: phase),
              ),
              acp: AcpAccountPresentation(
                status: status,
                error: error,
                phase: phase,
                primaryAction: primary,
                availableActions: const [
                  AcpAccountAction.check,
                  AcpAccountAction.restart,
                ],
              ),
              canSelectPrev: false,
              canSelectNext: false,
              onPrev: () {},
              onNext: () {},
              onClose: () {},
              onAction: (_) =>
                  fail('Recovery must not use a management command'),
              onAcpAction: actions.add,
            ),
          ),
        ),
      );

      await tester.binding.setSurfaceSize(const Size(390, 844));
      addTearDown(() => tester.binding.setSurfaceSize(null));
      await show(
        phase: AcpPresentationPhase.connected,
        primary: AcpAccountAction.check,
        status: 'Connected',
      );
      final l10n = AppLocalizations.of(
        tester.element(find.byType(AccountsInspectorPanel)),
      );
      final check = find.byKey(
        ValueKey(AccountViewKeyValues.acpAction(AcpAccountAction.check.name)),
      );
      expect(tester.widget(check), isA<OutlinedButton>());
      expect(
        tester.getCenter(check).dy,
        closeTo(tester.getCenter(find.text('Connected')).dy, 8),
      );
      final more = find.byKey(const ValueKey('accounts-inspector-menu'));
      expect(find.text(l10n.acpAccountRestart), findsNothing);
      await tester.tap(more);
      await tester.pumpAndSettle();
      await tester.tap(
        find.widgetWithText(MenuItemButton, l10n.acpAccountRestart),
      );
      await tester.pumpAndSettle();
      expect(actions, [AcpAccountAction.restart]);

      // The 1280-wide desktop window leaves a 326-wide inspector. The
      // connection action must not push the final letter onto its own line.
      await tester.binding.setSurfaceSize(const Size(326, 720));
      await tester.pumpAndSettle();
      expect(
        tester.getTopLeft(check).dy,
        greaterThan(tester.getBottomLeft(find.text('Connected')).dy),
      );
      expect(check.hitTestable(), findsOneWidget);
      await tester.binding.setSurfaceSize(const Size(390, 844));

      const busy =
          'Finish the active work and retry. No conversation was interrupted.';
      await show(
        phase: AcpPresentationPhase.connected,
        primary: AcpAccountAction.check,
        status: 'Connected',
        error: busy,
      );
      await tester.pumpAndSettle();
      expect(
        tester.getTopLeft(check).dy,
        greaterThan(tester.getBottomLeft(find.text(busy)).dy),
      );

      await show(
        phase: AcpPresentationPhase.failed,
        primary: AcpAccountAction.restart,
        status: 'Connection failed',
      );
      final restart = find.byKey(
        ValueKey(AccountViewKeyValues.acpAction(AcpAccountAction.restart.name)),
      );
      expect(restart, findsOneWidget);
      expect(tester.widget(restart), isA<FilledButton>());
      expect(tester.widget(check), isA<TextButton>());
      expect(more, findsNothing);
      await tester.tap(restart);
      expect(actions, [AcpAccountAction.restart, AcpAccountAction.restart]);

      await tester.binding.setSurfaceSize(const Size(300, 844));
      for (final locale in [const Locale('en'), const Locale('zh')]) {
        await show(
          phase: AcpPresentationPhase.failed,
          primary: AcpAccountAction.restart,
          status: locale.languageCode == 'en' ? 'Connection failed' : '连接失败',
          locale: locale,
          scale: 1.3,
        );
        await tester.pumpAndSettle();
        expect(restart.hitTestable(), findsOneWidget);
        expect(
          tester.getTopLeft(restart).dy,
          greaterThanOrEqualTo(tester.getTopLeft(check).dy),
        );
        await tester.tap(restart);
        expect(tester.takeException(), isNull);
      }
      expect(actions, List.filled(4, AcpAccountAction.restart));
    },
  );

  const balance = AccountUsagePresentation(
    phase: AccountQueryPhase.ready,
    hasLastGood: true,
    balances: [AccountCurrencyBalance(currency: 'USD', total: '9.25')],
  );
  const quota = AccountUsagePresentation(
    phase: AccountQueryPhase.ready,
    hasLastGood: true,
    quotas: [
      AccountQuotaPresentation(
        label: 'Monthly',
        remaining: '32%',
        remainingFraction: .32,
      ),
    ],
  );
  const acp = AcpUsagePresentation(
    queried: true,
    groups: [
      AccountQuotaGroupPresentation(
        name: 'Gemini',
        quotas: [
          AccountQuotaPresentation(
            label: 'Fast',
            remaining: '37%',
            remainingFraction: .37,
          ),
        ],
      ),
    ],
  );
  const first = AccountDisplayKey(kind: AccountKind.native, id: 'first');
  const next = AccountDisplayKey(kind: AccountKind.native, id: 'next');
  for (final sample in [
    (
      name: 'balance',
      ready: AccountRowContent.native(
        billing: AccountBilling.metered,
        usage: balance,
      ),
      loading: AccountRowContent.native(
        billing: AccountBilling.metered,
        usage: balance.copyWith(phase: AccountQueryPhase.loading),
      ),
    ),
    (
      name: 'quota',
      ready: AccountRowContent.native(
        billing: AccountBilling.subscription,
        usage: quota,
      ),
      loading: AccountRowContent.native(
        billing: AccountBilling.subscription,
        usage: quota.copyWith(phase: AccountQueryPhase.loading),
      ),
    ),
    (
      name: 'ACP',
      ready: const AccountRowContent.acp(status: 'Connected', usage: acp),
      loading: AccountRowContent.acp(
        status: 'Connected',
        usage: acp.copyWith(busy: true),
      ),
    ),
  ]) {
    for (final width in [408.0, 1000.0]) {
      testWidgets('zero-jump refresh ${sample.name} at $width', (tester) async {
        await tester.binding.setSurfaceSize(Size(width, 1200));
        addTearDown(() => tester.binding.setSurfaceSize(null));
        Future<void> pump({
          bool refreshing = false,
          bool cardLoading = false,
        }) => tester.pumpWidget(
          MaterialApp(
            locale: const Locale('en'),
            theme: pureStudioTheme(),
            localizationsDelegates: AppLocalizations.localizationsDelegates,
            supportedLocales: AppLocalizations.supportedLocales,
            home: Scaffold(
              body: AccountsListView(
                value: AccountsListPresentation(
                  members: const [first, next],
                  totalCount: 2,
                  refreshing: refreshing,
                  canRefresh: !refreshing,
                ),
                onSearchChanged: (_) {},
                onAdd: () {},
                onRefreshAll: () {},
                onOpen: (_) {},
                onRowAction: (_, _) {},
                onRetry: () {},
                cardBuilder:
                    (context, key, layout, selected, onOpen, onAction) =>
                        AccountListItem(
                          key: ValueKey(key.id),
                          value: AccountRowPresentation(
                            key: key,
                            name: key.id,
                            content: key == first
                                ? (cardLoading ? sample.loading : sample.ready)
                                : const AccountRowContent.native(
                                    billing: AccountBilling.metered,
                                    usage: balance,
                                  ),
                          ),
                          layout: layout,
                          onOpen: onOpen,
                          onAction: onAction,
                        ),
              ),
            ),
          ),
        );
        final below = find.byKey(const ValueKey('next'));
        final indeterminate = find.byWidgetPredicate(
          (w) => w is LinearProgressIndicator && w.value == null,
        );
        await pump();
        await tester.pumpAndSettle();
        expect(below, findsOneWidget);
        final initialY = tester.getTopLeft(below).dy;
        final strings = AppLocalizations.of(
          tester.element(find.byType(AccountsListView)),
        );
        final refreshButton = find.byKey(
          const ValueKey<String>(AccountViewKeyValues.refreshAll),
        );
        final buttonSize = tester.getSize(refreshButton);
        expect(indeterminate, findsNothing);

        // The real list toolbar must not insert a bar above the cards.
        await pump(refreshing: true);
        await tester.pump(const Duration(milliseconds: 250));
        expect(tester.getTopLeft(below).dy - initialY, 0.0);
        expect(tester.getSize(refreshButton), buttonSize);
        final rotation = tester
            .widget<RotationTransition>(
              find
                  .descendant(
                    of: refreshButton,
                    matching: find.byType(RotationTransition),
                  )
                  .first,
            )
            .turns;
        final turnBefore = rotation.value;
        await tester.pump(const Duration(milliseconds: 100));
        expect(rotation.value, isNot(turnBefore));

        // The real first card must not add flow height for a bar or status row.
        await pump(refreshing: true, cardLoading: true);
        await tester.pump(const Duration(milliseconds: 250));
        expect(tester.getTopLeft(below).dy - initialY, 0.0);
        expect(indeterminate, findsOneWidget);
        expect(tester.getSize(indeterminate).height, 2);
        final clip = find
            .ancestor(of: indeterminate, matching: find.byType(ClipRRect))
            .first;
        expect(tester.getTopLeft(indeterminate).dy, tester.getTopLeft(clip).dy);
        final positioned = tester.widget<Positioned>(
          find
              .ancestor(of: indeterminate, matching: find.byType(Positioned))
              .first,
        );
        expect(
          (positioned.top, positioned.left, positioned.right),
          (0.0, 0.0, 0.0),
        );
        expect(find.text(strings.settingsUsageRefreshing), findsNothing);
        final opacity = tester.widget<AnimatedOpacity>(
          find
              .descendant(
                of: find.byKey(const ValueKey('first')),
                matching: find.byType(AnimatedOpacity),
              )
              .first,
        );
        expect(opacity.opacity, .62);

        await pump();
        await tester.pumpAndSettle();
        expect(tester.getTopLeft(below).dy - initialY, 0.0);
        expect(indeterminate, findsNothing);
        expect(tester.binding.hasScheduledFrame, isFalse);
      });
    }
  }

  for (final kind in ['native', 'ACP']) {
    testWidgets('cold $kind usage has one loading placeholder', (tester) async {
      await tester.pumpWidget(
        MaterialApp(
          theme: pureStudioTheme(),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: AccountListItem(
              value: AccountRowPresentation(
                key: first,
                name: 'Cold start',
                content: kind == 'native'
                    ? const AccountRowContent.native(
                        billing: AccountBilling.metered,
                        usage: AccountUsagePresentation(
                          phase: AccountQueryPhase.loading,
                        ),
                      )
                    : const AccountRowContent.acp(
                        status: 'Connected',
                        usage: AcpUsagePresentation(
                          busy: true,
                          status: 'Not queried',
                        ),
                      ),
              ),
              layout: AccountItemLayout.stacked,
              onOpen: () {},
              onAction: (_) {},
            ),
          ),
        ),
      );
      final strings = AppLocalizations.of(
        tester.element(find.byType(AccountListItem)),
      );
      expect(find.text(strings.settingsUsageRefreshing), findsOneWidget);
      expect(find.text('Not queried'), findsNothing);
      expect(find.byType(LinearProgressIndicator), findsOneWidget);
      expect(
        tester.widget<AnimatedOpacity>(find.byType(AnimatedOpacity)).opacity,
        1,
      );
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pumpAndSettle();
    });
  }
  testWidgets(
    'account usage renders known and unknown currencies without fake separators',
    (tester) async {
      const quota = AccountQuotaPresentation(
        label: '30-day window',
        remaining: '32%',
        remainingFraction: .32,
        resetLabel: 'resets soon',
      );
      Widget app(AccountUsagePresentation value) => MaterialApp(
        locale: const Locale('en'),
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        theme: ThemeData(
          extensions: const [
            StudioSemanticColors(
              eyeAccent: Colors.blue,
              activeIndicator: Colors.green,
              success: Colors.green,
              successContainer: Colors.green,
              warning: Colors.orange,
              warningContainer: Colors.orange,
            ),
          ],
        ),
        home: Scaffold(
          body: AccountUsageView(
            key: const ValueKey('account-usage'),
            value: value,
          ),
        ),
      );

      await tester.pumpWidget(
        app(
          const AccountUsagePresentation(
            phase: AccountQueryPhase.ready,
            balances: [AccountCurrencyBalance(currency: 'USD', total: '12.50')],
            quotas: [quota],
          ),
        ),
      );
      final strings = AppLocalizations.of(
        tester.element(find.byType(AccountUsageView)),
      );
      expect(
        find.text('${strings.settingsUsageAvailableBalance} · USD'),
        findsOneWidget,
      );
      expect(find.text(r'$ 12.50'), findsOneWidget);
      expect(find.text('30-day window'), findsOneWidget);
      expect(find.text('${strings.accountsRemaining} 32%'), findsOneWidget);
      expect(find.byType(LinearProgressIndicator), findsOneWidget);
      expect(
        find.text(strings.settingsUsageReset('resets soon')),
        findsOneWidget,
      );

      await tester.pumpWidget(
        app(
          const AccountUsagePresentation(
            phase: AccountQueryPhase.ready,
            balances: [AccountCurrencyBalance(currency: '', total: '9.25')],
            quotas: [quota],
          ),
        ),
      );
      expect(find.text(strings.settingsUsageAvailableBalance), findsOneWidget);
      expect(
        find.text('${strings.settingsUsageAvailableBalance} · '),
        findsNothing,
      );
      expect(find.text('9.25'), findsOneWidget);
      expect(find.text(r'$ 9.25'), findsNothing);
      expect(find.text('30-day window'), findsOneWidget);
      expect(find.text('${strings.accountsRemaining} 32%'), findsOneWidget);
      expect(find.byType(LinearProgressIndicator), findsOneWidget);
    },
  );

  testWidgets('renders all ACP quota groups without inventing unknown values', (
    tester,
  ) async {
    const presentation = AcpUsagePresentation(
      queried: true,
      updatedLabel: 'checked recently',
      groups: [
        AccountQuotaGroupPresentation(
          name: 'Gemini',
          quotas: [
            AccountQuotaPresentation(
              label: 'Fast',
              remaining: '37%',
              remainingFraction: .37,
              resetLabel: 'resets soon',
            ),
            AccountQuotaPresentation(label: 'Pro', remaining: 'unknown'),
          ],
        ),
        AccountQuotaGroupPresentation(
          name: 'Claude',
          quotas: [
            AccountQuotaPresentation(label: 'Requests', remaining: '12'),
          ],
        ),
        AccountQuotaGroupPresentation(
          name: 'Other model family',
          emptyLabel: 'no active limits',
        ),
      ],
    );

    await tester.pumpWidget(
      MaterialApp(
        localizationsDelegates: [
          AppLocalizations.delegate,
          ...GlobalMaterialLocalizations.delegates,
        ],
        supportedLocales: AppLocalizations.supportedLocales,
        theme: ThemeData(
          extensions: const [
            StudioSemanticColors(
              eyeAccent: Colors.blue,
              activeIndicator: Colors.green,
              success: Colors.green,
              successContainer: Colors.green,
              warning: Colors.orange,
              warningContainer: Colors.orange,
            ),
          ],
        ),
        home: const Scaffold(body: AcpUsageMetrics(value: presentation)),
      ),
    );

    expect(find.text('Gemini'), findsOneWidget);
    expect(find.text('Claude'), findsOneWidget);
    expect(find.text('Fast'), findsOneWidget);
    expect(find.text('Pro'), findsOneWidget);
    expect(find.text('Requests'), findsOneWidget);
    expect(find.text('Other model family'), findsOneWidget);
    expect(find.text('no active limits'), findsOneWidget);
    final l10n = AppLocalizations.of(
      tester.element(find.byType(AcpUsageMetrics)),
    );
    expect(find.text('${l10n.accountsRemaining} 37%'), findsOneWidget);
    expect(find.text('${l10n.accountsRemaining} 12'), findsOneWidget);
    expect(find.text('${l10n.accountsRemaining} unknown'), findsOneWidget);
    expect(
      find.text(l10n.settingsUsageUpdated('checked recently')),
      findsOneWidget,
    );
    expect(find.text(l10n.settingsUsageReset('resets soon')), findsOneWidget);
    expect(find.byType(LinearProgressIndicator), findsOneWidget);
  });

  testWidgets('distinguishes unqueried and failed observations', (
    tester,
  ) async {
    Future<void> pump(AcpUsagePresentation usage) async {
      await tester.pumpWidget(
        MaterialApp(
          home: Scaffold(body: AcpUsageMetrics(value: usage)),
        ),
      );
    }

    await pump(
      const AcpUsagePresentation(status: 'state not queried', queried: false),
    );
    expect(find.text('state not queried'), findsOneWidget);

    await pump(
      const AcpUsagePresentation(status: 'invalid response', queried: true),
    );
    expect(find.text('invalid response'), findsOneWidget);
    expect(find.text('state not queried'), findsNothing);
  });

  testWidgets(
    'managed ACP editor renders preparation state and save-and-connect action',
    (tester) async {
      AcpAccountAction? triggeredAction;
      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          theme: ThemeData(
            extensions: const [
              StudioSemanticColors(
                eyeAccent: Colors.blue,
                activeIndicator: Colors.green,
                success: Colors.green,
                successContainer: Colors.green,
                warning: Colors.orange,
                warningContainer: Colors.orange,
              ),
            ],
          ),
          home: Scaffold(
            body: AcpAccountEditorView(
              value: const AcpAccountEditorPresentation(
                editorId: 'editor-1',
                templateName: 'Google Antigravity',
                name: AccountTextPresentation(raw: 'Google Antigravity'),
                source: AcpAccountSource.managed,
                prepared: true,
                dirty: true,
                canSave: true,
                saveAndConnect: true,
                preparation: AcpAccountPresentation(
                  phase: AcpPresentationPhase.ready,
                  status: '受管服务器已准备',
                  subtitle: '已准备好项目托管的官方 ACP 服务器。',
                  availableActions: [AcpAccountAction.openGuide],
                  facts: [
                    AccountDisplayFact(
                      label: '路径',
                      value: '/managed/antigravity',
                    ),
                  ],
                ),
              ),
              onNameChanged: (_) {},
              onAction: (action) => triggeredAction = action,
              onLoginMethodChanged: (_) {},
              onSave: () {},
              onCancel: () {},
            ),
          ),
        ),
      );

      final l10n = AppLocalizations.of(
        tester.element(find.byType(AcpAccountEditorView)),
      );
      expect(find.text('受管服务器已准备'), findsOneWidget);
      expect(find.text('/managed/antigravity'), findsOneWidget);
      expect(find.text(l10n.acpAccountSaveAndConnect), findsOneWidget);
      expect(
        find.byKey(
          ValueKey<String>(
            AccountViewKeyValues.editorField('editor-1', 'name'),
          ),
        ),
        findsOneWidget,
      );
      final guideButton = find.byKey(
        ValueKey<String>(AccountViewKeyValues.acpAction('openGuide')),
      );
      expect(guideButton, findsOneWidget);
      await tester.ensureVisible(guideButton);
      await tester.pumpAndSettle();
      await tester.tap(guideButton);
      expect(triggeredAction, AcpAccountAction.openGuide);
    },
  );

  testWidgets(
    'AccountDetailsView renders ACP quota card, deduplicated queryUsage key, and login methods',
    (tester) async {
      AcpAccountAction? triggeredAction;
      String? selectedMethod;
      const programPath = '/managed/antigravity/1.4.5/antigravity.exe';
      await tester.pumpWidget(
        MaterialApp(
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          theme: ThemeData(
            extensions: const [
              StudioSemanticColors(
                eyeAccent: Colors.blue,
                activeIndicator: Colors.green,
                success: Colors.green,
                successContainer: Colors.green,
                warning: Colors.orange,
                warningContainer: Colors.orange,
              ),
            ],
          ),
          home: Scaffold(
            body: AccountDetailsView(
              value: const AccountDetailsPresentation(
                key: AccountDisplayKey(kind: AccountKind.acp, id: 'acp-1'),
                name: 'Google Antigravity',
                canEdit: true,
                canDelete: true,
                content: AccountDetailsContent.acp(
                  AcpAccountPresentation(
                    phase: AcpPresentationPhase.connected,
                    supportsUsage: true,
                    status: '已登录',
                    subtitle: '本地受管服务运行正常，已通过 Google Antigravity 登录验证。',
                    usage: AcpUsagePresentation(
                      queried: true,
                      groups: [
                        AccountQuotaGroupPresentation(
                          name: 'Gemini',
                          quotas: [
                            AccountQuotaPresentation(
                              label: 'Gemini 2.5 Pro',
                              remaining: '80%',
                              remainingFraction: 0.8,
                            ),
                          ],
                        ),
                      ],
                    ),
                    availableActions: [
                      AcpAccountAction.queryUsage,
                      AcpAccountAction.check,
                    ],
                    primaryAction: AcpAccountAction.check,
                    loginMethods: [
                      AcpLoginMethodPresentation(
                        id: 'oauth-personal',
                        label: 'Sign in with Google',
                        description: '使用个人 Google 账号在浏览器中完成登录授权',
                        recommended: true,
                      ),
                      AcpLoginMethodPresentation(
                        id: 'other',
                        label: 'Other browser',
                      ),
                    ],
                    selectedLoginMethod: 'oauth-personal',
                    canSelectLoginMethod: true,
                    facts: [
                      AccountDisplayFact(label: '路径', value: programPath),
                    ],
                  ),
                ),
              ),
              onBack: () {},
              onEdit: () {},
              onDelete: () {},
              onSetDefault: () {},
              onRefreshUsage: () {},
              onBillingChanged: (_) {},
              onResetBilling: () {},
              onSyncModels: () {},
              modelActions: AccountModelActions(
                onEnabledChanged: (_, _) {},
                onConnectionChanged: (_, _) {},
                onCompactChanged: (_, _) {},
                onCompactPreset: (_, _) {},
                onAction: (_, _) {},
              ),
              onAcpAction: (action) => triggeredAction = action,
              onLoginMethodChanged: (id) => selectedMethod = id,
              onRetry: () {},
            ),
          ),
        ),
      );

      final l10n = AppLocalizations.of(
        tester.element(find.byType(AccountDetailsView)),
      );
      expect(find.text(l10n.acpAccountProviderChip), findsOneWidget);
      expect(find.text('已登录'), findsOneWidget);
      expect(find.text('Gemini 2.5 Pro'), findsOneWidget);
      expect(find.text(l10n.acpAuthRecommendedBadge), findsOneWidget);
      final queryUsageFinder = find.byKey(
        ValueKey<String>(AccountViewKeyValues.acpAction('queryUsage')),
      );
      expect(queryUsageFinder, findsOneWidget);
      await tester.ensureVisible(queryUsageFinder);
      await tester.pumpAndSettle();
      await tester.tap(queryUsageFinder);
      expect(triggeredAction, AcpAccountAction.queryUsage);

      final otherMethodFinder = find.text('Other browser');
      expect(otherMethodFinder, findsOneWidget);
      await tester.ensureVisible(otherMethodFinder);
      await tester.pumpAndSettle();
      await tester.tap(otherMethodFinder);
      expect(selectedMethod, 'other');

      final advanced = find.text(l10n.accountsAdvancedSection);
      await tester.scrollUntilVisible(advanced, 250);
      await tester.tap(advanced);
      await tester.pumpAndSettle();
      expect(
        find.byWidgetPredicate(
          (widget) => widget is SelectableText && widget.data == programPath,
        ),
        findsOneWidget,
      );
    },
  );

  testWidgets(
    'AccountDetailsView hides ACP usage card when supportsUsage is false',
    (tester) async {
      await tester.pumpWidget(
        MaterialApp(
          theme: pureStudioTheme(),
          locale: const Locale('zh'),
          localizationsDelegates: [
            AppLocalizations.delegate,
            ...GlobalMaterialLocalizations.delegates,
          ],
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(
            body: AccountDetailsView(
              value: const AccountDetailsPresentation(
                key: AccountDisplayKey(kind: AccountKind.acp, id: 'agy-1'),
                name: 'agy',
                canEdit: true,
                canDelete: true,
                content: AccountDetailsContent.acp(
                  AcpAccountPresentation(
                    phase: AcpPresentationPhase.connected,
                    supportsUsage: false,
                    status: 'Connected',
                    availableActions: [AcpAccountAction.check],
                    primaryAction: AcpAccountAction.check,
                  ),
                ),
              ),
              onBack: () {},
              onEdit: () {},
              onDelete: () {},
              onSetDefault: () {},
              onRefreshUsage: () {},
              onBillingChanged: (_) {},
              onResetBilling: () {},
              onSyncModels: () {},
              modelActions: AccountModelActions(
                onEnabledChanged: (_, _) {},
                onConnectionChanged: (_, _) {},
                onCompactChanged: (_, _) {},
                onCompactPreset: (_, _) {},
                onAction: (_, _) {},
              ),
              onAcpAction: (_) {},
              onLoginMethodChanged: (_) {},
              onRetry: () {},
            ),
          ),
        ),
      );
      expect(find.byType(AcpUsageMetrics), findsNothing);
      expect(
        find.byKey(
          ValueKey<String>(AccountViewKeyValues.acpAction('queryUsage')),
        ),
        findsNothing,
      );
    },
  );

  testWidgets(
    'same login flow survives navigation, duplicate input and cancellation',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1280, 900));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final transport = AcpSceneTransport();
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: DemoStatisticsFeedPort(),
      );
      final container = ProviderContainer(
        overrides: [
          appGraphProvider.overrideWithValue(graph),
          statisticsRepositoryProvider.overrideWithValue(
            graph.statisticsRepository,
          ),
        ],
      );
      final router = createApplicationRouter();
      var closed = false;
      Future<void> closeGraph() async {
        if (closed) return;
        closed = true;
        await tester.pumpWidget(const SizedBox.shrink());
        await tester.pump();
        router.dispose();
        container.dispose();
        final report = await pumpClientFuture(
          tester,
          graph.close(budget: ClientCloseBudget(const Duration(seconds: 30))),
          'close ACP scene graph',
        );
        expect(report.unresolved, isEmpty);
      }

      addTearDown(closeGraph);
      try {
        await pumpClientFuture(tester, graph.initialize(), 'init ACP graph');
        final summaries = graph.accounts.observeSummaries();
        await pumpClientFuture(
          tester,
          graph.accounts.state.waitFor((state) => state.loaded),
          'accounts loaded',
        );
        await pumpClientFuture(
          tester,
          graph.acp.save(
            const AcpAccountUpdateView(
              accountId: 'antigravity-test',
              name: 'Antigravity',
              template: AcpProviderView.antigravity,
            ),
            expectedDocumentRevision: null,
          ),
          'save ACP account',
        );
        const identity = AcpAccountIdentity('antigravity-test');
        await pumpClientFuture(
          tester,
          graph.accounts.state.waitFor(
            (state) => state.account(identity) != null,
          ),
          'account observed',
        );
        final revision = graph.accounts.state.value
            .account(identity)!
            .acpConnectionRevision!;
        await pumpClientFuture(
          tester,
          summaries.release(),
          'release summaries',
        );
        router.go(
          const AccountDetailsRoute(
            kind: AccountKind.acp,
            accountId: 'antigravity-test',
          ).location,
        );
        await tester.pumpWidget(
          UncontrolledProviderScope(
            container: container,
            child: MaterialApp.router(
              theme: pureStudioTheme(),
              locale: const Locale('zh'),
              localizationsDelegates: [
                AppLocalizations.delegate,
                ...GlobalMaterialLocalizations.delegates,
              ],
              supportedLocales: AppLocalizations.supportedLocales,
              routerConfig: router,
            ),
          ),
        );
        await tester.pumpAndSettle();
        Future<void> action(String name, {bool duplicate = false}) async {
          final finder = find.byKey(
            ValueKey(AccountViewKeyValues.acpAction(name)),
          );
          expect(finder, findsOneWidget);
          await tester.ensureVisible(finder);
          await tester.pump();
          await tester.tap(finder);
          if (duplicate) await tester.tap(finder);
          await tester.pump();
        }

        Future<void> canonical(
          bool Function(AcpAuthStateView) predicate,
        ) async {
          await pumpClientFuture(
            tester,
            graph.acp.auth.waitFor(
              (resource) => predicate(
                resource.value?.stateOf(
                      identity.accountId,
                      connectionRevision: revision,
                    ) ??
                    const AcpUncheckedState(),
              ),
            ),
            'wait for ACP auth state',
          );
          await tester.pump();
        }

        AcpAccountPresentation panel() =>
            (tester
                        .widget<AccountDetailsView>(
                          find.byType(AccountDetailsView),
                        )
                        .value
                        .content
                    as AcpAccountDetailsContent)
                .value;

        await action('check');
        await canonical((state) => state is AcpRequiredState);
        final first = transport.target;
        expect(panel().phase, AcpPresentationPhase.needsLogin);
        expect(panel().usage.busy, isFalse);
        expect(
          panel().availableActions,
          contains(AcpAccountAction.cancelAuthentication),
        );
        router.go(const SettingsRoute().location);
        await tester.pumpAndSettle();
        router.go(
          const AccountDetailsRoute(
            kind: AccountKind.acp,
            accountId: 'antigravity-test',
          ).location,
        );
        await tester.pumpAndSettle();
        expect(transport.starts, 1);
        expect(panel().phase, AcpPresentationPhase.needsLogin);
        await tester.ensureVisible(find.text('Other browser'));
        await tester.pumpAndSettle();
        await tester.tap(find.text('Other browser'));
        await tester.pump();
        await action('login', duplicate: true);
        await canonical((state) => state is AcpAuthenticatingState);
        expect(transport.target, first);
        expect(transport.continuations, 1);
        expect(transport.method, 'other');
        expect(
          find.byKey(ValueKey(AccountViewKeyValues.acpAction('login'))),
          findsNothing,
        );
        transport.publish(
          identity.accountId,
          revision,
          AcpRequiredState(
            operationId: first!,
            server: AcpSceneTransport.server,
            methods: AcpSceneTransport.methods,
          ),
        );
        await canonical((state) => state is AcpRequiredState);
        expect(panel().phase, AcpPresentationPhase.needsLogin);
        await action('login');
        transport.publish(
          identity.accountId,
          revision,
          AcpVerifyingState(operationId: first),
        );
        await canonical((state) => state is AcpVerifyingState);
        await action('cancelAuthentication');
        await canonical((state) => state is AcpCancelledState);
        expect(transport.cancels, 1);
        expect(panel().phase, isNot(AcpPresentationPhase.connected));
        await expectLater(
          graph.acp.login(identity, methodId: 'browser'),
          throwsA(
            isA<StudioFailure>().having(
              (error) => error.code,
              'code',
              StudioFailureCode.conflict,
            ),
          ),
        );
        expect(transport.continuations, 2);
        await action('check');
        await canonical((state) => state is AcpRequiredState);
        expect(transport.starts, 2);
        await action('login');
        transport.publish(
          identity.accountId,
          revision,
          const AcpVerifiedState(
            checkedAt: 1,
            server: AcpSceneTransport.server,
          ),
        );
        await canonical((state) => state is AcpVerifiedState);
        expect(panel().phase, AcpPresentationPhase.connected);
        expect(transport.starts, 2);
      } finally {
        await closeGraph();
      }
    },
  );

  testWidgets('账号卡片的状态徽章与留白都可打开账号详情', (tester) async {
    var opened = 0;
    final actions = <AccountRowAction>[];
    await tester.pumpWidget(
      MaterialApp(
        locale: const Locale('en'),
        theme: pureStudioTheme(),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: Center(
            child: SizedBox(
              width: 420,
              child: AccountListItem(
                value: const AccountRowPresentation(
                  key: first,
                  name: 'Alpha',
                  content: AccountRowContent.acp(
                    status: 'Connected',
                    usage: acp,
                  ),
                ),
                layout: AccountItemLayout.stacked,
                onOpen: () => opened++,
                onAction: actions.add,
              ),
            ),
          ),
        ),
      ),
    );
    final card = find.byType(AccountListItem);
    await tester.tap(find.text('Connected', findRichText: true));
    expect(opened, 1, reason: '点击状态徽章即可打开账号详情');
    final rect = tester.getRect(card);
    await tester.tapAt(Offset(rect.right - 6, rect.center.dy));
    expect(opened, 2, reason: '点击卡片留白同样打开账号详情');
    expect(actions, isEmpty, reason: '详情热区不触发行内动作');
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'ACP failed and unavailable states keep current status and original last-good timestamp separate across details, inspector, and summary row',
    (tester) async {
      const retainedGroups = [
        AccountQuotaGroupPresentation(
          name: 'Gemini',
          quotas: [
            AccountQuotaPresentation(
              label: 'Pro',
              remaining: '42%',
              remainingFraction: .42,
              resetLabel: '10/26 20:00',
            ),
          ],
        ),
      ];
      final failedWithLastGood = AcpUsagePresentation(
        status: 'Quota query failed',
        updatedLabel: '10/26 12:40',
        queried: true,
        failed: true,
        lastSuccessfulUsage: const AcpLastSuccessfulUsagePresentation(
          groups: retainedGroups,
          updatedLabel: '10/25 18:10',
        ),
      );
      final unavailableWithLastGood = AcpUsagePresentation(
        status: 'Quota unavailable',
        updatedLabel: '10/26 12:45',
        queried: true,
        lastSuccessfulUsage: const AcpLastSuccessfulUsagePresentation(
          groups: [],
          updatedLabel: '10/25 16:00',
        ),
      );
      Widget wrap(Widget child) => MaterialApp(
        locale: const Locale('en'),
        theme: pureStudioTheme(locale: const Locale('en')),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(body: child),
      );

      // 1. AccountDetailsView (full details) keeps retry enabled, failure time on
      //    error callout, and original timestamp on retained report.
      var detailRetries = 0;
      await tester.pumpWidget(
        wrap(
          AccountDetailsView(
            value: AccountDetailsPresentation(
              key: first,
              name: 'Alpha ACP',
              enabled: true,
              content: AccountDetailsContent.acp(
                AcpAccountPresentation(
                  phase: AcpPresentationPhase.connected,
                  status: 'Connected',
                  supportsUsage: true,
                  usage: failedWithLastGood,
                  availableActions: const [AcpAccountAction.queryUsage],
                ),
              ),
            ),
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
            onAcpAction: (action) {
              if (action == AcpAccountAction.queryUsage) detailRetries++;
            },
            onLoginMethodChanged: (_) {},
            onRetry: () {},
          ),
        ),
      );
      await tester.pumpAndSettle();
      final l10n = AppLocalizations.of(
        tester.element(find.byType(AccountDetailsView)),
      );
      expect(find.textContaining('Quota query failed'), findsOneWidget);
      expect(
        find.textContaining(l10n.accountsUsageAttemptFailedAt('10/26 12:40')),
        findsOneWidget,
      );
      expect(find.text(l10n.accountsUsageLastGood), findsOneWidget);
      expect(
        find.text(l10n.settingsUsageUpdated('10/25 18:10')),
        findsOneWidget,
      );
      expect(find.text('${l10n.accountsRemaining} 42%'), findsOneWidget);
      expect(find.text(l10n.accountsRetry), findsOneWidget);
      await tester.tap(find.text(l10n.accountsRetry));
      expect(detailRetries, 1);

      // 2. AccountsInspectorPanel separates current failure callout & timestamp
      //    from retained card & original timestamp with no duplicated footer time.
      final inspectorActions = <AccountRowAction>[];
      await tester.pumpWidget(
        wrap(
          AccountsInspectorPanel(
            value: AccountRowPresentation(
              key: first,
              name: 'Alpha ACP',
              enabled: true,
              content: AccountRowContent.acp(
                status: 'Connected',
                phase: AcpPresentationPhase.connected,
                usage: failedWithLastGood,
              ),
              actions: const [AccountRowAction.refresh],
            ),
            canSelectPrev: false,
            canSelectNext: false,
            onPrev: () {},
            onNext: () {},
            onClose: () {},
            onAction: inspectorActions.add,
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.textContaining('Quota query failed'), findsOneWidget);
      expect(
        find.textContaining(l10n.accountsUsageAttemptFailedAt('10/26 12:40')),
        findsOneWidget,
      );
      expect(find.text(l10n.accountsUsageLastGood), findsOneWidget);
      expect(
        find.text(l10n.settingsUsageUpdated('10/25 18:10')),
        findsOneWidget,
      );
      final retry = find.text(l10n.accountsRetry);
      expect(retry, findsOneWidget);
      expect(
        tester.getCenter(retry).dy,
        closeTo(
          tester.getCenter(find.text(l10n.accountsInspectorRemainingQuota)).dy,
          4,
        ),
      );
      await tester.tap(retry);
      expect(inspectorActions, [AccountRowAction.refresh]);

      // 3. Summary row shows failure first plus retained label and original time.
      final rowActions = <AccountRowAction>[];
      await tester.pumpWidget(
        wrap(
          SizedBox(
            width: 820,
            child: AccountListItem(
              value: AccountRowPresentation(
                key: first,
                name: 'Alpha ACP',
                enabled: true,
                content: AccountRowContent.acp(
                  status: 'Connected',
                  phase: AcpPresentationPhase.connected,
                  usage: failedWithLastGood,
                ),
                actions: const [AccountRowAction.refresh],
              ),
              layout: AccountItemLayout.columns,
              onOpen: () {},
              onAction: rowActions.add,
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('Quota query failed'), findsOneWidget);
      expect(
        find.text('${l10n.accountsUsageRetainedShort} · 10/25 18:10'),
        findsOneWidget,
      );
      expect(find.text('42%'), findsOneWidget);

      // 4. Unavailable + empty previous Ready keeps current unavailable status
      //    and shows no-limits with the original timestamp (not disabled).
      await tester.pumpWidget(
        wrap(AcpUsageMetrics(value: unavailableWithLastGood)),
      );
      await tester.pumpAndSettle();
      expect(find.text('Quota unavailable'), findsOneWidget);
      expect(
        find.text(l10n.settingsUsageUpdated('10/26 12:45')),
        findsOneWidget,
      );
      expect(find.text(l10n.accountsUsageLastGood), findsOneWidget);
      expect(
        find.text(l10n.settingsUsageUpdated('10/25 16:00')),
        findsOneWidget,
      );
      expect(find.text(l10n.acpUsageNoLimits), findsOneWidget);
      expect(find.text(l10n.accountsDisabled), findsNothing);
      expect(tester.takeException(), isNull);
    },
  );
}
