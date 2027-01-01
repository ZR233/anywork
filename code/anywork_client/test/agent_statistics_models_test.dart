import 'dart:convert';

import 'package:anywork_client/statistics.dart';
import 'package:test/test.dart';

import 'support/agent_statistics_fake_port.dart';

/// Wire shape produced by the Rust contract (serde camelCase, explicit nulls).
const _snapshotJson = '''
{
  "agent": {
    "sessionId": "session-1",
    "agentId": "agent-1"
  },
  "ownerEpoch": "owner-epoch-1",
  "revision": 7,
  "committedRevision": 5,
  "updatedAt": 1700000000,
  "context": null,
  "active": {
    "instanceId": "instance-1",
    "runId": "run-1",
    "transportAttempt": 2,
    "phase": "running",
    "liveRate": {
      "tokensPerSecond": 24.5,
      "intervalTokens": 49,
      "intervalMillis": 2000,
      "evidence": "measured"
    },
    "contextUsedTokens": 40000,
    "contextSizeTokens": 200000,
    "evidence": "measured",
    "sourceSequence": 12,
    "elapsedMs": 1500
  },
  "lastCompleted": {
    "recordId": "acp:gen-1:3",
    "source": "agYLog",
    "unit": "acpPrompt",
    "outcome": "succeeded",
    "completedAt": 1699999999,
    "tokensPerSecond": 120.0,
    "ttftMillis": null,
    "responseMillis": 1000,
    "usage": {
      "inputTokens": null,
      "outputTokens": 120,
      "cacheReadTokens": null,
      "cacheWriteTokens": null,
      "reasoningTokens": null,
      "totalTokens": null
    },
    "usageStatus": "partial",
    "evidence": "measured"
  },
  "latestAcpGeneration": {
    "recordId": "agy:account:session:4",
    "source": "agYLog",
    "unit": "acpGeneration",
    "outcome": "succeeded",
    "completedAt": 1699999999,
    "tokensPerSecond": 62.5,
    "ttftMillis": null,
    "responseMillis": 2000,
    "usage": {
      "inputTokens": null,
      "outputTokens": 125,
      "cacheReadTokens": null,
      "cacheWriteTokens": null,
      "reasoningTokens": null,
      "totalTokens": null
    },
    "usageStatus": "partial",
    "evidence": "measured"
  },
  "totals": {
    "measured": {
      "inputTokens": {
        "known": 1000,
        "completeness": "complete",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "outputTokens": {
        "known": 120,
        "completeness": "partial",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "cacheReadTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "cacheWriteTokens": {
        "known": 0,
        "completeness": "complete",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "reasoningTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "totalTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      }
    },
    "estimated": {
      "inputTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "outputTokens": {
        "known": 80,
        "completeness": "partial",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "cacheReadTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "cacheWriteTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "reasoningTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "totalTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      }
    },
    "nativeApiAttempts": {
      "succeeded": 3,
      "failed": 1,
      "cancelled": 0,
      "unknown": 0
    },
    "acpPrompts": {
      "succeeded": 2,
      "failed": 0,
      "cancelled": 1,
      "unknown": 0
    },
    "nativeInferenceCalls": {"known": 4, "completeness": "complete", "covered": 0, "applicable": 0, "overflow": false},
    "nativeCacheUsage": {"sampleCount": 2, "inputTokens": 200, "readTokens": 50, "incomplete": true, "applicableCount": 0, "nonTerminalCount": 0, "invalidCount": 0, "unreportedCount": 0, "legacyUnknownCount": 0, "overflow": false},
    "knownInternalApiCalls": {
      "known": 3,
      "completeness": "partial",
      "covered": 0,
      "applicable": 0,
      "overflow": false
    }
  },
  "health": {
    "liveGap": true,
    "statisticsPending": false,
    "statisticsGap": false,
    "readFailed": false,
    "measurementUnavailable": true
  },
  "costs": {
    "standard": {
      "amounts": [
        {
          "currency": "USD",
          "knownAmount": "0.50000000000000000001",
          "estimatedAmount": "0.50000000000000000001",
          "confirmedAmount": null
        },
        {
          "currency": "EUR",
          "knownAmount": "1.25",
          "estimatedAmount": null,
          "confirmedAmount": "1.25"
        }
      ],
      "completeness": "partial",
      "coverage": {
        "knownNonzeroRecords": 2,
        "zeroCostRecords": 0,
        "unknownRecords": 2,
        "nativeAttempts": {
          "knownNonzeroRecords": 2,
          "zeroCostRecords": 0,
          "unknownRecords": 2,
          "estimatedRecords": 0,
          "confirmedRecords": 0,
          "coveredBySessionReport": 0
        },
        "acpPrompts": {
          "knownNonzeroRecords": 0,
          "zeroCostRecords": 0,
          "unknownRecords": 0,
          "estimatedRecords": 0,
          "confirmedRecords": 0,
          "coveredBySessionReport": 0
        },
        "sessionReports": [],
        "arithmeticGap": false,
        "recordConflict": false
      }
    },
    "actual": {
      "amounts": [],
      "completeness": "completeZero",
      "coverage": {
        "knownNonzeroRecords": 0,
        "zeroCostRecords": 4,
        "unknownRecords": 0,
        "nativeAttempts": {
          "knownNonzeroRecords": 0,
          "zeroCostRecords": 4,
          "unknownRecords": 0,
          "estimatedRecords": 0,
          "confirmedRecords": 0,
          "coveredBySessionReport": 0
        },
        "acpPrompts": {
          "knownNonzeroRecords": 0,
          "zeroCostRecords": 0,
          "unknownRecords": 0,
          "estimatedRecords": 0,
          "confirmedRecords": 0,
          "coveredBySessionReport": 0
        },
        "sessionReports": [],
        "arithmeticGap": false,
        "recordConflict": false
      }
    }
  }
}
''';

/// Rust `AgentStatisticsSnapshot::empty` serialized with explicit nulls.
const _emptySnapshotJson = '''
{
  "agent": {
    "sessionId": "session-1",
    "agentId": "agent-1"
  },
  "ownerEpoch": "owner-epoch-1",
  "revision": 0,
  "committedRevision": 0,
  "updatedAt": 1700000000,
  "context": null,
  "active": null,
  "lastCompleted": null,
  "latestAcpGeneration": null,
  "totals": {
    "measured": {
      "inputTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "outputTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "cacheReadTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "cacheWriteTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "reasoningTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "totalTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      }
    },
    "estimated": {
      "inputTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "outputTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "cacheReadTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "cacheWriteTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "reasoningTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      },
      "totalTokens": {
        "known": 0,
        "completeness": "unknown",
        "covered": 0,
        "applicable": 0,
        "overflow": false
      }
    },
    "nativeApiAttempts": {
      "succeeded": 0,
      "failed": 0,
      "cancelled": 0,
      "unknown": 0
    },
    "acpPrompts": {
      "succeeded": 0,
      "failed": 0,
      "cancelled": 0,
      "unknown": 0
    },
    "nativeInferenceCalls": {"known": 0, "completeness": "unknown", "covered": 0, "applicable": 0, "overflow": false},
    "nativeCacheUsage": {"sampleCount": 0, "inputTokens": 0, "readTokens": 0, "incomplete": false, "applicableCount": 0, "nonTerminalCount": 0, "invalidCount": 0, "unreportedCount": 0, "legacyUnknownCount": 0, "overflow": false},
    "knownInternalApiCalls": {
      "known": 0,
      "completeness": "unknown",
      "covered": 0,
      "applicable": 0,
      "overflow": false
    }
  },
  "health": {
    "liveGap": false,
    "statisticsPending": false,
    "statisticsGap": false,
    "readFailed": false,
    "measurementUnavailable": false
  },
  "costs": {
    "standard": {
      "amounts": [],
      "completeness": "empty",
      "coverage": {
        "knownNonzeroRecords": 0,
        "zeroCostRecords": 0,
        "unknownRecords": 0,
        "nativeAttempts": {
          "knownNonzeroRecords": 0,
          "zeroCostRecords": 0,
          "unknownRecords": 0,
          "estimatedRecords": 0,
          "confirmedRecords": 0,
          "coveredBySessionReport": 0
        },
        "acpPrompts": {
          "knownNonzeroRecords": 0,
          "zeroCostRecords": 0,
          "unknownRecords": 0,
          "estimatedRecords": 0,
          "confirmedRecords": 0,
          "coveredBySessionReport": 0
        },
        "sessionReports": [],
        "arithmeticGap": false,
        "recordConflict": false
      }
    },
    "actual": {
      "amounts": [],
      "completeness": "empty",
      "coverage": {
        "knownNonzeroRecords": 0,
        "zeroCostRecords": 0,
        "unknownRecords": 0,
        "nativeAttempts": {
          "knownNonzeroRecords": 0,
          "zeroCostRecords": 0,
          "unknownRecords": 0,
          "estimatedRecords": 0,
          "confirmedRecords": 0,
          "coveredBySessionReport": 0
        },
        "acpPrompts": {
          "knownNonzeroRecords": 0,
          "zeroCostRecords": 0,
          "unknownRecords": 0,
          "estimatedRecords": 0,
          "confirmedRecords": 0,
          "coveredBySessionReport": 0
        },
        "sessionReports": [],
        "arithmeticGap": false,
        "recordConflict": false
      }
    }
  }
}
''';

/// One undecodable Native row plus a measured ACP prompt, as the history
/// endpoint emits them.
const _pageJson = '''
{
  "items": [
    {
      "recordedAt": 1700000100,
      "kind": "native",
      "observation": {
        "recordId": "inference-raw",
        "unit": "apiAttempt",
        "source": "legacyUnknown",
        "outcome": "unknown",
        "completedAt": 1700000100,
        "purpose": null,
        "accountId": null,
        "accountName": null,
        "configuredModel": null,
        "sentModel": null,
        "reportedModel": null,
        "effort": null,
        "requestedServiceTier": null,
        "correlation": {"turnId": null, "runId": "run-1"},
        "callCount": null,
        "usage": {
          "inputTokens": null,
          "outputTokens": null,
          "cacheReadTokens": null,
          "cacheWriteTokens": null,
          "reasoningTokens": null,
          "totalTokens": null
        },
        "timing": {
          "ttftMillis": null,
          "decodeMillis": null,
          "responseMillis": null,
          "firstOutputSource": "unobserved"
        },
        "usageStatus": "legacyUnknown",
        "evidence": "unknown",
        "costs": {"standard": {"value": {"kind": "unknown", "reason": "missingUsage"}, "tariffSnapshot": null, "breakdown": null}, "actual": {"value": {"kind": "unknown", "reason": "missingUsage"}, "tariffSnapshot": null, "breakdown": null}},
        "acpCostScope": null
      }
    },
    {
      "recordedAt": 1700000050,
      "kind": "acp",
      "observation": {
        "recordId": "acp:gen-1:3",
        "unit": "acpPrompt",
        "source": "agYLog",
        "outcome": "succeeded",
        "completedAt": 1699999999,
        "purpose": null,
        "accountId": "agy-account",
        "accountName": "Agy",
        "configuredModel": "gemini",
        "sentModel": null,
        "reportedModel": null,
        "effort": "high",
        "requestedServiceTier": "notApplicable",
        "correlation": {"turnId": "turn-1", "runId": "run-2"},
        "callCount": 3,
        "usage": {
          "inputTokens": null,
          "outputTokens": 120,
          "cacheReadTokens": null,
          "cacheWriteTokens": null,
          "reasoningTokens": null,
          "totalTokens": null
        },
        "timing": {
          "ttftMillis": null,
          "decodeMillis": null,
          "responseMillis": 1000,
          "firstOutputSource": "unobserved"
        },
        "usageStatus": "partial",
        "evidence": "measured",
        "costs": {"standard": {"value": {"kind": "unknown", "reason": "missingUsage"}, "tariffSnapshot": null, "breakdown": null}, "actual": {"value": {"kind": "unknown", "reason": "missingUsage"}, "tariffSnapshot": null, "breakdown": null}},
        "acpCostScope": null
      }
    }
  ],
  "nextCursor": {
    "recordedAt": 1700000050,
    "kind": "acp",
    "recordId": "acp:gen-1:3"
  }
}
''';

final _agent = AgentKey(sessionId: 'session-1', agentId: 'agent-1');

Matcher _formatError(String path) => throwsA(
  isA<StatisticsFormatException>().having((error) => error.path, 'path', path),
);

Map<String, Object?> _decode(String json) =>
    jsonDecode(json) as Map<String, dynamic>;

/// Deep copy of a decoded payload with one position changed; a `null` value
/// removes the key unless [keepNull] is set.
Map<String, Object?> _changed(
  Map<String, Object?> json,
  List<Object> path,
  Object? value, {
  bool keepNull = false,
}) {
  final copy = jsonDecode(jsonEncode(json)) as Map<String, dynamic>;
  Object? cursor = copy;
  for (var index = 0; index < path.length - 1; index++) {
    final segment = path[index];
    cursor = segment is int
        ? (cursor as List<Object?>)[segment]
        : (cursor as Map<String, Object?>)[segment];
  }
  final last = path.last;
  if (last is int) {
    (cursor as List<Object?>)[last] = value;
  } else {
    final map = cursor as Map<String, Object?>;
    final key = last as String;
    if (value == null && !keepNull) {
      map.remove(key);
    } else {
      map[key] = value;
    }
  }
  return copy;
}

/// Re-encodes a Dart value through JSON text so that types follow the wire.
Object? _throughWire(Object? value) => jsonDecode(jsonEncode(value));

void main() {
  test('context is an exact unsigned decimal across the JSON boundary', () {
    final json = {
      ..._decode(_snapshotJson),
      'context': {
        'usedTokens': '18446744073709551615',
        'sizeTokens': '200000',
        'previousUsedTokens': '40000',
        'observedAt': 1700000000,
      },
    };
    final snapshot = AgentStatisticsSnapshot.fromJson(json);
    expect(snapshot.context?.usedTokens, (BigInt.one << 64) - BigInt.one);
    expect(snapshot.context?.previousUsedTokens, BigInt.from(40000));
    expect(AgentStatisticsSnapshot.fromJson(snapshot.toJson()), snapshot);
    expect(
      () => AgentStatisticsSnapshot.fromJson(
        _changed(json, ['context', 'usedTokens'], '18446744073709551616'),
      ),
      throwsA(isA<StatisticsFormatException>()),
    );
  });

  group('wire decoding', () {
    test('decodes a complete snapshot and keeps null apart from zero', () {
      final snapshot = AgentStatisticsSnapshot.fromJson(_decode(_snapshotJson));

      expect(snapshot.agent, _agent);
      expect(snapshot.ownerEpoch, 'owner-epoch-1');
      expect(snapshot.revision, 7);
      expect(snapshot.updatedAt, 1700000000);

      final active = snapshot.active!;
      expect(active.instanceId, 'instance-1');
      expect(active.transportAttempt, 2);
      expect(active.phase, StatisticsPhase.running);
      expect(active.liveRate!.tokensPerSecond, 24.5);
      expect(active.liveRate!.evidence, StatisticsEvidence.measured);
      expect(active.contextUsedTokens, 40000);
      expect(active.contextSizeTokens, 200000);
      expect(active.sourceSequence, 12);
      expect(active.elapsedMs, 1500);

      final completed = snapshot.lastCompleted!;
      expect(completed.recordId, 'acp:gen-1:3');
      expect(completed.source, StatisticsSource.agYLog);
      expect(completed.unit, ObservationUnit.acpPrompt);
      expect(completed.outcome, ObservationOutcome.succeeded);
      expect(completed.tokensPerSecond, 120.0);
      expect(completed.ttftMillis, isNull);
      expect(completed.responseMillis, 1000);
      expect(completed.usage.outputTokens, 120);
      expect(completed.usage.inputTokens, isNull);
      expect(completed.usageStatus, UsageReportStatus.partial);
      expect(completed.evidence, StatisticsEvidence.measured);
      final latest = snapshot.latestAcpGeneration!;
      expect(latest.unit, ObservationUnit.acpGeneration);
      expect(latest.usage.outputTokens, 125);
      expect(latest.tokensPerSecond, 62.5);
      expect(latest.recordId, 'agy:account:session:4');

      final measured = snapshot.totals.measured;
      expect(measured.inputTokens.knownOrNull, 1000);
      expect(
        measured.inputTokens.completeness,
        StatisticsCompleteness.complete,
      );
      expect(measured.outputTokens.knownOrNull, 120);
      expect(
        measured.outputTokens.completeness,
        StatisticsCompleteness.partial,
      );
      // A reported zero with unknown completeness is still "never reported".
      expect(measured.cacheReadTokens.known, 0);
      expect(measured.cacheReadTokens.knownOrNull, isNull);
      // A reported zero with complete completeness is a real zero.
      expect(measured.cacheWriteTokens.knownOrNull, 0);
      expect(snapshot.totals.estimated.outputTokens.knownOrNull, 80);
      expect(snapshot.committedRevision, 5);
      expect(snapshot.totals.nativeInferenceCalls.knownOrNull, 4);
      expect(snapshot.totals.nativeCacheUsage.hitRate, 0.25);
      expect(snapshot.totals.nativeCacheUsage.incomplete, isTrue);
      expect(snapshot.totals.nativeApiAttempts.failed, 1);
      expect(snapshot.totals.acpPrompts.cancelled, 1);
      expect(snapshot.totals.knownInternalApiCalls.knownOrNull, 3);

      final standard = snapshot.costs.standard;
      expect(standard.amounts.map((row) => row.currency), ['USD', 'EUR']);
      expect(standard.amounts.first.knownAmount, '0.50000000000000000001');
      expect(standard.amounts[1].confirmedAmount, '1.25');
      expect(standard.coverage.unknownRecords, 2);
      expect(snapshot.costs.actual.amounts, isEmpty);
      expect(snapshot.costs.actual.completeness, CostCompleteness.completeZero);

      expect(snapshot.health.liveGap, isTrue);
      expect(snapshot.health.statisticsPending, isFalse);
      expect(snapshot.health.measurementUnavailable, isTrue);
    });

    test('accepts absent optional fields like explicit nulls', () {
      final json = _decode(_snapshotJson);
      final absent = _changed(_changed(json, ['active'], null), [
        'lastCompleted',
      ], null);
      final explicitNulls = _changed(
        _changed(json, ['active'], null, keepNull: true),
        ['lastCompleted'],
        null,
        keepNull: true,
      );
      absent.remove('latestAcpGeneration');
      explicitNulls['latestAcpGeneration'] = null;
      expect(absent.containsKey('active'), isFalse);
      expect(explicitNulls['active'], isNull);
      final snapshot = AgentStatisticsSnapshot.fromJson(absent);
      expect(snapshot.active, isNull);
      expect(snapshot.lastCompleted, isNull);
      expect(snapshot.latestAcpGeneration, isNull);
      expect(snapshot, AgentStatisticsSnapshot.fromJson(explicitNulls));
      // Null is preserved on the way out, exactly like serde encodes `None`.
      expect(snapshot.toJson()['active'], isNull);
    });

    test('rejects missing, mistyped, negative and floating-point integers', () {
      final json = _decode(_snapshotJson);
      final cases = <(List<Object>, Object?, String)>[
        (['revision'], null, 'revision'),
        (['revision'], '7', 'revision'),
        (['revision'], 7.0, 'revision'),
        (['revision'], -1, 'revision'),
        (['updatedAt'], 1700000000.5, 'updatedAt'),
        (
          ['active', 'transportAttempt'],
          0x100000000,
          'active.transportAttempt',
        ),
        (['active', 'transportAttempt'], 2.5, 'active.transportAttempt'),
        (
          ['totals', 'measured', 'inputTokens', 'known'],
          null,
          'totals.measured.inputTokens.known',
        ),
        (
          ['costs', 'standard', 'amounts', 0, 'knownAmount'],
          -0.5,
          'costs.standard.amounts[0].knownAmount',
        ),
        (
          ['costs', 'standard', 'amounts', 1, 'currency'],
          ' ',
          'costs.standard.amounts[1].currency',
        ),
        (['agent', 'agentId'], '', 'agent.agentId'),
        (['active', 'instanceId'], '', 'active.instanceId'),
        (['ownerEpoch'], '', 'ownerEpoch'),
        (['health', 'liveGap'], 'true', 'health.liveGap'),
        (['health', 'liveGap'], 1, 'health.liveGap'),
        (['totals'], <Object?>[], 'totals'),
        (
          ['costs', 'standard', 'amounts'],
          {'currency': 'USD'},
          'costs.standard.amounts',
        ),
        (['active', 'contextUsedTokens'], -1, 'active.contextUsedTokens'),
        (
          ['active', 'liveRate', 'tokensPerSecond'],
          'fast',
          'active.liveRate.tokensPerSecond',
        ),
      ];
      for (final (path, value, expectedPath) in cases) {
        expect(
          () => AgentStatisticsSnapshot.fromJson(_changed(json, path, value)),
          _formatError(expectedPath),
          reason: '$path = $value',
        );
      }
      // A payload that is not an object at all fails at the root.
      expect(
        () => AgentStatisticsSnapshot.fromJson([1, 2, 3]),
        _formatError('<root>'),
      );
      expect(
        () => AgentStatisticsSnapshot.fromJson('snapshot'),
        _formatError('<root>'),
      );
      expect(StatisticsFormatException('x', path: 'p'), isA<FormatException>());
    });

    test('rejects unknown enum labels and lists the accepted ones', () {
      final json = _decode(_snapshotJson);
      for (final label in ['agyLog', 'AGY_LOG', 'AgYLog', '']) {
        expect(
          () => AgentStatisticsSnapshot.fromJson(
            _changed(json, ['lastCompleted', 'source'], label),
          ),
          _formatError('lastCompleted.source'),
          reason: 'source = "$label"',
        );
      }
      expect(
        () => AgentStatisticsSnapshot.fromJson(
          _changed(json, [
            'totals',
            'measured',
            'inputTokens',
            'completeness',
          ], 'Unknown'),
        ),
        _formatError('totals.measured.inputTokens.completeness'),
      );
      expect(
        () => AgentStatisticsSnapshot.fromJson(
          _changed(json, ['active', 'phase'], 3),
        ),
        _formatError('active.phase'),
      );
      try {
        AgentStatisticsSnapshot.fromJson(
          _changed(json, ['lastCompleted', 'outcome'], 'cancelled '),
        );
        fail('expected a format error');
      } on StatisticsFormatException catch (error) {
        expect(
          error.message,
          contains('[succeeded, failed, cancelled, unknown]'),
        );
        expect(error.toString(), contains('lastCompleted.outcome'));
      }
    });

    test('rejects unknown fields everywhere, including mis-cased ones', () {
      final json = _decode(_snapshotJson);
      final cases = <(List<Object>, Object?, String)>[
        (['agentID'], 'agent-1', 'agentID'),
        (['tokens_per_second'], 1.0, 'tokens_per_second'),
        (['active', 'run_id'], 'run-1', 'active.run_id'),
        (
          ['totals', 'measured', 'inputTokens', 'total'],
          1,
          'totals.measured.inputTokens.total',
        ),
        (
          ['costs', 'standard', 'amounts', 0, 'currencyCode'],
          'USD',
          'costs.standard.amounts[0].currencyCode',
        ),
        (['health', 'admissionFailed'], true, 'health.admissionFailed'),
        (
          ['active', 'liveRate', 'interval_tokens'],
          49,
          'active.liveRate.interval_tokens',
        ),
      ];
      for (final (path, value, expectedPath) in cases) {
        expect(
          () => AgentStatisticsSnapshot.fromJson(_changed(json, path, value)),
          _formatError(expectedPath),
          reason: '$path = $value',
        );
      }
      try {
        AgentStatisticsSnapshot.fromJson(
          _changed(json, ['agentID'], 'agent-1'),
        );
        fail('expected a format error');
      } on StatisticsFormatException catch (error) {
        expect(error.message, contains('"agentID"'));
        // Several stray keys point at the object that carries them.
        expect(
          () => AgentStatisticsSnapshot.fromJson(
            _changed(_changed(json, ['agentID'], 'agent-1'), ['revision_'], 7),
          ),
          _formatError('<root>'),
        );
      }
    });

    test('rejects duplicate currencies', () {
      final json = _decode(_snapshotJson);
      final duplicated = _changed(
        _changed(json, ['costs', 'standard', 'amounts', 1, 'currency'], 'USD'),
        ['costs', 'standard', 'amounts', 1, 'knownAmount'],
        '0.5',
      );
      expect(
        () => CostSummary.fromJson(duplicated['costs']),
        _formatError('standard.amounts'),
      );
    });

    test('empty snapshot is all unknown, never zero consumption', () {
      final empty = AgentStatisticsSnapshot.fromJson(
        _decode(_emptySnapshotJson),
      );
      expect(empty, emptySnapshot(_agent, ownerEpoch: 'owner-epoch-1'));
      expect(empty.active, isNull);
      expect(empty.lastCompleted, isNull);
      expect(empty.totals.measured.inputTokens.knownOrNull, isNull);
      expect(empty.totals.estimated.outputTokens.knownOrNull, isNull);
      expect(empty.totals.knownInternalApiCalls.isKnown, isFalse);
      expect(empty.costs.standard.amounts, isEmpty);
      expect(empty.costs.standard.completeness, CostCompleteness.empty);
      expect(empty.health, const StatisticsHealth());
      expect(empty.revision, 0);
      expect(
        jsonDecode(jsonEncode(empty.toJson())),
        equals(jsonDecode(_emptySnapshotJson)),
      );
    });

    test('toJson reproduces the wire shape and round-trips', () {
      final original = AgentStatisticsSnapshot.fromJson(_decode(_snapshotJson));
      final encoded = jsonEncode(original.toJson());
      expect(jsonDecode(encoded), equals(jsonDecode(_snapshotJson)));
      expect(AgentStatisticsSnapshot.fromJson(jsonDecode(encoded)), original);
      expect(
        original,
        isNot(
          AgentStatisticsSnapshot.empty(
            agent: _agent,
            ownerEpoch: 'owner-epoch-1',
            updatedAt: 1700000000,
          ),
        ),
      );
      // Every nested value object compares by content.
      expect(
        original,
        AgentStatisticsSnapshot.fromJson(_decode(_snapshotJson)),
      );
      expect(
        original.hashCode,
        AgentStatisticsSnapshot.fromJson(_decode(_snapshotJson)).hashCode,
      );
      expect(original.active, isNot(_activeWithOtherElapsed(original.active!)));
    });
  });

  group('identity and value semantics', () {
    test('AgentKey hashes by both ids and encodes a stable string key', () {
      final keys = <AgentKey, int>{
        _agent: 1,
        AgentKey(sessionId: 'session-1', agentId: 'agent-1'): 2,
        AgentKey(sessionId: 'session-2', agentId: 'agent-1'): 3,
        AgentKey(sessionId: 'session-1', agentId: 'agent-2'): 4,
      };
      expect(keys, hasLength(3));
      expect(keys[_agent], 2);
      expect(
        AgentKey.fromJson({'sessionId': 'session-1', 'agentId': 'agent-1'}),
        _agent,
      );
      expect(
        () => AgentKey.fromJson({
          'sessionId': 'session-1',
          'agentId': 'agent-1',
          'extra': 1,
        }),
        _formatError('extra'),
      );
      expect(_agent.encoded, '["session-1","agent-1"]');
      expect(_agent.toJson(), {'sessionId': 'session-1', 'agentId': 'agent-1'});
      expect(
        AgentKey(sessionId: 'session-1', agentId: 'agent-1').hashCode,
        _agent.hashCode,
      );
    });

    test('AgentExecutionKey carries its agent and round-trips', () {
      const key = AgentExecutionKey(
        agent: AgentKey(sessionId: 'session-1', agentId: 'agent-1'),
        threadId: 'thread-1',
        instanceId: 'instance-7',
      );
      expect(AgentExecutionKey.fromJson(_throughWire(key.toJson())), key);
      const other = AgentExecutionKey(
        agent: AgentKey(sessionId: 'session-1', agentId: 'agent-1'),
        threadId: 'thread-1',
        instanceId: 'instance-8',
      );
      expect(key, isNot(other));
      expect(
        () => AgentExecutionKey.fromJson({
          'agent': {'sessionId': 'session-1', 'agentId': 'agent-1'},
          'threadId': 'thread-1',
          'instance_id': 'instance-7',
        }),
        // A mis-cased required key is reported as the missing contract key.
        _formatError('instanceId'),
      );
    });

    test('record kinds keep the storage labels in declaration order', () {
      expect(StatisticsRecordKind.values.map((kind) => kind.name), [
        'acp',
        'legacyEstimate',
        'native',
      ]);
      expect(StatisticsRecordKind.values.map((kind) => kind.label), [
        'acp',
        'legacy',
        'native',
      ]);
      expect(
        [
          StatisticsSource.agYLog.name,
          StatisticsEvidence.unknown.name,
          ObservationUnit.apiAttempt.name,
          ZeroCostReason.noCharge.name,
        ],
        ['agYLog', 'unknown', 'apiAttempt', 'noCharge'],
      );
    });
  });

  group('history contract', () {
    test('HistoryQuery defaults to 64 and rejects limits outside 1..128', () {
      expect(HistoryQuery().limit, 64);
      expect(HistoryQuery(limit: 1).limit, 1);
      expect(HistoryQuery(limit: 128).limit, 128);
      for (final limit in [0, -1, 129, 1000]) {
        expect(() => HistoryQuery(limit: limit), throwsA(isA<RangeError>()));
        expect(
          () => HistoryQuery.fromJson({'limit': limit}),
          _formatError('limit'),
        );
      }
      expect(
        HistoryQuery.fromJson({'limit': 128, 'cursor': null}).cursor,
        isNull,
      );
      const cursorJson = {
        'recordedAt': 5,
        'kind': 'legacyEstimate',
        'recordId': 'acp:gen-1:1',
      };
      expect(
        HistoryQuery.fromJson({'cursor': cursorJson, 'limit': 3}).toJson(),
        {'cursor': cursorJson, 'limit': 3},
      );
      // The wire carries the enum name; the storage label is not accepted.
      expect(
        () => HistoryQuery.fromJson({
          'cursor': {'recordedAt': 5, 'kind': 'legacy', 'recordId': 'x'},
          'limit': 3,
        }),
        _formatError('cursor.kind'),
      );
      expect(
        () => HistoryQuery.fromJson({
          'cursor': {'recordedAt': 5, 'kind': 'acp', 'recordId': ' '},
          'limit': 3,
        }),
        _formatError('cursor.recordId'),
      );
      expect(
        () => HistoryQuery.fromJson({'limit': 64, 'offset': 10}),
        _formatError('offset'),
      );
      expect(HistoryQuery().toJson(), {'cursor': null, 'limit': 64});
    });

    test(
      'page continuation must be the last item cursor, absent when empty',
      () {
        final page = AgentStatisticsPage.fromJson(_decode(_pageJson));
        expect(page.items.map((item) => item.observation.recordId), [
          'inference-raw',
          'acp:gen-1:3',
        ]);
        expect(page.items[0].kind, StatisticsRecordKind.native);
        expect(
          page.items[0].observation.source,
          StatisticsSource.legacyUnknown,
        );
        expect(page.items[1].observation.callCount, 3);
        expect(page.items[1].observation.correlation.runId, 'run-2');
        expect(
          page.items[1].observation.costs.actual.value.unknownReason,
          CostUnknownReason.missingUsage,
        );
        expect(page.nextCursor, page.items.last.cursor);
        expect(page.nextCursor!.recordedAt, 1700000050);
        expect(page.nextCursor!.kind, StatisticsRecordKind.acp);
        expect(AgentStatisticsPage.fromJson(_throughWire(page.toJson())), page);

        final json = _decode(_pageJson);
        final foreignCursor = _changed(json, [
          'nextCursor',
          'recordId',
        ], 'acp:gen-1:9');
        expect(
          () => AgentStatisticsPage.fromJson(foreignCursor),
          _formatError('nextCursor'),
        );
        final emptyWithCursor = _changed(
          _changed(json, ['items'], <Object?>[]),
          ['nextCursor', 'recordId'],
          'acp:gen-1:3',
        );
        expect(
          () => AgentStatisticsPage.fromJson(emptyWithCursor),
          _formatError('nextCursor'),
        );
        final lastPage = _changed(json, ['nextCursor'], null);
        expect(AgentStatisticsPage.fromJson(lastPage).nextCursor, isNull);
        expect(
          () => AgentStatisticsPage.fromJson(
            _changed(json, [
              'items',
              0,
              'observation',
              'timing',
              'firstOutputSource',
            ], 'n/a'),
          ),
          _formatError('items[0].observation.timing.firstOutputSource'),
        );
        final zero = _changed(
          json,
          ['items', 0, 'observation', 'costs', 'actual', 'value'],
          {
            'kind': 'zero',
            'reason': 'noCharge',
            'evidence': 'billingPolicy',
            'currency': null,
          },
        );
        final costs = AgentStatisticsPage.fromJson(zero)
            .items
            .first
            .observation
            .costs;
        expect(costs.standard.value.kind, CostValueKind.unknown);
        expect(costs.actual.value.kind, CostValueKind.zero);
        expect(costs.actual.value.currency, isNull);
        expect(costs.actual.value.zeroReason, ZeroCostReason.noCharge);
        expect(
          () => AgentStatisticsPage.fromJson(
            _changed(zero, [
              'items',
              0,
              'observation',
              'costs',
              'actual',
              'value',
              'amount',
            ], 0),
          ),
          _formatError('items[0].observation.costs.actual.value.amount'),
        );
      },
    );
  });
}

/// A copy of [active] with a different elapsed time, to prove value equality
/// is field based rather than identity based.
ActiveStatistics _activeWithOtherElapsed(ActiveStatistics active) =>
    ActiveStatistics(
      instanceId: active.instanceId,
      runId: active.runId,
      transportAttempt: active.transportAttempt,
      phase: active.phase,
      liveRate: active.liveRate,
      contextUsedTokens: active.contextUsedTokens,
      contextSizeTokens: active.contextSizeTokens,
      evidence: active.evidence,
      sourceSequence: active.sourceSequence,
      elapsedMs: active.elapsedMs + 1,
    );
