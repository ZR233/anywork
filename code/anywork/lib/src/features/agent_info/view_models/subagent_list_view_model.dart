import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../domain/models/agent_membership.dart';
import '../../../presentation/providers/account_domains.dart';
import '../../../presentation/providers/client_provider.dart';
import '../../../presentation/providers/observe_client.dart';
import '../../../presentation/providers/project_store.dart';
import '../../../presentation/providers/thread_directory_store.dart';
import '../models/subagent_list_data.dart';

part 'subagent_list_view_model.g.dart';

/// The visible conversation owns the observations. Never open a child or
/// request its timeline just to display a row in the sidebar.
@riverpod
class SubagentListViewModel extends _$SubagentListViewModel {
  @override
  SubagentListData build(String threadId) {
    final sessionId = ref.watch(
      threadMetadataStoreProvider(threadId)
          .select((state) => state.frame?.row?.sessionId),
    );
    if (sessionId == null) return const SubagentListData.empty();
    final directory = ref.watch(sessionAgentsProvider(sessionId));
    final agents = directory?.value?.values;
    if (directory == null || agents == null || agents.length < 2) {
      return const SubagentListData.empty();
    }
    return subagentListData(
      threadId: threadId,
      agents: agents,
      current: directory.sync.isReady,
      interactions: _existingInteractions(threadId),
      models: ref.watch(modelDirectoryStateProvider),
      // This observes only the published directory row, not the ACP connection.
      acpRow: (id) => ref.watch(
        threadMetadataStoreProvider(id).select(
          (state) => state.isLoading || state.closed || state.error != null
              ? null
              : state.frame?.row,
        ),
      ),
    );
  }

  List<ChildInteractionSummary> _existingInteractions(String threadId) {
    final store = ref
        .watch(anyworkClientProvider)
        .existingChildInteractions(threadId);
    if (store == null) return const [];
    final state = observeClient(ref, store.source, (_) => ref.invalidateSelf());
    if (!state.hasCurrentBaseline || !state.canonical.sync.isReady) {
      return const [];
    }
    return state.canonical.value?.state.value?.items ?? const [];
  }

  Future<void> open(String childThreadId) => ref
      .read(anyworkClientProvider)
      .directoryCommands
      .selectAgentThread(childThreadId);
}

SubagentListData subagentListData({
  required String threadId,
  required List<StudioAgentView> agents,
  bool current = true,
  List<ChildInteractionSummary> interactions = const [],
  ModelDirectoryState? models,
  SessionDirectoryRow? Function(String threadId)? acpRow,
}) {
  final host = agents.where((a) => a.threadId == threadId).firstOrNull;
  if (host == null) return const SubagentListData.empty();
  final ordered = AgentDirectoryQueries.forSession(
    sessionId: host.sessionId,
    agents: agents,
  );
  final descendants = {host.agentId: host};
  final pending = {
    for (final item in interactions)
      (item.childThreadId, item.interactionId): item.kind,
  };
  final rows = <SubagentRowData>[];
  for (final agent in ordered) {
    final parent = descendants[agent.parentAgentId];
    if (parent == null || agent.agentId == host.agentId) continue;
    descendants[agent.agentId] = agent;
    final task = agent.task.trim();
    final summary = agent.summary?.trim();
    rows.add(
      SubagentRowData(
        threadId: agent.threadId,
        acpIdentity: agent.activity is AcpStudioAgentActivity
            ? (sessionId: agent.sessionId, agentId: agent.agentId)
            : null,
        appearance: catAppearance(agent.sessionId, agent.agentId),
        task: task,
        role: agent.role.trim(),
        retired: isRetiredAgentRow(agent),
        model: _modelName(agent, models),
        parentTask: parent == host ? null : parent.task.trim(),
        summary: summary == task || summary == '' ? null : summary,
        updatedAt: agent.updatedAt,
        status: switch (agent.activity) {
          // A durable close request bars execution but does not confirm cleanup.
          AcpStudioAgentActivity(explicitlyClosed: true) =>
            SubagentStatus.closeRequested,
          AcpStudioAgentActivity() => _acpStatus(
            current ? acpRow?.call(agent.threadId) : null,
          ),
          NativeStudioAgentActivity activity => _nativeStatus(
            activity,
            agent.threadId,
            current,
            pending,
          ),
        },
      ),
    );
  }
  return SubagentListData(rows);
}

SubagentStatus _acpStatus(SessionDirectoryRow? row) {
  if (row?.backend is! AcpAgentBackendView) return SubagentStatus.unknown;
  return switch (row!.acpActivity) {
    AcpDirectoryActivity.running => SubagentStatus.running,
    AcpDirectoryActivity.waitingInteraction => SubagentStatus.waiting,
    AcpDirectoryActivity.parked => SubagentStatus.parked,
    AcpDirectoryActivity.cancelling => SubagentStatus.stopping,
    null => SubagentStatus.idle,
  };
}

String? _modelName(StudioAgentView agent, ModelDirectoryState? models) {
  final route = agent.frozenModel;
  if (route == null || agent.activity is AcpStudioAgentActivity) return null;
  final name = models
      ?.model(
        AccountModelIdentity(
          account: NativeAccountIdentity(route.accountId),
          modelId: route.modelId,
        ),
      )
      ?.displayName
      .trim();
  return name == null || name.isEmpty ? route.modelId.trim() : name;
}

SubagentStatus _nativeStatus(
  NativeStudioAgentActivity native,
  String threadId,
  bool current,
  Map<(String, String), InteractionKind> pending,
) {
  final phase = native.execution?.phase;
  // A closed member stays closed. Transport gaps must not animate old work.
  return switch (native.state) {
    ClosedStudioAgent() => SubagentStatus.closed,
    _ when !current => SubagentStatus.unknown,
    CloseFailedStudioAgent() => SubagentStatus.closeFailed,
    ClosingStudioAgent() => SubagentStatus.closing,
    _ when phase == AgentExecutionPhase.stopping => SubagentStatus.stopping,
    WaitingInteractionStudioAgent(:final interactionId) => switch (pending[(
      threadId,
      interactionId,
    )]) {
      InteractionKind.toolApproval => SubagentStatus.approval,
      InteractionKind.userInput => SubagentStatus.input,
      null => SubagentStatus.waiting,
    },
    _ when native.awaitingScheduling => SubagentStatus.scheduled,
    RunningStudioAgent() || IdleStudioAgent() => switch (phase) {
      AgentExecutionPhase.preparing => SubagentStatus.preparing,
      AgentExecutionPhase.awaitingStorage => SubagentStatus.awaitingStorage,
      AgentExecutionPhase.stopping => SubagentStatus.stopping,
      AgentExecutionPhase.running => SubagentStatus.running,
      null =>
        native.state is RunningStudioAgent
            ? SubagentStatus.running
            : SubagentStatus.idle,
    },
  };
}
