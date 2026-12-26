import 'package:anywork/src/features/settings/accounts/state/account_presentations.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_billing_control.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_model_specifications.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/billing/cost_overview.dart';
import 'package:anywork_client/statistics.dart' hide AccountModelKey;
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

import '../support/cost_fixtures.dart';

const _unknown = CostTotals(
  amounts: [],
  coverage: CostCoverage.empty,
  completeness: CostCompleteness.unknown,
);
const _zero = CostTotals(
  amounts: [],
  coverage: CostCoverage.empty,
  completeness: CostCompleteness.completeZero,
);

const _mixed = CostSummary(
  standard: CostTotals(
    amounts: [
      CurrencyTotal(
        currency: 'USD',
        knownAmount: '12345678901234567890.0001',
        estimatedAmount: '12345678901234567890.0001',
      ),
      CurrencyTotal(currency: 'JPY', knownAmount: '7', confirmedAmount: '7'),
    ],
    coverage: CostCoverage(
      knownNonzeroRecords: 2,
      zeroCostRecords: 0,
      unknownRecords: 1,
      nativeAttempts: CostRecordCoverage(
        knownNonzeroRecords: 2,
        zeroCostRecords: 0,
        unknownRecords: 1,
        estimatedRecords: 1,
        confirmedRecords: 1,
        coveredBySessionReport: 0,
      ),
      acpPrompts: CostRecordCoverage.empty,
      sessionReports: [],
      arithmeticGap: false,
      recordConflict: false,
    ),
    completeness: CostCompleteness.partial,
  ),
  actual: _zero,
);

Widget _host(Widget view, {double width = 760, String locale = 'en'}) =>
    MaterialApp(
      locale: Locale(locale),
      supportedLocales: AppLocalizations.supportedLocales,
      localizationsDelegates: [
        AppLocalizations.delegate,
        ...GlobalMaterialLocalizations.delegates,
      ],
      home: Scaffold(
        body: Align(
          alignment: Alignment.topLeft,
          child: SizedBox(
            width: width,
            child: SingleChildScrollView(child: view),
          ),
        ),
      ),
    );

void _expectBillingMenuWidth(WidgetTester tester, Finder trigger, Finder item) {
  final panel = find.ancestor(of: item, matching: find.byType(Material)).first;
  final triggerRect = tester.getRect(trigger);
  final panelRect = tester.getRect(panel);
  expect(panelRect.left, closeTo(triggerRect.left, 1));
  expect(panelRect.right, closeTo(triggerRect.right, 1));
  expect(tester.getSize(item).width, closeTo(panelRect.width, 1));
}

CostTotals _priced(String amount, {String currency = 'USD'}) => CostTotals(
  amounts: [
    CurrencyTotal(
      currency: currency,
      knownAmount: amount,
      confirmedAmount: amount,
    ),
  ],
  coverage: CostCoverage.empty,
  completeness: CostCompleteness.complete,
);

const _threeCurrencies = CostTotals(
  amounts: [
    CurrencyTotal(currency: 'CNY', knownAmount: '0.52'),
    CurrencyTotal(currency: 'EUR', knownAmount: '0.80'),
    CurrencyTotal(currency: 'USD', knownAmount: '1.31'),
  ],
  coverage: CostCoverage.empty,
  completeness: CostCompleteness.complete,
);

void main() {
  testWidgets('toolbar reads amounts directly without a partial mark', (
    tester,
  ) async {
    final semantics = tester.ensureSemantics();
    try {
      for (final (totals, label) in [
        (CostTotals.empty, '—'),
        (_unknown, '—'),
        (_zero, '0.00'),
        (_priced('0.0000145'), r'$0.00'),
        (partialUsdCosts.standard, r'$0.25'),
        (_mixed.standard, r'$12,345,678,901,234,567,890.00 + JPY 7.00'),
        (_threeCurrencies, r'$1.31 + ¥0.52 +1'),
      ]) {
        await tester.pumpWidget(
          _host(CostSummaryReadout(totals: totals), width: 240),
        );
        expect(find.text(label), findsOneWidget);
        expect(find.text('Partial'), findsNothing);
        expect(find.bySemanticsLabel(RegExp('Known subtotal')), findsNothing);
        expect(tester.takeException(), isNull);
      }
    } finally {
      semantics.dispose();
    }
  });

  testWidgets('readout keeps one slot width while a single amount grows', (
    tester,
  ) async {
    final widths = <double>[];
    for (final amount in ['1.31', '11.31', '111.31']) {
      await tester.pumpWidget(
        _host(CostSummaryReadout(totals: _priced(amount)), width: 240),
      );
      widths.add(tester.getSize(find.byType(CostSummaryReadout)).width);
    }
    expect(widths.toSet(), hasLength(1));
  });

  testWidgets(
    'details keep both dimensions, one deduplicated evidence tag and distinct cache savings',
    (tester) async {
      await tester.pumpWidget(
        _host(
          const CostDetails(
            costs: _mixed,
            standardCacheSavings: [Money(currency: 'USD', amount: '0.08')],
          ),
          width: 320,
        ),
      );
      expect(find.text('Standard Cost'), findsOneWidget);
      expect(find.text('Actual Cost'), findsOneWidget);
      expect(find.text(r'$12,345,678,901,234,567,890.00'), findsOneWidget);
      expect(find.text('JPY 7.00'), findsOneWidget);
      expect(find.text('Estimated + confirmed'), findsOneWidget);
      expect(find.text('Partial coverage'), findsNothing);
      expect(find.text('API attempts: 2/3 priced'), findsOneWidget);
      expect(find.text(r'Cache savings (reference): $0.08'), findsOneWidget);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('unknown Actual is not substituted by known Standard (Chinese)', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        const CostDetails(costs: partialUsdCosts),
        width: 320,
        locale: 'zh',
      ),
    );
    expect(find.text('标准费用'), findsOneWidget);
    expect(find.text('实际费用'), findsOneWidget);
    expect(find.text('未知'), findsOneWidget);
    expect(find.text(r'$0.25'), findsOneWidget);
    expect(find.text('0'), findsNothing);
    expect(find.text(r'$0.00'), findsNothing);
  });

  testWidgets('cost cards share wide rows and stack in narrow panels', (
    tester,
  ) async {
    for (final width in [760.0, 380.0]) {
      await tester.pumpWidget(
        _host(
          CostDualKpiStrip(
            costs: _mixed,
            selected: CostDimension.standard,
            onSelected: (_) {},
          ),
          width: width,
        ),
      );
      final standard = tester.getRect(find.text('Standard Cost'));
      final actual = tester.getRect(find.text('Actual Cost'));
      if (width == 380) {
        expect(actual.top, greaterThan(standard.bottom));
        expect(actual.left, standard.left);
      } else {
        expect(actual.left, greaterThan(standard.right));
      }
    }
  });

  testWidgets('bars stay inside their currency and switch with the strip', (
    tester,
  ) async {
    var dimension = CostDimension.standard;
    await tester.pumpWidget(
      _host(
        StatefulBuilder(
          builder: (context, setState) => Column(
            spacing: 12,
            children: [
              CostDualKpiStrip(
                costs: _mixed,
                selected: dimension,
                onSelected: (value) => setState(() => dimension = value),
              ),
              CostBreakdownBarList(
                dimension: dimension,
                rows: [
                  const CostBreakdownRow(
                    id: 'main',
                    label: 'Main agent',
                    primary: true,
                    costs: _mixed,
                  ),
                  CostBreakdownRow(
                    id: 'child',
                    label: 'Child agent',
                    indented: true,
                    tag: 'explore · model-b',
                    costs: CostSummary(
                      standard: const CostTotals(
                        amounts: [
                          CurrencyTotal(
                            currency: 'USD',
                            knownAmount: '6172839450617283945.00005',
                          ),
                          CurrencyTotal(currency: 'CNY', knownAmount: '0.52'),
                        ],
                        coverage: CostCoverage.empty,
                        completeness: CostCompleteness.complete,
                      ),
                      actual: _zero,
                    ),
                  ),
                  const CostBreakdownRow(
                    id: 'unpriced',
                    label: 'Unpriced model',
                    costs: CostSummary(standard: _unknown, actual: _zero),
                  ),
                ],
              ),
            ],
          ),
        ),
        width: 460,
      ),
    );
    // One row per currency group: amounts are never added across currencies.
    expect(find.text('USD'), findsOneWidget);
    expect(find.text('JPY'), findsOneWidget);
    expect(find.text('Main agent'), findsNWidgets(2));
    expect(find.text('Child agent'), findsNWidgets(2));
    expect(find.text('Unpriced in this basis · 1 items'), findsOneWidget);

    Size fillSize(String row) {
      final fill = find.descendant(
        of: find.byKey(ValueKey(row)),
        matching: find.byType(FractionallySizedBox),
      );
      return tester.getSize(
        find.descendant(of: fill, matching: find.byType(DecoratedBox)),
      );
    }

    final usd = fillSize('USD/main');
    expect(fillSize('USD/child').width, closeTo(usd.width / 2, 0.01));
    expect(
      usd.height,
      greaterThan(0),
      reason: 'The fill must paint a visible bar',
    );
    expect(
      fillSize('CNY/child'),
      usd,
      reason: 'Each currency has its own scale',
    );

    await tester.tap(find.text('Actual Cost'));
    await tester.pumpAndSettle();
    expect(find.text('USD'), findsNothing);
    expect(find.text('Unpriced in this basis · 3 items'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });

  testWidgets('telemetry drawer starts collapsed and expands both bases', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(const CostTelemetryDrawer(costs: _mixed), width: 420),
    );
    expect(find.text('Pricing coverage'), findsOneWidget);
    expect(find.text('Standard basis'), findsNothing);
    await tester.tap(find.text('Pricing coverage'));
    await tester.pumpAndSettle();
    expect(find.text('Standard basis'), findsOneWidget);
    expect(find.text('Actual basis'), findsOneWidget);
    expect(find.text('API attempts'), findsNWidgets(2));
    expect(tester.takeException(), isNull);
  });

  testWidgets(
    'billing editor emits explicit Unknown, Included and reset separately',
    (tester) async {
      final events = <BillingPolicy?>[];
      const subscription = BillingPolicy.subscription(OveragePolicy.unknown());
      await tester.pumpWidget(
        _host(
          AccountBillingControl(
            value: const AccountBillingPresentation(
              effective: subscription,
              billingPolicyOverride: subscription,
              allowedOverrides: AccountBilling.values,
            ),
            onChanged: events.add,
            onReset: () => events.add(null),
            fieldLayout: true,
          ),
          width: 320,
        ),
      );
      final menu = find.byKey(const ValueKey('account-billing-menu'));
      final overageMenu = find.byKey(
        const ValueKey('account-billing-options-OveragePolicyKind'),
      );
      expect(
        tester.getTopLeft(overageMenu).dy,
        greaterThan(tester.getBottomLeft(menu).dy),
      );
      await tester.tap(menu);
      await tester.pumpAndSettle();
      final unknown = find.byKey(const ValueKey('account-billing-unknown'));
      _expectBillingMenuWidth(tester, menu, unknown);
      await tester.tap(unknown);
      await tester.pumpAndSettle();
      await tester.tap(overageMenu);
      await tester.pumpAndSettle();
      final included = find.byKey(
        const ValueKey('account-billing-option-OveragePolicyKind-included'),
      );
      _expectBillingMenuWidth(tester, overageMenu, included);
      await tester.tap(included);
      await tester.pumpAndSettle();
      await tester.tap(menu);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('account-billing-automatic')));
      await tester.pumpAndSettle();
      expect(events, [
        const BillingPolicy.unknown(),
        const BillingPolicy.subscription(OveragePolicy.included()),
        null,
      ]);
      expect(tester.takeException(), isNull);
    },
  );

  testWidgets('billing fields share an equal desktop grid', (tester) async {
    await tester.pumpWidget(
      _host(
        AccountBillingControl(
          value: const AccountBillingPresentation(
            effective: BillingPolicy.metered(AccountTariff.standard()),
            allowedOverrides: AccountBilling.values,
          ),
          onChanged: (_) {},
          onReset: () {},
          fieldLayout: true,
        ),
      ),
    );
    final policy = find.byKey(const ValueKey('account-billing-menu'));
    final rates = find.byKey(
      const ValueKey('account-billing-options-AccountTariffKind'),
    );
    final policyRect = tester.getRect(policy);
    final ratesRect = tester.getRect(rates);
    expect(policyRect.top, ratesRect.top);
    expect(policyRect.size, ratesRect.size);
    expect(ratesRect.left, greaterThan(policyRect.right));
    await tester.tap(policy);
    await tester.pumpAndSettle();
    final meterOption = find.byKey(const ValueKey('account-billing-metered'));
    _expectBillingMenuWidth(tester, policy, meterOption);
    await tester.tap(meterOption);
    await tester.pumpAndSettle();
    await tester.tap(rates);
    await tester.pumpAndSettle();
    final tariffOption = find.byKey(
      const ValueKey('account-billing-option-AccountTariffKind-standard'),
    );
    _expectBillingMenuWidth(tester, rates, tariffOption);
    expect(tester.takeException(), isNull);
  });

  testWidgets('official rates and account rates are independently sourced', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        const AccountModelPricing(
          value: AccountModelPresentation(
            key: AccountModelKey(
              account: AccountDisplayKey(kind: AccountKind.native, id: 'a'),
              modelId: 'm',
            ),
            name: 'M',
            origin: AccountModelOrigin.bundled,
            standardPricing: [
              ModelPricingView(
                currency: 'USD',
                source: 'official.example',
                verifiedAt: 0,
                tiers: [
                  ModelPriceTierView(
                    label: 'Default',
                    inputPerMtok: '0.000001',
                    outputPerMtok: '2',
                  ),
                ],
              ),
            ],
            accountPricing: ModelPricingView(
              currency: 'CNY',
              source: 'account.example',
              verifiedAt: 0,
              tiers: [
                ModelPriceTierView(
                  label: 'Contract',
                  inputPerMtok: '7.5',
                  outputPerMtok: '8.15',
                ),
              ],
            ),
          ),
        ),
      ),
    );
    final official = find.byKey(const ValueKey('model-standard-tariff'));
    final account = find.byKey(const ValueKey('model-account-tariff'));
    expect(tester.getTopLeft(official).dy, tester.getTopLeft(account).dy);
    expect(
      tester.getTopLeft(official).dx,
      lessThan(tester.getTopLeft(account).dx),
    );
    expect(
      find.descendant(of: official, matching: find.text('official.example')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: account, matching: find.text('account.example')),
      findsOneWidget,
    );
    expect(
      find.descendant(of: official, matching: find.text('account.example')),
      findsNothing,
    );
  });
}
