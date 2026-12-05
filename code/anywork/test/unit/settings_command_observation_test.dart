import '../support/test_app_lifecycle.dart';

import 'dart:async';

import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/model_directory.dart';

import '../support/test_statistics_feed.dart';

import 'package:flutter_test/flutter_test.dart';

import '../support/recording_demo_transport.dart';

class _SettingsTransport extends RecordingDemoTransport {
  final entered = <OperationId, Completer<void>>{};
  final released = <OperationId, Completer<void>>{};
  final calls = <OperationId>[];

  Completer<void> entry(OperationId id) =>
      entered.putIfAbsent(id, Completer<void>.new);
  Completer<void> release(OperationId id) =>
      released.putIfAbsent(id, Completer<void>.new);

  @override
  Future<SettingsCommandReply> applySettingsField(
    SettingsFieldCommand command, {
    required OperationId operationId,
  }) async {
    calls.add(operationId);
    entry(operationId).complete();
    await release(operationId).future;
    return super.applySettingsField(command, operationId: operationId);
  }
}

class _SettingsTopicTransport extends RecordingDemoTransport {
  final baselines = <ProductTopic>{};
  final ready = Completer<void>();
  final updates = <ProductTopicEventPayload>[];

  @override
  TestTopicFrames testProductTopicFrames(
    ProductTopic topic,
    TestTopicFrames upstream,
  ) {
    if (topic is! SettingsConfigTopic && topic is! ModelCatalogTopic) {
      return upstream;
    }
    return TestTopicFrames.stream(
      upstream.frames.map((frame) {
        if (frame is ProductTopicBaselineFrame) {
          baselines.add(topic);
          if (baselines.length == 2 && !ready.isCompleted) ready.complete();
        } else if (frame is ProductTopicDataFrame) {
          updates.add(frame.event.payload);
        }
        return frame;
      }),
    );
  }
}

void main() {
  test(
    'demo settings and catalog topics advance independently through the SDK',
    () async {
      final transport = _SettingsTopicTransport();
      final graph = testAppGraph(
        transport: transport,
        statisticsFeed: const TestStatisticsFeedPort(),
      );
      final client = graph.client;
      await client.bootstrap();
      final topics = client.channels.acquireTopics([
        const SettingsConfigTopic(),
        const ModelCatalogTopic(),
      ]);
      addTearDown(topics.release);
      await transport.ready.future;
      final initial = await transport.readSettingsState();
      final setting = GeneralCompactTimelineCommand(
        !initial.general.compactTimeline,
      );
      final changed = await transport.applySettingsField(
        setting,
        operationId: const OperationId('only-settings'),
      );
      final unchanged = await transport.applySettingsField(
        setting,
        operationId: const OperationId('settings-no-change'),
      );
      await Future<void>.delayed(Duration.zero);
      expect(changed.snapshot.revision, initial.revision + 1);
      expect(unchanged.receipt.disposition, CommitDisposition.noChange);
      expect(unchanged.snapshot.revision, changed.snapshot.revision);
      expect(client.settings.state.settingsRevision, changed.snapshot.revision);
      expect(client.modelCatalogRevision, initial.modelCatalogRevision);
      expect(transport.updates.map((item) => item.topic), [
        const SettingsConfigTopic(),
      ]);

      const missingCredential = NativeAccountIdentity(
        'missing-demo-credential',
      );
      const usable = NativeAccountIdentity('ready-demo-credential');
      Future<SettingsCommandReply> create(
        int revision,
        NativeAccountIdentity identity,
        AccountSecretCommand secret,
      ) => transport.createAccount(
        revision,
        CreateAccountCommand(
          identity: identity,
          name: identity.accountId,
          protocol: 'open_ai_compatible',
          baseUrl: 'https://fixture.example/v1',
          secret: secret,
          customModels: const [
            AccountModelCommand(
              modelId: 'manual-contract',
              displayName: 'Model',
              wireApi: 'chat_completions',
              contextWindow: null,
              maxOutputTokens: null,
            ),
          ],
        ),
        operationId: OperationId('create-${identity.accountId}'),
      );
      final missing = await create(
        changed.snapshot.revision,
        missingCredential,
        const AccountSecretCommand.clear(),
      );
      final account = await create(
        missing.snapshot.revision,
        usable,
        const AccountSecretCommand.replace('synthetic-fixture'),
      );
      await Future<void>.delayed(Duration.zero);
      expect(client.settings.state.settingsRevision, account.snapshot.revision);
      expect(client.modelCatalogRevision, initial.modelCatalogRevision + 2);
      expect(transport.updates.skip(1).map((item) => item.topic), [
        const SettingsConfigTopic(),
        const ModelCatalogTopic(),
        const SettingsConfigTopic(),
        const ModelCatalogTopic(),
      ]);

      await transport.syncAccountModels(
        usable,
        operationId: const OperationId('successful-probe'),
      );
      await Future<void>.delayed(Duration.zero);
      await transport.syncAccountModels(
        missingCredential,
        operationId: const OperationId('failed-probe'),
      );
      await Future<void>.delayed(Duration.zero);
      final latest = await transport.readSettingsState();
      expect(client.settings.state.settingsRevision, account.snapshot.revision);
      expect(client.modelCatalogRevision, latest.modelCatalogRevision);
      expect(
        latest.modelCatalogRevision,
        account.snapshot.modelCatalogRevision + 4,
      );
      final probeUpdates = transport.updates
          .skip(5)
          .cast<ModelCatalogStateChangedPayload>()
          .toList();
      expect(probeUpdates, hasLength(4));
      expect(
        probeUpdates[1].state.accounts
            .firstWhere((item) => item.id == usable.accountId)
            .modelCatalog
            .source,
        ModelCatalogSource.online,
      );
      expect(
        probeUpdates.last.state.accounts
            .firstWhere((item) => item.id == missingCredential.accountId)
            .modelCatalog
            .error
            ?.kind,
        ModelCatalogFailure.configuration,
      );
    },
  );

  test('created no-charge account clears to automatic without replaying an override', () async {
    final graph = testAppGraph(
      transport: RecordingDemoTransport(),
      statisticsFeed: const TestStatisticsFeedPort(),
      clientId: 'created-billing',
    );
    addTearDown(
      () => graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
    );
    await graph.client.bootstrap();
    final summaries = graph.accounts.observeSummaries();
    addTearDown(summaries.release);
    await graph.accounts.state.waitFor((value) => value.loaded);
    await graph.accounts.loadTemplates();
    final template = graph.accounts.state.value.templates.templates.first;
    const identity = NativeAccountIdentity('created-no-charge');
    final create = CreateAccountCommand(
      identity: identity,
      name: template.displayName,
      templateId: template.id,
      protocol: template.protocol,
      baseUrl: template.baseUrl,
      secret: const AccountSecretCommand.clear(),
      initialBillingPolicy: const BillingPolicy.noCharge(),
    );
    await graph.accounts.create(create);
    await graph.accounts.state.waitFor(
      (value) => value.account(identity) != null,
    );
    AccountSummary current() => graph.accounts.state.value.account(identity)!;
    expect(current().billingKind, BillingKind.noCharge);
    expect(current().billingPolicyOverride?.kind, BillingKind.noCharge);
    await graph.accounts.patch(
      const PatchAccountCommand(
        identity: identity,
        name: AccountTextPatch.set('Edited connection'),
        baseUrl: AccountTextPatch.set('https://changed.example/v1'),
      ),
    );
    expect(current().billingKind, BillingKind.noCharge);
    expect(current().billingPolicyOverride?.kind, BillingKind.noCharge);
    await graph.accounts.setBillingPolicy(identity, null);
    await graph.accounts.state.waitFor(
      (value) => value.account(identity)?.billingPolicyOverride == null,
    );
    expect(current().billingKind, BillingKind.unknown);
    expect(current().billingPolicyOverride, isNull);
    // Ordinary patches cannot carry any billing snapshot to replay a stale override.
    await graph.accounts.patch(
      const PatchAccountCommand(
        identity: identity,
        name: AccountTextPatch.set('Stale editor name'),
      ),
    );
    expect(current().billingKind, BillingKind.unknown);
    expect(current().billingPolicyOverride, isNull);
    await graph.accounts.setBillingPolicy(
      identity,
      const BillingPolicy.subscription(OveragePolicy.included()),
    );
    await graph.accounts.state.waitFor(
      (value) =>
          value.account(identity)?.billingPolicyOverride?.kind ==
          BillingKind.subscription,
    );
    await graph.accounts.patch(const PatchAccountCommand(identity: identity));
    expect(current().billingKind, BillingKind.subscription);
    expect(current().billingPolicyOverride?.kind, BillingKind.subscription);
    await graph.accounts.remove(identity);
    await graph.accounts.state.waitFor(
      (value) => value.account(identity) == null,
    );
    await graph.accounts.create(
      CreateAccountCommand(
        identity: identity,
        name: template.displayName,
        templateId: template.id,
        protocol: template.protocol,
        baseUrl: template.baseUrl,
        secret: const AccountSecretCommand.clear(),
      ),
    );
    await graph.accounts.state.waitFor(
      (value) => value.account(identity) != null,
    );
    expect(current().billingKind, BillingKind.unknown);
    expect(current().billingPolicyOverride, isNull);
    await graph.accounts.setBillingPolicy(
      identity,
      const BillingPolicy.noCharge(),
    );
    await graph.accounts.setBillingPolicy(identity, null);
    await graph.accounts.state.waitFor(
      (value) => value.account(identity)?.billingPolicyOverride == null,
    );
    expect(current().billingKind, BillingKind.unknown);
  });

  test('model commands observe their own canonical content and retain independent settings', () async {
    final graph = testAppGraph(
      transport: RecordingDemoTransport(),
      statisticsFeed: const TestStatisticsFeedPort(),
      clientId: 'enabled-receipt',
    );
    addTearDown(
      () => graph.close(budget: ClientCloseBudget(const Duration(seconds: 5))),
    );
    await graph.client.bootstrap();
    final summaries = graph.accounts.observeSummaries();
    addTearDown(summaries.release);
    final directory = graph.models.observeDirectory();
    addTearDown(directory.release);
    await graph.accounts.state.waitFor((value) => value.loaded);
    await graph.models.state.waitFor(
      (value) => value.accounts.values.any(
        (resource) => resource.loaded && resource.value!.models.isNotEmpty,
      ),
    );
    final account = modelSelectionAccounts(
      graph.accounts.state.value,
      graph.models.state.value,
    ).first;
    final identity = NativeAccountIdentity(account.id);
    final model = AccountModelIdentity(
      account: identity,
      modelId: account.models.first.modelId,
    );
    final operation = await graph.models.setEnabled(model, false);
    expect(graph.models.state.value.model(model)!.enabled, isFalse);
    expect(operation.isPending, isFalse);
    expect(operation.error, isNull);
    expect(operation.observed, isTrue);
    await graph.accounts.setBillingPolicy(
      identity,
      const BillingPolicy.noCharge(),
    );
    expect(
      graph.accounts.state.value.account(identity)!.billingPolicyOverride?.kind,
      BillingKind.noCharge,
    );
    expect(
      graph.accounts.state.value.account(identity)!.billingKind,
      BillingKind.noCharge,
    );
    await graph.accounts.setBillingPolicy(identity, null);
    expect(
      graph.accounts.state.value.account(identity)!.billingPolicyOverride?.kind,
      isNull,
    );
    await graph.accounts.patch(
      PatchAccountCommand(
        identity: identity,
        customModels: AccountModelsPatch.set([
          for (final model in account.models.where(
            (model) => model.origin == ModelOrigin.manual,
          ))
            AccountModelCommand(
              modelId: model.modelId,
              displayName: model.displayName,
              wireApi: model.wireApi,
              contextWindow: model.contextWindow,
              maxOutputTokens: model.maxOutputTokens,
            ),
          const AccountModelCommand(
            modelId: 'manual-receipt',
            displayName: 'Manual',
            wireApi: 'chat',
            contextWindow: 1000,
            maxOutputTokens: 100,
          ),
        ]),
      ),
    );
    await graph.models.removeManual(
      AccountModelIdentity(account: identity, modelId: 'manual-receipt'),
    );
    expect(
      graph.models.state.value.accounts[identity]!.value!.models.any(
        (m) => m.modelId == 'manual-receipt',
      ),
      isFalse,
    );
  });

  test(
    'old Settings ACK cannot clear newer intent and never rereads bootstrap',
    () async {
      final transport = _SettingsTransport();
      final client = testAnyworkClient(
        transport: transport,
        clientId: 'settings',
      );
      await client.bootstrap();
      final commands = client.settingsCommands;
      final first = commands.applySettingsField(
        const GeneralFollowActiveTurnCommand(false),
        mutationKey: 'follow',
      );
      final x = client.mutations.latest('settings:follow')!;
      final second = commands.applySettingsField(
        const GeneralFollowActiveTurnCommand(true),
        mutationKey: 'follow',
      );
      final y = client.mutations.latest('settings:follow')!;
      expect(x.id, isNot(y.id));
      await transport.entry(x.id).future;
      transport.release(x.id).complete();
      await first;
      await transport.entry(y.id).future;
      expect(x.state.value.observed, isTrue);
      expect(client.settings.state.commands['follow']?.isPending, isTrue);
      expect(client.mutations.latest('settings:follow')?.id, y.id);
      transport.release(y.id).complete();
      await second;
      expect(y.state.value.observed, isTrue);
      expect(client.settings.state.commands.containsKey('follow'), isFalse);
      expect(transport.bootstrapCalls, 1);
      expect(transport.calls, [x.id, y.id]);
      expect((await client.close(budget: testCloseBudget())).complete, isTrue);
    },
  );
}
