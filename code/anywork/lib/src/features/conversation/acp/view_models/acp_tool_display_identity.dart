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
  // agy's server layer can include its eight-hex alias between the server
  // name and the registered tool; keep the entire registered name intact.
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
({
  String? hostToolName,
  AcpJsonObject? hostToolArguments,
  bool isWrappedHostCall,
  String? literalTitle,
  String? titleToolName,
})
acpToolDisplayIdentity({
  required String? name,
  required String? title,
  required AcpJsonObject? meta,
  AcpJsonValue? rawInput,
  bool isHostExecution = false,
}) {
  const unchanged = (
    hostToolName: null,
    hostToolArguments: null,
    isWrappedHostCall: false,
    literalTitle: null,
    titleToolName: null,
  );
  final flag = meta?.values['is_mcp_tool_call'];
  if (flag != null && (flag is! AcpJsonBool || !flag.value)) {
    return unchanged;
  }
  final hasName = name != null && name.trim().isNotEmpty;
  final fromName = hasName ? _hostToolFromName(name) : null;
  if (name == 'call_mcp_tool') {
    if (rawInput is! AcpJsonObject) return unchanged;
    final values = rawInput.values;
    final server = _aliasedString(values, const [
      'ServerName',
      'serverName',
      'server_name',
    ]);
    final tool = _aliasedString(values, const [
      'ToolName',
      'toolName',
      'tool_name',
    ]);
    final arguments = _aliasedObject(values, const ['Arguments', 'arguments']);
    if (server != 'anywork' || tool == null || !_isToolName(tool)) {
      return unchanged;
    }
    if (arguments == null) return unchanged;
    if (meta?.values.containsKey('mcp') ?? false) {
      final mcp = meta!.values['mcp'];
      if (mcp is! AcpJsonObject ||
          mcp.values['server'] is! AcpJsonString ||
          (mcp.values['server'] as AcpJsonString).value != server ||
          mcp.values['tool'] is! AcpJsonString ||
          (mcp.values['tool'] as AcpJsonString).value != tool) {
        return unchanged;
      }
    }
    return (
      hostToolName: tool,
      hostToolArguments: arguments,
      isWrappedHostCall: true,
      literalTitle: null,
      titleToolName: null,
    );
  }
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
    return (
      hostToolName: tool.value,
      hostToolArguments: rawInput is AcpJsonObject ? rawInput : null,
      isWrappedHostCall: false,
      literalTitle: null,
      titleToolName: null,
    );
  }
  if (hasName) {
    final hostName = isHostExecution && _isToolName(name.trim())
        ? name.trim()
        : fromName;
    return (
      hostToolName: hostName,
      hostToolArguments: rawInput is AcpJsonObject ? rawInput : null,
      isWrappedHostCall: false,
      literalTitle: null,
      titleToolName: null,
    );
  }
  if (title == null) return unchanged;
  // agy emits "Run <programmatic name>". Do not search within arbitrary prose
  // or infer Native styling from a title, even when its spelling is familiar.
  final prefix = title.startsWith('Run ')
      ? 'Run '
      : title.startsWith('MCP Tool ')
      ? 'MCP Tool '
      : '';
  final nameInTitle = title.substring(prefix.length);
  final literal = _hostToolFromName(nameInTitle);
  return (
    hostToolName: null,
    hostToolArguments: null,
    isWrappedHostCall: false,
    literalTitle: literal == null ? null : '$prefix$literal',
    titleToolName: prefix == 'MCP Tool ' && _isToolName(nameInTitle)
        ? nameInTitle
        : null,
  );
}

String? _aliasedString(Map<String, AcpJsonValue> values, List<String> keys) {
  final supplied = [
    for (final key in keys)
      if (values.containsKey(key)) values[key],
  ];
  if (supplied.isEmpty ||
      supplied.any((value) => value is! AcpJsonString) ||
      supplied.map((value) => (value as AcpJsonString).value).toSet().length !=
          1) {
    return null;
  }
  return (supplied.first as AcpJsonString).value;
}

AcpJsonObject? _aliasedObject(
  Map<String, AcpJsonValue> values,
  List<String> keys,
) {
  final supplied = [
    for (final key in keys)
      if (values.containsKey(key)) values[key],
  ];
  if (supplied.isEmpty ||
      supplied.any((value) => value is! AcpJsonObject) ||
      supplied
          .skip(1)
          .any(
            (value) =>
                value is! AcpJsonObject ||
                !_sameJsonValue(value, supplied.first as AcpJsonObject),
          )) {
    return null;
  }
  return supplied.first as AcpJsonObject;
}

bool _sameJsonValue(AcpJsonValue left, AcpJsonValue right) {
  return switch ((left, right)) {
    (AcpJsonObject(values: final a), AcpJsonObject(values: final b)) =>
      a.length == b.length &&
          a.keys.every(
            (key) => b.containsKey(key) && _sameJsonValue(a[key]!, b[key]!),
          ),
    (AcpJsonArray(values: final a), AcpJsonArray(values: final b)) =>
      a.length == b.length &&
          a.indexed.every((entry) => _sameJsonValue(entry.$2, b[entry.$1])),
    (AcpJsonNull(), AcpJsonNull()) => true,
    (AcpJsonBool(value: final a), AcpJsonBool(value: final b)) => a == b,
    (AcpJsonInteger(value: final a), AcpJsonInteger(value: final b)) => a == b,
    (AcpJsonDecimal(value: final a), AcpJsonDecimal(value: final b)) => a == b,
    (AcpJsonString(value: final a), AcpJsonString(value: final b)) => a == b,
    _ => false,
  };
}

/// An exact receipt-only Host Program echo can use the owner's existing row.
/// A peer result, rich content or merely matching title is not such a receipt.
({String id, String? source, bool succeeded})? acpProgramReceipt(
  AcpConversationToolItem entry,
) {
  final fields = entry.fields;
  final meta = entry.meta?.values;
  final mcp = meta?['mcp'];
  final identity = acpToolDisplayIdentity(
    name: fields.name,
    title: fields.title,
    meta: entry.meta,
    rawInput: fields.rawInput,
  );
  final rawInput = fields.rawInput;
  final hasExtraWrapperFields =
      fields.name == 'call_mcp_tool' &&
      rawInput is AcpJsonObject &&
      rawInput.values.length != 3;
  if (entry.isHostExecution ||
      fields.status != AcpToolCallStatusView.completed ||
      fields.content?.isNotEmpty == true ||
      fields.locations?.isNotEmpty == true ||
      hasExtraWrapperFields ||
      (meta != null &&
          !meta.keys.every(const {'mcp', 'is_mcp_tool_call'}.contains)) ||
      (mcp is AcpJsonObject &&
          !mcp.values.keys.every(const {'server', 'tool'}.contains)) ||
      identity.hostToolName != 'anywork_run_code') {
    return null;
  }
  // The owner exposes the submitted Lua source, not the peer's envelope.
  // Extra parameters (including control fields) have no equivalent there.
  final String? source;
  switch (identity.hostToolArguments ?? fields.rawInput) {
    case null:
      source = null;
    case AcpJsonObject(values: final input)
        when input.length == 1 && input['input'] is AcpJsonString:
      source = (input['input']! as AcpJsonString).value;
    default:
      return null;
  }
  final output = fields.rawOutput;
  if (output is! AcpJsonObject) return null;
  var values = output.values;
  if (values.containsKey('structuredContent')) {
    final structured = values['structuredContent'];
    final isError = values['isError'];
    if (structured is! AcpJsonObject ||
        !values.keys.every(const {'structuredContent', 'isError'}.contains) ||
        (isError != null && (isError is! AcpJsonBool || isError.value))) {
      return null;
    }
    values = structured.values;
  }
  // The runtime's receipt carries no delivery, events, target state or
  // diagnostics. Unknown keys, even inside structuredContent, are content.
  final events = values['events'];
  final hasMore = values['hasMore'];
  if (!values.keys.every(
        const {
          'id',
          'status',
          'reason',
          'cursor',
          'events',
          'hasMore',
        }.contains,
      ) ||
      (events != null &&
          (events is! AcpJsonArray || events.values.isNotEmpty)) ||
      (hasMore != null && (hasMore is! AcpJsonBool || hasMore.value))) {
    return null;
  }
  return switch (values) {
    {
      'id': AcpJsonString(value: final id),
      'status': AcpJsonString(value: final status),
      'reason': AcpJsonString(value: 'detached' || 'observationDeadline'),
      'cursor': AcpJsonString(value: final cursor),
    }
        when id.trim().isNotEmpty &&
            cursor.isNotEmpty &&
            const {'queued', 'running', 'succeeded'}.contains(status) =>
      (id: id, source: source, succeeded: status == 'succeeded'),
    _ => null,
  };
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
    rawInput: fields.rawInput,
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
