import 'package:anywork/src/features/settings/bots/bots.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:anywork_previews/src/features/settings/bots/previews/bots_preview_fixtures.dart';
import 'package:anywork_previews/src/features/settings/bots/previews/bots_preview_host.dart';
import 'package:anywork_previews/src/features/settings/bots/previews/bots_previews.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

const _longModel =
    'organization/research-and-operations/'
    'long-model-identifier-with-release-and-context-window-details';

void main() {
  testWidgets('long model and overview search survive a short-window resize', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(420, 520);
    addTearDown(tester.view.reset);
    const bot = BotSnapshot(
      id: 'short-window-bot',
      name: '研发与发布助手 / Research and Release',
      workspaceId: 'synthetic-project',
      appId: 'cli_synthetic_short_window',
      platform: BotPlatform.feishuChina,
      enabled: true,
      toolsEnabled: true,
      modelRoute: BotModelRoute(accountId: 'synthetic', modelId: _longModel),
      configRevision: 1,
      trustedOpenIds: [],
      trustedChatIds: [],
      connection: BotConnectionConnected(),
      credential: BotCredentialAvailability.stored,
      pairing: [],
      canChangeAppId: false,
      createdAt: 1776000000,
      updatedAt: 1776000000,
    );
    final selected = <String>[];
    await tester.pumpWidget(
      botsPreviewHost(
        (record) => BotsOverviewPreviewScenario(
          snapshot: const BotsStateSnapshot(
            revision: 1,
            updatedAt: 1776000000,
            bots: [bot],
          ),
          record: record,
          onSelectBot: selected.add,
        ),
        scenarioIdentity: 'test-overview-short',
        textScale: 1.5,
      ),
    );
    await tester.pumpAndSettle();
    final row = find.byKey(StudioDriverKeys.botsRow(bot.id));
    await tester.ensureVisible(row);
    expect(find.text(_longModel), findsOneWidget);
    expect(tester.takeException(), isNull);
    await tester.tap(row);
    expect(selected, [bot.id]);
    final search = find.byKey(StudioDriverKeys.botsFilter);
    await tester.ensureVisible(search);
    await tester.enterText(search, 'cli_synthetic');
    await tester.pumpAndSettle();
    tester.view.physicalSize = const Size(900, 560);
    await tester.pumpAndSettle();
    tester.view.physicalSize = const Size(380, 520);
    await tester.pumpAndSettle();
    expect(tester.widget<TextField>(search).controller!.text, 'cli_synthetic');
    expect(row, findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('manual setup keeps draft and save operable at 1.5x text', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(380, 520);
    addTearDown(tester.view.reset);
    await tester.pumpWidget(botsSetupManualShortPreview());
    await tester.pumpAndSettle();
    final name = find.byKey(StudioDriverKeys.botsName, skipOffstage: false);
    await tester.ensureVisible(name);
    await tester.pumpAndSettle();
    expect(name.hitTestable(), findsOneWidget);
    await tester.enterText(name, 'Synthetic release helper');
    await tester.pumpAndSettle();
    final risk = find.descendant(
      of: find.byKey(StudioDriverKeys.botsRiskAck, skipOffstage: false),
      matching: find.byType(Switch, skipOffstage: false),
      skipOffstage: false,
    );
    final save = find.byKey(StudioDriverKeys.botsSave, skipOffstage: false);
    await _revealAndTap(tester, risk);
    expect(tester.widget<FilledButton>(save).onPressed, isNull);
    await _revealAndTap(tester, risk);
    await _revealAndTap(tester, save);
    expect(find.text('save manual bot'), findsOneWidget);
    tester.view.physicalSize = const Size(900, 560);
    await tester.pumpAndSettle();
    tester.view.physicalSize = const Size(380, 520);
    await tester.pumpAndSettle();
    expect(
      tester.widget<TextField>(name).controller!.text,
      'Synthetic release helper',
    );
    expect(tester.widget<FilledButton>(save).onPressed, isNotNull);
    expect(tester.takeException(), isNull);
  });

  testWidgets('long receipt operation ID can be copied in a short window', (
    tester,
  ) async {
    tester.view.devicePixelRatio = 1;
    tester.view.physicalSize = const Size(420, 520);
    addTearDown(tester.view.reset);
    const operationId =
        'synthetic-operation-'
        '0123456789abcdef-0123456789abcdef-0123456789abcdef';
    final copied = <String>[];
    final draft = TextEditingController(text: 'Synthetic message');
    addTearDown(draft.dispose);
    await tester.pumpWidget(
      botsPreviewHost(
        (_) => BotPlatformToolsView(
          bot: BotsPreviewFixtures.healthyBot,
          chatId: BotsPreviewFixtures.conversations.first.chatId,
          conversation: BotsPreviewFixtures.conversations.first,
          messagePage: BotsPreviewFixtures.messagePage,
          messagesLoading: false,
          messageError: null,
          latestSend: BotSendResult(
            operationId: operationId,
            botId: BotsPreviewFixtures.healthyBot.id,
            chatId: BotsPreviewFixtures.conversations.first.chatId,
            status: BotSendStatus.partial,
            segments: const [],
            receipt: StudioCommandReceipt(
              operationId: const OperationId(operationId),
              disposition: CommitDisposition.applied,
              targets: const [],
              effect: EffectPoint.immediate,
              effective: true,
              durable: true,
            ),
          ),
          sendController: draft,
          canOpenFeishu: true,
          busy: false,
          onBack: () {},
          onRefreshMessages: () {},
          onLoadMoreMessages: (_) {},
          onDraftChanged: (_) {},
          onSend: () {},
          onOpenConsole: () {},
          onOpenChat: () {},
          onCopy: (text) async => copied.add(text),
        ),
        scenarioIdentity: 'test-platform-short',
        locale: const Locale('en'),
        textScale: 1.5,
      ),
    );
    await tester.pumpAndSettle();
    final pane = find.descendant(
      of: find.byKey(const ValueKey('settings-pane-scroll')),
      matching: find.byType(Scrollable),
    );
    await tester.scrollUntilVisible(
      find.text(operationId),
      200,
      scrollable: pane,
    );
    await tester.pumpAndSettle();
    final copy = find.ancestor(
      of: find.text(operationId),
      matching: find.byWidgetPredicate((widget) => widget is TextButton),
    );
    expect(tester.takeException(), isNull);
    await _revealAndTap(tester, copy);
    expect(copied, [operationId]);
    expect(tester.takeException(), isNull);
    // Dispose the copy-feedback timer before the test clock is released.
    await tester.pumpWidget(const SizedBox.shrink());
  });
}

Future<void> _revealAndTap(WidgetTester tester, Finder control) async {
  await tester.ensureVisible(control);
  await tester.pumpAndSettle();
  expect(control.hitTestable(), findsOneWidget);
  await tester.tap(control);
  await tester.pumpAndSettle();
}
