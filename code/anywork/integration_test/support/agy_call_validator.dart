import 'dart:convert';

import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';

import 'agy_host_arguments.dart';

// Matches the marker constructed by acp_agy_conversation_test.dart and Phase B.
final _phaseBChildMarker = RegExp(r'^ACP284LIVEOK[0-9]{13}B-child$');

// One set of business assertions; adapters retain their own real origins.
abstract class AgyCallValidator<C> {
  List<C> named(String name);
  Map<String, dynamic> input(C call);
  dynamic output(C call);

  bool get collaborationIsProjected => false;

  bool commandMatches(Map<String, dynamic> args, String expected) =>
      args['command'] == expected;

  bool stdinMatches(Map<String, dynamic> args, String expected) =>
      args['data'] == expected;

  bool hasNonAcpSpawnOptions(Map<String, dynamic> args) =>
      agySpawnNonAcpOptions.any((key) => args[key] != null);

  bool archiveHasError(Map<String, dynamic> response) =>
      response['archiveError'] != null;

  int? pageContentBytes(Map<String, dynamic> page) {
    final content = page['content'];
    return content is String ? utf8.encode(content).length : null;
  }

  Map<String, dynamic> terminalFacts(
    Map<String, dynamic> response,
    Map<String, dynamic> page,
  ) {
    final original = _readOriginalResult(page);
    final process = original.value;
    return {
      'isError': original.isError,
      'pid': process['pid'],
      'status': process['status'],
      'code': process['code'],
      'signal': process['signal'],
      'cancelRequested': process['cancelRequested'],
      'errorCode': (process['error'] as Map?)?['code'],
    };
  }

  Map<String, dynamic> collaborationFacts(
    Map<String, dynamic> response,
    Map<String, dynamic> page,
  ) {
    final original = _readOriginalResult(page);
    expect(original.isError, isFalse);
    return original.value;
  }

  ({Object? isError, Map<String, dynamic> value}) _readOriginalResult(
    Map<String, dynamic> page,
  ) {
    // This adapter consumes the original ACP result, when that peer exposes it.
    dynamic decoded;
    try {
      decoded = jsonDecode(page['content'] as String);
    } on FormatException {
      throw StateError('Malformed original HostResult JSON; body private');
    }
    final envelope = _object(decoded, 'original HostResult');
    final original = _object(envelope['result'], 'original tool result');
    final data = _object(original['data'], 'original tool data');
    return (
      isError: envelope['is_error'],
      value: _object(data['value'], 'original tool value'),
    );
  }

  Iterable<C> _waitsFor(String id) => named(
    'anywork_wait',
  ).where((call) => (input(call)['taskIds'] as List?)?.contains(id) ?? false);

  ({Map<String, dynamic> response, Map<String, dynamic> page}) _taskPage(
    String id,
    String status, {
    String? collaborationTool,
  }) {
    expect(
      _waitsFor(id).any((call) {
        final result = _object(output(call), 'task wait result');
        if (collaborationTool != null && result['status'] == 'running') {
          // The observer has its own pending receipt. The read below must
          // still prove completion of the observed operation's original ID.
          final waitId = result['taskId'];
          return waitId is String && waitId.isNotEmpty && waitId != id;
        }
        return result['timedOut'] == false &&
            (result['tasks'] as List).any(
              (row) =>
                  row is Map &&
                  row['taskId'] == id &&
                  row['status'] == status &&
                  (collaborationTool == null ||
                      row['toolId'] == collaborationTool),
            );
      }),
      isTrue,
      reason: 'Missing wait evidence for the original operation',
    );
    final reads = named('anywork_get_tool_task').where((call) {
      final arguments = input(call);
      return arguments['taskId'] == id && arguments['resultCursor'] == 0;
    });
    for (final read in reads) {
      final response = _object(output(read), 'get_tool_task response');
      expect(archiveHasError(response), isFalse);
      final task = _object(response['task'], 'task status');
      expect(task['taskId'], id);
      if (collaborationTool != null) expect(task['toolId'], collaborationTool);
      if (task['status'] != status) continue;
      final result = _object(response['result'], 'immutable task payload page');
      expect(result['format'], 'pl.host.tool-result');
      expect(result['version'], 1);
      expect(result.containsKey('nextCursor'), isTrue);
      expect(
        result['nextCursor'],
        isNull,
        reason: 'Synthetic terminal result must fit one complete page',
      );
      final totalBytes = result['totalBytes'];
      expect(
        totalBytes,
        isA<int>().having((size) => size > 0, 'positive', true),
      );
      expect(pageContentBytes(result), totalBytes);
      return (response: response, page: result);
    }
    throw StateError('No original terminal $status payload read for $id');
  }

  Map<String, dynamic> _taskResult(String id, String status) {
    final read = _taskPage(id, status);
    final process = terminalFacts(read.response, read.page);
    expect(process['isError'], status != 'succeeded');
    expect(process['pid'], id);
    return process;
  }

  ({Map<String, dynamic> value, String? taskId}) _collaborationResult(
    C call,
    String tool,
  ) {
    final value = _object(output(call), 'collaboration result');
    if (value['status'] != 'running') {
      return (value: value, taskId: null);
    }
    final id = value['taskId'];
    expect(id, isA<String>());
    expect(id, isNotEmpty);
    final read = _taskPage(id as String, 'succeeded', collaborationTool: tool);
    return (value: collaborationFacts(read.response, read.page), taskId: id);
  }

  String _commandTask(String expectedCommand, {bool interactive = false}) {
    final exec = named('anywork_exec').singleWhere((call) {
      final args = input(call);
      return !args.containsKey('action') &&
          commandMatches(args, expectedCommand);
    });
    final args = input(exec);
    expect(args['cwd'], '.');
    expect(args['timeoutMs'], 300000);
    expect(args['interactive'] ?? false, interactive);
    final receipt = _object(output(exec), 'exec acceptance receipt');
    expect(receipt['status'], 'running');
    final id = receipt['taskId'];
    expect(id, isA<String>());
    expect(id, isNotEmpty);
    // The identity must have been observed in this same Thread, not derived
    // from an ACP call ID or copied from another model-generated document.
    expect(
      named('anywork_list_tool_tasks').any((call) {
        final rows = output(call);
        return rows is List &&
            rows.any((row) => row is Map && row['taskId'] == id);
      }),
      isTrue,
      reason: 'Original task must be present in list_tool_tasks',
    );
    return id as String;
  }

  Map<String, Object?> verifyTasks(
    String marker,
    String Function(String) processCommand,
  ) {
    final stdin = _commandTask(processCommand('stdin'), interactive: true);
    final pipeCalls = named('anywork_exec')
        .where((call) => input(call)['pid'] == stdin)
        .toList();
    expect(pipeCalls.map((call) => input(call)['action']), [
      'write',
      'close',
    ], reason: 'Write exactly once before sending EOF to the original PID');
    final request = input(pipeCalls.first);
    expect(
      stdinMatches(request, '$marker-stdin\n'),
      isTrue,
      reason: 'STDIN text differs; body private',
    );
    final write = _object(output(pipeCalls.first), 'stdin write receipt');
    expect(write['writtenBytes'], utf8.encode('$marker-stdin\n').length);
    final close = _object(output(pipeCalls.last), 'stdin close receipt');
    expect(close['closed'], isTrue);
    final exited = _taskResult(stdin, 'succeeded');
    expect(exited['status'], 'exited');
    expect(exited['code'], 0);
    expect(exited['signal'], isNull);

    final cancelled = _commandTask(processCommand('cancel'));
    final cancel = named('anywork_cancel_tool_task')
        .singleWhere((call) => input(call)['taskId'] == cancelled);
    final acknowledgement = _object(output(cancel), 'cancel acknowledgement');
    expect(acknowledgement['taskId'], cancelled);
    expect(acknowledgement['cancellation'], 'requested');
    final terminal = _taskResult(cancelled, 'cancelled');
    expect(terminal['cancelRequested'], isTrue);
    expect(terminal['status'], anyOf('signaled', 'failed'));
    expect(terminal['errorCode'], 'cancelled');

    return {
      'stdinTaskId': stdin,
      'stdinWrittenBytes': write['writtenBytes'],
      'stdinClosed': close['closed'],
      'stdinExitCode': exited['code'],
      'cancelTaskId': cancelled,
      'cancelTerminalStatus': 'cancelled',
    };
  }

  Map<String, Object?> verifyShutdown(String expectedCommand) {
    final id = _commandTask(expectedCommand);
    final wait = _waitsFor(id).single;
    expect(input(wait)['timeoutMs'], 1);
    final observed = _object(output(wait), 'shutdown task observation');
    expect(observed['timedOut'], isTrue);
    expect(
      (observed['tasks'] as List).any(
        (row) =>
            row is Map && row['taskId'] == id && row['status'] == 'running',
      ),
      isTrue,
    );
    return {'shutdownTaskId': id, 'statusAtRootCompletion': 'running'};
  }

  Map<String, Object?> verifyChild(
    String profile,
    String marker,
    String parentAgentId,
  ) {
    expect(named('anywork_list_agent_profiles'), isNotEmpty);
    final spawn = named('anywork_spawn_agent').single;
    final args = input(spawn);
    expect(args['profileId'], profile);
    expect(hasNonAcpSpawnOptions(args), isFalse);
    final spawned = _collaborationResult(spawn, 'anywork_spawn_agent');
    final receipt = spawned.value;
    final agentId = receipt['agentId'];
    expect(agentId, isA<String>());
    expect(agentId, isNotEmpty);
    final id = agentId as String;
    expect(receipt['profileId'], profile);
    expect(receipt['messageAccepted'], isTrue);
    final waited = named('anywork_wait_agent');
    expect(waited.map((call) => input(call)['target']), everyElement(id));
    Map<String, dynamic>? original;
    Map<String, dynamic>? current;
    String? cursor;
    String? waitAgentTaskId;
    for (final (index, call) in waited.indexed) {
      final waitedAgent = _collaborationResult(call, 'anywork_wait_agent');
      final value = waitedAgent.value;
      expect(value['target'], id);
      expect(value['gap'], isFalse);
      final reports = value['reports'] as List;
      if (reports.isEmpty) continue;
      expect(value['timedOut'], isFalse);
      expect(reports, hasLength(1));
      expect(
        index,
        waited.length - 1,
        reason: 'Do not replay the completed agent wait',
      );
      original = _object(reports.single, 'original ACP terminal report');
      current = _object(value['current'], 'current ACP member');
      cursor = value['cursor'] as String;
      waitAgentTaskId = waitedAgent.taskId;
      break;
    }
    expect(original, isNotNull, reason: 'Spawn acceptance is not completion');
    expect(current!['id'], id);
    expect(current['parentId'], parentAgentId);
    expect(current['backend'], 'acp');
    expect(current['activeRun'], isNull);
    final childMcp = _object(current['hostMcp'], 'child Host MCP facts');
    expect(childMcp['injected'], isTrue);
    expect(childMcp['observedToolCalls'], greaterThanOrEqualTo(2));
    final source = _object(current['lastCompleted'], 'ACP source completion');
    expect(original!['generation'], isA<String>());
    expect(original['generation'], isNotEmpty);
    expect(original['run'], source['run']);
    expect(original['completionSequence'], source['completionSequence']);
    expect(original['truncated'], isFalse);
    if (collaborationIsProjected) {
      expect(source['succeeded'], isTrue);
      expect(original['summaryMatchesCurrent'], isTrue);
      expect(original['resultMatchesCurrent'], isTrue);
      final childMarker = '$marker-child';
      if (_phaseBChildMarker.firstMatch(childMarker)?.end !=
          childMarker.length) {
        throw StateError('Invalid Phase B fixture marker format');
      }
      final expected = sha256.convert(utf8.encode(childMarker)).toString();
      expect(original['summaryChildMarkerSha256'], expected);
    } else {
      final success = _object(source['result'], 'ACP source result')['ok'];
      expect(success, isNotNull);
      final summary = original['summary'];
      final sourceSummary = source['summary'];
      expect(
        summary is String &&
            sourceSummary is String &&
            summary == sourceSummary,
        isTrue,
        reason: 'Original summary differs from current source; text redacted',
      );
      // acp_read serializes the original Rust Result; the current row uses
      // the public lowercase ok/error view.
      expect(
        equals(
          success,
        ).matches(_object(original['result'], 'original ACP result')['Ok'], {}),
        isTrue,
        reason: 'Original result differs from current source',
      );
      expect(
        (summary as String).contains('$marker-child'),
        isTrue,
        reason: 'Child completion marker missing; summary text redacted',
      );
    }
    final run = _object(original['run'], 'original ACP run');
    expect(run['instance'], isPositive);
    expect(run['sequence'], isPositive);
    expect(original['completionSequence'], isPositive);
    expect(cursor, isNotEmpty);
    final close = named('anywork_close_agent').single;
    expect(input(close)['target'], id);
    final closeResult = _collaborationResult(close, 'anywork_close_agent');
    final closed = closeResult.value;
    // AgentCloseOutcome is serialized by pl-tool/collaboration/control.rs;
    // per-member facts are in agents, never flattened into the outcome.
    final errorKey = collaborationIsProjected ? 'errorPresent' : 'error';
    expect(closed.keys, containsAll(['target', 'agents', errorKey]));
    expect(closed['target'], id);
    expect(closed[errorKey], collaborationIsProjected ? false : isNull);
    expect(closed['agents'], isA<List>());
    final closeFacts = closed['agents'] as List;
    expect(closeFacts, hasLength(1), reason: 'Ordinary ACP child close scope');
    final childClosed = _object(closeFacts.single, 'original child close fact');
    expect(childClosed['agentId'], id);
    expect(childClosed['executionClosed'], isTrue);
    return {
      'agentId': id,
      'spawnTaskId': ?spawned.taskId,
      'waitAgentTaskId': ?waitAgentTaskId,
      'closeTaskId': ?closeResult.taskId,
      'profileId': profile,
      'messageSequence': receipt['messageSequence'],
      'generation': original['generation'],
      'run': original['run'],
      'completionSequence': original['completionSequence'],
      'cursor': cursor,
      'executionClosed': childClosed['executionClosed'],
      'childObservedHostToolCalls': childMcp['observedToolCalls'],
    };
  }
}

Map<String, dynamic> _object(dynamic value, String label) {
  if (value is! Map<String, dynamic>) {
    throw StateError('Missing formal $label; unsupported raw payload shape');
  }
  return value;
}
