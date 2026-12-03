import 'package:anywork_client/accounts.dart';
import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/models.dart' show AcpAgentBackendView;
import 'package:anywork_client/statistics.dart'
    show AgentCostSummary, StatisticsCompleteness;
import 'package:riverpod/riverpod.dart' show ProviderListenableSelect;
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../../presentation/providers/account_domains.dart';
import '../../../../presentation/providers/agent_statistics_providers.dart';
import '../../../../presentation/providers/client_provider.dart';
import '../../../../presentation/providers/agent_statistics_providers.dart';
import '../../../../presentation/providers/observe_client.dart';
import '../../../../presentation/providers/thread_directory_store.dart';
import '../state/acp_view_state.dart';
import 'acp_configuration_view_model.dart';
import 'acp_session_view_model.dart';
import 'acp_timeline_view_model.dart';

part 'acp_status_bar_view_model.g.dart';

String? _trimOrNull(String? value) {
  final trimmed = value?.trim();
  return trimmed == null || trimmed.isEmpty ? null : trimmed;
}

(AcpStopReasonKind?, String?) _mapStopReason(AcpCompletedRunView? completed) {
  if (completed == null) return (null, null);
  final result = completed.result;
  if (result case AcpSuccessView<AcpPromptResponseView>(:final value)) {
    return (
      switch (value.stopReason) {
        AcpStopReasonView.endTurn => AcpStopReasonKind.endTurn,
        AcpStopReasonView.maxTokens => AcpStopReasonKind.maxTokens,
        AcpStopReasonView.maxTurnRequests => AcpStopReasonKind.maxTurnRequests,
        AcpStopReasonView.refusal => AcpStopReasonKind.refusal,
        AcpStopReasonView.cancelled => AcpStopReasonKind.cancelled,
      },
      null,
    );
  }
  return (null, null);
}

(AcpStopReasonKind?, String?) _mapStopReasonWithFallback(
  AcpCompletedRunView? completed,
  String? rawStopReason,
) {
  final mapped = _mapStopReason(completed);
  if (mapped.$1 != null || mapped.$2 != null) return mapped;
  final raw = _trimOrNull(rawStopReason);
  if (raw == null) return (null, null);
  return switch (raw) {
    'end_turn' || 'endTurn' => (AcpStopReasonKind.endTurn, null),
    'max_tokens' || 'maxTokens' => (AcpStopReasonKind.maxTokens, null),
    'max_turn_requests' ||
    'maxTurnRequests' => (AcpStopReasonKind.maxTurnRequests, null),
    'refusal' => (AcpStopReasonKind.refusal, null),
    'cancelled' => (AcpStopReasonKind.cancelled, null),
    _ => (AcpStopReasonKind.other, raw),
  };
}

List<AcpConfigReadoutItem> _mapDetailConfigItems(AcpConversationState? state) {
  if (state == null) return const [];
  if (state.configOptions != null || state.modes != null) {
    final controls = mapAcpConfigControls(
      options: state.configOptions,
      modes: state.modes,
    );
    return [
      for (final control in controls.take(8))
        switch (control) {
          AcpSelectConfigControl(:final name, :final currentLabel) =>
            AcpConfigReadoutItem(label: name, value: currentLabel),
          AcpBooleanConfigControl(:final name, :final currentValue) =>
            AcpConfigReadoutItem(
              label: name,
              value: '',
              booleanValue: currentValue,
            ),
          AcpLegacyModeConfigControl(:final currentModeLabel) =>
            AcpConfigReadoutItem(
              label: '',
              value: currentModeLabel,
              useModeFallbackLabel: true,
            ),
        },
    ];
  }
  return [
    for (final item in state.snapshotConfig.take(8))
      AcpConfigReadoutItem(
        label: item.name,
        value: item.valueLabel,
        booleanValue: item.valueId == 'true'
            ? true
            : item.valueId == 'false'
            ? false
            : null,
        useModeFallbackLabel: item.id == 'mode' && item.name == 'Mode',
      ),
  ];
}

@riverpod
AcpStatusBarViewState acpStatusBarViewModel(Ref ref, String threadId) {
  final draft = ref.watch(anyworkClientProvider).drafts.composer(threadId);
  final preparing = observeClient(
    ref,
    draft.source,
    (_) => ref.invalidateSelf(),
  ).isSubmissionPending;
  final selected = ref.watch(
    acpConversationStateProvider(threadId).select((asyncState) {
      final state = asyncState.value;
      return (
        loading: asyncState.isLoading || state?.openPending == true,
        ready: state?.ready ?? false,
        disconnected: state?.disconnected ?? false,
        ended:
            (state?.observationEnded ?? false) ||
            asyncState.hasError ||
            (state?.error != null && state?.ready != true),
        isRunning: state?.activeRun != null,
        stopReason: _mapStopReason(state?.lastCompleted),
        history: state?.history,
      );
    }),
  );

  final (stopReason, stopReasonRaw) = selected.stopReason;
  final phase =
      preparing && (!selected.ready || selected.disconnected || selected.ended)
      ? AcpSessionStatusPhase.connecting
      : selected.disconnected
      ? AcpSessionStatusPhase.disconnected
      : selected.ended
      ? AcpSessionStatusPhase.ended
      : selected.loading || !selected.ready
      ? AcpSessionStatusPhase.connecting
      : selected.isRunning
      ? AcpSessionStatusPhase.running
      : stopReason != null
      ? AcpSessionStatusPhase.completed
      : AcpSessionStatusPhase.ready;

  return AcpStatusBarViewState(
    phase: phase,
    stopReason: stopReason,
    stopReasonRaw: stopReasonRaw,
    provenance: mapAcpHistoryOrigin(selected.history),
  );
}

@riverpod
AcpContextUsageViewState? acpContextUsageViewModel(Ref ref, String threadId) {
  final status = ref.watch(
    acpConversationStateProvider(threadId)
        .select((state) => state.value?.metricsLive),
  );
  final context = ref.watch(
    agentStatisticsStateProvider(threadId)
        .select((state) => state?.snapshot?.context),
  );
  if (status == null && context == null) return null;
  return (
    used: context?.usedTokens,
    size: context != null && context.sizeTokens > BigInt.zero
        ? context.sizeTokens
        : null,
    isLive: context != null && status == true,
  );
}

@riverpod
AcpCostViewState? acpCostViewModel(Ref ref, String threadId) {
  final cost = ref.watch(
    agentStatisticsStateProvider(threadId)
        .select((state) => state?.snapshot?.cost),
  );
  return cost == null ? null : acpCostViewData(cost);
}

AcpCostViewState? acpCostViewData(AgentCostSummary cost) {
  if (cost.currencies.isEmpty && cost.observationsWithoutCost == 0) return null;
  return (
    currencies: [
      for (final entry in cost.currencies)
        (
          currency: entry.currency,
          attributed: entry.knownAttributedTotal,
          reported: entry.reportedAcpLifetime,
        ),
    ],
    incomplete:
        cost.observationsWithoutCost > 0 ||
        cost.currencies.any(
          (entry) => entry.completeness != StatisticsCompleteness.complete,
        ),
  );
}

@riverpod
AcpContextDetailViewState acpContextDetailViewModel(Ref ref, String threadId) {
  final usage = ref.watch(acpContextUsageViewModelProvider(threadId));
  final context = ref.watch(
    agentStatisticsStateProvider(threadId)
        .select((state) => state?.snapshot?.context),
  );
  return AcpContextDetailViewState(
    used: usage?.used,
    size: usage?.size,
    previousUsed: context?.previousUsedTokens,
    isLive: usage?.isLive ?? false,
    updatedAt: context == null
        ? null
        : DateTime.fromMillisecondsSinceEpoch(
            context.observedAt * 1000,
            isUtc: true,
          ),
  );
}

@riverpod
AcpSessionDetailViewState acpSessionDetailViewModel(Ref ref, String threadId) {
  final state = ref.watch(acpConversationStateProvider(threadId)).value;
  final statusBar = ref.watch(acpStatusBarViewModelProvider(threadId));
  final backend = ref.watch(
    threadMetadataStoreProvider(threadId).select((s) => s.frame?.row?.backend),
  );
  final accounts = ref.watch(accountsStateProvider.select((s) => s.accounts));

  String? accountId;
  String? referenceSessionId;
  if (backend case AcpAgentBackendView(:final reference)) {
    accountId = reference.accountId;
    referenceSessionId = _trimOrNull(reference.acpSessionId);
  }

  String? serviceName;
  if (accountId != null) {
    for (final account in accounts) {
      if (account.identity case AcpAccountIdentity(accountId: final id)
          when id == accountId) {
        serviceName = _trimOrNull(account.name);
        break;
      }
    }
  }

  final server = state?.serverInfo;
  final serverName = _trimOrNull(server?.title) ?? _trimOrNull(server?.name);
  final serverVersion = _trimOrNull(server?.version);
  final (lastStopReason, lastStopReasonRaw) = _mapStopReasonWithFallback(
    state?.lastCompleted,
    state?.lastStopReasonRaw,
  );

  return AcpSessionDetailViewState(
    phase: statusBar.phase,
    isLive: state?.metricsLive ?? false,
    serviceName: serviceName,
    serverName: serverName,
    serverVersion: serverVersion,
    remoteSessionId:
        _trimOrNull(state?.remoteSessionId?.value) ?? referenceSessionId,
    lastStopReason: lastStopReason,
    lastStopReasonRaw: lastStopReasonRaw,
    completedTurns: state?.completedTurns,
    updatedAt: state?.snapshotUpdatedAt,
    configItems: _mapDetailConfigItems(state),
    capabilities: mapAcpCapabilities(state?.capabilities),
  );
}
