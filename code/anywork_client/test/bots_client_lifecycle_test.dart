import 'dart:async';

import 'support/product_topic_owner.dart';

import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';

final class _BotsTransport implements StudioTransport {
  final lifecycleScope = ClientScope(owner: 'test-runtime');
  BotsStateSnapshot snapshot = const BotsStateSnapshot.empty();
  final conversationCalls = <ListBotConversationsRequest>[];
  final messageCalls = <ReadBotMessagesRequest>[];
  final sendCalls = <SendBotMessageRequest>[];
  final deleteCalls = <DeleteBotRequest>[];
  Completer<BotConversationPage>? conversationsGate;
  Completer<BotMessagePage>? messagesGate;
  Completer<BotSendResult>? sendGate;
  BotSendStatus sendStatus = BotSendStatus.succeeded;

  @override
  Future<ProductTopicObservation> openProductTopic(
    ProductTopic topic, {
    required ClientResourceId resourceId,
  }) async {
    final controller = StreamController<ProductTopicFrame>();
    unawaited(controller.close());
    return openTestProductTopic(
      lifecycleScope.child('topic-owner'),
      resourceId,
      controller,
    );
  }

  @override
  Future<BotsCommandReply> saveBot(SaveBotRequest request) async {
    snapshot = BotsStateSnapshot(
      revision: snapshot.revision + 1,
      updatedAt: 1,
      bots: [
        BotSnapshot(
          id: request.botId ?? 'bot-1',
          name: request.name,
          workspaceId: request.workspaceId,
          appId: request.appId,
          platform: BotPlatform.feishuChina,
          enabled: request.enabled,
          toolsEnabled: request.toolsEnabled,
          modelRoute: request.modelRoute,
          configRevision: request.expectedConfigRevision + 1,
          trustedOpenIds: const [],
          trustedChatIds: const [],
          connection: const BotConnectionDisabled(),
          credential: request.secret is BotSecretReplace
              ? BotCredentialAvailability.stored
              : BotCredentialAvailability.missing,
          pairing: const [],
          canChangeAppId: true,
          createdAt: 0,
          updatedAt: 1,
        ),
      ],
    );
    return _reply(request.operationId);
  }

  @override
  Future<BotsCommandReply> startBotRegistration(
    StartBotRegistrationRequest request,
  ) async {
    snapshot = BotsStateSnapshot(
      revision: snapshot.revision + 1,
      updatedAt: 1,
      bots: snapshot.bots,
      registration: BotRegistrationAttempt(
        attemptId: 'attempt-1',
        name: request.name,
        workspaceId: request.workspaceId,
        status: const BotRegistrationWaiting(
          attemptId: 'attempt-1',
          verificationUrl: 'https://accounts.feishu.cn/wait',
          expiresAt: 9,
          intervalSeconds: 5,
        ),
      ),
    );
    return _reply(request.operationId);
  }

  @override
  Future<BotsCommandReply> cancelBotRegistration(
    CancelBotRegistrationRequest request,
  ) async {
    snapshot = BotsStateSnapshot(
      revision: snapshot.revision + 1,
      updatedAt: 2,
      bots: snapshot.bots,
      registration: BotRegistrationAttempt(
        attemptId: request.attemptId,
        name: snapshot.registration?.name ?? '',
        workspaceId: snapshot.registration?.workspaceId ?? '',
        status: BotRegistrationCancelled(attemptId: request.attemptId),
      ),
    );
    return _reply(request.operationId);
  }

  @override
  Future<BotsCommandReply> setBotEnabled(SetBotEnabledRequest request) async {
    final bot = snapshot.bot(request.botId)!;
    if (bot.configRevision != request.expectedConfigRevision) {
      throw const StudioFailure(
        code: StudioFailureCode.staleRevision,
        message: 'stale',
        retryable: true,
        correlationId: 'stale',
      );
    }
    snapshot = BotsStateSnapshot(
      revision: snapshot.revision + 1,
      updatedAt: 3,
      bots: [
        BotSnapshot(
          id: bot.id,
          name: bot.name,
          workspaceId: bot.workspaceId,
          appId: bot.appId,
          platform: bot.platform,
          enabled: request.enabled,
          toolsEnabled: bot.toolsEnabled,
          configRevision: bot.configRevision + 1,
          trustedOpenIds: bot.trustedOpenIds,
          trustedChatIds: bot.trustedChatIds,
          connection: request.enabled
              ? const BotConnectionConnected()
              : const BotConnectionDisabled(),
          credential: bot.credential,
          pairing: bot.pairing,
          canChangeAppId: bot.canChangeAppId,
          createdAt: bot.createdAt,
          updatedAt: bot.updatedAt + 1,
        ),
      ],
      registration: snapshot.registration,
    );
    return _reply(request.operationId);
  }

  @override
  Future<BotsCommandReply> deleteBot(DeleteBotRequest request) async {
    deleteCalls.add(request);
    final bot = snapshot.bot(request.botId);
    if (bot == null || bot.configRevision != request.expectedConfigRevision) {
      throw const StudioFailure(
        code: StudioFailureCode.staleRevision,
        message: 'stale delete',
        retryable: true,
        correlationId: 'delete',
      );
    }
    snapshot = BotsStateSnapshot(
      revision: snapshot.revision + 1,
      updatedAt: 4,
      bots: snapshot.bots.where((bot) => bot.id != request.botId).toList(),
    );
    return _reply(request.operationId);
  }

  @override
  Future<BotsCommandReply> retryBotConnection(
    RetryBotConnectionRequest request,
  ) async {
    return _reply(request.operationId);
  }

  @override
  Future<BotsCommandReply> setBotTrustedUser(
    SetBotTrustedUserRequest request,
  ) async {
    return _reply(request.operationId);
  }

  @override
  Future<BotsCommandReply> setBotTrustedChat(
    SetBotTrustedChatRequest request,
  ) async {
    return _reply(request.operationId);
  }

  @override
  Future<BotConversationPage> listBotConversations(
    ListBotConversationsRequest request,
  ) async {
    conversationCalls.add(request);
    if (conversationsGate != null) return conversationsGate!.future;
    return BotConversationPage(
      botId: request.botId,
      conversations: [
        BotConversation(
          chatId: 'chat-${request.botId}',
          kind: BotConversationKind.direct,
          source: BotConversationSource.observedDirect,
        ),
      ],
    );
  }

  @override
  Future<BotMessagePage> readBotMessages(ReadBotMessagesRequest request) async {
    messageCalls.add(request);
    if (messagesGate != null) return messagesGate!.future;
    return BotMessagePage(
      botId: request.botId,
      chatId: request.chatId,
      messages: [
        BotMessage(
          messageId: 'm1',
          chatId: request.chatId,
          createdAt: 1,
          body: const BotTextMessageBody('hello'),
        ),
      ],
    );
  }

  @override
  Future<BotSendResult> sendBotMessage(SendBotMessageRequest request) async {
    sendCalls.add(request);
    final result = BotSendResult(
      operationId: request.operationId,
      botId: request.botId,
      chatId: request.chatId,
      status: sendStatus,
      segments: [BotSendSegment(index: 0, status: sendStatus)],
      receipt: StudioCommandReceipt(
        operationId: OperationId(request.operationId),
        disposition: CommitDisposition.applied,
        targets: const [],
        effect: EffectPoint.immediate,
        effective: true,
        durable: false,
      ),
    );
    if (sendGate != null) return sendGate!.future;
    return result;
  }

  BotsCommandReply _reply(String operationId) {
    return BotsCommandReply(
      snapshot: snapshot,
      receipt: StudioCommandReceipt(
        operationId: OperationId(operationId),
        disposition: CommitDisposition.applied,
        targets: [
          ResourceStamp(
            resourceKey: 'bots',
            ownerEpoch: 'epoch',
            revision: snapshot.revision,
          ),
        ],
        effect: EffectPoint.immediate,
        effective: true,
        durable: false,
      ),
      stamp: ResourceStamp(
        resourceKey: 'bots',
        ownerEpoch: 'epoch',
        revision: snapshot.revision,
      ),
    );
  }

  @override
  dynamic noSuchMethod(Invocation invocation) =>
      throw UnsupportedError('Unused transport: ${invocation.memberName}');
}

void main() {
  test('delete applies canonical snapshot and retires only target queries and drafts', () async {
    final transport = _BotsTransport();
    final client = AnyworkClient(
      transport: transport,
      scope: transport.lifecycleScope.child('client'),
      clientId: 'bots-delete',
    );
    addTearDown(
      () =>
          client.close(budget: ClientCloseBudget(const Duration(seconds: 30))),
    );
    final first = await client.botsCommands.saveBot(
      expectedConfigRevision: 0,
      name: 'Delete me',
      workspaceId: 'p1',
      appId: 'cli_1',
      secret: const BotSecretPreserve(),
    );
    final other = await client.botsCommands.saveBot(
      botId: 'bot-2',
      expectedConfigRevision: 0,
      name: 'Keep me',
      workspaceId: 'p2',
      appId: 'cli_2',
      secret: const BotSecretPreserve(),
    );
    transport.snapshot = BotsStateSnapshot(
      revision: other.revision + 1,
      updatedAt: 3,
      bots: [...first.bots, ...other.bots],
    );
    client.bots.apply(transport.snapshot);
    final target = first.bots.single;
    client.botsCommands.updateMessageDraft(target.id, 'chat-a', 'discard');
    client.botsCommands.updateMessageDraft('bot-2', 'chat-b', 'keep');
    final conversations = Completer<BotConversationPage>();
    final messages = Completer<BotMessagePage>();
    transport.conversationsGate = conversations;
    transport.messagesGate = messages;
    final oldConversations = client.botsQueries.listConversations(target.id);
    final oldMessages = client.botsQueries.readMessages(target.id, 'chat-a');
    final deleted = await client.botsCommands.deleteBot(
      botId: target.id,
      expectedConfigRevision: target.configRevision,
    );
    expect(deleted.bots.map((bot) => bot.id), ['bot-2']);
    expect(client.bots.state.value, same(deleted));
    expect(transport.deleteCalls.single.botId, target.id);
    expect(
      transport.deleteCalls.single.expectedConfigRevision,
      target.configRevision,
    );
    expect(
      client.mutations.latest('bots:delete:${target.id}')!.state.value.observed,
      isTrue,
    );
    expect(client.botsQueries.state.selectedConversationBotId, isNull);
    expect(client.botsQueries.state.selectedMessageBotId, isNull);
    expect(client.botsCommands.messageDraft(target.id, 'chat-a'), '');
    expect(client.botsCommands.messageDraft('bot-2', 'chat-b'), 'keep');

    transport.conversationsGate = null;
    transport.messagesGate = null;
    await client.botsQueries.listConversations('bot-2');
    await client.botsQueries.readMessages('bot-2', 'chat-b');
    conversations.complete(
      BotConversationPage(botId: target.id, conversations: const []),
    );
    messages.completeError(StateError('late deleted query'));
    await Future.wait([oldConversations, oldMessages]);
    await client.botsQueries.close(); // wait for real transport completion
    expect(client.botsQueries.state.conversationPage?.botId, 'bot-2');
    expect(client.botsQueries.state.messagePage?.botId, 'bot-2');
    expect(client.botsQueries.state.messageError, isNull);
  });

  test(
    'stale delete keeps confirmed revision and preserves live config and draft',
    () async {
      final transport = _BotsTransport();
      final client = AnyworkClient(
        transport: transport,
        scope: transport.lifecycleScope.child('client'),
        clientId: 'bots-delete-stale',
      );
      addTearDown(
        () => client.close(
          budget: ClientCloseBudget(const Duration(seconds: 30)),
        ),
      );
      final saved = await client.botsCommands.saveBot(
        expectedConfigRevision: 0,
        name: 'Original',
        workspaceId: 'p1',
        appId: 'cli_1',
        secret: const BotSecretPreserve(),
      );
      final confirmed = saved.bots.single;
      client.botsCommands.updateMessageDraft(confirmed.id, 'chat-a', 'keep');
      final changed = await client.botsCommands.setEnabled(
        botId: confirmed.id,
        expectedConfigRevision: confirmed.configRevision,
        enabled: true,
      );
      await expectLater(
        client.botsCommands.deleteBot(
          botId: confirmed.id,
          expectedConfigRevision: confirmed.configRevision,
        ),
        throwsA(
          isA<StudioFailure>().having(
            (error) => error.code,
            'code',
            StudioFailureCode.staleRevision,
          ),
        ),
      );
      expect(
        transport.deleteCalls.single.expectedConfigRevision,
        confirmed.configRevision,
      );
      expect(client.bots.state.value, same(changed));
      expect(client.botsCommands.messageDraft(confirmed.id, 'chat-a'), 'keep');
    },
  );

  test(
    'canonical bots snapshot rejects older revisions and late owner frames',
    () {
      final store = BotsStore();
      store.apply(const BotsStateSnapshot(revision: 2, updatedAt: 2, bots: []));
      store.apply(const BotsStateSnapshot(revision: 1, updatedAt: 9, bots: []));
      expect(store.state.revision, 2);
      store.apply(const BotsStateSnapshot(revision: 2, updatedAt: 3, bots: []));
      expect(store.state.revision, 2);
    },
  );

  test('registration debug text redacts verification URLs', () {
    const status = BotRegistrationWaiting(
      attemptId: 'attempt-1',
      verificationUrl: 'https://accounts.feishu.cn/secret-ticket',
      expiresAt: 1,
      intervalSeconds: 5,
    );
    expect(status.toString(), isNot(contains('secret-ticket')));
    expect(status.toString(), contains('<redacted>'));
  });

  test('secret never enters setup draft and is released after save', () async {
    final transport = _BotsTransport();
    final client = AnyworkClient(
      transport: transport,
      scope: transport.lifecycleScope.child('client'),
      clientId: 'bots',
    );
    addTearDown(
      () =>
          client.close(budget: ClientCloseBudget(const Duration(seconds: 30))),
    );
    client.botsCommands.updateSetupDraft(
      const BotSetupDraft(name: 'Feishu', workspaceId: 'p1', appId: 'cli_1'),
    );
    client.botsCommands.holdSecret('app-secret-value');
    expect(
      client.botsCommands.setupDraft.toString(),
      isNot(contains('app-secret')),
    );
    await client.botsCommands.saveBot(
      expectedConfigRevision: 0,
      name: 'Feishu',
      workspaceId: 'p1',
      appId: 'cli_1',
      secret: client.botsCommands.consumeSecretUpdate(clear: false),
      modelRoute: const BotModelRoute(
        accountId: 'account-a',
        modelId: 'model-a',
        effort: 'high',
      ),
    );
    expect(
      client.bots.state.value?.bots.single.credential,
      BotCredentialAvailability.stored,
    );
    expect(client.botsCommands.setupDraft.appId, 'cli_1');
    expect(
      client.bots.state.value?.bots.single.modelRoute,
      const BotModelRoute(
        accountId: 'account-a',
        modelId: 'model-a',
        effort: 'high',
      ),
    );
    client.bots.apply(const BotsStateSnapshot.empty());
    expect(client.bots.state.value?.bots.single.modelRoute?.effort, 'high');
    final again = client.botsCommands.consumeSecretUpdate(clear: false);
    expect(again, isA<BotSecretPreserve>());
  });

  test('conversation and message queries drop stale results after selection change', () async {
    final transport = _BotsTransport();
    final client = AnyworkClient(
      transport: transport,
      scope: transport.lifecycleScope.child('client'),
      clientId: 'bots-query',
    );
    addTearDown(
      () =>
          client.close(budget: ClientCloseBudget(const Duration(seconds: 30))),
    );
    transport.conversationsGate = Completer();
    final first = client.botsQueries.listConversations('bot-a');
    await Future<void>.delayed(Duration.zero);
    expect(client.botsQueries.state.conversationsLoading, isTrue);
    final oldGate = transport.conversationsGate!;
    transport.conversationsGate = null;
    final second = client.botsQueries.listConversations('bot-b');
    await second;
    oldGate.complete(
      const BotConversationPage(
        botId: 'bot-a',
        conversations: [
          BotConversation(
            chatId: 'stale',
            kind: BotConversationKind.direct,
            source: BotConversationSource.observedDirect,
          ),
        ],
      ),
    );
    await first;
    expect(client.botsQueries.state.selectedConversationBotId, 'bot-b');
    expect(client.botsQueries.state.conversationPage?.botId, 'bot-b');
    expect(
      client.botsQueries.state.conversationPage?.conversations.single.chatId,
      isNot('stale'),
    );
    final messagesGate = Completer<BotMessagePage>();
    transport.messagesGate = messagesGate;
    final oldMessages = client.botsQueries.readMessages(
      'bot-b',
      'chat-old',
      limit: 10,
    );
    final coalesced = client.botsQueries.readMessages(
      'bot-b',
      'chat-old',
      limit: 10,
    );
    expect(identical(oldMessages, coalesced), isTrue);
    transport.messagesGate = null;
    await client.botsQueries.readMessages('bot-b', 'chat-old', limit: 20);
    await client.botsQueries.readMessages('bot-b', 'chat-new', limit: 20);
    messagesGate.complete(
      const BotMessagePage(botId: 'bot-b', chatId: 'chat-old', messages: []),
    );
    await oldMessages;
    expect(client.botsQueries.state.messagePage?.chatId, 'chat-new');
    expect(transport.messageCalls.map((call) => call.limit), [10, 20, 20]);
  });

  test('send freezes target before await and unknown results are retained without replay', () async {
    final transport = _BotsTransport();
    final client = AnyworkClient(
      transport: transport,
      scope: transport.lifecycleScope.child('client'),
      clientId: 'bots-send',
    );
    addTearDown(
      () =>
          client.close(budget: ClientCloseBudget(const Duration(seconds: 30))),
    );
    transport.sendStatus = BotSendStatus.unknown;
    transport.sendGate = Completer();
    client.botsCommands.updateMessageDraft('bot-1', 'chat-1', 'first');
    client.botsCommands.updateMessageDraft('bot-2', 'chat-2', 'other chat');
    final pending = client.botsCommands.sendMessage(
      botId: 'bot-1',
      chatId: 'chat-1',
      text: client.botsCommands.messageDraft('bot-1', 'chat-1'),
    );
    client.botsCommands.updateMessageDraft(
      'bot-1',
      'chat-1',
      'edited after submit',
    );
    await Future<void>.delayed(Duration.zero);
    expect(transport.sendCalls, hasLength(1));
    expect(transport.sendCalls.single.botId, 'bot-1');
    expect(transport.sendCalls.single.chatId, 'chat-1');
    expect(transport.sendCalls.single.text, 'first');
    expect(
      client.botsCommands.messageDraft('bot-1', 'chat-1'),
      'edited after submit',
    );
    expect(client.botsCommands.messageDraft('bot-2', 'chat-2'), 'other chat');
    transport.sendGate!.complete(
      BotSendResult(
        operationId: client.mutations
            .latest('bots:send:bot-1:chat-1')!
            .id
            .value,
        botId: 'bot-1',
        chatId: 'chat-1',
        status: BotSendStatus.unknown,
        segments: const [
          BotSendSegment(index: 0, status: BotSendStatus.unknown),
        ],
        receipt: StudioCommandReceipt(
          operationId: client.mutations.latest('bots:send:bot-1:chat-1')!.id,
          disposition: CommitDisposition.applied,
          targets: const [],
          effect: EffectPoint.immediate,
          effective: true,
          durable: false,
        ),
      ),
    );
    final result = await pending;
    expect(result.status, BotSendStatus.unknown);
    expect(
      client.botsSends.latestFor('bot-1', 'chat-1')?.status,
      BotSendStatus.unknown,
    );
    expect(transport.sendCalls, hasLength(1));
    expect(transport.sendCalls.single.text, 'first');
  });

  test('client close joins bot commands and queries', () async {
    final transport = _BotsTransport();
    final client = AnyworkClient(
      transport: transport,
      scope: transport.lifecycleScope.child('client'),
      clientId: 'bots-close',
    );
    transport.conversationsGate = Completer();
    unawaited(client.botsQueries.listConversations('bot-1'));
    final closed = client.close(
      budget: ClientCloseBudget(const Duration(seconds: 30)),
    );
    transport.conversationsGate!.complete(
      const BotConversationPage(botId: 'bot-1', conversations: []),
    );
    final report = await closed;
    expect(report.complete, isTrue);
  });

  test('replaced queries retain real ownership through close', () async {
    final transport = _BotsTransport();
    final client = AnyworkClient(
      transport: transport,
      scope: transport.lifecycleScope.child('client'),
      clientId: 'bots-retired',
    );
    final gate = Completer<BotConversationPage>();
    transport.conversationsGate = gate;
    try {
      final first = client.botsQueries.listConversations('bot-a');
      transport.conversationsGate = null;
      await client.botsQueries.listConversations('bot-b');
      await first; // Display cancellation is not transport completion.
      final report = await client.close(
        budget: ClientCloseBudget(Duration.zero),
      );
      expect(report.complete, isFalse);
      var queryOwnerClosed = false;
      final queryOwnerClose = client.botsQueries.close().then((_) {
        queryOwnerClosed = true;
      });
      await Future<void>.delayed(Duration.zero);
      expect(queryOwnerClosed, isFalse);
      gate.complete(
        const BotConversationPage(botId: 'bot-a', conversations: []),
      );
      await queryOwnerClose;
      expect(client.botsQueries.state.conversationPage?.botId, 'bot-b');
    } finally {
      if (!gate.isCompleted) {
        gate.complete(
          const BotConversationPage(botId: 'bot-a', conversations: []),
        );
      }
      await client.close(
        budget: ClientCloseBudget(const Duration(seconds: 30)),
      );
    }
  });

  test(
    'foreign conversation responses fail without publishing another bot',
    () async {
      final transport = _BotsTransport();
      final client = AnyworkClient(
        transport: transport,
        scope: transport.lifecycleScope.child('client'),
        clientId: 'bots-foreign',
      );
      addTearDown(
        () => client.close(
          budget: ClientCloseBudget(const Duration(seconds: 30)),
        ),
      );
      transport.conversationsGate = Completer<BotConversationPage>();
      final query = client.botsQueries.listConversations('bot-b');
      final rejected = expectLater(
        query,
        throwsA(
          isA<StudioFailure>().having(
            (failure) => failure.code,
            'code',
            StudioFailureCode.protocol,
          ),
        ),
      );
      transport.conversationsGate!.complete(
        const BotConversationPage(botId: 'bot-a', conversations: []),
      );
      await rejected;
      expect(client.botsQueries.state.conversationPage, isNull);
      expect(
        client.botsQueries.state.conversationError?.code,
        StudioFailureCode.protocol,
      );
    },
  );
}
