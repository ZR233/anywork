/// Immutable presentation data for the agent information sidebar.
///
/// This library intentionally has no Flutter, Client, Riverpod, or FRB
/// dependencies. Adapters map the backend snapshots into these display-ready
/// values.
sealed class AgentInfoViewData {
  const AgentInfoViewData({
    required this.name,
    required this.role,
    required this.isChild,
    required this.status,
    required this.isLive,
    required this.isLoading,
    required this.errorMessage,
    required this.prompt,
    this.threadId,
    this.parentThreadId,
    this.snapshotAt,
  });

  final String name;
  final String role;
  final bool isChild;
  final String status;
  final bool isLive;
  final bool isLoading;
  final String? errorMessage;
  final String? threadId;
  final String? parentThreadId;
  final DateTime? snapshotAt;
  final AgentPromptBlockViewData prompt;
}

final class NativeAgentInfoViewData extends AgentInfoViewData {
  const NativeAgentInfoViewData({
    required super.name,
    required super.role,
    required super.isChild,
    required super.status,
    required super.isLive,
    required super.isLoading,
    required super.errorMessage,
    required super.prompt,
    this.account,
    this.agentSource,
    this.agentScope,
    this.agentRevision,
    this.modelName,
    this.modelId,
    this.modelRouteFrozen = false,
    this.effort,
    this.serviceTier,
    this.modelUnavailableReason,
    this.latestRuntimeModelId,
    this.mode,
    this.contextWindow,
    this.maxContextWindow,
    this.autoCompactLimit,
    this.workspaceMode,
    this.workspaceRoot,
    this.projectRoot,
    this.writablePaths,
    this.readOnlyWithinProject = false,
    this.userContextBlocks = const [],
    this.activeSkills = const [],
    this.activeMcpServers = const [],
    this.activeLspServers = const [],
    this.delegationMode,
    this.delegationPreference,
    this.contentHash,
    this.ownerEpoch,
    this.metaRevision,
    this.roleDisplayName,
    super.threadId,
    super.parentThreadId,
    super.snapshotAt,
  });

  final String? account;
  final String? agentSource;
  final String? agentScope;
  final String? agentRevision;
  final String? modelName;
  final String? modelId;
  final bool modelRouteFrozen;
  final String? effort;
  final String? serviceTier;
  final String? modelUnavailableReason;
  final String? latestRuntimeModelId;
  final String? mode;
  final int? contextWindow;
  final int? maxContextWindow;
  final int? autoCompactLimit;
  final String? workspaceMode;
  final String? workspaceRoot;
  final String? projectRoot;

  /// null means the whole project is writable or the scope is not narrowed;
  /// an empty list means project files are read-only.
  final List<String>? writablePaths;
  final bool readOnlyWithinProject;
  final List<AgentPromptBlockViewData> userContextBlocks;
  final List<(String name, String source)> activeSkills;
  final List<String> activeMcpServers;
  final List<String> activeLspServers;
  final String? delegationMode;
  final String? delegationPreference;
  final String? contentHash;
  final String? ownerEpoch;
  final int? metaRevision;
  final String? roleDisplayName;
}

final class AcpAgentInfoViewData extends AgentInfoViewData {
  const AcpAgentInfoViewData({
    required super.name,
    required super.role,
    required super.isChild,
    required super.status,
    required super.isLive,
    required super.isLoading,
    required super.errorMessage,
    required super.prompt,
    this.account,
    this.accountId,
    this.agentId,
    this.serviceKind,
    this.peerSessionId,
    this.modelName,
    this.modelId,
    this.thoughtLevel,
    this.hostMode,
    this.peerMode,
    this.contextUsed,
    this.contextSize,
    this.instructionDelivery,
    this.instructionState,
    this.completedTurns,
    this.lastStopReason,
    this.serverName,
    this.serverVersion,
    this.configOptions,
    this.capabilities = const [],
    this.latestHostState,
    this.workflowRevision,
    this.runSequence,
    this.businessWorkspaceRoot,
    this.isSshRemote = false,
    this.executionTargetLabel,
    this.protocolCwd,
    this.hostMcpTransport,
    this.hostMcpInjected,
    this.hostMcpToolCount,
    this.observedToolCalls = 0,
    this.hostMcpSummaryAvailable = false,
    this.activeMcpServers = const [],
    super.threadId,
    super.parentThreadId,
    super.snapshotAt,
  });

  final String? account;
  final String? accountId;
  final String? agentId;
  final String? serviceKind;
  final String? peerSessionId;
  final String? modelName;
  final String? modelId;
  final String? thoughtLevel;
  final String? hostMode;
  final String? peerMode;
  final int? contextUsed;
  final int? contextSize;
  final String? instructionDelivery;
  final String? instructionState;
  final int? completedTurns;
  final String? lastStopReason;
  final String? serverName;
  final String? serverVersion;
  final List<AcpConfigOptionViewData>? configOptions;
  final List<AcpCapabilityChipViewData> capabilities;
  final String? latestHostState;
  final int? workflowRevision;
  final int? runSequence;
  final String? businessWorkspaceRoot;
  final bool isSshRemote;
  final String? executionTargetLabel;
  final String? protocolCwd;
  final String? hostMcpTransport;
  final bool? hostMcpInjected;
  final int? hostMcpToolCount;
  final int observedToolCalls;
  final bool hostMcpSummaryAvailable;
  final List<String> activeMcpServers;
}

final class AgentPromptBlockViewData {
  const AgentPromptBlockViewData({
    required this.label,
    required this.content,
    this.kind,
    this.path,
    this.charCount,
    this.byteCount,
    this.status,
    this.origin,
    this.trustedBlocks = const [],
  });

  final String label;
  final String content;
  final String? kind;
  final String? path;
  final int? charCount;
  final int? byteCount;
  final String? status;
  final String? origin;
  final List<AgentPromptBlockViewData> trustedBlocks;
}

final class AcpConfigOptionViewData {
  const AcpConfigOptionViewData({required this.name, required this.value});

  final String name;
  final String value;
}

final class AcpCapabilityChipViewData {
  const AcpCapabilityChipViewData({required this.label, required this.enabled});

  final String label;
  final bool enabled;
}

enum AgentBackgroundTaskKind { program, process, tool }

enum AgentBackgroundTaskState { running, awaitingApproval, cancelling }

final class AgentBackgroundTaskViewData {
  const AgentBackgroundTaskViewData({
    required this.identity,
    required this.callId,
    required this.kind,
    required this.name,
    required this.summary,
    required this.state,
    this.domain,
    this.originProgramId,
    this.wakeIntervalMs,
    this.startedAtMs,
    this.arguments,
    this.workingDirectory,
    this.outputPreview,
  });

  final String identity;
  final String callId;
  final AgentBackgroundTaskKind kind;
  final String name;
  final String summary;
  final AgentBackgroundTaskState state;
  final String? domain;
  final String? originProgramId;
  final int? wakeIntervalMs;
  final int? startedAtMs;
  final String? arguments;
  final String? workingDirectory;
  final String? outputPreview;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentBackgroundTaskViewData &&
          other.identity == identity &&
          other.callId == callId &&
          other.kind == kind &&
          other.name == name &&
          other.summary == summary &&
          other.state == state &&
          other.domain == domain &&
          other.originProgramId == originProgramId &&
          other.wakeIntervalMs == wakeIntervalMs &&
          other.startedAtMs == startedAtMs &&
          other.arguments == arguments &&
          other.workingDirectory == workingDirectory &&
          other.outputPreview == outputPreview;

  @override
  int get hashCode => Object.hash(
    identity,
    callId,
    kind,
    name,
    summary,
    state,
    domain,
    originProgramId,
    wakeIntervalMs,
    startedAtMs,
    arguments,
    workingDirectory,
    outputPreview,
  );
}

enum AgentChildThreadStatus { running, waitingInteraction, stopping }

final class AgentRunningChildThreadViewData {
  const AgentRunningChildThreadViewData({
    required this.threadId,
    required this.agentId,
    required this.role,
    required this.task,
    required this.status,
    this.summary,
    this.modelId,
  });

  final String threadId;
  final String agentId;
  final String role;
  final String task;
  final String? summary;
  final String? modelId;
  final AgentChildThreadStatus status;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AgentRunningChildThreadViewData &&
          other.threadId == threadId &&
          other.agentId == agentId &&
          other.role == role &&
          other.task == task &&
          other.summary == summary &&
          other.modelId == modelId &&
          other.status == status;

  @override
  int get hashCode =>
      Object.hash(threadId, agentId, role, task, summary, modelId, status);
}
