import '../acp_sessions/domain/acp_business_models.dart'
    show AcpServerInfoView, AcpSessionActivityView, acpIdleActivity;
import 'runtime_models.dart' show ActiveSkill, ThreadModelRouteView;

final class NativeAgentInfoSnapshot {
  NativeAgentInfoSnapshot({
    required this.threadId,
    required this.role,
    required this.isChild,
    this.parentThreadId,
    this.agent,
    this.mode,
    this.modelRoute,
    required this.modelRouteFrozen,
    this.latestRuntimeModel,
    this.workspace,
    required this.prompt,
    this.delegationMode,
    this.delegationPreference,
    required Iterable<ActiveSkill> activeSkills,
    required Iterable<String> activeMcpServers,
    required Iterable<String> activeLspServers,
    this.ownerEpoch,
    this.metaRevision,
    required this.snapshotAt,
  }) : activeSkills = List.unmodifiable(activeSkills),
       activeMcpServers = List.unmodifiable(activeMcpServers),
       activeLspServers = List.unmodifiable(activeLspServers);

  final String threadId;
  final String role;
  final bool isChild;
  final String? parentThreadId;
  final AgentIdentitySummary? agent;
  final AgentModeSummary? mode;
  final ThreadModelRouteView? modelRoute;
  final bool modelRouteFrozen;
  final AgentRuntimeModelSummary? latestRuntimeModel;
  final AgentWorkspaceSummary? workspace;
  final NativePromptInfo prompt;
  final String? delegationMode;
  final String? delegationPreference;
  final List<ActiveSkill> activeSkills;
  final List<String> activeMcpServers;
  final List<String> activeLspServers;
  final String? ownerEpoch;
  final int? metaRevision;

  /// Unix time in seconds.
  final int snapshotAt;
}

final class AgentIdentitySummary {
  const AgentIdentitySummary({
    required this.definitionId,
    this.displayName,
    required this.source,
    this.scope,
    this.revision,
  });

  final String definitionId;
  final String? displayName;
  final String source;
  final String? scope;
  final String? revision;
}

final class AgentModeSummary {
  const AgentModeSummary({required this.modeId, this.displayName});

  final String modeId;
  final String? displayName;
}

final class AgentRuntimeModelSummary {
  const AgentRuntimeModelSummary({
    this.modelId,
    this.contextWindow,
    this.maxContextWindow,
    this.autoCompactLimit,
  });

  final String? modelId;
  final int? contextWindow;
  final int? maxContextWindow;
  final int? autoCompactLimit;
}

final class AgentWorkspaceSummary {
  AgentWorkspaceSummary({
    required this.mode,
    this.workspaceRoot,
    this.projectRoot,
    Iterable<String>? writablePaths,
    required this.readOnlyWithinProject,
  }) : writablePaths = writablePaths == null
           ? null
           : List.unmodifiable(writablePaths);

  final String mode;
  final String? workspaceRoot;
  final String? projectRoot;

  /// Null means the writable scope was not narrowed by path.
  /// An empty list means read-only within the project.
  final List<String>? writablePaths;
  final bool readOnlyWithinProject;
}

final class NativePromptInfo {
  NativePromptInfo({
    required this.status,
    this.origin,
    this.mergedSystemPrompt,
    this.contentHash,
    required this.charCount,
    required this.byteCount,
    required Iterable<PromptSourceBlock> trustedBlocks,
    required Iterable<PromptSourceBlock> userContextBlocks,
  }) : trustedBlocks = List.unmodifiable(trustedBlocks),
       userContextBlocks = List.unmodifiable(userContextBlocks);

  final NativePromptStatus status;
  final NativePromptOrigin? origin;
  final String? mergedSystemPrompt;
  final String? contentHash;
  final int charCount;
  final int byteCount;
  final List<PromptSourceBlock> trustedBlocks;
  final List<PromptSourceBlock> userContextBlocks;
}

enum NativePromptStatus { available, notInitialized, unavailableCold }

enum NativePromptOrigin { resident, savedCurrent }

final class PromptSourceBlock {
  const PromptSourceBlock({
    required this.kind,
    required this.label,
    this.path,
    required this.content,
    required this.charCount,
  });

  final String kind;
  final String label;
  final String? path;
  final String content;
  final int charCount;
}

final class AcpAgentInfoSnapshot {
  AcpAgentInfoSnapshot({
    required this.threadId,
    this.agentId,
    required this.role,
    required this.isChild,
    this.parentThreadId,
    required this.accountId,
    this.accountDisplayName,
    this.serviceKind,
    this.peerSessionId,
    required this.connectionStatus,
    required this.isLive,
    this.activity = acpIdleActivity,
    this.serverInfo,
    this.capabilities,
    this.reportedModel,
    this.reportedThoughtLevel,
    this.reportedMode,
    Iterable<AcpConfigOptionDetail>? configOptions,
    this.hostMode,
    this.contextUsed,
    this.contextSize,
    this.completedTurns,
    this.lastStopReason,
    required this.hostInstructions,
    this.latestTurnHostState,
    this.workspace,
    this.hostMcp,
    Iterable<String> activeMcpServers = const [],
    required this.snapshotAt,
  }) : configOptions = configOptions == null
           ? null
           : List.unmodifiable(configOptions),
       activeMcpServers = List.unmodifiable(activeMcpServers);

  final String threadId;
  final String? agentId;
  final String role;
  final bool isChild;
  final String? parentThreadId;
  final String accountId;
  final String? accountDisplayName;
  final String? serviceKind;
  final String? peerSessionId;
  final String connectionStatus;
  final bool isLive;
  final AcpSessionActivityView activity;
  final AcpServerInfoView? serverInfo;
  final AcpCapabilitiesSummary? capabilities;
  final AcpReportedConfigValue? reportedModel;
  final AcpReportedConfigValue? reportedThoughtLevel;
  final AcpReportedConfigValue? reportedMode;

  /// Null means the peer did not declare config options.
  final List<AcpConfigOptionDetail>? configOptions;
  final AgentModeSummary? hostMode;
  final int? contextUsed;
  final int? contextSize;
  final int? completedTurns;
  final String? lastStopReason;
  final AcpHostInstructionsInfo hostInstructions;
  final AcpLatestTurnHostState? latestTurnHostState;
  final AcpWorkspaceBindingSummary? workspace;
  final AcpHostMcpSummary? hostMcp;
  final List<String> activeMcpServers;

  /// Unix time in seconds.
  final int snapshotAt;
}

final class AcpCapabilitiesSummary {
  const AcpCapabilitiesSummary({
    required this.systemPrompt,
    required this.loadSession,
    required this.resumeSession,
    required this.listSessions,
    required this.promptImage,
    required this.promptAudio,
    required this.promptEmbeddedContext,
    required this.mcpHttp,
    required this.mcpSse,
  });

  final bool systemPrompt;
  final bool loadSession;
  final bool resumeSession;
  final bool listSessions;
  final bool promptImage;
  final bool promptAudio;
  final bool promptEmbeddedContext;
  final bool mcpHttp;
  final bool mcpSse;
}

final class AcpReportedConfigValue {
  const AcpReportedConfigValue({
    required this.configId,
    required this.configName,
    required this.valueId,
    required this.valueLabel,
  });

  final String configId;
  final String configName;
  final String valueId;
  final String valueLabel;
}

final class AcpConfigOptionDetail {
  const AcpConfigOptionDetail({
    required this.id,
    required this.name,
    this.description,
    this.category,
    required this.kind,
    required this.currentValueId,
    required this.currentValueLabel,
    required this.optionCount,
  });

  final String id;
  final String name;
  final String? description;
  final String? category;
  final String kind;
  final String currentValueId;
  final String currentValueLabel;
  final int optionCount;
}

final class AcpHostInstructionsInfo {
  const AcpHostInstructionsInfo({
    this.delivery,
    required this.state,
    this.mergedText,
    required this.charCount,
    required this.byteCount,
  });

  final AcpHostInstructionsDelivery? delivery;
  final AcpHostInstructionsState state;
  final String? mergedText;
  final int charCount;
  final int byteCount;
}

enum AcpHostInstructionsDelivery {
  systemPromptAppend,
  antigravitySystemPromptAppend,
  promptAssistantContext,
}

enum AcpHostInstructionsState {
  deliveredOnOpen,
  deliveredWithPrompt,
  pendingFirstPrompt,
  unavailableCold,
  none,
}

final class AcpLatestTurnHostState {
  const AcpLatestTurnHostState({
    required this.content,
    this.workflowRevision,
    this.runSequence,
  });

  final String content;
  final int? workflowRevision;
  final int? runSequence;
}

final class AcpWorkspaceBindingSummary {
  const AcpWorkspaceBindingSummary({
    this.businessWorkspaceRoot,
    required this.isSshRemote,
    this.executionTargetLabel,
    this.protocolCwd,
  });

  final String? businessWorkspaceRoot;
  final bool isSshRemote;
  final String? executionTargetLabel;
  final String? protocolCwd;
}

final class AcpHostMcpSummary {
  const AcpHostMcpSummary({
    required this.injected,
    this.transport,
    this.toolCount,
    required this.observedToolCalls,
  });

  final bool injected;
  final String? transport;
  final int? toolCount;
  final int observedToolCalls;
}
