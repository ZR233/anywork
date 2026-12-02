import 'dart:convert';

import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_test/flutter_test.dart';

import 'agy_call_validator.dart';
import 'agy_host_arguments.dart';

// Decode only formal ACP raw values or one same-call JSON content container,
// followed by the existing single MCP structuredContent envelope.
// Unknown provider wrappers fail visibly; assistant prose is never evidence.
final class AgyHostTrace extends AgyCallValidator<AcpConversationToolItem> {
  AgyHostTrace(Iterable<AcpConversationContentItem> content)
    : calls = content.whereType<AcpConversationToolItem>().toList();

  final List<AcpConversationToolItem> calls;

  @override
  List<AcpConversationToolItem> named(String name) =>
      calls.where((call) => canonicalName(call.fields.name) == name).toList();

  static String? canonicalName(String? raw) {
    if (raw == null) return null;
    if (raw.startsWith('mcp_anywork_anywork_')) {
      return raw.substring('mcp_anywork_'.length);
    }
    return raw.startsWith('anywork_') ? raw : null;
  }

  List<Map<String, Object?>> verifyCompletedHostCalls() {
    final hostCalls = calls
        .where((call) => canonicalName(call.fields.name) != null)
        .toList();
    expect(
      hostCalls,
      isNotEmpty,
      reason: 'Expected real Host MCP tool updates',
    );
    expect(
      hostCalls.map((call) => call.fields.status),
      everyElement(AcpToolCallStatusView.completed),
    );
    return [
      for (final call in hostCalls)
        {
          'toolCallId': call.toolCallId.value,
          'name': call.fields.name,
          'canonicalName': canonicalName(call.fields.name),
          'status': call.fields.status?.name,
          'outputEvidence': _outputOrigin(
            call,
            _contentContainers(call)
                .map((candidate) => candidate.index)
                .toList(),
          ),
        },
    ];
  }

  @override
  Map<String, dynamic> input(AcpConversationToolItem call) =>
      _object(_value(call.fields.rawInput), 'ACP tool rawInput');

  // agy acceptance only: rawInput/input() remain the unmodified peer report.
  Map<String, dynamic> mcpArguments(AcpConversationToolItem call) {
    if (canonicalName(call.fields.name) == null) {
      throw StateError('MCP argument projection requires a formal Host tool');
    }
    return _agyMcpArguments(input(call));
  }

  @override
  dynamic output(AcpConversationToolItem call) {
    dynamic value;
    if (_hasRawOutput(call)) {
      value = _value(call.fields.rawOutput);
      if (value is String) {
        try {
          value = jsonDecode(value);
        } on FormatException {
          throw StateError('Invalid formal rawOutput JSON; body not logged');
        }
      }
    } else {
      final candidates = _contentContainers(call);
      if (candidates.length != 1) {
        throw StateError(
          'Expected exactly one same-call formal JSON container content block; '
          'found ${candidates.length}',
        );
      }
      value = candidates.single.value;
    }
    if (value is Map<String, dynamic> &&
        value.containsKey('structuredContent')) {
      expect(value['isError'], isNot(true), reason: 'Host MCP tool failed');
      value = value['structuredContent'];
      if (value is Map<String, dynamic> &&
          value.length == 1 &&
          value.containsKey('result')) {
        value = value['result'];
      }
    }
    expect(call.fields.status, AcpToolCallStatusView.completed);
    return value;
  }

  List<Map<String, Object?>> diagnostics({
    required Set<String> safeCommands,
    required Set<String> markers,
  }) => [
    for (final call in calls)
      {
        'toolCallId': call.toolCallId.value,
        'name': call.fields.name,
        'canonicalName': canonicalName(call.fields.name),
        'status': call.fields.status?.name,
        'rawOutputState': _rawOutputState(call.fields.rawOutput),
        'rawOutputType': call.fields.rawOutput?.runtimeType.toString(),
        ..._contentDiagnostics(call, markers),
        if (canonicalName(call.fields.name) case final String tool) ...{
          ..._inputDiagnostics(call.fields.rawInput, tool, safeCommands),
          if (call.fields.status == AcpToolCallStatusView.failed)
            'peerFailure': _peerFailureDiagnostic(call),
        },
      },
  ];
}

Map<String, String> _peerFailureDiagnostic(AcpConversationToolItem call) {
  final raw = call.fields.rawOutput;
  if (raw case AcpJsonString(:final value)) {
    return {'source': 'rawOutput', 'category': _peerFailureCategory(value)};
  }
  if (!_hasRawOutput(call)) {
    final blocks = call.fields.content;
    if (blocks case [
      AcpToolContentView(content: AcpTextContentView(:final text)),
    ]) {
      return {'source': 'content.text', 'category': _peerFailureCategory(text)};
    }
  }
  return {'source': 'unavailable', 'category': 'unclassified'};
}

// A category reports an explicit phrase from the peer. It is not proof that
// the request crossed MCP ingress or that the peer identified the root cause.
String _peerFailureCategory(String text) {
  if (text.length > 16 * 1024) return 'unclassified';
  final decoded = _wholeJson(text);
  final message = switch (decoded.value) {
    {'error': {'message': final String message}} => message,
    final String message => message,
    _ when !decoded.decodable => text,
    _ => '',
  };
  for (final (pattern, category) in _peerFailurePatterns) {
    if (pattern.hasMatch(message)) return category;
  }
  final code = switch (decoded.value) {
    {'jsonrpc': '2.0', 'error': {'code': final int code}} => code,
    _ => null,
  };
  return switch (code) {
    -32602 => 'rpcInvalidParams',
    -32601 => 'rpcMethodNotFound',
    _ => 'unclassified',
  };
}

final _peerFailurePatterns = [
  (
    RegExp(
      r'\b(?:invalid (?:tool |function |input )?schema|'
      r'invalid function declaration|unsupported (?:JSON )?schema keyword)\b',
      caseSensitive: false,
    ),
    'schemaRejected',
  ),
  (
    RegExp(r'\bschema validation failed\b', caseSensitive: false),
    'schemaValidationFailed',
  ),
  (
    RegExp(
      r'\b(?:invalid (?:tool arguments|arguments for tool|tool input)|'
      r'(?:failed|unable) to validate (?:MCP )?tool (?:arguments|input)|'
      r'must match (?:exactly one|a) schema in (?:oneOf|anyOf))\b',
      caseSensitive: false,
    ),
    'toolArgumentsRejected',
  ),
  (
    RegExp(
      r'''\b(?:unknown (?:MCP )?tool\b|(?:MCP )?tool (?:["'`][\w.:-]+["'`] )?not found\b)''',
      caseSensitive: false,
    ),
    'toolNotFound',
  ),
  (
    RegExp(
      r'''\bMCP server (?:["'`][\w.:-]+["'`] )?(?:not found|not connected|not initialized|disconnected)\b''',
      caseSensitive: false,
    ),
    'mcpServerUnavailable',
  ),
  (
    RegExp(
      r'\b(?:(?:MCP |stdio )?(?:transport|connection) (?:is |was )?closed|'
      r'broken pipe)\b',
      caseSensitive: false,
    ),
    'transportClosed',
  ),
  (
    RegExp(
      r'\b(?:connection refused|failed to connect to (?:the )?MCP server)\b',
      caseSensitive: false,
    ),
    'transportConnectFailed',
  ),
  (
    RegExp(
      r'\b(?:MCP (?:request|connection|handshake) timed out|'
      r'(?:transport|connection) timeout)\b',
      caseSensitive: false,
    ),
    'transportTimeout',
  ),
  (RegExp(r'\bMCP error -32602\b', caseSensitive: false), 'rpcInvalidParams'),
  (RegExp(r'\bMCP error -32601\b', caseSensitive: false), 'rpcMethodNotFound'),
];

Map<String, Object?> _inputDiagnostics(
  AcpJsonValue? raw,
  String tool,
  Set<String> safeCommands,
) {
  dynamic value;
  try {
    value = _value(raw);
  } on StateError {
    // An unsupported original input must not hide the primary failure while
    // writing a snapshot. Business input()/matching remain strict and unchanged.
    return {
      'rawInputState': 'unrepresentable',
      'rawInputType': raw.runtimeType.toString(),
    };
  }
  return {
    'rawInputState': raw == null
        ? 'missing'
        : raw is AcpJsonNull
        ? 'null'
        : 'present',
    'rawInputType': _jsonType(value),
    if (value is Map<String, dynamic>)
      'agyMcpArgumentsProjection': _mcpProjectionDiagnostic(
        tool,
        value,
        safeCommands,
      ),
  };
}

Map<String, dynamic> _agyMcpArguments(Map<String, dynamic> original) {
  if (original.containsKey('toolSummary') &&
      original['toolSummary'] is! String) {
    throw StateError('agy toolSummary metadata must be a string; body private');
  }
  return Map<String, dynamic>.of(original)..remove('toolSummary');
}

Map<String, Object?> _mcpProjectionDiagnostic(
  String tool,
  Map<String, dynamic> original,
  Set<String> safeCommands,
) {
  final present = original.containsKey('toolSummary');
  final valid = !present || original['toolSummary'] is String;
  final command = original['command'];
  return {
    'origin': 'agy-acceptance-mcp-arguments',
    'hasKnownToolSummary': present,
    if (present) 'knownToolSummaryType': _jsonType(original['toolSummary']),
    'state': valid ? 'available' : 'invalid-toolSummary-type',
    if (valid)
      'arguments': agyProjectHostArguments(tool, _agyMcpArguments(original)),
    if (tool == 'anywork_exec' && command is String && safeCommands.isNotEmpty)
      'matchesExpectedCommand': safeCommands.contains(command),
  };
}

bool _hasRawOutput(AcpConversationToolItem call) =>
    call.fields.rawOutput != null && call.fields.rawOutput is! AcpJsonNull;

String _rawOutputState(AcpJsonValue? value) => switch (value) {
  null => 'missing',
  AcpJsonNull() => 'explicitNull',
  _ => 'value',
};

({bool decodable, dynamic value}) _wholeJson(String text) {
  try {
    return (decodable: true, value: jsonDecode(text));
  } on FormatException {
    return (decodable: false, value: null);
  }
}

List<({int index, dynamic value})> _contentContainers(
  AcpConversationToolItem call,
) {
  final candidates = <({int index, dynamic value})>[];
  for (final (index, block) in (call.fields.content ?? []).indexed) {
    if (block case AcpToolContentView(
      content: AcpTextContentView(:final text),
    )) {
      final decoded = _wholeJson(text);
      if (decoded.value case final Map<String, dynamic> value) {
        candidates.add((index: index, value: value));
      } else if (decoded.value case final List<dynamic> value) {
        candidates.add((index: index, value: value));
      }
    }
  }
  return candidates;
}

Map<String, Object?> _outputOrigin(
  AcpConversationToolItem call,
  List<int> candidates,
) => {
  'source': _hasRawOutput(call)
      ? 'rawOutput'
      : candidates.length == 1
      ? 'content.text.jsonContainer'
      : 'unavailable',
  if (!_hasRawOutput(call)) ...{
    'jsonContainerCandidateCount': candidates.length,
    if (candidates.length == 1) 'contentIndex': candidates.single,
  },
};

Map<String, Object?> _contentDiagnostics(
  AcpConversationToolItem call,
  Set<String> markers,
) {
  final blocks = <Map<String, Object?>>[];
  final candidates = <int>[];
  for (final (index, block) in (call.fields.content ?? []).indexed) {
    final data = <String, Object?>{
      'index': index,
      'type': block.runtimeType.toString(),
    };
    if (block case AcpToolContentView(:final content)) {
      data['contentType'] = content.runtimeType.toString();
      if (content case AcpTextContentView(:final text)) {
        final decoded = _wholeJson(text);
        final isContainer =
            decoded.value is Map<String, dynamic> || decoded.value is List;
        if (isContainer) candidates.add(index);
        data.addAll({
          'utf16Length': text.length,
          'utf8Bytes': utf8.encode(text).length,
          'jsonDecodable': decoded.decodable,
          'jsonType': decoded.decodable ? _jsonType(decoded.value) : null,
          'jsonContainerCandidate': isContainer,
          if (markers.isNotEmpty)
            'expectedMarkerPresent': markers.any(text.contains),
        });
      }
    }
    // Diff, Terminal and nontext content retain only their explicit types.
    blocks.add(data);
  }
  return {
    'contentState': call.fields.content == null ? 'missing' : 'present',
    'contentBlocks': blocks,
    'outputEvidence': _outputOrigin(call, candidates),
  };
}

String _jsonType(dynamic value) => switch (value) {
  null => 'null',
  Map() => 'object',
  List() => 'array',
  String() => 'string',
  bool() => 'boolean',
  num() => 'number',
  _ => throw StateError('Unsupported decoded JSON type'),
};

Map<String, dynamic> _object(dynamic value, String label) {
  if (value is! Map<String, dynamic>) {
    throw StateError('Missing formal $label; unsupported raw payload shape');
  }
  return value;
}

dynamic _value(AcpJsonValue? value) => switch (value) {
  null || AcpJsonNull() => null,
  AcpJsonBool(:final value) => value,
  AcpJsonInteger(:final value) => _integer(value),
  AcpJsonDecimal(:final value) => value,
  AcpJsonString(:final value) => value,
  AcpJsonArray(:final values) => values.map(_value).toList(),
  AcpJsonObject(:final values) => values.map(
    (key, value) => MapEntry(key, _value(value)),
  ),
};

int _integer(BigInt value) {
  final exact = value.toInt();
  if (BigInt.from(exact) != value) {
    throw StateError('ACP raw integer exceeds exact platform representation');
  }
  return exact;
}
