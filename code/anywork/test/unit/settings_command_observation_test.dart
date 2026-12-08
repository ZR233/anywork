import 'package:anywork_client/observation_requests.dart';
import 'package:anywork_client/observation_composition.dart';

import '../support/test_app_lifecycle.dart';

import 'dart:async';

import 'package:anywork/src/infrastructure/demo/studio_demo_api.dart'
    show demoAccountCatalogFixture;
import 'package:anywork_client/studio_client.dart';
import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/accounts_ports.dart';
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

class _SettingsTopicTransport extends TestDemoStudioTransport {
  _SettingsTopicTransport({super.accountCatalog});

  final baselines = <String, Object>{};
  final ready = Completer<void>();
  final updates = <Object>[];

  @override
  TestObservationFrames testObservationFrames(
    ObservationRequest<Object?> topic,
    TestObservationFrames upstream,
  ) {
    if (StudioObservation.of(topic) != StudioObservation.settingsConfig &&
        StudioObservation.of(topic) != StudioObservation.modelCatalog) {
      return upstream;
    }
    var receivedBaseline = false;
    return TestObservationFrames.stream(
      upstream.frames.map((frame) {
        if (!receivedBaseline && frame is ObservationRawSnapshot) {
          receivedBaseline = true;
          baselines[topic.exportId] = frame.payload;
          if (baselines.length == 2 && !ready.isCompleted) ready.complete();
        } else if (frame is ObservationRawSnapshot) {
          updates.add(frame.payload);
        }
        return frame;
      }),
    );
  }
}

class _GatedProbeTransport extends _SettingsTopicTransport {
  final _probes = <OperationId, Completer<void>>{};

  @override
  Future<void> waitForDemoModelProbe(OperationId operationId) =>
      _probes.putIfAbsent(operationId, Completer<void>.new).future;

  Future<void> finishProbe(OperationId id) async {
    _probes.remove(id)!.complete();
    await Future<void>.delayed(Duration.zero);
  }

  void finishPendingProbes() {
    for (final probe in _probes.values) {
      probe.complete();
    }
    _probes.clear();
  }
}

const _probeAccount = NativeAccountIdentity('demo-probe');
const _originalEndpoint = 'https://original.example/v1';

Future<SettingsCommandReply> _createProbeAccount(
  _GatedProbeTransport transport,
  String operation,
) async => transport.createAccount(
  (await transport.readSettingsState()).revision,
  CreateAccountCommand(
    identity: _probeAccount,
    name: 'Probe fixture',
    protocol: 'open_ai_compatible',
    baseUrl: _originalEndpoint,
    secret: const AccountSecretCommand.replace('demo-fixture'),
  ),
  operationId: OperationId(operation),
);

AccountSettingsView _probeSettings(SettingsStateSnapshot snapshot) =>
    snapshot.accounts.firstWhere((item) => item.id == _probeAccount.accountId);

void main() {
  test('demo retires account probes on replacement and recreation', () async {
    final transport = _GatedProbeTransport();
    final graph = testAppGraph(
      transport: transport,
      statisticsFeed: const TestStatisticsFeedPort(),
    );
    await graph.client.bootstrap();
    final topics = _SettingsDemands(graph.client);
    addTearDown(topics.release);
    addTearDown(transport.finishPendingProbes);
    await transport.ready.future;
    await _createProbeAccount(transport, 'first-account');

    Future<ModelSyncAdmission> start(String id) => transport.syncAccountModels(
      _probeAccount,
      operationId: OperationId(id),
    );
    Future<ModelCatalogStatusView> currentStatus() async {
      final frame = await transport.readAccountDomain(
        const AccountModelsTarget(_probeAccount),
      ) as AccountModelsFrame;
      return frame.catalog!.status;
    }

    Future<SettingsCommandReply> patch(
      PatchAccountCommand command,
      String operation,
    ) async => transport.patchAccount(
      (await transport.readSettingsState()).revision,
      command,
      operationId: OperationId(operation),
    );
    void expectFresh(ModelCatalogStatusView status, int retired) {
      expect(status.queryGeneration, greaterThan(retired));
      expect(status.supported, isTrue);
      expect(status.source, ModelCatalogSource.defaultDefinition);
      expect(status.probing, isFalse);
      expect(status.operationId, isNull);
      expect(status.lastSuccessAt, isNull);
      expect(status.checkedAt, isNull);
      expect(status.error, isNull);
      expect(status.cacheWarning, isNull);
    }

    Future<void> expectPending(ModelSyncAdmission admission) async {
      final status = await currentStatus();
      expect(status.probing, isTrue);
      expect(status.operationId, admission.operationId.value);
      expect(status.queryGeneration, admission.queryGeneration);
      final joined = await start('join-${admission.operationId.value}');
      expect(joined.joinedExisting, isTrue);
      expect(joined.operationId, admission.operationId);
    }

    final seeded = await start('seed-online');
    await transport.finishProbe(seeded.operationId);
    expect((await currentStatus()).source, ModelCatalogSource.online);
    final old = await start('a-old');
    final beforeRename = await transport.readSettingsState();
    final renamed = await patch(
      const PatchAccountCommand(
        identity: _probeAccount,
        name: AccountTextPatch.set('Renamed fixture'),
      ),
      'rename-only',
    );
    final noChange = await patch(
      const PatchAccountCommand(
        identity: _probeAccount,
        baseUrl: AccountTextPatch.set(_originalEndpoint),
      ),
      'no-change',
    );
    expect(
      renamed.snapshot.modelCatalogRevision,
      beforeRename.modelCatalogRevision,
    );
    expect(noChange.receipt.disposition, CommitDisposition.noChange);
    expect(noChange.snapshot.revision, renamed.snapshot.revision);
    await expectPending(old);

    final replaced = await patch(
      const PatchAccountCommand(
        identity: _probeAccount,
        baseUrl: AccountTextPatch.set('https://replacement.example/v1'),
        secret: AccountSecretCommand.clear(),
      ),
      'replace-with-b',
    );
    expect(
      replaced.snapshot.modelCatalogRevision,
      renamed.snapshot.modelCatalogRevision + 1,
    );
    expectFresh(
      _probeSettings(replaced.snapshot).modelCatalog,
      old.queryGeneration,
    );
    expectFresh(await currentStatus(), old.queryGeneration);
    final middle = await start('b');
    expect(middle.joinedExisting, isFalse);
    await transport.finishProbe(old.operationId);
    await expectPending(middle);

    final restored = await patch(
      const PatchAccountCommand(
        identity: _probeAccount,
        baseUrl: AccountTextPatch.set(_originalEndpoint),
        secret: AccountSecretCommand.replace('demo-fixture'),
      ),
      'replace-back-with-a',
    );
    expectFresh(
      _probeSettings(restored.snapshot).modelCatalog,
      middle.queryGeneration,
    );
    final returned = await start('a-new');
    expect(returned.joinedExisting, isFalse);
    await transport.finishProbe(middle.operationId);
    await expectPending(returned);

    await transport.removeAccount(
      (await transport.readSettingsState()).revision,
      _probeAccount.accountId,
      operationId: const OperationId('remove-pending-account'),
    );
    final deleted = await transport.readAccountDomain(
      const AccountModelsTarget(_probeAccount),
    ) as AccountModelsFrame;
    expect(deleted.catalog, isNull);
    final recreated = await _createProbeAccount(transport, 'recreate-account');
    expectFresh(
      _probeSettings(recreated.snapshot).modelCatalog,
      returned.queryGeneration,
    );
    final newest = await start('recreated');
    expect(newest.joinedExisting, isFalse);
    await transport.finishProbe(returned.operationId);
    await expectPending(newest);
    await transport.finishProbe(newest.operationId);
    final terminal = await currentStatus();
    expect(terminal.operationId, newest.operationId.value);
    expect(terminal.source, ModelCatalogSource.online);
    expect(terminal.probing, isFalse);

    // Verify the replacement's fresh status was also delivered as a catalog event.
    final replacementEvent = transport.updates
        .whereType<ModelCatalogState>()
        .singleWhere(
          (event) =>
              event.snapshot.modelCatalogRevision ==
              replaced.snapshot.modelCatalogRevision,
        );
    expectFresh(
      _probeSettings(replacementEvent.snapshot).modelCatalog,
      old.queryGeneration,
    );
  });

  test('demo auto compact commits the same effective context to the reply and both observers', () async {
    final fixture = demoAccountCatalogFixture;
    final template = fixture.templates.first;
    final seedModels = fixture.modelsFor(template.modelCatalogId);
    final selected = seedModels.first;
    final automatic = ModelContextView(
      contextWindow: selected.contextWindow,
      autoCompactLimit: 100000,
    );
    final transport = _SettingsTopicTransport(
      accountCatalog: AccountCatalogView(
        schemaVersion: fixture.schemaVersion,
        revision: fixture.revision,
        templates: fixture.templates,
        modelCatalogs: {
          ...fixture.modelCatalogs,
          template.modelCatalogId: [
            selected.copyWith(context: automatic),
            ...seedModels.skip(1),
          ],
        },
      ),
    );
    final graph = testAppGraph(
      transport: transport,
      statisticsFeed: const TestStatisticsFeedPort(),
    );
    final client = graph.client;
    await client.bootstrap();
    final topics = _SettingsDemands(client);
    addTearDown(topics.release);
    await transport.ready.future;
    final identity = NativeAccountIdentity(template.id);
    final model = AccountModelIdentity(
      account: identity,
      modelId: selected.modelId,
    );
    final target = AccountModelsTarget(identity);
    final observation = await transport.lifecycleRoot
        .open<AccountDomainObservation>(
          'account-model-fixture',
          (operation) => transport.openAccountObservation(
            target,
            resourceId: operation.resourceId,
          ),
          ownership: ClientOwnership.proxy,
        )
        .ready;
    addTearDown(observation.close);
    final first = await observation.next() as AccountModelsFrame;
    expect(first.catalog!.model(model.modelId)!.context, automatic);
    final catalogBaseline =
        transport.baselines[StudioObservation.modelCatalog.exportId]
            as ModelCatalogState;
    expect(
      catalogBaseline.snapshot.accounts.first.models.first.context,
      automatic,
    );

    var previous = await transport.readSettingsState();
    for (final (label, intent, changed, raw) in [
      ('clear-absent', const AutoCompactIntent.clear(), false, null),
      ('set-fixture-default', AutoCompactIntent.set(100000), false, null),
      ('set-override', AutoCompactIntent.set(12345), true, 12345),
      ('repeat-override', AutoCompactIntent.set(12345), false, 12345),
      ('clear-existing', const AutoCompactIntent.clear(), true, null),
    ]) {
      final emissions = transport.updates.length;
      final reply = await transport.setAccountModelAutoCompact(
        previous.revision,
        model,
        intent,
        operationId: OperationId(label),
      );
      await Future<void>.delayed(Duration.zero);
      final delta = changed ? 1 : 0;
      final revision = previous.revision + delta;
      final catalogRevision = previous.modelCatalogRevision + delta;
      final effective = raw ?? automatic.autoCompactLimit;
      expect(
        reply.receipt.disposition,
        changed ? CommitDisposition.applied : CommitDisposition.noChange,
        reason: label,
      );
      expect(reply.receipt.targets.single.revision, revision, reason: label);
      expect(reply.snapshot.revision, revision, reason: label);
      expect(
        reply.snapshot.modelCatalogRevision,
        catalogRevision,
        reason: label,
      );
      expect(
        reply.snapshot.accounts.first.autoCompactLimits.containsKey(
          model.modelId,
        ),
        raw != null,
        reason: label,
      );
      expect(
        reply
            .snapshot
            .accounts
            .first
            .autoCompactLimits[model.modelId]
            ?.overrideLimit,
        raw,
        reason: label,
      );
      expect(
        reply.snapshot.accounts.first.models.first.context.autoCompactLimit,
        effective,
        reason: label,
      );
      final replyFrame = reply.accountFrames
          .whereType<AccountModelsFrame>()
          .single;
      expect(replyFrame.stamp.revision, catalogRevision, reason: label);
      expect(
        replyFrame.catalog!.model(model.modelId)!.context.autoCompactLimit,
        effective,
        reason: label,
      );
      expect(client.settings.state.settingsRevision, revision, reason: label);
      expect(client.modelCatalogRevision, catalogRevision, reason: label);
      expect(
        graph.models.state.value.model(model)!.context.autoCompactLimit,
        effective,
        reason: label,
      );
      final delivered = transport.updates.skip(emissions).toList();
      expect(
        delivered.map(_settingsExportId),
        changed
            ? [
                StudioObservation.settingsConfig.exportId,
                StudioObservation.modelCatalog.exportId,
              ]
            : <String>[],
        reason: label,
      );
      if (changed) {
        final event = delivered.last as ModelCatalogState;
        expect(
          event.snapshot.accounts.first.models.first.context.autoCompactLimit,
          effective,
        );
        final frame = await observation.next() as AccountModelsFrame;
        expect(frame.stamp.revision, catalogRevision);
        expect(
          frame.catalog!.model(model.modelId)!.context.autoCompactLimit,
          effective,
        );
      }
      previous = reply.snapshot;
    }
  });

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
      final topics = _SettingsDemands(client);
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
      expect(transport.updates.map(_settingsExportId), [
        StudioObservation.settingsConfig.exportId,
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
      expect(transport.updates.skip(1).map(_settingsExportId), [
        StudioObservation.settingsConfig.exportId,
        StudioObservation.modelCatalog.exportId,
        StudioObservation.settingsConfig.exportId,
        StudioObservation.modelCatalog.exportId,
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
          .cast<ModelCatalogState>()
          .toList();
      expect(probeUpdates, hasLength(4));
      expect(
        probeUpdates[1].snapshot.accounts
            .firstWhere((item) => item.id == usable.accountId)
            .modelCatalog
            .source,
        ModelCatalogSource.online,
      );
      expect(
        probeUpdates.last.snapshot.accounts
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

final class _SettingsDemands {
  _SettingsDemands(AnyworkClient client)
    : config = client.channels.observeSettingsConfig(),
      catalog = client.channels.observeModelCatalog();
  final ClientLease config;
  final ClientLease catalog;
  Future<void> release() async =>
      Future.wait([config.release(), catalog.release()]);
}

String _settingsExportId(Object snapshot) => switch (snapshot) {
  SettingsConfigState() => StudioObservation.settingsConfig.exportId,
  ModelCatalogState() => StudioObservation.modelCatalog.exportId,
  _ => throw StateError('Unexpected settings update: $snapshot'),
};
