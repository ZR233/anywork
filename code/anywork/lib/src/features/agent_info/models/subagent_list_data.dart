import 'dart:convert';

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
