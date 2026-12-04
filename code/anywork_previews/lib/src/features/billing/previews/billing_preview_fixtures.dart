import 'package:anywork_client/statistics.dart';

const previewUnknown = CostTotals(
  amounts: [],
  coverage: CostCoverage.empty,
  completeness: CostCompleteness.unknown,
);
const previewZero = CostTotals(
  amounts: [],
  coverage: CostCoverage.empty,
  completeness: CostCompleteness.completeZero,
);

CostTotals previewPriced(
  String amount, {
  String currency = 'USD',
  bool confirmed = false,
}) => CostTotals(
  amounts: [
    CurrencyTotal(
      currency: currency,
      knownAmount: amount,
      estimatedAmount: confirmed ? null : amount,
      confirmedAmount: confirmed ? amount : null,
    ),
  ],
  coverage: const CostCoverage(
    knownNonzeroRecords: 1,
    zeroCostRecords: 0,
    unknownRecords: 0,
    nativeAttempts: CostRecordCoverage(
      knownNonzeroRecords: 1,
      zeroCostRecords: 0,
      unknownRecords: 0,
      estimatedRecords: 1,
      confirmedRecords: 0,
      coveredBySessionReport: 0,
    ),
    acpPrompts: CostRecordCoverage.empty,
    sessionReports: [],
    arithmeticGap: false,
    recordConflict: false,
  ),
  completeness: CostCompleteness.complete,
);

CostSummary previewAcpCosts(String amount) => CostSummary(
  standard: previewUnknown,
  actual: CostTotals(
    amounts: [
      CurrencyTotal(
        currency: 'USD',
        knownAmount: amount,
        confirmedAmount: amount,
      ),
    ],
    completeness: CostCompleteness.complete,
    coverage: const CostCoverage(
      knownNonzeroRecords: 1,
      zeroCostRecords: 0,
      unknownRecords: 0,
      nativeAttempts: CostRecordCoverage.empty,
      acpPrompts: CostRecordCoverage(
        knownNonzeroRecords: 1,
        zeroCostRecords: 0,
        unknownRecords: 0,
        estimatedRecords: 0,
        confirmedRecords: 1,
        coveredBySessionReport: 0,
      ),
      sessionReports: [],
      arithmeticGap: false,
      recordConflict: false,
    ),
  ),
);

const previewMixedCosts = CostSummary(
  standard: CostTotals(
    amounts: [
      CurrencyTotal(
        currency: 'USD',
        knownAmount: '12345678901234567.000001',
        estimatedAmount: '12345678901234567.000001',
      ),
      CurrencyTotal(
        currency: 'CNY',
        knownAmount: '0.00000009',
        estimatedAmount: '0.00000009',
      ),
    ],
    coverage: CostCoverage(
      knownNonzeroRecords: 2,
      zeroCostRecords: 0,
      unknownRecords: 1,
      nativeAttempts: CostRecordCoverage(
        knownNonzeroRecords: 2,
        zeroCostRecords: 0,
        unknownRecords: 0,
        estimatedRecords: 2,
        confirmedRecords: 0,
        coveredBySessionReport: 0,
      ),
      acpPrompts: CostRecordCoverage(
        knownNonzeroRecords: 0,
        zeroCostRecords: 0,
        unknownRecords: 1,
        estimatedRecords: 0,
        confirmedRecords: 0,
        coveredBySessionReport: 0,
      ),
      sessionReports: [],
      arithmeticGap: false,
      recordConflict: false,
    ),
    completeness: CostCompleteness.partial,
  ),
  actual: CostTotals(
    amounts: [
      CurrencyTotal(
        currency: 'USD',
        knownAmount: '0.86',
        confirmedAmount: '0.86',
      ),
    ],
    coverage: CostCoverage(
      knownNonzeroRecords: 1,
      zeroCostRecords: 1,
      unknownRecords: 0,
      nativeAttempts: CostRecordCoverage(
        knownNonzeroRecords: 0,
        zeroCostRecords: 1,
        unknownRecords: 0,
        estimatedRecords: 1,
        confirmedRecords: 0,
        coveredBySessionReport: 0,
      ),
      acpPrompts: CostRecordCoverage(
        knownNonzeroRecords: 1,
        zeroCostRecords: 0,
        unknownRecords: 0,
        estimatedRecords: 0,
        confirmedRecords: 1,
        coveredBySessionReport: 0,
      ),
      sessionReports: [],
      arithmeticGap: false,
      recordConflict: false,
    ),
    completeness: CostCompleteness.complete,
  ),
);
