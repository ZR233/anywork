import 'dart:convert';

import 'package:anywork_client/acp_sessions.dart';

// These are presentation-only recognizers, not Host MCP routing or permission
// checks. Preserve the registered tool's own anywork_ prefix, including unknown
// tools; only the outer server namespace is removed.
const _separators = ['__', '_', ':', '/', '.', '-'];
const _toolPrefix = 'anywork_';
final _toolSuffix = RegExp(r'^[A-Za-z0-9_.-]+$');
final _agyHostAlias = RegExp(
  r'^mcp_anywork_[0-9a-f]{8}_(anywork_[A-Za-z0-9_.-]+)$',
);

bool _isToolName(String value) {
  if (!value.startsWith(_toolPrefix)) return false;
  final suffix = value.substring(_toolPrefix.length);
  final match = _toolSuffix.firstMatch(suffix);
  return match != null && match.end == suffix.length;
}

String? _stripSeparator(String value) {
  // Longest first: "__" is one separator, not an extra tool-name underscore.
  for (final separator in _separators) {
    if (value.startsWith(separator)) return value.substring(separator.length);
  }
  return null;
}

String? _hostToolFromName(String value) {
  final agy = _agyHostAlias.firstMatch(value);
  if (agy != null && agy.end == value.length) return agy.group(1);
  var rest = value;
  if (rest.startsWith('mcp')) {
    final afterMcp = _stripSeparator(rest.substring('mcp'.length));
    if (afterMcp == null) return null;
    rest = afterMcp;
  }
  if (!rest.startsWith('anywork')) return null;
  final tool = _stripSeparator(rest.substring('anywork'.length));
  return tool != null && _isToolName(tool) ? tool : null;
}

/// Uses the Client's merged name and metadata without changing either. A title
/// can only be shortened literally; it never supplies a semantic tool identity.
({String? hostToolName, String? literalTitle}) acpToolDisplayIdentity({
  required String? name,
  required String? title,
  required AcpJsonObject? meta,
  bool isHostExecution = false,
}) {
  const unchanged = (hostToolName: null, literalTitle: null);
  final flag = meta?.values['is_mcp_tool_call'];
  if (flag != null && (flag is! AcpJsonBool || !flag.value)) {
    return unchanged;
  }
  final hasName = name != null && name.trim().isNotEmpty;
  final fromName = hasName ? _hostToolFromName(name) : null;
  if (meta?.values.containsKey('mcp') ?? false) {
    final mcp = meta!.values['mcp'];
    if (mcp is! AcpJsonObject) return unchanged;
    final server = mcp.values['server'];
    final tool = mcp.values['tool'];
    if (server is! AcpJsonString ||
        server.value != 'anywork' ||
        tool is! AcpJsonString ||
        !_isToolName(tool.value) ||
        (hasName && name != tool.value && fromName != tool.value)) {
      return unchanged;
    }
    return (hostToolName: tool.value, literalTitle: null);
  }
  if (hasName) {
    final hostName = isHostExecution && _isToolName(name.trim())
        ? name.trim()
        : fromName;
    return (hostToolName: hostName, literalTitle: null);
  }
  if (title == null) return unchanged;
  // agy emits "Run <programmatic name>". Do not search within arbitrary prose
  // or infer Native styling from a title, even when its spelling is familiar.
  final runPrefix = title.startsWith('Run ') ? 'Run ' : '';
  final literal = _hostToolFromName(title.substring(runPrefix.length));
  return (
    hostToolName: null,
    literalTitle: literal == null ? null : '$runPrefix$literal',
  );
}

final RegExp _acpDisplayIdPattern = RegExp(r'^[A-Za-z0-9_-]{1,392}$');

String? _validDisplayId(Object? value) {
  if (value is! String) return null;
  final trimmed = value.trim();
  return _acpDisplayIdPattern.hasMatch(trimmed) ? trimmed : null;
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

/// Extracts the authoritative Host MCP `displayId` for a completed
/// `anywork_show_files` tool call, or returns `null`.
String? extractAcpFileDisplayId(
  AcpToolCallUpdateFieldsView fields, {
  AcpJsonObject? meta,
  bool isHostExecution = false,
}) {
  if (fields.status != AcpToolCallStatusView.completed) return null;
  final identity = acpToolDisplayIdentity(
    name: fields.name,
    title: fields.title,
    meta: meta,
    isHostExecution: isHostExecution,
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
