import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:flutter/foundation.dart' show immutable, listEquals;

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
  final calls = <String, List<int>>{};
  for (var i = 0; i < members.length; i++) {
    final member = members[i];
    if (member is WorkGroupToolCall) {
      calls.putIfAbsent(member.callId, () => []).add(i);
    }
  }

  final invalidChains = <String>{};
  for (final member in members.whereType<WorkGroupToolCall>()) {
    if (!_isLuaExec(member)) continue;
    for (final id
        in _forwardedCallIds(member.payloadJson) ?? const <String>[]) {
      final indices = calls[id];
      if (indices != null &&
          indices.any(
            (index) => _isLuaExec(members[index] as WorkGroupToolCall),
          )) {
        invalidChains.addAll([member.callId, id]);
      }
    }
  }
  final hosts = <int, int>{};
  for (var i = 0; i < members.length; i++) {
    final parent = members[i];
    if (parent is! WorkGroupToolCall ||
        !_isLuaExec(parent) ||
        invalidChains.contains(parent.callId) ||
        !const {'succeeded', 'completed'}.contains(parent.status) ||
        calls[parent.callId]?.length != 1) {
      continue;
    }
    final tool = workGroupToolPresentationFromMember(parent);
    if (tool.name != 'exec' ||
        !const {'', 'generic@1'}.contains(tool.presentationContract) ||
        !const {'succeeded', 'completed'}.contains(tool.statusString) ||
        (tool.exitCode != null && tool.exitCode != 0)) {
      continue;
    }
    final forwarded = _forwardedCallIds(parent.payloadJson);
    if (forwarded == null) continue;
    final targets = <int>[];
    for (final callId in forwarded) {
      final indices = calls[callId];
      if (indices == null || indices.length != 1 || indices.single == i) {
        break;
      }
      final target = members[indices.single] as WorkGroupToolCall;
      // Lua orchestration cannot nest. Keep non-contractual chains visible.
      if (_isLuaExec(target) || !_canPresentTerminal(target)) break;
      targets.add(indices.single);
    }
    if (targets.length == forwarded.length) {
      targets.sort();
      hosts[i] = targets.first;
    }
  }

  final details = <int, List<WorkGroupToolCall>>{};
  for (var i = 0; i < members.length; i++) {
    if (!hosts.containsKey(i)) continue;
    final host = hosts[i]!;
    details.putIfAbsent(host, () => []).add(members[i] as WorkGroupToolCall);
  }
  return [
    for (var i = 0; i < members.length; i++)
      if (!hosts.containsKey(i))
        WorkGroupMemberPresentation(members[i], details[i] ?? const []),
  ];
}

bool _isLuaExec(WorkGroupToolCall member) =>
    member.toolName == 'exec' &&
    const {'', 'generic@1'}.contains(member.presentationContract ?? '');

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

bool _canPresentTerminal(WorkGroupToolCall member) {
  if (!const {
    'succeeded',
    'completed',
    'failed',
    'denied',
    'cancelled',
    'interrupted',
  }.contains(member.status)) {
    return false;
  }
  final item = timelineFeedMember(member);
  final reading = item.toolCard;
  // Lightweight live atoms have no envelope. A malformed full card must stay
  // separate until it can actually expose the forwarding call's details.
  return !item.data.containsKey('invocation') ||
      reading is DecodedToolCard &&
          const {
            'succeeded',
            'failed',
            'denied',
            'cancelled',
            'interrupted',
          }.contains(reading.value.statusString);
}
