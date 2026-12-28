import 'package:anywork_client/account_usage.dart' as usage_api;
import 'package:anywork_client/accounts_ports.dart';
import 'package:anywork_client/acp.dart' as acp_api;
import 'package:anywork_client/studio_client.dart';
import 'package:test/test.dart';

import 'support/accounts_test_runtime.dart';

final class _QuotaUsageTransport extends AccountsTestTransport {}

final class _QuotaAcpTransport extends AccountsTestTransport {
  _QuotaAcpTransport({
    required this.restrictions,
    required this.usage,
    required this.lastSuccessfulUsage,
  }) {
    epoch = 'quota-owner';
  }

  final List<acp_api.AccountQuotaRestriction> restrictions;
  final acp_api.AcpUsageObservationView usage;
  final acp_api.AcpUsageObservationView lastSuccessfulUsage;

  @override
  Future<acp_api.AcpAuthCommandReply> startAcpAuth({
    required OperationId operationId,
    required String accountId,
    required int expectedConnectionRevision,
    required acp_api.AcpAuthActionView action,
  }) async => acp_api.AcpAuthCommandReply(
    receipt: StudioCommandReceipt(
      operationId: operationId,
      disposition: CommitDisposition.applied,
      targets: [testStamp('acp-auth', 1, epoch: epoch)],
      effect: EffectPoint.immediate,
      effective: true,
      durable: false,
    ),
    snapshot: acp_api.AcpAuthSnapshotView(
      revision: 1,
      updatedAt: 100,
      accounts: [
        acp_api.AcpAuthAccountView(
          accountId: accountId,
          connectionRevision: expectedConnectionRevision,
          connection: const acp_api.AcpConnectionReadyState(),
          state: acp_api.AcpCheckingState(operationId: operationId.value),
          usage: usage,
          lastSuccessfulUsage: lastSuccessfulUsage,
          quotaRestrictions: restrictions,
        ),
      ],
    ),
  );
}

void main() {
  test(
    'restriction value semantics and auth account equality distinguish fields',
    () {
      const defaultUsage = usage_api.AccountUsageObservation(
        identity: usage_api.NativeAccountIdentity('native-1'),
        queryRevision: 1,
        revision: 2,
        phase: usage_api.AccountUsagePhase.unchecked,
      );
      const defaultAcp = acp_api.AcpAuthAccountView(
        accountId: 'acp-1',
        connectionRevision: 7,
        connection: acp_api.AcpConnectionStoppedState(),
        state: acp_api.AcpUncheckedState(),
      );
      expect(defaultUsage.quotaRestrictions, isEmpty);
      expect(defaultAcp.quotaRestrictions, isEmpty);
      expect(defaultAcp.lastSuccessfulUsage, isNull);

      const first = acp_api.AccountQuotaRestriction(
        reason: usage_api.AccountQuotaRestrictionReason.insufficientBalance,
        nextCheckAt: 1760000000,
        pendingVerification: false,
      );
      const second = acp_api.AccountQuotaRestriction(
        reason: usage_api.AccountQuotaRestrictionReason.expired,
        modelId: 'model-a',
        pendingVerification: true,
      );
      expect(
        first,
        isNot(
          equals(
            const acp_api.AccountQuotaRestriction(
              reason:
                  usage_api.AccountQuotaRestrictionReason.insufficientBalance,
              nextCheckAt: 1760000001,
              pendingVerification: false,
            ),
          ),
        ),
      );

      final acpA = acp_api.AcpAuthAccountView(
        accountId: 'acp-1',
        connectionRevision: 7,
        connection: const acp_api.AcpConnectionReadyState(),
        state: const acp_api.AcpUncheckedState(),
        quotaRestrictions: [first, second],
      );
      final acpB = acp_api.AcpAuthAccountView(
        accountId: 'acp-1',
        connectionRevision: 7,
        connection: const acp_api.AcpConnectionReadyState(),
        state: const acp_api.AcpUncheckedState(),
        quotaRestrictions: [first, second],
      );
      final acpFlipped = acp_api.AcpAuthAccountView(
        accountId: 'acp-1',
        connectionRevision: 7,
        connection: const acp_api.AcpConnectionReadyState(),
        state: const acp_api.AcpUncheckedState(),
        quotaRestrictions: [
          first,
          const acp_api.AccountQuotaRestriction(
            reason: acp_api.AccountQuotaRestrictionReason.expired,
            modelId: 'model-a',
            pendingVerification: false,
          ),
        ],
      );
      expect(acpA, equals(acpB));
      expect(acpA.hashCode, acpB.hashCode);
      expect(acpA, isNot(equals(acpFlipped)));
      expect(
        acp_api.AcpAuthAccountView(
          accountId: 'acp-1',
          connectionRevision: 7,
          connection: const acp_api.AcpConnectionReadyState(),
          state: const acp_api.AcpUncheckedState(),
          usage: const acp_api.AcpUsageObservationView(
            checkedAt: 200,
            state: acp_api.AcpUsageFailedView(
              code: acp_api.AcpUsageFailureCodeView.timeout,
            ),
          ),
          lastSuccessfulUsage: const acp_api.AcpUsageObservationView(
            checkedAt: 100,
            state: acp_api.AcpUsageReadyView(groups: []),
          ),
        ),
        isNot(
          equals(
            acp_api.AcpAuthAccountView(
              accountId: 'acp-1',
              connectionRevision: 7,
              connection: const acp_api.AcpConnectionReadyState(),
              state: const acp_api.AcpUncheckedState(),
              usage: const acp_api.AcpUsageObservationView(
                checkedAt: 200,
                state: acp_api.AcpUsageFailedView(
                  code: acp_api.AcpUsageFailureCodeView.timeout,
                ),
              ),
              lastSuccessfulUsage: const acp_api.AcpUsageObservationView(
                checkedAt: 101,
                state: acp_api.AcpUsageReadyView(groups: []),
              ),
            ),
          ),
        ),
      );
      expect(
        acpA,
        isNot(
          equals(
            acp_api.AcpAuthAccountView(
              accountId: 'acp-1',
              connectionRevision: 7,
              connection: const acp_api.AcpConnectionReadyState(),
              state: const acp_api.AcpUncheckedState(),
              quotaRestrictions: [second, first],
            ),
          ),
        ),
      );
    },
  );

  test(
    'native usage frame preserves quota restrictions through repository',
    () async {
      final transport = _QuotaUsageTransport();
      final runtime = AccountsTestRuntime(transport, clientId: 'quota-usage');
      addTearDown(runtime.close);
      const identity = usage_api.NativeAccountIdentity('native-1');
      const restriction = usage_api.AccountQuotaRestriction(
        reason: usage_api.AccountQuotaRestrictionReason.insufficientBalance,
        nextCheckAt: 1760000300,
        pendingVerification: false,
      );
      final observation = usage_api.AccountUsageObservation(
        identity: identity,
        queryRevision: 2,
        revision: 5,
        phase: usage_api.AccountUsagePhase.succeeded,
        quotaRestrictions: const [restriction],
      );
      final demand = runtime.domains.usage.observeAccount(identity);
      addTearDown(demand.release);
      await transport.attachedAccount(const AccountUsageTarget());
      transport.emitAccount(
        usageFrame(5, [observation], epoch: transport.epoch),
      );
      await runtime.domains.usage.state.waitFor(
        (resource) => resource.stamp?.revision == 5,
      );
      expect(
        runtime.domains.usage.state.value.value![identity]!.quotaRestrictions,
        const [restriction],
      );
    },
  );

  test(
    'ACP auth command reply and frames preserve immutable quota restrictions',
    () async {
      final mutableLimits = <acp_api.AcpQuotaLimitView>[
        const acp_api.AcpQuotaLimitView(
          label: '5h',
          remaining: acp_api.AcpQuotaPercentageView(40),
          nextResetAt: 1760003600,
        ),
      ];
      final mutableGroups = <acp_api.AcpQuotaGroupView>[
        acp_api.AcpQuotaGroupView(name: 'Gemini', limits: mutableLimits),
      ];
      const failedUsage = acp_api.AcpUsageObservationView(
        checkedAt: 1760000200,
        state: acp_api.AcpUsageFailedView(
          code: acp_api.AcpUsageFailureCodeView.timeout,
        ),
      );
      final previousReady = acp_api.AcpUsageObservationView(
        checkedAt: 1760000050,
        state: acp_api.AcpUsageReadyView(groups: mutableGroups),
      );
      final mutable = <acp_api.AccountQuotaRestriction>[
        const acp_api.AccountQuotaRestriction(
          reason: acp_api.AccountQuotaRestrictionReason.exhausted,
          modelId: 'gemini-pro',
          nextCheckAt: 1760000900,
          pendingVerification: false,
        ),
      ];
      final transport = _QuotaAcpTransport(
        restrictions: mutable,
        usage: failedUsage,
        lastSuccessfulUsage: previousReady,
      );
      final runtime = AccountsTestRuntime(transport, clientId: 'quota-acp');
      addTearDown(runtime.close);
      runtime.seed(
        SettingsStateSnapshot(
          revision: 1,
          acpAccounts: [
            acp_api.AcpAccountSettingsView(
              accountId: 'acp-1',
              documentRevision: BigInt.one,
              name: 'Acp',
              template: acp_api.AcpProviderView.antigravity,
              connectionRevision: 7,
            ),
          ],
        ),
      );

      final reply = await runtime.domains.acp.check(
        const acp_api.AcpAccountIdentity('acp-1'),
      );
      mutable.add(
        const acp_api.AccountQuotaRestriction(
          reason: acp_api.AccountQuotaRestrictionReason.expired,
          pendingVerification: true,
        ),
      );
      mutableLimits.add(
        const acp_api.AcpQuotaLimitView(
          label: 'weekly',
          remaining: acp_api.AcpQuotaPercentageView(80),
        ),
      );
      mutableGroups.add(
        const acp_api.AcpQuotaGroupView(name: 'Mutated', limits: []),
      );
      final replyAccount = reply.account('acp-1', connectionRevision: 7)!;
      expect(replyAccount.usage, failedUsage);
      expect(replyAccount.lastSuccessfulUsage!.checkedAt, 1760000050);
      final lastReady =
          replyAccount.lastSuccessfulUsage!.state as acp_api.AcpUsageReadyView;
      expect(lastReady.groups.map((g) => g.name), ['Gemini']);
      expect(lastReady.groups.single.limits.map((l) => l.label), ['5h']);
      expect(
        () => lastReady.groups.add(
          const acp_api.AcpQuotaGroupView(name: 'Extra', limits: []),
        ),
        throwsUnsupportedError,
      );
      expect(
        () => lastReady.groups.single.limits.add(
          const acp_api.AcpQuotaLimitView(
            label: 'extra',
            remaining: acp_api.AcpQuotaUnknownView(),
          ),
        ),
        throwsUnsupportedError,
      );
      expect(replyAccount.quotaRestrictions, hasLength(1));
      expect(
        replyAccount.quotaRestrictions.single,
        const acp_api.AccountQuotaRestriction(
          reason: acp_api.AccountQuotaRestrictionReason.exhausted,
          modelId: 'gemini-pro',
          nextCheckAt: 1760000900,
          pendingVerification: false,
        ),
      );
      expect(
        () => replyAccount.quotaRestrictions.add(
          const acp_api.AccountQuotaRestriction(
            reason: acp_api.AccountQuotaRestrictionReason.expired,
            pendingVerification: true,
          ),
        ),
        throwsUnsupportedError,
      );

      final observed = runtime.domains.acp.auth.value.value!.account(
        'acp-1',
        connectionRevision: 7,
      )!;
      expect(observed, equals(replyAccount));
    },
  );
}
