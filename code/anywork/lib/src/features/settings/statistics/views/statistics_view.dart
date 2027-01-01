import 'package:anywork_client/statistics.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../../../../shared/studio_driver_keys.dart';
import '../../settings_common.dart';
import '../state/statistics_view_state.dart';
import '../widgets/statistics_formatters.dart';
import '../widgets/statistics_history_widgets.dart';
import '../widgets/statistics_status_widgets.dart';
import '../widgets/statistics_summary_widgets.dart';

/// Fixed page layout of the statistics page.
///
/// The owner supplies the toolbar, the page window and the body; this widget
/// only places them. It never reads a provider and never derives material.
class StatisticsPageScaffold extends StatelessWidget {
  const StatisticsPageScaffold({
    required this.header,
    required this.toolbar,
    required this.footer,
    required this.child,
    super.key,
  });

  final Widget header;
  final Widget toolbar;
  final Widget? footer;
  final Widget child;

  @override
  Widget build(BuildContext context) => SettingsPageLayout(
    maxWidth: 1320,
    header: header,
    toolbar: toolbar,
    footer: footer,
    child: child,
  );
}

/// Title, refresh action and the lightweight status lines.
class StatisticsHeaderView extends StatelessWidget {
  const StatisticsHeaderView({
    required this.status,
    required this.visible,
    required this.refreshing,
    required this.showPerformanceStatus,
    required this.onRefresh,
    super.key,
  });

  final StatisticsStatusProjection status;
  final bool visible;
  final bool refreshing;
  final bool showPerformanceStatus;
  final VoidCallback onRefresh;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      LayoutBuilder(
        builder: (context, constraints) {
          final textScale = MediaQuery.textScalerOf(context).scale(14) / 14;
          final title = SettingsHeader(
            title: context.l10n.settingsStatisticsTitle,
            subtitle: '',
          );
          final refresh = _buildRefreshAction(context);
          if (constraints.maxWidth < 260 * textScale) {
            return Wrap(
              alignment: WrapAlignment.spaceBetween,
              crossAxisAlignment: WrapCrossAlignment.center,
              spacing: 12,
              runSpacing: 8,
              children: [title, refresh],
            );
          }
          return Row(
            crossAxisAlignment: CrossAxisAlignment.center,
            children: [
              Expanded(child: title),
              const SizedBox(width: 12),
              refresh,
            ],
          );
        },
      ),
      if (showPerformanceStatus &&
          visible &&
          status.hasSnapshot &&
          status.showsMaterialStatus)
        Padding(
          padding: const EdgeInsets.only(top: 8),
          child: StatisticsStatusLine(status: status),
        ),
      if (showPerformanceStatus && visible)
        StatisticsConnectionStatus(
          state: status.connection,
          onRefresh: onRefresh,
        ),
    ],
  );

  Widget _buildRefreshAction(BuildContext context) => FilledButton.tonalIcon(
    key: StudioDriverKeys.statisticsRefresh,
    style: FilledButton.styleFrom(
      backgroundColor: statisticsGroupSurface(context.colors),
      foregroundColor: context.colors.onSurface,
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
      visualDensity: VisualDensity.compact,
    ),
    onPressed: visible && !refreshing ? onRefresh : null,
    icon: refreshing
        ? const SizedBox.square(
            dimension: 15,
            child: CircularProgressIndicator(strokeWidth: 2),
          )
        : const Icon(Icons.refresh, size: 17),
    label: Text(
      refreshing
          ? context.l10n.statisticsRefreshing
          : context.l10n.statisticsRefresh,
    ),
  );
}

/// Section switch and the history filter bar.
class StatisticsToolbarView extends StatelessWidget {
  const StatisticsToolbarView({
    required this.section,
    required this.filters,
    required this.onSectionChanged,
    required this.onModelChanged,
    required this.onEffortChanged,
    required this.onServiceTierChanged,
    required this.onObservationFiltersChanged,
    required this.onMismatchesOnlyChanged,
    this.accountNames = const {},
    super.key,
  });

  final StatisticsSection section;
  final StatisticsFiltersProjection filters;
  final ValueChanged<StatisticsSection> onSectionChanged;
  final ValueChanged<String?> onModelChanged;
  final ValueChanged<String?> onEffortChanged;
  final ValueChanged<String?>? onServiceTierChanged;
  final ValueChanged<StatisticsObservationFilters>? onObservationFiltersChanged;
  final ValueChanged<bool> onMismatchesOnlyChanged;
  final Map<String, String> accountNames;

  @override
  Widget build(BuildContext context) => Column(
    crossAxisAlignment: CrossAxisAlignment.stretch,
    children: [
      LayoutBuilder(builder: _buildSectionSwitch),
      if (section == StatisticsSection.history) ...[
        const SizedBox(height: 16),
        StatisticsHistoryHeader(
          // DropdownMenu retains its display text when only the label changes.
          // Recreate those fields on language changes, not on resize or selection.
          key: ValueKey(Localizations.localeOf(context)),
          options: filters.options,
          value: filters.modelFilter,
          onChanged: onModelChanged,
          effortValue: filters.effortFilter,
          onEffortChanged: onEffortChanged,
          serviceTierValue: filters.serviceTierFilter,
          onServiceTierChanged: onServiceTierChanged,
          observationFilters: filters.observationFilters,
          onObservationFiltersChanged: onObservationFiltersChanged,
          mismatchesOnly: filters.mismatchesOnly,
          onMismatchesOnlyChanged: onMismatchesOnlyChanged,
          accountNames: accountNames,
        ),
      ],
    ],
  );

  Widget _buildSectionSwitch(BuildContext context, BoxConstraints constraints) {
    final colors = context.colors;
    final labels = {
      StatisticsSection.costs: context.l10n.statisticsTabCosts,
      StatisticsSection.summaries: context.l10n.statisticsTabPerformance,
      StatisticsSection.history: context.l10n.statisticsTabHistory,
    };
    // Equal-width segments must each fit the longest label plus its padding.
    final segmentWidth = 7 * MediaQuery.textScalerOf(context).scale(14) + 20;
    if (constraints.maxWidth < labels.length * segmentWidth) {
      return Wrap(
        spacing: 8,
        runSpacing: 4,
        children: [
          for (final entry in labels.entries)
            ChoiceChip(
              label: Text(entry.value),
              labelStyle: context.text.labelLarge?.copyWith(
                color: entry.key == section
                    ? colors.onPrimary
                    : colors.onSurfaceVariant,
                fontWeight: entry.key == section
                    ? FontWeight.w500
                    : FontWeight.w400,
              ),
              labelPadding: const EdgeInsets.symmetric(horizontal: 2),
              showCheckmark: false,
              side: BorderSide.none,
              backgroundColor: colors.surfaceContainerLow,
              selectedColor: colors.primary,
              selected: entry.key == section,
              onSelected: (selected) {
                if (selected) onSectionChanged(entry.key);
              },
            ),
        ],
      );
    }
    return Align(
      alignment: Alignment.centerLeft,
      child: SegmentedButton<StatisticsSection>(
        style: ButtonStyle(
          padding: const WidgetStatePropertyAll(
            EdgeInsets.symmetric(horizontal: 14),
          ),
          backgroundColor: WidgetStateProperty.resolveWith(
            (states) => states.contains(WidgetState.selected)
                ? colors.primary
                : colors.surfaceContainerLow,
          ),
          foregroundColor: WidgetStateProperty.resolveWith(
            (states) => states.contains(WidgetState.selected)
                ? colors.onPrimary
                : colors.onSurfaceVariant,
          ),
          textStyle: WidgetStateProperty.resolveWith(
            (states) => context.text.labelLarge?.copyWith(
              fontWeight: states.contains(WidgetState.selected)
                  ? FontWeight.w500
                  : FontWeight.w400,
            ),
          ),
          side: WidgetStatePropertyAll(
            BorderSide(color: colors.outlineVariant.withValues(alpha: 0.55)),
          ),
          visualDensity: VisualDensity.compact,
        ),
        showSelectedIcon: false,
        segments: [
          for (final entry in labels.entries)
            ButtonSegment(value: entry.key, label: Text(entry.value)),
        ],
        selected: {section},
        onSelectionChanged: (values) => onSectionChanged(values.single),
      ),
    );
  }
}

/// Item range and page controls of the visible partition.
class StatisticsPaginationView extends StatelessWidget {
  const StatisticsPaginationView({
    required this.pagination,
    required this.onPageChanged,
    super.key,
  });

  final StatisticsPaginationProjection pagination;
  final ValueChanged<int> onPageChanged;

  @override
  Widget build(BuildContext context) => LayoutBuilder(
    builder: (context, constraints) {
      const tabular = [FontFeature.tabularFigures()];
      final rangeText = Text(
        context.l10n.statisticsItemRange(
          pagination.firstItem,
          pagination.lastItem,
          pagination.itemCount,
        ),
        maxLines: 1,
        overflow: TextOverflow.ellipsis,
        style: context.text.bodySmall?.copyWith(
          color: context.colors.onSurfaceVariant,
          fontFeatures: tabular,
        ),
      );
      final controls = Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          IconButton(
            key: StudioDriverKeys.statisticsPreviousPage,
            tooltip: context.l10n.statisticsPreviousPage,
            visualDensity: VisualDensity.compact,
            onPressed: pagination.pageIndex > 0
                ? () => onPageChanged(pagination.pageIndex - 1)
                : null,
            icon: const Icon(Icons.chevron_left, size: 20),
          ),
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 8),
            child: Text(
              context.l10n.statisticsPageNumber(
                pagination.itemCount == 0 ? 0 : pagination.pageIndex + 1,
                pagination.itemCount == 0 ? 0 : pagination.pageCount,
              ),
              key: StudioDriverKeys.statisticsPageNumber,
              style: context.text.labelMedium?.copyWith(
                color: context.colors.onSurface,
                fontFeatures: tabular,
              ),
            ),
          ),
          IconButton(
            key: StudioDriverKeys.statisticsNextPage,
            tooltip: context.l10n.statisticsNextPage,
            visualDensity: VisualDensity.compact,
            onPressed: pagination.pageIndex + 1 < pagination.pageCount
                ? () => onPageChanged(pagination.pageIndex + 1)
                : null,
            icon: const Icon(Icons.chevron_right, size: 20),
          ),
        ],
      );
      final textScale = MediaQuery.textScalerOf(context).scale(14) / 14;
      if (constraints.maxWidth < 280 * textScale) {
        return Wrap(
          alignment: WrapAlignment.spaceBetween,
          crossAxisAlignment: WrapCrossAlignment.center,
          spacing: 12,
          runSpacing: 4,
          children: [rangeText, controls],
        );
      }
      return Row(
        children: [
          Expanded(child: rangeText),
          const SizedBox(width: 12),
          controls,
        ],
      );
    },
  );
}

/// Body of the visible partition.
///
/// It shares the settings page's coordinated scroll position and keeps the
/// child instance of every row and group it already rendered, so a publication
/// that changes one entry rebuilds that entry only.
class StatisticsBodyView extends StatefulWidget {
  const StatisticsBodyView({
    required this.window,
    required this.section,
    required this.status,
    required this.summaries,
    required this.history,
    required this.mismatchesOnly,
    this.costStatistics,
    this.onOpenHistoryForModel,
    this.accountNames = const {},
    super.key,
  });

  final StatisticsWindow window;
  final StatisticsSection section;
  final StatisticsStatusProjection status;
  final StatisticsSummariesProjection summaries;
  final StatisticsHistoryProjection history;
  final bool mismatchesOnly;
  final Widget? costStatistics;
  final ValueChanged<String>? onOpenHistoryForModel;
  final Map<String, String> accountNames;

  @override
  State<StatisticsBodyView> createState() => _StatisticsBodyViewState();
}

class _StatisticsBodyViewState extends State<StatisticsBodyView> {
  final _scroll = ScrollController();
  ScrollController? _inheritedScroll;
  final _rows = <String, _RenderedRow>{};
  StatisticsSummariesProjection? _renderedSummaries;
  Map<String, String>? _renderedAccountNames;
  bool? _renderedCompact;
  Widget? _metrics;
  Widget? _summarySection;

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _inheritedScroll = PrimaryScrollController.maybeOf(context);
  }

  @override
  void didUpdateWidget(covariant StatisticsBodyView oldWidget) {
    super.didUpdateWidget(oldWidget);
    // Only a change of what the reader is looking at resets the position; a
    // new publication of the same window keeps offset and expansions.
    if (oldWidget.window != widget.window) {
      _resetScrollForWindow();
    }
  }

  void _resetScrollForWindow() {
    final window = widget.window;
    // Reset after the new heading/body geometry is laid out. In particular,
    // NestedScrollView's coordinated jump must not notify ancestors mid-build.
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || widget.window != window) return;
      // An inner jump places the outer header at its maximum extent, even
      // when the requested inner offset is zero. Jump the owning outer
      // controller instead: Flutter then returns both header and body to start.
      final nested = context.findAncestorStateOfType<NestedScrollViewState>();
      final scroll = nested?.outerController ?? _inheritedScroll ?? _scroll;
      if (scroll.hasClients) scroll.jumpTo(0);
    });
  }

  @override
  void dispose() {
    _scroll.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final isCosts = widget.section == StatisticsSection.costs;
    final isHistory = widget.section == StatisticsSection.history;
    final history = widget.history;
    final pageHistory = history.page;
    final columns = statisticsHistoryColumns(pageHistory);
    // Rows outside the current page are dropped, so the cache stays bounded.
    if (_rows.length > pageHistory.length) {
      final live = {for (final sample in pageHistory) sample.callKey};
      _rows.removeWhere((key, _) => !live.contains(key));
    }
    return LayoutBuilder(
      builder: (context, constraints) {
        final textScale = MediaQuery.textScalerOf(context).scale(14) / 14;
        final compact =
            constraints.maxWidth < (isHistory ? 1100 : 900) * textScale;
        if (widget.section == StatisticsSection.summaries) {
          if (!identical(_renderedSummaries, widget.summaries) ||
              !identical(_renderedAccountNames, widget.accountNames) ||
              _renderedCompact != compact) {
            _renderedSummaries = widget.summaries;
            _renderedAccountNames = widget.accountNames;
            _renderedCompact = compact;
            _metrics = StatisticsPerformanceMetrics(
              summaries: widget.summaries.total,
            );
            _summarySection = StatisticsSummarySection(
              compact: compact,
              summaries: widget.summaries.page,
              showEmptyState: widget.summaries.showEmptyState,
              accountNames: widget.accountNames,
              onOpenHistoryForModel: widget.onOpenHistoryForModel,
            );
          }
        } else {
          _renderedSummaries = null;
          _renderedCompact = null;
          _metrics = null;
          _summarySection = null;
        }
        return CustomScrollView(
          key: StudioDriverKeys.statisticsHistory,
          // The settings layout coordinates header and body scrolling.
          // Standalone consumers still retain this view's own controller.
          controller: _inheritedScroll == null ? _scroll : null,
          primary: _inheritedScroll != null,
          slivers: [
            if (isCosts)
              SliverToBoxAdapter(
                child: widget.costStatistics ?? const SizedBox.shrink(),
              ),
            if (widget.section == StatisticsSection.summaries)
              SliverToBoxAdapter(child: _metrics ?? const SizedBox.shrink()),
            if (widget.section == StatisticsSection.summaries)
              SliverToBoxAdapter(
                child: _summarySection ?? const SizedBox.shrink(),
              ),
            if (isHistory)
              SliverToBoxAdapter(
                child: Padding(
                  padding: const EdgeInsets.only(bottom: 12),
                  child: Text(
                    context.l10n.statisticsSampleWindow,
                    style: context.text.bodySmall?.copyWith(
                      color: context.colors.onSurfaceVariant,
                    ),
                  ),
                ),
              ),
            if (isHistory && history.filtered.isEmpty) ...[
              if (history.showEmptyState)
                SliverFillRemaining(
                  hasScrollBody: false,
                  child: Center(
                    child: StatisticsEmptyState(
                      label: history.sourceCount == 0
                          ? context.l10n.settingsStatisticsEmpty
                          : widget.mismatchesOnly
                          ? context.l10n.settingsStatisticsMismatchEmpty
                          : context.l10n.settingsStatisticsFilteredEmpty,
                    ),
                  ),
                ),
            ] else if (isHistory) ...[
              if (!compact)
                SliverToBoxAdapter(
                  child: StatisticsWideHistoryHeader(columns: columns),
                ),
              SliverList.builder(
                itemCount: pageHistory.length,
                itemBuilder: (context, index) =>
                    _row(pageHistory[index], compact, columns),
              ),
            ],
            if (!widget.status.hasSnapshot && widget.status.isRefreshing)
              const SliverFillRemaining(
                hasScrollBody: false,
                child: Center(child: CircularProgressIndicator()),
              ),
            const SliverToBoxAdapter(child: SizedBox(height: 16)),
          ],
        );
      },
    );
  }

  Widget _row(
    StatisticsSample sample,
    bool compact,
    StatisticsHistoryColumns columns,
  ) {
    final cached = _rows[sample.callKey];
    final currentAccountName = widget.accountNames[sample.accountId];
    if (cached != null &&
        identical(cached.sample, sample) &&
        cached.currentAccountName == currentAccountName &&
        cached.compact == compact &&
        (compact || cached.columns == columns)) {
      return cached.widget;
    }
    final key = StudioDriverKeys.statisticsHistoryCall(sample.callKey);
    final rowWidget = compact
        ? StatisticsCompactHistoryCard(
            key: key,
            sample: sample,
            currentAccountName: currentAccountName,
          )
        : StatisticsWideHistoryRow(
            key: key,
            sample: sample,
            currentAccountName: currentAccountName,
            columns: columns,
          );
    _rows[sample.callKey] = _RenderedRow(
      sample,
      compact,
      currentAccountName,
      columns,
      rowWidget,
    );
    return rowWidget;
  }
}

final class _RenderedRow {
  const _RenderedRow(
    this.sample,
    this.compact,
    this.currentAccountName,
    this.columns,
    this.widget,
  );

  final StatisticsSample sample;
  final bool compact;
  final String? currentAccountName;
  final StatisticsHistoryColumns columns;
  final Widget widget;
}

/// Pure paged statistics presentation for fixture and preview hosts.
///
/// The application composes the same pure views through narrow slots; this
/// entry only derives them from one complete state.
class StatisticsView extends StatelessWidget {
  const StatisticsView({
    required this.state,
    this.costStatistics,
    this.costRefreshing = false,
    required this.visible,
    required this.onModelChanged,
    required this.onEffortChanged,
    this.onServiceTierChanged,
    this.onObservationFiltersChanged,
    required this.onMismatchesOnlyChanged,
    required this.onRefresh,
    required this.onSectionChanged,
    required this.onPageChanged,
    this.onOpenHistoryForModel,
    super.key,
  });

  final StatisticsViewState state;
  final Widget? costStatistics;
  final bool costRefreshing;
  final bool visible;
  final ValueChanged<String?> onModelChanged;
  final ValueChanged<String?> onEffortChanged;
  final ValueChanged<String?>? onServiceTierChanged;
  final ValueChanged<StatisticsObservationFilters>? onObservationFiltersChanged;
  final ValueChanged<bool> onMismatchesOnlyChanged;
  final VoidCallback onRefresh;
  final ValueChanged<StatisticsSection> onSectionChanged;
  final ValueChanged<int> onPageChanged;
  final ValueChanged<String>? onOpenHistoryForModel;

  @override
  Widget build(BuildContext context) {
    final isCosts = state.section == StatisticsSection.costs;
    return StatisticsPageScaffold(
      header: StatisticsHeaderView(
        status: state.status,
        visible: visible,
        refreshing: isCosts ? costRefreshing : state.isRefreshing,
        showPerformanceStatus: !isCosts,
        onRefresh: onRefresh,
      ),
      toolbar: StatisticsToolbarView(
        section: state.section,
        filters: state.filters,
        onSectionChanged: onSectionChanged,
        onModelChanged: onModelChanged,
        onEffortChanged: onEffortChanged,
        onServiceTierChanged: onServiceTierChanged,
        onObservationFiltersChanged: onObservationFiltersChanged,
        onMismatchesOnlyChanged: onMismatchesOnlyChanged,
      ),
      footer: isCosts
          ? null
          : StatisticsPaginationView(
              pagination: state.pagination,
              onPageChanged: onPageChanged,
            ),
      child: StatisticsBodyView(
        window: state.window,
        section: state.section,
        status: state.status,
        summaries: state.summaries,
        history: state.history,
        mismatchesOnly: state.filters.mismatchesOnly,
        costStatistics: costStatistics,
        onOpenHistoryForModel: onOpenHistoryForModel,
      ),
    );
  }
}
