import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/speech_settings_navigation.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/settings_store.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../../support/pump_client_future.dart';
import '../../support/recording_demo_transport.dart';
import '../../support/test_app_lifecycle.dart';
import '../../support/test_statistics_feed.dart';

void main() {
  testWidgets('创建账号后重读，只有明确选择所需服务才写设置并保留草稿', (tester) async {
    final transport = _SpeechTransport(
      accounts: [
        // Even an enabled account bearing a misleading name is not DeepSeek.
        _account('Not DeepSeek', protocol: 'open_ai', hasBearerToken: true),
      ],
    );
    final graph = await _startGraph(tester, transport);
    final router = _setupRouter(transport);
    await tester.pumpWidget(
      _host(graph, router, general: const GeneralSettingsView()),
    );
    await tester.enterText(find.byKey(_draftKey), 'Unsaved draft');
    final l10n = _strings(tester);

    await tester.tap(find.byKey(_inputKey));
    await tester.pumpAndSettle();
    expect(find.text(l10n.setupSpeechInput), findsOneWidget);
    expect(find.text(l10n.setupReadAloud).hitTestable(), findsNothing);
    expect(find.text(l10n.setupAddDeepSeek), findsOneWidget);
    expect(find.text('Not DeepSeek'), findsNothing);
    expect(transport.commands, isEmpty);

    await tester.tap(find.text(l10n.setupAddDeepSeek));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog, skipOffstage: false), findsNothing);
    expect(
      router.state.uri,
      Uri.parse(
        const AccountCreateRoute($extra: true, deepSeek: true).location,
      ),
    );
    expect(transport.commands, isEmpty);
    final readsBeforeSave = transport.reads;
    await tester.tap(find.byKey(_saveAccountKey));
    await tester.pumpAndSettle();

    final microphone = find.text(
      '${l10n.settingsSpeechRecognitionService} · Work account',
    );
    expect(microphone.hitTestable(), findsOneWidget);
    expect(find.textContaining('Narrator account').hitTestable(), findsNothing);
    expect(find.text(l10n.setupAddDeepSeek), findsNothing);
    expect(transport.reads, readsBeforeSave + 1);
    expect(transport.commands, isEmpty);

    final save = Completer<void>();
    transport.nextWrite = save.future;
    await tester.tap(microphone);
    await pumpClientUntil(
      tester,
      () => transport.commands.isNotEmpty,
      'save voice choice',
    );
    await tester.pumpAndSettle();
    expect(microphone.hitTestable(), findsNothing);
    expect(
      tester
          .widget<TextButton>(
            find.widgetWithText(TextButton, l10n.commonCancel),
          )
          .onPressed,
      isNull,
    );
    await tester.tapAt(const Offset(4, 4));
    await tester.pumpAndSettle();
    expect(find.byType(AlertDialog), findsOneWidget);
    save.complete();
    await tester.pumpAndSettle();
    expect(
      transport.commands.single,
      isA<GeneralSpeechInputAccountCommand>().having(
        (command) => command.value,
        'explicit account',
        'new-account',
      ),
    );
    expect(find.byType(AlertDialog), findsNothing);
    expect(router.state.uri.path, '/');
    expect(find.text('Unsaved draft'), findsOneWidget);
    expect(transport.feeds, isEmpty);
    expect(tester.takeException(), isNull);
  });

  testWidgets('读取失败可重试，区分载入与缺 Key，失效选择可清除', (tester) async {
    final transport = _SpeechTransport(
      accounts: [
        _account('Account missing a key', id: 'broken-account'),
        _account('Disabled alternative', id: 'other', enabled: false),
      ],
    );
    final graph = await _startGraph(tester, transport);
    final router = _setupRouter(transport);
    await tester.pumpWidget(
      _host(
        graph,
        router,
        general: const GeneralSettingsView(
          readAloudAccountId: 'broken-account',
        ),
      ),
    );
    final l10n = _strings(tester);
    final firstRead = Completer<void>();
    transport.nextRead = firstRead.future;
    await tester.tap(find.byKey(_readAloudKey));
    await tester.pumpAndSettle();
    expect(find.text(l10n.setupLoading), findsOneWidget);
    expect(find.text(l10n.setupAddDeepSeek), findsNothing);
    expect(transport.commands, isEmpty);

    firstRead.completeError(StateError('configured test read failure'));
    await tester.pumpAndSettle();
    expect(find.text(l10n.settingsStateUnavailable), findsOneWidget);
    expect(find.text(l10n.setupAddDeepSeek), findsNothing);
    final failedReadCount = transport.reads;
    await tester.tap(find.text(l10n.setupRetry));
    await tester.pumpAndSettle();

    // The returned revision is authoritative. Its stale selection still
    // points at the account that this fixture asks the user to repair.
    expect(transport.reads, failedReadCount + 1);
    expect(find.text(l10n.setupReadAloud), findsOneWidget);
    expect(find.text(l10n.setupModelUnavailable), findsOneWidget);
    expect(find.text(l10n.setupAddKey), findsOneWidget);
    expect(find.text('Account missing a key'), findsOneWidget);
    expect(find.text('Disabled alternative'), findsNothing);
    expect(transport.commands, isEmpty);
    await tester.tap(find.text(l10n.setupClear));
    await pumpClientUntil(
      tester,
      () => transport.commands.isNotEmpty,
      'clear stale choice',
    );
    await tester.pumpAndSettle();
    expect(
      transport.commands.single,
      isA<GeneralReadAloudAccountCommand>().having(
        (command) => command.value,
        'clear',
        isNull,
      ),
    );
    expect(router.state.uri.path, '/');
  });

  testWidgets('停用账号只给启用入口，不作为模型候选或自动更改', (tester) async {
    final transport = _SpeechTransport(
      accounts: [
        _account('Disabled DeepSeek', enabled: false, hasBearerToken: true),
        _account(
          'Unrelated account',
          protocol: 'open_ai',
          hasBearerToken: true,
        ),
      ],
    );
    final graph = await _startGraph(tester, transport);
    final router = _setupRouter(transport);
    await tester.pumpWidget(
      _host(graph, router, general: const GeneralSettingsView()),
    );
    final l10n = _strings(tester);
    await tester.tap(find.byKey(_readAloudKey));
    await tester.pumpAndSettle();
    expect(find.text(l10n.setupEnableAccount), findsOneWidget);
    expect(find.text('Disabled DeepSeek'), findsOneWidget);
    expect(find.text('Unrelated account'), findsNothing);
    expect(find.text(l10n.setupAddDeepSeek), findsNothing);
    expect(transport.commands, isEmpty);
  });

  testWidgets('失效的朗读选择已有备选时直接展示，不导向账号修复', (tester) async {
    final transport = _SpeechTransport(accounts: []);
    final graph = await _startGraph(tester, transport);
    final router = _setupRouter(transport);
    await tester.pumpWidget(
      _host(
        graph,
        router,
        general: const GeneralSettingsView(
          readAloudAccountId: 'gone',
          speechInputOptions: [
            SpeechOptionView(
              accountId: 'input',
              accountName: 'Microphone only',
            ),
          ],
          readAloudOptions: [
            SpeechOptionView(
              accountId: 'output',
              accountName: 'Backup account',
            ),
          ],
        ),
      ),
    );
    final l10n = _strings(tester);
    final reads = transport.reads;
    await tester.tap(find.byKey(_readAloudKey));
    await tester.pumpAndSettle();
    expect(find.text(l10n.setupModelUnavailable), findsOneWidget);
    expect(find.text(l10n.setupClear), findsOneWidget);
    expect(
      find.text('${l10n.settingsSpeechSynthesisService} · Backup account'),
      findsOneWidget,
    );
    expect(find.textContaining('Microphone only'), findsNothing);
    expect(find.text(l10n.setupAddDeepSeek), findsNothing);
    expect(transport.reads, reads);
    expect(transport.commands, isEmpty);
  });
}

Future<AppGraph> _startGraph(
  WidgetTester tester,
  _SpeechTransport transport,
) async {
  final graph = testAppGraph(
    transport: transport,
    statisticsFeed: const TestStatisticsFeedPort(),
    clientId: 'guided-speech',
  );
  await pumpClientFuture(tester, graph.initialize(), 'initialize speech setup');
  addTearDown(() async {
    await tester.pumpWidget(const SizedBox.shrink());
    final close = await pumpClientFuture(
      tester,
      graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
      'close speech setup graph',
    );
    expect(close.complete, isTrue);
  });
  return graph;
}

GoRouter _setupRouter(_SpeechTransport transport) {
  final createPath = Uri.parse(const AccountCreateRoute().location).path;
  final router = GoRouter(
    routes: [
      GoRoute(path: '/', builder: (context, state) => const _DraftPage()),
      GoRoute(
        path: createPath,
        builder: (context, state) => Scaffold(
          body: Center(
            child: TextButton(
              key: _saveAccountKey,
              onPressed: () {
                // The setup entry is implemented by the accounts module.
                // Simulate its successful save and the resulting server view.
                transport.accounts = [
                  _account(
                    'Work account',
                    id: 'new-account',
                    hasBearerToken: true,
                  ),
                ];
                transport.speechOptions = const GeneralSettingsView(
                  speechInputOptions: [
                    SpeechOptionView(
                      accountId: 'new-account',
                      accountName: 'Work account',
                    ),
                  ],
                  readAloudOptions: [
                    SpeechOptionView(
                      accountId: 'other-option',
                      accountName: 'Narrator account',
                    ),
                  ],
                );
                context.pop('new-account');
              },
              child: const Text('Save test account'),
            ),
          ),
        ),
      ),
    ],
  );
  addTearDown(router.dispose);
  return router;
}

Widget _host(
  AppGraph graph,
  GoRouter router, {
  required GeneralSettingsView general,
}) {
  final canonical = SettingsStateSnapshot(general: general);
  return UncontrolledProviderScope(
    container: ProviderContainer.test(
      overrides: [
        appGraphProvider.overrideWithValue(graph),
        settingsStoreProvider.overrideWithValue(
          SettingsStoreState(canonical: canonical),
        ),
      ],
    ),
    child: MaterialApp.router(
      routerConfig: router,
      locale: const Locale('en'),
      theme: pureStudioTheme(),
      localizationsDelegates: AppLocalizations.localizationsDelegates,
      supportedLocales: AppLocalizations.supportedLocales,
    ),
  );
}

AppLocalizations _strings(WidgetTester tester) =>
    AppLocalizations.of(tester.element(find.byKey(_draftKey)));

class _DraftPage extends StatelessWidget {
  const _DraftPage();

  @override
  Widget build(BuildContext context) => Scaffold(
    body: Column(
      children: [
        const TextField(key: _draftKey),
        TextButton(
          key: _inputKey,
          onPressed: () => openSpeechSettings(context, readAloud: false),
          child: const Text('Microphone'),
        ),
        TextButton(
          key: _readAloudKey,
          onPressed: () => openSpeechSettings(context, readAloud: true),
          child: const Text('Speaker'),
        ),
      ],
    ),
  );
}

class _SpeechTransport extends RecordingDemoTransport {
  _SpeechTransport({required this.accounts});

  List<AccountSettingsView> accounts;
  GeneralSettingsView speechOptions = const GeneralSettingsView();
  Future<void>? nextRead;
  Future<void>? nextWrite;
  int reads = 0;
  final commands = <SettingsFieldCommand>[];

  @override
  Future<SettingsStateSnapshot> readSettingsState() async {
    reads++;
    final gate = nextRead;
    nextRead = null;
    await gate;
    final snapshot = await super.readSettingsState();
    return SettingsStateSnapshot(
      revision: snapshot.revision,
      modelCatalogRevision: snapshot.modelCatalogRevision,
      accounts: accounts,
      general: GeneralSettingsView(
        speechInputAccountId: snapshot.general.speechInputAccountId,
        readAloudAccountId:
            snapshot.general.readAloudAccountId ??
            accounts
                .where((account) => account.id == 'broken-account')
                .firstOrNull
                ?.id,
        speechInputOptions: speechOptions.speechInputOptions,
        readAloudOptions: speechOptions.readAloudOptions,
      ),
    );
  }

  @override
  Future<SettingsCommandReply> applySettingsField(
    SettingsFieldCommand command, {
    required OperationId operationId,
  }) async {
    commands.add(command);
    final gate = nextWrite;
    nextWrite = null;
    await gate;
    return super.applySettingsField(command, operationId: operationId);
  }
}

AccountSettingsView _account(
  String name, {
  String id = 'account',
  String protocol = 'deep_seek',
  bool enabled = true,
  bool hasBearerToken = false,
}) => AccountSettingsView(
  id: id,
  protocol: protocol,
  name: name,
  enabled: enabled,
  hasBearerToken: hasBearerToken,
  baseUrl: '',
  defaultModelId: '',
  models: const [],
  status: '',
  usageLabel: '',
);

const _draftKey = ValueKey('draft');
const _inputKey = ValueKey('microphone');
const _readAloudKey = ValueKey('speaker');
const _saveAccountKey = ValueKey('save-test-account');
