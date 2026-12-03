import 'dart:convert';

import 'package:anywork_client/acp_sessions.dart';
import 'package:flutter_test/flutter_test.dart';

import 'support/acp_acceptance_fixture.dart' as f;
import '../integration_test/support/agy_host_evidence.dart';
import '../integration_test/support/agy_json_evidence.dart';

void main() {
  test('canonical projected arguments ignore object key ordering', () {
    final arguments = <String, dynamic>{
      'z': [
        {'b': 2, 'a': null},
        'text',
      ],
      'a': {'d': true, 'c': 1},
    };
    final reversed = <String, dynamic>{
      'a': {'c': 1, 'd': true},
      'z': [
        {'a': null, 'b': 2},
        'text',
      ],
    };
    final before = jsonEncode(arguments);
    expect(
      jsonEncode(agyCanonicalJson(arguments)),
      jsonEncode(agyCanonicalJson(reversed)),
    );
    expect(jsonEncode(arguments), before);
  });

  test('canonical JSON preserves field and collection distinctions', () {
    final differences = <(Map<String, dynamic>, Map<String, dynamic>)>[
      ({'x': 1}, {'x': 2}),
      ({}, {'x': null}),
      ({'x': null}, {'x': false}),
      (
        {
          'x': [1, 2],
        },
        {
          'x': [2, 1],
        },
      ),
      (
        {
          'x': [1],
        },
        {
          'x': [1, 1],
        },
      ),
      ({'x': 1}, {'x': 1.0}),
      ({'cwd': '.'}, {'cwd': './'}),
    ];
    for (final (left, right) in differences) {
      expect(
        jsonEncode(agyCanonicalJson(left)),
        isNot(jsonEncode(agyCanonicalJson(right))),
      );
    }
  });

  test('ACP and failed Host diagnostics keep projected facts and exclude private arguments', () async {
    const secretKey = 'PRIVATE_FIELD_NAME_DO_NOT_EXPORT';
    const secretValue = 'PRIVATE_PARAMETER_VALUE_DO_NOT_EXPORT';
    const cwd = '/private/PRIVATE_CWD_DO_NOT_EXPORT';
    final arguments = <String, dynamic>{
      secretKey: {'nested': secretValue},
      'cwd': cwd,
      'command': secretValue,
    };
    final before = jsonEncode(arguments);
    final fixture = await f.Fixture.open();
    final trace = await fixture.calls([
      f.tool(
        0,
        id: 'fixture-call-0',
        name: 'anywork_exec',
        rawInput: f.raw(arguments),
        rawOutput: const AcpJsonNull(),
      ),
    ]);
    final record = AgyHostRecord.parse(
      {
        'kind': 'acp_host_call_result',
        'version': 2,
        'pid': 4242,
        'callerAgentId': 'fixture-agent',
        'hostCallId': 'original-host-call',
        'toolId': 'anywork_exec',
        'arguments': <String, dynamic>{},
        'content': <Object?>[],
        'data': null,
        'isError': true,
      },
      4242,
      'studio.log',
      1,
    );
    final host = AgyHostCalls([record]);
    final acpDiagnostic = trace
        .diagnostics(safeCommands: {}, markers: {})
        .single;
    final hostDiagnostic = host.diagnostics().single;
    expect(
      (acpDiagnostic['agyMcpArgumentsProjection'] as Map)['arguments'],
      hostDiagnostic['arguments'],
    );
    for (final diagnostic in [acpDiagnostic, hostDiagnostic]) {
      final encoded = jsonEncode(diagnostic);
      for (final secret in [secretKey, secretValue, cwd]) {
        expect(encoded.contains(secret), isFalse);
      }
    }
    expect(trace.input(trace.calls.single), arguments);
    expect(record.arguments, isEmpty);
    expect(jsonEncode(arguments), before);
    expect(host.verifyGeneratedResults, throwsA(isA<TestFailure>()));
  });

  test(
    'non-object or unrepresentable raw input remains diagnosable without hash',
    () async {
      final samples = <(AcpJsonValue?, String, String)>[
        (null, 'missing', 'null'),
        (const AcpJsonNull(), 'null', 'null'),
        (const AcpJsonString('private'), 'present', 'string'),
        (AcpJsonArray([]), 'present', 'array'),
        (AcpJsonInteger(BigInt.zero), 'present', 'number'),
        (AcpJsonInteger(BigInt.one << 80), 'unrepresentable', 'AcpJsonInteger'),
      ];
      for (final (raw, state, type) in samples) {
        final fixture = await f.Fixture.open();
        final trace = await fixture.calls([
          f.tool(0, id: 'input-shape', name: 'anywork_exec', rawInput: raw),
        ]);
        final diagnostic = trace
            .diagnostics(safeCommands: {}, markers: {})
            .single;
        expect(diagnostic['rawInputState'], state);
        expect(diagnostic['rawInputType'], type);
        expect(diagnostic.containsKey('rawInputFingerprint'), isFalse);
        expect(() => trace.input(trace.calls.single), throwsStateError);
      }
    },
  );
}
