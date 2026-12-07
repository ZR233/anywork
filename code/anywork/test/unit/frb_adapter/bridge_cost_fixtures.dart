import 'package:anywork/src/rust/api/studio/types/cost.dart';

BridgeCostRecordCoverage bridgeRecordCoverage({
  int known = 0,
  int unknown = 0,
}) => BridgeCostRecordCoverage(
  knownNonzeroRecords: BigInt.from(known),
  zeroCostRecords: BigInt.zero,
  unknownRecords: BigInt.from(unknown),
  estimatedRecords: BigInt.from(known),
  confirmedRecords: BigInt.zero,
  coveredBySessionReport: BigInt.zero,
);

BridgeCostTotals bridgeTotals(
  BridgeCostCompleteness completeness, {
  List<BridgeCurrencyTotal> amounts = const [],
  int known = 0,
  int unknown = 0,
}) => BridgeCostTotals(
  amounts: amounts,
  completeness: completeness,
  coverage: BridgeCostCoverage(
    knownNonzeroRecords: BigInt.from(known),
    zeroCostRecords: BigInt.zero,
    unknownRecords: BigInt.from(unknown),
    nativeAttempts: bridgeRecordCoverage(known: known, unknown: unknown),
    acpPrompts: bridgeRecordCoverage(),
    sessionReports: [],
    hasUnresolvedReports: false,
    arithmeticGap: false,
    recordConflict: false,
  ),
);
