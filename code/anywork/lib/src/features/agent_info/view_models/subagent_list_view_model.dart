import 'package:anywork_client/acp_sessions.dart';
import 'package:anywork_client/model_directory.dart';
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:riverpod_annotation/riverpod_annotation.dart';

import '../../../presentation/providers/account_domains.dart';
import '../../../presentation/providers/client_provider.dart';
import '../../../presentation/providers/observe_client.dart';
import '../../../presentation/providers/project_store.dart';
import '../../../presentation/providers/thread_directory_store.dart';
import '../models/subagent_list_data.dart';
import '../../../shared/account_display_label.dart';

part 'subagent_list_view_model.g.dart';

typedef AgentDirectorySnapshot = ({
  SubagentListData data,
  List<StudioAgentView> agents,
  String? workspaceId,
});

/// ACP 成员在目录里的角色是成员定义 ID。
///
/// 宿主派生的 ACP 入口带内部命名空间，不能出现在界面上；这里只保留可读的
/// Profile ID，其余按角色未知处理，界面省略角色而不是用协议名、账号或占位
/// 文字补齐。
/// 用户 Profile ID 只含小写字母、数字、'-' 与 '_'，因此带冒号的都是内部标识。
String acpRoleKey(String role) {
  final value = role.trim();
  if (value.isEmpty) return '';
  return value.contains(':') ? '' : value;
}

/// ACP 成员身份：只用于只读查询的目录事实三元组。
typedef AcpMemberTarget = ({String sessionId, String agentId, String threadId});

/// 对端上报的当前模型；未报告时为空。
String? acpReportedModel(AcpAgentInfoSnapshot snapshot) {
  final label = snapshot.reportedModel?.valueLabel.trim() ?? '';
  return label.isEmpty ? null : label;
}

/// 单个 ACP 成员的对端上报模型。
///
/// 只读宿主已发布成员信息（实例为零），不打开连接、不请求对端；目标为空表示
/// 这一行不取值。读取失败按“模型未知”处理，失败原因由成员详情按需呈现。
final acpMemberModelProvider = FutureProvider.autoDispose
    .family<String?, AcpMemberTarget?>((ref, target) async {
      if (target == null) return null;
      final client = ref.watch(anyworkClientProvider);
      try {
        final snapshot = await client.acpSessions.readAgentInfo(
          AcpSessionTargetView(
            sessionId: target.sessionId,
            agentId: target.agentId,
            threadId: target.threadId,
            instance: BigInt.zero,
          ),
        );
        return acpReportedModel(snapshot);
      } catch (_) {
        return null;
      }
    });

/// The visible conversation owns the observations. Never open a child or
/// request its timeline just to display a row in the sidebar.
@riverpod
class SubagentListViewModel extends _$SubagentListViewModel {
  @override
  AgentDirectorySnapshot? build(String threadId) {
    final host = ref.watch(
      threadMetadataStoreProvider(threadId).select((state) => state.frame?.row),
    );
    if (host == null) return null;
    final directory = ref.watch(sessionAgentsProvider(host.sessionId));
    final agents = directory?.value?.values;
    if (directory == null || agents == null || agents.isEmpty) return null;
    final root = agents.where((agent) => agent.isRootAgent).firstOrNull;
    final data = subagentListData(
      threadId: threadId,
      agents: agents,
      current: directory.sync.isReady,
      interactions: _existingInteractions(root?.threadId ?? threadId),
      models: ref.watch(modelDirectoryStateProvider),
      nativeAccountNames: {
        for (final account in ref.watch(accountSummariesProvider).accounts)
          if (account.identity is NativeAccountIdentity)
            account.identity.accountId: account.name,
      },
      // This observes only the published directory row, not the ACP connection.
      directoryRow: (id) => ref.watch(
        threadMetadataStoreProvider(id).select(
          (state) => state.isLoading || state.closed || state.error != null
              ? null
              : state.frame?.row,
        ),
      ),
    );
    return (data: data, agents: agents, workspaceId: host.workspaceId);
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
  Map<String, String> nativeAccountNames = const {},
  SessionDirectoryRow? Function(String threadId)? directoryRow,
}) {
  final host = agents.where((a) => a.threadId == threadId).firstOrNull;
  if (host == null) return const SubagentListData.empty();
  final ordered = AgentDirectoryQueries.forSession(
    sessionId: host.sessionId,
    agents: agents,
  );
  final byId = {for (final agent in ordered) agent.agentId: agent};
  final depths = <String, int>{};
  final pending = {
    for (final item in interactions)
      (item.childThreadId, item.interactionId): item.kind,
  };
  final rows = <SubagentRowData>[];
  for (final agent in ordered) {
    final parent = byId[agent.parentAgentId];
    final depth = agent.isRootAgent
        ? 0
        : (depths[agent.parentAgentId] ?? 0) + 1;
    depths[agent.agentId] = depth;
    final row = directoryRow?.call(agent.threadId);
    final title = row?.title.trim() ?? '';
    final task = title.isEmpty ? agent.task.trim() : title;
    final isAcp = agent.activity is AcpStudioAgentActivity;
    final member = projectAgentMember(
      agent,
      directoryRow: row,
      isCurrent: current,
    );
    final route = isAcp ? null : agent.frozenModel ?? row?.frozenModel;
    final summary = agent.summary?.trim();
    rows.add(
      SubagentRowData(
        threadId: agent.threadId,
        current: agent.threadId == threadId,
        root: agent.isRootAgent,
        depth: depth,
        modelIdentity: route == null
            ? null
            : (
                account:
                    accountDisplayLabel(
                      accountId: route.accountId,
                      currentName: nativeAccountNames[route.accountId],
                    ) ??
                    '',
                model: route.modelId,
                effort: route.effort,
              ),
        acpIdentity: agent.activity is AcpStudioAgentActivity
            ? (sessionId: agent.sessionId, agentId: agent.agentId)
            : null,
        appearance: catAppearance(agent.sessionId, agent.agentId),
        task: task,
        role: isAcp ? acpRoleKey(agent.role) : agent.role.trim(),
        member: member,
        retired: member.retired,
        model: isAcp ? null : _modelName(route, models),
        parentTask: parent?.isRootAgent == true ? null : parent?.task.trim(),
        summary: summary == task || summary == '' ? null : summary,
        updatedAt: agent.updatedAt,
        status: _subagentStatus(member, agent.threadId, pending),
      ),
    );
  }
  return SubagentListData(rows);
}

SubagentStatus _subagentStatus(
  AgentMemberProjection member,
  String threadId,
  Map<(String, String), InteractionKind> pending,
) {
  if (member.status == AgentMemberStatus.waitingInteraction) {
    return switch (member.interactionId == null
        ? null
        : pending[(threadId, member.interactionId!)]) {
      InteractionKind.toolApproval => SubagentStatus.approval,
      InteractionKind.userInput => SubagentStatus.input,
      null => SubagentStatus.waiting,
    };
  }
  return switch (member.status) {
    AgentMemberStatus.unknown => SubagentStatus.unknown,
    AgentMemberStatus.preparing => SubagentStatus.preparing,
    AgentMemberStatus.awaitingStorage => SubagentStatus.awaitingStorage,
    AgentMemberStatus.running => SubagentStatus.running,
    AgentMemberStatus.waitingInteraction => SubagentStatus.waiting,
    AgentMemberStatus.scheduled => SubagentStatus.scheduled,
    AgentMemberStatus.stopping => SubagentStatus.stopping,
    AgentMemberStatus.parked => SubagentStatus.parked,
    AgentMemberStatus.closing => SubagentStatus.closing,
    AgentMemberStatus.faulted => SubagentStatus.faulted,
    AgentMemberStatus.closeFailed => SubagentStatus.closeFailed,
    AgentMemberStatus.closeRequested => SubagentStatus.closeRequested,
    AgentMemberStatus.idle => SubagentStatus.idle,
    AgentMemberStatus.closed => SubagentStatus.closed,
  };
}

String? _modelName(NewThreadModelRoute? route, ModelDirectoryState? models) {
  if (route == null) return null;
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
