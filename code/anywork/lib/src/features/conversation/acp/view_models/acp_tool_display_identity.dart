import 'dart:convert';

import 'package:anywork_client/acp_sessions.dart';

final RegExp _acpDisplayIdPattern = RegExp(r'^[A-Za-z0-9_-]{1,392}$');

/// Extracts the authoritative Host MCP `displayId` for a completed
/// `anywork_show_files` tool call, or returns `null`.
String? extractAcpFileDisplayId(
  AcpToolCallUpdateFieldsView fields, {
  AcpJsonObject? meta,
}) {
  if (fields.status != AcpToolCallStatusView.completed) return null;
  final identity = acpToolDisplayIdentity(
    name: fields.name,
    title: fields.title,
    meta: meta,
    rawInput: fields.rawInput,
  );
  final isShowFiles =
      identity.hostToolName == 'anywork_show_files' ||
      identity.literalTitle == 'anywork_show_files' ||
      identity.literalTitle == 'Run anywork_show_files';
  if (!isShowFiles) return null;
  final fromRaw = _extractDisplayIdFromAcpJson(fields.rawOutput);
  if (fromRaw != null) return fromRaw;
  for (final block in fields.content ?? const <AcpToolCallContentView>[]) {
    if (block case AcpToolContentView(
      content: AcpTextContentView(:final text),
    )) {
      final fromContent = _extractDisplayIdFromDynamic(text);
      if (fromContent != null) return fromContent;
    }
  }
  return null;
}

String? _extractDisplayIdFromAcpJson(AcpJsonValue? value) {
  switch (value) {
    case null:
      return null;
    case AcpJsonString(:final value):
      return _extractDisplayIdFromDynamic(value);
    case AcpJsonObject(:final values):
      final direct = values['displayId'];
      if (direct is AcpJsonString) {
        final match = _validDisplayId(direct.value);
        if (match != null) return match;
      }
      for (final nestedKey in const ['result', 'structuredContent']) {
        final nested = _extractDisplayIdFromAcpJson(values[nestedKey]);
        if (nested != null) return nested;
      }
      return null;
    case AcpJsonArray(:final values):
      for (final item in values) {
        final match = _extractDisplayIdFromAcpJson(item);
        if (match != null) return match;
      }
      return null;
    case AcpJsonBool():
    case AcpJsonInteger():
    case AcpJsonDecimal():
    case AcpJsonNull():
      return null;
  }
}

String? _extractDisplayIdFromDynamic(Object? value) {
  if (value is Map) {
    final direct = _validDisplayId(value['displayId']);
    if (direct != null) return direct;
    final fromResult = _extractDisplayIdFromDynamic(value['result']);
    if (fromResult != null) return fromResult;
    final fromStructured = _extractDisplayIdFromDynamic(
      value['structuredContent'],
    );
    if (fromStructured != null) return fromStructured;
  } else if (value is List) {
    for (final entry in value) {
      final match = _extractDisplayIdFromDynamic(entry);
      if (match != null) return match;
    }
  } else if (value is String) {
    final trimmed = value.trim();
    if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
      try {
        return _extractDisplayIdFromDynamic(jsonDecode(trimmed));
      } on FormatException {
        return null;
      }
    }
  }
  return null;
}

String? _validDisplayId(Object? value) {
  if (value is! String) return null;
  final trimmed = value.trim();
  return _acpDisplayIdPattern.hasMatch(trimmed) ? trimmed : null;
}
