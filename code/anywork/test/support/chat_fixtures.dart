import 'dart:convert';

import 'package:anywork/src/features/conversation/timeline/state/chat_item_presentation.dart';
import 'package:anywork_client/models.dart';

const chatDemand = 20;

ChatItemPresentation chatPresentation(
  String id, {
  required String type,
  required Map<String, Object?> data,
  List<Map<String, Object?>> bodies = const [],
  int? sealedAt,
  String contract = 'anywork.event/3',
}) => ChatItemPresentation.decodePayloadJson(
  id,
  jsonEncode({
    'contract': contract,
    'type': type,
    'data': data,
    'meta': {'entityId': id},
    'text': ?_fixtureField(bodies, 'body'),
    'arguments': ?_fixtureField(bodies, 'tool.arguments'),
    'result': ?_fixtureField(bodies, 'tool.result'),
    'content': {
      for (final entry in bodies)
        if (!const {
          'body',
          'tool.arguments',
          'tool.result',
        }.contains(entry['key']))
          entry['key'] as String: entry['value'],
    },
    'sealedAt': ?sealedAt,
  }),
);

Object? _fixtureField(List<Map<String, Object?>> fields, String key) =>
    fields.where((entry) => entry['key'] == key).firstOrNull?['value'];

Map<String, Object?> inlineBody(String key, String text) => {
  'key': key,
  'value': text,
};

Map<String, Object?> resourceFields(ResourceContentRef ref) => {
  'resourceId': ref.resourceId,
  'bytes': ref.bytes,
  'mediaType': ref.mediaType,
};

ThreadWorkspace chatWorkspace(String threadId) {
  final thread = StudioThread(
    id: threadId,
    workspaceId: 'workspace',
    title: 'Thread',
    mode: ThreadModeId.auto,
    delegationMode: DelegationMode.profile,
    delegationPreference: DelegationPreference.balanced,
    updatedAt: DateTime.utc(2026),
    workspacePath: '/workspace',
  );
  return ThreadWorkspace(
    thread: thread,
    revision: 1,
    interactions: const [],
    runtime: const ThreadRuntimeView(
      modelId: 'model',
      contextTokens: 0,
      contextWindow: 1,
      totalTokens: 0,
      activeSkills: [],
      activeMcpServers: [],
      activeLspServers: [],
    ),
  );
}
