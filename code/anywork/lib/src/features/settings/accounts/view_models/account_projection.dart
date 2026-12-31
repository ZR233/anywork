import 'dart:async';

import 'package:anywork_client/accounts.dart' hide ChatGptConnectionState;
import 'package:anywork_client/accounts.dart'
    as account_domain
    show ChatGptConnectionState;
import 'package:anywork_client/account_usage.dart';
import 'package:anywork_client/acp.dart';
import 'package:anywork_client/studio_client.dart'
    show OperationPhase, OperationState, StudioFailure;

import '../state/account_presentations.dart';

/// The Connector supplies localized text, never business rules or reducers.
/// Keeping this value Dart-only also makes locale changes independent of form
/// identity and of the lifetime of the Widget carrying the form.
final class AccountStrings {
  const AccountStrings(this.values, {this.retryCount, this.authFailureSummary});
  const AccountStrings.empty() : this(const {});
  final Map<String, String> values;
  final String Function(int)? retryCount;
  final String Function(String, String)? authFailureSummary;
  String operator [](String key) => values[key] ?? '';
  String retryValue(int count) => retryCount?.call(count) ?? count.toString();
  String date(int? seconds) => seconds == null || seconds <= 0
      ? this['notChecked']
      : DateTime.fromMillisecondsSinceEpoch(seconds * 1000)
            .toLocal()
            .toString()
            .substring(0, 16);
}

String? projectAcpAuthFailure(
  AcpConnectionStateView? connection,
  AcpAuthStateView? auth,
  AccountStrings strings,
) {
  final failure = switch ((connection, auth)) {
    (AcpConnectionBlockedState(:final failure), _) => failure,
    (_, AcpFailedState(:final failure)) => failure,
    _ => null,
  };
  if (failure == null) return null;

  if (failure.code == AcpAuthFailureCodeView.cleanup) {
    final message = failure.stage == AcpAuthStageView.close
        ? strings['acpFailureCleanupRemoteProbeClose']
        : strings['acpFailureCleanupLocalProcessPipe'];
    if (message.isNotEmpty) return message;
  }

  final reason = strings['acpFailureCode.${failure.code.name}'];
  final stage = strings['acpFailureStage.${failure.stage.name}'];
  if (reason.isEmpty || stage.isEmpty) {
    return '${failure.code.name} (${failure.stage.name})';
  }

  final summary =
      strings.authFailureSummary?.call(reason, stage) ?? '$reason ($stage)';
  if (failure.code != AcpAuthFailureCodeView.missingExecutable) {
    return summary;
  }
  final recovery = strings['acpFailureMissingExecutableRecovery'];
  return recovery.isEmpty ? summary : '$summary $recovery';
}

/// No rounding, decimal, exponent or sign is accepted for token budgets.
int? positiveAccountInteger(String raw) {
  if (!RegExp(r'^[0-9]+$').hasMatch(raw)) return null;
  final value = int.tryParse(raw);
  return value != null && value > 0 ? value : null;
}

AccountIdentity domainIdentity(AccountDisplayKey key) =>
    key.kind == AccountKind.native
    ? NativeAccountIdentity(key.id)
    : AcpAccountIdentity(key.id);

AccountDisplayKey displayIdentity(AccountIdentity identity) =>
    AccountDisplayKey(
      kind: identity is NativeAccountIdentity
          ? AccountKind.native
          : AccountKind.acp,
      id: identity.accountId,
    );

AccountBilling displayBilling(BillingKind? billing) => switch (billing) {
  BillingKind.metered => AccountBilling.metered,
  BillingKind.subscription => AccountBilling.subscription,
  BillingKind.noCharge => AccountBilling.noCharge,
  _ => AccountBilling.unknown,
};

ChatGptConnectionState? displayChatGptConnection(
  account_domain.ChatGptConnectionState? connection,
) => switch (connection) {
  null => null,
  account_domain.ChatGptConnectionState.unregistered =>
    ChatGptConnectionState.unregistered,
  account_domain.ChatGptConnectionState.pendingVerification =>
    ChatGptConnectionState.pendingVerification,
  account_domain.ChatGptConnectionState.connectedWithoutSubscription =>
    ChatGptConnectionState.connectedWithoutSubscription,
  account_domain.ChatGptConnectionState.connectedWithSubscription =>
    ChatGptConnectionState.connectedWithSubscription,
  account_domain.ChatGptConnectionState.reauthorizationRequired =>
    ChatGptConnectionState.reauthorizationRequired,
  account_domain.ChatGptConnectionState.signedOut =>
    ChatGptConnectionState.signedOut,
  account_domain.ChatGptConnectionState.needsMigration =>
    ChatGptConnectionState.needsMigration,
};

AccountTemplatePresentation projectAccountTemplate(
  AccountTemplateView template,
) => AccountTemplatePresentation(
  key: AccountTemplateKey(kind: AccountKind.native, id: template.id),
  name: template.displayName,
  content: AccountTemplateContent.native(
    defaultBilling: displayBilling(template.defaultBillingKind),
    protocolLabel: template.protocol,
    defaultEndpoint: template.baseUrl,
    supportsModelDiscovery: template.supportsModelDiscovery,
    supportsUsageQuery: template.supportsUsageQuery,
  ),
  iconKey: template.iconKey,
  description: template.description,
);

AcpPresentationPhase projectAcpPhase(
  AcpConnectionStateView? connection,
  AcpAuthStateView? auth,
) => switch ((connection, auth)) {
  (AcpConnectionStoppingState(), _) => AcpPresentationPhase.closing,
  (AcpConnectionBlockedState(), _) => AcpPresentationPhase.failed,
  (_, AcpRequiredState()) => AcpPresentationPhase.needsLogin,
  (_, AcpAuthenticatingState()) => AcpPresentationPhase.authenticating,
  (_, AcpVerifyingState()) => AcpPresentationPhase.verifying,
  (_, AcpCancellingState()) => AcpPresentationPhase.cancelling,
  (_, AcpClosingState()) => AcpPresentationPhase.closing,
  (AcpConnectionRetryingState(), _) => AcpPresentationPhase.reconnecting,
  (AcpConnectionStartingState(), _) => AcpPresentationPhase.checking,
  (_, AcpCheckingState()) => AcpPresentationPhase.checking,
  (_, AcpVerifiedState()) => AcpPresentationPhase.connected,
  (_, AcpFailedState()) => AcpPresentationPhase.failed,
  _ => AcpPresentationPhase.idle,
};

bool acpRestartOpening(
  AcpAuthStateView? auth,
  AcpAuthActiveOperationView? operation,
) =>
    operation?.action is AcpRestartActionView &&
    (auth is AcpCheckingState ||
        auth is AcpUncheckedState ||
        auth is AcpVerifiedState);

String safeAccountError(Object error, AccountStrings strings) =>
    error is StudioFailure ? error.message : strings['failed'];

bool operationSaved(OperationState operation) =>
    operation.receipt != null &&
    operation.observed &&
    operation.durable &&
    operation.failurePhase == null;

String? operationMessage(OperationState operation, AccountStrings strings) =>
    operation.failurePhase == OperationPhase.unknownOutcome
    ? strings['unknownOutcome']
    : operation.failurePhase != null
    ? strings['saveFailed']
    : !operationSaved(operation)
    ? strings['awaitingObservation']
    : null;

/// Only releases this display demand. Admitted work remains SDK-owned.
void releaseAccountDemand(AccountDemand? demand) {
  if (demand == null) return;
  unawaited(
    demand.release().then<void>((_) {}, onError: (Object _, StackTrace _) {}),
  );
}

/// Maps SDK quota restrictions strictly verbatim. Never infers status from
/// remaining percentages, balance strings, low-quota flags, or local clock.
List<AccountQuotaRestrictionPresentation> projectQuotaRestrictions(
  List<AccountQuotaRestriction> restrictions,
  AccountStrings strings,
) => [
  for (final item in restrictions)
    AccountQuotaRestrictionPresentation(
      reason: switch (item.reason) {
        AccountQuotaRestrictionReason.exhausted =>
          AccountQuotaRestrictionReasonPresentation.exhausted,
        AccountQuotaRestrictionReason.expired =>
          AccountQuotaRestrictionReasonPresentation.expired,
        AccountQuotaRestrictionReason.insufficientBalance =>
          AccountQuotaRestrictionReasonPresentation.insufficientBalance,
      },
      modelId: item.modelId,
      nextCheckAt: item.nextCheckAt,
      nextCheckLabel: item.nextCheckAt == null || item.nextCheckAt! <= 0
          ? null
          : strings.date(item.nextCheckAt),
      pendingVerification: item.pendingVerification,
    ),
];

AccountUsagePresentation projectUsage(
  AccountSummary summary,
  AccountResource<Map<NativeAccountIdentity, AccountUsageObservation>> resource,
  Map<NativeAccountIdentity, StudioFailure> queryFailures,
  AccountStrings strings,
) {
  final identity = summary.identity as NativeAccountIdentity;
  final candidate = resource.value?[identity];
  final usage = candidate?.queryRevision == summary.usageQueryRevision
      ? candidate
      : null;
  final quotaRestrictions = projectQuotaRestrictions(
    resource.stale ? const [] : usage?.quotaRestrictions ?? const [],
    strings,
  );
  if (summary.chatgptConnection != null) {
    return AccountUsagePresentation(
      phase: AccountQueryPhase.unsupported,
      quotaRestrictions: quotaRestrictions,
    );
  }
  final success = usage?.lastGood;
  final value = success?.value;
  final transport = queryFailures[identity];
  final stale = resource.stale;
  final error =
      transport?.message ??
      (stale ? strings['stale'] : resource.failure?.message) ??
      switch (usage?.failure?.code) {
        null => null,
        AccountUsageFailureCode.configuration =>
          strings['usageConfigurationFailed'],
        _ => strings['usageFailed'],
      };
  return AccountUsagePresentation(
    phase: stale || error != null
        ? AccountQueryPhase.failed
        : switch (usage?.phase) {
            null || AccountUsagePhase.unchecked => AccountQueryPhase.idle,
            AccountUsagePhase.querying => AccountQueryPhase.loading,
            AccountUsagePhase.succeeded => AccountQueryPhase.ready,
            AccountUsagePhase.unsupported => AccountQueryPhase.unsupported,
            AccountUsagePhase.missingCredential =>
              AccountQueryPhase.missingCredential,
            AccountUsagePhase.failed => AccountQueryPhase.failed,
          },
    balanceHealth: value is AccountBalance
        ? (value.available
              ? AccountBalanceHealth.sufficient
              : AccountBalanceHealth.insufficient)
        : value is AccountSubscription &&
              value.quotas.any((quota) => quota.percentage >= 90)
        ? AccountBalanceHealth.insufficient
        : AccountBalanceHealth.unknown,
    balances: value is AccountBalance
        ? [
            for (final balance in value.balances)
              AccountCurrencyBalance(
                currency: balance.currency,
                total: balance.total.isEmpty ? null : balance.total,
                granted: balance.granted.isEmpty ? null : balance.granted,
                toppedUp: balance.toppedUp.isEmpty ? null : balance.toppedUp,
              ),
          ]
        : const [],
    quotas: value is AccountSubscription
        ? [
            for (final quota in value.quotas)
              AccountQuotaPresentation(
                label: switch (quota.window.kind) {
                  AccountQuotaWindowKind.fiveHour => strings['fiveHour'],
                  AccountQuotaWindowKind.weekly => strings['weekly'],
                  AccountQuotaWindowKind.mcpMonthly => strings['monthly'],
                  AccountQuotaWindowKind.other =>
                    quota.window.name ?? strings['quota'],
                },
                remaining:
                    quota.remaining?.toString() ??
                    '${(100 - quota.percentage).clamp(0, 100)}%',
                remainingFraction: ((100 - quota.percentage) / 100).clamp(0, 1),
                resetLabel: quota.resetAt == null
                    ? null
                    : strings.date(quota.resetAt),
                low: quota.percentage >= 90,
              ),
          ]
        : const [],
    levelLabel: value is AccountSubscription ? value.level : null,
    emptyLabel: value is AccountSubscription && value.quotas.isEmpty
        ? strings['acpUsage.noActiveLimits']
        : null,
    hasLastGood: success != null,
    updatedLabel: success == null ? null : strings.date(success.checkedAt),
    error: error,
    canRefresh:
        summary.capabilities.queryUsage &&
        !stale &&
        usage?.phase != AccountUsagePhase.querying,
    canRetry:
        !stale &&
        (transport != null ||
            usage?.failure?.retryable == true ||
            resource.failure?.retryable == true),
    quotaRestrictions: quotaRestrictions,
  );
}

/// Projects the current ACP-owned quota observation into locale-ready UI data.
/// The lookup is guarded by both account identity and connection revision;
/// callers never retain or reinterpret the domain observation themselves.
AcpUsagePresentation projectAcpUsage({
  required AcpAuthSnapshotView? snapshot,
  required bool stale,
  required String accountId,
  required int connectionRevision,
  required AccountStrings strings,
}) {
  final account = stale
      ? null
      : snapshot?.account(accountId, connectionRevision: connectionRevision);
  final observation = account?.usage;
  final auth = account?.state;
  // Required retains the connection owner but waits for a user choice; there is
  // no quota request progressing while the login picker is displayed.
  final busy =
      account != null &&
      auth is! AcpRequiredState &&
      (account.activeOperation?.action is AcpQueryUsageActionView ||
          account.activeOperation?.action is AcpRestartActionView ||
          (account.activeOperation == null && auth?.isBusy == true));
  final usage = observation?.state;
  final status = switch (usage) {
    null => strings['acpUsage.notQueried'],
    AcpUsageNotApplicableView() => strings['acpUsage.notApplicable'],
    AcpUsageUnavailableView() => strings['acpUsage.unavailable'],
    AcpUsageFailedView(:final code) =>
      code == AcpUsageFailureCodeView.invalidResponse
          ? strings['acpUsage.invalidResponse']
          : strings['acpUsage.failed'],
    AcpUsageReadyView(:final groups) when groups.isEmpty =>
      strings['acpUsage.noLimits'],
    AcpUsageReadyView() => null,
  };
  final allowsLastGood =
      usage is AcpUsageFailedView || usage is AcpUsageUnavailableView;
  final lastGoodObs = allowsLastGood ? account?.lastSuccessfulUsage : null;
  final lastGoodState = lastGoodObs?.state;
  return AcpUsagePresentation(
    status: status,
    busy: busy,
    queried: observation != null,
    failed: usage is AcpUsageFailedView,
    lastSuccessfulUsage:
        lastGoodObs != null && lastGoodState is AcpUsageReadyView
        ? AcpLastSuccessfulUsagePresentation(
            groups: _projectAcpQuotaGroups(lastGoodState.groups, strings),
            updatedLabel: strings.date(lastGoodObs.checkedAt),
          )
        : null,
    quotaRestrictions: projectQuotaRestrictions(
      account?.quotaRestrictions ?? const [],
      strings,
    ),
    updatedLabel: observation == null
        ? null
        : strings.date(observation.checkedAt),
    groups: switch (usage) {
      AcpUsageReadyView(:final groups) => _projectAcpQuotaGroups(
        groups,
        strings,
      ),
      _ => const [],
    },
  );
}

List<AccountQuotaGroupPresentation> _projectAcpQuotaGroups(
  List<AcpQuotaGroupView> groups,
  AccountStrings strings,
) => [
  for (final group in groups)
    AccountQuotaGroupPresentation(
      name: group.name,
      emptyLabel: group.limits.isEmpty
          ? strings['acpUsage.noActiveLimits']
          : null,
      quotas: [
        for (final limit in group.limits)
          AccountQuotaPresentation(
            label: limit.label,
            remaining: switch (limit.remaining) {
              AcpQuotaPercentageView(:final value) => '$value%',
              AcpQuotaUnitsView(:final value) => '$value',
              AcpQuotaUnknownView() => strings['acpUsage.unknown'],
              AcpQuotaDisabledView() => strings['acpUsage.disabled'],
            },
            remainingFraction: switch (limit.remaining) {
              AcpQuotaPercentageView(:final value) => value / 100,
              AcpQuotaUnitsView() ||
              AcpQuotaUnknownView() ||
              AcpQuotaDisabledView() => null,
            },
            resetLabel: limit.nextResetAt == null
                ? null
                : strings.date(limit.nextResetAt),
            low: switch (limit.remaining) {
              AcpQuotaPercentageView(:final value) => value <= 10,
              _ => false,
            },
          ),
      ],
    ),
];

String formatInstallBytes(int bytes) {
  if (bytes < 1024) return '$bytes B';
  if (bytes < 1024 * 1024) {
    return '${(bytes / 1024).toStringAsFixed(0)} KB';
  }
  if (bytes < 1024 * 1024 * 1024) {
    return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
  }
  return '${(bytes / (1024 * 1024 * 1024)).toStringAsFixed(2)} GB';
}

String? formatInstallProgressLabel(AcpInstallProgressView? progress) {
  if (progress == null) return null;
  final bytesLabel = progress.totalBytes != null
      ? '${formatInstallBytes(progress.completedBytes)} / ${formatInstallBytes(progress.totalBytes!)}'
      : formatInstallBytes(progress.completedBytes);
  final speed = progress.effectiveBytesPerSecond;
  if (speed == null || speed <= 0) return bytesLabel;
  return '$bytesLabel · ${formatInstallBytes(speed)}/s';
}

AcpCardUpgradePresentation? projectAcpUpgrade({
  required AcpInstallSnapshotView? snapshot,
  required bool installStale,
  required AcpProviderView? template,
  required AcpConnectionStateView? connection,
  required String? runningVersion,
  required AccountStrings strings,
  bool busyCheck = false,
  String? commandError,
}) {
  if (template == null || snapshot == null || installStale) return null;
  final entry = snapshot.entry(template);
  final installedVersion =
      entry?.installed?.release.version ??
      snapshot.readyServer(template)?.release.version ??
      runningVersion;
  final installState = entry?.state ?? const AcpInstallIdleState();
  final updateState = entry?.update ?? const AcpInstallUpdateIdleState();

  if (installState.isBusy) {
    final latestVersion =
        installState.release?.version ??
        switch (updateState) {
          AcpInstallUpdateAvailableState(:final latest) => latest.version,
          _ => null,
        };
    final stageLabel = installState is AcpInstallCancellingState
        ? strings['acp.cancelling']
        : installState.stage == null
        ? strings['acp.preparing']
        : strings['stage.${installState.stage!.name}'];
    final progress = installState.progress;
    final fraction = progress?.totalBytes != null && progress!.totalBytes! > 0
        ? (progress.completedBytes / progress.totalBytes!).clamp(0.0, 1.0)
        : null;
    return AcpCardUpgradePresentation(
      phase: AcpUpgradePhase.upgrading,
      installedVersion: installedVersion,
      runningVersion: runningVersion,
      latestVersion: latestVersion,
      stageLabel: stageLabel,
      progress: fraction,
      progressLabel: formatInstallProgressLabel(progress),
      canCancel: installState is! AcpInstallCancellingState,
    );
  }

  if (installedVersion != null &&
      runningVersion != null &&
      installedVersion != runningVersion &&
      connection is AcpConnectionReadyState) {
    return AcpCardUpgradePresentation(
      phase: AcpUpgradePhase.pendingSwitch,
      installedVersion: installedVersion,
      runningVersion: runningVersion,
      latestVersion: installedVersion,
      canCheck: !busyCheck,
    );
  }

  if (busyCheck || updateState is AcpInstallUpdateCheckingState) {
    return AcpCardUpgradePresentation(
      phase: AcpUpgradePhase.checking,
      installedVersion: installedVersion,
      runningVersion: runningVersion,
    );
  }

  if (updateState case AcpInstallUpdateAvailableState(:final latest)) {
    final failureMessage =
        commandError ??
        (installState is AcpInstallFailedState
            ? installState.failure.message
            : null);
    if (failureMessage != null) {
      return AcpCardUpgradePresentation(
        phase: AcpUpgradePhase.failed,
        installedVersion: installedVersion,
        runningVersion: runningVersion,
        latestVersion: latest.version,
        error: failureMessage,
        canUpgrade: true,
        canCheck: true,
      );
    }
    return AcpCardUpgradePresentation(
      phase: AcpUpgradePhase.updateAvailable,
      installedVersion: installedVersion,
      runningVersion: runningVersion,
      latestVersion: latest.version,
      canUpgrade: true,
      canCheck: true,
    );
  }

  if (updateState case AcpInstallUpdateIncompatibleMajorState(
    :final latestVersion,
  )) {
    return AcpCardUpgradePresentation(
      phase: AcpUpgradePhase.incompatibleMajor,
      installedVersion: installedVersion,
      runningVersion: runningVersion,
      latestVersion: latestVersion,
      error: commandError,
      canCheck: true,
    );
  }

  if (updateState case AcpInstallUpdateFailedState(:final failure)) {
    return AcpCardUpgradePresentation(
      phase: AcpUpgradePhase.failed,
      installedVersion: installedVersion,
      runningVersion: runningVersion,
      error:
          commandError ??
          (failure.message.isNotEmpty
              ? failure.message
              : strings['acp.upgrade.checkFailed']),
      canCheck: true,
    );
  }

  if (installState case AcpInstallFailedState(:final failure)) {
    return AcpCardUpgradePresentation(
      phase: AcpUpgradePhase.failed,
      installedVersion: installedVersion,
      runningVersion: runningVersion,
      error: commandError ?? failure.message,
      canUpgrade: installedVersion != null,
      canCheck: true,
    );
  }

  if (updateState case AcpInstallUpdateUpToDateState(:final latestVersion)) {
    return AcpCardUpgradePresentation(
      phase: commandError != null
          ? AcpUpgradePhase.failed
          : AcpUpgradePhase.upToDate,
      installedVersion: installedVersion ?? latestVersion,
      runningVersion: runningVersion,
      latestVersion: latestVersion,
      error: commandError,
      canCheck: true,
    );
  }

  return AcpCardUpgradePresentation(
    phase: commandError != null ? AcpUpgradePhase.failed : AcpUpgradePhase.idle,
    installedVersion: installedVersion,
    runningVersion: runningVersion,
    error: commandError,
    canCheck: true,
  );
}
