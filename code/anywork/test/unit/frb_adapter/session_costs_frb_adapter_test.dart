import 'package:anywork_client/observation_requests.dart';
import 'package:anywork/src/rust/api/studio/observation/types.dart';
import 'package:anywork/src/infrastructure/frb/studio_api.dart';
import 'package:anywork/src/rust/api/studio/types/cost.dart';
import 'package:anywork/src/rust/api/studio/types/response.dart'
    as response_dto;
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';

import 'bridge_cost_fixtures.dart';

void main() {
  test('session baseline preserves dual costs, purposes and ledger health', () {
    const root = 'root-thread';
    const sessionId = 'session';
    const decimal = '1234567890123456789.001';
    final costs = BridgeCostSummary(
      standard: bridgeTotals(
        BridgeCostCompleteness.partial,
        known: 1,
        unknown: 2,
        amounts: [
          const BridgeCurrencyTotal(
            currency: 'USD',
            knownAmount: decimal,
            estimatedAmount: decimal,
          ),
        ],
      ),
      actual: bridgeTotals(BridgeCostCompleteness.completeZero),
    );
    SessionCostsStateView project(
      response_dto.BridgeSessionCostSnapshot? snapshot,
    ) {
      return decodeFrbObservationValue(
        StudioObservation.sessionCosts.requestFor(sessionId),
        BridgeObservationValue.sessionCosts(
          response_dto.BridgeSessionCostsSnapshot(
            rootThreadId: root,
            sessionId: sessionId,
            rootAgentId: "root-agent",
            archived: true,
            ledgerRevision: BigInt.from(73),
            statisticsPending: true,
            globalWriterStatisticsGap: true,
            cost: snapshot,
          ),
        ),
      ) as SessionCostsStateView;
    }

    final reading = project(
      response_dto.BridgeSessionCostSnapshot(
        costs: costs,
        purposeCosts: [
          response_dto.BridgePurposeCostSnapshot(purpose: null, costs: costs),
        ],
      ),
    );
    expect(reading.statisticsPending, isTrue);
    expect(
      (reading.sessionId, reading.rootThreadId, reading.rootAgentId),
      (sessionId, root, "root-agent"),
    );
    expect(
      (reading.archived, reading.statisticsGap, reading.ledgerRevision),
      (true, true, 73),
    );
    final session = reading.cost!;
    expect(session.sessionId, sessionId);
    expect(session.costs.standard.amounts.single.knownAmount, decimal);
    expect(session.costs.standard.coverage.nativeAttempts.unknownRecords, 2);
    expect(session.costs.standard.completeness, CostCompleteness.partial);
    expect(session.costs.actual.completeness, CostCompleteness.completeZero);
    expect(session.purposeCosts.single.purpose, isNull);
    expect(session.purposeCosts.single.costs, session.costs);
    expect(project(null).cost, isNull);
  });
}
