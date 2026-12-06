import 'package:anywork/src/shared/billing/cost_overview.dart';
import 'package:anywork/src/l10n/studio_l10n.dart';
import 'package:anywork_client/statistics.dart';
import 'package:flutter/widget_previews.dart';
import 'package:material_ui/material_ui.dart';

import '../../settings/accounts/previews/account_preview_host.dart';

/// 会话费用相关生产组件的合成预览：顶栏读数与详情弹层内容。
const sessionCostPreviewGroup = 'Billing / Session cost';

const _coverage = CostCoverage(
  knownNonzeroRecords: 607,
  zeroCostRecords: 0,
  unknownRecords: 4,
  nativeAttempts: CostRecordCoverage(
    knownNonzeroRecords: 607,
    zeroCostRecords: 0,
    unknownRecords: 4,
    estimatedRecords: 600,
    confirmedRecords: 7,
    coveredBySessionReport: 0,
  ),
  acpPrompts: CostRecordCoverage(
    knownNonzeroRecords: 0,
    zeroCostRecords: 0,
    unknownRecords: 6,
    estimatedRecords: 0,
    confirmedRecords: 0,
    coveredBySessionReport: 0,
  ),
  sessionReports: [],
  arithmeticGap: false,
  recordConflict: false,
);

CostTotals _priced(
  List<CurrencyTotal> amounts, {
  CostCompleteness completeness = CostCompleteness.partial,
}) => CostTotals(
  amounts: amounts,
  coverage: _coverage,
  completeness: completeness,
);

CostSummary _summary(
  List<CurrencyTotal> standard, {
  List<CurrencyTotal>? actual,
  CostCompleteness completeness = CostCompleteness.partial,
}) => CostSummary(
  standard: _priced(standard, completeness: completeness),
  actual: _priced(actual ?? standard, completeness: completeness),
);

final _session = _summary([
  const CurrencyTotal(
    currency: 'USD',
    knownAmount: '9.42',
    estimatedAmount: '9.42',
  ),
  const CurrencyTotal(
    currency: 'CNY',
    knownAmount: '2.00',
    confirmedAmount: '2.00',
  ),
]);

@Preview(
  name: '会话顶栏费用读数 · 直出金额、无部分标记',
  group: sessionCostPreviewGroup,
  size: Size(560, 96),
)
Widget sessionCostReadoutPreview() => _host(
  Row(
    spacing: 24,
    children: [
      CostSummaryReadout(totals: _session.standard),
      CostSummaryReadout(
        totals: _priced(const [
          CurrencyTotal(currency: 'USD', knownAmount: '4.18'),
        ], completeness: CostCompleteness.complete),
      ),
      CostSummaryReadout(
        totals: _priced(const [], completeness: CostCompleteness.unknown),
      ),
    ],
  ),
  'session-readout',
);

@Preview(
  name: '会话费用详情 · 双卡联动 + 分币种智能体条形图 + 诊断抽屉',
  group: sessionCostPreviewGroup,
  size: Size(540, 820),
)
Widget sessionCostDetailsPreview() =>
    _host(const _SessionCostScenario(), 'session-details');

Widget _host(Widget child, String id) => accountPreviewHost(
  (_) => SingleChildScrollView(padding: const EdgeInsets.all(16), child: child),
  scenarioIdentity: id,
);

class _SessionCostScenario extends StatefulWidget {
  const _SessionCostScenario();

  @override
  State<_SessionCostScenario> createState() => _SessionCostScenarioState();
}

class _SessionCostScenarioState extends State<_SessionCostScenario> {
  var _dimension = CostDimension.standard;
  var _inlineCoverage = false;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.start,
    spacing: 12,
    children: [
      CostDualKpiStrip(
        costs: _session,
        selected: _dimension,
        onSelected: (value) => setState(() => _dimension = value),
      ),
      Row(
        children: [
          const Expanded(child: SizedBox.shrink()),
          FilterChip(
            label: Text(context.l10n.costInlineCoverage),
            selected: _inlineCoverage,
            onSelected: (value) => setState(() => _inlineCoverage = value),
          ),
        ],
      ),
      CostBreakdownBarList(
        dimension: _dimension,
        showInlineCoverage: _inlineCoverage,
        rows: [
          CostBreakdownRow(
            id: 'main',
            label: '重构智能体费用展示与统计页面',
            tag: 'gpt-5.5',
            primary: true,
            costs: _summary([
              const CurrencyTotal(
                currency: 'USD',
                knownAmount: '6.10',
                estimatedAmount: '6.10',
              ),
              const CurrencyTotal(
                currency: 'CNY',
                knownAmount: '1.20',
                confirmedAmount: '1.20',
              ),
            ]),
          ),
          CostBreakdownRow(
            id: 'implement',
            label: '实现统计三分页',
            tag: '实现 · gpt-5.5',
            indented: true,
            costs: _summary([
              const CurrencyTotal(
                currency: 'USD',
                knownAmount: '2.40',
                estimatedAmount: '2.40',
              ),
            ]),
          ),
          CostBreakdownRow(
            id: 'explore',
            label: '核对账本分组与账号显示名',
            tag: '探索 · deepseek-flash',
            indented: true,
            costs: _summary([
              const CurrencyTotal(
                currency: 'USD',
                knownAmount: '0.92',
                estimatedAmount: '0.92',
              ),
              const CurrencyTotal(
                currency: 'CNY',
                knownAmount: '0.80',
                estimatedAmount: '0.80',
              ),
            ]),
          ),
          CostBreakdownRow(
            id: 'review',
            label: '独立复核费用口径',
            tag: '审查 · gpt-5.5',
            indented: true,
            costs: CostSummary(
              standard: _priced(
                const [],
                completeness: CostCompleteness.unknown,
              ),
              actual: _priced(const [], completeness: CostCompleteness.unknown),
            ),
          ),
        ],
      ),
      CostTelemetryDrawer(costs: _session),
    ],
  );
}
