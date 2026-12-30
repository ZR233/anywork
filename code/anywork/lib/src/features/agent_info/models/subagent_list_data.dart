import 'dart:convert';

import 'package:anywork_client/models.dart' show AgentMemberProjection;
import 'package:crypto/crypto.dart';

/// Indices address the fixed v1 sprite sheet. A newly allocated agent ID
/// contains the randomness. The same directory entry needs no local storage.
typedef CatAppearance = ({
  int breed,
  int coat,
  int hat,
  int collar,
  int dye,
  int offset,
});

CatAppearance catAppearance(String sessionId, String agentId) {
  final key = jsonEncode(['v1', sessionId, agentId]);
  final bytes = sha256.convert(utf8.encode(key)).bytes;
  return (
    breed: bytes[0] % 6,
    coat: bytes[1] % 8,
    hat: bytes[2] % 10,
    collar: bytes[3] % 6,
    dye: bytes[4] % 8,
    offset: bytes[5] % 40,
  );
}

enum CatAction { search, type, repair, read, write, drink, wait, rest }

/// Display order in the directory. Preserve directory order within each state.
enum SubagentStatus {
  running,
  input,
  approval,
  waiting,
  closeFailed,
  faulted,
  preparing,
  awaitingStorage,
  scheduled,
  stopping,
  closing,
  closeRequested,
  parked,
  idle,
  unknown,
  closed,
}

final class SubagentRowData {
  const SubagentRowData({
    required this.threadId,
    required this.appearance,
    required this.task,
    required this.role,
    required this.status,
    required this.updatedAt,
    this.member,
    this.acpIdentity,
    this.current = false,
    this.root = false,
    this.depth = 0,
    this.modelIdentity,
    this.retired = false,
    this.model,
    this.parentTask,
    this.summary,
  });

  final String threadId;
  final AgentMemberProjection? member;
  final bool current;
  final bool root;
  final int depth;
  final ({String account, String model, String? effort})? modelIdentity;
  final CatAppearance appearance;
  final String task;
  final String role;
  final ({String sessionId, String agentId})? acpIdentity;
  final bool retired;
  final String? model;
  final String? parentTask;
  final String? summary;
  final DateTime updatedAt;
  final SubagentStatus status;

  bool get isAcp => acpIdentity != null;

  CatAction get action => switch (status) {
    SubagentStatus.running => switch (role) {
      'explorer' => CatAction.search,
      'executor' => CatAction.type,
      'worktree_executor' => CatAction.repair,
      'reviewer' => CatAction.read,
      _ => CatAction.write,
    },
    SubagentStatus.waiting ||
    SubagentStatus.approval ||
    SubagentStatus.input => CatAction.drink,
    SubagentStatus.preparing ||
    SubagentStatus.awaitingStorage ||
    SubagentStatus.scheduled ||
    SubagentStatus.stopping ||
    SubagentStatus.closing => CatAction.wait,
    SubagentStatus.parked ||
    SubagentStatus.idle ||
    SubagentStatus.faulted ||
    SubagentStatus.closeFailed ||
    SubagentStatus.closed ||
    SubagentStatus.closeRequested ||
    SubagentStatus.unknown => CatAction.rest,
  };
}

final class SubagentListData {
  const SubagentListData.empty() : members = const [], closed = const [];

  factory SubagentListData(Iterable<SubagentRowData> rows) {
    final roots = <SubagentRowData>[];
    final groups = <SubagentStatus, List<SubagentRowData>>{};
    final closed = <SubagentRowData>[];
    for (final row in rows) {
      if (row.root) {
        roots.add(row);
      } else if (row.status == SubagentStatus.closed && !row.current) {
        closed.add(row);
      } else {
        (groups[row.status] ??= []).add(row);
      }
    }
    return SubagentListData._(
      List.unmodifiable([
        ...roots,
        for (final status in SubagentStatus.values) ...?groups[status],
      ]),
      List.unmodifiable(closed),
    );
  }

  const SubagentListData._(this.members, this.closed);

  final List<SubagentRowData> members;
  final List<SubagentRowData> closed;

  bool get isEmpty => members.isEmpty && closed.isEmpty;
}

/// 成员行展示的角色。
///
/// 目录里的角色是成员定义 ID；宿主派生的 ACP 入口属于内部命名空间，映射时已经
/// 去掉。缺失表示角色未知，界面据此省略角色，不用协议名、账号或占位文字补齐。
String? agentRowRole(String role) {
  final value = role.trim();
  return value.isEmpty ? null : value;
}

/// ACP 子智能体第二行：只展示已知的角色与模型。
///
/// 角色与模型同名时只留一次；与标题重复的部分不再展示；均缺失时没有第二行。
/// 这里不补齐协议名、账号、主会话模型或占位文字。
String? acpAgentSubtitle({String? role, String? model, String? title}) {
  final heading = title?.trim() ?? '';
  final parts = <String>[];
  for (final part in [role, model]) {
    final value = part?.trim() ?? '';
    if (value.isEmpty) continue;
    if (heading.isNotEmpty && value == heading) continue;
    if (parts.contains(value)) continue;
    parts.add(value);
  }
  return parts.isEmpty ? null : parts.join(' · ');
}
