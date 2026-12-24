import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:flutter_chat_core/flutter_chat_core.dart';

import 'chat_payload_reading.dart';
import 'timeline_display_unit.dart';
import '../tools/tool_item_registry.dart';

const chatItemPresentationKey = 'chatItemPresentation';

ChatItemPresentation? chatItemPresentationOf(Message message) =>
    message.metadata?[chatItemPresentationKey] as ChatItemPresentation?;

enum ChatItemCompatibility { current, unknown, malformed }

/// The immutable render value carried by one Flyer message.
final class ChatItemPresentation {
  ChatItemPresentation({
    required this.id,
    required this.compatibility,
    required this.type,
    required this.data,
    required this.bodies,
    this.raw,
    this.createdAt,
    this.completedAt,
    this.authorId = 'unknown',
    this.presentationContract,
    this.diagnostic,
    this.displayUnit,
    this.finalTurnDelivery = false,
    this.recoveryNotice,
    this.toolCallId,
    this.turnId,
    this.payload = const {},
    this.publicToolName,
    this.publicStatus,
  });

  final String id;
  final ChatItemCompatibility compatibility;
  final String type;
  final Map<String, Object?> data;
  final List<ChatBodyPresentation> bodies;
  final String? raw;
  final DateTime? createdAt;
  final DateTime? completedAt;
  final String authorId;
  final String? presentationContract;
  final String? diagnostic;
  final TimelineDisplayUnit? displayUnit;
  final bool finalTurnDelivery;
  final StudioModelRecoveryNotice? recoveryNotice;
  final String? toolCallId;
  final String? turnId;
  final Map<String, Object?> payload;
  final String? publicToolName;
  final String? publicStatus;

  bool get showsTextCopy =>
      authorId == 'user' ||
      authorId == 'parentAgent' ||
      (finalTurnDelivery && completedAt != null);

  bool get isKnownEmptyText =>
      !finalTurnDelivery &&
      type == 'text' &&
      compatibility == ChatItemCompatibility.current &&
      modelRecovery == null &&
      bodies.every((body) => body.byteLength == 0) &&
      switch (data['attachments']) {
        null || [] => true,
        _ => false,
      };
  late final ToolCardReading toolCard = readToolCard(this);
  late final StudioModelRecoveryNotice? modelRecovery =
      recoveryNotice ??
      (compatibility == ChatItemCompatibility.current && type == 'text'
          ? StudioModelRecoveryNotice.fromJson(data['modelRecovery'])
          : null);

  bool get presentsFiles => timelineToolItemRegistry
      .resolveForChatItem(this)
      .presentsStandaloneMedia(this);
  ChatBodyPresentation? body(String key) =>
      bodies.where((body) => body.key == key).firstOrNull;
  String? fieldText(String key) => body(key)?.text;

  Object? get _attachmentData {
    if (type == 'text') return data['attachments'];
    return switch (type == 'tool' ? data['state'] : null) {
      {'output': final Map output} => output['attachments'],
      _ => null,
    };
  }

  late final List<ThreadAttachmentView> attachments = chatAttachments(
    _attachmentData,
  );

  late final Map<String, ResourceContentRef> attachmentResources = {
    if (_attachmentData case final List entries)
      for (final entry in entries)
        if (entry case {
          'id': final String id,
          'resourceRef': final Object value,
        })
          id: ?chatResourceRef(value),
  };

  static ChatItemPresentation decodePayloadJson(
    String id,
    String raw, {
    String? payloadSchema,
  }) {
    if (payloadSchema != null && payloadSchema != 'anywork.event/3') {
      return _unknown(id, raw, payloadSchema);
    }
    try {
      final json = jsonDecode(raw);
      if (json is! Map<String, dynamic>) {
        throw const FormatException('Payload envelope must be an object');
      }
      final contract = json['contract'];
      final type = json['type'];
      final rawData = json['data'];
      final rawMeta = json['meta'];
      if (contract != 'anywork.event/3') return _unknown(id, raw, contract);
      final meta = chatObject(rawMeta, 'meta');
      if (!json.containsKey('data')) {
        throw const FormatException('Payload data is required');
      }
      final data = rawData is Map<String, Object?>
          ? rawData
          : const <String, Object?>{};
      final head = json['head'];
      final tool = meta['tool'];
      if (type is! String) {
        throw const FormatException('Payload type is invalid');
      }
      final content = switch (json['content']) {
        final Map<String, Object?> map => map,
        _ => const <String, Object?>{},
      };
      final fields = <String, Object?>{
        ...content,
        'body': ?json['text'],
        'tool.arguments': ?json['arguments'],
        'tool.result': ?json['result'],
      };
      final bodies = [
        for (final entry in fields.entries)
          ?ChatBodyPresentation.fromValue(entry.key, entry.value),
      ];
      final invocation = data['invocation'];
      final marker =
          (invocation is Map<String, dynamic>
              ? invocation['presentationContract']
              : null) ??
          meta['presentationContract'];
      if (marker != null && marker is! String) {
        throw const FormatException('Invalid presentation contract');
      }
      final metaMillis =
          meta['finishedAt'] ?? meta['startedAt'] ?? json['capturedAt'];
      final sealedAt = json['sealedAt'];
      DateTime? createdAt;
      if (metaMillis is int &&
          metaMillis >= -8640000000000000 &&
          metaMillis <= 8640000000000000) {
        createdAt = DateTime.fromMillisecondsSinceEpoch(
          metaMillis,
          isUtc: true,
        );
      } else if (sealedAt is int &&
          sealedAt >= -8640000000000 &&
          sealedAt <= 8640000000000) {
        createdAt = DateTime.fromMillisecondsSinceEpoch(
          sealedAt * 1000,
          isUtc: true,
        );
      }
      // Author comes only from explicit producer facts, never a fallback to
      // assistant, tool name, item id, or this machine's clock.
      final channel = data['channel'] ?? meta['textChannel'];
      final author = type == 'text'
          ? switch (channel) {
              'user' => 'user',
              'parentAgent' => 'parentAgent',
              'commentary' || 'final' || 'finalAnswer' => 'assistant',
              _ => 'unknown',
            }
          : 'unknown';
      return ChatItemPresentation(
        id: id,
        compatibility: ChatItemCompatibility.current,
        type: type,
        data: Map.unmodifiable(data),
        bodies: List.unmodifiable(bodies),
        raw: raw,
        createdAt: createdAt,
        authorId: author,
        presentationContract: marker as String?,
        payload: Map.unmodifiable(json),
        toolCallId: tool is Map ? tool['callId'] as String? : null,
        publicToolName: tool is Map ? tool['name'] as String? : null,
        publicStatus: head is Map ? head['status'] as String? : null,
      );
    } on FormatException catch (error) {
      return _malformed(id, raw, error.message);
    } on TypeError catch (error) {
      return _malformed(id, raw, error.toString());
    }
  }

  ChatItemPresentation withData(Map<String, Object?> value) =>
      ChatItemPresentation(
        id: id,
        compatibility: compatibility,
        type: type,
        data: Map.unmodifiable(value),
        payload: payload,
        publicToolName: publicToolName,
        publicStatus: publicStatus,
        bodies: bodies,
        raw: raw,
        createdAt: createdAt,
        completedAt: completedAt,
        authorId: authorId,
        presentationContract: presentationContract,
        diagnostic: diagnostic,
        displayUnit: displayUnit,
        finalTurnDelivery: finalTurnDelivery,
        recoveryNotice: recoveryNotice,
        toolCallId: toolCallId,
        turnId: turnId,
      );

  static ChatItemPresentation _unknown(
    String id,
    String raw,
    Object? contract,
  ) => ChatItemPresentation(
    id: id,
    compatibility: ChatItemCompatibility.unknown,
    type: 'unknown',
    data: const {},
    bodies: const [],
    raw: raw,
    diagnostic: '不支持的载荷协议: $contract',
  );

  static ChatItemPresentation _malformed(
    String id,
    String? raw,
    String diagnostic,
  ) => ChatItemPresentation(
    id: id,
    compatibility: ChatItemCompatibility.malformed,
    type: 'malformed',
    data: const {},
    bodies: const [],
    raw: raw,
    diagnostic: diagnostic,
  );
}

/// A named field on screen, independent of the way the event stores it.
final class ChatBodyPresentation {
  const ChatBodyPresentation(this.key, {this.text, this.resource});

  static ChatBodyPresentation? fromValue(String key, Object? value) {
    if (value is String) return ChatBodyPresentation(key, text: value);
    final resource = chatResourceRef(value);
    return resource == null
        ? null
        : ChatBodyPresentation(key, resource: resource);
  }

  final String key;
  final String? text;
  final ResourceContentRef? resource;
  int get byteLength =>
      resource?.bytes ?? (text == null ? 0 : utf8.encode(text!).length);
  bool get hasText => text != null;
  bool get hasReference => resource != null;
}
