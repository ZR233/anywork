import 'package:anywork_client/models.dart' show formatTokenCount;
import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/account_display_label.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../settings_common.dart';
import 'statistics_formatters.dart';

const _summaryArrowSlotWidth = 24.0;
const _summaryArrowGap = 8.0;
const _summaryModelAxis = _summaryArrowSlotWidth + _summaryArrowGap;
// 子行缩进到父行模型名称右侧至少 16px（32 + 20 = 52）。
const _summaryChildIndent = _summaryModelAxis + 20.0;
const _summaryRecordColumnWidth = 48.0;
const _tabularFigures = [FontFeature.tabularFigures()];

/// Performance aggregates of one page.
///
/// The section keeps the rows it already rendered while their source summary
/// and expansion are unchanged, so a publication that changes one model
/// rebuilds that model only.
class StatisticsSummarySection extends StatefulWidget {
  const StatisticsSummarySection({
    required this.compact,
    required this.summaries,
    required this.showEmptyState,
    this.accountNames = const {},
    this.onOpenHistoryForModel,
    super.key,
  });

  final bool compact;
  final List<StatisticsSummary> summaries;
  final bool showEmptyState;
  final Map<String, String> accountNames;
  final ValueChanged<String>? onOpenHistoryForModel;

  @override
  State<StatisticsSummarySection> createState() =>
      _StatisticsSummarySectionState();
}

class _StatisticsSummarySectionState extends State<StatisticsSummarySection> {
  final _expanded = <String>{};
  final _rendered = <String, _RenderedGroup>{};
  ({ColorScheme colors, TextTheme textTheme, Locale? locale})? _renderDeps;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final theme = Theme.of(context);
    final deps = (
      colors: theme.colorScheme,
      textTheme: theme.textTheme,
      locale: Localizations.maybeLocaleOf(context),
    );
    if (_renderDeps != null && _renderDeps != deps) {
      _rendered.clear();
    }
    _renderDeps = deps;
  }

  @override
  Widget build(BuildContext context) {
    final summaries = widget.summaries;
    final showEmptyState = widget.showEmptyState;
    final compact = widget.compact;
    final showSampleMetrics = summaries.any((row) => row.sampleCount > 0);
    final showTtft = summaries.any(
      (row) =>
          row.sampleCount > 0 &&
          row.ttftSampleCount > 0 &&
          row.averageTtftMillis != null,
    );
    if (_rendered.length > summaries.length) {
      final live = {for (final summary in summaries) summary.filterKey};
      _rendered.removeWhere((key, _) => !live.contains(key));
    }
    final groups = [
      for (final summary in summaries)
        _group(summary, showTtft, showSampleMetrics),
    ];
    return Column(
      key: StudioDriverKeys.statisticsSummary,
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (summaries.isEmpty && showEmptyState)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 16),
            child: Text(
              context.l10n.settingsStatisticsSummaryEmpty,
              style: Theme.of(context).textTheme.bodyMedium
                  ?.copyWith(color: context.colors.onSurfaceVariant),
            ),
          )
        else if (summaries.isEmpty)
          const SizedBox.shrink()
        else if (compact)
          for (final group in groups) group.card
        else
          Material(
            color: statisticsGroupSurface(context.colors),
            borderRadius: BorderRadius.circular(12),
            clipBehavior: Clip.antiAlias,
            child: _buildWideTable(
              context,
              groups,
              showTtft: showTtft,
              showSampleMetrics: showSampleMetrics,
            ),
          ),
      ],
    );
  }

  Widget _buildWideTable(
    BuildContext context,
    List<_RenderedGroup> groups, {
    required bool showTtft,
    required bool showSampleMetrics,
  }) {
    final textScale = MediaQuery.textScalerOf(context).scale(14) / 14;
    final showHistory = widget.onOpenHistoryForModel != null;
    final hairline = context.colors.outlineVariant.withValues(alpha: 0.45);
    final modelHeader = context.l10n.statisticsModel;
    return DataTable(
      horizontalMargin: 12,
      columnSpacing: 16,
      headingRowColor: const WidgetStatePropertyAll(Colors.transparent),
      headingTextStyle: context.text.labelMedium?.copyWith(
        color: context.colors.onSurfaceVariant,
        fontWeight: FontWeight.w500,
      ),
      headingRowHeight: (textScale * 44).clamp(40.0, 96.0),
      dataRowMinHeight: 36,
      dataRowMaxHeight: double.infinity,
      dividerThickness: 0.7,
      border: TableBorder(
        horizontalInside: BorderSide(color: hairline, width: 0.7),
      ),
      columns: [
        _column(
          modelHeader,
          28,
          numeric: false,
          leadingInset: _summaryModelAxis,
        ),
        if (showSampleMetrics)
          _column(
            context.l10n.statisticsSpeed,
            18,
            tooltip: context.l10n.settingsStatisticsThroughputNote,
          ),
        if (showTtft)
          _column(
            context.l10n.statisticsAverageTtft,
            14,
            tooltip: context.l10n.usageFirstOutputNote,
          ),
        if (showSampleMetrics)
          _column(context.l10n.statisticsAverageResponse, 13),
        if (showSampleMetrics) _column(context.l10n.statisticsOutputTokens, 11),
        _column(context.l10n.statisticsSamples, 8),
        if (showHistory)
          const DataColumn(
            numeric: true,
            columnWidth: FixedColumnWidth(_summaryRecordColumnWidth),
            label: SizedBox.shrink(),
          ),
      ],
      rows: [for (final group in groups) ...group.rows],
    );
  }

  _RenderedGroup _group(
    StatisticsSummary summary,
    bool showTtft,
    bool showSampleMetrics,
  ) {
    final expanded = _expanded.contains(summary.filterKey);
    final currentAccountName = widget.accountNames[summary.accountId];
    final cached = _rendered[summary.filterKey];
    if (cached != null &&
        identical(cached.summary, summary) &&
        cached.currentAccountName == currentAccountName &&
        cached.showTtft == showTtft &&
        cached.showSampleMetrics == showSampleMetrics &&
        cached.expanded == expanded &&
        cached.onOpenHistory == widget.onOpenHistoryForModel) {
      return cached;
    }
    final rendered = _RenderedGroup(
      summary: summary,
      currentAccountName: currentAccountName,
      showTtft: showTtft,
      showSampleMetrics: showSampleMetrics,
      expanded: expanded,
      onOpenHistory: widget.onOpenHistoryForModel,
      card: _CompactSummaryCard(
        summary: summary,
        currentAccountName: currentAccountName,
        expanded: expanded,
        onToggle: _toggle,
        onOpenHistoryForModel: widget.onOpenHistoryForModel,
      ),
      rows: _wideRows(
        context,
        summary,
        expanded,
        currentAccountName,
        showTtft,
        showSampleMetrics,
      ),
    );
    _rendered[summary.filterKey] = rendered;
    return rendered;
  }

  void _toggle(String key) => setState(() {
    if (!_expanded.remove(key)) _expanded.add(key);
  });

  List<DataRow> _wideRows(
    BuildContext context,
    StatisticsSummary summary,
    bool expanded,
    String? currentAccountName,
    bool showTtft,
    bool showSampleMetrics,
  ) {
    final showHistory = widget.onOpenHistoryForModel != null;
    final childFill = statisticsSubtleSurface(context.colors);
    return [
      DataRow(
        color: const WidgetStatePropertyAll(Colors.transparent),
        cells: [
          DataCell(
            _ModelLabel(
              key: StudioDriverKeys.statisticsSummaryRow(
                summary.accountId,
                summary.modelId,
              ),
              summary: summary,
              currentAccountName: currentAccountName,
              expanded: expanded,
              onToggle: _toggle,
            ),
          ),
          if (showSampleMetrics)
            DataCell(
              _SummaryCell(
                source: summary,
                field: StatisticsSummaryField.speed,
              ),
            ),
          if (showTtft)
            DataCell(
              _SummaryCell(
                source: summary,
                field: StatisticsSummaryField.averageTtft,
              ),
            ),
          if (showSampleMetrics)
            DataCell(
              _SummaryCell(
                source: summary,
                field: StatisticsSummaryField.averageResponse,
              ),
            ),
          if (showSampleMetrics)
            DataCell(
              _SummaryCell(
                source: summary,
                field: StatisticsSummaryField.outputTokens,
              ),
            ),
          DataCell(
            _SummaryCell(
              source: summary,
              field: StatisticsSummaryField.samples,
            ),
          ),
          if (showHistory)
            DataCell(
              SizedBox(
                width: _summaryRecordColumnWidth,
                child: Align(
                  alignment: Alignment.centerRight,
                  child: IconButton(
                    key: ValueKey(
                      'statistics-summary-history:${summary.filterKey}',
                    ),
                    tooltip: context.l10n.statisticsViewRecords,
                    visualDensity: VisualDensity.compact,
                    onPressed: () =>
                        widget.onOpenHistoryForModel!(summary.filterKey),
                    icon: const Icon(Icons.history, size: 18),
                  ),
                ),
              ),
            ),
        ],
      ),
      if (expanded)
        for (final effort in summary.effortBreakdowns)
          DataRow(
            color: WidgetStatePropertyAll(childFill),
            cells: [
              // 行身份挂在真实渲染的单元格内容上：`DataRow.key` 由 `Table`
              // 消费，不进入元素树，无法作为可见身份。
              DataCell(
                Padding(
                  key: StudioDriverKeys.statisticsSummaryEffortRow(
                    summary.accountId,
                    summary.modelId,
                    effort.effort,
                    requestedServiceTier: effort.requestedServiceTier,
                  ),
                  padding: const EdgeInsets.only(
                    left: _summaryChildIndent,
                    top: 6,
                    bottom: 6,
                  ),
                  child: _EffortTierLabel(
                    effort: effort.effort,
                    requestedServiceTier: effort.requestedServiceTier,
                  ),
                ),
              ),
              if (showSampleMetrics)
                DataCell(
                  _SummaryCell(
                    source: effort,
                    field: StatisticsSummaryField.speed,
                    isChild: true,
                  ),
                ),
              if (showTtft)
                DataCell(
                  _SummaryCell(
                    source: effort,
                    field: StatisticsSummaryField.averageTtft,
                    isChild: true,
                  ),
                ),
              if (showSampleMetrics)
                DataCell(
                  _SummaryCell(
                    source: effort,
                    field: StatisticsSummaryField.averageResponse,
                    isChild: true,
                  ),
                ),
              if (showSampleMetrics)
                DataCell(
                  _SummaryCell(
                    source: effort,
                    field: StatisticsSummaryField.outputTokens,
                    isChild: true,
                  ),
                ),
              DataCell(
                _SummaryCell(
                  source: effort,
                  field: StatisticsSummaryField.samples,
                  isChild: true,
                ),
              ),
              if (showHistory) const DataCell(SizedBox.shrink()),
            ],
          ),
    ];
  }

  DataColumn _column(
    String label,
    double weight, {
    bool numeric = true,
    double leadingInset = 0,
    String? tooltip,
  }) {
    final text = Text(
      label,
      softWrap: true,
      textAlign: numeric ? TextAlign.end : TextAlign.start,
    );
    return DataColumn(
      numeric: numeric,
      tooltip: tooltip,
      columnWidth: FlexColumnWidth(weight),
      // DataColumn lays out its label in a Row with wrapping off by default.
      label: Flexible(
        child: leadingInset > 0
            ? Padding(
                padding: EdgeInsets.only(left: leadingInset),
                child: text,
              )
            : text,
      ),
    );
  }
}

/// The rows and the card one group is rendered from, kept while it is current.
final class _RenderedGroup {
  const _RenderedGroup({
    required this.summary,
    required this.currentAccountName,
    required this.showTtft,
    required this.showSampleMetrics,
    required this.expanded,
    required this.onOpenHistory,
    required this.card,
    required this.rows,
  });

  final StatisticsSummary summary;
  final String? currentAccountName;
  final bool showTtft;
  final bool showSampleMetrics;
  final bool expanded;
  final ValueChanged<String>? onOpenHistory;
  final Widget card;
  final List<DataRow> rows;
}

class _CompactSummaryCard extends StatelessWidget {
  const _CompactSummaryCard({
    required this.summary,
    this.currentAccountName,
    required this.expanded,
    required this.onToggle,
    required this.onOpenHistoryForModel,
  });

  final StatisticsSummary summary;
  final String? currentAccountName;
  final bool expanded;
  final ValueChanged<String> onToggle;
  final ValueChanged<String>? onOpenHistoryForModel;

  @override
  Widget build(BuildContext context) {
    final account = accountDisplayLabel(
      accountId: summary.accountId,
      currentName: currentAccountName,
      historicalName: summary.accountDisplayName,
    );
    final hasMetrics = summary.sampleCount > 0;
    final hasTtft =
        hasMetrics &&
        summary.ttftSampleCount > 0 &&
        summary.averageTtftMillis != null;
    return Padding(
      key: StudioDriverKeys.statisticsSummaryRow(
        summary.accountId,
        summary.modelId,
      ),
      padding: const EdgeInsets.only(bottom: 10),
      child: Material(
        color: statisticsGroupSurface(context.colors),
        borderRadius: BorderRadius.circular(12),
        clipBehavior: Clip.antiAlias,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
          child: LayoutBuilder(
            builder: (context, constraints) {
              final textScale = MediaQuery.textScalerOf(context).scale(14) / 14;
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  _buildIdentityRow(context, account, constraints, textScale),
                  if (hasMetrics) ...[
                    const SizedBox(height: 12),
                    _buildPrimaryMetrics(context, constraints, textScale),
                    const SizedBox(height: 10),
                    _buildSecondaryMetrics(
                      context,
                      constraints,
                      textScale,
                      hasTtft: hasTtft,
                    ),
                  ] else ...[
                    const SizedBox(height: 10),
                    SettingsMetric(
                      context.l10n.statisticsSamples,
                      '${summary.sampleCount}',
                      labelStyle: context.text.bodySmall?.copyWith(
                        color: context.colors.onSurfaceVariant,
                      ),
                      valueStyle: context.text.bodyMedium?.copyWith(
                        color: context.colors.onSurfaceVariant,
                        fontFeatures: _tabularFigures,
                      ),
                    ),
                  ],
                  if (summary.effortBreakdowns.isNotEmpty) ...[
                    const SizedBox(height: 8),
                    _buildExpandButton(context),
                  ],
                  if (expanded) ...[
                    const SizedBox(height: 6),
                    _buildBreakdownGrid(context),
                  ],
                ],
              );
            },
          ),
        ),
      ),
    );
  }

  Widget _buildIdentityRow(
    BuildContext context,
    String? account,
    BoxConstraints constraints,
    double textScale,
  ) {
    final identity = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Text(
          summary.modelId,
          style: context.text.titleSmall?.copyWith(
            fontSize: 15,
            color: context.colors.onSurface,
            fontWeight: FontWeight.w600,
          ),
        ),
        if (account != null) ...[
          const SizedBox(height: 2),
          Text(
            account,
            style: context.text.bodySmall?.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
          ),
        ],
      ],
    );
    final action = onOpenHistoryForModel;
    if (action == null) return identity;
    final key = ValueKey(
      'statistics-summary-history-${summary.accountId}-${summary.modelId}',
    );
    final compactAction = constraints.maxWidth < 300 * textScale;
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(child: identity),
        const SizedBox(width: 8),
        if (compactAction)
          IconButton(
            key: key,
            tooltip: context.l10n.statisticsViewRecords,
            visualDensity: VisualDensity.compact,
            onPressed: () => action(summary.filterKey),
            icon: const Icon(Icons.history, size: 18),
          )
        else
          TextButton.icon(
            key: key,
            style: TextButton.styleFrom(
              padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
              minimumSize: const Size(0, 32),
              tapTargetSize: MaterialTapTargetSize.shrinkWrap,
              visualDensity: VisualDensity.compact,
            ),
            onPressed: () => action(summary.filterKey),
            icon: const Icon(Icons.history, size: 16),
            label: Text(context.l10n.statisticsViewRecords),
          ),
      ],
    );
  }

  Widget _buildPrimaryMetrics(
    BuildContext context,
    BoxConstraints constraints,
    double textScale,
  ) {
    final labelStyle = context.text.bodySmall?.copyWith(
      color: context.colors.onSurfaceVariant,
    );
    final valueStyle = context.text.titleLarge?.copyWith(
      color: context.colors.onSurface,
      fontWeight: FontWeight.w600,
      height: 1.15,
      fontFeatures: _tabularFigures,
    );
    final unitStyle = context.text.labelMedium?.copyWith(
      color: context.colors.onSurfaceVariant,
      fontWeight: FontWeight.w400,
      fontFeatures: _tabularFigures,
    );
    final speedParts = formatStatisticsThroughputParts(
      context,
      summary.tokensPerSecond,
    );
    final responseParts = formatStatisticsMillisParts(
      summary.averageResponseMillis,
    );
    final speed = SettingsMetric(
      context.l10n.statisticsSpeed,
      context.tokenThroughputLabel(summary.tokensPerSecond),
      labelStyle: labelStyle,
      valueWidget: _partsText(speedParts, valueStyle, unitStyle),
    );
    final response = SettingsMetric(
      context.l10n.statisticsAverageResponse,
      formatStatisticsMillis(summary.averageResponseMillis),
      labelStyle: labelStyle,
      valueWidget: _partsText(responseParts, valueStyle, unitStyle),
    );
    return SettingsMetricGrid(
      items: [speed, response],
      columns: constraints.maxWidth < 260 * textScale ? 1 : 2,
      spacing: 12,
      runSpacing: 8,
    );
  }

  Widget _buildSecondaryMetrics(
    BuildContext context,
    BoxConstraints constraints,
    double textScale, {
    required bool hasTtft,
  }) {
    final labelStyle = context.text.bodySmall?.copyWith(
      color: context.colors.onSurfaceVariant,
    );
    final valueStyle = context.text.bodyMedium?.copyWith(
      color: context.colors.onSurface,
      fontWeight: FontWeight.w500,
      fontFeatures: _tabularFigures,
    );
    final mutedValueStyle = context.text.bodyMedium?.copyWith(
      color: context.colors.onSurfaceVariant,
      fontFeatures: _tabularFigures,
    );
    final items = <SettingsMetric>[
      if (hasTtft)
        SettingsMetric(
          context.l10n.statisticsAverageTtft,
          formatStatisticsMillis(summary.averageTtftMillis!),
          labelStyle: labelStyle,
          valueStyle: valueStyle,
          footer:
              hasPartialStatisticsTtftCoverage(
                summary.ttftSampleCount,
                summary.sampleCount,
              )
              ? Text(
                  context.l10n.statisticsTtftSampleCount(
                    summary.ttftSampleCount,
                  ),
                  style: context.text.bodySmall?.copyWith(
                    color: context.colors.onSurfaceVariant,
                  ),
                )
              : null,
        ),
      SettingsMetric(
        context.l10n.statisticsOutputTokens,
        formatTokenCount(summary.completionTokens),
        labelStyle: labelStyle,
        valueStyle: mutedValueStyle,
      ),
      SettingsMetric(
        context.l10n.statisticsSamples,
        '${summary.sampleCount}',
        labelStyle: labelStyle,
        valueStyle: mutedValueStyle,
      ),
    ];
    return SettingsMetricGrid(
      items: items,
      columns: constraints.maxWidth < 220 * textScale
          ? 1
          : constraints.maxWidth < 310 * textScale
          ? 2
          : 3,
    );
  }

  Widget _buildExpandButton(BuildContext context) => Align(
    alignment: Alignment.centerLeft,
    child: TextButton.icon(
      key: ValueKey('statistics-summary-expand:${summary.filterKey}'),
      style: TextButton.styleFrom(
        padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 4),
        minimumSize: const Size(0, 32),
        tapTargetSize: MaterialTapTargetSize.shrinkWrap,
        visualDensity: VisualDensity.compact,
        foregroundColor: context.colors.onSurfaceVariant,
      ),
      onPressed: () => onToggle(summary.filterKey),
      icon: Icon(expanded ? Icons.expand_less : Icons.expand_more, size: 18),
      label: Text(
        context.l10n.statisticsEffortBreakdownTitle,
        style: context.text.labelMedium?.copyWith(
          color: context.colors.onSurfaceVariant,
        ),
      ),
    ),
  );

  Widget _buildBreakdownGrid(BuildContext context) {
    final hairline = context.colors.outlineVariant.withValues(alpha: 0.45);
    final efforts = summary.effortBreakdowns;
    final headerStyle = context.text.labelSmall?.copyWith(
      color: context.colors.onSurfaceVariant,
      fontWeight: FontWeight.w500,
    );
    return DecoratedBox(
      decoration: BoxDecoration(
        color: statisticsSubtleSurface(context.colors),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Padding(
              padding: const EdgeInsets.only(bottom: 4),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.end,
                children: [
                  Expanded(
                    flex: 5,
                    child: Text(
                      context.l10n.statisticsBreakdownEffortTier,
                      style: headerStyle,
                    ),
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    flex: 3,
                    child: Text(
                      context.l10n.statisticsBreakdownThroughput,
                      textAlign: TextAlign.end,
                      style: headerStyle,
                    ),
                  ),
                  const SizedBox(width: 8),
                  Expanded(
                    flex: 3,
                    child: Text(
                      context.l10n.statisticsSamples,
                      textAlign: TextAlign.end,
                      style: headerStyle,
                    ),
                  ),
                ],
              ),
            ),
            Divider(height: 1, thickness: 0.6, color: hairline),
            for (var i = 0; i < efforts.length; i++) ...[
              if (i > 0) Divider(height: 1, thickness: 0.6, color: hairline),
              _buildEffortGridRow(context, efforts[i]),
            ],
          ],
        ),
      ),
    );
  }

  Widget _buildEffortGridRow(
    BuildContext context,
    StatisticsEffortSummary effort,
  ) => Padding(
    key: StudioDriverKeys.statisticsSummaryEffortRow(
      summary.accountId,
      summary.modelId,
      effort.effort,
      requestedServiceTier: effort.requestedServiceTier,
    ),
    padding: const EdgeInsets.symmetric(vertical: 6),
    child: Row(
      crossAxisAlignment: CrossAxisAlignment.center,
      children: [
        Expanded(
          flex: 5,
          child: _EffortTierLabel(
            effort: effort.effort,
            requestedServiceTier: effort.requestedServiceTier,
          ),
        ),
        const SizedBox(width: 8),
        Expanded(
          flex: 3,
          child: effort.sampleCount > 0
              ? _partsText(
                  formatStatisticsThroughputParts(
                    context,
                    effort.tokensPerSecond,
                  ),
                  context.text.bodySmall?.copyWith(
                    color: context.colors.onSurface,
                    fontWeight: FontWeight.w500,
                    fontFeatures: _tabularFigures,
                  ),
                  context.text.labelSmall?.copyWith(
                    color: context.colors.onSurfaceVariant,
                    fontWeight: FontWeight.w400,
                    fontFeatures: _tabularFigures,
                  ),
                  textAlign: TextAlign.end,
                )
              : const SizedBox.shrink(),
        ),
        const SizedBox(width: 8),
        Expanded(
          flex: 3,
          child: Semantics(
            label: '${context.l10n.statisticsSamples} ${effort.sampleCount}',
            excludeSemantics: true,
            child: Text(
              '${effort.sampleCount}',
              textAlign: TextAlign.end,
              style: context.text.bodySmall?.copyWith(
                color: context.colors.onSurfaceVariant,
                fontWeight: FontWeight.w500,
                fontFeatures: _tabularFigures,
              ),
            ),
          ),
        ),
      ],
    ),
  );
}

class _ModelLabel extends StatelessWidget {
  const _ModelLabel({
    required this.summary,
    this.currentAccountName,
    required this.expanded,
    required this.onToggle,
    super.key,
  });

  final StatisticsSummary summary;
  final String? currentAccountName;
  final bool expanded;
  final ValueChanged<String> onToggle;

  @override
  Widget build(BuildContext context) {
    final identity = Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          summary.modelId,
          style: context.text.titleSmall?.copyWith(
            fontSize: 15,
            color: context.colors.onSurface,
            fontWeight: FontWeight.w600,
          ),
        ),
        if (accountDisplayLabel(
              accountId: summary.accountId,
              currentName: currentAccountName,
              historicalName: summary.accountDisplayName,
            )
            case final account?)
          Padding(
            padding: const EdgeInsets.only(top: 2),
            child: Text(
              account,
              style: context.text.bodySmall?.copyWith(
                color: context.colors.onSurfaceVariant,
              ),
            ),
          ),
      ],
    );
    final hasBreakdown = summary.effortBreakdowns.isNotEmpty;
    final row = Row(
      crossAxisAlignment: CrossAxisAlignment.center,
      children: [
        SizedBox(
          width: _summaryArrowSlotWidth,
          child: hasBreakdown
              ? Tooltip(
                  message: context.l10n.statisticsEffortBreakdownTitle,
                  excludeFromSemantics: true,
                  child: Icon(
                    expanded ? Icons.expand_less : Icons.expand_more,
                    size: 18,
                    color: context.colors.onSurfaceVariant,
                  ),
                )
              : null,
        ),
        const SizedBox(width: _summaryArrowGap),
        Expanded(child: identity),
      ],
    );
    final content = Padding(
      padding: const EdgeInsets.symmetric(vertical: 10),
      child: row,
    );
    if (!hasBreakdown) return content;
    // 箭头与模型名、账号副标题同属一块热区：点名称即可展开明细。
    return Semantics(
      button: true,
      expanded: expanded,
      child: InkWell(
        key: ValueKey('statistics-summary-expand:${summary.filterKey}'),
        borderRadius: BorderRadius.circular(StudioRadii.sm),
        onTap: () => onToggle(summary.filterKey),
        child: content,
      ),
    );
  }
}

class _EffortTierLabel extends StatelessWidget {
  const _EffortTierLabel({
    required this.effort,
    required this.requestedServiceTier,
  });

  final String? effort;
  final String? requestedServiceTier;

  @override
  Widget build(BuildContext context) {
    final style = context.text.bodySmall?.copyWith(
      color: context.colors.onSurfaceVariant,
      fontWeight: FontWeight.w500,
    );
    return Wrap(
      spacing: 4,
      runSpacing: 2,
      crossAxisAlignment: WrapCrossAlignment.center,
      children: [
        Text(formatStatisticsReasoningEffort(context, effort), style: style),
        Text('·', style: style),
        Text(
          formatStatisticsRequestedServiceTier(context, requestedServiceTier),
          style: style,
        ),
      ],
    );
  }
}

/// Global summary snapshot, independent of the visible table page. Throughput
/// is sample-weighted because the repository exposes aggregate model rates,
/// not the underlying per-sample decode durations.
class StatisticsPerformanceMetrics extends StatelessWidget {
  const StatisticsPerformanceMetrics({required this.summaries, super.key});
  final List<StatisticsSummary> summaries;

  @override
  Widget build(BuildContext context) {
    final samples = summaries.fold<int>(0, (sum, row) => sum + row.sampleCount);
    final output = summaries.fold<int>(
      0,
      (sum, row) => sum + row.completionTokens,
    );
    final throughput = samples == 0
        ? null
        : summaries.fold<double>(
                0,
                (sum, row) => sum + row.tokensPerSecond * row.sampleCount,
              ) /
              samples;
    final metrics = <(String, String, StatisticsMetricParts?)>[
      (context.l10n.statisticsPerfModelsCounted, '${summaries.length}', null),
      (context.l10n.statisticsPerfTotalSamples, '$samples', null),
      (
        context.l10n.statisticsPerfTotalOutputTokens,
        formatTokenCount(output),
        null,
      ),
      if (throughput case final rate?)
        (
          context.l10n.statisticsPerfAverageThroughput,
          context.tokenThroughputLabel(rate),
          formatStatisticsThroughputParts(context, rate),
        ),
    ];
    return Padding(
      padding: const EdgeInsets.only(bottom: 16),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            context.l10n.statisticsSampleWindow,
            style: context.text.bodySmall?.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
          ),
          const SizedBox(height: 8),
          LayoutBuilder(
            builder: (context, constraints) {
              final textScale = MediaQuery.textScalerOf(context).scale(14) / 14;
              final narrow = constraints.maxWidth < 600 * textScale;
              final divider = context.colors.outlineVariant.withValues(
                alpha: 0.45,
              );
              return Material(
                color: statisticsGroupSurface(context.colors),
                borderRadius: BorderRadius.circular(12),
                clipBehavior: Clip.antiAlias,
                child: narrow
                    ? _buildCompactStrip(context, metrics, divider)
                    : _buildWideStrip(context, metrics, divider),
              );
            },
          ),
        ],
      ),
    );
  }

  Widget _buildWideStrip(
    BuildContext context,
    List<(String, String, StatisticsMetricParts?)> metrics,
    Color divider,
  ) => IntrinsicHeight(
    child: Row(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        for (var i = 0; i < metrics.length; i++) ...[
          if (i > 0) VerticalDivider(width: 1, thickness: 0.7, color: divider),
          Expanded(
            child: _buildKpiTile(
              context,
              metrics[i].$1,
              metrics[i].$2,
              metrics[i].$3,
              compact: false,
            ),
          ),
        ],
      ],
    ),
  );

  Widget _buildCompactStrip(
    BuildContext context,
    List<(String, String, StatisticsMetricParts?)> metrics,
    Color divider,
  ) {
    final rows = <Widget>[];
    for (var i = 0; i < metrics.length; i += 2) {
      if (rows.isNotEmpty) {
        rows.add(Divider(height: 1, thickness: 0.7, color: divider));
      }
      final hasSecond = i + 1 < metrics.length;
      rows.add(
        IntrinsicHeight(
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(
                child: _buildKpiTile(
                  context,
                  metrics[i].$1,
                  metrics[i].$2,
                  metrics[i].$3,
                  compact: true,
                ),
              ),
              if (hasSecond) ...[
                VerticalDivider(width: 1, thickness: 0.7, color: divider),
                Expanded(
                  child: _buildKpiTile(
                    context,
                    metrics[i + 1].$1,
                    metrics[i + 1].$2,
                    metrics[i + 1].$3,
                    compact: true,
                  ),
                ),
              ],
            ],
          ),
        ),
      );
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: rows,
    );
  }

  Widget _buildKpiTile(
    BuildContext context,
    String label,
    String value,
    StatisticsMetricParts? parts, {
    required bool compact,
  }) {
    final valueStyle =
        (compact ? context.text.titleLarge : context.text.headlineSmall)
            ?.copyWith(
              color: context.colors.onSurface,
              fontWeight: FontWeight.w600,
              height: 1.2,
              fontFeatures: _tabularFigures,
            );
    final unitStyle = context.text.bodyMedium?.copyWith(
      color: context.colors.onSurfaceVariant,
      fontWeight: FontWeight.w400,
      fontFeatures: _tabularFigures,
    );
    return Padding(
      padding: EdgeInsets.symmetric(
        horizontal: compact ? 12 : 16,
        vertical: compact ? 12 : 14,
      ),
      child: SettingsMetric(
        label,
        value,
        labelStyle: context.text.labelMedium?.copyWith(
          color: context.colors.onSurfaceVariant,
        ),
        valueStyle: valueStyle,
        valueWidget: parts == null
            ? null
            : _partsText(parts, valueStyle, unitStyle),
      ),
    );
  }
}

/// Cell of one group or one effort breakdown row.
enum StatisticsSummaryField {
  speed,
  samples,
  outputTokens,
  averageTtft,
  averageResponse,
}

/// One table cell of a group row.
class _SummaryCell extends StatelessWidget {
  const _SummaryCell({
    required this.source,
    required this.field,
    this.isChild = false,
  });

  final Object source;
  final StatisticsSummaryField field;
  final bool isChild;

  @override
  Widget build(BuildContext context) {
    final primaryStyle =
        (isChild
                ? context.text.bodySmall?.copyWith(fontWeight: FontWeight.w500)
                : context.text.bodyMedium?.copyWith(
                    fontWeight: FontWeight.w600,
                  ))
            ?.copyWith(
              color: context.colors.onSurface,
              fontFeatures: _tabularFigures,
            );
    final unitStyle =
        (isChild ? context.text.labelSmall : context.text.bodySmall)?.copyWith(
          color: context.colors.onSurfaceVariant,
          fontWeight: FontWeight.w400,
          fontFeatures: _tabularFigures,
        );
    final secondaryStyle = context.text.bodySmall?.copyWith(
      color: context.colors.onSurfaceVariant,
      fontWeight: isChild ? FontWeight.w400 : FontWeight.w500,
      fontFeatures: _tabularFigures,
    );
    return switch (field) {
      StatisticsSummaryField.speed ||
      StatisticsSummaryField.outputTokens ||
      StatisticsSummaryField.averageTtft ||
      StatisticsSummaryField.averageResponse when _sampleCount == 0 =>
        const SizedBox.shrink(),
      StatisticsSummaryField.speed => _partsText(
        formatStatisticsThroughputParts(context, _tokensPerSecond),
        primaryStyle,
        unitStyle,
        textAlign: TextAlign.end,
      ),
      StatisticsSummaryField.samples => Text(
        '$_sampleCount',
        textAlign: TextAlign.end,
        style: secondaryStyle,
      ),
      StatisticsSummaryField.outputTokens => Text(
        formatTokenCount(_completionTokens),
        textAlign: TextAlign.end,
        style: secondaryStyle,
      ),
      StatisticsSummaryField.averageTtft => _buildTtftCell(
        context,
        primaryStyle,
        unitStyle,
      ),
      StatisticsSummaryField.averageResponse => _partsText(
        formatStatisticsMillisParts(_averageResponseMillis),
        primaryStyle,
        unitStyle,
        textAlign: TextAlign.end,
      ),
    };
  }

  Widget _buildTtftCell(
    BuildContext context,
    TextStyle? valueStyle,
    TextStyle? unitStyle,
  ) {
    final average = _averageTtftMillis;
    if (average == null || _ttftSampleCount == 0) {
      return const SizedBox.shrink();
    }
    final duration = _partsText(
      formatStatisticsMillisParts(average),
      valueStyle,
      unitStyle,
      textAlign: TextAlign.end,
    );
    if (!hasPartialStatisticsTtftCoverage(_ttftSampleCount, _sampleCount)) {
      return duration;
    }
    return Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.end,
      children: [
        duration,
        Text(
          context.l10n.statisticsTtftSampleCount(_ttftSampleCount),
          textAlign: TextAlign.end,
          style: context.text.bodySmall?.copyWith(
            color: context.colors.onSurfaceVariant,
            fontFeatures: _tabularFigures,
          ),
        ),
      ],
    );
  }

  double get _tokensPerSecond => switch (source) {
    final StatisticsSummary row => row.tokensPerSecond,
    final StatisticsEffortSummary row => row.tokensPerSecond,
    _ => 0.0,
  };

  int get _sampleCount => switch (source) {
    final StatisticsSummary row => row.sampleCount,
    final StatisticsEffortSummary row => row.sampleCount,
    _ => 0,
  };

  int get _completionTokens => switch (source) {
    final StatisticsSummary row => row.completionTokens,
    final StatisticsEffortSummary row => row.completionTokens,
    _ => 0,
  };

  double? get _averageTtftMillis => switch (source) {
    final StatisticsSummary row => row.averageTtftMillis,
    final StatisticsEffortSummary row => row.averageTtftMillis,
    _ => null,
  };

  int get _ttftSampleCount => switch (source) {
    final StatisticsSummary row => row.ttftSampleCount,
    final StatisticsEffortSummary row => row.ttftSampleCount,
    _ => 0,
  };

  double get _averageResponseMillis => switch (source) {
    final StatisticsSummary row => row.averageResponseMillis,
    final StatisticsEffortSummary row => row.averageResponseMillis,
    _ => 0.0,
  };
}

Widget _partsText(
  StatisticsMetricParts parts,
  TextStyle? valueStyle,
  TextStyle? unitStyle, {
  TextAlign textAlign = TextAlign.start,
}) {
  if (parts.unit.isEmpty) {
    return Text(parts.value, textAlign: textAlign, style: valueStyle);
  }
  return Text.rich(
    TextSpan(
      children: [
        TextSpan(text: parts.value, style: valueStyle),
        TextSpan(text: parts.unit, style: unitStyle),
      ],
    ),
    textAlign: textAlign,
  );
}
