part of 'acp_session_client.dart';

/// Only match within the supplied work group. A match does not authorize a
/// resource, establish execution, or remove the peer's original record.
Map<AcpConversationToolItem, ({String callId, bool receiptOnly})>
matchedAcpHostEchoes(
  Iterable<AcpHostToolCallView> calls,
  Iterable<AcpConversationToolItem> entries,
) {
  if (entries.isEmpty) return const {};
  final programs = <String, List<AcpHostToolCallView>>{};
  final controls = <String, List<_DirectControl>>{};
  for (final call in calls) {
    if (call.parentCallId != null) continue;
    final member = call.member;
    final name = member.toolName;
    if (call.taskId case final id? when name == 'run_code') {
      (programs[id] ??= []).add(call);
    } else if (const {'api', 'task', 'wait'}.contains(name) &&
        member.presentationContract == 'studio.host.$name' &&
        _successful.contains(member.status)) {
      final input = _jsonObject(member.arguments);
      final output = _jsonObject(member.resultPreview);
      if (input != null && output != null) {
        (controls['anywork_$name'] ??= []).add((
          id: member.callId,
          input: input,
          output: output,
        ));
      }
    }
  }
  if (programs.isEmpty && controls.isEmpty) return const {};
  final matches =
      <AcpConversationToolItem, ({String callId, bool receiptOnly})>{};
  final counts = <String, int>{};
  for (final entry in entries) {
    final identity = _echoIdentity(entry);
    if (identity == null) continue;
    final (:name, :input) = identity;
    String? id;
    var receiptOnly = false;
    if (name == 'anywork_run_code') {
      final receipt = _acpProgramReceipt(entry, input);
      receiptOnly = receipt != null;
      final evidence = receipt ?? _completedProgram(entry, input);
      if (evidence == null) continue;
      final owner = programs[evidence.id]?.singleOrNull?.member;
      if (owner == null ||
          owner.arguments != evidence.source ||
          !receiptOnly &&
              owner.resultPreview != null &&
              owner.resultPreview != evidence.output) {
        continue;
      }
      if (_successful.contains(owner.status) ||
          !evidence.succeeded &&
              const {'queued', 'running'}.contains(owner.status)) {
        id = owner.callId;
      }
    } else if (controls[name] case final candidates?) {
      final output = _completedOutput(entry, allowResources: false);
      if (output == null) continue;
      id = candidates
          .where(
            (candidate) =>
                _sameJsonValue(candidate.input, input) &&
                _sameJsonValue(candidate.output, output),
          )
          .singleOrNull
          ?.id;
    }
    if (id == null) continue;
    counts[id] = (counts[id] ?? 0) + 1;
    matches[entry] = (callId: id, receiptOnly: receiptOnly);
  }
  matches.removeWhere((_, match) => counts[match.callId] != 1);
  return matches;
}

const _successful = {'succeeded', 'completed'};
typedef _DirectControl = ({
  String id,
  AcpJsonObject input,
  AcpJsonObject output,
});

/// Decode only MCP transport objects, never returned Lua strings or log text.
AcpJsonObject? _jsonObject(String? text) {
  if (text == null || text.length > 65536) return null;
  try {
    final value = jsonDecode(
      text,
      reviver: (_, value) => switch (value) {
        null => const AcpJsonNull(),
        bool value => AcpJsonBool(value),
        int value => AcpJsonInteger(BigInt.from(value)),
        double value when value.isFinite => AcpJsonDecimal(value),
        String value => AcpJsonString(value),
        List<Object?> values => AcpJsonArray(values.cast<AcpJsonValue>()),
        Map<String, Object?> values => AcpJsonObject(
          values.cast<String, AcpJsonValue>(),
        ),
        _ => throw const FormatException('Unsupported JSON value'),
      },
    );
    return value is AcpJsonObject ? value : null;
  } on FormatException {
    return null;
  }
}

// These are presentation-only recognizers, not Host MCP routing or permission
// checks. Preserve the registered tool's own anywork_ prefix, including unknown
// tools; only the outer server namespace is removed.
const _separators = ['__', '_', ':', '/', '.', '-'];
const _toolPrefix = 'anywork_';
final _toolSuffix = RegExp(r'^[A-Za-z0-9_.-]+$');
final _agyHostAlias = RegExp(
  r'^mcp_anywork_[0-9a-f]{8}_(anywork_[A-Za-z0-9_.-]+)$',
);

({String name, AcpJsonObject input})? _echoIdentity(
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
  if (fields.status != AcpToolCallStatusView.completed ||
      fields.locations?.isNotEmpty == true ||
      hasExtraWrapperFields ||
      (meta != null &&
          !meta.keys.every(const {'mcp', 'is_mcp_tool_call'}.contains)) ||
      (mcp is AcpJsonObject &&
          !mcp.values.keys.every(const {'server', 'tool'}.contains)) ||
      identity.hostToolName == null ||
      identity.hostToolArguments == null) {
    return null;
  }
  return (name: identity.hostToolName!, input: identity.hostToolArguments!);
}

typedef _ProgramEvidence = ({
  String id,
  String source,
  bool succeeded,
  String? output,
});

/// A pure acceptance receipt has no independent arguments or content.
_ProgramEvidence? _acpProgramReceipt(
  AcpConversationToolItem entry,
  AcpJsonObject inputObject,
) {
  final fields = entry.fields;
  if (fields.content?.isNotEmpty == true) return null;
  // The owner exposes the submitted Lua source, not the peer's envelope.
  // Extra parameters (including control fields) have no equivalent there.
  final input = inputObject.values['input'];
  if (inputObject.values.length != 1 || input is! AcpJsonString) return null;
  final source = input.value;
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
      (id: id, source: source, succeeded: status == 'succeeded', output: null),
    _ => null,
  };
}

_ProgramEvidence? _completedProgram(
  AcpConversationToolItem entry,
  AcpJsonObject input,
) {
  final source = input.values['input'];
  final request = input.values['clientRequestId'];
  if (source is! AcpJsonString ||
      !input.values.keys.every(const {'input', 'clientRequestId'}.contains) ||
      request != null &&
          (request is! AcpJsonString || request.value.trim().isEmpty)) {
    return null;
  }
  final output = _completedOutput(entry, allowResources: true);
  if (output == null ||
      !output.values.keys.every(
        const {
          'id',
          'status',
          'reason',
          'events',
          'cursor',
          'hasMore',
          'result',
        }.contains,
      )) {
    return null;
  }
  if (output.values case {
    'reason': AcpJsonString(value: 'conditionMet'),
    'id': AcpJsonString(value: final id),
    'status': AcpJsonString(value: 'succeeded'),
    'events': AcpJsonArray(values: final events),
    'hasMore': AcpJsonBool(value: false),
    'result': AcpJsonObject(values: final result),
  }) {
    if (id.trim().isEmpty ||
        !result.keys.every(
          const {'taskId', 'data', 'details', 'truncated'}.contains,
        ) ||
        !_absentOrFalse(result['truncated'])) {
      return null;
    }
    if (result
        case {
          'taskId': AcpJsonString(value: final task),
          'data': AcpJsonObject(values: final data),
        }
        when task == id &&
            data['output'] is AcpJsonString &&
            (data['error'] == null || data['error'] is AcpJsonNull) &&
            !data.containsKey('diagnostic')) {
      for (final event in events) {
        if (event
            case AcpJsonObject(
              values: {
                'type': AcpJsonString(value: 'task_completed'),
                'id': AcpJsonString(value: final completed),
                'status': AcpJsonString(value: 'succeeded'),
              },
            )
            when completed == id) {
          continue;
        }
        return null;
      }
      return (
        id: id,
        source: source.value,
        succeeded: true,
        output: (data['output']! as AcpJsonString).value,
      );
    }
  }
  return null;
}

/// Helium joins MCP text blocks with newlines. Only the exact resource
/// annotations emitted by the Host are transport suffixes. They stay opaque.
AcpJsonObject? _completedOutput(
  AcpConversationToolItem entry, {
  required bool allowResources,
}) {
  final fields = entry.fields;
  final value = fields.rawOutput;
  if (value is AcpJsonObject && fields.content?.isNotEmpty != true) {
    return _hasDiagnostic(value) ? null : value;
  }
  if (value is! AcpJsonString) return null;
  final raw = value.value;
  if (raw.length > 65536) return null;
  final lines = raw.trim().split('\nResource reference: ');
  if (lines.length > 1) {
    if (!allowResources) return null;
    for (final line in lines.skip(1)) {
      final ref = _jsonObject(line);
      if (ref
          case AcpJsonObject(
            values: {
              'resourceId': AcpJsonString(value: final id),
              'bytes': AcpJsonInteger(value: final bytes),
              'mediaType': AcpJsonString(value: final type),
            },
          )
          when ref.values.length == 3 &&
              id.startsWith('pl.studio.resource:') &&
              bytes >= BigInt.zero &&
              type.isNotEmpty) {
        continue;
      }
      return null;
    }
  }
  final output = _jsonObject(lines.first);
  if (output == null || _hasDiagnostic(output)) return null;
  switch (fields.content) {
    case null || []:
      return output;
    case [
          AcpToolContentView(
            meta: null,
            content: AcpTextContentView(
              text: final text,
              annotations: null,
              meta: null,
            ),
          ),
        ]
        when text.trim() == raw.trim() || text.trim() == lines.first.trim():
      return output;
    default:
      return null;
  }
}

bool _hasDiagnostic(AcpJsonObject output) {
  final values = output.values;
  return values.containsKey('error') ||
      values.containsKey('diagnostic') ||
      !_absentOrFalse(values['isError']) ||
      switch (values['status']) {
        AcpJsonString(
          value: 'failed' || 'cancelled' || 'denied' || 'interrupted',
        ) =>
          true,
        _ => false,
      };
}

bool _absentOrFalse(AcpJsonValue? field) =>
    field == null || field is AcpJsonBool && !field.value;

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
    return (
      hostToolName: fromName,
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

String? _stripSeparator(String value) {
  // Longest first: "__" is one separator, not an extra tool-name underscore.
  for (final separator in _separators) {
    if (value.startsWith(separator)) return value.substring(separator.length);
  }
  return null;
}

bool _isToolName(String value) {
  if (!value.startsWith(_toolPrefix)) return false;
  final suffix = value.substring(_toolPrefix.length);
  final match = _toolSuffix.firstMatch(suffix);
  return match != null && match.end == suffix.length;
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
