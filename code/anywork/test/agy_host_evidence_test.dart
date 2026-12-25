import 'dart:convert';
import 'dart:io';

import 'package:anywork_client/acp_sessions.dart';
import 'package:crypto/crypto.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:path/path.dart' as p;

import 'support/acp_acceptance_fixture.dart' as f;
import '../integration_test/support/agy_host_arguments.dart';
import '../integration_test/support/agy_host_evidence.dart';
import '../integration_test/support/agy_host_trace.dart';

const gui = 4242,
    root = 'agent-123-1',
    child = 'thread-123-2',
    marker = 'ACP284LIVEOK1770000000000A';
const secret = 'SYNTHETIC-SECRET-DO-NOT-EXPORT';
Map<String, dynamic> rec(
  String id,
  String tool,
  Map<String, dynamic> args,
  dynamic value, {
  String caller = root,
  bool error = false,
  int pid = gui,
}) => {
  'kind': 'acp_host_call_result',
  'version': 2,
  'pid': pid,
  'callerAgentId': caller,
  'hostCallId': id,
  'toolId': tool,
  'arguments': args,
  'data': value,
  'content': <Object?>[],
  'isError': error,
};
String frame(Map<String, dynamic> r) =>
    '2026-11-13T21:00:00.123456Z TRACE ThreadId(7) pl_studio_runtime::acp_host_call_evidence: host_mcp_call_result record_json=${jsonEncode(r)}\n';
Future<Directory> home() async {
  final h = await Directory.systemTemp.createTemp('host-evidence-test-');
  addTearDown(() => h.delete(recursive: true));
  await Directory(p.join(h.path, 'studio', 'logs')).create(recursive: true);
  return h;
}

File log(Directory h) => File(p.join(h.path, 'studio', 'logs', 'studio.log'));
AgyHostEvidenceLog reader(Directory h, {int? bytes, int? events}) =>
    AgyHostEvidenceLog(
      home: h,
      guiPid: gui,
      rootCaller: root,
      maxBytes: bytes ?? 32 * 1024 * 1024,
      maxEvents: events ?? 4096,
    );
Future<AgyHostTrace> acp(List<Map<String, dynamic>> rows) async {
  final fixture = await f.Fixture.open();
  return fixture.calls([
    for (final (index, row) in rows.indexed)
      f.tool(
        index,
        id: 'fixture-call-$index',
        name: 'mcp_anywork_${row['toolId']}',
        rawInput: f.raw(
          peerArguments(row['arguments'] as Map<String, dynamic>),
        ),
        rawOutput: const AcpJsonNull(),
      ),
  ]);
}

// Projected records and the peer's arguments come from different sources.
Map<String, dynamic> peerArguments(Map<String, dynamic> projected) {
  final args = Map<String, dynamic>.of(projected);
  if (args.remove('fixtureCommand') case final String kind) {
    args['command'] = agyProcessCommand(kind);
  }
  if (args.remove('stdinBytes') != null) args['data'] = '$marker-stdin\n';
  args.remove('fixtureStdinSha256');
  args.remove('hasNonAcpOptions');
  return args;
}

Map<String, Object?> taskRow(String id, String status, {String? tool}) => {
  'taskId': id,
  'status': status,
  'cancelRequested': status == 'cancelled',
  'toolId': ?tool,
};

Map<String, dynamic> taskRead(
  String id,
  String status,
  Map<String, dynamic> facts,
) => {
  'task': {'taskId': id, 'status': status},
  'archiveErrorPresent': false,
  'result': {
    'format': 'pl.host.tool-result',
    'version': 1,
    'nextCursor': null,
    'totalBytes': 246,
    'contentBytes': 246,
  },
  'terminal': {
    'isError': status != 'succeeded',
    'pid': id,
    'domain': 'workspace',
    'code': null,
    'signal': null,
    'cancelRequested': false,
    'errorCode': null,
    ...facts,
  },
};
void main() {
  test('Host v4 accepts a terminal auto Program without private output', () async {
    const id =
        'task:external:11111111-1111-1111-1111-111111111111:22222222-2222-2222-2222-222222222222';
    final result = {
      'id': id,
      'status': 'succeeded',
      'reason': 'conditionMet',
      'hasOriginalResult': true,
      'eventCount': 1,
      'settledTargetCount': 1,
      'programEvents': [
        {'id': id, 'type': 'task_completed', 'status': 'succeeded'},
      ],
    };
    final record = rec('call', 'anywork_run_code', {
      'sourceBytes': 35,
      'hasClientRequestId': true,
      'mode': null,
      'hasCursor': false,
    }, result)..['version'] = 4;
    final h = await home();
    await log(h).writeAsString(frame(record));
    final calls = await reader(h)
        .observePrograms(root, (calls) => calls.isNotEmpty);
    expect(calls.single.data, result);

    expect(
      () => AgyHostRecord.parse(
        {
          ...record,
          'data': {...result, 'result': secret},
        },
        gui,
        'studio.log',
        1,
      ),
      throwsStateError,
    );
  });

  test('park evidence requires a boolean original result flag', () {
    final data = <String, dynamic>{
      'id': null,
      'status': null,
      'reason': 'parked',
      'eventCount': 0,
      'settledTargetCount': 0,
      'programEvents': [],
    };
    final record = rec('wait', 'anywork_wait', {
      'mode': 'park',
      'until': 'all',
      'taskTargetCount': 1,
      'runTargetCount': null,
      'timeoutMs': null,
      'hasCursor': true,
    }, data)..['version'] = 4;
    AgyHostRecord parse() => AgyHostRecord.parse(record, gui, 'studio.log', 1);
    expect(parse, throwsStateError);
    for (final invalid in [null, 'false', 0]) {
      data['hasOriginalResult'] = invalid;
      expect(parse, throwsStateError);
    }
    data['hasOriginalResult'] = false;
    expect(parse().data, data);
  });

  test('original root counter includes its own query and detects lost or foreign returns', () {
    AgyHostCalls counter(int count, {String actor = root}) => AgyHostCalls([
      AgyHostRecord.parse(
        rec('counter-call', 'anywork_list_agents', {}, [
          {
            'id': actor,
            'hostMcp': {'injected': true, 'observedToolCalls': count},
          },
        ], caller: actor),
        gui,
        'studio.log',
        1,
      ),
    ]);
    expect(counter(7).verifyCallerCounter(root, 7)['observedToolCalls'], 7);
    expect(() => counter(6).verifyCallerCounter(root, 7), throwsStateError);
    expect(
      () => counter(7, actor: child).verifyCallerCounter(root, 7),
      throwsStateError,
    );
  });
  test('legacy reader ignores independent lifecycle evidence', () {
    final start = jsonEncode({
      'kind': 'acp_host_call_start',
      'version': 4,
      'correlation': 'opaque-correlation',
      'origin': root,
      'instance': gui,
      'toolId': 'anywork_wait',
    });
    final terminal = jsonEncode({
      'kind': 'acp_host_call_terminal',
      'version': 4,
      'correlation': 'opaque-correlation',
      'origin': root,
      'instance': gui,
      'toolId': 'anywork_wait',
      'outcome': 'result',
    });
    expect(
      AgyHostEvidenceLog.parseLine(
        'TRACE pl_studio_runtime::acp_host_call_evidence: host_mcp_call_start record_json=$start',
        gui,
        'studio.log',
        1,
      ),
      isNull,
    );
    expect(
      AgyHostEvidenceLog.parseLine(
        'TRACE pl_studio_runtime::acp_host_call_evidence: host_mcp_call_terminal record_json=$terminal',
        gui,
        'studio.log',
        2,
      ),
      isNull,
    );
  });
  test('exact logger header and schema only; trusted top caller cannot be forged by args', () {
    final data = rec('h1', 'anywork_list_tool_tasks', {}, []);
    final parsed = AgyHostEvidenceLog.parseLine(
      frame(data).trimRight(),
      gui,
      'studio.log',
      1,
    )!;
    expect(parsed.caller, root);
    expect(parsed.arguments, isEmpty);
    expect(
      () => AgyHostRecord.parse(
        {
          ...data,
          'arguments': {'callerAgentId': child},
        },
        gui,
        'studio.log',
        1,
      ),
      throwsStateError,
    );
    expect(
      AgyHostEvidenceLog.parseLine(
        'TRACE other: host_mcp_call_result record_json=${jsonEncode(data)}',
        gui,
        'studio.log',
        1,
      ),
      isNull,
    );
    expect(
      () => AgyHostEvidenceLog.parseLine(
        frame(data).trimRight(),
        gui + 1,
        'studio.log',
        1,
      ),
      throwsStateError,
    );
    expect(
      () => AgyHostEvidenceLog.parseLine(
        frame({...data, 'version': 1}).trimRight(),
        gui,
        'studio.log',
        1,
      ),
      throwsStateError,
    );
    expect(
      () => AgyHostEvidenceLog.parseLine(
        frame({...data, 'kind': 'wrong'}).trimRight(),
        gui,
        'studio.log',
        1,
      ),
      throwsStateError,
    );
    expect(
      () => AgyHostEvidenceLog.parseLine(
        frame({...data, 'extra': 'not-schema'}).trimRight(),
        gui,
        'studio.log',
        1,
      ),
      throwsStateError,
    );
    expect(
      () => AgyHostEvidenceLog.parseLine(
        'DEBUG other: pl_studio_runtime::acp_host_call_evidence: host_mcp_call_result record_json=${jsonEncode(data)}',
        gui,
        'studio.log',
        1,
      ),
      throwsStateError,
    );
  });
  test('Host content accepts summary blocks and rejects raw text', () {
    final record = rec('summary', 'anywork_exec', {}, null);
    final summaries = [
      {'contentType': 'text', 'bytes': 15},
      {'contentType': 'image'},
    ];
    final parsed = AgyHostRecord.parse(
      {...record, 'content': summaries},
      gui,
      'studio.log',
      1,
    );
    expect(parsed.content, summaries);
    expect(parsed.diagnostic()['content'], summaries);
    expect(
      () => AgyHostRecord.parse(
        {
          ...record,
          'content': [
            {'contentType': 'text', 'bytes': 15, 'text': secret},
          ],
        },
        gui,
        'studio.log',
        1,
      ),
      throwsStateError,
    );
  });
  test(
    'interleaved callers and duplicate argument multiset have no id pairing',
    () async {
      final h = await home();
      final a = rec('z-host', 'anywork_list_tool_tasks', {}, []),
          b = rec('a-host', 'anywork_list_tool_tasks', {}, []);
      final c = rec('c1', 'anywork_list_tool_tasks', {}, [], caller: child),
          d = rec('c2', 'anywork_list_tool_tasks', {}, [], caller: child);
      await log(h).writeAsString([c, a, d, b].map(frame).join());
      final r = reader(h);
      final calls = await r.matchPhase(
        await acp([a, b]),
        root,
        timeout: Duration.zero,
      );
      expect(calls.records.map((v) => v.hostCallId), ['z-host', 'a-host']);
      expect(
        calls.collectionEvidence!['pairing'],
        'projected argument multiset equality; no ID-to-ID mapping',
      );
      expect(
        () => r.claimChild(child, 2, timeout: Duration.zero),
        throwsStateError,
      );
      r.bindCaller(child);
      expect(
        (await r.claimChild(child, 2)).records.every((v) => v.caller == child),
        isTrue,
      );
      final drain = await r.verifyDrained();
      expect(drain['claimedRecords'], 4);
    },
  );
  test('fake caller in args does not route a root record to child', () async {
    final h = await home();
    final data = rec('h1', 'anywork_list_tool_tasks', {}, []);
    await log(h).writeAsString(frame(data));
    final r = reader(h);
    r.bindCaller(child);
    final t = await acp([
      {
        ...data,
        'arguments': {'callerAgentId': child},
      },
    ]);
    await expectLater(
      r.matchPhase(t, child, timeout: Duration.zero),
      throwsStateError,
    );
    await r.matchPhase(t, root);
    expect((await r.verifyDrained())['claimedRecords'], 1);
  });
  test(
    'missing, extra and mismatched arguments fail rather than guessed pairing',
    () async {
      final a = rec('h1', 'anywork_list_tool_tasks', {'scope': 'turn'}, []),
          b = rec('h2', 'anywork_list_tool_tasks', {'scope': 'turn'}, []);
      final h = await home();
      await log(h).writeAsString(frame(a));
      await expectLater(
        reader(h).matchPhase(await acp([a, b]), root, timeout: Duration.zero),
        throwsStateError,
      );
      await log(h).writeAsString(frame(a) + frame(b));
      await expectLater(
        reader(h).matchPhase(await acp([a]), root, timeout: Duration.zero),
        throwsStateError,
      );
      await log(h).writeAsString(frame(a));
      await expectLater(
        reader(h).matchPhase(
          await acp([
            {
              ...a,
              'arguments': {'scope': 'session'},
            },
          ]),
          root,
          timeout: Duration.zero,
        ),
        throwsStateError,
      );
      final distinctions = <(Map<String, dynamic>, Map<String, dynamic>)>[
        ({'scope': 'turn'}, {}),
        ({}, {'scope': 'session'}),
        ({'toolId': 'anywork_exec'}, {'toolId': 'anywork_wait_agent'}),
      ];
      for (final (hostArgs, peerArgs) in distinctions) {
        final host = rec('strict', 'anywork_list_tool_tasks', hostArgs, []);
        await log(h).writeAsString(frame(host));
        await expectLater(
          reader(h).matchPhase(
            await acp([
              {
                ...host,
                'arguments': {
                  ...peerArgs,
                  'toolSummary': 'PRIVATE_STRICT_SUMMARY',
                },
              },
            ]),
            root,
            timeout: Duration.zero,
          ),
          throwsStateError,
        );
      }
    },
  );
  test('agy string toolSummary projects duplicate MCP arguments without changing raw evidence', () async {
    const summaries = ['PRIVATE_SUMMARY_FIRST', 'PRIVATE_SUMMARY_SECOND'];
    final fixture = await f.Fixture.open();
    final trace = await fixture.calls([
      for (final (index, summary) in summaries.indexed)
        f.tool(
          index,
          id: 'fixture-call-$index',
          name: 'mcp_anywork_anywork_list_tool_tasks',
          rawInput: f.raw({'toolSummary': summary}),
          rawOutput: const AcpJsonNull(),
        ),
    ]);
    final before = trace.calls.map(trace.input).map(jsonEncode).toList();
    final diagnostic = trace.diagnostics(safeCommands: {}, markers: {});
    for (var i = 0; i < trace.calls.length; i++) {
      final call = trace.calls[i];
      expect(trace.input(call), {'toolSummary': summaries[i]});
      expect(trace.mcpArguments(call), isEmpty);
      final projection = diagnostic[i]['agyMcpArgumentsProjection'] as Map;
      expect(projection['origin'], 'agy-acceptance-mcp-arguments');
      expect(projection['hasKnownToolSummary'], isTrue);
      expect(projection['knownToolSummaryType'], 'string');
      expect(projection['arguments'], isEmpty);
      expect(diagnostic[i].containsKey('rawInputFingerprint'), isFalse);
      expect(jsonEncode(diagnostic).contains(summaries[i]), isFalse);
    }

    final h = await home();
    final a = rec('first', 'anywork_list_tool_tasks', {}, []);
    final b = rec('second', 'anywork_list_tool_tasks', {}, []);
    await log(h).writeAsString(frame(a) + frame(b));
    final matched = await reader(h)
        .matchPhase(trace, root, timeout: Duration.zero);
    expect(matched.records, hasLength(2));
    expect(trace.calls.map(trace.input).map(jsonEncode).toList(), before);
    final plain = await acp([a, b]);
    for (final call in plain.calls) {
      expect(plain.mcpArguments(call), plain.input(call));
    }
    expect(
      (await reader(h).matchPhase(plain, root, timeout: Duration.zero)).records,
      hasLength(2),
    );
  });

  test('agy toolSummary rejects non-string metadata without hiding raw diagnostics or matching non-Host tools', () async {
    for (final summary in [
      null,
      7,
      {'secret': 'PRIVATE_METADATA_BODY'},
    ]) {
      final fixture = await f.Fixture.open();
      final args = {'toolSummary': summary};
      final trace = await fixture.calls([
        f.tool(
          0,
          id: 'fixture-call-0',
          name: 'anywork_list_tool_tasks',
          rawInput: f.raw(args),
          rawOutput: const AcpJsonNull(),
        ),
      ]);
      expect(() => trace.mcpArguments(trace.calls.single), throwsStateError);
      expect(trace.input(trace.calls.single), args);
      final diagnostic = trace
          .diagnostics(safeCommands: {}, markers: {})
          .single;
      expect(diagnostic.containsKey('rawInputFingerprint'), isFalse);
      final projection = diagnostic['agyMcpArgumentsProjection'] as Map;
      expect(projection['state'], 'invalid-toolSummary-type');
      expect(projection.containsKey('arguments'), isFalse);
      expect(jsonEncode(diagnostic).contains('PRIVATE_METADATA_BODY'), isFalse);
      final h = await home();
      await log(h)
          .writeAsString(frame(rec('one', 'anywork_list_tool_tasks', {}, [])));
      await expectLater(
        reader(h).matchPhase(trace, root, timeout: Duration.zero),
        throwsStateError,
      );
    }
    final fixture = await f.Fixture.open();
    final nonHost = await fixture.calls([
      f.tool(
        0,
        id: 'fixture-call-0',
        name: 'other_anywork_list_tool_tasks',
        rawInput: f.raw({'toolSummary': 'PRIVATE_OTHER'}),
        rawOutput: const AcpJsonNull(),
      ),
    ]);
    expect(() => nonHost.mcpArguments(nonHost.calls.single), throwsStateError);
    expect(
      nonHost
          .diagnostics(safeCommands: {}, markers: {})
          .single
          .containsKey('agyMcpArgumentsProjection'),
      isFalse,
    );
  });

  test(
    'Host toolSummary always fails as a domain collision for root and child',
    () async {
      for (final caller in [root, child]) {
        for (final summary in [
          null,
          'PRIVATE_SAME_SUMMARY',
          9,
          {'secret': 'PRIVATE_HOST_BODY'},
        ]) {
          final h = await home();
          final host = rec(
            'collision',
            'anywork_list_tool_tasks',
            {'toolSummary': summary},
            [],
            caller: caller,
          );
          await log(h).writeAsString(frame(host));
          final fixture = await f.Fixture.open();
          final peer = await fixture.calls([
            f.tool(
              0,
              id: 'fixture-call-0',
              name: 'anywork_list_tool_tasks',
              rawInput: f.raw(
                summary is String ? {'toolSummary': summary} : {},
              ),
              rawOutput: const AcpJsonNull(),
            ),
          ]);
          await expectLater(
            reader(h).matchPhase(peer, root, timeout: Duration.zero),
            throwsA(
              isA<StateError>().having(
                (error) => error.message,
                'message',
                contains('conflicts'),
              ),
            ),
          );
        }
      }
    },
  );

  test('duplicate Host id across callers and bad complete JSON fail', () async {
    final h = await home();
    final a = rec('same', 'anywork_list_tool_tasks', {}, []);
    await log(h)
        .writeAsString(frame(a) + frame({...a, 'callerAgentId': child}));
    await expectLater(reader(h).read(), throwsStateError);
    await log(h).writeAsString(
      'TRACE pl_studio_runtime::acp_host_call_evidence: host_mcp_call_result record_json={broken}\n',
    );
    await expectLater(reader(h).read(), throwsStateError);
  });
  test('incomplete tail waits, never parses until newline, and drain waits for complete tail', () async {
    final h = await home();
    final a = rec('h1', 'anywork_list_tool_tasks', {}, []);
    await log(h).writeAsString(frame(a).trimRight());
    final r = reader(h);
    await r.read();
    expect(r.pendingTail, isTrue);
    expect(r.diagnostics(), isEmpty);
    await expectLater(
      r.matchPhase(await acp([a]), root, timeout: Duration.zero),
      throwsStateError,
    );
    await log(h).writeAsString('\n', mode: FileMode.append);
    await r.matchPhase(await acp([a]), root);
    await log(h).writeAsString('unfinished', mode: FileMode.append);
    await expectLater(
      r.verifyDrained(timeout: Duration.zero),
      throwsStateError,
    );
    await log(h).writeAsString('\n', mode: FileMode.append);
    expect((await r.verifyDrained())['pendingTail'], isFalse);
  });
  test(
    'numbered rotation retains original records; loss and gaps fail',
    () async {
      final h = await home();
      final a = rec('h1', 'anywork_list_tool_tasks', {}, []),
          b = rec('h2', 'anywork_list_tool_tasks', {}, []);
      await log(h).writeAsString(frame(a));
      final r = reader(h);
      await r.read();
      await log(h).rename('${log(h).path}.1');
      await log(h).writeAsString(frame(b));
      expect(
        (await r.matchPhase(await acp([a, b]), root)).records,
        hasLength(2),
      );
      await File(p.join(log(h).parent.path, 'studio.log.1')).delete();
      await expectLater(r.verifyDrained(), throwsStateError);
      await File(p.join(log(h).parent.path, 'studio.log.2'))
          .writeAsString(frame(a));
      await expectLater(reader(h).read(), throwsStateError);

      await File(p.join(log(h).parent.path, 'studio.log.2')).delete();
      await File('${log(h).path}.8').writeAsString(frame(a));
      await expectLater(reader(h).read(), throwsStateError);
    },
  );
  test(
    'temporary rotation gap is retried without treating it as zero evidence',
    () async {
      final h = await home();
      final a = rec('h1', 'anywork_list_tool_tasks', {}, []);
      await log(h).writeAsString(frame(a));
      final r = reader(h);
      await r.read();
      await log(h).rename('${log(h).path}.1');
      final completingRotation = Future<void>.delayed(
        const Duration(milliseconds: 5),
        () async {
          await log(h).writeAsString('');
        },
      );
      try {
        await r.read();
      } finally {
        await completingRotation;
      }
      expect(
        (await r.matchPhase(await acp([a]), root)).records.single.hostCallId,
        'h1',
      );
      await r.verifyDrained();
    },
  );
  test('missing logs, byte and event caps are hard failures', () async {
    final h = await home();
    expect(
      () => AgyHostEvidenceLog(home: h, guiPid: 0, rootCaller: root),
      throwsStateError,
    );
    expect(() => reader(h, bytes: 0), throwsStateError);
    await expectLater(reader(h).read(), throwsStateError);
    final a = rec('h1', 'anywork_list_tool_tasks', {}, []),
        b = rec('h2', 'anywork_list_tool_tasks', {}, []);
    await log(h).writeAsString(frame(a) + frame(b));
    await expectLater(reader(h, bytes: 8).read(), throwsStateError);
    await expectLater(reader(h, events: 1).read(), throwsStateError);
  });
  test(
    'pending receipts and redacted terminal facts prove STDIN and cancellation',
    () async {
      const stdin = 'task:acp-call-123-1', cancel = 'task:acp-call-123-2';
      var n = 0;
      Map<String, dynamic> row(
        String tool,
        Map<String, dynamic> args,
        dynamic value,
      ) => rec('task-host-${++n}', tool, args, value);
      final rows = [
        row(
          'anywork_exec',
          {
            'fixtureCommand': 'stdin',
            'interactive': true,
            'cwd': '.',
            'timeoutMs': 300000,
          },
          {'taskId': stdin, 'status': 'running'},
        ),
        row('anywork_list_tool_tasks', {}, [taskRow(stdin, 'running')]),
        row(
          'anywork_exec',
          {
            'action': 'write',
            'pid': stdin,
            'stdinBytes': utf8.encode('$marker-stdin\n').length,
            'fixtureStdinSha256': sha256
                .convert(utf8.encode('$marker-stdin\n'))
                .toString(),
          },
          {'writtenBytes': utf8.encode('$marker-stdin\n').length},
        ),
        row(
          'anywork_exec',
          {'action': 'close', 'pid': stdin},
          {'closed': true},
        ),
        row(
          'anywork_wait',
          {
            'taskIds': [stdin],
          },
          {
            'timedOut': false,
            'tasks': [taskRow(stdin, 'succeeded')],
          },
        ),
        row(
          'anywork_get_tool_task',
          {'taskId': stdin, 'resultCursor': 0},
          taskRead(stdin, 'succeeded', {
            'pid': stdin,
            'status': 'exited',
            'code': 0,
            'signal': null,
          }),
        ),
        row(
          'anywork_exec',
          {'fixtureCommand': 'cancel', 'cwd': '.', 'timeoutMs': 300000},
          {'taskId': cancel, 'status': 'running'},
        ),
        row('anywork_list_tool_tasks', {}, [taskRow(cancel, 'running')]),
        row(
          'anywork_cancel_tool_task',
          {'taskId': cancel},
          {'taskId': cancel, 'cancellation': 'requested'},
        ),
        row(
          'anywork_wait',
          {
            'taskIds': [cancel],
          },
          {
            'timedOut': false,
            'tasks': [taskRow(cancel, 'cancelled')],
          },
        ),
        row(
          'anywork_get_tool_task',
          {'taskId': cancel, 'resultCursor': 0},
          taskRead(cancel, 'cancelled', {
            'pid': cancel,
            'status': 'signaled',
            'cancelRequested': true,
            'errorCode': 'cancelled',
          }),
        ),
      ];
      final h = await home();
      await log(h).writeAsString(rows.map(frame).join());
      final r = reader(h);
      final calls = await r.matchPhase(await acp(rows), root);
      calls.verifyGeneratedResults();
      final result = calls.verifyTasks(marker, agyProcessCommand);
      expect(result['stdinTaskId'], stdin);
      expect(result['cancelTaskId'], cancel);
      expect(calls.records.first.hostCallId, isNot(stdin));
      expect(calls.records.first.content, isEmpty);
      for (final (index, key, value) in [
        (0, 'command', '${agyProcessCommand('stdin')}\n$secret'),
        (2, 'data', 'ACP284LIVEOK1770000000001A-stdin\n'),
      ]) {
        final peerArgs = peerArguments(
          rows[index]['arguments'] as Map<String, dynamic>,
        )..[key] = value;
        await expectLater(
          reader(h).matchPhase(
            await acp([
              for (final (i, row) in rows.indexed)
                if (i == index) {...row, 'arguments': peerArgs} else row,
            ]),
            root,
            timeout: Duration.zero,
          ),
          throwsStateError,
        );
      }
      expect(
        calls.diagnostics().any(
          (d) =>
              d['toolId'] == 'anywork_get_tool_task' &&
              (d['data'] as Map)['archiveErrorPresent'] == false,
        ),
        isTrue,
      );

      final finalRead = rows.last['data'] as Map<String, dynamic>;
      final page = finalRead['result'] as Map<String, dynamic>;
      final terminal = finalRead['terminal'] as Map<String, dynamic>;
      for (final altered in [
        null,
        {...finalRead, 'archiveErrorPresent': true},
        {
          ...finalRead,
          'result': {...page, 'nextCursor': 245},
        },
        {
          ...finalRead,
          'result': {...page, 'contentBytes': 245},
        },
        {...finalRead, 'terminal': null},
        {
          ...finalRead,
          'terminal': {...terminal, 'isError': false},
        },
        {
          ...finalRead,
          'terminal': {...terminal, 'pid': stdin},
        },
        {
          ...finalRead,
          'terminal': {...terminal, 'errorCode': 'timed_out'},
        },
      ]) {
        final invalid = AgyHostCalls([
          ...calls.records.take(rows.length - 1),
          AgyHostRecord.parse(
            {...rows.last, 'data': altered},
            gui,
            'studio.log',
            rows.length,
          ),
        ]);
        expect(
          () => invalid.verifyTasks(marker, agyProcessCommand),
          throwsA(anyOf(isA<TestFailure>(), isA<StateError>())),
        );
      }
      expect(
        () => AgyHostRecord.parse(
          {
            ...rows.last,
            'data': {
              ...finalRead,
              'result': {...page, 'content': secret},
            },
          },
          gui,
          'studio.log',
          rows.length,
        ),
        throwsStateError,
      );
      await r.verifyDrained();
    },
  );
  test('original child report uses real spawn result caller, not args, with interleaving', () async {
    const childMarker = 'ACP284LIVEOK1770000000000B';
    final run = {'instance': 1, 'sequence': 1};
    final report = {
      'generation': 'g1',
      'run': run,
      'completionSequence': 1,
      'truncated': false,
      'summaryMatchesCurrent': true,
      'resultMatchesCurrent': true,
      'summaryChildMarkerSha256': sha256
          .convert(utf8.encode('$childMarker-child'))
          .toString(),
    };
    final rows = [
      rec('r1', 'anywork_list_agent_profiles', {}, null),
      rec(
        'r2',
        'anywork_spawn_agent',
        {'profileId': agyChildProfile, 'hasNonAcpOptions': false},
        {
          'agentId': child,
          'profileId': agyChildProfile,
          'messageAccepted': true,
          'messageSequence': 1,
        },
      ),
      rec(
        'r3',
        'anywork_wait_agent',
        {'target': child},
        {
          'target': child,
          'gap': false,
          'timedOut': false,
          'reports': [report],
          'current': {
            'id': child,
            'parentId': root,
            'backend': 'acp',
            'activeRun': null,
            'hostMcp': {'injected': true, 'observedToolCalls': 2},
            'lastCompleted': {
              'run': run,
              'completionSequence': 1,
              'succeeded': true,
            },
          },
          'cursor': 'cursor-original',
        },
      ),
      rec(
        'r4',
        'anywork_close_agent',
        {'target': child},
        {
          'target': child,
          'agents': [
            {'agentId': child, 'executionClosed': true},
          ],
          'errorPresent': false,
        },
      ),
    ];
    final originalSpawn = rows[1];
    expect(
      () => AgyHostRecord.parse(
        {
          ...originalSpawn,
          'data': {
            ...originalSpawn['data'] as Map<String, dynamic>,
            'profileId': 'acp-child',
          },
        },
        gui,
        'studio.log',
        1,
      ),
      throwsStateError,
    );
    final children = [
      rec('c1', 'anywork_exec', {}, {
        'taskId': 'task:acp-call-123-7',
        'status': 'running',
      }, caller: child),
      rec('c2', 'anywork_write_file', {}, null, caller: child),
    ];
    final h = await home();
    await log(h).writeAsString(
      [
        rows[0],
        children[0],
        rows[1],
        children[1],
        ...rows.skip(2),
      ].map(frame).join(),
    );
    final r = reader(h);
    final calls = await r.matchPhase(await acp(rows), root);
    final actual = calls.verifyChild(agyChildProfile, childMarker, root);
    expect(actual['agentId'], child);
    r.bindCaller(actual['agentId'] as String);
    final owned = await r.claimChild(
      actual['agentId'] as String,
      actual['childObservedHostToolCalls'] as int,
    );
    owned.verifyGeneratedResults();
    await r.verifyDrained();
    final outcome = rows.last['data'] as Map<String, dynamic>;
    final fact = (outcome['agents'] as List).single as Map<String, dynamic>;
    for (final invalid in [
      {'agentId': child, 'executionClosed': true},
      {...outcome, 'target': 'thread-123-9'},
      {...outcome, 'agents': []},
      {
        ...outcome,
        'agents': [
          {...fact, 'agentId': 'thread-123-9'},
        ],
      },
      {
        ...outcome,
        'agents': [
          {...fact, 'executionClosed': false},
        ],
      },
      {...outcome, 'errorPresent': true},
    ]) {
      AgyHostCalls invalidCalls() => AgyHostCalls([
        for (var i = 0; i < rows.length; i++)
          AgyHostRecord.parse(
            i == rows.length - 1 ? {...rows[i], 'data': invalid} : rows[i],
            gui,
            'studio.log',
            i + 1,
          ),
      ]);
      expect(
        () => invalidCalls().verifyChild(agyChildProfile, childMarker, root),
        throwsA(anyOf(isA<TestFailure>(), isA<StateError>())),
      );
    }
    expect(
      () => AgyHostRecord.parse(
        {
          ...rows[2],
          'data': {
            ...(rows[2]['data'] as Map<String, dynamic>),
            'reports': [
              {...report, 'summary': secret},
            ],
          },
        },
        gui,
        'studio.log',
        1,
      ),
      throwsStateError,
    );
  });
  test(
    'pending spawn, wait and close use their own complete original pages',
    () async {
      const spawnId = 'task:acp-call-123-3',
          reportId = 'task:acp-call-123-4',
          observerId = 'task:acp-call-123-5';
      const spawn = 'anywork_spawn_agent', waitAgent = 'anywork_wait_agent';
      const childMarker = 'ACP284LIVEOK1770000000000B';
      const run = {'instance': 2, 'sequence': 1};
      final markerDigest = sha256
          .convert(utf8.encode('$childMarker-child'))
          .toString();
      final spawnValue = {
        'agentId': child,
        'profileId': agyChildProfile,
        'messageAccepted': true,
        'messageSequence': null,
      };
      final report = {
        'generation': 'generation-original',
        'run': run,
        'completionSequence': 3,
        'truncated': false,
        'summaryMatchesCurrent': true,
        'resultMatchesCurrent': true,
        'summaryChildMarkerSha256': markerDigest,
      };
      final current = {
        'id': child,
        'parentId': root,
        'backend': 'acp',
        'activeRun': null,
        'hostMcp': {'injected': true, 'observedToolCalls': 2},
        'lastCompleted': {
          'run': run,
          'completionSequence': 3,
          'succeeded': true,
        },
      };
      final waitValue = {
        'target': child,
        'gap': false,
        'timedOut': false,
        'cursor': 'cursor-original',
        'reports': [report],
        'current': current,
      };
      Map<String, Object?> task(String id, String tool) => {
        'taskId': id,
        'status': 'succeeded',
        'toolId': tool,
      };
      const page = {
        'format': 'pl.host.tool-result',
        'version': 1,
        'nextCursor': null,
        'totalBytes': 640,
        'contentBytes': 640,
      };
      Map<String, dynamic> archived(
        String id,
        String tool,
        Map<String, Object?> value,
      ) => {
        'task': task(id, tool),
        'archiveErrorPresent': false,
        'result': page,
        'terminal': {'isError': false, 'value': value},
      };
      final archivedReport = archived(reportId, waitAgent, waitValue);
      final rows = [
        rec('r1', 'anywork_list_agent_profiles', {}, null),
        rec(
          'r2',
          spawn,
          {'profileId': agyChildProfile, 'hasNonAcpOptions': false},
          {'taskId': spawnId, 'status': 'running'},
        ),
        rec(
          'r3',
          'anywork_wait',
          {
            'taskIds': [spawnId],
          },
          {
            'timedOut': false,
            'tasks': [taskRow(spawnId, 'succeeded', tool: spawn)],
          },
        ),
        rec('r4', 'anywork_get_tool_task', {
          'taskId': spawnId,
          'resultCursor': 0,
        }, archived(spawnId, spawn, spawnValue)),
        rec(
          'r5',
          waitAgent,
          {'target': child},
          {'taskId': reportId, 'status': 'running'},
        ),
        rec(
          'r6',
          'anywork_wait',
          {
            'taskIds': [reportId],
          },
          {'taskId': observerId, 'status': 'running'},
        ),
        rec(
          'r7',
          'anywork_get_tool_task',
          {'taskId': reportId},
          {'task': task(reportId, waitAgent), 'archiveErrorPresent': false},
        ),
        rec('r8', 'anywork_get_tool_task', {
          'taskId': reportId,
          'resultCursor': 0,
        }, archivedReport),
        rec(
          'r9',
          'anywork_close_agent',
          {'target': child},
          {
            'target': child,
            'agents': [
              {'agentId': child, 'executionClosed': true},
            ],
            'errorPresent': false,
          },
        ),
      ];
      final children = [
        rec('c1', 'anywork_exec', {}, null, caller: child),
        rec('c2', 'anywork_apply_patch', {}, null, caller: child),
      ];
      final h = await home();
      await log(h).writeAsString(
        [...rows.take(5), ...children, ...rows.skip(5)].map(frame).join(),
      );
      final r = reader(h);
      final calls = await r.matchPhase(await acp(rows), root);
      final verified = calls.verifyChild(agyChildProfile, childMarker, root);
      expect(verified['spawnTaskId'], spawnId);
      expect(verified['waitAgentTaskId'], reportId);
      expect(verified.containsKey('closeTaskId'), isFalse);
      expect(verified['executionClosed'], isTrue);
      expect(verified['cursor'], 'cursor-original');
      expect(verified['agentId'], child);
      r.bindCaller(verified['agentId'] as String);
      (await r.claimChild(
        child,
        verified['childObservedHostToolCalls'] as int,
      )).verifyGeneratedResults();
      await r.verifyDrained();

      AgyHostCalls projected(List<Map<String, dynamic>> events) =>
          AgyHostCalls([
            for (final (index, event) in events.indexed)
              AgyHostRecord.parse(event, gui, 'studio.log', index + 1),
          ]);
      const closeAgent = 'anywork_close_agent';
      const closeId = 'task:acp-call-123-8';
      final closeValue = rows.last['data'] as Map<String, dynamic>;
      final closePending = {
        ...rows.last,
        'data': {'taskId': closeId, 'status': 'running'},
      };
      final closeWait = rec(
        'r10',
        'anywork_wait',
        {
          'taskIds': [closeId],
        },
        {
          'timedOut': false,
          'tasks': [taskRow(closeId, 'succeeded', tool: closeAgent)],
        },
      );
      final closeRead = rec('r11', 'anywork_get_tool_task', {
        'taskId': closeId,
        'resultCursor': 0,
      }, archived(closeId, closeAgent, closeValue));
      final closePhase = [
        ...rows.take(rows.length - 1),
        closePending,
        closeWait,
      ];
      final pendingClosed = projected([...closePhase, closeRead])
          .verifyChild(agyChildProfile, childMarker, root);
      expect(pendingClosed['closeTaskId'], closeId);
      expect(pendingClosed['agentId'], child);
      expect(pendingClosed['executionClosed'], isTrue);
      for (final (label, trailing) in [
        ('wait with no original page', <Map<String, dynamic>>[]),
        ('replayed close', [closeRead, closePending]),
        (
          'observer page in place of close',
          [
            {
              ...closeRead,
              'data': archived(observerId, closeAgent, closeValue),
            },
          ],
        ),
        for (final (label, value) in [
          ('different target', {...closeValue, 'target': 'thread-123-9'}),
          ('close reported an error', {...closeValue, 'errorPresent': true}),
          ('private close error body', {...closeValue, 'error': secret}),
          (
            'different closed member',
            {
              ...closeValue,
              'agents': [
                {'agentId': 'thread-123-9', 'executionClosed': true},
              ],
            },
          ),
          (
            'extra closed member',
            {
              ...closeValue,
              'agents': [
                ...(closeValue['agents'] as List),
                {'agentId': 'thread-123-9', 'executionClosed': true},
              ],
            },
          ),
          (
            'member still running',
            {
              ...closeValue,
              'agents': [
                {'agentId': child, 'executionClosed': false},
              ],
            },
          ),
        ])
          (
            label,
            [
              {...closeRead, 'data': archived(closeId, closeAgent, value)},
            ],
          ),
        (
          'incomplete close page',
          [
            {
              ...closeRead,
              'data': {
                ...archived(closeId, closeAgent, closeValue),
                'result': {...page, 'nextCursor': 640},
              },
            },
          ],
        ),
      ]) {
        expect(
          () =>
              projected([...closePhase, ...trailing])
                  .verifyChild(agyChildProfile, childMarker, root),
          throwsA(anyOf(isA<TestFailure>(), isA<StateError>())),
          reason: label,
        );
      }
      expect(
        () => projected([
          {
            ...rows[3],
            'data': archived(spawnId, spawn, {
              ...spawnValue,
              'profileId': 'acp-child',
            }),
          },
        ]),
        throwsStateError,
      );
      for (final (label, altered) in [
        (
          'observer page in place of original',
          archived(observerId, waitAgent, waitValue),
        ),
        ('wrong operation', archived(reportId, spawn, spawnValue)),
        (
          'incomplete page',
          {
            ...archivedReport,
            'result': {...page, 'nextCursor': 640},
          },
        ),
        ('archive failed', {...archivedReport, 'archiveErrorPresent': true}),
        (
          'original tool error',
          {
            ...archivedReport,
            'terminal': {'isError': true, 'value': waitValue},
          },
        ),
        (
          'marker missing',
          archived(reportId, waitAgent, {
            ...waitValue,
            'reports': [
              {...report, 'summaryChildMarkerSha256': null},
            ],
          }),
        ),
        (
          'summary differs',
          archived(reportId, waitAgent, {
            ...waitValue,
            'reports': [
              {...report, 'summaryMatchesCurrent': false},
            ],
          }),
        ),
        (
          'result differs',
          archived(reportId, waitAgent, {
            ...waitValue,
            'reports': [
              {...report, 'resultMatchesCurrent': false},
            ],
          }),
        ),
        (
          'wrong parent',
          archived(reportId, waitAgent, {
            ...waitValue,
            'current': {...current, 'parentId': 'other'},
          }),
        ),
      ]) {
        final invalid = projected([
          ...rows.take(7),
          {...rows[7], 'data': altered},
          rows.last,
        ]);
        expect(
          () => invalid.verifyChild(agyChildProfile, childMarker, root),
          throwsA(isA<TestFailure>()),
          reason: label,
        );
      }
      for (final invalid in [
        [
          ...rows.take(7),
          rows.last,
        ], // status-only read cannot stand in for the full page
        [
          ...rows.take(5),
          ...rows.skip(6),
        ], // missing the original agent wait observation
        [
          ...rows,
          {...rows[1], 'hostCallId': 'replayed-spawn'},
        ],
        [
          ...rows,
          {...rows[4], 'hostCallId': 'replayed-agent-wait'},
        ],
      ]) {
        expect(
          () =>
              projected(invalid)
                  .verifyChild(agyChildProfile, childMarker, root),
          throwsA(anyOf(isA<TestFailure>(), isA<StateError>())),
        );
      }
      expect(
        () => calls.verifyChild(
          agyChildProfile,
          'ACP284LIVEOK1770000000000_B',
          root,
        ),
        throwsA(
          isA<StateError>().having(
            (error) => error.message,
            'reason',
            'Invalid Phase B fixture marker format',
          ),
        ),
      );
      for (final invalidReport in [
        {...report, 'summary': secret},
        {...report}..remove('summaryMatchesCurrent'),
        {...report}..remove('resultMatchesCurrent'),
        {
          ...report,
          'summaryChildMarkerSha256': [secret],
        },
        {
          ...report,
          'summaryChildMarkerSha256': [markerDigest, markerDigest],
        },
        {
          ...report,
          'summaryChildMarkerSha256': [
            for (var index = 0; index < 9; index++)
              index.toRadixString(16).padLeft(64, '0'),
          ],
        },
      ]) {
        expect(
          () => projected([
            {
              ...rows[7],
              'data': archived(reportId, waitAgent, {
                ...waitValue,
                'reports': [invalidReport],
              }),
            },
          ]),
          throwsStateError,
        );
      }
    },
  );

  test(
    'C task remains running at exact 1ms observation under same validator',
    () async {
      final rows = [
        rec(
          's1',
          'anywork_exec',
          {'fixtureCommand': 'shutdown', 'cwd': '.', 'timeoutMs': 300000},
          {'taskId': 'task:acp-call-123-6', 'status': 'running'},
        ),
        rec('s2', 'anywork_list_tool_tasks', {}, [
          taskRow('task:acp-call-123-6', 'running'),
        ]),
        rec(
          's3',
          'anywork_wait',
          {
            'taskIds': ['task:acp-call-123-6'],
            'timeoutMs': 1,
          },
          {
            'timedOut': true,
            'tasks': [taskRow('task:acp-call-123-6', 'running')],
          },
        ),
      ];
      final h = await home();
      await log(h).writeAsString(rows.map(frame).join());
      final r = reader(h);
      final calls = await r.matchPhase(await acp(rows), root);
      expect(
        calls.verifyShutdown(
          agyProcessCommand('shutdown'),
        )['statusAtRootCompletion'],
        'running',
      );
      await r.verifyDrained();
    },
  );
  test(
    'Host v2 rejects arbitrary result, command, cwd or credentials',
    () async {
      final data = rec(
        'private-host',
        'anywork_exec',
        {'cwd': '.'},
        null,
        error: true,
      );
      final accepted = AgyHostRecord.parse(data, gui, 'studio.log', 1);
      expect(
        AgyHostCalls([accepted]).verifyGeneratedResults,
        throwsA(isA<TestFailure>()),
      );
      for (final invalid in [
        {
          ...data,
          'data': {'stdout': secret},
        },
        {
          ...data,
          'arguments': {'command': secret},
        },
        {
          ...data,
          'arguments': {'cwd': '/private/$secret'},
        },
        {
          ...data,
          'arguments': {'domain': secret},
        },
        {
          ...data,
          'arguments': {
            'env': {'TOKEN': secret},
          },
        },
        {
          ...data,
          'toolId': 'anywork_unknown',
          'arguments': {},
          'data': {'value': secret},
          'isError': false,
        },
      ]) {
        expect(
          () => AgyHostRecord.parse(invalid, gui, 'studio.log', 1),
          throwsStateError,
        );
      }
      final h = await home();
      await log(h).writeAsString(frame(data));
      final r = reader(h);
      final calls = await r.matchPhase(
        await acp([
          {
            ...data,
            'arguments': {
              'cwd': '.',
              'command': secret,
              'env': {'TOKEN': secret},
            },
          },
        ]),
        root,
      );
      expect(calls.records.single.arguments, {'cwd': '.'});
      expect(jsonEncode(calls.diagnostics()).contains(secret), isFalse);
    },
  );
  test(
    'unclaimed late calls and changed content after claim fail final drain',
    () async {
      final h = await home();
      final a = rec('h1', 'anywork_list_tool_tasks', {}, []),
          b = rec('h2', 'anywork_list_tool_tasks', {}, [], caller: 'foreign');
      await log(h).writeAsString(frame(a));
      final r = reader(h);
      await r.matchPhase(await acp([a]), root);
      await log(h).writeAsString(frame(b), mode: FileMode.append);
      await expectLater(r.verifyDrained(), throwsStateError);

      final changedHome = await home();
      await log(changedHome).writeAsString(frame(a));
      final changedReader = reader(changedHome);
      await changedReader.matchPhase(await acp([a]), root);
      await log(changedHome).writeAsString(
        frame({
          ...a,
          'data': [taskRow('task:acp-call-123-6', 'running')],
        }),
      );
      await expectLater(changedReader.verifyDrained(), throwsStateError);
    },
  );
}
