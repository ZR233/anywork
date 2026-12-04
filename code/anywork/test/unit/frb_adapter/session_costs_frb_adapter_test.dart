import 'package:anywork/src/infrastructure/frb/studio_api.dart';
import 'package:anywork/src/rust/api/studio/types/cost.dart';
import 'package:anywork/src/rust/api/studio/types/product_topic.dart'
    as topic_dto;
import 'package:anywork/src/rust/api/studio/types/response.dart'
    as response_dto;
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';

import 'bridge_cost_fixtures.dart';

void main() {
  test('session baseline preserves dual costs, purposes and ledger health', () {
    const root = 'root-thread';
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
      final frame = productTopicFrameFromEnvelope(
        const SessionCostsTopic(rootThreadId: root),
        topic_dto.BridgeProductTopicStreamEnvelope.baseline(
          topic: const topic_dto.BridgeProductTopic.sessionCosts(
            rootThreadId: root,
          ),
          revision: BigInt.one,
          state: topic_dto.BridgeProductBaseline.sessionCosts(
            response_dto.BridgeSessionCostsState(
              rootThreadId: root,
              revision: BigInt.one,
              updatedAt: 0,
              statisticsPending: true,
              statisticsGap: false,
              readFailed: true,
              cost: snapshot,
            ),
          ),
        ),
      ) as ProductTopicBaselineFrame;
      return (frame.state as SessionCostsBaseline).state;
    }

    final reading = project(
      response_dto.BridgeSessionCostSnapshot(
        rootThreadId: root,
        costs: costs,
        purposeCosts: [
          response_dto.BridgePurposeCostSnapshot(purpose: null, costs: costs),
        ],
      ),
    );
    expect(reading.statisticsPending, isTrue);
    expect(reading.readFailed, isTrue);
    final session = reading.cost!;
    expect(session.rootThreadId, root);
    expect(session.costs.standard.amounts.single.knownAmount, decimal);
    expect(session.costs.standard.coverage.nativeAttempts.unknownRecords, 2);
    expect(session.costs.standard.completeness, CostCompleteness.partial);
    expect(session.costs.actual.completeness, CostCompleteness.completeZero);
    expect(session.purposeCosts.single.purpose, isNull);
    expect(session.purposeCosts.single.costs, session.costs);
    expect(project(null).cost, isNull);
  });
}
