import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/models.dart' show formatTokenCount;
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../settings_common.dart';
import 'statistics_formatters.dart';

class StatisticsSummarySection extends StatelessWidget {
  const StatisticsSummarySection({
    required this.compact,
    required this.summaries,
    required this.showEmptyState,
    this.onOpenHistoryForModel,
    super.key,
  });

  final bool compact;
  final List<StatisticsSummary> summaries;
  final bool showEmptyState;
  final ValueChanged<String>? onOpenHistoryForModel;

  @override
  Widget build(BuildContext context) {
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
          for (final summary in summaries)
            _CompactSummaryCard(
              summary: summary,
              onOpenHistoryForModel: onOpenHistoryForModel,
            )
        else
          SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: DataTable(
              horizontalMargin: 16,
              columnSpacing: 24,
              columns: [
                DataColumn(label: Text(context.l10n.statisticsModel)),
                DataColumn(label: Text(context.l10n.statisticsReasoningEffort)),
                DataColumn(
                  label: Text(context.l10n.statisticsRequestedServiceTier),
                ),
                DataColumn(
                  numeric: true,
                  tooltip: context.l10n.settingsStatisticsThroughputNote,
                  label: Text(context.l10n.statisticsSpeed),
                ),
                DataColumn(
                  numeric: true,
                  label: Text(context.l10n.statisticsSamples),
                ),
                DataColumn(
                  numeric: true,
                  label: Text(context.l10n.statisticsOutputTokens),
                ),
                DataColumn(
                  numeric: true,
                  tooltip: context.l10n.usageFirstOutputNote,
                  label: Text(context.l10n.statisticsAverageTtft),
                ),
                DataColumn(
                  numeric: true,
                  label: Text(context.l10n.statisticsAverageResponse),
                ),
              ],
              rows: [
                for (final summary in summaries) ...[
                  DataRow(
                    cells: [
                      DataCell(
                        _ModelLabel(
                          key: StudioDriverKeys.statisticsSummaryRow(
                            summary.accountId,
                            summary.modelId,
                          ),
                          summary: summary,
                          onOpenHistoryForModel: onOpenHistoryForModel,
                        ),
                      ),
                      DataCell(Text(context.l10n.statisticsGroupTotal)),
                      const DataCell(Text('—')),
                      DataCell(
                        Text(
                          context.tokenThroughputLabel(summary.tokensPerSecond),
                        ),
                      ),
                      DataCell(Text('${summary.sampleCount}')),
                      DataCell(
                        Text(formatTokenCount(summary.completionTokens)),
                      ),
                      DataCell(
                        Text(
                          formatStatisticsAverageTtft(
                            context,
                            summary.averageTtftMillis,
                            summary.ttftSampleCount,
                          ),
                        ),
                      ),
                      DataCell(
                        Text(
                          formatStatisticsMillis(summary.averageResponseMillis),
                        ),
                      ),
                    ],
                  ),
                  for (final effort in summary.effortBreakdowns)
                    DataRow(
                      cells: [
                        // 行身份挂在真实渲染的单元格内容上：`DataRow.key` 由
                        // `Table` 消费，不进入元素树，无法作为可见身份。
                        DataCell(
                          KeyedSubtree(
                            key: StudioDriverKeys.statisticsSummaryEffortRow(
                              summary.accountId,
                              summary.modelId,
                              effort.effort,
                              requestedServiceTier: effort.requestedServiceTier,
                            ),
                            child: const SizedBox.shrink(),
                          ),
                        ),
                        DataCell(
                          Text(
                            formatStatisticsReasoningEffort(
                              context,
                              effort.effort,
                            ),
                          ),
                        ),
                        DataCell(
                          Text(
                            formatStatisticsRequestedServiceTier(
                              context,
                              effort.requestedServiceTier,
                            ),
                          ),
                        ),
                        DataCell(
                          Text(
                            context.tokenThroughputLabel(
                              effort.tokensPerSecond,
                            ),
                          ),
                        ),
                        DataCell(Text('${effort.sampleCount}')),
                        DataCell(
                          Text(formatTokenCount(effort.completionTokens)),
                        ),
                        DataCell(
                          Text(
                            formatStatisticsAverageTtft(
                              context,
                              effort.averageTtftMillis,
                              effort.ttftSampleCount,
                            ),
                          ),
                        ),
                        DataCell(
                          Text(
                            formatStatisticsMillis(
                              effort.averageResponseMillis,
                            ),
                          ),
                        ),
                      ],
                    ),
                ],
              ],
            ),
          ),
      ],
    );
  }
}

class _CompactSummaryCard extends StatelessWidget {
  const _CompactSummaryCard({
    required this.summary,
    required this.onOpenHistoryForModel,
  });

  final StatisticsSummary summary;
  final ValueChanged<String>? onOpenHistoryForModel;

  @override
  Widget build(BuildContext context) => SettingsResourceRow(
    key: StudioDriverKeys.statisticsSummaryRow(
      summary.accountId,
      summary.modelId,
    ),
    title: statisticsIdentityLabel(context, summary.modelId),
    subtitle:
        '${statisticsIdentityLabel(context, summary.accountDisplayName)} · ${statisticsIdentityLabel(context, summary.accountId)}',
    children: [
      Wrap(
        spacing: 16,
        runSpacing: 8,
        children: [
          SettingsMetric(
            context.l10n.statisticsReasoningEffort,
            context.l10n.statisticsGroupTotal,
          ),
          SettingsMetric(
            context.l10n.statisticsSpeed,
            context.tokenThroughputLabel(summary.tokensPerSecond),
          ),
          SettingsMetric(
            context.l10n.statisticsSamples,
            '${summary.sampleCount}',
          ),
          SettingsMetric(
            context.l10n.statisticsOutputTokens,
            formatTokenCount(summary.completionTokens),
          ),
          SettingsMetric(
            context.l10n.statisticsAverageTtft,
            formatStatisticsAverageTtft(
              context,
              summary.averageTtftMillis,
              summary.ttftSampleCount,
            ),
          ),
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
            label: Text(context.l10n.settingsStatisticsHistoryTitle),
          ),
        ),
      if (summary.effortBreakdowns.isNotEmpty) ...[
        const SizedBox(height: 10),
        Text(
          context.l10n.statisticsEffortBreakdownTitle,
          style: context.text.labelSmall?.copyWith(
            color: context.colors.onSurfaceVariant,
          ),
        ),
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
              '${formatStatisticsReasoningEffort(context, effort.effort)} · '
              '${formatStatisticsRequestedServiceTier(context, effort.requestedServiceTier)} · '
              '${context.tokenThroughputLabel(effort.tokensPerSecond)} · '
              '${context.l10n.statisticsSamples} ${effort.sampleCount}',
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
    required this.onOpenHistoryForModel,
    super.key,
  });

  final StatisticsSummary summary;
  final ValueChanged<String>? onOpenHistoryForModel;

  @override
  Widget build(BuildContext context) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      crossAxisAlignment: CrossAxisAlignment.center,
      children: [
        Flexible(
          fit: FlexFit.loose,
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                statisticsIdentityLabel(context, summary.modelId),
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
              ),
              Text(
                '${statisticsIdentityLabel(context, summary.accountDisplayName)} · ${statisticsIdentityLabel(context, summary.accountId)}',
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: Theme.of(context).textTheme.labelSmall
                    ?.copyWith(color: context.colors.onSurfaceVariant),
              ),
            ],
          ),
        ),
        if (onOpenHistoryForModel != null)
          IconButton(
            key: ValueKey('statistics-summary-history:${summary.filterKey}'),
            tooltip: context.l10n.settingsStatisticsHistoryTitle,
            onPressed: () => onOpenHistoryForModel!(summary.filterKey),
            icon: const Icon(Icons.history),
            visualDensity: VisualDensity.compact,
            constraints: const BoxConstraints(minWidth: 40, minHeight: 40),
            padding: EdgeInsets.zero,
          ),
      ],
    );
  }
}
