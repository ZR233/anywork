import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/models.dart' show formatTokenCount;
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../../../shared/account_display_label.dart';
import '../../settings_common.dart';
import '../state/statistics_filter_options.dart';
import '../state/statistics_view_state.dart';
import 'statistics_formatters.dart';

class StatisticsHistoryHeader extends StatelessWidget {
  const StatisticsHistoryHeader({
    required this.options,
    required this.value,
    required this.onChanged,
    required this.effortValue,
    required this.onEffortChanged,
    this.serviceTierValue,
    this.onServiceTierChanged,
    this.observationFilters = emptyObservationFilters,
    this.onObservationFiltersChanged,
    required this.mismatchesOnly,
    required this.onMismatchesOnlyChanged,
    this.accountNames = const {},
    super.key,
  });

  final StatisticsFilterOptions options;
  final String? value;
  final ValueChanged<String?> onChanged;
  final String? effortValue;
  final ValueChanged<String?> onEffortChanged;
  final String? serviceTierValue;
  final ValueChanged<String?>? onServiceTierChanged;
  final StatisticsObservationFilters observationFilters;
  final ValueChanged<StatisticsObservationFilters>? onObservationFiltersChanged;
  final bool mismatchesOnly;
  final ValueChanged<bool> onMismatchesOnlyChanged;
  final Map<String, String> accountNames;

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(
      builder: (context, constraints) {
        final textScale = MediaQuery.textScalerOf(context).scale(14) / 14;
        final narrow = constraints.maxWidth < 620 * textScale;
        final modelWidth = narrow ? constraints.maxWidth : 240.0;
        final filterWidth = narrow
            ? constraints.maxWidth >= 372 * textScale
                  ? (constraints.maxWidth - 12) / 2
                  : constraints.maxWidth
            : 180.0 * textScale;
        final filter = SizedBox(
          key: StudioDriverKeys.statisticsFilter,
          width: modelWidth,
          child: DropdownMenu<String?>(
            // DropdownMenu retains text for an unchanged ID. Rebind its
            // labels on directory updates, not when the selection changes.
            key: ObjectKey(accountNames),
            initialSelection: value,
            hintText: context.l10n.settingsStatisticsAllModels,
            expandedInsets: EdgeInsets.zero,
            dropdownMenuEntries: [
              DropdownMenuEntry<String?>(
                value: null,
                label: context.l10n.settingsStatisticsAllModels,
                labelWidget: Text(context.l10n.settingsStatisticsAllModels),
              ),
              for (final option in options.models)
                DropdownMenuEntry<String?>(
                  value: option.key,
                  label: formatStatisticsPerformanceIdentity(
                    context,
                    option.accountDisplayName,
                    option.accountId,
                    option.modelId,
                    currentAccountName: accountNames[option.accountId],
                  ),
                  labelWidget: Text(
                    formatStatisticsPerformanceIdentity(
                      context,
                      option.accountDisplayName,
                      option.accountId,
                      option.modelId,
                      currentAccountName: accountNames[option.accountId],
                    ),
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
            ],
            onSelected: onChanged,
          ),
        );
        final effortFilter = SizedBox(
          key: StudioDriverKeys.statisticsEffortFilter,
          width: filterWidth,
          child: DropdownMenu<String?>(
            // 强度筛选是顶层模型身份的组内细分，独立于模型筛选。
            initialSelection: effortValue,
            hintText: context.l10n.statisticsAllEfforts,
            expandedInsets: EdgeInsets.zero,
            dropdownMenuEntries: [
              DropdownMenuEntry<String?>(
                value: null,
                label: context.l10n.statisticsAllEfforts,
                labelWidget: Text(context.l10n.statisticsAllEfforts),
              ),
              for (final option in options.efforts)
                DropdownMenuEntry<String?>(
                  value: option.key,
                  label: formatStatisticsReasoningEffort(
                    context,
                    option.effort,
                  ),
                  labelWidget: Text(
                    formatStatisticsReasoningEffort(context, option.effort),
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
            ],
            onSelected: onEffortChanged,
          ),
        );
        final serviceTierFilter = SizedBox(
          key: StudioDriverKeys.statisticsServiceTierFilter,
          width: filterWidth,
          child: DropdownMenu<String?>(
            initialSelection: serviceTierValue,
            hintText: context.l10n.statisticsAllServiceTiers,
            expandedInsets: EdgeInsets.zero,
            dropdownMenuEntries: [
              DropdownMenuEntry<String?>(
                value: null,
                label: context.l10n.statisticsAllServiceTiers,
                labelWidget: Text(context.l10n.statisticsAllServiceTiers),
              ),
              for (final option in options.serviceTiers)
                DropdownMenuEntry<String?>(
                  value: option.key,
                  label: formatStatisticsRequestedServiceTier(
                    context,
                    option.requestedServiceTier,
                  ),
                  labelWidget: Text(
                    formatStatisticsRequestedServiceTier(
                      context,
                      option.requestedServiceTier,
                    ),
                    overflow: TextOverflow.ellipsis,
                  ),
                ),
            ],
            onSelected: onServiceTierChanged,
          ),
        );
        final mismatchFilter = InkWell(
          onTap: () => onMismatchesOnlyChanged(!mismatchesOnly),
          borderRadius: BorderRadius.circular(4),
          child: Padding(
            padding: const EdgeInsets.symmetric(vertical: 4),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Checkbox(
                  key: StudioDriverKeys.statisticsMismatchOnly,
                  value: mismatchesOnly,
                  onChanged: (value) => onMismatchesOnlyChanged(value ?? false),
                  visualDensity: VisualDensity.compact,
                ),
                Flexible(
                  child: Text(context.l10n.settingsStatisticsMismatchesOnly),
                ),
              ],
            ),
          ),
        );
        return Wrap(
          alignment: WrapAlignment.start,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 12,
          runSpacing: 8,
          children: [
            filter,
            if (effortValue != null ||
                options.efforts.any((option) => option.effort != null))
              effortFilter,
            if (serviceTierValue != null ||
                options.serviceTiers.any(
                  (option) => option.requestedServiceTier != null,
                ))
              serviceTierFilter,
            if (onObservationFiltersChanged case final change?) ...[
              if (options.sources.isNotEmpty ||
                  observationFilters.source != null)
                _historyFilter(
                  filterWidth,
                  context.l10n.statisticsAllSources,
                  observationFilters.source,
                  options.sources,
                  (source) => formatStatisticsSource(context, source),
                  (source) => change((
                    source: source,
                    evidence: observationFilters.evidence,
                    account: observationFilters.account,
                    agent: observationFilters.agent,
                  )),
                ),
              if (options.evidence.isNotEmpty ||
                  observationFilters.evidence != null)
                _historyFilter(
                  filterWidth,
                  context.l10n.statisticsAllEvidence,
                  observationFilters.evidence,
                  options.evidence,
                  (evidence) => formatStatisticsEvidence(context, evidence),
                  (evidence) => change((
                    source: observationFilters.source,
                    evidence: evidence,
                    account: observationFilters.account,
                    agent: observationFilters.agent,
                  )),
                ),
              if (options.accounts.isNotEmpty ||
                  observationFilters.account != null)
                _historyFilter(
                  filterWidth,
                  context.l10n.statisticsAllAccounts,
                  observationFilters.account,
                  options.accounts.keys,
                  (id) =>
                      accountDisplayLabel(
                        accountId: id,
                        currentName: accountNames[id],
                        historicalName: options.accounts[id],
                      ) ??
                      context.l10n.accountUnavailable,
                  (account) => change((
                    source: observationFilters.source,
                    evidence: observationFilters.evidence,
                    account: account,
                    agent: observationFilters.agent,
                  )),
                  fieldKey: ObjectKey(accountNames),
                ),
              if (options.agents.isNotEmpty || observationFilters.agent != null)
                _historyFilter(
                  filterWidth,
                  context.l10n.statisticsAllAgents,
                  observationFilters.agent,
                  options.agents,
                  (agent) => '${agent.agentId} · ${agent.sessionId}',
                  (agent) => change((
                    source: observationFilters.source,
                    evidence: observationFilters.evidence,
                    account: observationFilters.account,
                    agent: agent,
                  )),
                ),
            ],
            mismatchFilter,
          ],
        );
      },
    );
  }
}

Widget _historyFilter<T>(
  double width,
  String allLabel,
  T? selected,
  Iterable<T> options,
  String Function(T) label,
  ValueChanged<T?> onSelected, {
  Key? fieldKey,
}) => SizedBox(
  width: width,
  child: DropdownMenu<T?>(
    key: fieldKey,
    initialSelection: selected,
    hintText: allLabel,
    expandedInsets: EdgeInsets.zero,
    dropdownMenuEntries: [
      DropdownMenuEntry(value: null, label: allLabel),
      for (final option in options)
        DropdownMenuEntry(value: option, label: label(option)),
    ],
    onSelected: onSelected,
  ),
);

/// One page shares its column layout, including widths and numeric alignment.
/// Structural equality lets unchanged rows survive publications.
typedef StatisticsHistoryColumns = ({
  bool unit,
  bool effort,
  bool tier,
  bool output,
  bool ttft,
  bool decode,
  bool response,
  bool speed,
});

StatisticsHistoryColumns statisticsHistoryColumns(
  List<StatisticsSample> page,
) => (
  unit: page.any((sample) => sample.unit != null),
  effort: page.any((sample) => sample.effort != null),
  tier: page.any((sample) => sample.requestedServiceTier != null),
  output: page.any((sample) => sample.completionTokens != null),
  ttft: page.any((sample) => sample.ttftMillis != null),
  decode: page.any((sample) => sample.decodeMillis != null),
  response: page.any((sample) => sample.totalResponseMillis != null),
  speed: page.any((sample) => sample.tokensPerSecond != null),
);

class StatisticsWideHistoryHeader extends StatelessWidget {
  const StatisticsWideHistoryHeader({required this.columns, super.key});

  final StatisticsHistoryColumns columns;

  @override
  Widget build(BuildContext context) => _WideCells(
    emphasized: true,
    columns: columns,
    children: [
      Text(context.l10n.statisticsCompletedAt),
      Text(context.l10n.statisticsHistoryModelHeader),
      Text(context.l10n.statisticsSource),
      Text(context.l10n.statisticsEvidence),
      if (columns.unit) Text(context.l10n.statisticsUnit),
      if (columns.effort) Text(context.l10n.statisticsReasoningEffort),
      if (columns.tier) Text(context.l10n.statisticsRequestedServiceTier),
      if (columns.output) Text(context.l10n.statisticsOutputTokens),
      if (columns.ttft)
        Tooltip(
          message: context.l10n.usageFirstOutputNote,
          child: const Text('TTFT'),
        ),
      if (columns.decode) Text(context.l10n.statisticsDecode),
      if (columns.response) Text(context.l10n.statisticsTotalResponse),
      if (columns.speed)
        Tooltip(
          message: context.l10n.settingsStatisticsThroughputNote,
          child: Text(context.l10n.statisticsSpeed),
        ),
    ],
  );
}

class StatisticsWideHistoryRow extends StatelessWidget {
  const StatisticsWideHistoryRow({
    required this.sample,
    this.columns,
    this.currentAccountName,
    super.key,
  });

  final StatisticsSample sample;
  final String? currentAccountName;
  final StatisticsHistoryColumns? columns;

  @override
  Widget build(BuildContext context) {
    final visible = columns ?? statisticsHistoryColumns([sample]);
    return DecoratedBox(
      decoration: BoxDecoration(
        color: statisticsGroupSurface(context.colors),
        border: Border(
          bottom: BorderSide(
            color: context.colors.outlineVariant.withValues(alpha: 0.45),
            width: 0.7,
          ),
        ),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _WideCells(
            columns: visible,
            showBorder: false,
            children: [
              Text(
                formatStatisticsCompletedAt(context, sample.completedAt),
                style: const TextStyle(fontFeatures: _historyTabularFigures),
              ),
              _ModelIdentity(
                sample: sample,
                currentAccountName: currentAccountName,
              ),
              Text(formatStatisticsSource(context, sample.source)),
              Text(formatStatisticsEvidence(context, sample.evidence)),
              if (visible.unit)
                Text(
                  formatStatisticsUnit(
                    context,
                    sample.unit,
                    callCount: sample.callCount,
                  ),
                ),
              if (visible.effort)
                Text(formatStatisticsReasoningEffort(context, sample.effort)),
              if (visible.tier)
                Text(
                  formatStatisticsRequestedServiceTier(
                    context,
                    sample.requestedServiceTier,
                  ),
                ),
              if (visible.output)
                Text(
                  sample.completionTokens == null ? '' : _sampleTokens(sample),
                  style: const TextStyle(fontFeatures: _historyTabularFigures),
                ),
              if (visible.ttft)
                Text(
                  formatStatisticsSampleMillis(context, sample.ttftMillis),
                  style: const TextStyle(fontFeatures: _historyTabularFigures),
                ),
              if (visible.decode)
                Text(
                  formatStatisticsSampleMillis(context, sample.decodeMillis),
                  style: const TextStyle(fontFeatures: _historyTabularFigures),
                ),
              if (visible.response)
                Text(
                  formatStatisticsSampleMillis(
                    context,
                    sample.totalResponseMillis,
                  ),
                  style: TextStyle(
                    color: context.colors.onSurface,
                    fontWeight: FontWeight.w600,
                    fontFeatures: _historyTabularFigures,
                  ),
                ),
              if (visible.speed)
                Text(
                  formatStatisticsSampleSpeed(
                    context,
                    sample.tokensPerSecond,
                    evidence: sample.evidence,
                  ),
                  style: TextStyle(
                    color: context.colors.onSurface,
                    fontWeight: FontWeight.w600,
                    fontFeatures: _historyTabularFigures,
                  ),
                ),
            ],
          ),
          if (sample.usage case final usage?)
            _UsageCounterDetails(usage: usage, compact: false),
        ],
      ),
    );
  }
}

/// Detailed provider counters remain distinct from the existing output column:
/// outputTokens is intentionally omitted here, and totalTokens is never derived.
class _UsageCounterDetails extends StatelessWidget {
  const _UsageCounterDetails({required this.usage, required this.compact});

  final UsageCounters usage;
  final bool compact;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final values = <(String, int?)>[
      (l10n.statisticsInputTokens, usage.inputTokens),
      (l10n.statisticsCacheReadTokens, usage.cacheReadTokens),
      (l10n.statisticsCacheWriteTokens, usage.cacheWriteTokens),
      (l10n.contextReasoningTokens, usage.reasoningTokens),
      (l10n.statisticsTotalTokens, usage.totalTokens),
    ];
    final visible = [
      for (final (label, value) in values)
        if (value != null)
          SettingsMetric(
            label,
            formatTokenCount(value),
            labelStyle: context.text.labelSmall?.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
            valueStyle: context.text.bodySmall?.copyWith(
              color: context.colors.onSurfaceVariant,
              fontFeatures: _historyTabularFigures,
            ),
          ),
    ];
    if (visible.isEmpty) {
      return const SizedBox.shrink();
    }
    if (compact) {
      return LayoutBuilder(
        builder: (context, constraints) {
          final textScale = MediaQuery.textScalerOf(context).scale(14) / 14;
          final columns = constraints.maxWidth < 220 * textScale
              ? 1
              : constraints.maxWidth < 310 * textScale
              ? 2
              : 3;
          return SettingsMetricGrid(items: visible, columns: columns);
        },
      );
    }
    return Padding(
      padding: const EdgeInsets.only(left: 16, right: 16, top: 2, bottom: 10),
      child: Wrap(spacing: 16, runSpacing: 8, children: visible),
    );
  }
}

class _WideCells extends StatelessWidget {
  const _WideCells({
    required this.columns,
    this.emphasized = false,
    this.showBorder = true,
    required this.children,
  });

  final StatisticsHistoryColumns columns;
  final bool emphasized;
  final bool showBorder;
  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    final labels = [
      5,
      6,
      3,
      3,
      if (columns.unit) 3,
      if (columns.effort) 3,
      if (columns.tier) 4,
    ];
    final flexes = [
      ...labels,
      if (columns.output) 3,
      if (columns.ttft) 3,
      if (columns.decode) 3,
      if (columns.response) 3,
      if (columns.speed) 4,
    ];
    assert(children.length == flexes.length);
    return DecoratedBox(
      decoration: BoxDecoration(
        color: emphasized
            ? statisticsSubtleSurface(context.colors)
            : Colors.transparent,
        border: showBorder
            ? Border(
                bottom: BorderSide(
                  color: context.colors.outlineVariant.withValues(alpha: 0.45),
                  width: 0.7,
                ),
              )
            : null,
      ),
      child: Padding(
        padding: EdgeInsets.symmetric(
          horizontal: 12,
          vertical: emphasized ? 8 : 10,
        ),
        child: Row(
          children: [
            for (var index = 0; index < children.length; index++)
              Expanded(
                flex: flexes[index],
                child: DefaultTextStyle(
                  style: emphasized
                      ? context.text.labelMedium!.copyWith(
                          color: context.colors.onSurfaceVariant,
                          fontWeight: FontWeight.w500,
                        )
                      : context.text.bodySmall!.copyWith(
                          color: context.colors.onSurfaceVariant,
                        ),
                  softWrap: true,
                  textAlign: index >= labels.length
                      ? TextAlign.end
                      : TextAlign.start,
                  child: Padding(
                    padding: const EdgeInsets.symmetric(horizontal: 5),
                    child: children[index],
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}

class StatisticsCompactHistoryCard extends StatelessWidget {
  const StatisticsCompactHistoryCard({
    required this.sample,
    this.currentAccountName,
    super.key,
  });

  final StatisticsSample sample;
  final String? currentAccountName;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: Material(
        color: statisticsGroupSurface(context.colors),
        borderRadius: BorderRadius.circular(12),
        clipBehavior: Clip.antiAlias,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
          child: LayoutBuilder(
            builder: (context, constraints) {
              final textScale = MediaQuery.textScalerOf(context).scale(14) / 14;
              final hasPrimary =
                  sample.tokensPerSecond != null ||
                  sample.totalResponseMillis != null;
              final secondaryItems = _secondaryReadings(context);
              return Column(
                crossAxisAlignment: CrossAxisAlignment.stretch,
                children: [
                  _buildHeader(context, constraints, textScale),
                  if (hasPrimary) ...[
                    const SizedBox(height: 10),
                    _buildPrimaryMetrics(context, constraints, textScale),
                  ],
                  if (secondaryItems.isNotEmpty) ...[
                    const SizedBox(height: 8),
                    SettingsMetricGrid(
                      items: secondaryItems,
                      columns: constraints.maxWidth < 220 * textScale
                          ? 1
                          : constraints.maxWidth < 310 * textScale
                          ? 2
                          : 3,
                    ),
                  ],
                  if (sample.usage case final usage?) ...[
                    const SizedBox(height: 8),
                    _UsageCounterDetails(usage: usage, compact: true),
                  ],
                  const SizedBox(height: 8),
                  _buildMetaFooter(context),
                ],
              );
            },
          ),
        ),
      ),
    );
  }

  Widget _buildHeader(
    BuildContext context,
    BoxConstraints constraints,
    double textScale,
  ) {
    final identity = _ModelIdentity(
      sample: sample,
      currentAccountName: currentAccountName,
      compact: true,
    );
    final timestamp = Text(
      formatStatisticsCompletedAt(context, sample.completedAt),
      textAlign: TextAlign.end,
      style: context.text.bodySmall?.copyWith(
        color: context.colors.onSurfaceVariant,
        fontFeatures: _historyTabularFigures,
      ),
    );
    if (constraints.maxWidth < 280 * textScale) {
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
        children: [identity, timestamp],
      );
    }
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Expanded(child: identity),
        const SizedBox(width: 12),
        ConstrainedBox(
          constraints: BoxConstraints(maxWidth: constraints.maxWidth * 0.42),
          child: timestamp,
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
      fontFeatures: _historyTabularFigures,
    );
    final unitStyle = context.text.labelMedium?.copyWith(
      color: context.colors.onSurfaceVariant,
      fontWeight: FontWeight.w400,
      fontFeatures: _historyTabularFigures,
    );
    final speed = sample.tokensPerSecond == null
        ? null
        : SettingsMetric(
            context.l10n.statisticsSpeed,
            formatStatisticsSampleSpeed(
              context,
              sample.tokensPerSecond,
              evidence: sample.evidence,
            ),
            labelStyle: labelStyle,
            valueWidget: _historyPartsText(
              formatStatisticsThroughputParts(
                context,
                sample.tokensPerSecond,
                estimated: sample.evidence == StatisticsEvidence.estimated,
              ),
              valueStyle,
              unitStyle,
            ),
          );
    final response = sample.totalResponseMillis == null
        ? null
        : SettingsMetric(
            context.l10n.statisticsTotalResponse,
            formatStatisticsSampleMillis(context, sample.totalResponseMillis),
            labelStyle: labelStyle,
            valueWidget: _historyPartsText(
              formatStatisticsMillisParts(
                sample.totalResponseMillis!.toDouble(),
              ),
              valueStyle,
              unitStyle,
            ),
          );
    return SettingsMetricGrid(
      items: [speed, response],
      columns: constraints.maxWidth < 260 * textScale ? 1 : 2,
      spacing: 12,
      runSpacing: 8,
    );
  }

  List<SettingsMetric> _secondaryReadings(BuildContext context) {
    final labelStyle = context.text.labelSmall?.copyWith(
      color: context.colors.onSurfaceVariant,
    );
    final valueStyle = context.text.bodySmall?.copyWith(
      color: context.colors.onSurface,
      fontWeight: FontWeight.w500,
      fontFeatures: _historyTabularFigures,
    );
    final mutedStyle = context.text.bodySmall?.copyWith(
      color: context.colors.onSurfaceVariant,
      fontFeatures: _historyTabularFigures,
    );
    return [
      if (sample.ttftMillis case final ttft?)
        SettingsMetric(
          'TTFT',
          formatStatisticsSampleMillis(context, ttft),
          labelStyle: labelStyle,
          valueStyle: valueStyle,
        ),
      if (sample.decodeMillis case final decode?)
        SettingsMetric(
          context.l10n.statisticsDecode,
          formatStatisticsSampleMillis(context, decode),
          labelStyle: labelStyle,
          valueStyle: mutedStyle,
        ),
      if (sample.completionTokens != null)
        SettingsMetric(
          context.l10n.statisticsOutputTokens,
          _sampleTokens(sample),
          labelStyle: labelStyle,
          valueStyle: mutedStyle,
        ),
    ];
  }

  Widget _buildMetaFooter(BuildContext context) {
    final style = context.text.bodySmall?.copyWith(
      color: context.colors.onSurfaceVariant,
    );
    final originItems = [
      formatStatisticsSource(context, sample.source),
      formatStatisticsEvidence(context, sample.evidence),
      if (sample.unit != null)
        formatStatisticsUnit(context, sample.unit, callCount: sample.callCount),
    ].where((item) => item.isNotEmpty).toList();
    final profileItems = [
      if (sample.effort != null)
        formatStatisticsReasoningEffort(context, sample.effort),
      if (sample.requestedServiceTier != null)
        formatStatisticsRequestedServiceTier(
          context,
          sample.requestedServiceTier,
        ),
    ].where((item) => item.isNotEmpty).toList();
    return DecoratedBox(
      decoration: BoxDecoration(
        color: statisticsSubtleSurface(context.colors),
        borderRadius: BorderRadius.circular(8),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          spacing: 2,
          children: [
            _buildMetaLine(originItems, style),
            if (profileItems.isNotEmpty) _buildMetaLine(profileItems, style),
          ],
        ),
      ),
    );
  }

  Widget _buildMetaLine(List<String> items, TextStyle? style) => Wrap(
    spacing: 4,
    runSpacing: 2,
    crossAxisAlignment: WrapCrossAlignment.center,
    children: [
      for (var i = 0; i < items.length; i++) ...[
        if (i > 0) Text('·', style: style),
        Text(items[i], style: style),
      ],
    ],
  );
}

/// 历史行模型身份：第一行为请求（配置）模型，缺失时回退发送模型或历史模型；
/// 仅在配置与发送模型都存在且不同时展示映射行；响应模型与当前展示身份不同时
/// 展示橙色上游响应行并跟随不匹配徽标——发送模型缺失时以配置模型为比较基准，
/// 因此「未报告发送模型、但响应模型与配置模型不同」同样可见；仅保留真实的不匹配与
/// 上游未报告状态，legacyUnknown 不额外伪装成已采集状态。
class _ModelIdentity extends StatelessWidget {
  const _ModelIdentity({
    required this.sample,
    this.currentAccountName,
    this.compact = false,
  });

  final StatisticsSample sample;
  final String? currentAccountName;
  final bool compact;

  @override
  Widget build(BuildContext context) {
    // 空串与缺失同样表示「未采集」：行内不展示空身份，也不参与差异比较。
    final configured = _knownIdentity(sample.modelId);
    final sent = _knownIdentity(sample.sentModel);
    final reported = _knownIdentity(sample.reportedModel);
    final displayModel =
        configured ?? sent ?? _knownIdentity(sample.displayModel) ?? reported;
    final hasMapping = configured != null && sent != null && configured != sent;
    // 上游响应模型与当前展示身份比较：优先发送模型，缺失时退回配置模型。
    final compared = sent ?? configured;
    final responseDiffers =
        reported != null && compared != null && reported != compared;
    final mismatched =
        sample.modelMatchState == StatisticsModelMatchState.mismatched;
    final neutralStatus = switch (sample.modelMatchState) {
      StatisticsModelMatchState.unreported =>
        context.l10n.statisticsModelUnreported,
      _ => null,
    };
    final detailStyle = context.text.labelSmall?.copyWith(
      color: context.colors.onSurfaceVariant,
    );
    final warning = Theme.of(context)
        .extension<StudioSemanticColors>()!
        .warning;
    final description = describeStatisticsModelIdentity(
      context,
      sample,
      currentAccountName: currentAccountName,
    );
    final identity = Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        if (displayModel case final model?)
          Text(
            model,
            maxLines: 2,
            overflow: TextOverflow.ellipsis,
            style: (compact ? context.text.titleSmall : context.text.bodySmall)
                ?.copyWith(
                  color: context.colors.onSurface,
                  fontWeight: FontWeight.w600,
                ),
          ),
        if (accountDisplayLabel(
              accountId: sample.accountId,
              currentName: currentAccountName,
              historicalName: sample.accountDisplayName,
            )
            case final account?)
          Padding(
            padding: const EdgeInsets.only(top: 1),
            child: Text(
              account,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: context.text.labelSmall?.copyWith(
                color: context.colors.onSurfaceVariant,
              ),
            ),
          ),
        if (hasMapping)
          Padding(
            padding: const EdgeInsets.only(left: 12, top: 2),
            child: Text(
              '↳ $sent',
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: detailStyle,
            ),
          ),
        if (responseDiffers)
          Padding(
            padding: EdgeInsets.only(left: hasMapping ? 24 : 12, top: 2),
            child: Wrap(
              spacing: 6,
              runSpacing: 2,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                Text(
                  '↳ ${context.l10n.statisticsUpstreamReportedModel}: $reported',
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: detailStyle?.copyWith(color: warning),
                ),
                if (mismatched)
                  _ModelMismatchBadge(
                    label: context.l10n.statisticsModelMismatchBadge,
                  ),
              ],
            ),
          ),
        if (mismatched && !responseDiffers)
          Padding(
            padding: const EdgeInsets.only(left: 12, top: 2),
            child: _ModelMismatchBadge(
              label: context.l10n.statisticsModelMismatchBadge,
            ),
          ),
        if (neutralStatus != null)
          Padding(
            padding: const EdgeInsets.only(left: 12, top: 2),
            child: Text(
              neutralStatus,
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: detailStyle,
            ),
          ),
      ],
    );
    final child = description.isEmpty
        ? identity
        : Semantics(container: true, label: description, child: identity);
    return description.isEmpty
        ? child
        : Tooltip(message: description, child: child);
  }
}

/// 「模型不匹配」徽标：浅橙底、橙字、橙色细边框的小圆角标签。
class _ModelMismatchBadge extends StatelessWidget {
  const _ModelMismatchBadge({required this.label});

  final String label;

  @override
  Widget build(BuildContext context) {
    final semantic = Theme.of(context).extension<StudioSemanticColors>()!;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: semantic.warningContainer,
        borderRadius: BorderRadius.circular(StudioRadii.xs),
        border: Border.all(color: semantic.warning.withValues(alpha: 0.6)),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
        child: Text(
          label,
          maxLines: 1,
          overflow: TextOverflow.ellipsis,
          style: context.text.labelSmall?.copyWith(
            fontSize: 10,
            color: semantic.warning,
          ),
        ),
      ),
    );
  }
}

class StatisticsEmptyState extends StatelessWidget {
  const StatisticsEmptyState({required this.label, super.key});

  final String label;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 48),
      child: Center(
        child: Text(
          label,
          style: TextStyle(color: context.colors.onSurfaceVariant),
        ),
      ),
    );
  }
}

String _sampleTokens(StatisticsSample sample) {
  final value = formatTokenCount(sample.completionTokens);
  return sample.evidence == StatisticsEvidence.estimated ? '≈ $value' : value;
}

String? _knownIdentity(String? value) =>
    value == null || value.trim().isEmpty ? null : value.trim();

const _historyTabularFigures = [FontFeature.tabularFigures()];

Widget _historyPartsText(
  StatisticsMetricParts parts,
  TextStyle? valueStyle,
  TextStyle? unitStyle,
) {
  if (parts.unit.isEmpty) {
    return Text(parts.value, style: valueStyle);
  }
  return Text.rich(
    TextSpan(
      children: [
        TextSpan(text: parts.value, style: valueStyle),
        TextSpan(text: parts.unit, style: unitStyle),
      ],
    ),
  );
}
