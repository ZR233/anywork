import 'dart:convert';

import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/bots/bots.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

Widget _host(
  Widget child, {
  Size size = const Size(1024, 900),
  double textScale = 1,
  bool outerNavigator = false,
}) {
  final app = MaterialApp(
    locale: const Locale('zh'),
    theme: pureStudioTheme(locale: const Locale('zh')),
    localizationsDelegates: [
      AppLocalizations.delegate,
      ...GlobalMaterialLocalizations.delegates,
    ],
    supportedLocales: AppLocalizations.supportedLocales,
    builder: (context, child) => MediaQuery(
      data: MediaQuery.of(context)
          .copyWith(textScaler: TextScaler.linear(textScale)),
      child: child!,
    ),
    home: MediaQuery(
      data: MediaQueryData(size: size),
      child: Scaffold(body: child),
    ),
  );
  return outerNavigator ? MaterialApp(home: app) : app;
}

BotSnapshot _sampleBot({
  String id = 'bot-1',
  String name = '研发助手',
  String appId = 'cli_a782f9c4e1201',
  String workspaceId = 'proj-1',
  bool enabled = true,
  BotConnectionState connection = const BotConnectionConnected(),
  BotCredentialAvailability credential = BotCredentialAvailability.stored,
  BotModelRoute? modelRoute = const BotModelRoute(
    accountId: 'acc-1',
    modelId: 'gpt-5.4',
  ),
  List<BotPairingRequest> pairing = const [],
  List<String> trustedOpenIds = const ['ou_trusted_1'],
  List<String> trustedChatIds = const ['oc_group_1'],
  BotDiagnostic? diagnostic,
  bool canChangeAppId = false,
}) {
  return BotSnapshot(
    id: id,
    name: name,
    workspaceId: workspaceId,
    appId: appId,
    platform: BotPlatform.feishuChina,
    enabled: enabled,
    toolsEnabled: true,
    modelRoute: modelRoute,
    workspacePath: '/tmp/bots/$id',
    configRevision: 2,
    trustedOpenIds: trustedOpenIds,
    trustedChatIds: trustedChatIds,
    connection: connection,
    credential: credential,
    pairing: pairing,
    diagnostic: diagnostic,
    canChangeAppId: canChangeAppId,
    createdAt: 1776000000,
    updatedAt: 1776000000,
  );
}

void main() {
  testWidgets(
    'BotDeleteDialog keeps long target and dangerous action usable at narrow width and large text',
    (tester) async {
      tester.view.physicalSize = const Size(360, 640);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);
      const name = '研发与线上故障响应助手 · Research / Operations / Release';
      bool? confirmed;
      await tester.pumpWidget(
        _host(
          Builder(
            builder: (context) => TextButton(
              onPressed: () async {
                confirmed = await showDialog<bool>(
                  context: context,
                  builder: (_) => const BotDeleteDialog(name: name),
                );
              },
              child: const Text('open'),
            ),
          ),
          size: const Size(360, 640),
          textScale: 1.5,
        ),
      );
      await tester.tap(find.text('open'));
      await tester.pumpAndSettle();
      final dialog = find.byKey(StudioDriverKeys.botsDeleteDialog);
      expect(
        find.descendant(of: dialog, matching: find.textContaining(name)),
        findsOneWidget,
      );
      expect(tester.takeException(), isNull);
      final action = find.byKey(StudioDriverKeys.botsDeleteConfirm);
      await tester.ensureVisible(action);
      await tester.tap(action);
      await tester.pumpAndSettle();
      expect(confirmed, isTrue);
      expect(dialog, findsNothing);
    },
  );

  testWidgets(
    'BotsOverviewView shows empty onboarding options and filters by name or App ID',
    (tester) async {
      tester.view.physicalSize = const Size(1100, 900);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      var scanClicks = 0;
      var manualClicks = 0;
      final filter = TextEditingController();
      addTearDown(filter.dispose);

      await tester.pumpWidget(
        _host(
          BotsOverviewView(
            snapshot: const BotsStateSnapshot.empty(),
            busy: false,
            canOpenFeishu: true,
            filterController: filter,
            onFilterChanged: (_) {},
            onClearFilter: () {},
            onAddBot: () {},
            onStartScanSetup: () => scanClicks++,
            onStartManualSetup: () => manualClicks++,
            onSelectBot: (_) {},
            onRetryPending: (_) {},
            onCancelRegistration: (_) {},
            onOpenRegistrationLink: (_) {},
            onOpenRegistrationFeishu: (_) {},
            onCopyRegistrationLink: (_) async {},
          ),
        ),
      );
      await tester.pumpAndSettle();

      await tester.tap(find.text('生成飞书二维码'));
      await tester.tap(find.text('接入已有应用').last);
      expect(scanClicks, 1);
      expect(manualClicks, 1);

      final botA = _sampleBot(
        id: 'bot-a',
        name: '研发助手',
        appId: 'cli_dev_001',
        pairing: const [
          BotPairingRequest(
            requestId: 'req-1',
            botId: 'bot-a',
            openId: 'ou_new',
            displayName: '林晓',
            createdAt: 1776000000,
          ),
        ],
      );
      final botB = _sampleBot(
        id: 'bot-b',
        name: '值班告警',
        appId: 'cli_ops_999',
        modelRoute: null,
        connection: const BotConnectionDisabled(),
        credential: BotCredentialAvailability.missing,
      );

      String? selectedId;
      await tester.pumpWidget(
        _host(
          StatefulBuilder(
            builder: (context, setState) => BotsOverviewView(
              snapshot: BotsStateSnapshot(
                revision: 2,
                updatedAt: 1776000000,
                bots: [botA, botB],
              ),
              busy: false,
              canOpenFeishu: true,
              filterController: filter,
              onFilterChanged: (_) => setState(() {}),
              onClearFilter: () => setState(() => filter.clear()),
              onAddBot: () {},
              onStartScanSetup: () {},
              onStartManualSetup: () {},
              onSelectBot: (id) => selectedId = id,
              onRetryPending: (_) {},
              onCancelRegistration: (_) {},
              onOpenRegistrationLink: (_) {},
              onOpenRegistrationFeishu: (_) {},
              onCopyRegistrationLink: (_) async {},
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.text('1 个待批准'), findsOneWidget);
      expect(find.text('未选模型'), findsOneWidget);

      await tester.enterText(
        find.byKey(StudioDriverKeys.botsFilter),
        'cli_ops_999',
      );
      await tester.pumpAndSettle();

      expect(find.byKey(StudioDriverKeys.botsRow('bot-a')), findsNothing);
      expect(find.byKey(StudioDriverKeys.botsRow('bot-b')), findsOneWidget);

      await tester.tap(find.byKey(StudioDriverKeys.botsRow('bot-b')));
      expect(selectedId, 'bot-b');
    },
  );

  testWidgets(
    'BotSetupView enforces risk acknowledgement and copies official Feishu permissions JSON',
    (tester) async {
      tester.view.physicalSize = const Size(1000, 1400);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      final name = TextEditingController(text: '飞书测试');
      final appId = TextEditingController(text: 'cli_test_01');
      final secret = TextEditingController(text: 'sec_demo');
      addTearDown(() {
        name.dispose();
        appId.dispose();
        secret.dispose();
      });

      var manual = true;
      var riskAck = false;
      var saveCalls = 0;
      final copied = <String>[];

      await tester.pumpWidget(
        _host(
          StatefulBuilder(
            builder: (context, setState) => BotSetupView(
              manualMode: manual,
              onModeChanged: (v) => setState(() => manual = v),
              busy: false,
              modelConfigured: false,
              nameController: name,
              appIdController: appId,
              secretController: secret,
              riskAcknowledged: riskAck,
              onRiskChanged: (v) => setState(() => riskAck = v),
              onDraftChanged: () {},
              onStartScan: () {},
              onSaveManual: () => saveCalls++,
              onOpenConsole: () {},
              onBack: () {},
              onCopy: (text) async => copied.add(text),
            ),
          ),
          size: const Size(1000, 1400),
        ),
      );
      await tester.pumpAndSettle();

      final saveButton = find.byKey(StudioDriverKeys.botsSave);
      expect(tester.widget<FilledButton>(saveButton).onPressed, isNull);

      // Verify official Feishu long-connection order note is visible.
      expect(find.text('飞书要求本地长连接在线时，才可保存「使用长连接接收事件」'), findsOneWidget);

      await tester.tap(find.text('复制权限 JSON'));
      await tester.pump();
      expect(copied, hasLength(1));
      final decoded = jsonDecode(copied.single) as Map<String, dynamic>;
      final scopes = decoded['scopes'] as Map<String, dynamic>;
      expect(scopes['tenant'], equals(feishuRequiredTenantScopes));
      expect(scopes['user'], isEmpty);

      await tester.ensureVisible(find.text('复制事件名'));
      await tester.tap(find.text('复制事件名'));
      await tester.pump();
      expect(copied.last, feishuRequiredEvent);

      await tester.ensureVisible(find.byKey(StudioDriverKeys.botsRiskAck));
      await tester.tap(find.byKey(StudioDriverKeys.botsRiskAck));
      await tester.pumpAndSettle();

      expect(tester.widget<FilledButton>(saveButton).onPressed, isNotNull);
      await tester.ensureVisible(saveButton);
      await tester.tap(saveButton);
      expect(saveCalls, 1);

      // Flush transient copy timers.
      await tester.pump(const Duration(seconds: 2));
    },
  );

  testWidgets(
    'BotDetailsView renders diagnostics and pairing actions and keeps delete dialog in localized navigator',
    (tester) async {
      tester.view.physicalSize = const Size(1024, 1400);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      String? approvedOpenId;
      String? clearedOpenId;
      BotSnapshot? deletionTarget;
      final bot = _sampleBot(
        connection: const BotConnectionFailed(
          code: 'policy',
          message: 'denied',
          retryable: true,
          platformCode: '21001',
        ),
        credential: BotCredentialAvailability.sessionOnly,
        diagnostic: const BotDiagnostic(
          code: 'cleanup',
          message: '独立安全诊断提示',
          retryable: true,
        ),
        pairing: const [
          BotPairingRequest(
            requestId: 'pair-1',
            botId: 'bot-1',
            openId: 'ou_pending_user',
            displayName: '林晓',
            createdAt: 1776000000,
          ),
        ],
      );

      await tester.pumpWidget(
        _host(
          BotDetailsView(
            bot: bot,
            projects: const [
              StudioProject(
                id: 'proj-1',
                name: 'anywork-studio',
                path: '/tmp/proj-1',
              ),
            ],
            conversationPage: const BotConversationPage(
              botId: 'bot-1',
              conversations: [],
            ),
            conversationsLoading: false,
            conversationError: null,
            canOpenFeishu: true,
            busy: false,
            modelWidget: const Text('model-slot'),
            onBack: () {},
            onEdit: () {},
            onDelete: (target) async => deletionTarget = target,
            onEnabled: (_) {},
            onRetry: () {},
            onTools: (_) {},
            onTrustUser: (openId, trusted) {
              if (trusted) approvedOpenId = openId;
            },
            onClearPairingRequest: (openId) => clearedOpenId = openId,
            onTrustChat: (_, _) {},
            onLoadConversations: (_) {},
            onOpenConversation: (_) {},
            onOpenPlatformTools: (_) {},
            onOpenConsole: () {},
            onOpenBot: () {},
            onOpenBotBrowser: () {},
          ),
          size: const Size(1024, 1400),
          outerNavigator: true,
        ),
      );
      await tester.pumpAndSettle();

      expect(find.text('错误码 21001'), findsOneWidget);
      expect(find.text('凭据仅本次会话'), findsOneWidget);
      expect(
        find.byKey(StudioDriverKeys.botsDiagnostic('bot-1')),
        findsOneWidget,
      );
      expect(find.text('飞书接入清单'), findsOneWidget);

      await tester.tap(
        find.byKey(StudioDriverKeys.botsApproveUser('ou_pending_user')),
      );
      await tester.tap(
        find.byKey(StudioDriverKeys.botsClearPairing('ou_pending_user')),
      );
      expect(approvedOpenId, 'ou_pending_user');
      expect(clearedOpenId, 'ou_pending_user');

      final more = find.byKey(StudioDriverKeys.botsMore);
      await tester.ensureVisible(more);
      await tester.pumpAndSettle();
      final detailsContext = tester.element(more);
      final navigator = Navigator.of(detailsContext);
      final l10n = AppLocalizations.of(detailsContext);
      final colors = Theme.of(detailsContext).colorScheme;
      expect(
        navigator,
        isNot(same(Navigator.of(detailsContext, rootNavigator: true))),
      );
      await tester.tap(more);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(StudioDriverKeys.botsDelete));
      await tester.pumpAndSettle();
      final dialog = find.byKey(StudioDriverKeys.botsDeleteDialog);
      expect(dialog, findsOneWidget);
      final dialogContext = tester.element(dialog);
      expect(Navigator.of(dialogContext), same(navigator));
      expect(AppLocalizations.of(dialogContext), same(l10n));
      expect(Localizations.localeOf(dialogContext), const Locale('zh'));
      expect(Theme.of(dialogContext).colorScheme, colors);
      expect(find.text(l10n.botsDeleteConfigTitle(bot.name)), findsOneWidget);
      expect(tester.takeException(), isNull);
      await tester.tap(find.byKey(StudioDriverKeys.botsDeleteConfirm));
      await tester.pumpAndSettle();
      expect(dialog, findsNothing);
      expect(deletionTarget, same(bot));
    },
  );

  testWidgets(
    'BotEditorDialog locks App ID when immutable and clears secret when switch toggled',
    (tester) async {
      BotEdits? saved;
      final bot = _sampleBot(canChangeAppId: false);

      await tester.pumpWidget(
        _host(
          BotEditorDialog(
            bot: bot,
            projects: const [
              StudioProject(
                id: 'proj-1',
                name: 'anywork-studio',
                path: '/tmp/proj-1',
              ),
            ],
            onSave: (edits) async => saved = edits,
          ),
        ),
      );
      await tester.pumpAndSettle();

      expect(find.text('已产生记录，不可修改'), findsOneWidget);

      await tester.tap(find.text('清除已保存的 Secret'));
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(StudioDriverKeys.botsSave));
      await tester.pumpAndSettle();

      expect(saved, isNotNull);
      expect(saved!.secret, isA<BotSecretClear>());
    },
  );

  testWidgets(
    'BotPlatformToolsView shows group history tip when empty and non-replay notice for partial send',
    (tester) async {
      tester.view.physicalSize = const Size(1024, 1100);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(tester.view.resetPhysicalSize);
      addTearDown(tester.view.resetDevicePixelRatio);

      final sendController = TextEditingController(text: 'hello');
      addTearDown(sendController.dispose);

      await tester.pumpWidget(
        _host(
          BotPlatformToolsView(
            bot: _sampleBot(),
            chatId: 'oc_group_1',
            conversation: const BotConversation(
              chatId: 'oc_group_1',
              kind: BotConversationKind.group,
              source: BotConversationSource.remoteGroup,
              name: '核心研发群',
            ),
            messagePage: const BotMessagePage(
              botId: 'bot-1',
              chatId: 'oc_group_1',
              messages: [],
            ),
            messagesLoading: false,
            messageError: null,
            latestSend: BotSendResult(
              operationId: 'op-partial-1',
              botId: 'bot-1',
              chatId: 'oc_group_1',
              status: BotSendStatus.partial,
              segments: const [
                BotSendSegment(index: 0, status: BotSendStatus.succeeded),
                BotSendSegment(index: 1, status: BotSendStatus.unknown),
              ],
              receipt: StudioCommandReceipt(
                operationId: const OperationId('op-partial-1'),
                disposition: CommitDisposition.applied,
                targets: const [],
                effect: EffectPoint.immediate,
                effective: true,
                durable: true,
              ),
            ),
            sendController: sendController,
            canOpenFeishu: true,
            busy: false,
            onBack: () {},
            onRefreshMessages: () {},
            onLoadMoreMessages: (_) {},
            onDraftChanged: (_) {},
            onSend: () {},
            onOpenConsole: () {},
            onOpenChat: () {},
          ),
          size: const Size(1024, 1100),
        ),
      );
      await tester.pumpAndSettle();

      expect(
        find.text('读取群历史可能需在飞书后台单独开通 im:message.group_msg'),
        findsOneWidget,
      );
      expect(find.text('部分内容可能已送达，结果已保留且不会自动重放'), findsOneWidget);
      expect(find.text('op-partial-1'), findsOneWidget);
    },
  );
}
