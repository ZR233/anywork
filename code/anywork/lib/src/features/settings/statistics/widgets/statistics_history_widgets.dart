import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/models.dart' show formatTokenCount;
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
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
            // Caller-owned canonical selection, not a draft edit: the field
            // follows [value] via initialSelection without a value-driven
            // key, so choosing a filter never remounts the field's state
            // (an explicit null — "all models" — stays a legitimate value;
            // 初始空选择以提示文案呈现“全部模型”）。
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
                  ),
                  labelWidget: Text(
                    formatStatisticsPerformanceIdentity(
                      context,
                      option.accountDisplayName,
                      option.accountId,
                      option.modelId,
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
            effortFilter,
            serviceTierFilter,
            if (onObservationFiltersChanged case final change?) ...[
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
              _historyFilter(
                filterWidth,
                context.l10n.statisticsAllAccounts,
                observationFilters.account,
                options.accounts.keys,
                (id) => options.accounts[id]!.isEmpty
                    ? id
                    : '${options.accounts[id]} · $id',
                (account) => change((
                  source: observationFilters.source,
                  evidence: observationFilters.evidence,
                  account: account,
                  agent: observationFilters.agent,
                )),
              ),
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
  ValueChanged<T?> onSelected,
) => SizedBox(
  width: width,
  child: DropdownMenu<T?>(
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

class StatisticsWideHistoryHeader extends StatelessWidget {
  const StatisticsWideHistoryHeader({super.key});

  @override
  Widget build(BuildContext context) {
    return _WideCells(
      emphasized: true,
      children: [
        Text(context.l10n.statisticsCompletedAt),
        Text(context.l10n.statisticsHistoryModelHeader),
        Text(context.l10n.statisticsSource),
        Text(context.l10n.statisticsEvidence),
        Text(context.l10n.statisticsUnit),
        Text(context.l10n.statisticsReasoningEffort),
        Text(context.l10n.statisticsRequestedServiceTier),
        Text(context.l10n.statisticsOutputTokens),
        Tooltip(
          message: context.l10n.usageFirstOutputNote,
          child: const Text('TTFT'),
        ),
        Text(context.l10n.statisticsDecode),
        Text(context.l10n.statisticsTotalResponse),
        Tooltip(
          message: context.l10n.settingsStatisticsThroughputNote,
          child: Text(context.l10n.statisticsSpeed),
        ),
      ],
    );
  }
}

String _sampleSpeed(BuildContext context, StatisticsSample sample) {
  return formatStatisticsSampleSpeed(
    context,
    sample.tokensPerSecond,
    evidence: sample.evidence,
  );
}

String _sampleTokens(StatisticsSample sample) {
  final value = formatTokenCount(sample.completionTokens);
  return sample.evidence == StatisticsEvidence.estimated ? '≈ $value' : value;
}

class StatisticsWideHistoryRow extends StatelessWidget {
  const StatisticsWideHistoryRow({required this.sample, super.key});

  final StatisticsSample sample;

  @override
  Widget build(BuildContext context) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        _WideCells(
          children: [
            Text(formatStatisticsCompletedAt(context, sample.completedAt)),
            _ModelIdentity(sample: sample),
            Text(formatStatisticsSource(context, sample.source)),
            Text(formatStatisticsEvidence(context, sample.evidence)),
            Text(
              formatStatisticsUnit(
                context,
                sample.unit,
                callCount: sample.callCount,
              ),
            ),
            Text(formatStatisticsReasoningEffort(context, sample.effort)),
            Text(
              formatStatisticsRequestedServiceTier(
                context,
                sample.requestedServiceTier,
              ),
            ),
            Text(
              sample.completionTokens == null
                  ? context.l10n.usageUnknown
                  : _sampleTokens(sample),
            ),
            Text(formatStatisticsSampleMillis(context, sample.ttftMillis)),
            Text(formatStatisticsSampleMillis(context, sample.decodeMillis)),
            Text(
              formatStatisticsSampleMillis(context, sample.totalResponseMillis),
            ),
            Text(_sampleSpeed(context, sample)),
          ],
        ),
        if (sample.usage case final usage?)
          _UsageCounterDetails(usage: usage, compact: false),
      ],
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
    return Padding(
      padding: EdgeInsets.only(left: compact ? 0 : 16, top: 8, bottom: 8),
      child: Wrap(
        spacing: 16,
        runSpacing: 8,
        children: [
          for (final (label, value) in values)
            SettingsMetric(
              label,
              value == null ? l10n.usageUnknown : formatTokenCount(value),
            ),
        ],
      ),
    );
  }
}

class _WideCells extends StatelessWidget {
  const _WideCells({required this.children, this.emphasized = false});

  // Shared by the header and rows: give the time, model name and TPS label
  // more room; the measurement columns from the output tokens on end-align.
  static const _columnFlex = [5, 4, 3, 2, 5, 2, 3, 2, 2, 3, 3, 4];
  static const _firstMeasurementColumn = 7;

  final List<Widget> children;
  final bool emphasized;

  @override
  Widget build(BuildContext context) {
    return DecoratedBox(
      decoration: BoxDecoration(
        color: emphasized
            ? context.colors.surfaceContainer
            : Colors.transparent,
        border: Border(
          bottom: BorderSide(color: context.colors.outlineVariant),
        ),
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
        child: Row(
          children: [
            for (var index = 0; index < children.length; index++)
              Expanded(
                flex: _columnFlex[index],
                child: DefaultTextStyle(
                  style: emphasized
                      ? Theme.of(context).textTheme.labelMedium!
                            .copyWith(fontWeight: FontWeight.w600)
                      : Theme.of(context).textTheme.bodySmall!,
                  softWrap: true,
                  textAlign: index >= _firstMeasurementColumn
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
  const StatisticsCompactHistoryCard({required this.sample, super.key});

  final StatisticsSample sample;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 18),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: [
          _ModelIdentity(sample: sample),
          const SizedBox(height: 4),
          Text(
            formatStatisticsCompletedAt(context, sample.completedAt),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: context.text.bodySmall?.copyWith(
              color: context.colors.onSurfaceVariant,
            ),
          ),
          const SizedBox(height: 12),
          Wrap(
            spacing: 16,
            runSpacing: 8,
            children: [
              SettingsMetric(
                context.l10n.statisticsReasoningEffort,
                formatStatisticsReasoningEffort(context, sample.effort),
              ),
              SettingsMetric(
                context.l10n.statisticsSource,
                formatStatisticsSource(context, sample.source),
              ),
              SettingsMetric(
                context.l10n.statisticsEvidence,
                formatStatisticsEvidence(context, sample.evidence),
              ),
              SettingsMetric(
                context.l10n.statisticsUnit,
                formatStatisticsUnit(
                  context,
                  sample.unit,
                  callCount: sample.callCount,
                ),
              ),
              SettingsMetric(
                context.l10n.statisticsRequestedServiceTier,
                formatStatisticsRequestedServiceTier(
                  context,
                  sample.requestedServiceTier,
                ),
              ),
              SettingsMetric(
                context.l10n.statisticsSpeed,
                _sampleSpeed(context, sample),
              ),
              SettingsMetric(
                context.l10n.statisticsOutputTokens,
                sample.completionTokens == null
                    ? context.l10n.usageUnknown
                    : _sampleTokens(sample),
              ),
              if (sample.usage case final usage?)
                _UsageCounterDetails(usage: usage, compact: true),
              SettingsMetric(
                'TTFT',
                formatStatisticsSampleMillis(context, sample.ttftMillis),
              ),
              SettingsMetric(
                context.l10n.statisticsDecode,
                formatStatisticsSampleMillis(context, sample.decodeMillis),
              ),
              SettingsMetric(
                context.l10n.statisticsTotalResponse,
                formatStatisticsSampleMillis(
                  context,
                  sample.totalResponseMillis,
                ),
              ),
            ],
          ),
          const Divider(height: 24),
        ],
      ),
    );
  }
}

/// 空串与缺失同样表示「未采集」；历史行既不展示也不比较空身份。
String? _knownIdentity(String? value) =>
    value == null || value.isEmpty ? null : value;

/// 历史行模型身份：第一行为请求（配置）模型，缺失时回退发送模型或历史模型；
/// 仅在配置与发送模型都存在且不同时展示映射行；响应模型与当前展示身份不同时
/// 展示橙色上游响应行并跟随不匹配徽标——发送模型缺失时以配置模型为比较基准，
/// 因此「未报告发送模型、但响应模型与配置模型不同」同样可见；未报告/未采集仅保留
/// 中性文字提示。样本来源与证据由同一行的独立列呈现，这里不再重复。
class _ModelIdentity extends StatelessWidget {
  const _ModelIdentity({required this.sample});

  final StatisticsSample sample;

  @override
  Widget build(BuildContext context) {
    // 空串与缺失同样表示「未采集」：行内不展示空身份，也不参与差异比较。
    final configured = _knownIdentity(sample.modelId);
    final sent = _knownIdentity(sample.sentModel);
    final reported = _knownIdentity(sample.reportedModel);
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
      StatisticsModelMatchState.legacyUnknown when reported == null =>
        context.l10n.statisticsModelLegacyUnknown,
      _ => null,
    };
    final detailStyle = context.text.labelSmall?.copyWith(
      color: context.colors.onSurfaceVariant,
    );
    final warning = Theme.of(context)
        .extension<StudioSemanticColors>()!
        .warning;
    final description = describeStatisticsModelIdentity(context, sample);
    return Tooltip(
      message: description,
      child: Semantics(
        container: true,
        label: description,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(
              statisticsIdentityLabel(
                context,
                configured ?? sample.displayModel,
              ),
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: context.text.bodySmall?.copyWith(
                fontWeight: FontWeight.w600,
              ),
            ),
            if (hasMapping)
              Padding(
                padding: const EdgeInsets.only(left: 12, top: 2),
                child: Text(
                  '↳ ${statisticsIdentityLabel(context, sent)}',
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
                      '↳ ${context.l10n.statisticsUpstreamReportedModel}: '
                      '${statisticsIdentityLabel(context, reported)}',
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
            if (neutralStatus != null && sample.displayModel.isNotEmpty)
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
        ),
      ),
    );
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
