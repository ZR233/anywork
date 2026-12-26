import '../../models.dart';

/// Agent membership comes from the complete AgentDirectory, never a Thread page.
/// Known directory rows may complete a session identity, but Native thread
/// snapshots never decide membership.
abstract final class AgentDirectoryQueries {
  /// 目录身份判据：优先智能体目录行的 `sessionId`，其次目录行自身的
  /// `sessionId`；Native Thread 快照不参与归属判定。
  static String? sessionId({
    required String? threadId,
    required List<StudioAgentView> agents,
    Iterable<SessionDirectoryRow> rows = const [],
  }) {
    if (threadId == null) return null;
    for (final agent in agents) {
      if (agent.threadId == threadId) return agent.sessionId;
    }
    for (final row in rows) {
      if (row.threadId == threadId) return row.sessionId;
    }
    return null;
  }

  /// Stable parent-first members of one session; duplicate identities never add
  /// rows and membership only reads `sessionId`/`parentAgentId`.
  static List<StudioAgentView> forSession({
    required String? sessionId,
    required List<StudioAgentView> agents,
  }) {
    if (sessionId == null) return const [];
    final members = <String, StudioAgentView>{
      for (final agent in agents)
        if (agent.sessionId == sessionId) agent.agentId: agent,
    };
    final byParent = <String?, List<StudioAgentView>>{};
    for (final agent in members.values) {
      byParent.putIfAbsent(agent.parentAgentId, () => []).add(agent);
    }
    final ordered = <StudioAgentView>[];
    final seen = <String>{};
    void append(StudioAgentView agent) {
      if (!seen.add(agent.agentId)) return;
      ordered.add(agent);
      for (final child
          in byParent[agent.agentId] ?? const <StudioAgentView>[]) {
        append(child);
      }
    }

    for (final agent in members.values) {
      if (agent.parentAgentId == null ||
          !members.containsKey(agent.parentAgentId)) {
        append(agent);
      }
    }
    for (final agent in members.values) {
      append(agent);
    }
    return ordered;
  }
}
