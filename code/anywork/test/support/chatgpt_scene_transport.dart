import 'test_app_lifecycle.dart';
import 'test_resource_owners.dart';

import 'fake_studio/studio_demo_api.dart';

import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/accounts_ports.dart';
import 'package:anywork_client/studio_client.dart';

import '../../../anywork_client/test/support/accounts_test_runtime.dart';

/// Controls external replies only. The account Client, command lanes, router,
/// Riverpod projections and widgets are production implementations.
class ChatGptSceneTransport extends TestDemoStudioTransport {
  ChatGptSceneTransport() : super(accountCatalog: _catalog());
  final _observers = <AccountObservationTarget, Set<TestAccountObservation>>{};
  final logins = <String, ChatGptLoginSnapshot>{};
  final authenticated = <String, ChatGptAccountInfo>{};
  final connections = <String, ChatGptConnectionState>{};
  final pending = <String, String>{};
  final discardedRegistrations = <String>[];
  final signOuts = <String>[];
  final loginOptions =
      <({bool confirmLegacyRebind, bool requestPlanConsent})>[];
  ChatGptSignOutResult signOutResult = ChatGptSignOutResult.remoteConfirmed;
  String? _epoch;
  int starts = 0;
  int creates = 0;
  int cancels = 0;
  int queries = 0;
  CreateAccountCommand? created;
  PatchAccountCommand? patched;
  bool failNextPatch = false;

  static AccountCatalogView _catalog() {
    const catalog = demoAccountCatalogFixture;
    return AccountCatalogView(
      schemaVersion: catalog.schemaVersion,
      revision: catalog.revision,
      templates: [
        ...catalog.templates.where((template) => template.id != 'openai'),
        const AccountTemplateView(
          id: 'openai',
          displayName: 'OpenAI',
          description: '',
          baseUrl: 'https://api.openai.com/v1',
          credentialLabel: 'API key',
          credentialEnv: 'OPENAI_API_KEY',
          modelCatalogId: 'openai',
          protocol: 'open_ai',
          suggestedModelId: 'gpt-5',
          defaultBillingPolicy: BillingPolicy.subscription(
            OveragePolicy.unknown(),
          ),
          supportsModelDiscovery: true,
          supportsUsageQuery: false,
        ),
      ],
      modelCatalogs: catalog.modelCatalogs,
    );
  }

  static const accountInfo = ChatGptAccountInfo(
    issuer: 'https://auth.openai.com',
    subject: 'subject-test',
    issuedClientId: 'issued-client-test',
    email: 'subscriber@example.test',
    grantedScopes: ['openid', 'chatgpt.tokens.use.direct'],
  );

  ResourceStamp stamp(String key, int revision) =>
      ResourceStamp(resourceKey: key, ownerEpoch: _epoch!, revision: revision);

  static const accountWithoutPlan = ChatGptAccountInfo(
    issuer: 'https://auth.openai.com',
    subject: 'subject-test',
    issuedClientId: 'issued-client-test',
    email: 'subscriber@example.test',
    grantedScopes: ['openid'],
  );

  AccountDomainFrame _enrich(AccountDomainFrame frame) => switch (frame) {
    AccountSummariesFrame(:final accounts) => AccountSummariesFrame(
      frame.stamp,
      accounts.map((account) {
        final id = account.identity.accountId;
        final connection = connections[id];
        if (connection == null) return account;
        return AccountSummary(
          identity: account.identity,
          name: account.name,
          brandKey: account.brandKey,
          displayEndpoint: account.displayEndpoint,
          chatgptAccount: authenticated[id],
          chatgptConnection: connection,
          isDefault: account.isDefault,
          billingPolicy: BillingPolicy.subscription(OveragePolicy.unknown()),
          credentialReady:
              connection == ChatGptConnectionState.connectedWithSubscription,
          usageQueryRevision: account.usageQueryRevision,
          capabilities: const AccountCapabilities(
            setDefault: true,
            edit: true,
            remove: true,
            queryUsage: false,
            syncModels: true,
            editModels: true,
            acpAuth: false,
          ),
        );
      }),
    ),
    AccountDetailFrame(:final identity, :final account)
        when account is NativeAccountDetails &&
            connections.containsKey(identity.accountId) =>
      AccountDetailFrame(
        frame.stamp,
        identity,
        NativeAccountDetails(
          identity: account.identity,
          name: account.name,
          authentication: AccountAuthenticationMethod.chatGpt,
          chatgptAccount: authenticated[identity.accountId],
          chatgptConnection: connections[identity.accountId],
          protocol: account.protocol,
          templateId: account.templateId,
          baseUrl: account.baseUrl,
          hasBearerToken: false,
          credentialRequired: false,
          usageQueryRevision: account.usageQueryRevision,
          customModels: account.customModels,
        ),
        modelConfiguration: frame.modelConfiguration,
      ),
    _ => frame,
  };

  @override
  Future<AccountDomainFrame> readAccountDomain(
    AccountObservationTarget target,
  ) async {
    if (target case ChatGptLoginTarget(:final loginId)) {
      final snapshot = logins[loginId]!;
      return ChatGptLoginFrame(stamp(target.key, snapshot.revision), snapshot);
    }
    final original = await super.readAccountDomain(target);
    _epoch = original.stamp.ownerEpoch;
    return _enrich(original);
  }

  @override
  Future<AccountDomainObservation> openAccountObservation(
    AccountObservationTarget target, {
    required ClientResourceId resourceId,
  }) => ownTestAccountObservation(contentScope, resourceId, (operation) async {
    late TestAccountObservation observation;
    observation = TestAccountObservation(
      () => _observers[target]?.remove(observation),
      resourceId: operation.resourceId,
    );
    _observers.putIfAbsent(target, () => {}).add(observation);
    observation.emit(await readAccountDomain(target));
    return observation;
  });

  void emit(AccountDomainFrame frame) {
    for (final observer
        in _observers[frame.target]?.toList() ?? <TestAccountObservation>[]) {
      observer.emit(frame);
    }
  }

  void loginPhase(
    String loginId,
    ChatGptLoginPhase phase, {
    int? revision,
    ChatGptLoginFailure? failure,
    bool issued = false,
    ChatGptAccountInfo account = accountInfo,
  }) {
    final before = logins[loginId]!;
    if (issued) pending[before.accountId] = accountInfo.issuedClientId;
    final snapshot = ChatGptLoginSnapshot(
      loginId: loginId,
      editorId: before.editorId,
      accountId: before.accountId,
      revision: revision ?? before.revision + 1,
      phase: phase,
      account: phase == ChatGptLoginPhase.succeeded ? account : null,
      pendingIssuedClientId: pending[before.accountId],
      failure: failure,
    );
    logins[loginId] = snapshot;
    emit(
      ChatGptLoginFrame(
        stamp('chatgpt-login:$loginId', snapshot.revision),
        snapshot,
      ),
    );
  }

  @override
  Future<ChatGptLoginCommandReply> startChatGptLogin({
    required String loginId,
    required String editorId,
    required String accountId,
    required bool confirmLegacyRebind,
    required bool requestPlanConsent,
  }) async {
    starts++;
    loginOptions.add((
      confirmLegacyRebind: confirmLegacyRebind,
      requestPlanConsent: requestPlanConsent,
    ));
    logins[loginId] = ChatGptLoginSnapshot(
      loginId: loginId,
      editorId: editorId,
      accountId: accountId,
      revision: 1,
      phase: ChatGptLoginPhase.awaitingBrowser,
      pendingIssuedClientId: pending[accountId],
    );
    return ChatGptLoginCommandReply(
      stamp: stamp('chatgpt-login:$loginId', 1),
      snapshot: logins[loginId]!,
    );
  }

  @override
  Future<ChatGptLoginCommandReply> cancelChatGptLogin({
    required String loginId,
    required String editorId,
    required String accountId,
  }) async {
    cancels++;
    loginPhase(loginId, ChatGptLoginPhase.cancelled);
    final snapshot = logins[loginId]!;
    return ChatGptLoginCommandReply(
      stamp: stamp('chatgpt-login:$loginId', snapshot.revision),
      snapshot: snapshot,
    );
  }

  Future<void> setConnection(
    String accountId,
    ChatGptConnectionState state,
  ) async {
    connections[accountId] = state;
    advanceAccountSettingsRevision();
    emit(await readAccountDomain(const AccountSummariesTarget()));
    final identity = NativeAccountIdentity(accountId);
    emit(await readAccountDomain(AccountDetailTarget(identity)));
  }

  @override
  Future<void> discardChatGptPendingRegistration(String accountId) async {
    discardedRegistrations.add(accountId);
    pending.remove(accountId);
    if (connections[accountId] == ChatGptConnectionState.pendingVerification) {
      await setConnection(accountId, ChatGptConnectionState.unregistered);
    }
  }

  @override
  Future<ChatGptSignOutResult> signOutChatGpt(String accountId) async {
    signOuts.add(accountId);
    await setConnection(accountId, ChatGptConnectionState.signedOut);
    return signOutResult;
  }

  void _saveLogin(String accountId, SelectChatGptAuthentication intent) {
    final account = logins[intent.loginId]!.account!;
    authenticated[accountId] = account;
    connections[accountId] = account.hasSubscriptionPermission
        ? ChatGptConnectionState.connectedWithSubscription
        : ChatGptConnectionState.connectedWithoutSubscription;
    pending.remove(accountId);
  }

  Future<SettingsCommandReply> _committed(SettingsCommandReply reply) async {
    final frames = [
      await readAccountDomain(const AccountSummariesTarget()),
      ...reply.accountFrames.map(_enrich),
    ];
    for (final frame in frames) {
      emit(frame);
    }
    final receipt = reply.receipt;
    return SettingsCommandReply(
      snapshot: reply.snapshot,
      accountFrames: frames,
      receipt: StudioCommandReceipt(
        operationId: receipt.operationId,
        disposition: receipt.disposition,
        targets: receipt.targets,
        effect: receipt.effect,
        effective: receipt.effective,
        durable: true,
        requiresIdentityObservation: receipt.requiresIdentityObservation,
      ),
    );
  }

  @override
  Future<SettingsCommandReply> applySettingsField(
    SettingsFieldCommand command, {
    required OperationId operationId,
  }) async => _committed(
    await super.applySettingsField(command, operationId: operationId),
  );

  @override
  Future<SettingsCommandReply> createAccount(
    int revision,
    CreateAccountCommand command, {
    required OperationId operationId,
  }) async {
    creates++;
    created = command;
    if (command.authentication case final SelectChatGptAuthentication intent) {
      _saveLogin(command.identity.accountId, intent);
    }
    return _committed(
      await super.createAccount(revision, command, operationId: operationId),
    );
  }

  @override
  Future<SettingsCommandReply> patchAccount(
    int revision,
    PatchAccountCommand command, {
    required OperationId operationId,
  }) async {
    if (failNextPatch) {
      failNextPatch = false;
      throw const StudioFailure(
        code: StudioFailureCode.permissionDenied,
        message: 'Could not save credentials',
        retryable: true,
        correlationId: 'chatgpt-test-storage-failure',
      );
    }
    patched = command;
    if (command.authentication is SelectApiKeyAuthentication) {
      authenticated.remove(command.identity.accountId);
      connections.remove(command.identity.accountId);
    } else if (command.authentication
        case final SelectChatGptAuthentication intent) {
      _saveLogin(command.identity.accountId, intent);
    }
    return _committed(
      await super.patchAccount(revision, command, operationId: operationId),
    );
  }

  @override
  Future<SettingsCommandReply> removeAccount(
    int revision,
    String accountId, {
    required OperationId operationId,
    String? replacementAccountId,
  }) async => _committed(
    await super.removeAccount(
      revision,
      accountId,
      operationId: operationId,
      replacementAccountId: replacementAccountId,
    ),
  );

  @override
  Future<AccountUsageFrame> queryAccountUsage(
    NativeAccountIdentity identity,
  ) async {
    if (connections.containsKey(identity.accountId)) queries++;
    final frame = await super.queryAccountUsage(identity);
    emit(frame);
    return frame;
  }
}
