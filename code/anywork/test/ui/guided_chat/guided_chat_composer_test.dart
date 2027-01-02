import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/conversation/composer/composer.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/accounts_ports.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter/services.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/pump_client_future.dart';
import '../../support/recording_demo_transport.dart';
import '../../support/test_app_lifecycle.dart';
import '../../support/test_statistics_feed.dart';

void main() {
  testWidgets(
    'model entry and Send/Enter share account setup without dispatching',
    (tester) async {
      final fixture = await _mount(tester);
      final input = find.byKey(StudioDriverKeys.composerInput);
      final send = find.byKey(StudioDriverKeys.composerSubmit);
      final model = find.byKey(StudioDriverKeys.model);
      final l10n = tester.element(input).l10n;
      expect(find.text(l10n.setupAddAccount), findsOneWidget);
      expect(find.byKey(StudioDriverKeys.reasoningEffortLabel), findsNothing);
      expect(send, findsNothing, reason: 'An empty draft cannot activate Send');

      await tester.tap(model);
      await tester.pumpAndSettle();
      expect(find.byKey(_editorKey), findsOneWidget);
      fixture.router.pop();
      await tester.pumpAndSettle();

      await tester.enterText(input, 'Keep the first line');
      await tester.sendKeyDownEvent(LogicalKeyboardKey.shiftLeft);
      await tester.sendKeyEvent(LogicalKeyboardKey.enter);
      await tester.sendKeyUpEvent(LogicalKeyboardKey.shiftLeft);
      await tester.pump();
      expect(
        tester.widget<TextField>(input).controller!.text,
        'Keep the first line\n',
      );
      expect(find.byKey(_editorKey), findsNothing);

      await tester.tap(send);
      await tester.pumpAndSettle();
      expect(find.byKey(_editorKey), findsOneWidget);
      fixture.router.pop();
      await tester.pumpAndSettle();
      expect(
        tester.widget<TextField>(input).controller!.text,
        'Keep the first line\n',
      );

      await tester.showKeyboard(input);
      await tester.testTextInput.receiveAction(TextInputAction.send);
      await tester.pumpAndSettle();
      expect(find.byKey(_editorKey), findsOneWidget);
      expect(fixture.transport.requests, isEmpty);
      expect(fixture.graph.client.drafts.startDraft.state.locked, isFalse);
    },
  );

  testWidgets(
    'saving opens fresh model choices, then returns without sending',
    (tester) async {
      final fixture = await _mount(tester);
      final input = find.byKey(StudioDriverKeys.composerInput);
      final send = find.byKey(StudioDriverKeys.composerSubmit);
      final l10n = tester.element(input).l10n;
      await tester.enterText(input, 'Do not send on save');
      await tester.pumpAndSettle();
      await tester.tap(send);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(_saveKey));
      await tester.pumpAndSettle();

      final search = find.byKey(const ValueKey('guided-chat-model-search'));
      final option = find.byKey(
        StudioDriverKeys.modelOption(_newAccount.accountId, _model.modelId),
      );
      expect(search, findsOneWidget);
      expect(option, findsOneWidget);
      expect(fixture.transport.requests, isEmpty);
      await tester.enterText(search, 'no matching model');
      await tester.pumpAndSettle();
      expect(option, findsNothing);
      expect(find.text(l10n.composerModelSearchEmpty), findsOneWidget);
      expect(find.text(l10n.setupAddAccount), findsNothing);

      await tester.enterText(search, _model.displayName);
      await tester.pumpAndSettle();
      await tester.tap(option);
      await tester.pumpAndSettle();
      expect(search, findsNothing);
      expect(find.byKey(StudioDriverKeys.reasoningEffortLabel), findsOneWidget);
      expect(
        tester.widget<TextField>(input).controller!.text,
        'Do not send on save',
      );
      expect(fixture.transport.requests, isEmpty);
      await tester.tap(send);
      await pumpClientUntil(
        tester,
        () => fixture.transport.requests.isNotEmpty,
        'explicit Native dispatch',
      );
      expect(
        fixture.transport.requests.single.route.accountId,
        _newAccount.accountId,
      );
      expect(fixture.transport.requests.single.route.modelId, _model.modelId);
      expect(fixture.transport.requests.single.text, 'Do not send on save');
    },
  );
}

Future<({AppGraph graph, GoRouter router, _Transport transport})> _mount(
  WidgetTester tester,
) async {
  tester.view.physicalSize = const Size(1280, 960);
  tester.view.devicePixelRatio = 1;
  addTearDown(tester.view.resetPhysicalSize);
  addTearDown(tester.view.resetDevicePixelRatio);
  final transport = _Transport();
  final graph = testAppGraph(
    transport: transport,
    statisticsFeed: const TestStatisticsFeedPort(),
    clientId: 'guided-chat-composer',
  );
  AccountDemand? accountDemand;
  final router = GoRouter(
    routes: [
      GoRoute(
        path: '/',
        builder: (context, _) => Scaffold(
          body: Composer(
            target: ComposerTarget.start(
              workspaceId: graph.client.selection.state.selectedProjectId!,
            ),
          ),
        ),
      ),
      GoRoute(
        path: '/settings/accounts/new',
        builder: (context, _) => Scaffold(
          key: _editorKey,
          body: TextButton(
            key: _saveKey,
            onPressed: () {
              _publishSavedAccount(graph);
              context.pop(_newAccount.accountId);
            },
            child: const Text('Save fixture account'),
          ),
        ),
      ),
    ],
  );
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    router.dispose();
    if (accountDemand case final demand?) {
      await pumpClientFuture(
        tester,
        demand.release(),
        'release account observation',
      );
    }
    final report = await pumpClientFuture(
      tester,
      graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
      'close guided chat graph',
    );
    expect(report.complete, isTrue, reason: '${report.unresolved}');
  });
  await pumpClientFuture(tester, graph.client.bootstrap(), 'bootstrap');
  final project = graph.client.project.state.projects!.values.firstWhere(
    (project) => !project.isStandalone && project.sshAlias == null,
  );
  graph.client.selection.selectProject(project.id);
  accountDemand = graph.accounts.observeSummaries();
  await pumpClientFuture(
    tester,
    graph.accounts.state.waitFor((state) => state.loaded),
    'read account baseline',
  );
  _publishAccounts(graph, const []);
  await tester.pumpWidget(
    ProviderScope(
      overrides: [appGraphProvider.overrideWithValue(graph)],
      child: MaterialApp.router(
        theme: pureStudioTheme(),
        locale: const Locale('en'),
        localizationsDelegates: AppLocalizations.localizationsDelegates,
        supportedLocales: AppLocalizations.supportedLocales,
        routerConfig: router,
      ),
    ),
  );
  await tester.pumpAndSettle();
  return (graph: graph, router: router, transport: transport);
}

void _publishSavedAccount(AppGraph graph) {
  _publishAccounts(graph, const [
    AccountSummary(
      identity: _newAccount,
      name: 'New fixture account',
      isDefault: false,
      nativeEnabled: true,
      credentialReady: true,
      capabilities: AccountCapabilities(
        setDefault: true,
        edit: true,
        remove: true,
        queryUsage: false,
        syncModels: false,
        editModels: true,
        acpAuth: false,
      ),
    ),
  ]);
  final stamp = graph.accounts.state.value.stamp!;
  graph.accountDomains.acceptFrame(
    AccountModelsFrame(
      ResourceStamp(
        resourceKey: 'model-catalog',
        ownerEpoch: stamp.ownerEpoch,
        revision: stamp.revision,
      ),
      _newAccount,
      AccountModelCatalog(
        identity: _newAccount,
        models: const [_model],
        status: const ModelCatalogStatusView(),
      ),
    ),
  );
}

void _publishAccounts(AppGraph graph, List<AccountSummary> accounts) {
  final stamp = graph.accounts.state.value.stamp!;
  graph.accountDomains.acceptFrame(
    AccountSummariesFrame(
      ResourceStamp(
        resourceKey: stamp.resourceKey,
        ownerEpoch: stamp.ownerEpoch,
        revision: stamp.revision + 1,
      ),
      accounts,
    ),
  );
}

class _Transport extends RecordingDemoTransport {
  final requests = <({ModeModelRouteView route, String text})>[];

  @override
  Stream<NewThreadStartEvent> startNewThread(
    String workspaceId,
    StudioPromptInput input,
    ThreadModeId mode, {
    required ModeModelRouteView route,
    String? serviceTier,
    required DelegationMode delegationMode,
    required DelegationPreference delegationPreference,
    String? workspaceMode,
    String? worktreeBaseRef,
  }) async* {
    requests.add((route: route, text: input.text));
    yield const NewThreadStartFailed(
      StudioFailure(
        code: StudioFailureCode.invalidArgument,
        message: 'Fixture rejects after explicit dispatch',
        retryable: false,
        correlationId: 'guided-chat-composer',
      ),
    );
  }
}

const _editorKey = ValueKey('guided-chat-fixture-editor');
const _saveKey = ValueKey('guided-chat-fixture-save');
const _newAccount = NativeAccountIdentity('guided-chat-fixture-account');
const _model = AccountModelView(
  modelId: 'guided-chat-fixture-model',
  displayName: 'Fixture chat model',
  reasoningEfforts: [],
  typeSupport: [ModelTypeSupportView(modelType: ModelType.text)],
);
