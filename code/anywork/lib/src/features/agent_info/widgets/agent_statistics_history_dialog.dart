import 'package:anywork_client/statistics.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:material_ui/material_ui.dart';

import '../../../app/theme/studio_tokens.dart';
import '../../../l10n/studio_l10n.dart';
import '../../../presentation/providers/agent_statistics_providers.dart';
import '../../../presentation/providers/account_domains.dart';
import '../../../shared/account_display_label.dart';
import '../../../shared/billing/cost_overview.dart';
import '../../../shared/statistics_coverage_labels.dart';

/// Opens a paged, read-only diagnostics dialog backed by
/// [AgentStatisticsRepository.queryHistory]. Never exposes raw API payloads.
Future<void> showAgentStatisticsHistoryDialog(
  BuildContext context, {
  required AgentKey agent,
  List<AdmissionGapSummary> admissionGaps = const [],
  bool initialMissingOnly = false,
  UsageField? initialField,
}) => showDialog<void>(
  context: context,
  builder: (_) => AgentStatisticsHistoryDialog(
    agent: agent,
    admissionGaps: admissionGaps,
    initialMissingOnly: initialMissingOnly,
    initialField: initialField,
  ),
);

/// Paged diagnostics dialog listing calls with field-level issues/metadata.
class AgentStatisticsHistoryDialog extends ConsumerStatefulWidget {
  const AgentStatisticsHistoryDialog({
    super.key,
    required this.agent,
    this.admissionGaps = const [],
    this.initialMissingOnly = false,
    this.initialField,
    this.pageSize = 20,
  });

  final AgentKey agent;
  final List<AdmissionGapSummary> admissionGaps;
  final bool initialMissingOnly;
  final UsageField? initialField;
  final int pageSize;

  @override
  ConsumerState<AgentStatisticsHistoryDialog> createState() =>
      _AgentStatisticsHistoryDialogState();
}

class _AgentStatisticsHistoryDialogState
    extends ConsumerState<AgentStatisticsHistoryDialog> {
  late bool _missingOnly = widget.initialMissingOnly;
  late UsageField? _field = widget.initialField;
  final List<AgentStatisticsRecord> _items = [];
  HistoryCursor? _nextCursor;
  bool _loading = false;
  bool _notFound = false;
  Object? _error;
  int _generation = 0;

  @override
  void initState() {
    super.initState();
    _load(reset: true);
  }

  Future<void> _load({required bool reset}) async {
    if (_loading && !reset) return;
    final generation = ++_generation;
    final cursor = reset ? null : _nextCursor;
    setState(() {
      if (reset) {
        _items.clear();
        _nextCursor = null;
        _notFound = false;
      }
      _loading = true;
      _error = null;
    });
    try {
      final result = await ref
          .read(agentStatisticsRepositoryProvider)
          .queryHistory(
            widget.agent,
            HistoryQuery(
              cursor: cursor,
              limit: widget.pageSize,
              missingOnly: _missingOnly,
              field: _field,
            ),
          );
      if (!mounted || generation != _generation) return;
      setState(() {
        _loading = false;
        switch (result) {
          case AgentStatisticsFound<AgentStatisticsPage>(:final value):
            _items.addAll(value.items);
            _nextCursor = value.nextCursor;
          case AgentStatisticsNotFound<AgentStatisticsPage>():
            _notFound = true;
            _nextCursor = null;
        }
      });
    } on Object catch (error) {
      if (!mounted || generation != _generation) return;
      setState(() {
        _loading = false;
        _error = error;
      });
    }
  }

  void _setFilter({
    bool? missingOnly,
    UsageField? field,
    bool clearField = false,
  }) {
    final nextMissing = missingOnly ?? _missingOnly;
    final nextField = clearField ? null : (field ?? _field);
    if (nextMissing == _missingOnly && nextField == _field) return;
    _missingOnly = nextMissing;
    _field = nextField;
    _load(reset: true);
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final colors = context.colors;
    final text = context.text;
    return AlertDialog(
      title: Text(l10n.statsHistoryDiagnostics),
      content: SizedBox(
        width: 640,
        height: 460,
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            Wrap(
              spacing: 8,
              runSpacing: 8,
              crossAxisAlignment: WrapCrossAlignment.center,
              children: [
                FilterChip(
                  label: Text(l10n.statsHistoryMissingOnly),
                  selected: _missingOnly,
                  onSelected: (selected) => _setFilter(missingOnly: selected),
                ),
                DropdownButton<UsageField?>(
                  value: _field,
                  onChanged: (value) =>
                      _setFilter(field: value, clearField: value == null),
                  items: [
                    DropdownMenuItem<UsageField?>(
                      value: null,
                      child: Text(l10n.statsHistoryAllFields),
                    ),
                    for (final field in UsageField.values)
                      DropdownMenuItem<UsageField?>(
                        value: field,
                        child: Text(usageFieldLabel(l10n, field)),
                      ),
                  ],
                ),
              ],
            ),
            if (widget.admissionGaps.isNotEmpty) ...[
              const SizedBox(height: 8),
              Container(
                width: double.infinity,
                padding: const EdgeInsets.all(8),
                decoration: BoxDecoration(
                  color: colors.errorContainer.withValues(alpha: 0.4),
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 4,
                  children: [
                    for (final gap in widget.admissionGaps) ...[
                      Text(
                        admissionGapHeading(l10n, gap),
                        style: text.labelMedium?.copyWith(color: colors.error),
                      ),
                      if (gap.recentRecordIds.isNotEmpty)
                        Text(
                          '${l10n.statsHistoryRecentGapIds}: ${gap.recentRecordIds.join(', ')}',
                          style: text.bodySmall,
                        ),
                    ],
                  ],
                ),
              ),
            ],
            const SizedBox(height: 8),
            Expanded(
              child: _items.isEmpty
                  ? _loading
                        ? const Center(child: CircularProgressIndicator())
                        : _error != null
                        ? Center(
                            child: Column(
                              mainAxisSize: MainAxisSize.min,
                              spacing: 8,
                              children: [
                                Text(l10n.costReadFailed),
                                TextButton(
                                  onPressed: () => _load(reset: true),
                                  child: Text(l10n.timelineImageRetry),
                                ),
                              ],
                            ),
                          )
                        : Center(
                            child: Text(
                              _notFound
                                  ? l10n.costNoRecords
                                  : l10n.statsHistoryEmpty,
                              style: text.bodySmall,
                            ),
                          )
                  : ListView.separated(
                      itemCount: _items.length + (_nextCursor != null ? 1 : 0),
                      separatorBuilder: (_, _) => const Divider(height: 1),
                      itemBuilder: (context, index) {
                        if (index == _items.length) {
                          return Padding(
                            padding: const EdgeInsets.symmetric(vertical: 8),
                            child: Center(
                              child: _loading
                                  ? const SizedBox(
                                      width: 20,
                                      height: 20,
                                      child: CircularProgressIndicator(
                                        strokeWidth: 2,
                                      ),
                                    )
                                  : TextButton(
                                      onPressed: () => _load(reset: false),
                                      child: Text(l10n.statsHistoryLoadMore),
                                    ),
                            ),
                          );
                        }
                        return _HistoryDiagnosticRow(record: _items[index]);
                      },
                    ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: Text(MaterialLocalizations.of(context).closeButtonLabel),
        ),
      ],
    );
  }
}

class _HistoryDiagnosticRow extends ConsumerWidget {
  const _HistoryDiagnosticRow({required this.record});

  final AgentStatisticsRecord record;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final l10n = context.l10n;
    final colors = context.colors;
    final text = context.text;
    final accountNames = ref.watch(accountDisplayNamesProvider);
    final obs = record.observation;
    final completedAt = DateTime.fromMillisecondsSinceEpoch(
      obs.completedAt * 1000,
      isUtc: true,
    ).toLocal().toIso8601String().replaceFirst('T', ' ').split('.').first;
    final accountName = obs.accountId == null
        ? null
        : accountDisplayLabel(
            accountId: obs.accountId!,
            currentName: accountNames[obs.accountId],
          );
    final accountModel = [?accountName, ?obs.configuredModel].join(' / ');
    String optToken(int? value) => value?.toString() ?? '—';
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 8),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        spacing: 4,
        children: [
          Wrap(
            spacing: 8,
            runSpacing: 4,
            children: [
              Text(
                obs.recordId,
                style: text.labelMedium?.copyWith(fontWeight: FontWeight.w600),
              ),
              Text(
                observationOutcomeLabel(l10n, obs.outcome),
                style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
              ),
              if (obs.purpose != null)
                Text(
                  obs.purpose!,
                  style: text.bodySmall?.copyWith(
                    color: colors.onSurfaceVariant,
                  ),
                ),
              Text(
                completedAt,
                style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
              ),
            ],
          ),
          if (accountModel.isNotEmpty)
            Text(
              accountModel,
              style: text.bodySmall?.copyWith(color: colors.onSurfaceVariant),
            ),
          Text(
            '${l10n.statsFieldInput}: ${optToken(obs.usage.inputTokens)} · '
            '${l10n.statsFieldOutput}: ${optToken(obs.usage.outputTokens)} · '
            '${l10n.statsFieldReasoning}: ${optToken(obs.usage.reasoningTokens)} · '
            '${l10n.statsFieldCacheRead}: ${optToken(obs.usage.cacheReadTokens)} · '
            '${l10n.statsFieldCacheWrite}: ${optToken(obs.usage.cacheWriteTokens)} · '
            '${l10n.statsFieldTotal}: ${optToken(obs.usage.totalTokens)}',
            style: text.bodySmall?.copyWith(
              fontFeatures: const [FontFeature.tabularFigures()],
            ),
          ),
          LayoutBuilder(
            builder: (context, constraints) {
              final standard = UsageCostDetails(
                label: l10n.costStandard,
                assessment: obs.costs.standard,
              );
              final actual = UsageCostDetails(
                label: l10n.costActual,
                assessment: obs.costs.actual,
              );
              if (constraints.maxWidth < 480) {
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  spacing: 6,
                  children: [standard, actual],
                );
              }
              return Row(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Expanded(child: standard),
                  const SizedBox(width: 24),
                  Expanded(child: actual),
                ],
              );
            },
          ),
          if (obs.fieldIssues.isNotEmpty)
            Wrap(
              spacing: 6,
              runSpacing: 4,
              children: [
                for (final issue in obs.fieldIssues)
                  Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 6,
                      vertical: 2,
                    ),
                    decoration: BoxDecoration(
                      color: colors.secondaryContainer.withValues(alpha: 0.6),
                      borderRadius: BorderRadius.circular(4),
                    ),
                    child: Text(
                      '${usageFieldLabel(l10n, issue.field)} · ${coverageReasonLabel(l10n, issue.reason)}',
                      style: text.labelSmall,
                    ),
                  ),
              ],
            ),
        ],
      ),
    );
  }
}
