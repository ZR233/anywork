import 'dart:async';
import 'dart:convert';

import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_test/flutter_test.dart';

import 'support/acp_acceptance_fixture.dart';
import '../integration_test/support/agy_submission_evidence.dart';
import '../integration_test/support/agy_host_trace.dart';
import '../integration_test/support/agy_load_only.dart';

const prompt = 'question\n保持空白 ';
const secret = 'SYNTHETIC-HOST-INSTRUCTIONS-DO-NOT-EXPORT';
const echoId = AcpMessageId('fixture-formal-echo');
void main() {
  _defineLoadOnlyTests();
  _defineToolContentTests();
  test('one real send keeps literal input and later display evidence', () async {
    final f = await Fixture.open(
      replay: 'older stage',
      promptEntryIndices: [1],
    );
    final capture = AgySubmissionEvidence(
      expectedPrompt: prompt,
      composerTextBeforeClick: prompt,
      draftTextBeforeClick: prompt,
      before: f.owner.state,
    );
    final watch = f.owner.source.watch(capture.observe);
    addTearDown(watch.cancel);

    await f.owner.send(const [AcpTextContentView(text: prompt)]);
    final request =
        f.port.calls.singleWhere((call) => call.$1 == 'prompt').$2
            as AcpPromptRequestView;
    expect((request.content.single as AcpTextContentView).text, prompt);
    final submittedState = await f.owner.source.waitFor(
      (state) => state.content.length == 2,
    );
    final submitted = submittedState.content[1] as AcpConversationMessageItem;
    expect(
      (submitted.chunks.single.content as AcpTextContentView).text,
      prompt,
    );
    final beforeEcho = capture.diagnostics();
    final exactInput = {
      'text': {
        'utf16Length': 14,
        'utf8Bytes': 22,
        'sha256':
            '90fd0b5b9cd930f0d7fd236ed15c0e5ec03d624edcbaa8c14c32b143e16ab28b',
      },
      'equalsExpectedText': true,
      'firstDifferenceUtf16': null,
    };
    expect(beforeEcho['composerTextBeforeClick'], exactInput);
    expect(beforeEcho['draftTextBeforeClick'], exactInput);

    push(f.source, entryPage([user(2, '$secret\n', echoId)]));
    push(f.source, entryPage([user(2, 'question\n', echoId)]));
    push(f.source, entryPage([user(2, '保持空白 ', echoId)]));
    final echoedState = await f.owner.source.waitFor(
      (state) =>
          state.content.length == 3 &&
          (state.content[2] as AcpConversationMessageItem).chunks.length == 3,
    );
    expect(echoedState.content[1], same(submitted));
    capture.verify();
    final after = capture.diagnostics();
    expect(
      after['composerTextBeforeClick'],
      beforeEcho['composerTextBeforeClick'],
    );
    expect(after['draftTextBeforeClick'], beforeEcho['draftTextBeforeClick']);
    expect(after['sendPendingRises'], 1);
    final displayed = (after['displayedUserEntries'] as List).cast<Map>();
    expect(displayed.map((entry) => entry['index']), [1, 2]);
    expect(displayed.first['equalsExpectedText'], isTrue);
    expect(displayed.last['equalsExpectedText'], isFalse);
    expect(displayed.last['firstDifferenceUtf16'], 0);
    expect(displayed.last['chunks'], hasLength(3));
    final encoded = jsonEncode(after);
    expect(encoded.contains(secret), isFalse);
    expect(encoded.contains('question'), isFalse);
    expect(encoded.contains('保持空白'), isFalse);
  });
  test('later matching display cannot repair wrong pre-click text', () async {
    final trimmed = prompt.trimRight();
    for (final (composerText, draftText, differentInput) in [
      (trimmed, prompt, 'Composer'),
      (prompt, trimmed, 'Draft'),
    ]) {
      final f = await Fixture.open(promptEntryIndices: [0]);
      final capture = AgySubmissionEvidence(
        expectedPrompt: prompt,
        composerTextBeforeClick: composerText,
        draftTextBeforeClick: draftText,
        before: f.owner.state,
      );
      final watch = f.owner.source.watch(capture.observe);
      addTearDown(watch.cancel);
      final mismatch = throwsA(
        isA<StateError>().having(
          (error) => error.message,
          'message',
          contains('$differentInput text before click differs'),
        ),
      );
      expect(capture.verifyInput, mismatch);
      await f.owner.send([AcpTextContentView(text: draftText)]);
      push(f.source, entryPage([user(1, prompt, echoId)]));
      await f.owner.source.waitFor((state) => state.content.length == 2);
      final diagnostics = capture.diagnostics();
      expect(diagnostics['sendPendingRises'], 1);
      final displayed = diagnostics['displayedUserEntries'] as List;
      expect(displayed.last['equalsExpectedText'], isTrue);
      expect(capture.verify, mismatch);
    }
  });
  test('one send supports a single display entry extended in place', () async {
    final f = await Fixture.open(promptEntryIndices: [0]);
    final capture = AgySubmissionEvidence(
      expectedPrompt: prompt,
      composerTextBeforeClick: prompt,
      draftTextBeforeClick: prompt,
      before: f.owner.state,
    );
    final watch = f.owner.source.watch(capture.observe);
    addTearDown(watch.cancel);
    final admission = Completer<void>();
    f.port.promptAdmission = admission;
    final send = f.owner.send(const [AcpTextContentView(text: prompt)]);
    try {
      expect(f.owner.state.sendPending, isTrue);
      expect(capture.diagnostics()['displayedUserEntries'], isEmpty);
      capture.verify();
      await f.owner.source.waitFor((state) => state.content.isNotEmpty);
      push(
        f.source,
        entryPage([
          message(
            0,
            part: 0,
            kind: AcpEntryKindView.user,
            content: const [AcpTextContentView(text: secret)],
          ),
        ]),
      );
      await f.owner.source.waitFor(
        (state) =>
            (state.content.single as AcpConversationMessageItem)
                .chunks
                .length ==
            2,
      );
      capture.verify();
      final diagnostics = capture.diagnostics();
      final displayed = (diagnostics['displayedUserEntries'] as List).single;
      expect(displayed['index'], 0);
      expect(displayed['equalsExpectedText'], isFalse);
      expect(displayed['chunks'], hasLength(2));
      expect(diagnostics['sendPendingRises'], 1);
      expect(jsonEncode(diagnostics).contains(secret), isFalse);
    } finally {
      admission.complete();
      await send;
    }
  });
  test(
    'matching displayed entries without a send leave the count at zero',
    () async {
      final f = await Fixture.open(replay: prompt);
      final capture = AgySubmissionEvidence(
        expectedPrompt: prompt,
        composerTextBeforeClick: prompt,
        draftTextBeforeClick: prompt,
        before: f.owner.state,
      );
      final watch = f.owner.source.watch(capture.observe);
      addTearDown(watch.cancel);
      expect(capture.verify, throwsStateError);
      push(f.source, entryPage([user(1, prompt, echoId)]));
      await f.owner.source.waitFor((state) => state.content.length == 2);
      expect(f.port.calls.map((call) => call.$1), ['open']);
      expect(capture.verify, throwsStateError);
      final diagnostics = capture.diagnostics();
      expect(diagnostics['sendPendingRises'], 0);
      final displayed = (diagnostics['displayedUserEntries'] as List).single;
      expect(displayed['index'], 1);
      expect(displayed['equalsExpectedText'], isTrue);
    },
  );
  test(
    'a second real send in one phase fails without replacing input evidence',
    () async {
      final f = await Fixture.open(promptEntryIndices: [0, 1]);
      final capture = AgySubmissionEvidence(
        expectedPrompt: prompt,
        composerTextBeforeClick: prompt,
        draftTextBeforeClick: prompt,
        before: f.owner.state,
      );
      final failures = <StateError>[];
      final watch = f.owner.source.watch((state) {
        try {
          capture.observe(state);
        } on StateError catch (error) {
          failures.add(error);
        }
      });
      addTearDown(watch.cancel);
      final firstRun = await f.owner.send(const [
        AcpTextContentView(text: prompt),
      ]);
      capture.verify();
      expect(failures, isEmpty);
      final first = capture.diagnostics();
      await f.complete();
      final secondRun = await f.owner.send(const [
        AcpTextContentView(text: prompt),
      ]);
      expect(secondRun, isNot(firstRun));
      await f.owner.source.waitFor((state) => state.content.length == 2);
      expect(
        failures.single.message,
        'More than one Client sendPending rise in one phase',
      );
      expect(capture.verify, throwsStateError);
      final after = capture.diagnostics();
      expect(
        after['composerTextBeforeClick'],
        first['composerTextBeforeClick'],
      );
      expect(after['draftTextBeforeClick'], first['draftTextBeforeClick']);
      expect(after['sendPendingRises'], 2);
    },
  );
  test('only exact raw namespace mapping; title and arbitrary service prefixes cannot impersonate', () async {
    final f = await Fixture.open();
    final names = <String?>[
      'anywork_exec',
      'mcp_anywork_anywork_exec',
      'mcp_other_anywork_exec',
      'prefix_anywork_exec',
      'mcp_anywork_mcp_anywork_anywork_exec',
      null,
    ];
    final trace = await f.calls([
      for (final (index, name) in names.indexed)
        tool(
          index,
          id: 'fixture-call-$index',
          name: name,
          title: 'anywork_exec',
          rawInput: raw({}),
          rawOutput: raw({}),
        ),
    ]);
    expect(trace.named('anywork_exec'), hasLength(2));
    final verified = trace.verifyCompletedHostCalls();
    expect(verified, hasLength(2));
    expect(
      verified.map((v) => v['canonicalName']),
      everyElement('anywork_exec'),
    );
    expect(verified.map((v) => v['name']), names.take(2));
    expect(
      AgyHostTrace.canonicalName('mcp_anywork_anywork_mcp_anywork_x'),
      'anywork_mcp_anywork_x',
    );
    final diagnostics = trace.diagnostics(safeCommands: {}, markers: {});
    expect(
      diagnostics
          .take(2)
          .every((r) => r.containsKey('agyMcpArgumentsProjection')),
      isTrue,
    );
    expect(
      diagnostics
          .skip(2)
          .every(
            (r) =>
                !r.containsKey('agyMcpArgumentsProjection') &&
                r['canonicalName'] == null,
          ),
      isTrue,
    );
  });
  test('formal ACP output preserves task/report identity and diagnostics omit arbitrary payloads', () async {
    final f = await Fixture.open();
    final payload = {
      'taskId': 'task:fixture',
      'targetTaskId': 'task:target',
      'reports': [
        {
          'generation': 'generation-fixture',
          'run': {'instance': 1, 'sequence': 2},
          'completionSequence': 3,
          'summary': secret,
          'result': {
            'Ok': {'stopReason': 'endTurn'},
          },
          'truncated': false,
        },
      ],
      'cursor': 'cursor-fixture',
      'stdout': secret,
      'stderr': {'content': secret},
      'data': secret,
      'env': {'TOKEN': secret},
      'authorization': secret,
      'capability': secret,
      'url': 'https://secret.invalid/token',
    };
    final trace = await f.calls([
      tool(
        0,
        id: 'fixture-call-0',
        name: 'mcp_anywork_anywork_wait_agent',
        rawInput: raw({'target': 'child-fixture', 'after': 'cursor-before'}),
        rawOutput: raw({'structuredContent': payload, 'isError': false}),
      ),
    ]);
    final d = trace.diagnostics(safeCommands: {}, markers: {}).single;
    expect(d.containsKey('rawOutput'), isFalse);
    final output = trace.output(trace.calls.single) as Map;
    expect(output['taskId'], 'task:fixture');
    expect(output['targetTaskId'], 'task:target');
    expect(output['cursor'], 'cursor-fixture');
    final report = (output['reports'] as List).single as Map;
    expect(report['generation'], 'generation-fixture');
    expect(report['run'], {'instance': 1, 'sequence': 2});
    expect(report['completionSequence'], 3);
    expect(jsonEncode(d).contains(secret), isFalse);
    expect(jsonEncode(d).contains('secret.invalid'), isFalse);
    expect(
      equals(payload).matches(output, {}),
      isTrue,
      reason: 'Reading formal ACP output preserves the entire peer payload',
    );
  });
  test('unknown provider wrapper stays opaque instead of recursively supplying a receipt', () async {
    final f = await Fixture.open();
    final trace = await f.calls([
      tool(
        0,
        id: 'fixture-call-0',
        name: 'mcp_anywork_anywork_exec',
        rawInput: raw({'command': 'fixture-stdin'}),
        rawOutput: raw({
          'mystery': {
            'structuredContent': {'taskId': 'task:fixture'},
          },
        }),
      ),
    ]);
    expect(trace.output(trace.calls.single), {
      'mystery': {
        'structuredContent': {'taskId': 'task:fixture'},
      },
    });
  });
}

const marker = 'PROBE_A';
AcpToolContentView text(String s) =>
    AcpToolContentView(content: AcpTextContentView(text: s));
Map<String, dynamic> call(
  dynamic output, {
  String name = 'anywork_exec',
  List<AcpToolCallContentView>? blocks,
  AcpJsonValue? raw,
}) => {
  'name': name,
  'input': {
    'command': 'probe-stdin',
    'interactive': true,
    'cwd': '.',
    'timeoutMs': 300000,
  },
  'blocks':
      blocks ??
      [
        text(jsonEncode({'structuredContent': output, 'isError': false})),
      ],
  'raw': ?raw,
};
Future<AgyHostTrace> trace(
  List<Map<String, dynamic>> specs, {
  bool assistant = false,
}) async {
  final fixture = await Fixture.open();
  if (assistant) {
    push(
      fixture.source,
      entryPage([
        message(
          0,
          part: 0,
          kind: AcpEntryKindView.text,
          content: const [
            AcpTextContentView(text: '{"taskId":"task:assistant"}'),
          ],
        ),
      ]),
    );
  }
  final firstToolIndex = assistant ? 1 : 0;
  return fixture.calls([
    for (final (index, spec) in specs.indexed)
      tool(
        firstToolIndex + index,
        id: 'content-call-$index',
        name: spec['name'],
        title: spec['title'] ?? 'Fixture',
        status: spec['status'] ?? AcpToolCallStatusView.completed,
        rawInput: raw(spec['input'] ?? {}),
        rawOutput: spec['raw'],
        content: spec['blocks'] as List<AcpToolCallContentView>? ?? const [],
      ),
  ]);
}

List<Map<String, Object?>> diag(AgyHostTrace t) => t.diagnostics(
  safeCommands: {'probe-stdin', 'probe-cancel'},
  markers: {marker},
);
Map<String, dynamic> page(
  String id,
  String status,
  Map<String, dynamic> payload,
) {
  final content = jsonEncode({
    'is_error': status != 'succeeded',
    'result': {
      'data': {'value': payload},
      'content': [],
    },
  });
  return {
    'archiveError': null,
    'task': {'taskId': id, 'status': status},
    'result': {
      'format': 'pl.host.tool-result',
      'version': 1,
      'nextCursor': null,
      'totalBytes': utf8.encode(content).length,
      'content': content,
    },
  };
}

Map<String, dynamic> lifecycleCall(
  String name,
  Map<String, dynamic> input,
  dynamic value,
) => {
  'name': 'mcp_anywork_$name',
  'input': input,
  'blocks': [
    text(
      jsonEncode({
        'structuredContent': {'result': value},
        'isError': false,
      }),
    ),
  ],
};
void _defineToolContentTests() {
  test(
    'failed ACP Host tool strings retain only the reported error category',
    () async {
      const failed = AcpToolCallStatusView.failed;
      final samples = [
        ('Error: invalid function declaration: $secret', 'schemaRejected'),
        ('Schema validation failed: $secret', 'schemaValidationFailed'),
        (
          'Payload must match exactly one schema in oneOf: $secret',
          'toolArgumentsRejected',
        ),
        ('Tool "private-tool" not found: $secret', 'toolNotFound'),
        (
          'MCP server "private-server" not connected: $secret',
          'mcpServerUnavailable',
        ),
        (
          'MCP transport closed: https://private.invalid/$secret',
          'transportClosed',
        ),
        (
          'Connection refused: https://private.invalid/$secret',
          'transportConnectFailed',
        ),
        ('MCP handshake timed out: $secret', 'transportTimeout'),
        ('MCP error -32602: $secret', 'rpcInvalidParams'),
        (
          '{"jsonrpc":"2.0","error":{"code":-32601,"message":"$secret"}}',
          'rpcMethodNotFound',
        ),
        ('Unknown peer envelope: $secret', 'unclassified'),
      ];
      final t = await trace([
        for (final (message, _) in samples)
          {
            ...call(
              null,
              raw: raw(message),
              blocks: [text('MCP transport closed')],
            ),
            'status': failed,
          },
        {
          ...call(
            null,
            raw: const AcpJsonNull(),
            blocks: [text('Unknown MCP tool: $secret')],
          ),
          'status': failed,
        },
        {
          ...call(null, blocks: [text('MCP transport closed'), text(secret)]),
          'status': failed,
        },
        {
          ...call(null, name: 'other_tool', raw: raw('MCP transport closed')),
          'status': failed,
        },
        call(null, raw: raw('MCP transport closed')),
      ]);
      final diagnostics = diag(t);
      expect(diagnostics.map((row) => row['peerFailure']), [
        for (final (_, category) in samples)
          {'source': 'rawOutput', 'category': category},
        {'source': 'content.text', 'category': 'toolNotFound'},
        {'source': 'unavailable', 'category': 'unclassified'},
        null,
        null,
      ]);
      final encoded = jsonEncode(diagnostics);
      for (final private in [
        secret,
        'private.invalid',
        'private-tool',
        'private-server',
      ]) {
        expect(encoded.contains(private), isFalse);
      }
    },
  );
  test('usable raw keeps map, JSON string, list and one structuredContent layer; content not preferred', () async {
    final cases = <AcpJsonValue>[
      raw({'taskId': 'task:raw'}),
      raw(
        jsonEncode({
          'structuredContent': {'taskId': 'task:raw'},
          'isError': false,
        }),
      ),
      raw({
        'structuredContent': [
          {'taskId': 'task:raw'},
        ],
        'isError': false,
      }),
    ];
    final t = await trace([
      for (final raw in cases)
        call(null, raw: raw, blocks: [text('{"taskId":"task:wrong"}')]),
    ]);
    expect(t.output(t.calls[0]), {'taskId': 'task:raw'});
    expect(t.output(t.calls[1]), {'taskId': 'task:raw'});
    expect(t.output(t.calls[2]), [
      {'taskId': 'task:raw'},
    ]);
    expect(
      diag(t).map((r) => (r['outputEvidence'] as Map)['source']),
      everyElement('rawOutput'),
    );
  });
  test('missing and explicit-null raw accept only same-call full JSON object and retain source', () async {
    final t = await trace([
      call(
        {'taskId': 'task:missing'},
        blocks: [text('  {"taskId":"task:missing"} \n')],
      ),
      call({'taskId': 'task:null'}, raw: const AcpJsonNull()),
    ]);
    expect(t.output(t.calls[0]), {'taskId': 'task:missing'});
    expect(t.output(t.calls[1]), {'taskId': 'task:null'});
    final d = diag(t);
    expect(d.map((r) => r['rawOutputState']), ['missing', 'explicitNull']);
    expect(
      d.map((r) => (r['outputEvidence'] as Map)['source']),
      everyElement('content.text.jsonContainer'),
    );
    expect(
      d.map((r) => (r['outputEvidence'] as Map)['contentIndex']),
      everyElement(0),
    );
    expect(
      t.verifyCompletedHostCalls().map(
        (r) => (r['outputEvidence'] as Map)['source'],
      ),
      everyElement('content.text.jsonContainer'),
    );
  });
  test('prose, fences, substrings, JSON strings and primitives are not container evidence', () async {
    final texts = [
      secret,
      '```json\n{"taskId":"task:fake"}\n```',
      'prefix {"taskId":"task:fake"}',
      jsonEncode('{"taskId":"task:fake"}'),
      'null',
      'true',
      '1',
    ];
    final t = await trace([
      for (final s in texts) call(null, blocks: [text(s)]),
    ]);
    for (final c in t.calls) {
      expect(() => t.output(c), throwsStateError);
    }
    final d = diag(t);
    expect(
      d.every((r) => (r['outputEvidence'] as Map)['source'] == 'unavailable'),
      isTrue,
    );
    expect(jsonEncode(d).contains(secret), isFalse);
  });
  test(
    'title, assistant and another toolCallId cannot supply a missing output',
    () async {
      final t = await trace([
        {
          'name': 'anywork_exec',
          'title': '{"taskId":"task:title"}',
          'input': {},
        },
        call({'taskId': 'task:other'}),
      ], assistant: true);
      expect(() => t.output(t.calls[0]), throwsStateError);
      expect(t.output(t.calls[1]), {'taskId': 'task:other'});
      final d = diag(t);
      expect(d.first['contentState'], 'present');
      expect(d.first['contentBlocks'], isEmpty);
      expect(d.last['contentState'], 'present');
    },
  );
  test(
    'two JSON object candidates, including identical objects, fail',
    () async {
      final t = await trace([
        call(null, blocks: [text('{"taskId":"task:x"}'), text('{}')]),
        call(null, blocks: [text('{}'), text('{}')]),
      ]);
      for (final c in t.calls) {
        expect(() => t.output(c), throwsStateError);
      }
      final d = diag(t);
      expect(
        d.map(
          (r) => (r['outputEvidence'] as Map)['jsonContainerCandidateCount'],
        ),
        everyElement(2),
      );
    },
  );
  test('non-null raw cannot fallback even if null after decode, malformed or unknown', () async {
    final t = await trace([
      call(
        null,
        raw: raw({
          'mystery': {'taskId': 'task:wrapped'},
        }),
      ),
      call(null, raw: const AcpJsonString('null')),
      call(null, raw: const AcpJsonString(secret)),
    ]);
    expect(t.output(t.calls[0]), {
      'mystery': {'taskId': 'task:wrapped'},
    });
    expect(t.output(t.calls[1]), isNull);
    Object? failure;
    try {
      t.output(t.calls[2]);
    } catch (e) {
      failure = e;
    }
    expect(failure, isA<StateError>());
    expect(failure.toString().contains(secret), isFalse);
    for (final c in t.calls.take(2)) {
      expect(
        () => AgyHostTrace([c]).verifyTasks(marker, (k) => 'probe-$k'),
        throwsA(anyOf(isA<TestFailure>(), isA<StateError>())),
      );
    }
    expect(
      diag(t).map((r) => (r['outputEvidence'] as Map)['source']),
      everyElement('rawOutput'),
    );
  });
  test('unknown content wrapper, missing fields and nested structuredContent fail business checks', () async {
    for (final output in [
      {
        'mystery': {'taskId': 'task:x'},
      },
      {},
      {
        'structuredContent': {'taskId': 'task:x'},
      },
    ]) {
      final t = await trace([call(output)]);
      expect(t.output(t.calls.single), output);
      expect(
        () => t.verifyTasks(marker, (k) => 'probe-$k'),
        throwsA(isA<TestFailure>()),
      );
    }
  });
  test('diff, terminal, URI and nontext contents retain only types; secrets never exported', () async {
    final metadata = AcpJsonObject({'TOKEN': const AcpJsonString(secret)});
    final blocks = <AcpToolCallContentView>[
      text('Login https://secret.invalid/$secret'),
      AcpToolDiffView(
        path: secret,
        newText: secret,
        oldText: secret,
        meta: metadata,
      ),
      AcpToolTerminalView(
        terminalId: const AcpTerminalId(secret),
        meta: metadata,
      ),
      const AcpToolContentView(
        content: AcpResourceLinkView(
          name: secret,
          uri: 'https://secret.invalid/token',
        ),
      ),
      text(
        jsonEncode({
          'taskId': 'task:identity',
          'targetTaskId': 'task:parent',
          'cursor': 'cursor',
          'reports': [
            {
              'generation': 'generation',
              'run': {'instance': 1, 'sequence': 2},
              'completionSequence': 3,
              'summary': secret,
            },
          ],
          'stdout': secret,
          'stderr': {'content': secret},
          'env': {'TOKEN': secret},
          'authorization': secret,
          'url': 'https://secret.invalid/token',
        }),
      ),
    ];
    final t = await trace([call(null, blocks: blocks)]);
    expect((t.output(t.calls.single) as Map)['taskId'], 'task:identity');
    final d = diag(t).single;
    final shape = d['contentBlocks'] as List;
    expect(shape, hasLength(5));
    expect((d['outputEvidence'] as Map)['contentIndex'], 4);
    expect(shape[1], {'index': 1, 'type': 'AcpToolDiffView'});
    expect(shape[2], {'index': 2, 'type': 'AcpToolTerminalView'});
    expect(shape[3], {
      'index': 3,
      'type': 'AcpToolContentView',
      'contentType': 'AcpResourceLinkView',
    });
    expect(shape[4]['jsonType'], 'object');
    expect(shape[4]['jsonContainerCandidate'], isTrue);
    expect((shape[4] as Map).containsKey('jsonProjection'), isFalse);
    expect((shape[4] as Map).containsKey('sha256'), isFalse);
    expect(jsonEncode(d).contains(secret), isFalse);
    expect(jsonEncode(d).contains('secret.invalid'), isFalse);
  });
  test('formal content carries exact get_tool_task HostResult and unchanged full task assertions', () async {
    const stdin = 'task:stdin';
    const cancel = 'task:cancel';
    final t = await trace([
      lifecycleCall(
        'anywork_exec',
        {
          'command': 'probe-stdin',
          'interactive': true,
          'cwd': '.',
          'timeoutMs': 300000,
        },
        {'taskId': stdin, 'status': 'running'},
      ),
      lifecycleCall('anywork_list_tool_tasks', {}, [
        {'taskId': stdin},
      ]),
      lifecycleCall(
        'anywork_exec',
        {'action': 'write', 'pid': stdin, 'data': '$marker-stdin\n'},
        {'writtenBytes': utf8.encode('$marker-stdin\n').length},
      ),
      lifecycleCall(
        'anywork_exec',
        {'action': 'close', 'pid': stdin},
        {'closed': true},
      ),
      lifecycleCall(
        'anywork_wait',
        {
          'taskIds': [stdin],
        },
        {
          'timedOut': false,
          'tasks': [
            {'taskId': stdin, 'status': 'succeeded'},
          ],
        },
      ),
      lifecycleCall(
        'anywork_get_tool_task',
        {'taskId': stdin, 'resultCursor': 0},
        page(stdin, 'succeeded', {
          'pid': stdin,
          'status': 'exited',
          'code': 0,
          'signal': null,
        }),
      ),
      lifecycleCall(
        'anywork_exec',
        {'command': 'probe-cancel', 'cwd': '.', 'timeoutMs': 300000},
        {'taskId': cancel, 'status': 'running'},
      ),
      lifecycleCall('anywork_list_tool_tasks', {}, [
        {'taskId': cancel},
      ]),
      lifecycleCall(
        'anywork_cancel_tool_task',
        {'taskId': cancel},
        {'taskId': cancel, 'cancellation': 'requested'},
      ),
      lifecycleCall(
        'anywork_wait',
        {
          'taskIds': [cancel],
        },
        {
          'timedOut': false,
          'tasks': [
            {'taskId': cancel, 'status': 'cancelled'},
          ],
        },
      ),
      lifecycleCall(
        'anywork_get_tool_task',
        {'taskId': cancel, 'resultCursor': 0},
        page(cancel, 'cancelled', {
          'pid': cancel,
          'status': 'signaled',
          'cancelRequested': true,
          'error': {'code': 'cancelled'},
        }),
      ),
    ]);
    final result = t.verifyTasks(marker, (k) => 'probe-$k');
    expect(result['stdinTaskId'], stdin);
    expect(result['cancelTaskId'], cancel);
  });
  test('explicit MCP errors are not successful content results', () async {
    final t = await trace([
      call(
        null,
        blocks: [
          text(
            jsonEncode({
              'isError': true,
              'structuredContent': {'taskId': 'task:x'},
            }),
          ),
        ],
      ),
    ]);
    expect(() => t.output(t.calls.single), throwsA(isA<TestFailure>()));
  });
  test(
    'unknown service metadata remains visible but cannot impersonate Host name',
    () async {
      final t = await trace([
        call({'taskId': 'task:foreign'}, name: 'mcp_other_anywork_exec'),
      ]);
      final d = diag(t).single;
      expect(t.named('anywork_exec'), isEmpty);
      expect(d['canonicalName'], isNull);
      expect(d['contentBlocks'], hasLength(1));
      expect(
        (d['contentBlocks'] as List).single.containsKey('jsonProjection'),
        isFalse,
      );
    },
  );
}

AgyLoadRequest request() =>
    AgyLoadRequest(threadId: target.threadId, sessionId: remote.value);
const caps = AcpAgentCapabilitiesView(
  image: false,
  audio: false,
  embeddedContext: false,
  loadSession: true,
  listSessions: false,
  resumeSession: true,
);
void _defineLoadOnlyTests() {
  test('selector rejects incomplete/non-opted-in load and leaves normal mode untouched', () {
    expect(AgyLoadRequest.fromEnvironment({}), isNull);
    expect(
      () => AgyLoadRequest.fromEnvironment({
        'ANYWORK_AGY_LIVE': '1',
        'ANYWORK_AGY_LOAD_THREAD': 't',
      }),
      throwsStateError,
    );
    expect(
      () => AgyLoadRequest.fromEnvironment({
        'ANYWORK_AGY_LOAD_THREAD': 't',
        'ANYWORK_AGY_LOAD_SESSION': 's',
      }),
      throwsStateError,
    );
    expect(
      AgyLoadRequest.fromEnvironment({
        'ANYWORK_AGY_LIVE': '1',
        'ANYWORK_AGY_LOAD_THREAD': 't',
        'ANYWORK_AGY_LOAD_SESSION': 's',
      })!.sessionId,
      's',
    );
  });
  test('real Client Load-only fixture sends no prompt and retains intermediate tool updates', () async {
    final fixture = await Fixture.open();
    final events = <Map<String, Object?>>[];
    final observer = AgyLoadObservation(
      request(),
      (event) =>
          events.add(jsonDecode(jsonEncode(event)) as Map<String, dynamic>),
    );
    final watch = fixture.owner.source.watch(
      observer.observe,
      fireImmediately: true,
    );
    addTearDown(watch.cancel);
    push(fixture.source, event(const AcpInitializedEventView(caps)));
    const toolId = 'historic-tool';
    const toolName = 'mcp_anywork_anywork_exec';
    push(
      fixture.source,
      entryPage([
        tool(
          0,
          id: toolId,
          name: toolName,
          title: 'Historical',
          status: AcpToolCallStatusView.inProgress,
        ),
      ]),
    );
    await fixture.owner.source.waitFor(
      (s) => s.content.whereType<AcpConversationToolItem>().isNotEmpty,
    );
    push(
      fixture.source,
      entryPage([
        tool(
          0,
          id: toolId,
          name: toolName,
          title: 'Historical',
          content: const [
            AcpToolContentView(
              content: AcpTextContentView(
                text:
                    '{"taskId":"task:historical","summary":"SYNTHETIC-SECRET"}',
              ),
            ),
          ],
        ),
      ]),
    );
    final completed = await fixture.owner.source.waitFor(
      (s) => s.content.whereType<AcpConversationToolItem>().any(
        (item) => item.fields.status == AcpToolCallStatusView.completed,
      ),
    );
    expect(completed.content, hasLength(1));
    expect(
      (completed.content.single as AcpConversationToolItem).toolCallId.value,
      toolId,
    );
    observer.verify();
    expect(events.length, greaterThanOrEqualTo(4));
    expect(
      events.any(
        (e) => (e['toolCalls'] as List).any(
          (c) => c['toolCallId'] == toolId && c['status'] == 'inProgress',
        ),
      ),
      isTrue,
    );
    expect(
      events.any(
        (e) => (e['toolCalls'] as List).any(
          (c) =>
              c['toolCallId'] == toolId &&
              c['status'] == 'completed' &&
              c['contentBlocks'].isNotEmpty,
        ),
      ),
      isTrue,
    );
    expect(jsonEncode(events).contains('SYNTHETIC-SECRET'), isFalse);
    expect(fixture.port.calls.map((c) => c.$1), ['open']);
    expect(
      (fixture.port.calls.single.$2 as OpenAcpSessionRequestView).intent,
      isA<AcpLoadIntentView>(),
    );
  });
  test(
    'actual new Client send is detected and latched, not accepted as replay',
    () async {
      final fixture = await Fixture.open(promptEntryIndices: [0]);
      final observer = AgyLoadObservation(request(), (_) {});
      final watch = fixture.owner.source.watch(
        observer.observe,
        fireImmediately: true,
      );
      addTearDown(watch.cancel);
      await fixture.owner.send(const [
        AcpTextContentView(text: 'synthetic negative test'),
      ]);
      expect(observer.verify, throwsStateError);
    },
  );
  test(
    'wrong identity and unsupported Load fail without sending a prompt',
    () async {
      final fixture = await Fixture.open();
      final wrong = AgyLoadObservation(
        const AgyLoadRequest(threadId: 'wrong', sessionId: 'wrong'),
        (_) {},
      );
      wrong.observe(fixture.owner.state);
      expect(wrong.verify, throwsStateError);
      final observer = AgyLoadObservation(request(), (_) {});
      final watch = fixture.owner.source.watch(observer.observe);
      addTearDown(watch.cancel);
      push(
        fixture.source,
        event(
          const AcpInitializedEventView(
            AcpAgentCapabilitiesView(
              image: false,
              audio: false,
              embeddedContext: false,
              loadSession: false,
              listSessions: false,
              resumeSession: false,
            ),
          ),
        ),
      );
      await fixture.owner.source.waitFor((s) => s.capabilities != null);
      expect(observer.verify, throwsStateError);
      expect(fixture.port.calls.map((c) => c.$1), ['open']);
    },
  );
}
