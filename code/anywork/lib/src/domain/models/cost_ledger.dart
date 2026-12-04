import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart' show UsageCostGroupBy;

/// The grouped product projection is returned atomically with its own totals.
typedef CostLedgerGroup = ({String? id, int? utcDay, CostSummary costs});
typedef CostLedgerProjection = ({
  BigInt revision,
  CostSummary costs,
  StatisticsHealth health,
  List<CostLedgerGroup> groups,
});

typedef CostLedgerQuery = ({
  String? sessionId,
  int? startUtc,
  int? endUtc,
  UsageCostGroupBy groupBy,
});

abstract interface class CostLedgerPort {
  Future<CostLedgerProjection> readCostLedger(CostLedgerQuery query);
}
