import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:flutter_chat_core/flutter_chat_core.dart';

import 'chat_item_presentation.dart';
import 'timeline_connection_pairing.dart';
import 'timeline_display_unit.dart';

const _feedItemKey = 'timelineFeedItem';
const _connectionIncidentKey = 'timelineConnectionIncident';

TimelineItem? timelineFeedItemOf(Message message) =>
    message.metadata?[_feedItemKey] as TimelineItem?;

/// 该行是否已折叠一条相邻的恢复事实；未折叠的连接行保持单条事实呈现。
TimelineConnectionIncident? timelineConnectionIncidentOf(Message message) =>
    message.metadata?[_connectionIncidentKey] as TimelineConnectionIncident?;

Message timelineFeedMessage(
  TimelineItem item, {
  DateTime? completedAt,
  TimelineExpansionIntent? expansion,
  TimelineConnectionIncident? incident,
}) {
  final presentation = switch (item) {
    TimelineUserMessage(
      :final channel,
      :final text,
      :final attachments,
      :final contentRef,
      :final occurredAtMs,
    ) =>
      _item(
        item.id,
        'text',
        occurredAtMs,
        author: switch (channel) {
          'parentAgent' => 'parentAgent',
          'user' => 'user',
          _ => 'unknown',
        },
        data: {'attachments': attachments},
        bodies: [
          if (contentRef != null)
            _resource(contentRef, key: 'body')
          else
            _text('body', text),
        ],
      ),
    TimelineAssistantText(
      :final text,
      :final contentRef,
      :final outcome,
      :final modelRecovery,
      :final modelRecoveryFailureRef,
      :final isFinalTurnDelivery,
      :final occurredAtMs,
    ) =>
      _item(
        item.id,
        'text',
        occurredAtMs,
        author: 'assistant',
        data: {
          'outcome': {'kind': outcome},
        },
        modelRecovery: modelRecovery,
        finalTurnDelivery: isFinalTurnDelivery,
        completedAt: completedAt,
        bodies: [
          if (contentRef != null)
            _resource(contentRef, key: 'body')
          else
            _text('body', text),
          if (modelRecoveryFailureRef != null)
            _resource(modelRecoveryFailureRef, key: 'modelRecoveryFailure'),
        ],
      ),
    final TimelineWorkGroup group => _workGroup(group, expansion),
    TimelineCompaction(:final summary, :final outcome, :final occurredAtMs) =>
      _item(
        item.id,
        'contextCompaction',
        occurredAtMs,
        data: {
          'summary': summary,
          'outcome': {'kind': outcome},
        },
      ),
    TimelinePlanResolution(
      :final decision,
      :final document,
      :final documentRef,
      :final feedback,
      :final feedbackRef,
      :final occurredAtMs,
    ) =>
      _item(
        item.id,
        'plan',
        occurredAtMs,
        data: {'decision': decision},
        bodies: [
          if (documentRef != null)
            _resource(documentRef, key: 'plan.document')
          else if (document != null)
            _text('plan.document', document),
          if (feedbackRef != null)
            _resource(feedbackRef, key: 'plan.feedback')
          else if (feedback != null)
            _text('plan.feedback', feedback),
        ],
      ),
    final TimelineConnectionNotice notice => _connection(
      notice,
      incident?.reconnected,
    ),
    TimelineTurnOutcome(
      :final outcome,
      :final message,
      :final messageRef,
      :final turnFailure,
      :final occurredAtMs,
    ) =>
      _item(
        item.id,
        'turn',
        occurredAtMs,
        data: {
          'outcome': {
            'kind': outcome,
            'data': {
              'message': message,
              if (turnFailure != null) 'failure': turnFailure.toJson(),
            },
          },
        },
        bodies: [if (messageRef != null) _resource(messageRef, key: 'message')],
      ),
    TimelineStandaloneTool(
      :final callId,
      :final toolName,
      :final state,
      :final payloadJson,
      :final presentationContract,
      :final occurredAtMs,
    ) =>
      _payload(
        item.id,
        payloadJson,
        occurredAtMs,
        contract: presentationContract,
        callId: callId,
        publicToolName: toolName,
        publicStatus: state,
      ),
    TimelineFallback(:final reason, :final rawPreview, :final occurredAtMs) =>
      _fallback(item.id, reason, rawPreview, occurredAtMs),
  };
  return Message.custom(
    id: item.id,
    authorId: presentation.authorId,
    createdAt: presentation.createdAt,
    metadata: {
      _feedItemKey: item,
      chatItemPresentationKey: presentation,
      timelineDisplayUnitKey: ?presentation.displayUnit,
      _connectionIncidentKey: ?incident,
    },
  );
}

/// 呈现一条连接边界；`reconnected` 非空时折叠同一次故障的相邻恢复事实。
ChatItemPresentation _connection(
  TimelineConnectionNotice disconnected,
  TimelineConnectionNotice? reconnected,
) {
  if (reconnected == null) {
    return _item(
      disconnected.id,
      'connection',
      disconnected.occurredAtMs,
      data: {
        'entityId': disconnected.entityId,
        'scope': disconnected.scope,
        'state': disconnected.state,
        'transport': disconnected.transport,
        'fallbackTransport': disconnected.fallbackTransport,
        'target': disconnected.target,
        'code': disconnected.code,
        'attempt': disconnected.attempt,
        'maxAttempts': disconnected.maxAttempts,
        'recoverable': disconnected.recoverable,
        'reasonKind': disconnected.reasonKind,
        'reason': disconnected.reason,
        'durationMs': disconnected.durationMs,
      },
      bodies: [
        if (disconnected.reasonRef != null)
          _resource(disconnected.reasonRef!, key: 'reason'),
      ],
    );
  }
  final reconnectedAt = reconnected.occurredAtMs;
  final disconnectedAt = disconnected.occurredAtMs;
  final reasonRef = disconnected.reasonRef ?? reconnected.reasonRef;
  return _item(
    disconnected.id,
    'connection',
    reconnectedAt ?? disconnectedAt,
    data: {
      'entityId': disconnected.entityId,
      'scope': disconnected.scope,
      'state': 'reconnected',
      'transport': disconnected.transport.isEmpty
          ? reconnected.transport
          : disconnected.transport,
      'fallbackTransport':
          reconnected.fallbackTransport ?? disconnected.fallbackTransport,
      'target': disconnected.target ?? reconnected.target,
      'code': disconnected.code ?? reconnected.code,
      'attempt': _max(reconnected.attempt, disconnected.attempt),
      'maxAttempts': _max(reconnected.maxAttempts, disconnected.maxAttempts),
      'recoverable': true,
      'reasonKind': disconnected.reasonKind ?? reconnected.reasonKind,
      'reason': disconnected.reason ?? reconnected.reason,
      'durationMs':
          reconnected.durationMs ??
          disconnected.durationMs ??
          _elapsed(disconnectedAt, reconnectedAt),
      'incidentResolved': true,
      'events': [
        {
          'state': 'disconnected',
          'scope': disconnected.scope,
          'transport': disconnected.transport,
          'target': disconnected.target,
          'code': disconnected.code,
          'attempt': disconnected.attempt,
          'maxAttempts': disconnected.maxAttempts,
          'recoverable': true,
          'reasonKind': disconnected.reasonKind,
          'reason': disconnected.reason,
          'timestampMs': disconnectedAt,
        },
        {
          'state': 'reconnected',
          'scope': reconnected.scope,
          'transport': reconnected.transport,
          'fallbackTransport': reconnected.fallbackTransport,
          'target': reconnected.target,
          'code': reconnected.code,
          'attempt': reconnected.attempt,
          'maxAttempts': reconnected.maxAttempts,
          'recoverable': true,
          'reasonKind': reconnected.reasonKind,
          'reason': reconnected.reason,
          'durationMs': reconnected.durationMs,
          'timestampMs': reconnectedAt,
        },
      ],
    },
    bodies: [if (reasonRef != null) _resource(reasonRef, key: 'reason')],
  );
}

int _max(int a, int b) => a > b ? a : b;

int? _elapsed(int? from, int? to) =>
    (from != null && to != null && to >= from) ? to - from : null;

ChatItemPresentation timelineFeedMember(WorkGroupMember member) =>
    switch (member) {
      WorkGroupReasoning(
        :final id,
        :final text,
        :final summary,
        :final contentRef,
        :final payloadJson,
        :final outcome,
        :final finishedAtMs,
        :final startedAtMs,
      ) =>
        _reasoning(
          id,
          text,
          summary,
          contentRef,
          payloadJson,
          outcome,
          startedAtMs,
          finishedAtMs,
        ),
      WorkGroupToolCall(
        :final id,
        :final callId,
        :final toolName,
        :final status,
        :final turnId,
        :final waitJson,
        :final payloadJson,
        :final presentationContract,
        :final arguments,
        :final resultPreview,
        :final finishedAtMs,
        :final startedAtMs,
      ) =>
        _payload(
          id,
          payloadJson,
          finishedAtMs ?? startedAtMs,
          contract: presentationContract,
          callId: callId,
          publicToolName: toolName,
          publicStatus: status,
          turnId: turnId,
          waitJson: waitJson,
          previews: {
            'tool.arguments': ?arguments,
            'tool.result': ?resultPreview,
          },
        ),
      WorkGroupAgent(
        :final id,
        :final payloadJson,
        :final finishedAtMs,
        :final startedAtMs,
      ) =>
        _payload(id, payloadJson, finishedAtMs ?? startedAtMs),
      WorkGroupFileChange(:final id, :final payloadJson, :final occurredAtMs) =>
        _payload(id, payloadJson, occurredAtMs),
      WorkGroupSkill(:final id, :final payloadJson, :final occurredAtMs) =>
        _payload(id, payloadJson, occurredAtMs),
      WorkGroupFallback(:final id, :final reason, :final occurredAtMs) =>
        _fallback(id, reason, null, occurredAtMs),
    };

ChatItemPresentation _workGroup(
  TimelineWorkGroup group,
  TimelineExpansionIntent? expansion,
) {
  final unit = TimelineDisplayUnit(
    expansion: expansion,
    block: DisplayBlock(
      id: group.id,
      blockOrder: group.firstSeq,
      body: WorkDisplayBlock(
        feedGroup: group,
        timing: WorkTiming(
          startedAtMillis: group.firstEventAtMs,
          finishedAtMillis: group.lastEventAtMs,
        ),
      ),
    ),
  );
  return ChatItemPresentation(
    id: group.id,
    compatibility: ChatItemCompatibility.current,
    type: 'displayUnit',
    data: const {},
    bodies: const [],
    displayUnit: unit,
    authorId: 'assistant',
  );
}

ChatItemPresentation _payload(
  String id,
  String raw,
  int? time, {
  String? contract,
  String? callId,
  String? turnId,
  String? waitJson,
  String? publicStatus,
  String? publicToolName,
  Map<String, String> previews = const {},
}) {
  final decoded = ChatItemPresentation.decodePayloadJson(id, raw);
  if (decoded.compatibility != ChatItemCompatibility.current) return decoded;
  final Map<String, Object?> data;
  try {
    data = waitJson == null
        ? decoded.data
        : Map.unmodifiable({...decoded.data, 'wait': jsonDecode(waitJson)});
  } on FormatException catch (error) {
    return _fallback(id, error.message, raw, time);
  }
  final bodies = {for (final body in decoded.bodies) body.key: body};
  for (final entry in previews.entries) {
    bodies.putIfAbsent(entry.key, () => _text(entry.key, entry.value));
  }
  return ChatItemPresentation(
    id: id,
    compatibility: decoded.compatibility,
    type: decoded.type,
    data: data,
    bodies: List.unmodifiable(bodies.values),
    raw: raw,
    authorId: decoded.authorId,
    createdAt: _date(time) ?? decoded.createdAt,
    presentationContract: contract ?? decoded.presentationContract,
    toolCallId: callId ?? decoded.toolCallId,
    payload: decoded.payload,
    publicToolName: publicToolName ?? decoded.publicToolName,
    publicStatus: publicStatus ?? decoded.publicStatus,
    turnId: turnId,
  );
}

ChatItemPresentation _fallback(
  String id,
  String reason,
  String? raw,
  int? time,
) => ChatItemPresentation(
  id: id,
  compatibility: ChatItemCompatibility.malformed,
  type: 'raw',
  data: const {},
  bodies: const [],
  diagnostic: reason,
  raw: raw,
  createdAt: _date(time),
);

ChatItemPresentation _item(
  String id,
  String type,
  int? time, {
  String author = 'assistant',
  Map<String, Object?> data = const {},
  List<ChatBodyPresentation> bodies = const [],
  DateTime? completedAt,
  bool finalTurnDelivery = false,
  StudioModelRecoveryNotice? modelRecovery,
}) => ChatItemPresentation(
  id: id,
  compatibility: ChatItemCompatibility.current,
  type: type,
  authorId: author,
  data: Map.unmodifiable(data),
  bodies: List.unmodifiable(bodies),
  createdAt: _date(time),
  completedAt: completedAt,
  finalTurnDelivery: finalTurnDelivery,
  recoveryNotice: modelRecovery,
);

DateTime? _date(int? ms) => ms != null && ms.abs() <= 8640000000000000
    ? DateTime.fromMillisecondsSinceEpoch(ms, isUtc: true)
    : null;

ChatBodyPresentation _text(String key, String text) =>
    ChatBodyPresentation(key, text: text);

ChatBodyPresentation _resource(ResourceContentRef ref, {required String key}) =>
    ChatBodyPresentation(key, resource: ref);

ChatItemPresentation _reasoning(
  String id,
  String text,
  String summary,
  ResourceContentRef? resource,
  String payload,
  String outcome,
  int? started,
  int? finished,
) {
  final decoded = ChatItemPresentation.decodePayloadJson(id, payload);
  final fields = {for (final body in decoded.bodies) body.key: body};
  if (fields.keys.every((key) => !key.startsWith('part.summaryText.')) &&
      summary.isNotEmpty) {
    fields['part.summaryText.0'] = _text('part.summaryText.0', summary);
  }
  if (!fields.containsKey('body') &&
      fields.keys.every((key) => !key.startsWith('part.reasoningText.'))) {
    fields['body'] = resource == null
        ? _text('body', text)
        : _resource(resource, key: 'body');
  }
  return _item(
    id,
    'thinking',
    finished ?? started,
    data: {
      ...decoded.data,
      'outcome': {'kind': outcome},
      'startedAt': started == null ? null : started ~/ 1000,
      'finishedAt': finished == null ? null : finished ~/ 1000,
    },
    bodies: fields.values.toList(),
  );
}
