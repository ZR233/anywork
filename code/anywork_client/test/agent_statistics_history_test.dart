import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';
import 'package:test/test.dart';

import 'support/agent_statistics_fake_port.dart';

final _agentA = AgentKey(sessionId: 'session-1', agentId: 'agent-1');
final _agentB = AgentKey(sessionId: 'session-1', agentId: 'agent-2');

/// 37 records with three ties per second across every kind and descending
/// record ids, so a cursor that ignores any part of the key would skip or
/// repeat rows.
List<AgentStatisticsRecord> _tiedHistory() => [
  for (var index = 0; index < 37; index++)
    AgentStatisticsRecord(
      recordedAt: 1700000000 - index ~/ 3,
      kind: StatisticsRecordKind.values[index % 3],
      observation: TerminalObservation(
        costs: UsageCosts.empty,
        recordId: index % 2 == 0
            ? 'acp:gen-1:${100 - index}'
            : 'inference-${100 - index}',
        unit: index % 2 == 0
            ? ObservationUnit.acpPrompt
            : ObservationUnit.apiAttempt,
        source: index % 2 == 0
            ? StatisticsSource.acpProtocol
            : StatisticsSource.nativeApi,
        outcome: ObservationOutcome.succeeded,
        completedAt: 1700000000 - index ~/ 3,
        usage: UsageCounters(outputTokens: index),
        timing: const TimingObservation(),
        usageStatus: UsageReportStatus.reported,
        evidence: StatisticsEvidence.measured,
      ),
    ),
];

void main() {
  late FakeAgentStatisticsPort port;
  late AgentStatisticsRepository repository;

  setUp(() {
    port = FakeAgentStatisticsPort();
    repository = createAgentStatisticsRepository(port: port, owner: 'test');
  });

  test('keyset pages stitch the whole history without repeats or gaps for every page size', () async {
    final records = _tiedHistory();
    final expected = List.of(records)..sort(compareHistoryRecords);
    port.history[_agentA] = records.reversed.toList();

    for (final limit in [1, 2, 3, 7, 64, 128]) {
      port.historyQueries.clear();
      final stitched = <AgentStatisticsRecord>[];
      HistoryCursor? cursor;
      var pages = 0;
      while (true) {
        final result = await repository.queryHistory(
          _agentA,
          HistoryQuery(cursor: cursor, limit: limit),
        );
        switch (result) {
          case AgentStatisticsFound<AgentStatisticsPage>(:final value):
            // A full page continues at its last item; a partial page is the
            // end of the history, like the ledger contract.
            expect(
              value.nextCursor,
              value.items.length == limit ? value.items.last.cursor : null,
            );
            stitched.addAll(value.items);
            cursor = value.nextCursor;
          case AgentStatisticsNotFound<AgentStatisticsPage>():
            fail('the agent is known to the runtime');
        }
        pages++;
        expect(pages, lessThan(100), reason: 'pagination must terminate');
        if (cursor == null) break;
      }
      expect(stitched, expected, reason: 'limit $limit');
      expect(
        stitched.map((item) => item.observation.recordId).toSet(),
        hasLength(expected.length),
        reason: 'limit $limit repeats a record',
      );
      // A full page always carries a continuation, so the walk ends with one
      // empty page after the last full one.
      expect(pages, expected.length ~/ limit + 1, reason: 'limit $limit');
      expect(
        port.historyQueries.map((read) => read.query.limit),
        everyElement(limit),
      );
      expect(
        port.historyQueries.map((read) => read.agent),
        everyElement(_agentA),
      );
      // Every continuation is exactly the position of the previous page's last
      // item, and the first read starts at the newest record.
      expect(port.historyQueries.first.query.cursor, isNull);
      for (var index = 1; index < port.historyQueries.length; index++) {
        final previousPage = stitched
            .skip((index - 1) * limit)
            .take(limit)
            .toList();
        expect(
          port.historyQueries[index].query.cursor,
          previousPage.last.cursor,
          reason: 'limit $limit, page $index',
        );
      }
    }
  });

  test('every query carries the agent it was asked for', () async {
    port.history[_agentA] = _tiedHistory();
    port.history[_agentB] = _tiedHistory().take(3).toList();
    await repository.queryHistory(_agentA, HistoryQuery(limit: 5));
    await repository.queryHistory(_agentB, HistoryQuery(limit: 5));
    expect(port.historyQueries.map((read) => read.agent), [_agentA, _agentB]);
  });

  test('an empty history and an unknown agent are different answers', () async {
    port.unknownAgents.add(_agentB);
    final empty = await repository.queryHistory(_agentA, HistoryQuery());
    expect(empty, isA<AgentStatisticsFound<AgentStatisticsPage>>());
    final page = (empty as AgentStatisticsFound<AgentStatisticsPage>).value;
    expect(page.items, isEmpty);
    expect(page.nextCursor, isNull);

    final unknown = await repository.queryHistory(_agentB, HistoryQuery());
    expect(
      unknown,
      isA<AgentStatisticsNotFound<AgentStatisticsPage>>().having(
        (r) => r.agent,
        'agent',
        _agentB,
      ),
    );
  });

  test(
    'an invalid limit is rejected before any read reaches the source',
    () async {
      expect(() => HistoryQuery(limit: 0), throwsA(isA<RangeError>()));
      expect(
        () => HistoryQuery(limit: HistoryQuery.maxLimit + 1),
        throwsA(isA<RangeError>()),
      );
      expect(
        () => HistoryQuery.fromJson({'limit': HistoryQuery.maxLimit + 1}),
        throwsA(
          isA<StatisticsFormatException>().having(
            (e) => e.path,
            'path',
            'limit',
          ),
        ),
      );
      expect(port.historyQueries, isEmpty);
      final report = await repository.close(
        budget: ClientCloseBudget(const Duration(seconds: 5)),
      );
      expect(report.complete, isTrue);
    },
  );
}
