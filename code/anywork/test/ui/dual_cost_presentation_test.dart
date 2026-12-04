import 'package:anywork/src/features/settings/accounts/state/account_presentations.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_billing_control.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_model_specifications.dart';
import 'package:anywork/src/features/settings/statistics/widgets/cost_statistics_panel.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/shared/billing/cost_overview.dart';
import 'package:anywork_client/statistics.dart' hide AccountModelKey;
import 'package:anywork_client/statistics_ports.dart' show UsageCostGroupBy;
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

void main() {
  for (final layout in CostOverviewLayout.values) {
    testWidgets('$layout keeps independent dimensions at narrow width', (
      tester,
    ) async {
      await tester.pumpWidget(
        _host(CostOverview(costs: _mixed, layout: layout), width: 210),
      );
      final standard = find.text('Standard Cost');
      final actual = find.text('Actual Cost');
      expect(
        tester.getTopLeft(standard).dy,
        lessThan(tester.getTopLeft(actual).dy),
      );
      expect(
        find.text('≈ USD 12,345,678,901,234,567,890.0001'),
        findsOneWidget,
      );
      expect(find.text('JPY 7'), findsOneWidget);
      expect(find.text('Partial coverage'), findsOneWidget);
      expect(find.text('0'), findsOneWidget);
      if (layout == CostOverviewLayout.detailed ||
          layout == CostOverviewLayout.dashboard) {
        expect(find.text('API attempts: 2/3 priced'), findsOneWidget);
        expect(find.text('Confirmed'), findsOneWidget);
      }
      expect(tester.takeException(), isNull);
    });
  }

  testWidgets('unknown Actual is not substituted by known Standard (Chinese)', (
    tester,
  ) async {
    await tester.pumpWidget(
      _host(
        const CostOverview(costs: partialUsdCosts),
        width: 320,
        locale: 'zh',
      ),
    );
    expect(find.text('标准费用'), findsOneWidget);
    expect(find.text('实际费用'), findsOneWidget);
    expect(find.text('未知'), findsOneWidget);
    expect(find.text('0'), findsNothing);
    expect(find.text('USD 0.00'), findsNothing);
  });

  testWidgets(
    'dimension toggle reverses USD ranks, preserves both totals and leaves unknown distinct',
    (tester) async {
      final projection = (
        revision: BigInt.from(17),
        costs: _mixed,
        health: const StatisticsHealth(statisticsPending: true),
        groups: [
          (
            id: 'Model A',
            utcDay: null as int?,
            costs: CostSummary(
              standard: _priced('9007199254740992.002'),
              actual: _priced('0.01'),
            ),
          ),
          (
            id: 'Model B',
            utcDay: null as int?,
            costs: CostSummary(
              standard: _priced('9007199254740992.001'),
              actual: _priced('0.02'),
            ),
          ),
          (
            id: null as String?,
            utcDay: null as int?,
            costs: CostSummary(
              standard: _unknown,
              actual: _priced('4', currency: 'CNY'),
            ),
          ),
        ],
      );
      await tester.pumpWidget(
        _host(
          CostStatisticsPanel(
            projection: projection,
            loading: false,
            error: false,
            groupBy: UsageCostGroupBy.model,
            period: CostPeriod.lastWeek,
            onGroupByChanged: (_) {},
            onPeriodChanged: (_) {},
          ),
        ),
      );
      expect(
        tester.getTopLeft(find.text('Model A')).dy,
        lessThan(tester.getTopLeft(find.text('Model B')).dy),
      );
      expect(find.text('Unattributed cumulative reports'), findsOneWidget);
      expect(find.text('Unknown'), findsOneWidget);
      final overview = find.byKey(
        const ValueKey('statistics-dual-cost-overview'),
      );
      final stable = tester.widget<CostOverview>(overview).costs;
      await tester.tap(
        find.descendant(
          of: find.byKey(const ValueKey('statistics-cost-dimension')),
          matching: find.text('Actual Cost'),
        ),
      );
      await tester.pumpAndSettle();
      expect(
        tester.getTopLeft(find.text('Model B')).dy,
        lessThan(tester.getTopLeft(find.text('Model A')).dy),
      );
      expect(tester.widget<CostOverview>(overview).costs, same(stable));
      expect(find.text('CNY 4.00'), findsOneWidget);
      expect(find.text('Unknown'), findsNothing);
      expect(find.text('Ledger update pending'), findsOneWidget);
    },
  );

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
          ),
          width: 320,
        ),
      );
      final menu = find.byKey(const ValueKey('account-billing-menu'));
      await tester.tap(menu);
      await tester.pumpAndSettle();
      await tester.tap(find.byKey(const ValueKey('account-billing-unknown')));
      await tester.pumpAndSettle();
      await tester.tap(find.text('Subscription overage: Unknown'));
      await tester.pumpAndSettle();
      await tester.tap(
        find.byKey(
          const ValueKey('account-billing-option-OveragePolicyKind-included'),
        ),
      );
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
    },
  );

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
            standardPricing: ModelPricingView(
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
