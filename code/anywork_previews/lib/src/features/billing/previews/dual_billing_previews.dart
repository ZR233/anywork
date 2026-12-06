import 'package:anywork/src/features/settings/accounts/state/account_presentations.dart';
import 'package:anywork/src/features/settings/accounts/widgets/account_billing_control.dart';
import 'package:anywork/src/features/settings/statistics/widgets/cost_statistics_panel.dart';
import 'package:anywork/src/shared/billing/cost_overview.dart';
import 'package:anywork_client/statistics.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

import '../../settings/accounts/previews/account_preview_host.dart';
import 'billing_preview_fixtures.dart';

const billingPreviewGroup = 'Billing / Dual cost';

@Preview(
  name: 'Native metered · Standard and Actual',
  group: billingPreviewGroup,
  size: Size(590, 220),
)
Widget billingNativeMeteredPreview() => _preview(
  CostDetails(
    costs: CostSummary(
      standard: previewPriced('12.86'),
      actual: previewPriced('4.21'),
    ),
  ),
  'native-metered',
  const Locale('en'),
);

@Preview(
  name: 'Native 订阅 · 超额未知与套餐内零费用',
  group: billingPreviewGroup,
  size: Size(360, 640),
)
Widget billingNativeSubscriptionPreview() => _preview(
  Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    children: [
      CostDetails(
        costs: CostSummary(
          standard: previewPriced('12.86'),
          actual: previewUnknown,
        ),
        actualDetails: const BillingPolicySummary(
          policy: BillingPolicy.subscription(OveragePolicy.unknown()),
          explicit: true,
        ),
      ),
      const Divider(height: 28),
      CostDetails(
        costs: CostSummary(
          standard: previewPriced('12.86'),
          actual: previewZero,
        ),
        actualDetails: const BillingPolicySummary(
          policy: BillingPolicy.subscription(OveragePolicy.included()),
          explicit: true,
        ),
      ),
    ],
  ),
  'native-subscription',
);

@Preview(
  name: 'ACP report · Known Actual / Unknown Standard',
  group: billingPreviewGroup,
  size: Size(360, 330),
)
Widget billingAcpReportedPreview() => _preview(
  CostDetails(costs: previewAcpCosts('0.86')),
  (
    id: 'Unpriced model',
    utcDay: null,
    agent: null,
    costs: const CostSummary(standard: previewUnknown, actual: previewUnknown),
  ),
  'acp-report',
  const Locale('en'),
);

@Preview(
  name: 'ACP · Standard / Actual both unknown',
  group: billingPreviewGroup,
  size: Size(280, 260),
)
Widget billingAcpUnknownPreview() => _preview(
  const CostDetails(
    costs: CostSummary(standard: previewUnknown, actual: previewUnknown),
  ),
  'acp-unknown',
  const Locale('en'),
);

@Preview(
  name: '混合会话 · 多币种、部分覆盖、长金额 · 窄屏',
  group: billingPreviewGroup,
  size: Size(240, 600),
)
Widget billingMixedNarrowPreview() =>
    _preview(const CostDetails(costs: previewMixedCosts), 'mixed-narrow');

@Preview(
  name: 'Mixed usage · Cost statistics · English',
  group: billingPreviewGroup,
  size: Size(980, 740),
)
Widget billingStatisticsEnPreview() =>
    _preview(const _StatisticsScenario(), 'stats-en', const Locale('en'));

@Preview(
  name: '费用统计 · 中英可切换口径 · 中文窄屏',
  group: billingPreviewGroup,
  size: Size(420, 1000),
)
Widget billingStatisticsZhPreview() =>
    _preview(const _StatisticsScenario(), 'stats-zh');

@Preview(
  name: 'Account billing policy · ACP explicit vs automatic',
  group: billingPreviewGroup,
  size: Size(360, 380),
)
Widget billingAcpPolicyPreview() =>
    _preview(const _PolicyScenario(), 'acp-policy', const Locale('en'));

Widget _preview(
  Widget child,
  String id, [
  Locale locale = const Locale('zh'),
]) => accountPreviewHost(
  (_) => SingleChildScrollView(padding: const EdgeInsets.all(16), child: child),
  scenarioIdentity: id,
  locale: locale,
);

class _StatisticsScenario extends StatefulWidget {
  const _StatisticsScenario();
  @override
  State<_StatisticsScenario> createState() => _StatisticsScenarioState();
}

class _StatisticsScenarioState extends State<_StatisticsScenario> {
  var group = UsageCostGroupBy.model;
  var period = CostPeriod.lastWeek;

  @override
  Widget build(BuildContext context) => CostStatisticsPanel(
    projection: (
      revision: BigInt.one,
      costs: previewMixedCosts,
      health: const StatisticsHealth(),
      groups: [
        (
          id: group == UsageCostGroupBy.utcDay ? null : 'Native A',
          utcDay: group == UsageCostGroupBy.utcDay ? 20750 : null,
          agent: null,
          costs: CostSummary(
            standard: previewMixedCosts.standard,
            actual: previewZero,
          ),
        ),
        (id: null, utcDay: null, agent: null, costs: previewAcpCosts('0.86')),
        (
          id: 'Unpriced model',
          utcDay: null,
          agent: null,
          costs: const CostSummary(
            standard: previewUnknown,
            actual: previewUnknown,
          ),
        ),
      ],
    ),
    loading: false,
    error: false,
    groupBy: group,
    period: period,
    onGroupByChanged: (value) => setState(() => group = value),
    onPeriodChanged: (value) => setState(() => period = value),
  );
}

class _PolicyScenario extends StatefulWidget {
  const _PolicyScenario();
  @override
  State<_PolicyScenario> createState() => _PolicyScenarioState();
}

class _PolicyScenarioState extends State<_PolicyScenario> {
  BillingPolicy? policy = const BillingPolicy.subscription(
    OveragePolicy.unknown(),
  );
  @override
  Widget build(BuildContext context) => AccountBillingControl(
    value: AccountBillingPresentation(
      effective: policy ?? const BillingPolicy.unknown(),
      billingPolicyOverride: policy,
      allowedOverrides: AccountBilling.values,
    ),
    onChanged: (value) => setState(() => policy = value),
    onReset: () => setState(() => policy = null),
  );
}
