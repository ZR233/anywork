import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/conversation.dart' show ThreadSessionState;
import 'package:anywork_client/models.dart';

import '../../../l10n/app_localizations.dart';
import '../models/agent_info_view_data.dart';

Object nativeAgentInfoMetadata(ThreadSessionState state) {
  final meta = state.meta;
  final usage = meta?.runtime?.usage ?? meta?.contextMetrics;
  return (
    ownerEpoch: meta?.ownerEpoch,
    routeRevision: meta?.modelRoute?.revision,
    mode: meta?.mode,
    model: usage?.modelId,
    contextWindow: usage?.contextWindow,
    maxContextWindow: usage?.maxContextWindow,
    autoCompactLimit: usage?.autoCompactLimit,
  );
}

typedef AcpAgentInfoMetadata = ({
  AcpSessionTargetView? target,
  bool? openPending,
  bool? ready,
  bool? hasObservation,
  bool? disconnected,
  bool? observationEnded,
  AcpRunIdView? activeRun,
  List<AcpSessionConfigOptionView>? configOptions,
  AcpSessionModeStateView? modes,
  int? completedTurns,
  AcpWorkflowStateView? workflow,
});

/// Uses the workspace's existing observation. Merely reading the panel must
/// never acquire the ACP conversation owner.
AcpAgentInfoMetadata acpAgentInfoMetadata(AcpConversationState? state) {
  return (
    target: state?.target,
    openPending: state?.openPending,
    ready: state?.ready,
    hasObservation: state?.hasObservation,
    disconnected: state?.disconnected,
    observationEnded: state?.observationEnded,
    activeRun: state?.activeRun,
    configOptions: state?.configOptions,
    modes: state?.modes,
    completedTurns: state?.completedTurns,
    // The ACP observation replaces this object on each workflow update.
    // Its internal runtime revision is only available in the detail response.
    workflow: state?.workflowState,
  );
}

NativeAgentInfoViewData nativeAgentInfoViewData(
  NativeAgentInfoSnapshot snapshot,
  AppLocalizations l10n,
) {
  final route = snapshot.modelRoute;
  final runtime = snapshot.latestRuntimeModel;
  final workspace = snapshot.workspace;
  final prompt = snapshot.prompt;
  final promptOrigin = switch (prompt.origin) {
    NativePromptOrigin.resident => l10n.acpSnapshotLiveBadge,
    NativePromptOrigin.savedCurrent => l10n.acpSnapshotRetainedBadge,
    null => null,
  };
  final isLive =
      prompt.origin == NativePromptOrigin.resident ||
      prompt.status == NativePromptStatus.notInitialized;
  return NativeAgentInfoViewData(
    name:
        snapshot.agent?.displayName ??
        snapshot.agent?.definitionId ??
        (snapshot.isChild ? snapshot.role : l10n.agentInfoRoot),
    role: snapshot.role,
    isChild: snapshot.isChild,
    status: isLive
        ? l10n.acpSnapshotLiveBadge
        : prompt.origin == NativePromptOrigin.savedCurrent ||
              snapshot.ownerEpoch != null
        ? l10n.acpSnapshotRetainedBadge
        : l10n.threadUnopenedTitle,
    isLive: isLive,
    isLoading: false,
    errorMessage: null,
    threadId: snapshot.threadId,
    parentThreadId: snapshot.parentThreadId,
    snapshotAt: _snapshotTime(snapshot.snapshotAt),
    account: route?.accountId,
    agentSource: snapshot.agent?.source,
    agentScope: snapshot.agent?.scope,
    agentRevision: snapshot.agent?.revision,
    modelId: route?.modelId,
    modelRouteFrozen: snapshot.modelRouteFrozen,
    effort: route?.effort,
    serviceTier: route?.serviceTier,
    modelUnavailableReason: route?.available == false
        ? route?.unavailableReason ?? l10n.agentInfoUnavailable
        : null,
    latestRuntimeModelId: runtime?.modelId,
    mode: snapshot.mode?.displayName ?? snapshot.mode?.modeId,
    contextWindow: runtime?.contextWindow,
    maxContextWindow: runtime?.maxContextWindow,
    autoCompactLimit: runtime?.autoCompactLimit,
    workspaceMode: workspace?.mode,
    workspaceRoot: workspace?.workspaceRoot,
    projectRoot: workspace?.projectRoot,
    writablePaths: workspace?.writablePaths,
    readOnlyWithinProject: workspace?.readOnlyWithinProject ?? false,
    prompt: AgentPromptBlockViewData(
      label: l10n.agentInfoPrompt,
      content: prompt.mergedSystemPrompt ?? '',
      charCount: prompt.charCount,
      byteCount: prompt.byteCount,
      status: switch (prompt.status) {
        NativePromptStatus.available => null,
        _ => prompt.status.name,
      },
      origin: promptOrigin,
      trustedBlocks: List.unmodifiable(prompt.trustedBlocks.map(_promptBlock)),
    ),
    userContextBlocks: List.unmodifiable(
      prompt.userContextBlocks.map(_promptBlock),
    ),
    activeSkills: snapshot.activeSkills,
    activeMcpServers: snapshot.activeMcpServers,
    activeLspServers: snapshot.activeLspServers,
    delegationMode: snapshot.delegationMode,
    delegationPreference: snapshot.delegationPreference,
    contentHash: prompt.contentHash,
    ownerEpoch: snapshot.ownerEpoch,
    metaRevision: snapshot.metaRevision,
  );
}

AgentPromptBlockViewData _promptBlock(PromptSourceBlock block) =>
    AgentPromptBlockViewData(
      label: block.label,
      kind: block.kind,
      path: block.path,
      content: block.content,
      charCount: block.charCount,
    );

AcpAgentInfoViewData acpAgentInfoViewData(
  AcpAgentInfoSnapshot snapshot,
  AppLocalizations l10n,
) {
  final instructions = snapshot.hostInstructions;
  final hostState = snapshot.latestTurnHostState;
  final workspace = snapshot.workspace;
  final hostMcp = snapshot.hostMcp;
  final server = snapshot.serverInfo;
  final config = snapshot.configOptions;
  return AcpAgentInfoViewData(
    name:
        server?.title ??
        server?.name ??
        snapshot.accountDisplayName ??
        snapshot.accountId,
    role: snapshot.role,
    isChild: snapshot.isChild,
    status: switch (snapshot.connectionStatus) {
      'connecting' => l10n.acpStatusConnecting,
      'ready' => l10n.acpStatusReady,
      'running' => l10n.acpStatusRunning,
      'stopping' => l10n.acpStatusStopping,
      'disconnected' => l10n.acpStatusDisconnected,
      'ended' => l10n.acpStatusObservationEnded,
      'cold' => l10n.threadUnopenedTitle,
      final status => status,
    },
    isLive: snapshot.isLive,
    isLoading: false,
    errorMessage: null,
    threadId: snapshot.threadId,
    parentThreadId: snapshot.parentThreadId,
    snapshotAt: _snapshotTime(snapshot.snapshotAt),
    account: snapshot.accountDisplayName ?? snapshot.accountId,
    accountId: snapshot.accountId,
    agentId: snapshot.agentId,
    serviceKind: snapshot.serviceKind,
    peerSessionId: snapshot.peerSessionId,
    modelName: snapshot.reportedModel?.valueLabel,
    modelId: snapshot.reportedModel?.valueId,
    thoughtLevel: snapshot.reportedThoughtLevel?.valueLabel,
    hostMode: snapshot.hostMode?.displayName ?? snapshot.hostMode?.modeId,
    peerMode: snapshot.reportedMode?.valueLabel,
    contextUsed: snapshot.contextUsed,
    contextSize: snapshot.contextSize,
    prompt: AgentPromptBlockViewData(
      label: l10n.agentInfoHostInstructions,
      content: instructions.mergedText ?? '',
      charCount: instructions.charCount,
      byteCount: instructions.byteCount,
      status: instructions.state == AcpHostInstructionsState.unavailableCold
          ? 'unavailableCold'
          : null,
    ),
    instructionDelivery: switch (instructions.delivery) {
      AcpHostInstructionsDelivery.systemPromptAppend => 'systemPrompt.append',
      AcpHostInstructionsDelivery.promptAssistantContext =>
        'PromptAssistantContext',
      null => null,
    },
    instructionState: switch (instructions.state) {
      AcpHostInstructionsState.deliveredOnOpen ||
      AcpHostInstructionsState.deliveredWithPrompt =>
        l10n.agentInfoInstructionsSent,
      AcpHostInstructionsState.pendingFirstPrompt =>
        l10n.agentInfoInstructionsPending,
      AcpHostInstructionsState.unavailableCold ||
      AcpHostInstructionsState.none => null,
    },
    completedTurns: snapshot.completedTurns,
    lastStopReason: switch (snapshot.lastStopReason) {
      'end_turn' || 'endTurn' => l10n.acpStopReasonEndTurn,
      'max_tokens' || 'maxTokens' => l10n.acpStopReasonMaxTokens,
      'max_turn_requests' ||
      'maxTurnRequests' => l10n.acpStopReasonMaxTurnRequests,
      'refusal' => l10n.acpStopReasonRefusal,
      'cancelled' => l10n.acpStopReasonCancelled,
      '' => null,
      final reason => reason,
    },
    serverName: server?.name,
    serverVersion: server?.version,
    configOptions: config == null
        ? null
        : List.unmodifiable(
            config.map(
              (option) => AcpConfigOptionViewData(
                name: option.name,
                value: option.currentValueLabel,
              ),
            ),
          ),
    capabilities: _capabilities(snapshot.capabilities),
    latestHostState: hostState?.content,
    workflowRevision: hostState?.workflowRevision,
    runSequence: hostState?.runSequence,
    businessWorkspaceRoot: workspace?.businessWorkspaceRoot,
    isSshRemote: workspace?.isSshRemote ?? false,
    executionTargetLabel: workspace?.executionTargetLabel,
    protocolCwd: workspace?.protocolCwd,
    hostMcpTransport: hostMcp?.transport,
    hostMcpInjected: hostMcp?.injected,
    hostMcpToolCount: hostMcp?.toolCount,
    observedToolCalls: hostMcp?.observedToolCalls ?? 0,
    hostMcpSummaryAvailable: hostMcp != null,
  );
}

List<AcpCapabilityChipViewData> _capabilities(AcpCapabilitiesSummary? summary) {
  if (summary == null) return const [];
  return List.unmodifiable([
    AcpCapabilityChipViewData(
      label: 'systemPrompt',
      enabled: summary.systemPrompt,
    ),
    AcpCapabilityChipViewData(
      label: 'loadSession',
      enabled: summary.loadSession,
    ),
    AcpCapabilityChipViewData(
      label: 'resumeSession',
      enabled: summary.resumeSession,
    ),
    AcpCapabilityChipViewData(
      label: 'listSessions',
      enabled: summary.listSessions,
    ),
    AcpCapabilityChipViewData(label: 'image', enabled: summary.promptImage),
    AcpCapabilityChipViewData(label: 'audio', enabled: summary.promptAudio),
    AcpCapabilityChipViewData(
      label: 'embeddedContext',
      enabled: summary.promptEmbeddedContext,
    ),
    AcpCapabilityChipViewData(label: 'MCP HTTP', enabled: summary.mcpHttp),
    AcpCapabilityChipViewData(label: 'MCP SSE', enabled: summary.mcpSse),
  ]);
}

DateTime? _snapshotTime(int seconds) {
  const maxSeconds = 8640000000000;
  if (seconds < -maxSeconds || seconds > maxSeconds) return null;
  return DateTime.fromMillisecondsSinceEpoch(seconds * 1000);
}
