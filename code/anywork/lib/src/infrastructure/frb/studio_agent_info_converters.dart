part of 'studio_api.dart';

// FRB uses BigInt for u64 and a platform-dependent integer for i64.
int _agentInfoInt(Object value, String field) {
  if (value is int) return value;
  final integer = value as BigInt;
  final result = integer.toInt();
  if (BigInt.from(result) != integer) {
    throw StudioFailure(
      code: StudioFailureCode.overloaded,
      message: 'Agent information $field cannot be represented exactly',
      retryable: false,
      correlationId: 'client-agent-info-range',
    );
  }
  return result;
}

int? _optionalAgentInfoInt(BigInt? value, String field) =>
    value == null ? null : _agentInfoInt(value, field);

NativeAgentInfoSnapshot _nativeAgentInfoSnapshotFromFrb(
  frb_agent_types.BridgeNativeAgentInfoSnapshot value,
) => NativeAgentInfoSnapshot(
  threadId: value.threadId,
  role: value.role,
  isChild: value.isChild,
  parentThreadId: value.parentThreadId,
  agent: value.agent == null
      ? null
      : _agentIdentitySummaryFromFrb(value.agent!),
  mode: value.mode == null ? null : _agentModeSummaryFromFrb(value.mode!),
  modelRoute: _threadModelRouteFromFrb(value.modelRoute),
  modelRouteFrozen: value.modelRouteFrozen,
  latestRuntimeModel: value.latestRuntimeModel == null
      ? null
      : _agentRuntimeModelSummaryFromFrb(value.latestRuntimeModel!),
  workspace: value.workspace == null
      ? null
      : _agentWorkspaceSummaryFromFrb(value.workspace!),
  prompt: _nativePromptInfoFromFrb(value.prompt),
  delegationMode: value.delegationMode,
  delegationPreference: value.delegationPreference,
  activeSkills: value.activeSkills,
  activeMcpServers: value.activeMcpServers,
  activeLspServers: value.activeLspServers,
  ownerEpoch: value.ownerEpoch,
  metaRevision: _optionalAgentInfoInt(value.metaRevision, 'metaRevision'),
  snapshotAt: _agentInfoInt(value.snapshotAt, 'snapshotAt'),
);

AgentIdentitySummary _agentIdentitySummaryFromFrb(
  frb_agent_types.BridgeAgentIdentitySummary value,
) => AgentIdentitySummary(
  definitionId: value.definitionId,
  displayName: value.displayName,
  source: value.source,
  scope: value.scope,
  revision: value.revision,
);

AgentModeSummary _agentModeSummaryFromFrb(
  frb_agent_types.BridgeAgentModeSummary value,
) => AgentModeSummary(modeId: value.modeId, displayName: value.displayName);

AgentRuntimeModelSummary _agentRuntimeModelSummaryFromFrb(
  frb_agent_types.BridgeAgentRuntimeModelSummary value,
) => AgentRuntimeModelSummary(
  modelId: value.modelId,
  contextWindow: _optionalAgentInfoInt(value.contextWindow, 'contextWindow'),
  maxContextWindow: _optionalAgentInfoInt(
    value.maxContextWindow,
    'maxContextWindow',
  ),
  autoCompactLimit: _optionalAgentInfoInt(
    value.autoCompactLimit,
    'autoCompactLimit',
  ),
);

AgentWorkspaceSummary _agentWorkspaceSummaryFromFrb(
  frb_agent_types.BridgeAgentWorkspaceSummary value,
) => AgentWorkspaceSummary(
  mode: value.mode,
  workspaceRoot: value.workspaceRoot,
  projectRoot: value.projectRoot,
  writablePaths: value.writablePaths,
  readOnlyWithinProject: value.readOnlyWithinProject,
);

NativePromptInfo _nativePromptInfoFromFrb(
  frb_agent_types.BridgeNativePromptInfo value,
) => NativePromptInfo(
  status: _nativePromptStatusFromFrb(value.status),
  origin: value.origin == null
      ? null
      : _nativePromptOriginFromFrb(value.origin!),
  mergedSystemPrompt: value.mergedSystemPrompt,
  contentHash: value.contentHash,
  charCount: _agentInfoInt(value.charCount, 'charCount'),
  byteCount: _agentInfoInt(value.byteCount, 'byteCount'),
  trustedBlocks: value.trustedBlocks.map(_promptSourceBlockFromFrb),
  userContextBlocks: value.userContextBlocks.map(_promptSourceBlockFromFrb),
);

NativePromptStatus _nativePromptStatusFromFrb(
  frb_agent_types.BridgeNativePromptStatus value,
) => switch (value) {
  frb_agent_types.BridgeNativePromptStatus.available =>
    NativePromptStatus.available,
  frb_agent_types.BridgeNativePromptStatus.notInitialized =>
    NativePromptStatus.notInitialized,
  frb_agent_types.BridgeNativePromptStatus.unavailableCold =>
    NativePromptStatus.unavailableCold,
};

NativePromptOrigin _nativePromptOriginFromFrb(
  frb_agent_types.BridgeNativePromptOrigin value,
) => switch (value) {
  frb_agent_types.BridgeNativePromptOrigin.resident =>
    NativePromptOrigin.resident,
  frb_agent_types.BridgeNativePromptOrigin.savedCurrent =>
    NativePromptOrigin.savedCurrent,
};

PromptSourceBlock _promptSourceBlockFromFrb(
  frb_agent_types.BridgePromptSourceBlock value,
) => PromptSourceBlock(
  kind: value.kind,
  label: value.label,
  path: value.path,
  content: value.content,
  charCount: _agentInfoInt(value.charCount, 'charCount'),
);

AcpAgentInfoSnapshot _acpAgentInfoSnapshotFromFrb(
  frb_agent_types.BridgeAcpAgentInfoSnapshot value,
) => AcpAgentInfoSnapshot(
  threadId: value.threadId,
  agentId: value.agentId,
  role: value.role,
  isChild: value.isChild,
  parentThreadId: value.parentThreadId,
  accountId: value.accountId,
  accountDisplayName: value.accountDisplayName,
  serviceKind: value.serviceKind,
  peerSessionId: value.peerSessionId,
  connectionStatus: value.connectionStatus,
  activity: acp_mapper.acpActivityFromFrb(value.activity),
  isLive: value.isLive,
  serverInfo: value.serverInfo == null
      ? null
      : acp_business.AcpServerInfoView(
          name: value.serverInfo!.name,
          version: value.serverInfo!.version,
          title: value.serverInfo!.title,
        ),
  capabilities: value.capabilities == null
      ? null
      : _acpCapabilitiesSummaryFromFrb(value.capabilities!),
  reportedModel: value.reportedModel == null
      ? null
      : _acpReportedConfigValueFromFrb(value.reportedModel!),
  reportedThoughtLevel: value.reportedThoughtLevel == null
      ? null
      : _acpReportedConfigValueFromFrb(value.reportedThoughtLevel!),
  reportedMode: value.reportedMode == null
      ? null
      : _acpReportedConfigValueFromFrb(value.reportedMode!),
  configOptions: value.configOptions?.map(_acpConfigOptionDetailFromFrb),
  hostMode: value.hostMode == null
      ? null
      : _agentModeSummaryFromFrb(value.hostMode!),
  contextUsed: _optionalAgentInfoInt(value.contextUsed, 'contextUsed'),
  contextSize: _optionalAgentInfoInt(value.contextSize, 'contextSize'),
  completedTurns: _optionalAgentInfoInt(value.completedTurns, 'completedTurns'),
  lastStopReason: value.lastStopReason,
  hostInstructions: _acpHostInstructionsInfoFromFrb(value.hostInstructions),
  latestTurnHostState: value.latestTurnHostState == null
      ? null
      : _acpLatestTurnHostStateFromFrb(value.latestTurnHostState!),
  workspace: value.workspace == null
      ? null
      : _acpWorkspaceBindingSummaryFromFrb(value.workspace!),
  hostMcp: value.hostMcp == null
      ? null
      : _acpHostMcpSummaryFromFrb(value.hostMcp!),
  activeMcpServers: value.activeMcpServers,
  snapshotAt: _agentInfoInt(value.snapshotAt, 'snapshotAt'),
);

AcpCapabilitiesSummary _acpCapabilitiesSummaryFromFrb(
  frb_agent_types.BridgeAcpCapabilitiesSummary value,
) => AcpCapabilitiesSummary(
  systemPrompt: value.systemPrompt,
  loadSession: value.loadSession,
  resumeSession: value.resumeSession,
  listSessions: value.listSessions,
  promptImage: value.promptImage,
  promptAudio: value.promptAudio,
  promptEmbeddedContext: value.promptEmbeddedContext,
  mcpHttp: value.mcpHttp,
  mcpSse: value.mcpSse,
);

AcpReportedConfigValue _acpReportedConfigValueFromFrb(
  frb_agent_types.BridgeAcpReportedConfigValue value,
) => AcpReportedConfigValue(
  configId: value.configId,
  configName: value.configName,
  valueId: value.valueId,
  valueLabel: value.valueLabel,
);

AcpConfigOptionDetail _acpConfigOptionDetailFromFrb(
  frb_agent_types.BridgeAcpConfigOptionDetail value,
) => AcpConfigOptionDetail(
  id: value.id,
  name: value.name,
  description: value.description,
  category: value.category,
  kind: value.kind,
  currentValueId: value.currentValueId,
  currentValueLabel: value.currentValueLabel,
  optionCount: value.optionCount,
);

AcpHostInstructionsInfo _acpHostInstructionsInfoFromFrb(
  frb_agent_types.BridgeAcpHostInstructionsInfo value,
) => AcpHostInstructionsInfo(
  delivery: value.delivery == null
      ? null
      : _acpHostInstructionsDeliveryFromFrb(value.delivery!),
  state: _acpHostInstructionsStateFromFrb(value.state),
  mergedText: value.mergedText,
  charCount: _agentInfoInt(value.charCount, 'charCount'),
  byteCount: _agentInfoInt(value.byteCount, 'byteCount'),
);

AcpHostInstructionsDelivery _acpHostInstructionsDeliveryFromFrb(
  frb_agent_types.BridgeAcpHostInstructionsDelivery value,
) => switch (value) {
  frb_agent_types.BridgeAcpHostInstructionsDelivery.systemPromptAppend =>
    AcpHostInstructionsDelivery.systemPromptAppend,
  frb_agent_types
      .BridgeAcpHostInstructionsDelivery
      .antigravitySystemPromptAppend =>
    AcpHostInstructionsDelivery.antigravitySystemPromptAppend,
  frb_agent_types.BridgeAcpHostInstructionsDelivery.promptAssistantContext =>
    AcpHostInstructionsDelivery.promptAssistantContext,
};

AcpHostInstructionsState _acpHostInstructionsStateFromFrb(
  frb_agent_types.BridgeAcpHostInstructionsState value,
) => switch (value) {
  frb_agent_types.BridgeAcpHostInstructionsState.deliveredOnOpen =>
    AcpHostInstructionsState.deliveredOnOpen,
  frb_agent_types.BridgeAcpHostInstructionsState.deliveredWithPrompt =>
    AcpHostInstructionsState.deliveredWithPrompt,
  frb_agent_types.BridgeAcpHostInstructionsState.pendingFirstPrompt =>
    AcpHostInstructionsState.pendingFirstPrompt,
  frb_agent_types.BridgeAcpHostInstructionsState.unavailableCold =>
    AcpHostInstructionsState.unavailableCold,
  frb_agent_types.BridgeAcpHostInstructionsState.none =>
    AcpHostInstructionsState.none,
};

AcpLatestTurnHostState _acpLatestTurnHostStateFromFrb(
  frb_agent_types.BridgeAcpLatestTurnHostState value,
) => AcpLatestTurnHostState(
  content: value.content,
  workflowRevision: _optionalAgentInfoInt(
    value.workflowRevision,
    'workflowRevision',
  ),
  runSequence: _optionalAgentInfoInt(value.runSequence, 'runSequence'),
);

AcpWorkspaceBindingSummary _acpWorkspaceBindingSummaryFromFrb(
  frb_agent_types.BridgeAcpWorkspaceBindingSummary value,
) => AcpWorkspaceBindingSummary(
  businessWorkspaceRoot: value.businessWorkspaceRoot,
  isSshRemote: value.isSshRemote,
  executionTargetLabel: value.executionTargetLabel,
  protocolCwd: value.protocolCwd,
);

AcpHostMcpSummary _acpHostMcpSummaryFromFrb(
  frb_agent_types.BridgeAcpHostMcpSummary value,
) => AcpHostMcpSummary(
  injected: value.injected,
  transport: value.transport,
  toolCount: value.toolCount,
  observedToolCalls: _agentInfoInt(
    value.observedToolCalls,
    'observedToolCalls',
  ),
);
