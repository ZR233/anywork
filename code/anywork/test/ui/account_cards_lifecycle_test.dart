import 'package:anywork/src/features/settings/accounts/accounts_views.dart';
import 'package:anywork/src/features/settings/accounts/connectors/accounts_connector.dart';
import 'package:anywork/src/features/settings/accounts/view_models/account_card_view_model.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/l10n/app_localizations_en.dart';
import 'package:anywork/src/shared/widgets/account_brand.dart';
import 'package:anywork_client/account_usage.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/acp.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';

import '../unit/accounts_view_models_test.dart';

void main() {
  testWidgets(
    'production list retains hidden card VMs across search and rebuild',
    (tester) async {
      final h = AccountsVmHarness();
      h.acp.holdUsageRefreshRequests = true;
      addTearDown(() {
        h.dispose();
        for (final request in h.acp.usageRefreshRequests) {
          if (!request.completion.isCompleted) {
            request.completion.complete(AcpUsageRefreshDisposition.cancelled);
          }
        }
      });
      tester.view.physicalSize = const Size(1200, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      h.accounts.state.publish(
        AccountsState(
          stamp: vmStamp,
          templates: h.accounts.state.value.templates,
          accounts: [
            vmSummary(const NativeAccountIdentity('alpha'), name: 'Alpha'),
            vmSummary(const NativeAccountIdentity('beta'), name: 'Beta'),
            vmSummary(
              const AcpAccountIdentity('gamma'),
              name: 'Gamma',
              queryUsage: true,
            ),
          ],
        ),
      );
      Widget app({bool visible = true}) => UncontrolledProviderScope(
        container: h.container,
        child: MaterialApp(
          locale: const Locale('en'),
          theme: pureStudioTheme(locale: const Locale('en')),
          localizationsDelegates: AppLocalizations.localizationsDelegates,
          supportedLocales: AppLocalizations.supportedLocales,
          home: Scaffold(body: AccountsConnector(visible: visible)),
        ),
      );

      await tester.pumpWidget(app());
      await tester.pumpAndSettle();
      expect(find.byType(AccountListItem), findsNWidgets(3));
      final lastFilter = find.byKey(
        ValueKey(AccountViewKeyValues.categoryChip('unknown')),
      );
      final add = find.byKey(const ValueKey('account-add'));
      expect(
        tester.getTopRight(lastFilter).dx,
        closeTo(tester.getTopRight(find.byType(AccountListItem).first).dx, 1),
      );
      expect(
        tester.getTopRight(add).dx,
        closeTo(tester.getTopRight(find.byType(AccountListItem).first).dx, 1),
      );
      expect(
        tester.getBottomLeft(add).dy,
        lessThan(tester.getTopLeft(lastFilter).dy),
      );
      expect(h.acp.usageRefreshRequests, hasLength(1));
      final initialAcp = h.acp.usageRefreshRequests.single;
      expect(h.usage.refreshes.map((identity) => identity.accountId), [
        'alpha',
        'beta',
      ]);
      const beta = AccountDisplayKey(kind: AccountKind.native, id: 'beta');
      final betaBefore = h.container
          .read(accountCardViewModelProvider(beta))
          .requireValue;
      final refreshesBeforeSearch = h.usage.refreshes.length;
      final acpRequestsBeforeSearch = h.acp.usageRefreshRequests.length;
      await tester.enterText(find.byType(TextField), 'Alpha');
      await tester.pumpAndSettle();
      expect(find.byType(AccountListItem), findsOneWidget);
      expect(find.text('Beta'), findsNothing);
      expect(
        h.container.read(accountCardViewModelProvider(beta)).requireValue,
        betaBefore,
      );
      await tester.pumpWidget(app());
      await tester.pumpAndSettle();
      expect(
        h.container.read(accountCardViewModelProvider(beta)).requireValue,
        betaBefore,
      );
      expect(h.usage.refreshes, hasLength(refreshesBeforeSearch));
      expect(h.acp.usageRefreshRequests, hasLength(acpRequestsBeforeSearch));
      expect(h.usage.refreshes, hasLength(2));
      expect(h.acp.usageRefreshRequests, hasLength(1));
      expect(initialAcp.pendingCancels, 0);
      await tester.tap(find.text(AppLocalizationsEn().settingsRefreshUsage));
      await tester.pumpAndSettle();
      expect(h.usage.refreshes.map((identity) => identity.accountId), [
        'alpha',
        'beta',
        'alpha',
        'beta',
      ]);
      expect(h.acp.usageRefreshRequests, hasLength(2));
      final explicitAcp = h.acp.usageRefreshRequests.last;
      explicitAcp.completion.complete(AcpUsageRefreshDisposition.joined);
      await tester.pumpAndSettle();
      expect(h.acp.usageQueries, isEmpty);
      await tester.enterText(find.byType(TextField), '');
      await tester.pumpAndSettle();
      expect(find.byType(AccountListItem), findsNWidgets(3));
      expect(h.usage.demands, hasLength(2));
      await tester.pumpWidget(app(visible: false));
      await tester.pumpAndSettle();
      expect(h.usage.demands.every((demand) => demand.releases == 1), isTrue);
      expect(initialAcp.pendingCancels, 1);
      expect(explicitAcp.pendingCancels, 0);
      initialAcp.completion.complete(AcpUsageRefreshDisposition.cancelled);
      await tester.pumpWidget(app());
      await tester.pumpAndSettle();
      expect(h.usage.demands, hasLength(4));
      expect(h.usage.refreshes, hasLength(6));
      expect(h.acp.usageRefreshRequests, hasLength(3));
      final returnedAcp = h.acp.usageRefreshRequests.last;
      await tester.pumpWidget(const SizedBox.shrink());
      await tester.pumpAndSettle();
      expect(returnedAcp.pendingCancels, 1);
      returnedAcp.completion.complete(AcpUsageRefreshDisposition.cancelled);
    },
  );

  testWidgets(
    'accounts list filters by category and dispatches inline managed upgrade/cancel actions',
    (tester) async {
      final h = AccountsVmHarness();
      h.acp.holdUsageRefreshRequests = true;
      addTearDown(() {
        h.dispose();
        for (final request in h.acp.usageRefreshRequests) {
          if (!request.completion.isCompleted) {
            request.completion.complete(AcpUsageRefreshDisposition.cancelled);
          }
        }
      });
      tester.view.physicalSize = const Size(1200, 960);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      const release145 = AcpInstallReleaseView(
        version: '1.4.5',
        target: 'linux-x86_64',
        archiveUrl: 'https://dl.google.com/agy-extensions/releases/1.4.5.zip',
      );
      const release152 = AcpInstallReleaseView(
        version: '1.5.2',
        target: 'linux-x86_64',
        archiveUrl: 'https://dl.google.com/agy-extensions/releases/1.5.2.zip',
      );
      const installed145 = AcpInstalledServerView(
        installationId: 'id-145',
        release: release145,
        program: '/managed/145/agy_acp_server.par',
        readyAt: 10,
      );
      const installed152 = AcpInstalledServerView(
        installationId: 'id-152',
        release: release152,
        program: '/managed/152/agy_acp_server.par',
        readyAt: 20,
      );

      h.accounts.state.publish(
        AccountsState(
          stamp: vmStamp,
          templates: h.accounts.state.value.templates,
          accounts: [
            vmSummary(const NativeAccountIdentity('alpha'), name: 'Alpha'),
            vmSummary(
              const AcpAccountIdentity('gamma'),
              name: 'Gamma',
              queryUsage: true,
              acpTemplate: AcpProviderView.antigravity,
            ),
          ],
        ),
      );
      h.acp.install.publish(
        AccountResource(
          stamp: vmStamp,
          value: const AcpInstallSnapshotView(
            revision: 1,
            updatedAt: 10,
            installations: [
              AcpInstallEntryView(
                provider: AcpProviderView.antigravity,
                state: AcpInstallReadyState(
                  operationId: 'prep-145',
                  server: installed145,
                ),
                installed: installed145,
                update: AcpInstallUpdateAvailableState(
                  checkedAt: 10,
                  latest: release152,
                ),
              ),
            ],
          ),
        ),
      );
      h.acp.auth.publish(
        AccountResource(
          stamp: vmStamp,
          value: const AcpAuthSnapshotView(
            revision: 1,
            updatedAt: 10,
            accounts: [
              AcpAuthAccountView(
                connection: AcpConnectionReadyState(),
                accountId: 'gamma',
                connectionRevision: 1,
                state: AcpVerifiedState(
                  checkedAt: 10,
                  server: AcpServerInfoView(
                    name: 'agy_acp_server',
                    version: '1.4.5',
                  ),
                ),
              ),
            ],
          ),
        ),
      );

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: h.container,
          child: MaterialApp(
            locale: const Locale('en'),
            theme: pureStudioTheme(locale: const Locale('en')),
            localizationsDelegates: AppLocalizations.localizationsDelegates,
            supportedLocales: AppLocalizations.supportedLocales,
            home: const Scaffold(body: AccountsConnector(visible: true)),
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.byType(AccountListItem), findsNWidgets(2));
      final search = find.byKey(const ValueKey('accounts-search'));
      final allFilter = find.byKey(
        ValueKey(AccountViewKeyValues.categoryChip('all')),
      );
      expect(
        tester.getTopLeft(allFilter).dx - tester.getTopRight(search).dx,
        closeTo(16, 1),
      );
      final title = find.text('Gamma');
      final subtitle = find.text('Managed · Antigravity · v1.4.5');
      final card = find.ancestor(
        of: title,
        matching: find.byType(AccountListItem),
      );
      final logo = find.descendant(
        of: card,
        matching: find.byType(AccountBrandMark),
      );
      final gammaMenu = find.byKey(
        ValueKey(AccountViewKeyValues.rowMenu('acp', 'gamma')),
      );
      final alphaMenu = find.byKey(
        ValueKey(AccountViewKeyValues.rowMenu('native', 'alpha')),
      );
      final alphaCard = find.ancestor(
        of: alphaMenu,
        matching: find.byType(AccountListItem),
      );
      Finder billingChip(Finder row) => find.descendant(
        of: find.descendant(
          of: row,
          matching: find.byType(AccountBillingBadge),
        ),
        matching: find.byType(Chip),
      );
      final gammaBilling = billingChip(card);
      expect(gammaBilling, findsOneWidget);
      expect(
        find.descendant(of: card, matching: find.byType(AccountStatusBadge)),
        findsNWidgets(2),
      );
      expect(tester.getTopLeft(subtitle).dx, tester.getTopLeft(title).dx);
      expect(
        tester.getTopLeft(gammaBilling).dx,
        closeTo(tester.getTopLeft(billingChip(alphaCard)).dx, 1),
      );
      expect(
        tester.getCenter(gammaBilling).dy,
        closeTo(tester.getCenter(logo).dy, 1),
      );
      expect(tester.getCenter(gammaMenu).dx, tester.getCenter(alphaMenu).dx);
      expect(tester.getCenter(gammaMenu).dy, tester.getCenter(logo).dy);
      expect(
        tester.getTopLeft(title).dx,
        greaterThan(tester.getTopRight(logo).dx),
      );
      expect(
        tester.getCenter(subtitle).dy,
        lessThan(tester.getBottomLeft(logo).dy),
      );
      expect(
        find.byKey(ValueKey(AccountViewKeyValues.rowUpgrade('acp', 'gamma'))),
        findsOneWidget,
      );

      // Filter by effective billing, independently of account protocol.
      final alphaRow = find.byKey(
        ValueKey(AccountViewKeyValues.row('native', 'alpha')),
      );
      final gammaRow = find.byKey(
        ValueKey(AccountViewKeyValues.row('acp', 'gamma')),
      );
      await tester.tap(
        find.byKey(ValueKey(AccountViewKeyValues.categoryChip('metered'))),
      );
      await tester.pumpAndSettle();
      expect(find.byType(AccountListItem), findsOneWidget);
      expect(
        find.descendant(of: alphaRow, matching: find.text('Alpha')),
        findsOneWidget,
      );
      expect(find.text('Gamma'), findsNothing);

      await tester.tap(
        find.byKey(ValueKey(AccountViewKeyValues.categoryChip('unknown'))),
      );
      await tester.pumpAndSettle();
      expect(find.byType(AccountListItem), findsOneWidget);
      expect(
        find.descendant(of: gammaRow, matching: find.text('Gamma')),
        findsOneWidget,
      );
      expect(
        find.byKey(ValueKey(AccountViewKeyValues.rowUpgrade('acp', 'gamma'))),
        findsOneWidget,
      );
      await tester.tap(
        find.byKey(ValueKey(AccountViewKeyValues.rowUpgrade('acp', 'gamma'))),
      );
      await tester.pump();
      expect(h.acp.starts, hasLength(1));

      // Upgrading progress shows cancel button; tapping it invokes cancelPreparation.
      h.acp.install.publish(
        AccountResource(
          stamp: vmStamp,
          value: const AcpInstallSnapshotView(
            revision: 2,
            updatedAt: 12,
            installations: [
              AcpInstallEntryView(
                provider: AcpProviderView.antigravity,
                state: AcpDownloadingState(
                  operationId: 'up-152',
                  release: release152,
                  progress: AcpInstallProgressView(
                    completedBytes: 2048,
                    totalBytes: 4096,
                    bytesPerSecond: 1024,
                  ),
                ),
                installed: installed145,
                update: AcpInstallUpdateAvailableState(
                  checkedAt: 10,
                  latest: release152,
                ),
              ),
            ],
          ),
        ),
      );
      await tester.pump();
      expect(
        find.byKey(
          ValueKey(AccountViewKeyValues.rowCancelUpgrade('acp', 'gamma')),
        ),
        findsOneWidget,
      );
      final cancelFinder = find.byKey(
        ValueKey(AccountViewKeyValues.rowCancelUpgrade('acp', 'gamma')),
      );
      await tester.tap(cancelFinder);
      await tester.pump();
      expect(h.acp.cancels, hasLength(1));
      h.acp.cancels.single.complete(h.acp.install.value.value!);
      h.acp.starts.single.complete(h.acp.install.value.value!);
      await tester.pumpAndSettle();

      // Pending switch state renders active-session hint.
      h.acp.install.publish(
        AccountResource(
          stamp: vmStamp,
          value: const AcpInstallSnapshotView(
            revision: 3,
            updatedAt: 15,
            installations: [
              AcpInstallEntryView(
                provider: AcpProviderView.antigravity,
                state: AcpInstallReadyState(
                  operationId: 'up-152',
                  server: installed152,
                ),
                installed: installed152,
                update: AcpInstallUpdateUpToDateState(
                  checkedAt: 15,
                  latestVersion: '1.5.2',
                ),
              ),
            ],
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        find.descendant(
          of: gammaRow,
          matching: find.text(
            AppLocalizationsEn().acpUpgradePendingSwitch('1.5.2'),
          ),
        ),
        findsOneWidget,
      );
    },
  );

  testWidgets(
    'AcpAccountPanel keeps single unique keys when AcpManagedVersionCard is shown',
    (tester) async {
      final actions = <AcpAccountAction>[];
      Widget panelFor(
        AcpCardUpgradePresentation upgrade,
        List<AcpAccountAction> availableActions,
      ) => MaterialApp(
        locale: const Locale('en'),
        theme: pureStudioTheme(locale: const Locale('en')),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        home: Scaffold(
          body: SingleChildScrollView(
            child: AcpAccountPanel(
              value: AcpAccountPresentation(
                phase: AcpPresentationPhase.connected,
                status: 'Connected',
                primaryAction: availableActions.firstOrNull,
                availableActions: availableActions,
                upgrade: upgrade,
              ),
              onAction: actions.add,
              onLoginMethodChanged: (_) {},
            ),
          ),
        ),
      );

      await tester.pumpWidget(
        panelFor(
          const AcpCardUpgradePresentation(
            phase: AcpUpgradePhase.updateAvailable,
            installedVersion: '1.4.5',
            runningVersion: '1.4.5',
            latestVersion: '1.5.2',
            canUpgrade: true,
            canCheck: true,
          ),
          const [
            AcpAccountAction.upgrade,
            AcpAccountAction.checkUpdate,
            AcpAccountAction.check,
          ],
        ),
      );
      expect(
        find.byKey(ValueKey(AccountViewKeyValues.acpAction('upgrade'))),
        findsOneWidget,
      );
      expect(
        find.byKey(ValueKey(AccountViewKeyValues.acpAction('checkUpdate'))),
        findsOneWidget,
      );

      await tester.pumpWidget(
        panelFor(
          const AcpCardUpgradePresentation(
            phase: AcpUpgradePhase.incompatibleMajor,
            installedVersion: '1.5.2',
            runningVersion: '1.5.2',
            latestVersion: '2.0.0',
            canCheck: true,
          ),
          const [AcpAccountAction.checkUpdate, AcpAccountAction.check],
        ),
      );
      expect(
        find.byKey(ValueKey(AccountViewKeyValues.acpAction('checkUpdate'))),
        findsOneWidget,
      );

      await tester.pumpWidget(
        panelFor(
          const AcpCardUpgradePresentation(
            phase: AcpUpgradePhase.upgrading,
            installedVersion: '1.4.5',
            runningVersion: '1.4.5',
            latestVersion: '1.5.2',
            canCancel: true,
          ),
          const [AcpAccountAction.cancelPreparation, AcpAccountAction.check],
        ),
      );
      expect(
        find.byKey(
          ValueKey(AccountViewKeyValues.acpAction('cancelPreparation')),
        ),
        findsOneWidget,
      );
    },
  );

  testWidgets(
    'account rows open typed details and return with search and category intact',
    (tester) async {
      final h = AccountsVmHarness();
      h.acp.holdUsageRefreshRequests = true;
      addTearDown(() {
        h.dispose();
        for (final request in h.acp.usageRefreshRequests) {
          if (!request.completion.isCompleted) {
            request.completion.complete(AcpUsageRefreshDisposition.cancelled);
          }
        }
      });
      tester.view.physicalSize = const Size(1440, 900);
      tester.view.devicePixelRatio = 1;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      h.accounts.state.publish(
        AccountsState(
          stamp: vmStamp,
          templates: h.accounts.state.value.templates,
          accounts: [
            vmSummary(const NativeAccountIdentity('alpha'), name: 'Alpha'),
            vmSummary(
              const AcpAccountIdentity('gamma'),
              name: 'Gamma',
              queryUsage: true,
            ),
            vmSummary(
              const NativeAccountIdentity('paused'),
              name: 'Paused',
              nativeEnabled: false,
            ),
          ],
        ),
      );

      final navigated = <String>[];
      final router = GoRouter(
        initialLocation: '/settings/accounts',
        routes: [
          GoRoute(
            path: '/settings/accounts',
            builder: (context, state) =>
                const Scaffold(body: AccountsConnector(visible: true)),
            routes: [
              GoRoute(
                path: ':kind/:accountId',
                builder: (context, state) {
                  navigated.add(state.uri.toString());
                  return Scaffold(body: Text('Route ${state.uri}'));
                },
              ),
            ],
          ),
        ],
      );
      addTearDown(router.dispose);

      await tester.pumpWidget(
        UncontrolledProviderScope(
          container: h.container,
          child: MaterialApp.router(
            routerConfig: router,
            locale: const Locale('en'),
            theme: pureStudioTheme(locale: const Locale('en')),
            localizationsDelegates: AppLocalizations.localizationsDelegates,
            supportedLocales: AppLocalizations.supportedLocales,
          ),
        ),
      );
      await tester.pumpAndSettle();

      tester.view.physicalSize = const Size(1200, 360);
      await tester.pumpAndSettle();
      final initialRefreshes = h.usage.refreshes.length;
      final initialAcpRequests = h.acp.usageRefreshRequests.length;
      final alphaRow = find.byKey(
        ValueKey(AccountViewKeyValues.row('native', 'alpha')),
      );
      expect(alphaRow, findsOneWidget);
      for (final row in tester.widgetList(find.byType(AccountListItem))) {
        expect(
          tester.getSize(find.byWidget(row)).height,
          greaterThanOrEqualTo(88),
        );
      }

      // The parent list route keeps its scroll position while a card opens details.
      final gammaRow = find.byKey(
        ValueKey(AccountViewKeyValues.row('acp', 'gamma')),
      );
      final topBeforeScroll = tester.getTopLeft(gammaRow).dy;
      await tester.drag(
        find.byKey(const PageStorageKey<String>('accounts-list')),
        const Offset(0, -180),
      );
      await tester.pumpAndSettle();
      final listScrollable = tester.state<ScrollableState>(
        find.descendant(
          of: find.byKey(const PageStorageKey<String>('accounts-list')),
          matching: find.byType(Scrollable),
        ),
      );
      expect(listScrollable.position.pixels, greaterThan(0));
      await tester.ensureVisible(gammaRow);
      await tester.pumpAndSettle();
      expect(gammaRow.hitTestable(), findsOneWidget);
      final topBeforeDetails = tester.getTopLeft(gammaRow).dy;
      expect(topBeforeDetails, lessThan(topBeforeScroll));
      await tester.tap(gammaRow);
      await tester.pumpAndSettle();
      expect(navigated, ['/settings/accounts/acp/gamma']);
      router.pop();
      await tester.pumpAndSettle();
      expect(tester.getTopLeft(gammaRow).dy, closeTo(topBeforeDetails, 1));

      // Search and category also remain list-owned across the details route.
      await tester.enterText(find.byType(TextField), 'Gamma');
      await tester.pumpAndSettle();
      expect(find.byType(AccountListItem), findsOneWidget);
      expect(
        find.descendant(of: gammaRow, matching: find.text('Gamma')),
        findsOneWidget,
      );
      await tester.tap(
        find.byKey(ValueKey(AccountViewKeyValues.categoryChip('unknown'))),
      );
      await tester.pumpAndSettle();
      expect(find.byType(AccountListItem), findsOneWidget);

      await tester.tap(gammaRow);
      await tester.pumpAndSettle();
      expect(navigated, [
        '/settings/accounts/acp/gamma',
        '/settings/accounts/acp/gamma',
      ]);
      expect(find.text('Route /settings/accounts/acp/gamma'), findsOneWidget);

      router.pop();
      await tester.pumpAndSettle();
      expect(find.byType(AccountListItem), findsOneWidget);
      expect(
        find.descendant(of: gammaRow, matching: find.text('Gamma')),
        findsOneWidget,
      );
      expect(find.byType(TextField), findsOneWidget);
      expect(
        tester.widget<TextField>(find.byType(TextField)).controller?.text,
        'Gamma',
      );
      expect(
        tester
            .widget<ChoiceChip>(
              find.byKey(
                ValueKey(AccountViewKeyValues.categoryChip('unknown')),
              ),
            )
            .selected,
        isTrue,
      );
      expect(h.usage.refreshes, hasLength(initialRefreshes));
      expect(h.acp.usageRefreshRequests, hasLength(initialAcpRequests));
      expect(tester.takeException(), isNull);
    },
  );
}
