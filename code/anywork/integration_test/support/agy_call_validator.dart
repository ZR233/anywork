import 'dart:convert';

import 'package:flutter_test/flutter_test.dart';

// One set of business assertions; adapters retain their own real origins.
abstract class AgyCallValidator<C> {
  List<C> named(String name);
  Map<String, dynamic> input(C call);
  dynamic output(C call);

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
    final process = _object(data['value'], 'original process result');
    return {
      'isError': envelope['is_error'],
      'pid': process['pid'],
      'status': process['status'],
      'code': process['code'],
      'signal': process['signal'],
      'cancelRequested': process['cancelRequested'],
      'errorCode': (process['error'] as Map?)?['code'],
    };
  }

  Iterable<C> _waitsFor(String id) =>
      named('anywork_wait')
          .where((call) => (input(call)['taskIds'] as List).contains(id));

  Map<String, dynamic> _taskResult(String id, String status) {
    expect(
      _waitsFor(id).any((call) {
        final result = _object(output(call), 'task wait result');
        return result['timedOut'] == false &&
            (result['tasks'] as List).any(
              (row) =>
                  row is Map && row['taskId'] == id && row['status'] == status,
            );
      }),
      isTrue,
      reason: 'The original wait must observe the terminal $status task',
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
      if (task['status'] != status) continue;
      final result = _object(response['result'], 'immutable task payload page');
      expect(result['format'], 'pl.host.tool-result');
      expect(result['version'], 1);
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
      final process = terminalFacts(response, result);
      expect(process['isError'], status != 'succeeded');
      expect(process['pid'], id);
      return process;
    }
    throw StateError('No original terminal $status payload read for $id');
  }

  String _commandTask(String expectedCommand, {bool interactive = false}) {
    final exec = named('anywork_exec').singleWhere((call) {
      final args = input(call);
      return !args.containsKey('action') && args['command'] == expectedCommand;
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
      request['data'] == '$marker-stdin\n',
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
    for (final forbidden in [
      'modelSelection',
      'writablePaths',
      'reviewTargetAgentId',
      'reviewFeedback',
    ]) {
      expect(args[forbidden], isNull);
    }
    final created = _object(output(spawn), 'spawn result');
    expect(created['messageError'], isNull);
    final receipt = _object(created['receipt'], 'spawn receipt');
    final id = receipt['agentId'] as String;
    expect(receipt['profileId'], profile);
    expect(receipt['messageAccepted'], isTrue);
    final waited = named('anywork_wait_agent')
        .where((call) => input(call)['target'] == id);
    Map<String, dynamic>? original;
    Map<String, dynamic>? current;
    String? cursor;
    for (final call in waited) {
      final value = _object(output(call), 'wait_agent result');
      expect(value['target'], id);
      expect(value['gap'], isFalse);
      final reports = value['reports'] as List;
      if (reports.isEmpty) continue;
      expect(value['timedOut'], isFalse);
      expect(reports, hasLength(1));
      original = _object(reports.single, 'original ACP terminal report');
      current = _object(value['current'], 'current ACP member');
      cursor = value['cursor'] as String;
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
    final success = _object(source['result'], 'ACP source result')['ok'];
    expect(success, isNotNull);
    expect(original!['generation'], isA<String>());
    expect(original['generation'], isNotEmpty);
    expect(original['run'], source['run']);
    expect(original['completionSequence'], source['completionSequence']);
    expect(
      original['summary'] == source['summary'],
      isTrue,
      reason: 'Original summary differs from current source; text redacted',
    );
    // acp_read serializes the original Rust Result; the current row uses its
    // public lowercase ok/error view. Compare the actual payload, not prose.
    expect(
      equals(
        success,
      ).matches(_object(original['result'], 'original ACP result')['Ok'], {}),
      isTrue,
      reason: 'Original result differs from current source',
    );
    expect(original['truncated'], isFalse);
    expect(
      (original['summary'] as String).contains('$marker-child'),
      isTrue,
      reason: 'Child completion marker missing; summary text redacted',
    );
    final run = _object(original['run'], 'original ACP run');
    expect(run['instance'], isPositive);
    expect(run['sequence'], isPositive);
    expect(original['completionSequence'], isPositive);
    expect(cursor, isNotEmpty);
    final close = named('anywork_close_agent')
        .singleWhere((call) => input(call)['target'] == id);
    final closed = _object(output(close), 'close_agent result');
    // AgentCloseOutcome is serialized by pl-tool/collaboration/control.rs;
    // per-member facts are in agents, never flattened into the outcome.
    expect(closed.keys, containsAll(['target', 'agents', 'error']));
    expect(closed['target'], id);
    expect(closed['error'], isNull);
    expect(closed['agents'], isA<List>());
    final closeFacts = closed['agents'] as List;
    expect(closeFacts, hasLength(1), reason: 'Ordinary ACP child close scope');
    final childClosed = _object(closeFacts.single, 'original child close fact');
    expect(childClosed['agentId'], id);
    expect(childClosed['executionClosed'], isTrue);
    return {
      'agentId': id,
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
