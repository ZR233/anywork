import '../tools/items/media/show_files_tool_item.dart';

import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:flutter/foundation.dart' show immutable, listEquals;

import '../state/chat_item_presentation.dart';
import '../state/chat_payload_reading.dart';
import '../state/timeline_feed_projection.dart';
import 'items/tool_member_item.dart';

/// A visible member and the original forwarding calls reachable in its details.
@immutable
class WorkGroupMemberPresentation {
  const WorkGroupMemberPresentation(this.member, this.forwardedCalls);

  final WorkGroupMember member;
  final List<WorkGroupToolCall> forwardedCalls;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is WorkGroupMemberPresentation &&
          member == other.member &&
          listEquals(forwardedCalls, other.forwardedCalls);

  @override
  int get hashCode => Object.hash(member, Object.hashAll(forwardedCalls));
}

/// Projects one complete group without changing its members, order or identity.
List<WorkGroupMemberPresentation> workGroupPresentation(
  List<WorkGroupMember> members,
) {
  final hosts = _forwardingHosts([
    for (final member in members)
      if (member is WorkGroupToolCall) _liveForwardingFacts(member) else null,
  ]);
  final details = <int, List<WorkGroupToolCall>>{};
  for (final MapEntry(key: parent, value: host) in hosts.entries) {
    details
        .putIfAbsent(host, () => [])
        .add(members[parent] as WorkGroupToolCall);
  }
  return [
    for (var i = 0; i < members.length; i++)
      if (!hosts.containsKey(i))
        WorkGroupMemberPresentation(members[i], details[i] ?? const []),
  ];
}

/// Fold only relationships we can verify with all participating heads on this
/// page. An off-page or ambiguous relationship leaves both calls accessible.
Iterable<(WorkMemberHead, List<WorkMemberHead>)> historicalMemberRows(
  List<WorkMemberHead> members,
) sync* {
  final hosts = _forwardingHosts([
    for (final member in members)
      if (member.kind case final ToolMemberHead tool)
        _historicalForwardingFacts(tool)
      else
        null,
  ]);
  final details = <int, List<WorkMemberHead>>{};
  for (final MapEntry(key: parent, value: host) in hosts.entries) {
    details.putIfAbsent(host, () => []).add(members[parent]);
  }
  for (var i = 0; i < members.length; i++) {
    if (!hosts.containsKey(i)) yield (members[i], details[i] ?? const []);
  }
}

typedef _ForwardingFacts = ({
  String callId,
  bool lua,
  bool successful,
  bool terminal,
  List<String> forwarded,
});

_ForwardingFacts _historicalForwardingFacts(ToolMemberHead head) {
  final lua = _isLuaExec(head.toolName, head.presentationContract);
  final exitCode = historicalToolExitCode(head);
  final preview = head.preview;
  final relation = preview is Map ? preview['forwardedCallIds'] : null;
  final ids = relation is List
      ? relation.whereType<String>().toList()
      : <String>[];
  final verified =
      relation is List &&
      ids.length == relation.length &&
      ids.length <= 64 &&
      ids.toSet().length == ids.length &&
      ids.every((id) => id.trim().isNotEmpty);
  return (
    callId: head.callId,
    lua: lua,
    successful:
        const {'succeeded', 'completed'}.contains(head.status) &&
        (exitCode == null || exitCode == 0),
    terminal: _terminal(head.status),
    forwarded: lua && verified ? ids : const [],
  );
}

int? historicalToolExitCode(ToolMemberHead head) {
  final preview = head.preview;
  final code = preview is Map ? preview['exitCode'] : null;
  return code is int ? code : null;
}

bool historicalToolPresentsFiles(MemberHeadKind kind) {
  if (kind case ToolMemberHead(
    presentationContract: ShowFilesToolItem.contractId,
    :final status,
    :final preview,
  )) {
    return ShowFilesToolItem.presentsFiles(
      status,
      hasReceipt: preview is Map && preview['hasOutputArtifacts'] == true,
    );
  }
  return false;
}

_ForwardingFacts _liveForwardingFacts(WorkGroupToolCall member) {
  final lua = _isLuaExec(member.toolName, member.presentationContract);
  final tool = lua ? workGroupToolPresentationFromMember(member) : null;
  return (
    callId: member.callId,
    lua: lua,
    successful:
        tool != null &&
        const {'succeeded', 'completed'}.contains(member.status) &&
        _isLuaExec(tool.name, tool.presentationContract) &&
        const {'succeeded', 'completed'}.contains(tool.statusString) &&
        (tool.exitCode == null || tool.exitCode == 0),
    terminal: _canPresentTerminal(member),
    forwarded: lua
        ? (_forwardedCallIds(member.payloadJson) ?? const [])
        : const [],
  );
}

Map<int, int> _forwardingHosts(List<_ForwardingFacts?> members) {
  final calls = <String, List<int>>{};
  for (var i = 0; i < members.length; i++) {
    if (members[i] case final member?) {
      calls.putIfAbsent(member.callId, () => []).add(i);
    }
  }
  final invalidChains = <String>{};
  for (final member in members.nonNulls.where((member) => member.lua)) {
    for (final id in member.forwarded) {
      if (calls[id]?.any((index) => members[index]!.lua) ?? false) {
        invalidChains.addAll([member.callId, id]);
      }
    }
  }
  final hosts = <int, int>{};
  for (var i = 0; i < members.length; i++) {
    final parent = members[i];
    if (parent == null ||
        !parent.lua ||
        !parent.successful ||
        parent.forwarded.isEmpty ||
        invalidChains.contains(parent.callId) ||
        calls[parent.callId]?.length != 1) {
      continue;
    }
    final targets = <int>[];
    for (final callId in parent.forwarded) {
      final indices = calls[callId];
      if (indices == null || indices.length != 1 || indices.single == i) break;
      final target = members[indices.single]!;
      if (target.lua || !target.terminal) break;
      targets.add(indices.single);
    }
    if (targets.length == parent.forwarded.length) {
      targets.sort();
      hosts[i] = targets.first;
    }
  }
  return hosts;
}

bool _isLuaExec(String name, String? contract) =>
    name == 'exec' && const {'', 'generic@1'}.contains(contract ?? '');

List<String>? _forwardedCallIds(String payload) {
  try {
    final decoded = jsonDecode(payload);
    if (decoded is! Map) return null;
    final data = decoded['data'];
    if (data is! Map) return null;
    final state = data['state'];
    if (state is! Map) return null;
    final output = state['output'];
    if (output is! Map) return null;
    final ids = output['forwardedCallIds'];
    if (ids is! List || ids.isEmpty) return null;
    final result = <String>[];
    for (final id in ids) {
      if (id is! String || id.trim().isEmpty || result.contains(id)) {
        return null;
      }
      result.add(id);
    }
    return result;
  } on FormatException {
    return null;
  }
}

bool _terminal(String status) => const {
  'succeeded',
  'completed',
  'failed',
  'denied',
  'cancelled',
  'interrupted',
}.contains(status);

bool _canPresentTerminal(WorkGroupToolCall member) {
  if (!_terminal(member.status)) return false;
  final item = timelineFeedMember(member);
  if (item.compatibility != ChatItemCompatibility.current) {
    final raw = member.payloadJson.trim();
    return raw.isEmpty || raw == '{}';
  }
  final reading = item.toolCard;
  // Lightweight live atoms have no envelope. A malformed full card must stay
  // separate until it can actually expose the forwarding call's details.
  final invocation = item.data['invocation'];
  if (invocation == null) return !item.data.containsKey('invocation');
  final meta = item.payload['meta'];
  final tool = meta is Map ? meta['tool'] : null;
  final authoredName =
      (invocation is Map ? chatText(invocation['name']) : null) ??
      (tool is Map ? chatText(tool['name']) : null);
  return authoredName?.isNotEmpty == true &&
      reading is DecodedToolCard &&
      const {
        'succeeded',
        'failed',
        'denied',
        'cancelled',
        'interrupted',
      }.contains(reading.value.statusString);
}
