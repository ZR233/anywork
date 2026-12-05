import 'dart:convert';

import 'package:anywork_client/models.dart';

import 'chat_item_presentation.dart';
import '../tools/support/tool_status_labels.dart';
import '../tools/tool_item_registry.dart';
import 'tool_data_artifact.dart';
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
        filename: chatOptionalString(item['filename'], 'attachment.filename'),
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

sealed class ToolCardReading {
  const ToolCardReading();
}

final class DecodedToolCard extends ToolCardReading {
  const DecodedToolCard(this.value);
  final TimelineToolPresentation value;
}

final class UnavailableToolCard extends ToolCardReading {
  const UnavailableToolCard(
    this.reason, {
    this.kind = ToolCardUnavailableKind.malformed,
    this.detail,
  });
  final String reason;
  final ToolCardUnavailableKind kind;
  final String? detail;
}

enum ToolCardUnavailableKind { malformed, deferred }

ToolCardReading readToolCard(
  ChatItemPresentation item, {
  String? arguments,
  ToolExecutionMetadata? execution,
}) {
  if (item.eventContent is ReferencedEventContent) {
    return const UnavailableToolCard(
      '业务内容尚未读取',
      kind: ToolCardUnavailableKind.deferred,
    );
  }
  final adapter = timelineToolItemRegistry.resolveForChatItem(item);
  if (item.eventContent case InlineEventContent(:final value)
      when item.publicToolName != null &&
          (value is! Map<String, Object?> ||
              (item.presentationContract != null &&
                  timelineToolItemRegistry.lookupExact(
                        item.presentationContract,
                      ) ==
                      null &&
                  !value.containsKey('invocation')))) {
    return DecodedToolCard(
      TimelineToolPresentation(
        id: item.id,
        toolCallId: item.toolCallId ?? item.id,
        name: item.publicToolName!,
        presentationContract: adapter.id,
        statusString: item.publicStatus ?? 'unknown',
        arguments: arguments ?? item.inlineText('tool.arguments') ?? '',
        output: item.inlineText('tool.result') ?? '',
        execution: execution,
      ),
    );
  }
  try {
    final invocation = chatObject(item.data['invocation'], 'invocation');
    final state = chatObject(item.data['state'], 'state');
    final status = chatString(state['kind'], 'state.kind');
    if (!isTimelineToolActive(status) &&
        !const {
          'backgroundStarted',
          'backgrounded',
          'interrupted',
          'succeeded',
          'failed',
          'denied',
          'cancelled',
        }.contains(status)) {
      throw FormatException('未知工具状态: $status');
    }
    execution ??= switch (item.data['execution']) {
      final Map<String, Object?> value
          when value['domain'] is String &&
              (value['domain'] as String).trim().isNotEmpty =>
        ToolExecutionMetadata(
          domain: value['domain'] as String,
          requestedDomain: chatOptionalString(
            value['requestedDomain'],
            'execution.requestedDomain',
          ),
          targetLabel: chatOptionalString(
            value['targetLabel'],
            'execution.targetLabel',
          ),
          transport: chatOptionalString(
            value['transport'],
            'execution.transport',
          ),
          cwd: chatOptionalString(value['cwd'], 'execution.cwd'),
        ),
      _ => null,
    };
    final argumentsBody = item.body('tool.arguments');
    final argumentsReference =
        arguments == null && argumentsBody?.hasInline == false
        ? argumentsBody?.feedReference
        : null;
    if (argumentsReference != null && execution == null) {
      return const UnavailableToolCard(
        '参数按需读取，尚未取得完整业务内容',
        kind: ToolCardUnavailableKind.deferred,
      );
    }
    arguments ??= item.inlineText('tool.arguments') ?? '';
    if (arguments.isNotEmpty &&
        adapter.bodyPolicy.requiresJsonObjectArguments) {
      chatObject(jsonDecode(arguments), '工具参数');
    }
    final output = state['output'] == null
        ? null
        : chatObject(state['output'], 'state.output');
    final failure = state['failure'] == null
        ? null
        : chatObject(state['failure'], 'state.failure');
    final ended = switch (status) {
      'succeeded' => state['completedAt'],
      'failed' => state['failedAt'],
      'denied' => state['deniedAt'],
      'cancelled' => state['cancelledAt'],
      'interrupted' => state['interruptedAt'],
      _ => null,
    };
    final artifacts = item.inlineText('tool.output-artifacts');
    final artifactBody = item.body('tool.output-artifacts');
    final toolData = ToolDataArtifact.parseArtifacts(
      artifacts == null ? const [] : [artifacts],
      deferred: artifactBody?.hasReference ?? false,
    );
    final dataExitCode = switch (toolData) {
      ToolDataArtifactPresent(value: final Map value) =>
        value['exitCode'] is int ? value['exitCode'] as int : null,
      _ => null,
    };
    final stateExitCode = output?['exitCode'] is int
        ? output!['exitCode'] as int
        : null;
    return DecodedToolCard(
      TimelineToolPresentation(
        id: item.id,
        toolCallId:
            item.toolCallId ??
            chatString(invocation['toolCallId'], 'invocation.toolCallId'),
        name: chatString(invocation['name'], 'invocation.name'),
        presentationContract: adapter.id,
        statusString: status,
        arguments: arguments,
        output: item.inlineText('tool.result') ?? '',
        // No start timestamp is present in the canonical invocation. Keep unknown.
        completedAt: chatTimestamp(ended),
        error: failure == null
            ? chatOptionalString(state['reason'], 'state.reason')
            : chatOptionalString(failure['message'], 'state.failure.message'),
        taskId: chatOptionalString(invocation['taskId'], 'invocation.taskId'),
        execution: execution,
        argumentsReference: argumentsReference,
        workingDirectory: chatOptionalString(
          invocation['workingDirectory'],
          'invocation.workingDirectory',
        ),
        exitCode: stateExitCode ?? dataExitCode,
        timedOut: failure?['kind'] == 'timedOut',
        attachments: chatAttachments(output?['attachments']),
        outputArtifacts: artifacts == null ? const [] : [artifacts],
        toolData: toolData,
        outputArtifactIdentity: artifactBody?.feedReference,
        forwardedCallIds: switch (output?['forwardedCallIds']) {
          final List ids
              when ids.isNotEmpty &&
                  ids.every((id) => id is String && id.isNotEmpty) =>
            List<String>.unmodifiable(ids.cast<String>()),
          _ => const [],
        },
        // Saved wait facts are decoded independently of the current registry.
        // Retiring an executable tool must not change the original history.
        wait: item.data['wait'] != null
            ? readThreadWaitPresentation(item.data['wait'])
            : null,
      ),
    );
  } on FormatException catch (error) {
    return UnavailableToolCard(
      '当前工具内容无法解析：${error.message}',
      kind: ToolCardUnavailableKind.malformed,
      detail: error.message,
    );
  } on TypeError catch (error) {
    return UnavailableToolCard(
      '当前工具内容无法解析：$error',
      kind: ToolCardUnavailableKind.malformed,
      detail: '$error',
    );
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
