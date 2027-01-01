import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/models.dart' show formatTokenCount;
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/account_display_label.dart';
import '../../settings_common.dart';
import 'statistics_formatters.dart';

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
          DataTable(
            horizontalMargin: 8,
            columnSpacing: 16,
            headingRowHeight: MediaQuery.textScalerOf(context).scale(68),
            dataRowMinHeight: 64,
            dataRowMaxHeight: double.infinity,
            columns: [
              _column(context.l10n.statisticsModel, 27, numeric: false),
              if (showSampleMetrics)
                _column(
                  context.l10n.statisticsSpeed,
                  19,
                  tooltip: context.l10n.settingsStatisticsThroughputNote,
                ),
              _column(context.l10n.statisticsSamples, 10),
              if (showSampleMetrics)
                _column(context.l10n.statisticsOutputTokens, 12),
              if (showTtft)
                _column(
                  context.l10n.statisticsAverageTtft,
                  18,
                  tooltip: context.l10n.usageFirstOutputNote,
                ),
              if (showSampleMetrics)
                _column(context.l10n.statisticsAverageResponse, 14),
            ],
            rows: [for (final group in groups) ...group.rows],
          ),
      ],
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
    StatisticsSummary summary,
    bool expanded,
    String? currentAccountName,
    bool showTtft,
    bool showSampleMetrics,
  ) {
    return [
      DataRow(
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
              onOpenHistoryForModel: widget.onOpenHistoryForModel,
            ),
          ),
          if (showSampleMetrics)
            DataCell(
              _SummaryCell(
                source: summary,
                field: StatisticsSummaryField.speed,
              ),
            ),
          DataCell(
            _SummaryCell(
              source: summary,
              field: StatisticsSummaryField.samples,
            ),
          ),
          if (showSampleMetrics)
            DataCell(
              _SummaryCell(
                source: summary,
                field: StatisticsSummaryField.outputTokens,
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
        ],
      ),
      if (expanded)
        for (final effort in summary.effortBreakdowns)
          DataRow(
            cells: [
              // 行身份挂在真实渲染的单元格内容上：`DataRow.key` 由 `Table`
              // 消费，不进入元素树，无法作为可见身份。
              DataCell(
                KeyedSubtree(
                  key: StudioDriverKeys.statisticsSummaryEffortRow(
                    summary.accountId,
                    summary.modelId,
                    effort.effort,
                    requestedServiceTier: effort.requestedServiceTier,
                  ),
                  child: Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      _SummaryCell(
                        source: effort,
                        field: StatisticsSummaryField.effort,
                      ),
                      _SummaryCell(
                        source: effort,
                        field: StatisticsSummaryField.effortTier,
                      ),
                    ],
                  ),
                ),
              ),
              if (showSampleMetrics)
                DataCell(
                  _SummaryCell(
                    source: effort,
                    field: StatisticsSummaryField.speed,
                  ),
                ),
              DataCell(
                _SummaryCell(
                  source: effort,
                  field: StatisticsSummaryField.samples,
                ),
              ),
              if (showSampleMetrics)
                DataCell(
                  _SummaryCell(
                    source: effort,
                    field: StatisticsSummaryField.outputTokens,
                  ),
                ),
              if (showTtft)
                DataCell(
                  _SummaryCell(
                    source: effort,
                    field: StatisticsSummaryField.averageTtft,
                  ),
                ),
              if (showSampleMetrics)
                DataCell(
                  _SummaryCell(
                    source: effort,
                    field: StatisticsSummaryField.averageResponse,
                  ),
                ),
            ],
          ),
    ];
  }

  DataColumn _column(
    String label,
    double weight, {
    bool numeric = true,
    String? tooltip,
  }) => DataColumn(
    numeric: numeric,
    tooltip: tooltip,
    columnWidth: FlexColumnWidth(weight),
    // DataColumn lays out its label in a Row with wrapping off by default.
    label: Flexible(
      child: Text(
        label,
        softWrap: true,
        textAlign: numeric ? TextAlign.end : TextAlign.start,
      ),
    ),
  );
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
  Widget build(BuildContext context) => SettingsResourceRow(
    key: StudioDriverKeys.statisticsSummaryRow(
      summary.accountId,
      summary.modelId,
    ),
    title: summary.modelId,
    subtitle: accountDisplayLabel(
      accountId: summary.accountId,
      currentName: currentAccountName,
      historicalName: summary.accountDisplayName,
    ),
    children: [
      Wrap(
        spacing: 16,
        runSpacing: 8,
        children: [
          SettingsMetric(
            context.l10n.statisticsSamples,
            '${summary.sampleCount}',
          ),
          if (summary.sampleCount > 0) ...[
            SettingsMetric(
              context.l10n.statisticsSpeed,
              context.tokenThroughputLabel(summary.tokensPerSecond),
            ),
            SettingsMetric(
              context.l10n.statisticsOutputTokens,
              formatTokenCount(summary.completionTokens),
            ),
          ],
          if (summary.sampleCount > 0 &&
              summary.ttftSampleCount > 0 &&
              summary.averageTtftMillis != null)
            SettingsMetric(
              context.l10n.statisticsAverageTtft,
              formatStatisticsAverageTtft(
                context,
                summary.averageTtftMillis,
                summary.ttftSampleCount,
              ),
            ),
          if (summary.sampleCount > 0)
            SettingsMetric(
              context.l10n.statisticsAverageResponse,
              formatStatisticsMillis(summary.averageResponseMillis),
            ),
        ],
      ),
      if (onOpenHistoryForModel != null)
        Align(
          alignment: Alignment.centerLeft,
          child: TextButton.icon(
            key: ValueKey(
              'statistics-summary-history-${summary.accountId}-${summary.modelId}',
            ),
            onPressed: () => onOpenHistoryForModel!(summary.filterKey),
            icon: const Icon(Icons.history, size: 18),
            label: Text(context.l10n.statisticsViewRecords),
          ),
        ),
      if (summary.effortBreakdowns.isNotEmpty)
        TextButton.icon(
          key: ValueKey('statistics-summary-expand:${summary.filterKey}'),
          onPressed: () => onToggle(summary.filterKey),
          icon: Icon(expanded ? Icons.expand_less : Icons.expand_more),
          label: Text(context.l10n.statisticsEffortBreakdownTitle),
        ),
      if (expanded) ...[
        for (final effort in summary.effortBreakdowns)
          Padding(
            key: StudioDriverKeys.statisticsSummaryEffortRow(
              summary.accountId,
              summary.modelId,
              effort.effort,
              requestedServiceTier: effort.requestedServiceTier,
            ),
            padding: const EdgeInsets.only(top: 4),
            child: Text(
              [
                formatStatisticsReasoningEffort(context, effort.effort),
                formatStatisticsRequestedServiceTier(
                  context,
                  effort.requestedServiceTier,
                ),
                if (effort.sampleCount > 0) ...[
                  context.tokenThroughputLabel(effort.tokensPerSecond),
                  '${context.l10n.statisticsSamples} ${effort.sampleCount}',
                ],
              ].where((value) => value.isNotEmpty).join(' · '),
              style: context.text.bodySmall,
            ),
          ),
      ],
      const Divider(height: 24),
    ],
  );
}

class _ModelLabel extends StatelessWidget {
  const _ModelLabel({
    required this.summary,
    this.currentAccountName,
    required this.expanded,
    required this.onToggle,
    required this.onOpenHistoryForModel,
    super.key,
  });

  final StatisticsSummary summary;
  final String? currentAccountName;
  final bool expanded;
  final ValueChanged<String> onToggle;
  final ValueChanged<String>? onOpenHistoryForModel;

  @override
  Widget build(BuildContext context) {
    final identity = Column(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(summary.modelId, maxLines: 1, overflow: TextOverflow.ellipsis),
        if (accountDisplayLabel(
              accountId: summary.accountId,
              currentName: currentAccountName,
              historicalName: summary.accountDisplayName,
            )
            case final account?)
          Text(
            account,
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: Theme.of(context).textTheme.labelSmall
                ?.copyWith(color: context.colors.onSurfaceVariant),
          ),
      ],
    );
    return Row(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.center,
      children: [
        Flexible(
          fit: FlexFit.loose,
          child: summary.effortBreakdowns.isEmpty
              ? identity
              // 箭头与模型名、账号副标题同属一块热区：点名称即可展开明细。
              : Semantics(
                  button: true,
                  expanded: expanded,
                  child: InkWell(
                    key: ValueKey(
                      'statistics-summary-expand:${summary.filterKey}',
                    ),
                    borderRadius: BorderRadius.circular(StudioRadii.sm),
                    onTap: () => onToggle(summary.filterKey),
                    child: Padding(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 6,
                        vertical: 4,
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        crossAxisAlignment: CrossAxisAlignment.center,
                        children: [
                          Tooltip(
                            message:
                                context.l10n.statisticsEffortBreakdownTitle,
                            excludeFromSemantics: true,
                            child: Icon(
                              expanded ? Icons.expand_less : Icons.expand_more,
                              size: 18,
                              color: context.colors.onSurfaceVariant,
                            ),
                          ),
                          const SizedBox(width: 4),
                          Flexible(fit: FlexFit.loose, child: identity),
                        ],
                      ),
                    ),
                  ),
                ),
        ),
        if (onOpenHistoryForModel != null)
          IconButton(
            key: ValueKey('statistics-summary-history:${summary.filterKey}'),
            tooltip: context.l10n.statisticsViewRecords,
            onPressed: () => onOpenHistoryForModel!(summary.filterKey),
            icon: const Icon(Icons.history, size: 18),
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
    final metrics = <(String, String)>[
      (context.l10n.statisticsPerfModelsCounted, '${summaries.length}'),
      (context.l10n.statisticsPerfTotalSamples, '$samples'),
      (context.l10n.statisticsPerfTotalOutputTokens, formatTokenCount(output)),
      if (throughput case final rate?)
        (
          context.l10n.statisticsPerfAverageThroughput,
          context.tokenThroughputLabel(rate),
        ),
    ];
    return Padding(
      padding: const EdgeInsets.only(bottom: 20),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            context.l10n.statisticsSampleWindow,
            style: context.text.bodySmall?.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
          ),
          const SizedBox(height: 12),
          LayoutBuilder(
            builder: (context, constraints) => Wrap(
              spacing: 16,
              runSpacing: 12,
              children: [
                for (final (label, value) in metrics)
                  SizedBox(
                    width:
                        (constraints.maxWidth -
                            (constraints.maxWidth < 600 ? 16 : 48)) /
                        (constraints.maxWidth < 600 ? 2 : 4),
                    child: SettingsMetric(label, value),
                  ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}

/// Cell of one group or one effort breakdown row.
enum StatisticsSummaryField {
  effort,
  effortTier,
  speed,
  samples,
  outputTokens,
  averageTtft,
  averageResponse,
}

/// One table cell of a group row.
class _SummaryCell extends StatelessWidget {
  const _SummaryCell({required this.source, required this.field});

  final Object source;
  final StatisticsSummaryField field;

  @override
  Widget build(BuildContext context) => switch (field) {
    StatisticsSummaryField.speed ||
    StatisticsSummaryField.outputTokens ||
    StatisticsSummaryField.averageTtft ||
    StatisticsSummaryField.averageResponse when _sampleCount == 0 =>
      const SizedBox.shrink(),
    StatisticsSummaryField.effort => Text(
      formatStatisticsReasoningEffort(
        context,
        (source as StatisticsEffortSummary).effort,
      ),
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
    ),
    StatisticsSummaryField.effortTier => Text(
      formatStatisticsRequestedServiceTier(
        context,
        (source as StatisticsEffortSummary).requestedServiceTier,
      ),
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
    ),
    StatisticsSummaryField.speed => Text(
      context.tokenThroughputLabel(_tokensPerSecond),
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
    ),
    StatisticsSummaryField.samples => Text(
      '$_sampleCount',
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
    ),
    StatisticsSummaryField.outputTokens => Text(
      formatTokenCount(_completionTokens),
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
    ),
    StatisticsSummaryField.averageTtft => Text(
      formatStatisticsAverageTtft(
        context,
        _averageTtftMillis,
        _ttftSampleCount,
      ),
      textAlign: TextAlign.end,
    ),
    StatisticsSummaryField.averageResponse => Text(
      formatStatisticsMillis(_averageResponseMillis),
      maxLines: 2,
      overflow: TextOverflow.ellipsis,
    ),
  };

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
