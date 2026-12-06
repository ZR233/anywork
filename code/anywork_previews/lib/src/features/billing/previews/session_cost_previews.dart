import 'package:anywork/src/features/shell/session_cost_dialog.dart';
import 'package:anywork/src/shared/billing/cost_overview.dart';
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

const _actual = [
  CurrencyTotal(currency: 'USD', knownAmount: '4.20', confirmedAmount: '4.20'),
  CurrencyTotal(currency: 'CNY', knownAmount: '1.20', confirmedAmount: '1.20'),
];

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
], actual: _actual);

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
  size: Size(640, 735),
)
Widget sessionCostDetailsPreview() => accountPreviewHost(
  (_) => SessionCostDialog(
    agentCount: _agentRows.length,
    costs: _session,
    groupsBuilder: (groupBy, dimension, coverage) => CostBreakdownBarList(
      dimension: dimension,
      showInlineCoverage: coverage,
      rows: switch (groupBy) {
        UsageCostGroupBy.agent => _agentRows,
        UsageCostGroupBy.purpose => [
          CostBreakdownRow(id: 'turn', label: '对话轮次', costs: _session),
        ],
        UsageCostGroupBy.account => [
          CostBreakdownRow(id: 'primary', label: '开发账号', costs: _session),
        ],
        UsageCostGroupBy.model => [
          CostBreakdownRow(id: 'model', label: '模型合计', costs: _session),
        ],
        UsageCostGroupBy.utcDay => const [],
      },
    ),
  ),
  scenarioIdentity: 'session-details',
);

Widget _host(Widget child, String id) => accountPreviewHost(
  (_) => SingleChildScrollView(padding: const EdgeInsets.all(16), child: child),
  scenarioIdentity: id,
);

final _agentRows = <CostBreakdownRow>[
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
    ], actual: _actual),
  ),
  CostBreakdownRow(
    id: 'implement',
    label: '实现统计三分页',
    tag: 'gpt-5.5',
    role: '实现',
    indented: true,
    costs: _summary([
      const CurrencyTotal(
        currency: 'USD',
        knownAmount: '2.40',
        estimatedAmount: '2.40',
      ),
    ], actual: const []),
  ),
  CostBreakdownRow(
    id: 'explore',
    label: '核对账本分组与账号显示名',
    tag: 'deepseek-flash',
    role: '探索',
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
    tag: 'gpt-5.5',
    role: '审查',
    indented: true,
    costs: CostSummary(
      standard: _priced(const [], completeness: CostCompleteness.unknown),
      actual: _priced(const [], completeness: CostCompleteness.unknown),
    ),
  ),
];
