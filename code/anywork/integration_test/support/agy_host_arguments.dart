import 'dart:convert';

import 'package:crypto/crypto.dart';

const agyChildProfile = 'agy-live-acceptance-child';
const agyFixtureCommands = ['stdin', 'cancel', 'shutdown'];
const agyTrackedTools = {
  'exec',
  'anywork_exec',
  'anywork_spawn_agent',
  'anywork_wait_agent',
  'anywork_close_agent',
  'anywork_wait',
};
const agyHostDomains = {'workspace', 'host'};
const agySpawnNonAcpOptions = [
  'modelSelection',
  'writablePaths',
  'reviewTargetAgentId',
  'reviewFeedback',
];

final _taskId = RegExp(r'task:acp-call-[0-9a-f]{1,32}-[0-9a-f]{1,16}');
final _agentId = RegExp(r'(?:agent|thread)-[0-9a-f]{1,32}-[0-9a-f]{1,16}');
final _fixtureStdin = RegExp(r'ACP284LIVEOK[0-9]{13}A-stdin\n');
final _sha256Hex = RegExp(r'[0-9a-f]{64}');

bool _whole(RegExp pattern, Object? value) =>
    value is String && pattern.matchAsPrefix(value)?.end == value.length;
bool agyIsHostTaskId(Object? value) => _whole(_taskId, value);
bool agyIsHostAgentId(Object? value) => _whole(_agentId, value);
bool agyIsFixtureDigest(Object? value) => _whole(_sha256Hex, value);
bool agyIsUnsigned(Object? value) => value is int && value >= 0;

String agyProcessCommand(String kind) {
  final script = kind == 'stdin'
      ? 'cat /proc/\$\$/stat > stdin.proc; '
            'cat > stdin-value.txt; printf "eof\\n" > stdin-eof.txt'
      : 'cat /proc/\$\$/stat > $kind.proc; '
            'sleep 300 & child=\$!; '
            'cat /proc/\$child/stat > $kind-child.proc; wait "\$child"';
  return "sh -c '$script'";
}

String? agyFixtureCommandKind(Object? command) {
  for (final kind in agyFixtureCommands) {
    if (command == agyProcessCommand(kind)) return kind;
  }
  return null;
}

String? agyFixtureStdinDigest(Object? data) => _whole(_fixtureStdin, data)
    ? sha256.convert(utf8.encode(data as String)).toString()
    : null;

/// Mirror only the Rust trace argument projection for peer/Host comparison.
Map<String, dynamic> agyProjectHostArguments(
  String tool,
  Map<String, dynamic> input,
) {
  final action = input['action'];
  final data = input['data'];
  final command = agyFixtureCommandKind(input['command']);
  final stdinDigest = agyFixtureStdinDigest(data);
  return switch (tool) {
    'anywork_exec' when action == 'write' || action == 'close' => {
      'action': action,
      if (agyIsHostTaskId(input['pid'])) 'pid': input['pid'],
      if (action == 'write' && data is String) ...{
        'stdinBytes': utf8.encode(data).length,
        'fixtureStdinSha256': ?stdinDigest,
      },
    },
    'anywork_exec' when !input.containsKey('action') => {
      if (input['cwd'] == '.') 'cwd': '.',
      if (agyHostDomains.contains(input['domain'])) 'domain': input['domain'],
      if (agyIsUnsigned(input['timeoutMs'])) 'timeoutMs': input['timeoutMs'],
      if (agyIsUnsigned(input['maxOutputBytes']))
        'maxOutputBytes': input['maxOutputBytes'],
      if (input['interactive'] is bool) 'interactive': input['interactive'],
      'fixtureCommand': ?command,
    },
    'anywork_list_tool_tasks' => {
      if (agyTrackedTools.contains(input['toolId'])) 'toolId': input['toolId'],
      if (const {'session', 'turn'}.contains(input['scope']))
        'scope': input['scope'],
    },
    'anywork_get_tool_task' || 'anywork_cancel_tool_task' => {
      if (agyIsHostTaskId(input['taskId'])) 'taskId': input['taskId'],
      if (tool == 'anywork_get_tool_task' &&
          agyIsUnsigned(input['resultCursor']))
        'resultCursor': input['resultCursor'],
    },
    'anywork_wait' => {
      if (input['taskIds'] case final List ids)
        'taskIds': ids.where(agyIsHostTaskId).toList(),
      if (agyIsUnsigned(input['timeoutMs'])) 'timeoutMs': input['timeoutMs'],
    },
    'anywork_spawn_agent' => {
      if (input['profileId'] == agyChildProfile) 'profileId': agyChildProfile,
      if (input['message'] case final String message)
        'messageBytes': utf8.encode(message).length,
      if (input['taskSummary'] case final String summary)
        'taskSummaryBytes': utf8.encode(summary).length,
      'hasNonAcpOptions': agySpawnNonAcpOptions.any(
        (key) => input[key] != null,
      ),
    },
    'anywork_wait_agent' || 'anywork_close_agent' => {
      if (agyIsHostAgentId(input['target'])) 'target': input['target'],
      if (tool == 'anywork_wait_agent') ...{
        if (agyIsUnsigned(input['timeoutMs'])) 'timeoutMs': input['timeoutMs'],
        if (input['after'] case final String after)
          'afterBytes': utf8.encode(after).length,
      },
      if (tool == 'anywork_close_agent' && input['force'] is bool)
        'force': input['force'],
    },
    _ => {},
  };
}

bool agyIsHostArguments(
  String tool,
  Map<String, dynamic> fields,
) => fields.entries.every((fact) {
  final key = fact.key;
  final value = fact.value;
  final action = fields['action'];
  return switch (tool) {
    'anywork_exec' when action == 'write' || action == 'close' => switch (key) {
      'action' => true,
      'pid' => agyIsHostTaskId(value),
      'stdinBytes' => action == 'write' && agyIsUnsigned(value),
      'fixtureStdinSha256' =>
        action == 'write' &&
            fields['stdinBytes'] ==
                'ACP284LIVEOK0000000000000A-stdin\n'.length &&
            agyIsFixtureDigest(value),
      _ => false,
    },
    'anywork_exec' => switch (key) {
      'cwd' => value == '.',
      'domain' => agyHostDomains.contains(value),
      'interactive' => value is bool,
      'timeoutMs' || 'maxOutputBytes' => agyIsUnsigned(value),
      'fixtureCommand' => agyFixtureCommands.contains(value),
      _ => false,
    },
    'anywork_list_tool_tasks' => switch (key) {
      'toolId' => agyTrackedTools.contains(value),
      'scope' => const {'session', 'turn'}.contains(value),
      _ => false,
    },
    'anywork_get_tool_task' || 'anywork_cancel_tool_task' => switch (key) {
      'taskId' => agyIsHostTaskId(value),
      'resultCursor' => tool == 'anywork_get_tool_task' && agyIsUnsigned(value),
      _ => false,
    },
    'anywork_wait' => switch (key) {
      'taskIds' => value is List && value.every(agyIsHostTaskId),
      'timeoutMs' => agyIsUnsigned(value),
      _ => false,
    },
    'anywork_spawn_agent' => switch (key) {
      'profileId' => value == agyChildProfile,
      'messageBytes' || 'taskSummaryBytes' => agyIsUnsigned(value),
      'hasNonAcpOptions' => value is bool,
      _ => false,
    },
    'anywork_wait_agent' || 'anywork_close_agent' => switch (key) {
      'target' => agyIsHostAgentId(value),
      'timeoutMs' ||
      'afterBytes' => tool == 'anywork_wait_agent' && agyIsUnsigned(value),
      'force' => tool == 'anywork_close_agent' && value is bool,
      _ => false,
    },
    _ => false,
  };
});
