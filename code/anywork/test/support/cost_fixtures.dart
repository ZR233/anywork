import 'package:anywork_client/statistics.dart';

const partialUsdCosts = CostSummary(
  standard: CostTotals(
    amounts: [
      CurrencyTotal(
        currency: 'USD',
        knownAmount: '0.25',
        estimatedAmount: '0.25',
      ),
    ],
    coverage: CostCoverage.empty,
    completeness: CostCompleteness.partial,
  ),
  actual: CostTotals(
    amounts: [],
    coverage: CostCoverage.empty,
    completeness: CostCompleteness.unknown,
  ),
);
