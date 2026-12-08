part of 'agent_statistics_models.dart';

enum CostCompleteness { empty, completeZero, complete, partial, unknown }

enum ReportedCostKind { standard, actual, unclassified }

enum AcpCostGap {
  unclassified,
  unspecifiedCoverage,
  ambiguousOverlap,
  adoptedPrefix,
  currencyChanged,
  staleExecution,
  outOfOrder,
  regression,
  conflict,
  arithmetic,
}

final class CostRecordCoverage {
  const CostRecordCoverage({
    required this.knownNonzeroRecords,
    required this.zeroCostRecords,
    required this.unknownRecords,
    required this.estimatedRecords,
    required this.confirmedRecords,
    required this.coveredBySessionReport,
  });
  static const empty = CostRecordCoverage(
    knownNonzeroRecords: 0,
    zeroCostRecords: 0,
    unknownRecords: 0,
    estimatedRecords: 0,
    confirmedRecords: 0,
    coveredBySessionReport: 0,
  );
  factory CostRecordCoverage.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static CostRecordCoverage _read(_JsonReader reader) => CostRecordCoverage(
    knownNonzeroRecords: reader.unsigned('knownNonzeroRecords'),
    zeroCostRecords: reader.unsigned('zeroCostRecords'),
    unknownRecords: reader.unsigned('unknownRecords'),
    estimatedRecords: reader.unsigned('estimatedRecords'),
    confirmedRecords: reader.unsigned('confirmedRecords'),
    coveredBySessionReport: reader.unsigned('coveredBySessionReport'),
  );
  final int knownNonzeroRecords;
  final int zeroCostRecords;
  final int unknownRecords;
  final int estimatedRecords;
  final int confirmedRecords;
  final int coveredBySessionReport;
  Map<String, Object?> toJson() => {
    'knownNonzeroRecords': knownNonzeroRecords,
    'zeroCostRecords': zeroCostRecords,
    'unknownRecords': unknownRecords,
    'estimatedRecords': estimatedRecords,
    'confirmedRecords': confirmedRecords,
    'coveredBySessionReport': coveredBySessionReport,
  };
  @override
  bool operator ==(Object other) =>
      other is CostRecordCoverage &&
      knownNonzeroRecords == other.knownNonzeroRecords &&
      zeroCostRecords == other.zeroCostRecords &&
      unknownRecords == other.unknownRecords &&
      estimatedRecords == other.estimatedRecords &&
      confirmedRecords == other.confirmedRecords &&
      coveredBySessionReport == other.coveredBySessionReport;
  @override
  int get hashCode => Object.hash(
    knownNonzeroRecords,
    zeroCostRecords,
    unknownRecords,
    estimatedRecords,
    confirmedRecords,
    coveredBySessionReport,
  );
}

final class AcpCostInterval {
  const AcpCostInterval({required this.start, required this.end});
  factory AcpCostInterval.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static AcpCostInterval _read(_JsonReader reader) => AcpCostInterval(
    start: reader.unsigned('start'),
    end: reader.unsigned('end'),
  );
  final int start;
  final int end;
  Map<String, Object?> toJson() => {'start': start, 'end': end};
  @override
  bool operator ==(Object other) =>
      other is AcpCostInterval && start == other.start && end == other.end;
  @override
  int get hashCode => Object.hash(start, end);
}

final class AcpRemoteSession {
  const AcpRemoteSession({
    required this.accountId,
    required this.externalSessionId,
  });
  factory AcpRemoteSession.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static AcpRemoteSession _read(_JsonReader reader) => AcpRemoteSession(
    accountId: reader.nonBlankString('accountId'),
    externalSessionId: reader.nonBlankString('externalSessionId'),
  );
  final String accountId;
  final String externalSessionId;
  Map<String, Object?> toJson() => {
    'accountId': accountId,
    'externalSessionId': externalSessionId,
  };
  @override
  bool operator ==(Object other) =>
      other is AcpRemoteSession &&
      accountId == other.accountId &&
      externalSessionId == other.externalSessionId;
  @override
  int get hashCode => Object.hash(accountId, externalSessionId);
}

final class AcpCostScopeCoverage {
  const AcpCostScopeCoverage({
    required this.session,
    required this.currency,
    required this.kind,
    this.coveredScope,
    required this.unresolvedScope,
    required this.estimatedReports,
    required this.confirmedReports,
  });
  factory AcpCostScopeCoverage.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static AcpCostScopeCoverage _read(_JsonReader reader) => AcpCostScopeCoverage(
    session: reader.object('session', AcpRemoteSession._read),
    currency: reader.nonBlankString('currency'),
    kind: reader.enumeration('kind', ReportedCostKind.values),
    coveredScope: reader.optionalObject('coveredScope', AcpCostInterval._read),
    unresolvedScope: reader.array(
      'unresolvedScope',
      (value, path) => _JsonReader._enumeration(value, path, AcpCostGap.values),
    ),
    estimatedReports: reader.unsigned('estimatedReports'),
    confirmedReports: reader.unsigned('confirmedReports'),
  );
  final AcpRemoteSession session;
  final String currency;
  final ReportedCostKind kind;
  final AcpCostInterval? coveredScope;
  final List<AcpCostGap> unresolvedScope;
  final int estimatedReports;
  final int confirmedReports;
  Map<String, Object?> toJson() => {
    'session': session.toJson(),
    'currency': currency,
    'kind': kind.name,
    'coveredScope': coveredScope?.toJson(),
    'unresolvedScope': [for (final item in unresolvedScope) item.name],
    'estimatedReports': estimatedReports,
    'confirmedReports': confirmedReports,
  };
  @override
  bool operator ==(Object other) =>
      other is AcpCostScopeCoverage &&
      session == other.session &&
      currency == other.currency &&
      kind == other.kind &&
      coveredScope == other.coveredScope &&
      listEquals(unresolvedScope, other.unresolvedScope) &&
      estimatedReports == other.estimatedReports &&
      confirmedReports == other.confirmedReports;
  @override
  int get hashCode => Object.hash(
    session,
    currency,
    kind,
    coveredScope,
    Object.hashAll(unresolvedScope),
    estimatedReports,
    confirmedReports,
  );
}

final class CostCoverage {
  const CostCoverage({
    required this.knownNonzeroRecords,
    required this.zeroCostRecords,
    required this.unknownRecords,
    required this.nativeAttempts,
    required this.acpPrompts,
    required this.sessionReports,
    this.hasUnresolvedReports = false,
    required this.arithmeticGap,
    required this.recordConflict,
  });
  static const empty = CostCoverage(
    knownNonzeroRecords: 0,
    zeroCostRecords: 0,
    unknownRecords: 0,
    nativeAttempts: CostRecordCoverage.empty,
    acpPrompts: CostRecordCoverage.empty,
    sessionReports: [],
    arithmeticGap: false,
    recordConflict: false,
  );
  factory CostCoverage.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static CostCoverage _read(_JsonReader reader) => CostCoverage(
    knownNonzeroRecords: reader.unsigned('knownNonzeroRecords'),
    zeroCostRecords: reader.unsigned('zeroCostRecords'),
    unknownRecords: reader.unsigned('unknownRecords'),
    nativeAttempts: reader.object('nativeAttempts', CostRecordCoverage._read),
    acpPrompts: reader.object('acpPrompts', CostRecordCoverage._read),
    sessionReports: reader.objectList(
      'sessionReports',
      AcpCostScopeCoverage._read,
    ),
    hasUnresolvedReports:
        reader.optionalBoolean('hasUnresolvedReports') ?? false,
    arithmeticGap: reader.boolean('arithmeticGap'),
    recordConflict: reader.boolean('recordConflict'),
  );
  final int knownNonzeroRecords;
  final int zeroCostRecords;
  final int unknownRecords;
  final CostRecordCoverage nativeAttempts;
  final CostRecordCoverage acpPrompts;
  final List<AcpCostScopeCoverage> sessionReports;
  final bool hasUnresolvedReports;
  final bool arithmeticGap;
  final bool recordConflict;
  Map<String, Object?> toJson() => {
    'knownNonzeroRecords': knownNonzeroRecords,
    'zeroCostRecords': zeroCostRecords,
    'unknownRecords': unknownRecords,
    'nativeAttempts': nativeAttempts.toJson(),
    'acpPrompts': acpPrompts.toJson(),
    'sessionReports': [for (final item in sessionReports) item.toJson()],
    if (hasUnresolvedReports) 'hasUnresolvedReports': true,
    'arithmeticGap': arithmeticGap,
    'recordConflict': recordConflict,
  };
  @override
  bool operator ==(Object other) =>
      other is CostCoverage &&
      knownNonzeroRecords == other.knownNonzeroRecords &&
      zeroCostRecords == other.zeroCostRecords &&
      unknownRecords == other.unknownRecords &&
      nativeAttempts == other.nativeAttempts &&
      acpPrompts == other.acpPrompts &&
      listEquals(sessionReports, other.sessionReports) &&
      hasUnresolvedReports == other.hasUnresolvedReports &&
      arithmeticGap == other.arithmeticGap &&
      recordConflict == other.recordConflict;
  @override
  int get hashCode => Object.hash(
    knownNonzeroRecords,
    zeroCostRecords,
    unknownRecords,
    nativeAttempts,
    acpPrompts,
    Object.hashAll(sessionReports),
    hasUnresolvedReports,
    arithmeticGap,
    recordConflict,
  );
}

final class CurrencyTotal {
  const CurrencyTotal({
    required this.currency,
    required this.knownAmount,
    this.estimatedAmount,
    this.confirmedAmount,
  });
  factory CurrencyTotal.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static CurrencyTotal _read(_JsonReader reader) => CurrencyTotal(
    currency: reader.nonBlankString('currency'),
    knownAmount: reader.moneyDecimal('knownAmount'),
    estimatedAmount: reader.optionalMoneyDecimal('estimatedAmount'),
    confirmedAmount: reader.optionalMoneyDecimal('confirmedAmount'),
  );
  final String currency;
  final String knownAmount;
  final String? estimatedAmount;
  final String? confirmedAmount;
  Map<String, Object?> toJson() => {
    'currency': currency,
    'knownAmount': knownAmount,
    'estimatedAmount': estimatedAmount,
    'confirmedAmount': confirmedAmount,
  };
  @override
  bool operator ==(Object other) =>
      other is CurrencyTotal &&
      currency == other.currency &&
      knownAmount == other.knownAmount &&
      estimatedAmount == other.estimatedAmount &&
      confirmedAmount == other.confirmedAmount;
  @override
  int get hashCode =>
      Object.hash(currency, knownAmount, estimatedAmount, confirmedAmount);
}

final class CostTotals {
  const CostTotals({
    required this.amounts,
    required this.coverage,
    required this.completeness,
  });
  static const empty = CostTotals(
    amounts: [],
    coverage: CostCoverage.empty,
    completeness: CostCompleteness.empty,
  );
  factory CostTotals.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static CostTotals _read(_JsonReader reader) {
    final amounts = reader.objectList('amounts', CurrencyTotal._read);
    if ({for (final row in amounts) row.currency}.length != amounts.length) {
      throw StatisticsFormatException(
        'lists a currency more than once',
        path: reader.at('amounts'),
      );
    }
    return CostTotals(
      amounts: amounts,
      coverage: reader.object('coverage', CostCoverage._read),
      completeness: reader.enumeration('completeness', CostCompleteness.values),
    );
  }

  final List<CurrencyTotal> amounts;
  final CostCoverage coverage;
  final CostCompleteness completeness;
  Map<String, Object?> toJson() => {
    'amounts': [for (final item in amounts) item.toJson()],
    'coverage': coverage.toJson(),
    'completeness': completeness.name,
  };
  @override
  bool operator ==(Object other) =>
      other is CostTotals &&
      listEquals(amounts, other.amounts) &&
      coverage == other.coverage &&
      completeness == other.completeness;
  @override
  int get hashCode =>
      Object.hash(Object.hashAll(amounts), coverage, completeness);
}

/// Two independent ledger dimensions. Empty, unknown, and explicit zero are distinct.
final class CostSummary {
  const CostSummary({required this.standard, required this.actual});
  static const empty = CostSummary(
    standard: CostTotals.empty,
    actual: CostTotals.empty,
  );
  factory CostSummary.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static CostSummary _read(_JsonReader reader) => CostSummary(
    standard: reader.object('standard', CostTotals._read),
    actual: reader.object('actual', CostTotals._read),
  );
  final CostTotals standard;
  final CostTotals actual;
  Map<String, Object?> toJson() => {
    'standard': standard.toJson(),
    'actual': actual.toJson(),
  };
  @override
  bool operator ==(Object other) =>
      other is CostSummary &&
      standard == other.standard &&
      actual == other.actual;
  @override
  int get hashCode => Object.hash(standard, actual);
}

final class Money {
  const Money({required this.currency, required this.amount});
  factory Money.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static Money _read(_JsonReader reader) => Money(
    currency: reader.nonBlankString('currency'),
    amount: reader.moneyDecimal('amount'),
  );
  static Money _readSavings(_JsonReader reader) => Money(
    currency: reader.nonBlankString('currency'),
    amount: reader.signedDecimal('amount'),
  );
  final String currency;
  final String amount;
  Map<String, Object?> toJson() => {'currency': currency, 'amount': amount};
  @override
  bool operator ==(Object other) =>
      other is Money && currency == other.currency && amount == other.amount;
  @override
  int get hashCode => Object.hash(currency, amount);
}

final class UsageCostSummary {
  const UsageCostSummary({
    required this.incomplete,
    required this.knownCalls,
    required this.unknownCalls,
    required this.zeroCalls,
    required this.estimates,
    required this.confirmations,
    required this.cacheSavings,
  });
  static const empty = UsageCostSummary(
    incomplete: false,
    knownCalls: 0,
    unknownCalls: 0,
    zeroCalls: 0,
    estimates: [],
    confirmations: [],
    cacheSavings: [],
  );
  factory UsageCostSummary.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static UsageCostSummary _read(_JsonReader reader) => UsageCostSummary(
    incomplete: reader.boolean('incomplete'),
    knownCalls: reader.unsigned('knownCalls'),
    unknownCalls: reader.unsigned('unknownCalls'),
    zeroCalls: reader.unsigned('zeroCalls'),
    estimates: reader.objectList('estimatedCosts', Money._read),
    confirmations: reader.objectList('confirmedCosts', Money._read),
    cacheSavings: reader.objectList('cacheSavings', Money._readSavings),
  );
  final bool incomplete;
  final int knownCalls;
  final int unknownCalls;
  final int zeroCalls;
  final List<Money> estimates;
  final List<Money> confirmations;
  final List<Money> cacheSavings;
  Map<String, Object?> toJson() => {
    'incomplete': incomplete,
    'knownCalls': knownCalls,
    'unknownCalls': unknownCalls,
    'zeroCalls': zeroCalls,
    'estimatedCosts': [for (final item in estimates) item.toJson()],
    'confirmedCosts': [for (final item in confirmations) item.toJson()],
    'cacheSavings': [for (final item in cacheSavings) item.toJson()],
  };
  @override
  bool operator ==(Object other) =>
      other is UsageCostSummary &&
      incomplete == other.incomplete &&
      knownCalls == other.knownCalls &&
      unknownCalls == other.unknownCalls &&
      zeroCalls == other.zeroCalls &&
      listEquals(estimates, other.estimates) &&
      listEquals(confirmations, other.confirmations) &&
      listEquals(cacheSavings, other.cacheSavings);
  @override
  int get hashCode => Object.hash(
    incomplete,
    knownCalls,
    unknownCalls,
    zeroCalls,
    Object.hashAll(estimates),
    Object.hashAll(confirmations),
    Object.hashAll(cacheSavings),
  );
}

/// Cumulative usage/export pricing, not the committed SQLite cost projection.
final class UsagePricingSummary {
  const UsagePricingSummary({
    required this.standard,
    required this.actual,
    this.legacyUnclassified,
  });
  static const empty = UsagePricingSummary(
    standard: UsageCostSummary.empty,
    actual: UsageCostSummary.empty,
  );
  factory UsagePricingSummary.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static UsagePricingSummary _read(_JsonReader reader) => UsagePricingSummary(
    standard: reader.object('standard', UsageCostSummary._read),
    actual: reader.object('actual', UsageCostSummary._read),
    legacyUnclassified: reader.optionalNonBlankString('legacyUnclassified'),
  );
  final UsageCostSummary standard;
  final UsageCostSummary actual;
  final String? legacyUnclassified;
  Map<String, Object?> toJson() => {
    'standard': standard.toJson(),
    'actual': actual.toJson(),
    if (legacyUnclassified != null) 'legacyUnclassified': legacyUnclassified,
  };
  @override
  bool operator ==(Object other) =>
      other is UsagePricingSummary &&
      standard == other.standard &&
      actual == other.actual &&
      legacyUnclassified == other.legacyUnclassified;
  @override
  int get hashCode => Object.hash(standard, actual, legacyUnclassified);
}

final class TokenPriceTier {
  const TokenPriceTier({
    this.serviceTier,
    required this.inputFrom,
    this.inputUntil,
    required this.outputFrom,
    this.outputUntil,
    required this.inputPerMtok,
    required this.outputPerMtok,
    this.cacheReadPerMtok,
    this.cacheWritePerMtok,
  });
  factory TokenPriceTier.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static TokenPriceTier _read(_JsonReader reader) => TokenPriceTier(
    serviceTier: reader.optionalNonBlankString('serviceTier'),
    inputFrom: reader.unsigned('inputFrom'),
    inputUntil: reader.optionalUnsigned('inputUntil'),
    outputFrom: reader.unsigned('outputFrom'),
    outputUntil: reader.optionalUnsigned('outputUntil'),
    inputPerMtok: reader.moneyDecimal('inputPerMtok'),
    outputPerMtok: reader.moneyDecimal('outputPerMtok'),
    cacheReadPerMtok: reader.optionalMoneyDecimal('cacheReadPerMtok'),
    cacheWritePerMtok: reader.optionalMoneyDecimal('cacheWritePerMtok'),
  );
  final String? serviceTier;
  final int inputFrom;
  final int? inputUntil;
  final int outputFrom;
  final int? outputUntil;
  final String inputPerMtok;
  final String outputPerMtok;
  final String? cacheReadPerMtok;
  final String? cacheWritePerMtok;
  Map<String, Object?> toJson() => {
    if (serviceTier != null) 'serviceTier': serviceTier,
    'inputFrom': inputFrom,
    if (inputUntil != null) 'inputUntil': inputUntil,
    'outputFrom': outputFrom,
    if (outputUntil != null) 'outputUntil': outputUntil,
    'inputPerMtok': inputPerMtok,
    'outputPerMtok': outputPerMtok,
    if (cacheReadPerMtok != null) 'cacheReadPerMtok': cacheReadPerMtok,
    if (cacheWritePerMtok != null) 'cacheWritePerMtok': cacheWritePerMtok,
  };
  @override
  bool operator ==(Object other) =>
      other is TokenPriceTier &&
      serviceTier == other.serviceTier &&
      inputFrom == other.inputFrom &&
      inputUntil == other.inputUntil &&
      outputFrom == other.outputFrom &&
      outputUntil == other.outputUntil &&
      inputPerMtok == other.inputPerMtok &&
      outputPerMtok == other.outputPerMtok &&
      cacheReadPerMtok == other.cacheReadPerMtok &&
      cacheWritePerMtok == other.cacheWritePerMtok;
  @override
  int get hashCode => Object.hash(
    serviceTier,
    inputFrom,
    inputUntil,
    outputFrom,
    outputUntil,
    inputPerMtok,
    outputPerMtok,
    cacheReadPerMtok,
    cacheWritePerMtok,
  );
}

final class DailyPriceWindow {
  const DailyPriceWindow({required this.startMinute, required this.endMinute});
  factory DailyPriceWindow.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static DailyPriceWindow _read(_JsonReader reader) => DailyPriceWindow(
    startMinute: reader.unsigned('startMinute'),
    endMinute: reader.unsigned('endMinute'),
  );
  final int startMinute;
  final int endMinute;
  Map<String, Object?> toJson() => {
    'startMinute': startMinute,
    'endMinute': endMinute,
  };
  @override
  bool operator ==(Object other) =>
      other is DailyPriceWindow &&
      startMinute == other.startMinute &&
      endMinute == other.endMinute;
  @override
  int get hashCode => Object.hash(startMinute, endMinute);
}

final class WeeklyPriceAdjustment {
  const WeeklyPriceAdjustment({
    required this.utcOffsetMinutes,
    required this.weekdays,
    required this.windows,
    required this.multiplier,
    this.timeZone,
    this.excludedDates = const [],
    this.effectiveFrom,
    this.effectiveUntil,
  });
  factory WeeklyPriceAdjustment.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static WeeklyPriceAdjustment _read(_JsonReader reader) =>
      WeeklyPriceAdjustment(
        utcOffsetMinutes: reader.integer('utcOffsetMinutes'),
        weekdays: reader.array('weekdays', _JsonReader._unsigned),
        windows: reader.objectList('windows', DailyPriceWindow._read),
        multiplier: reader.moneyDecimal('multiplier'),
        timeZone: reader.optionalNonBlankString('timeZone'),
        excludedDates:
            reader.optionalArray('excludedDates', _JsonReader._text) ??
            const [],
        effectiveFrom: reader.optionalInteger('effectiveFrom'),
        effectiveUntil: reader.optionalInteger('effectiveUntil'),
      );
  final int utcOffsetMinutes;
  final List<int> weekdays;
  final List<DailyPriceWindow> windows;
  final String multiplier;
  final String? timeZone;
  final List<String> excludedDates;
  final int? effectiveFrom;
  final int? effectiveUntil;
  Map<String, Object?> toJson() => {
    'utcOffsetMinutes': utcOffsetMinutes,
    'weekdays': weekdays,
    'windows': [for (final item in windows) item.toJson()],
    'multiplier': multiplier,
    if (timeZone != null) 'timeZone': timeZone,
    if (excludedDates.isNotEmpty) 'excludedDates': excludedDates,
    if (effectiveFrom != null) 'effectiveFrom': effectiveFrom,
    if (effectiveUntil != null) 'effectiveUntil': effectiveUntil,
  };
  @override
  bool operator ==(Object other) =>
      other is WeeklyPriceAdjustment &&
      utcOffsetMinutes == other.utcOffsetMinutes &&
      listEquals(weekdays, other.weekdays) &&
      listEquals(windows, other.windows) &&
      multiplier == other.multiplier &&
      timeZone == other.timeZone &&
      listEquals(excludedDates, other.excludedDates) &&
      effectiveFrom == other.effectiveFrom &&
      effectiveUntil == other.effectiveUntil;
  @override
  int get hashCode => Object.hash(
    utcOffsetMinutes,
    Object.hashAll(weekdays),
    Object.hashAll(windows),
    multiplier,
    timeZone,
    Object.hashAll(excludedDates),
    effectiveFrom,
    effectiveUntil,
  );
}

enum TariffSourceKind {
  official,
  accountConfiguration,
  providerDiscovery,
  accountContract,
}

final class TariffSource {
  const TariffSource({
    required this.kind,
    required this.reference,
    required this.verifiedAt,
    this.serviceTier,
    this.version,
    this.effectiveFrom,
    this.effectiveUntil,
  });
  factory TariffSource.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static TariffSource _read(_JsonReader reader) => TariffSource(
    kind: reader.enumeration('kind', TariffSourceKind.values),
    reference: reader.nonBlankString('reference'),
    verifiedAt: reader.integer('verifiedAt'),
    serviceTier: reader.optionalNonBlankString('serviceTier'),
    version: reader.optionalNonBlankString('version'),
    effectiveFrom: reader.optionalInteger('effectiveFrom'),
    effectiveUntil: reader.optionalInteger('effectiveUntil'),
  );
  final TariffSourceKind kind;
  final String reference;
  final int verifiedAt;
  final String? serviceTier;
  final String? version;
  final int? effectiveFrom;
  final int? effectiveUntil;
  Map<String, Object?> toJson() => {
    'kind': kind.name,
    'reference': reference,
    'verifiedAt': verifiedAt,
    'serviceTier': serviceTier,
    'version': version,
    if (effectiveFrom != null) 'effectiveFrom': effectiveFrom,
    if (effectiveUntil != null) 'effectiveUntil': effectiveUntil,
  };
  @override
  bool operator ==(Object other) =>
      other is TariffSource &&
      kind == other.kind &&
      reference == other.reference &&
      verifiedAt == other.verifiedAt &&
      serviceTier == other.serviceTier &&
      version == other.version &&
      effectiveFrom == other.effectiveFrom &&
      effectiveUntil == other.effectiveUntil;
  @override
  int get hashCode => Object.hash(
    kind,
    reference,
    verifiedAt,
    serviceTier,
    version,
    effectiveFrom,
    effectiveUntil,
  );
}

final class CanonicalModelId {
  const CanonicalModelId({required this.providerId, required this.modelId});
  factory CanonicalModelId.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static CanonicalModelId _read(_JsonReader reader) => CanonicalModelId(
    providerId: reader.nonBlankString('providerId'),
    modelId: reader.nonBlankString('modelId'),
  );
  final String providerId;
  final String modelId;
  Map<String, Object?> toJson() => {
    'providerId': providerId,
    'modelId': modelId,
  };
  @override
  bool operator ==(Object other) =>
      other is CanonicalModelId &&
      providerId == other.providerId &&
      modelId == other.modelId;
  @override
  int get hashCode => Object.hash(providerId, modelId);
}

final class TariffSnapshot {
  const TariffSnapshot({
    required this.modelIdentity,
    required this.currency,
    this.serviceTier,
    required this.source,
    required this.tier,
    this.weeklyAdjustment,
    required this.multiplier,
    this.resolvedAt,
    this.resolvedRates,
  });
  factory TariffSnapshot.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static TariffSnapshot _read(_JsonReader reader) => TariffSnapshot(
    modelIdentity: reader.object('modelIdentity', CanonicalModelId._read),
    currency: reader.nonBlankString('currency'),
    serviceTier: reader.optionalNonBlankString('serviceTier'),
    source: reader.object('source', TariffSource._read),
    tier: reader.object('tier', TokenPriceTier._read),
    weeklyAdjustment: reader.optionalObject(
      'weeklyAdjustment',
      WeeklyPriceAdjustment._read,
    ),
    multiplier: reader.moneyDecimal('multiplier'),
    resolvedAt: reader.optionalInteger('resolvedAt'),
    resolvedRates: reader.optionalObject(
      'resolvedRates',
      ModelPriceTierView._read,
    ),
  );
  final CanonicalModelId modelIdentity;
  final String currency;
  final String? serviceTier;
  final TariffSource source;
  final TokenPriceTier tier;
  final WeeklyPriceAdjustment? weeklyAdjustment;
  final String multiplier;
  final int? resolvedAt;
  final ModelPriceTierView? resolvedRates;
  Map<String, Object?> toJson() => {
    'modelIdentity': modelIdentity.toJson(),
    'currency': currency,
    'serviceTier': serviceTier,
    'source': source.toJson(),
    'tier': tier.toJson(),
    'weeklyAdjustment': weeklyAdjustment?.toJson(),
    'multiplier': multiplier,
    if (resolvedAt != null) 'resolvedAt': resolvedAt,
    if (resolvedRates != null) 'resolvedRates': resolvedRates!.toJson(),
  };
  @override
  bool operator ==(Object other) =>
      other is TariffSnapshot &&
      modelIdentity == other.modelIdentity &&
      currency == other.currency &&
      serviceTier == other.serviceTier &&
      source == other.source &&
      tier == other.tier &&
      weeklyAdjustment == other.weeklyAdjustment &&
      multiplier == other.multiplier &&
      resolvedAt == other.resolvedAt &&
      resolvedRates == other.resolvedRates;
  @override
  int get hashCode => Object.hash(
    modelIdentity,
    currency,
    serviceTier,
    source,
    tier,
    weeklyAdjustment,
    multiplier,
    resolvedAt,
    resolvedRates,
  );
}

final class CostBreakdown {
  const CostBreakdown({
    this.input,
    required this.output,
    this.cacheRead,
    this.cacheWrite,
    required this.total,
    this.cacheSavings,
  });
  factory CostBreakdown.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static CostBreakdown _read(_JsonReader reader) => CostBreakdown(
    input: reader.optionalMoneyDecimal('input'),
    output: reader.moneyDecimal('output'),
    cacheRead: reader.optionalMoneyDecimal('cacheRead'),
    cacheWrite: reader.optionalMoneyDecimal('cacheWrite'),
    total: reader.moneyDecimal('total'),
    cacheSavings: reader.optionalSignedDecimal('cacheSavings'),
  );
  final String? input;
  final String output;
  final String? cacheRead;
  final String? cacheWrite;
  final String total;
  final String? cacheSavings;
  Map<String, Object?> toJson() => {
    'input': input,
    'output': output,
    'cacheRead': cacheRead,
    'cacheWrite': cacheWrite,
    'total': total,
    'cacheSavings': cacheSavings,
  };
  @override
  bool operator ==(Object other) =>
      other is CostBreakdown &&
      input == other.input &&
      output == other.output &&
      cacheRead == other.cacheRead &&
      cacheWrite == other.cacheWrite &&
      total == other.total &&
      cacheSavings == other.cacheSavings;
  @override
  int get hashCode =>
      Object.hash(input, output, cacheRead, cacheWrite, total, cacheSavings);
}

enum CostEvidence {
  officialTariff,
  accountTariff,
  billingPolicy,
  providerReported,
  providerConfirmed,
  legacyEstimate,
}

enum ZeroCostReason {
  subscriptionIncluded,
  freeQuota,
  noCharge,
  zeroRate,
  noBillableUsage,
}

enum CostUnknownReason {
  missingUsage,
  missingPrice,
  missingCacheUsage,
  invalidUsage,
  unknownModel,
  unknownBillingPolicy,
  unknownQuotaConsumption,
  ambiguousProviderReport,
  legacyUnknown,
  disabled,
  arithmeticOverflow,
  unsupportedServiceTier,
}

final class CostAssessment {
  const CostAssessment({
    required this.value,
    this.tariffSnapshot,
    this.breakdown,
  });
  static const empty = CostAssessment(
    value: CostValue.unknown(CostUnknownReason.missingUsage),
  );
  factory CostAssessment.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static CostAssessment _read(_JsonReader reader) => CostAssessment(
    value: reader.object('value', CostValue._read),
    tariffSnapshot: reader.optionalObject(
      'tariffSnapshot',
      TariffSnapshot._read,
    ),
    breakdown: reader.optionalObject('breakdown', CostBreakdown._read),
  );
  final CostValue value;
  final TariffSnapshot? tariffSnapshot;
  final CostBreakdown? breakdown;
  Map<String, Object?> toJson() => {
    'value': value.toJson(),
    'tariffSnapshot': tariffSnapshot?.toJson(),
    'breakdown': breakdown?.toJson(),
  };
  @override
  bool operator ==(Object other) =>
      other is CostAssessment &&
      value == other.value &&
      tariffSnapshot == other.tariffSnapshot &&
      breakdown == other.breakdown;
  @override
  int get hashCode => Object.hash(value, tariffSnapshot, breakdown);
}

final class UsageCosts {
  const UsageCosts({required this.standard, required this.actual});
  static const empty = UsageCosts(
    standard: CostAssessment.empty,
    actual: CostAssessment.empty,
  );
  factory UsageCosts.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static UsageCosts _read(_JsonReader reader) => UsageCosts(
    standard: reader.object('standard', CostAssessment._read),
    actual: reader.object('actual', CostAssessment._read),
  );
  final CostAssessment standard;
  final CostAssessment actual;
  Map<String, Object?> toJson() => {
    'standard': standard.toJson(),
    'actual': actual.toJson(),
  };
  @override
  bool operator ==(Object other) =>
      other is UsageCosts &&
      standard == other.standard &&
      actual == other.actual;
  @override
  int get hashCode => Object.hash(standard, actual);
}

final class AccountTariffDefinition {
  const AccountTariffDefinition({required this.pricing, required this.source});
  factory AccountTariffDefinition.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static AccountTariffDefinition _read(_JsonReader reader) =>
      AccountTariffDefinition(
        pricing: reader.object('pricing', ModelPricing._read),
        source: reader.object('source', TariffSource._read),
      );
  final ModelPricing pricing;
  final TariffSource source;
  Map<String, Object?> toJson() => {
    'pricing': pricing.toJson(),
    'source': source.toJson(),
  };
  @override
  bool operator ==(Object other) =>
      other is AccountTariffDefinition &&
      pricing == other.pricing &&
      source == other.source;
  @override
  int get hashCode => Object.hash(pricing, source);
}

enum CostValueKind { known, zero, unknown }

final class CostValue {
  const CostValue.known(Money amount, CostEvidence evidence)
    : this._(CostValueKind.known, amount: amount, evidence: evidence);
  const CostValue.zero(
    ZeroCostReason reason,
    CostEvidence evidence, {
    String? currency,
  }) : this._(
         CostValueKind.zero,
         zeroReason: reason,
         evidence: evidence,
         currency: currency,
       );
  const CostValue.unknown(CostUnknownReason reason)
    : this._(CostValueKind.unknown, unknownReason: reason);
  const CostValue._(
    this.kind, {
    this.amount,
    this.evidence,
    this.currency,
    this.zeroReason,
    this.unknownReason,
  });

  factory CostValue.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static CostValue _read(_JsonReader reader) =>
      switch (reader.enumeration('kind', CostValueKind.values)) {
        CostValueKind.known => CostValue.known(
          reader.object('amount', Money._read),
          reader.enumeration('evidence', CostEvidence.values),
        ),
        CostValueKind.zero => CostValue.zero(
          reader.enumeration('reason', ZeroCostReason.values),
          reader.enumeration('evidence', CostEvidence.values),
          currency: reader.optionalNonBlankString('currency'),
        ),
        CostValueKind.unknown => CostValue.unknown(
          reader.enumeration('reason', CostUnknownReason.values),
        ),
      };

  final CostValueKind kind;
  final Money? amount;
  final CostEvidence? evidence;
  final String? currency;
  final ZeroCostReason? zeroReason;
  final CostUnknownReason? unknownReason;

  Map<String, Object?> toJson() => {
    'kind': kind.name,
    if (kind == CostValueKind.known) 'amount': amount!.toJson(),
    if (kind != CostValueKind.unknown) 'evidence': evidence!.name,
    if (kind == CostValueKind.zero) 'currency': currency,
    if (kind == CostValueKind.zero) 'reason': zeroReason!.name,
    if (kind == CostValueKind.unknown) 'reason': unknownReason!.name,
  };

  @override
  bool operator ==(Object other) =>
      other is CostValue &&
      kind == other.kind &&
      amount == other.amount &&
      evidence == other.evidence &&
      currency == other.currency &&
      zeroReason == other.zeroReason &&
      unknownReason == other.unknownReason;
  @override
  int get hashCode =>
      Object.hash(kind, amount, evidence, currency, zeroReason, unknownReason);
}

enum ModelPricingKind { unknown, rates }

final class ModelPricing {
  const ModelPricing.unknown() : this._(ModelPricingKind.unknown);
  ModelPricing.rates(
    String currency,
    Iterable<TokenPriceTier> tiers, {
    WeeklyPriceAdjustment? weeklyAdjustment,
  }) : this._(
         ModelPricingKind.rates,
         currency: currency,
         tiers: List.unmodifiable(tiers),
         weeklyAdjustment: weeklyAdjustment,
       );
  const ModelPricing._(
    this.kind, {
    this.currency,
    this.tiers = const [],
    this.weeklyAdjustment,
  });

  factory ModelPricing.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static ModelPricing _read(_JsonReader reader) =>
      switch (reader.enumeration('kind', ModelPricingKind.values)) {
        ModelPricingKind.unknown => const ModelPricing.unknown(),
        ModelPricingKind.rates => ModelPricing.rates(
          reader.nonBlankString('currency'),
          reader.objectList('tiers', TokenPriceTier._read),
          weeklyAdjustment: reader.optionalObject(
            'weeklyAdjustment',
            WeeklyPriceAdjustment._read,
          ),
        ),
      };

  final ModelPricingKind kind;
  final String? currency;
  final List<TokenPriceTier> tiers;
  final WeeklyPriceAdjustment? weeklyAdjustment;

  Map<String, Object?> toJson() => {
    'kind': kind.name,
    if (kind == ModelPricingKind.rates) ...{
      'currency': currency,
      'tiers': [for (final tier in tiers) tier.toJson()],
      'weeklyAdjustment': weeklyAdjustment?.toJson(),
    },
  };

  @override
  bool operator ==(Object other) =>
      other is ModelPricing &&
      kind == other.kind &&
      currency == other.currency &&
      listEquals(tiers, other.tiers) &&
      weeklyAdjustment == other.weeklyAdjustment;
  @override
  int get hashCode =>
      Object.hash(kind, currency, Object.hashAll(tiers), weeklyAdjustment);
}

enum AccountTariffKind { standard, custom, unknown }

final class AccountTariff {
  const AccountTariff.standard() : this._(AccountTariffKind.standard);
  const AccountTariff.unknown() : this._(AccountTariffKind.unknown);
  const AccountTariff.custom(AccountTariffDefinition value)
    : this._(AccountTariffKind.custom, value);
  const AccountTariff._(this.kind, [this.value]);

  factory AccountTariff.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static AccountTariff _read(_JsonReader reader) =>
      switch (reader.enumeration('kind', AccountTariffKind.values)) {
        AccountTariffKind.standard => const AccountTariff.standard(),
        AccountTariffKind.unknown => const AccountTariff.unknown(),
        AccountTariffKind.custom => AccountTariff.custom(
          reader.object('value', AccountTariffDefinition._read),
        ),
      };

  final AccountTariffKind kind;
  final AccountTariffDefinition? value;
  Map<String, Object?> toJson() => {
    'kind': kind.name,
    if (value case final value?) 'value': value.toJson(),
  };
  @override
  bool operator ==(Object other) =>
      other is AccountTariff && kind == other.kind && value == other.value;
  @override
  int get hashCode => Object.hash(kind, value);
}

enum OveragePolicyKind { included, metered, unknown }

final class OveragePolicy {
  const OveragePolicy.included() : this._(OveragePolicyKind.included);
  const OveragePolicy.unknown() : this._(OveragePolicyKind.unknown);
  const OveragePolicy.metered(AccountTariff value)
    : this._(OveragePolicyKind.metered, value);
  const OveragePolicy._(this.kind, [this.value]);

  factory OveragePolicy.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static OveragePolicy _read(_JsonReader reader) =>
      switch (reader.enumeration('kind', OveragePolicyKind.values)) {
        OveragePolicyKind.included => const OveragePolicy.included(),
        OveragePolicyKind.unknown => const OveragePolicy.unknown(),
        OveragePolicyKind.metered => OveragePolicy.metered(
          reader.object('value', AccountTariff._read),
        ),
      };
  final OveragePolicyKind kind;
  final AccountTariff? value;
  Map<String, Object?> toJson() => {
    'kind': kind.name,
    if (value case final value?) 'value': value.toJson(),
  };
  @override
  bool operator ==(Object other) =>
      other is OveragePolicy && kind == other.kind && value == other.value;
  @override
  int get hashCode => Object.hash(kind, value);
}

enum BillingKind { metered, subscription, noCharge, unknown }

/// Actual billing intent. Unknown is an explicit value, not an absent override.
final class BillingPolicy {
  const BillingPolicy.unknown() : this._(BillingKind.unknown);
  const BillingPolicy.noCharge() : this._(BillingKind.noCharge);
  const BillingPolicy.metered(AccountTariff tariff)
    : this._(BillingKind.metered, tariff: tariff);
  const BillingPolicy.subscription(OveragePolicy overage)
    : this._(BillingKind.subscription, overage: overage);
  const BillingPolicy._(this.kind, {this.tariff, this.overage});

  factory BillingPolicy.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = _read(reader);
    reader.finish();
    return value;
  }
  static BillingPolicy _read(_JsonReader reader) =>
      switch (reader.enumeration('kind', BillingKind.values)) {
        BillingKind.unknown => const BillingPolicy.unknown(),
        BillingKind.noCharge => const BillingPolicy.noCharge(),
        BillingKind.metered => BillingPolicy.metered(
          reader.object('tariff', AccountTariff._read),
        ),
        BillingKind.subscription => BillingPolicy.subscription(
          reader.object('overage', OveragePolicy._read),
        ),
      };
  final BillingKind kind;
  final AccountTariff? tariff;
  final OveragePolicy? overage;
  Map<String, Object?> toJson() => {
    'kind': kind.name,
    if (tariff case final tariff?) 'tariff': tariff.toJson(),
    if (overage case final overage?) 'overage': overage.toJson(),
  };
  @override
  bool operator ==(Object other) =>
      other is BillingPolicy &&
      kind == other.kind &&
      tariff == other.tariff &&
      overage == other.overage;
  @override
  int get hashCode => Object.hash(kind, tariff, overage);
}

/// Adapter-proven coverage identity for a single ACP prompt.
final class AcpPromptCostScope {
  const AcpPromptCostScope({required this.session, this.interval});
  static AcpPromptCostScope _read(_JsonReader reader) => AcpPromptCostScope(
    session: reader.object('session', AcpRemoteSession._read),
    interval: reader.optionalObject('interval', AcpCostInterval._read),
  );
  final AcpRemoteSession session;
  final AcpCostInterval? interval;
  Map<String, Object?> toJson() => {
    'session': session.toJson(),
    'interval': interval?.toJson(),
  };
  @override
  bool operator ==(Object other) =>
      other is AcpPromptCostScope &&
      session == other.session &&
      interval == other.interval;
  @override
  int get hashCode => Object.hash(session, interval);
}

/// The unfiltered committed projection. It is a one-shot read, not a feed.
final class GlobalCostProjection {
  const GlobalCostProjection({
    required this.revision,
    required this.costs,
    required this.health,
  });
  factory GlobalCostProjection.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final projection = GlobalCostProjection(
      revision: reader.unsigned('revision'),
      costs: reader.object('costs', CostSummary._read),
      health: reader.object('health', StatisticsHealth._read),
    );
    reader._require('groups', (value) {
      if (value is! List || value.isNotEmpty) {
        throw StatisticsFormatException(
          'must be empty for an unfiltered projection',
          path: reader.at('groups'),
        );
      }
    });
    reader.finish();
    return projection;
  }
  final int revision;
  final CostSummary costs;
  final StatisticsHealth health;

  Map<String, Object?> toJson() => {
    'revision': revision,
    'costs': costs.toJson(),
    'groups': const [],
    'health': health.toJson(),
  };
}

/// Already-adjusted display rates, not inputs for calculating costs in the SDK.
final class ModelPriceTierView {
  const ModelPriceTierView({
    required this.label,
    this.serviceTier,
    required this.inputPerMtok,
    required this.outputPerMtok,
    this.cacheReadPerMtok,
    this.cacheWritePerMtok,
  });

  static ModelPriceTierView _read(_JsonReader reader) => ModelPriceTierView(
    label: reader.nonBlankString('label'),
    serviceTier: reader.optionalNonBlankString('serviceTier'),
    inputPerMtok: reader.moneyDecimal('inputPerMtok'),
    outputPerMtok: reader.moneyDecimal('outputPerMtok'),
    cacheReadPerMtok: reader.optionalMoneyDecimal('cacheReadPerMtok'),
    cacheWritePerMtok: reader.optionalMoneyDecimal('cacheWritePerMtok'),
  );

  final String label;
  final String? serviceTier;
  final String inputPerMtok;
  final String outputPerMtok;
  final String? cacheReadPerMtok;
  final String? cacheWritePerMtok;

  Map<String, Object?> toJson() => {
    'label': label,
    'serviceTier': serviceTier,
    'inputPerMtok': inputPerMtok,
    'outputPerMtok': outputPerMtok,
    'cacheReadPerMtok': cacheReadPerMtok,
    'cacheWritePerMtok': cacheWritePerMtok,
  };
  @override
  bool operator ==(Object other) =>
      other is ModelPriceTierView &&
      label == other.label &&
      serviceTier == other.serviceTier &&
      inputPerMtok == other.inputPerMtok &&
      outputPerMtok == other.outputPerMtok &&
      cacheReadPerMtok == other.cacheReadPerMtok &&
      cacheWritePerMtok == other.cacheWritePerMtok;
  @override
  int get hashCode => Object.hash(
    label,
    serviceTier,
    inputPerMtok,
    outputPerMtok,
    cacheReadPerMtok,
    cacheWritePerMtok,
  );
}

final class ModelPricingView {
  const ModelPricingView({
    required this.currency,
    required this.source,
    required this.verifiedAt,
    required this.tiers,
    this.sourceVersion,
    this.effectiveFrom,
    this.effectiveUntil,
  });

  factory ModelPricingView.fromJson(Object? json) {
    final reader = _JsonReader(json);
    final value = ModelPricingView(
      currency: reader.nonBlankString('currency'),
      source: reader.nonBlankString('source'),
      verifiedAt: reader.integer('verifiedAt'),
      tiers: reader.objectList('tiers', ModelPriceTierView._read),
      sourceVersion: reader.optionalNonBlankString('sourceVersion'),
      effectiveFrom: reader.optionalInteger('effectiveFrom'),
      effectiveUntil: reader.optionalInteger('effectiveUntil'),
    );
    reader.finish();
    return value;
  }

  final String currency;
  final String source;
  final int verifiedAt;
  final List<ModelPriceTierView> tiers;
  final String? sourceVersion;
  final int? effectiveFrom;
  final int? effectiveUntil;

  Map<String, Object?> toJson() => {
    'currency': currency,
    'source': source,
    'verifiedAt': verifiedAt,
    if (sourceVersion != null) 'sourceVersion': sourceVersion,
    if (effectiveFrom != null) 'effectiveFrom': effectiveFrom,
    if (effectiveUntil != null) 'effectiveUntil': effectiveUntil,
    'tiers': [for (final tier in tiers) tier.toJson()],
  };
}
