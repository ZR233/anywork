import 'dart:convert';

import 'package:anywork_client/models.dart';

import 'chat_item_presentation.dart';
import '../tools/tool_item_registry.dart';
import 'tool_data_value.dart';
import 'tool_presentation.dart';

Map<String, Object?> chatObject(Object? value, String field) {
  if (value is Map<String, Object?>) return value;
  throw FormatException('$field 必须是对象');
}

String chatString(Object? value, String field) {
  if (value is String) return value;
  throw FormatException('$field 必须是字符串');
}

String? chatOptionalString(Object? value, String field) =>
    value == null ? null : chatString(value, field);
int chatInteger(Object? value, String field) {
  if (value is int) return value;
  throw FormatException('$field 必须是整数');
}

DateTime? chatTimestamp(Object? value) {
  if (value == null) return null;
  final seconds = chatInteger(value, '时间');
  if (seconds < -8640000000000 || seconds > 8640000000000) {
    throw const FormatException('时间超出可表示范围');
  }
  return DateTime.fromMillisecondsSinceEpoch(seconds * 1000, isUtc: true);
}

T chatEnum<T extends Enum>(Iterable<T> values, Object? value, String field) {
  final name = chatString(value, field);
  final matched = values.where((v) => v.name == name).firstOrNull;
  if (matched != null) return matched;
  throw FormatException('未知 $field: $name');
}

List<ThreadAttachmentView> chatAttachments(Object? value) {
  if (value == null) return const [];
  if (value is! List) throw const FormatException('attachments 必须是数组');
  return List.unmodifiable(
    value.map((entry) {
      final item = chatObject(entry, 'attachment');
      final storage = item['storage'];
      return ThreadAttachmentView(
        id: chatString(item['id'], 'attachment.id'),
        modality: chatEnum(
          AttachmentModalityView.values,
          item['modality'],
          'attachment.modality',
        ),
        mediaType: chatString(item['mediaType'], 'attachment.mediaType'),
        byteSize: item['byteSize'] == null
            ? null
            : chatInteger(item['byteSize'], 'attachment.byteSize'),
        storage: switch (storage) {
          {'kind': 'location', 'domain': final String domain} =>
            LocationAttachmentStorage(
              AttachmentDomain.values.byName(domain),
              hasPreview: storage['hasPreview'] as bool? ?? false,
            ),
          null || {'kind': 'snapshot'} => const SnapshotAttachmentStorage(),
          _ => throw const FormatException('Unknown attachment storage'),
        },
        filename: chatText(item['filename']),
        width: item['width'] == null
            ? null
            : chatInteger(item['width'], 'attachment.width'),
        height: item['height'] == null
            ? null
            : chatInteger(item['height'], 'attachment.height'),
      );
    }),
  );
}

ResourceContentRef? chatResourceRef(Object? value) => switch (value) {
  final Map<String, Object?> map when map.length == 3 => switch (map) {
    {
      'resourceId': final String id,
      'bytes': final int bytes,
      'mediaType': final String mediaType,
    }
        when id.isNotEmpty && bytes >= 0 =>
      ResourceContentRef(resourceId: id, bytes: bytes, mediaType: mediaType),
    _ => null,
  },
  _ => null,
};

typedef ChatResourceLeaf = ({String path, ResourceContentRef resource});

ChatResourceLeaf? _resourceLeaf(String path, Object? value) {
  final resource = chatResourceRef(value);
  return resource == null || resource.bytes == 0
      ? null
      : (path: path, resource: resource);
}

/// Mirrors the history reader's product-owned paths. Shape alone does not make
/// a reference; in particular neither receiptRef nor any toolData is visited.
Iterable<ChatResourceLeaf> chatResourceLeaves(Object? value) sync* {
  if (value is! Map<String, Object?>) return;
  for (final key in const [
    'text',
    'arguments',
    'result',
    'resource',
    'command',
    'error',
    'stdoutRef',
    'stderrRef',
    'patchRef',
    'codeRef',
    'outputRef',
    'contentRef',
    'toolDataRef',
    'caption',
    'modelRecoveryFailureRef',
  ]) {
    if (_resourceLeaf('/$key', value[key]) case final leaf?) yield leaf;
  }
  if (value['content'] case final Map<String, Object?> content) {
    for (final entry in content.entries) {
      final key = entry.key.replaceAll('~', '~0').replaceAll('/', '~1');
      if (_resourceLeaf('/content/$key', entry.value) case final leaf?) {
        yield leaf;
      }
    }
  }
  if (value['meta'] case {
    'wait': {'kind': 'deferred', 'presentation': final presentation},
  }) {
    if (_resourceLeaf('/meta/wait/presentation', presentation)
        case final leaf?) {
      yield leaf;
    }
  }
  if (value case {
    'meta': {'entityKind': 'fileChange'},
    'data': final Map data,
  }) {
    for (final key in const ['path', 'summary']) {
      if (_resourceLeaf('/data/$key', data[key]) case final leaf?) yield leaf;
    }
  }
  if (value['outputArtifacts'] case final List parts) {
    for (final (index, part) in parts.indexed) {
      final path = '/outputArtifacts/$index';
      if (_resourceLeaf(path, part) case final leaf?) yield leaf;
      if (part case {'payload': {'content': final content}}) {
        if (_resourceLeaf('$path/payload/content', content) case final leaf?) {
          yield leaf;
        }
      }
      if (part case {'fileDisplay': final Map receipt}) {
        yield* chatFileDisplayResources(receipt, '$path/fileDisplay');
      }
    }
  }
  yield* _chatFileResources(value['files'], '/files');
}

Iterable<ChatResourceLeaf> chatFileDisplayResources(
  Map receipt, [
  String path = '',
]) sync* {
  if (_resourceLeaf('$path/caption', receipt['caption']) case final leaf?) {
    yield leaf;
  }
  yield* _chatFileResources(receipt['files'], '$path/files');
}

Iterable<ChatResourceLeaf> _chatFileResources(
  Object? value,
  String path,
) sync* {
  if (value is! List) return;
  for (final (index, file) in value.indexed) {
    if (file is! Map) continue;
    for (final key in const [
      'resource',
      'path',
      'from',
      'filename',
      'message',
      'url',
    ]) {
      if (_resourceLeaf('$path/$index/$key', file[key]) case final leaf?) {
        yield leaf;
      }
    }
    if (file['origin'] case {'path': final origin}) {
      if (_resourceLeaf('$path/$index/origin/path', origin) case final leaf?) {
        yield leaf;
      }
    }
  }
}

String? chatText(Object? value) => value is String ? value : null;

sealed class ToolCardReading {
  const ToolCardReading();
}

final class DecodedToolCard extends ToolCardReading {
  const DecodedToolCard(this.value);
  final TimelineToolPresentation value;
}

final class UnavailableToolCard extends ToolCardReading {
  const UnavailableToolCard(this.reason);
  final String reason;
}

ToolCardReading readToolCard(
  ChatItemPresentation item, {
  ToolExecutionMetadata? execution,
}) {
  final adapter = timelineToolItemRegistry.resolveForChatItem(item);
  final payload = item.payload;
  final invocation = item.data['invocation'];
  final inv = invocation is Map<String, Object?>
      ? invocation
      : const <String, Object?>{};
  final state = item.data['state'];
  final status =
      (adapter.id == 'builtin.run_code@3'
          ? chatText(payload['status'])
          : null) ??
      item.publicStatus ??
      (state is Map ? chatText(state['kind']) : null);
  final name = chatText(inv['name']) ?? item.publicToolName;
  if (status == null || name == null) {
    return const UnavailableToolCard('缺少工具名称或状态');
  }
  try {
    final arguments = item.fieldText('tool.arguments') ?? '';
    if (arguments.isNotEmpty &&
        adapter.bodyPolicy.requiresJsonObjectArguments) {
      chatObject(jsonDecode(arguments), '工具参数');
    }
    final facts = state is Map ? state : const {};
    final output = facts['output'];
    final result = output is Map ? output : const {};
    final failure = facts['failure'];
    final ended = switch (status) {
      'succeeded' => facts['completedAt'],
      'failed' => facts['failedAt'],
      'denied' => facts['deniedAt'],
      'cancelled' => facts['cancelledAt'],
      'interrupted' => facts['interruptedAt'],
      _ => null,
    };
    final savedExecution = item.data['execution'];
    final exec = savedExecution is Map ? savedExecution : const {};
    final domain = chatText(payload['domain']) ?? chatText(exec['domain']);
    if (domain != null && domain.isNotEmpty) {
      execution = ToolExecutionMetadata(
        domain: domain,
        requestedDomain:
            chatText(exec['requestedDomain']) ?? execution?.requestedDomain,
        targetLabel: chatText(exec['targetLabel']) ?? execution?.targetLabel,
        transport: chatText(exec['transport']) ?? execution?.transport,
        cwd:
            chatText(payload['cwd']) ?? chatText(exec['cwd']) ?? execution?.cwd,
      );
    }
    ThreadWaitPresentationView? wait;
    if (item.data['wait'] case final Map<String, Object?> waitData) {
      // A spilled leaf can make typed decoding impossible. Its source remains
      // available in the resource list instead of invalidating the tool card.
      final targets = switch (waitData['intent']) {
        {'data': {'targets': final List targets}} => targets,
        _ => const [],
      };
      if (!targets.any(
        (target) => target is Map && chatResourceRef(target['summary']) != null,
      )) {
        wait = readThreadWaitPresentation(waitData);
      }
    }
    return DecodedToolCard(
      TimelineToolPresentation(
        id: item.id,
        toolCallId: item.toolCallId ?? chatText(inv['toolCallId']) ?? item.id,
        name: name,
        presentationContract: item.presentationContract ?? adapter.id,
        statusString: status,
        arguments: arguments,
        output: item.fieldText('tool.result') ?? '',
        completedAt: chatTimestamp(ended),
        error:
            chatText(payload['error']) ??
            (failure is Map
                ? chatText(failure['message'])
                : chatText(facts['reason'])),
        taskId: chatText(inv['taskId']),
        execution: execution,
        workingDirectory:
            chatText(payload['cwd']) ?? chatText(inv['workingDirectory']),
        exitCode: switch (payload['exitCode'] ?? result['exitCode']) {
          final int code => code,
          _ => null,
        },
        timedOut:
            payload['timedOut'] == true ||
            (failure is Map && failure['kind'] == 'timedOut'),
        attachments: chatAttachments(result['attachments']),
        payload: payload,
        toolData: payload.containsKey('toolData')
            ? ToolDataArtifactPresent(payload['toolData'])
            : const ToolDataArtifactAbsent(),
        forwardedCallIds: verifiedForwardedCallIds(result['forwardedCallIds']),
        wait: wait,
      ),
    );
  } on FormatException catch (error) {
    return UnavailableToolCard(error.message);
  } on TypeError catch (error) {
    return UnavailableToolCard(error.toString());
  }
}

ThreadWaitPresentationView readThreadWaitPresentation(Object? value) {
  final wait = chatObject(value, 'wait');
  final intent = chatObject(wait['intent'], 'wait.intent');
  final data = chatObject(intent['data'], 'wait.intent.data');
  final messagesReady = wait['messagesReady'];
  if (messagesReady != null && messagesReady is! bool) {
    throw const FormatException('wait.messagesReady 必须是布尔值');
  }
  return ThreadWaitPresentationView(
    state: chatEnum(ThreadWaitStateView.values, wait['state'], 'wait.state'),
    messagesReady: messagesReady as bool?,
    taskRule: wait['taskRule'] == null
        ? null
        : chatEnum(
            ThreadWaitTaskRuleView.values,
            wait['taskRule'],
            'wait.taskRule',
          ),
    intent: switch ((intent['kind'], data['targets'])) {
      ('timer', _) => ThreadWaitTimerIntentView(
        durationMs: chatInteger(data['durationMs'], 'durationMs'),
      ),
      ('events', final List<Object?> targets) => ThreadWaitEventsIntentView(
        timeoutMs: chatInteger(data['timeoutMs'], 'timeoutMs'),
        targets: [
          for (final entry in targets)
            _waitTarget(chatObject(entry, 'wait.target')),
        ],
      ),
      _ => throw const FormatException('未知 wait.intent'),
    },
  );
}

ThreadWaitTargetView _waitTarget(Map<String, Object?> value) =>
    ThreadWaitTargetView(
      taskId: chatString(value['taskId'], 'taskId'),
      toolName: chatOptionalString(value['toolName'], 'toolName'),
      summary: chatOptionalString(value['summary'], 'summary'),
      summaryTruncated: value['summaryTruncated'] as bool? ?? false,
      status: value['status'] == null
          ? null
          : chatEnum(
              ThreadWaitTargetStatusView.values,
              value['status'],
              'target.status',
            ),
    );

/// A partial relation is not evidence that the entire Program was forwarded.
List<String> verifiedForwardedCallIds(Object? relation) {
  if (relation is! List || relation.isEmpty || relation.length > 64) {
    return const [];
  }
  final ids = <String>{};
  for (final id in relation) {
    if (id is! String || id.trim().isEmpty || !ids.add(id)) return const [];
  }
  return List.unmodifiable(ids);
}
