import 'dart:async';

import 'package:anywork/src/app/app_graph.dart';
import 'package:anywork/src/app/routing/app_route.dart';
import 'package:anywork/src/app/routing/application_router.dart';
import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/settings/bots/bots.dart'
    show BotDetailsPage, BotsOverviewView;
import 'package:anywork/src/features/settings/settings_section.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/studio_driver_keys.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:go_router/go_router.dart';
import 'package:material_ui/material_ui.dart';

import '../support/pump_client_future.dart';
import '../support/test_app_lifecycle.dart'
    show ClientCloseBudget, TestDemoStudioTransport, testAppGraph;
import '../support/test_statistics_feed.dart';

final class _BotMenuTransport extends TestDemoStudioTransport {
  _BotMenuTransport();

  final conversations = const <BotConversation>[
    BotConversation(
      chatId: 'chat-group-target',
      kind: BotConversationKind.group,
      source: BotConversationSource.remoteGroup,
      name: 'Target group',
    ),
    BotConversation(
      chatId: 'chat-direct-target',
      kind: BotConversationKind.direct,
      source: BotConversationSource.observedDirect,
      name: 'Target direct chat',
    ),
  ];
  final trustedChatRequests = <SetBotTrustedChatRequest>[];
  int trustedChatRequestsCompleted = 0;
  final messageChatIds = <String>[];
  int messageRequestsCompleted = 0;
  final enabledStarted = Completer<void>();
  final releaseEnabled = Completer<void>();
  final enabledFinished = Completer<void>();
  final deleteRequests = <DeleteBotRequest>[];
  Completer<void>? releaseDelete;
  BotsStateSnapshot? deleteSnapshot;
  StudioFailure? deleteError;
  bool deleteFinished = false;

  @override
  Future<BotsCommandReply> deleteBot(DeleteBotRequest request) async {
    deleteRequests.add(request);
    try {
      await releaseDelete?.future;
      if (deleteError case final error?) throw error;
      final snapshot = deleteSnapshot!;
      final stamp = ResourceStamp(
        resourceKey: 'bots',
        ownerEpoch: 'delete-test',
        revision: snapshot.revision,
      );
      return BotsCommandReply(
        snapshot: snapshot,
        receipt: StudioCommandReceipt(
          operationId: OperationId(request.operationId),
          disposition: CommitDisposition.applied,
          targets: [stamp],
          effect: EffectPoint.immediate,
          effective: true,
          durable: true,
        ),
        stamp: stamp,
      );
    } finally {
      deleteFinished = true;
    }
  }

  @override
  Future<BotConversationPage> listBotConversations(
    ListBotConversationsRequest request,
  ) async =>
      BotConversationPage(botId: request.botId, conversations: conversations);

  @override
  Future<BotMessagePage> readBotMessages(ReadBotMessagesRequest request) async {
    messageChatIds.add(request.chatId);
    try {
      return await super.readBotMessages(request);
    } finally {
      messageRequestsCompleted++;
    }
  }

  @override
  Future<BotsCommandReply> setBotTrustedChat(
    SetBotTrustedChatRequest request,
  ) async {
    trustedChatRequests.add(request);
    try {
      return await super.setBotTrustedChat(request);
    } finally {
      trustedChatRequestsCompleted++;
    }
  }

  @override
  Future<BotsCommandReply> setBotEnabled(SetBotEnabledRequest request) async {
    if (!enabledStarted.isCompleted) enabledStarted.complete();
    await releaseEnabled.future;
    try {
      return await super.setBotEnabled(request);
    } finally {
      if (!enabledFinished.isCompleted) enabledFinished.complete();
    }
  }
}

Widget _host(AppGraph graph, GoRouter router) => ProviderScope(
  overrides: [appGraphProvider.overrideWithValue(graph)],
  child: MaterialApp.router(
    routerConfig: router,
    theme: pureStudioTheme(),
    locale: const Locale('en'),
    localizationsDelegates: [
      AppLocalizations.delegate,
      ...GlobalMaterialLocalizations.delegates,
    ],
    supportedLocales: AppLocalizations.supportedLocales,
  ),
);

Future<AppGraph> _bootstrap(
  WidgetTester tester,
  _BotMenuTransport transport,
  GoRouter router,
) async {
  final graph = testAppGraph(
    statisticsFeed: const TestStatisticsFeedPort(),
    transport: transport,
    clientId: 'settings-bot-menu',
  );
  addTearDown(() async {
    if (transport.deleteRequests.isNotEmpty && !transport.deleteFinished) {
      final release = transport.releaseDelete;
      if (release != null && !release.isCompleted) release.complete();
      await pumpClientUntil(
        tester,
        () => transport.deleteFinished,
        'finish pending bot delete command',
      );
    }
    if (transport.enabledStarted.isCompleted &&
        !transport.enabledFinished.isCompleted) {
      if (!transport.releaseEnabled.isCompleted) {
        transport.releaseEnabled.complete();
      }
      await pumpClientUntil(
        tester,
        () => transport.enabledFinished.isCompleted,
        'finish pending bot enable command',
      );
    }
    await tester.pumpWidget(const SizedBox.shrink());
    await pumpClientFuture(
      tester,
      graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
      'settings bot menu teardown',
    );
    router.dispose();
  });
  await pumpClientFuture(
    tester,
    graph.client.bootstrap(),
    'bot menu bootstrap',
  );
  return graph;
}

void main() {
  Future<void> openDelete(WidgetTester tester) async {
    await tester.ensureVisible(find.byKey(StudioDriverKeys.botsMore));
    await tester.tap(find.byKey(StudioDriverKeys.botsMore));
    await tester.pumpAndSettle();
    await tester.tap(find.byKey(StudioDriverKeys.botsDelete));
    await tester.pumpAndSettle();
    expect(find.byKey(StudioDriverKeys.botsDeleteDialog), findsOneWidget);
  }

  testWidgets(
    'Delete cancellation stays on details and stale confirmation keeps original revision with inline failure',
    (tester) async {
      final transport = _BotMenuTransport();
      final router = createApplicationRouter();
      final graph = await _bootstrap(tester, transport, router);
      final saved = await pumpClientFuture(
        tester,
        graph.client.botsCommands.saveBot(
          expectedConfigRevision: 0,
          name: 'Confirmed bot',
          workspaceId: 'project-local',
          appId: 'delete-stale-app',
          secret: const BotSecretPreserve(),
        ),
        'create deletion target',
      );
      final confirmed = saved.bots.single;
      router.go(BotDetailsRoute(botId: confirmed.id).location);
      await tester.pumpWidget(_host(graph, router));
      await tester.pumpAndSettle();
      await openDelete(tester);
      final dialog = find.byKey(StudioDriverKeys.botsDeleteDialog);
      final l10n = AppLocalizations.of(tester.element(dialog));
      expect(
        find.descendant(
          of: dialog,
          matching: find.textContaining(confirmed.name),
        ),
        findsOneWidget,
      );
      await tester.tap(find.text(l10n.commonCancel));
      await tester.pumpAndSettle();
      expect(transport.deleteRequests, isEmpty);
      expect(router.routerDelegate.state.name, BotDetailsRoute.name);

      await openDelete(tester);
      final changed = await pumpClientFuture(
        tester,
        graph.client.botsCommands.saveBot(
          botId: confirmed.id,
          expectedConfigRevision: confirmed.configRevision,
          name: 'Changed while confirming',
          workspaceId: confirmed.workspaceId,
          appId: confirmed.appId,
          secret: const BotSecretPreserve(),
        ),
        'change canonical config while confirmation is open',
      );
      // The command reply and Latest observation can carry distinct objects
      // for the same revision. Capture the snapshot the store actually kept.
      final published = graph.client.bots.state.value;
      expect(published, changed);
      transport.releaseDelete = Completer<void>();
      transport.deleteError = const StudioFailure(
        code: StudioFailureCode.staleRevision,
        message: 'Confirmed configuration changed',
        retryable: true,
        correlationId: 'delete-stale',
      );
      await tester.tap(find.byKey(StudioDriverKeys.botsDeleteConfirm));
      // Busy intentionally animates while the transport gate is held.
      await pumpClientUntil(
        tester,
        () => transport.deleteRequests.isNotEmpty,
        'submit confirmed delete',
      );
      expect(transport.deleteRequests.single.botId, confirmed.id);
      expect(
        transport.deleteRequests.single.expectedConfigRevision,
        confirmed.configRevision,
      );
      expect(
        tester
            .widget<IconButton>(find.byKey(StudioDriverKeys.botsMore))
            .onPressed,
        isNull,
      );
      transport.releaseDelete!.complete();
      await pumpClientUntil(
        tester,
        () => transport.deleteFinished,
        'reject stale deletion',
      );
      await tester.pumpAndSettle();
      expect(find.text('Confirmed configuration changed'), findsOneWidget);
      expect(router.routerDelegate.state.name, BotDetailsRoute.name);
      expect(graph.client.bots.state.value, same(published));
      expect(transport.deleteRequests, hasLength(1));
    },
  );

  for (final leaveBeforeReply in [false, true]) {
    testWidgets(
      leaveBeforeReply
          ? 'Late delete success preserves the route selected while waiting'
          : 'Deleting the last bot at 420 waits for authoritative success then exposes both setup actions',
      (tester) async {
        if (!leaveBeforeReply) {
          tester.view.physicalSize = const Size(420, 860);
          tester.view.devicePixelRatio = 1.0;
          addTearDown(tester.view.resetPhysicalSize);
          addTearDown(tester.view.resetDevicePixelRatio);
        }
        final transport = _BotMenuTransport();
        final router = createApplicationRouter();
        final graph = await _bootstrap(tester, transport, router);
        final saved = await pumpClientFuture(
          tester,
          graph.client.botsCommands.saveBot(
            expectedConfigRevision: 0,
            name: 'Last bot',
            workspaceId: 'project-local',
            appId: 'delete-last-app',
            secret: const BotSecretPreserve(),
          ),
          'create last bot',
        );
        final bot = saved.bots.single;
        transport.releaseDelete = Completer<void>();
        transport.deleteSnapshot = BotsStateSnapshot(
          revision: saved.revision + 1,
          updatedAt: saved.updatedAt + 1,
          bots: const [],
        );
        router.go(BotDetailsRoute(botId: bot.id).location);
        await tester.pumpWidget(_host(graph, router));
        await tester.pumpAndSettle();
        await openDelete(tester);
        await tester.tap(find.byKey(StudioDriverKeys.botsDeleteConfirm));
        await pumpClientUntil(
          tester,
          () => transport.deleteRequests.isNotEmpty,
          'await delete transport',
        );
        expect(router.routerDelegate.state.name, BotDetailsRoute.name);
        expect(graph.client.bots.state.value?.bot(bot.id), isNotNull);
        if (leaveBeforeReply) {
          router.go(const SettingsRoute().location);
          await tester.pumpAndSettle();
        }
        transport.releaseDelete!.complete();
        await pumpClientUntil(
          tester,
          () => transport.deleteFinished,
          'complete last bot deletion',
        );
        await tester.pumpAndSettle();
        expect(graph.client.bots.state.value, same(transport.deleteSnapshot));
        final destination = SettingsRoute(
          section: leaveBeforeReply
              ? SettingsSection.accounts
              : SettingsSection.bots,
        );
        expect(
          router.routeInformationProvider.value.uri.toString(),
          destination.location,
        );
        if (!leaveBeforeReply) {
          final l10n = AppLocalizations.of(
            tester.element(find.byType(BotsOverviewView)),
          );
          expect(tester.takeException(), isNull);
          for (final manual in [false, true]) {
            final action = find.widgetWithText(
              manual ? OutlinedButton : FilledButton,
              manual ? l10n.settingsBotsManual : l10n.botsScanStartAction,
            );
            await tester.ensureVisible(action);
            await tester.pumpAndSettle();
            expect(action.hitTestable(), findsOneWidget);
            expect(
              manual
                  ? tester.widget<OutlinedButton>(action).onPressed
                  : tester.widget<FilledButton>(action).onPressed,
              isNotNull,
            );
            expect(tester.takeException(), isNull);
          }
        }
      },
    );
  }

  testWidgets(
    'Bot conversation menu sends each action to its conversation and disables while busy',
    (tester) async {
      final transport = _BotMenuTransport();
      final router = createApplicationRouter();
      final graph = await _bootstrap(tester, transport, router);
      final bots = await pumpClientFuture(
        tester,
        graph.client.botsCommands.saveBot(
          expectedConfigRevision: 0,
          name: 'Menu bot',
          workspaceId: 'project-local',
          appId: 'menu-app',
          secret: const BotSecretPreserve(),
        ),
        'create menu test bot',
      );
      final botId = bots.bots.single.id;
      router.go(BotDetailsRoute(botId: botId).location);
      await tester.pumpWidget(_host(graph, router));
      await tester.pumpAndSettle();

      final groupActions = find.byKey(
        StudioDriverKeys.botsConversationActions('chat-group-target'),
      );
      final directActions = find.byKey(
        StudioDriverKeys.botsConversationActions('chat-direct-target'),
      );
      final l10n = AppLocalizations.of(tester.element(groupActions));
      Future<void> openMenu(Finder actions) async {
        await tester.ensureVisible(actions);
        await tester.pumpAndSettle();
        await tester.tap(actions);
        await tester.pumpAndSettle();
      }

      await openMenu(groupActions);
      await tester.tap(find.text(l10n.settingsBotsApproveGroup));
      await tester.pumpAndSettle();
      await pumpClientUntil(
        tester,
        () => transport.trustedChatRequestsCompleted == 1,
        'approve target group',
      );
      await tester.pumpAndSettle();
      expect(transport.trustedChatRequests, hasLength(1));
      expect(transport.trustedChatRequests.single.chatId, 'chat-group-target');
      expect(transport.trustedChatRequests.single.trusted, isTrue);

      await openMenu(groupActions);
      expect(find.text(l10n.settingsBotsRevoke), findsOneWidget);
      await tester.tap(find.text(l10n.settingsBotsRevoke));
      await tester.pumpAndSettle();
      await pumpClientUntil(
        tester,
        () => transport.trustedChatRequestsCompleted == 2,
        'revoke target group',
      );
      await tester.pumpAndSettle();
      expect(transport.trustedChatRequests, hasLength(2));
      expect(transport.trustedChatRequests.last.chatId, 'chat-group-target');
      expect(transport.trustedChatRequests.last.trusted, isFalse);

      await openMenu(directActions);
      expect(find.text(l10n.settingsBotsApproveGroup), findsNothing);
      expect(find.text(l10n.settingsBotsRevoke), findsNothing);
      await tester.tap(find.text(l10n.botsPlatformTools));
      await tester.pumpAndSettle();
      final platformDestination = find.byKey(
        ValueKey((botId, 'chat-direct-target')),
      );
      expect(platformDestination, findsOneWidget);
      expect(
        tester.widget<BotDetailsPage>(platformDestination).chatId,
        'chat-direct-target',
      );
      await pumpClientUntil(
        tester,
        () => transport.messageChatIds.contains('chat-direct-target'),
        'load routed direct chat',
      );
      router.pop();
      await tester.pumpAndSettle();

      final enableSwitch = find.byKey(
        StudioDriverKeys.botsEnabled,
        skipOffstage: false,
      );
      await tester.ensureVisible(enableSwitch);
      await tester.pumpAndSettle();
      expect(enableSwitch.hitTestable(), findsOneWidget);
      expect(tester.widget<Switch>(enableSwitch).onChanged, isNotNull);
      await tester.tap(enableSwitch);
      await tester.pump();
      await transport.enabledStarted.future;
      await tester.pump();
      expect(tester.widget<IconButton>(groupActions).onPressed, isNull);
      await tester.ensureVisible(groupActions);
      await tester.pump();
      await tester.tap(groupActions);
      await tester.pump();
      expect(find.text(l10n.botsPlatformTools), findsNothing);

      transport.releaseEnabled.complete();
      await pumpClientUntil(
        tester,
        () => transport.enabledFinished.isCompleted,
        'finish bot enable command',
      );
      await tester.pump();
      expect(tester.widget<IconButton>(groupActions).onPressed, isNotNull);
    },
  );
}
