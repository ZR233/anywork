import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:flutter_chat_core/flutter_chat_core.dart';

import 'chat_item_presentation.dart';
import 'timeline_display_unit.dart';

const _feedItemKey = 'timelineFeedItem';

TimelineItem? timelineFeedItemOf(Message message) =>
    message.metadata?[_feedItemKey] as TimelineItem?;

Message timelineFeedMessage(
  TimelineItem item, {
  TimelineExpansionIntent? expansion,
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
    TimelineConnectionNotice(
      :final entityId,
      :final scope,
      :final state,
      :final transport,
      :final fallbackTransport,
      :final target,
      :final code,
      :final attempt,
      :final maxAttempts,
      :final recoverable,
      :final reasonKind,
      :final reason,
      :final reasonRef,
      :final durationMs,
      :final incidentResolved,
      :final disconnectedAtMs,
      :final disconnectAttempt,
      :final reconnectedAtMs,
      :final occurredAtMs,
    ) =>
      _item(
        item.id,
        'connection',
        occurredAtMs,
        data: {
          'entityId': entityId,
          'scope': scope,
          'state': state,
          'transport': transport,
          'fallbackTransport': fallbackTransport,
          'target': target,
          'code': code,
          'attempt': attempt,
          'maxAttempts': maxAttempts,
          'recoverable': recoverable,
          'reasonKind': reasonKind,
          'reason': reason,
          'durationMs': durationMs,
          'incidentResolved': incidentResolved,
          if (incidentResolved)
            'events': [
              {
                'state': 'disconnected',
                'scope': scope,
                'transport': transport,
                'target': target,
                'code': code,
                'attempt': disconnectAttempt ?? attempt,
                'maxAttempts': maxAttempts,
                'recoverable': true,
                'reasonKind': reasonKind,
                'reason': reason,
                'timestampMs': disconnectedAtMs,
              },
              {
                'state': 'reconnected',
                'scope': scope,
                'transport': transport,
                'fallbackTransport': fallbackTransport,
                'target': target,
                'attempt': attempt,
                'maxAttempts': maxAttempts,
                'recoverable': true,
                'durationMs': durationMs,
                'timestampMs': reconnectedAtMs ?? occurredAtMs,
              },
            ],
        },
        bodies: [if (reasonRef != null) _resource(reasonRef, key: 'reason')],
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
    },
  );
}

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
  final active = group.status == WorkGroupStatus.active;
  final unit = TimelineDisplayUnit(
    expansion: expansion,
    block: DisplayBlock(
      id: group.id,
      blockOrder: group.firstSeq,
      body: WorkDisplayBlock(
        feedGroup: group,
        timing: WorkTiming(
          startedAtMillis: group.startedAtMs,
          finishedAtMillis: group.finishedAtMs,
        ),
        executionPresent: active,
        memberCount: group.memberCount,
        unfinishedCount: active ? 1 : 0,
        groupClosed: !active,
        summary: group.summary,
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
