import 'dart:convert';

import 'package:anywork_client/models.dart';
import 'package:flutter/scheduler.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../state/timeline_display_unit.dart';
import '../state/tool_presentation.dart';
import 'support/tool_detail_values.dart';
import '../widgets/timeline_activity_clock.dart';
import '../widgets/timeline_activity_row.dart';
import '../widgets/timeline_content_range_view.dart'
    show TimelineBodyReadQualification, timelineBodyWindowMaxBytes;
import 'support/tool_detail_panel.dart';
import 'support/tool_status_labels.dart';
import 'tool_item_adapter.dart';
import 'tool_item_registry.dart';

typedef TimelineToolDataWindowRead = void Function(
  String bodyKey,
  int byteLength,
  BodyWindow window,
);

/// Uses the mounted controller, including artifacts admitted after expansion.
/// Hiding the whole reader also retires an obsolete receipt window request.
class TimelineToolOutputWindow extends StatelessWidget {
  const TimelineToolOutputWindow({
    required this.item,
    required this.bodyKey,
    required this.child,
    super.key,
  });

  final TimelineToolPresentation item;
  final String bodyKey;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    if (bodyKey != 'tool.result') return child;
    final controller = TimelineToolItemScope.of(context);
    final adapter = timelineToolItemRegistry.resolveForPresentation(item);
    return adapter.showsOutputWindow(
          TimelineToolItemContext(
            buildContext: context,
            l10n: context.l10n,
            item: item,
            controller: controller,
            staticObservation: item.frozenObservation,
          ),
        )
        ? child
        : const SizedBox.shrink();
  }
}

/// Resolves the canonical localized title for [item].
String timelineToolTitle(
  BuildContext context,
  TimelineToolPresentation item, {
  TimelineToolItemRegistry? registry,
  ToolAcceptanceProjection? acceptance,
}) {
  final activeRegistry = registry ?? timelineToolItemRegistry;
  final adapter = activeRegistry.resolveForPresentation(item);
  return adapter.title(context.l10n, item, acceptance: acceptance);
}

/// Builds inline semantic body widget for [item] when no declared content
/// windows are present.
Widget? timelineToolInlineBody(
  BuildContext context,
  TimelineToolPresentation item, {
  TimelineToolMarkdownBuilder? markdownBuilder,
  ToolAcceptanceProjection? acceptance,
  TimelineToolItemRegistry? registry,
}) {
  final activeRegistry = registry ?? timelineToolItemRegistry;
  final adapter = activeRegistry.resolveForPresentation(item);
  final controller = adapter.createController(item);
  try {
    final toolContext = TimelineToolItemContext(
      buildContext: context,
      l10n: context.l10n,
      item: item,
      controller: controller,
      markdownBuilder: markdownBuilder,
      staticObservation: item.frozenObservation,
    );
    return adapter.buildInlineBody(toolContext, acceptance: acceptance);
  } finally {
    controller.dispose();
  }
}

/// Builds body widget for an on-demand declared content window ([windowText]).
Widget timelineToolWindowBody(
  BuildContext context,
  TimelineToolPresentation item,
  String windowText, {
  required bool input,
  TimelineToolMarkdownBuilder? markdownBuilder,
  ToolAcceptanceProjection? acceptance,
  TimelineToolItemRegistry? registry,
}) {
  final activeRegistry = registry ?? timelineToolItemRegistry;
  final adapter = activeRegistry.resolveForPresentation(item);
  final policy = adapter.bodyPolicy;
  if (item.argumentsReference case final reference?
      when input &&
          (policy.requiresJsonObjectArguments ||
              !policy.readsArgumentsWindow) &&
          (reference.byteLength > timelineBodyWindowMaxBytes ||
              utf8.encode(windowText).length != reference.byteLength)) {
    return Text(context.l10n.timelineToolArgumentsIncompleteDetail);
  }
  final controller = adapter.createController(item);
  try {
    final toolContext = TimelineToolItemContext(
      buildContext: context,
      l10n: context.l10n,
      item: item,
      controller: controller,
      markdownBuilder: markdownBuilder,
      staticObservation: item.frozenObservation,
    );
    return adapter.buildWindowBody(
      toolContext,
      windowText,
      isInput: input,
      acceptance: acceptance,
    );
  } finally {
    controller.dispose();
  }
}

/// Unified interactive timeline row and disclosure view for all tool calls,
/// including waits, patches, LSP queries, and stateful dynamic-icon tools.
class TimelineToolItemView extends StatefulWidget {
  const TimelineToolItemView({
    required this.item,
    this.registry,
    this.initiallyExpanded = false,
    this.staticObservation,
    this.workGroupMember = false,
    this.detailsOnly = false,
    this.now,
    this.onExpansionChanged,
    this.markdownBuilder,
    this.additionalContentBuilder,
    this.declaredContentIdentity,
    this.declaredContentBuilder,
    super.key,
  }) : assert(
         declaredContentBuilder == null || declaredContentIdentity != null,
       );

  final TimelineToolPresentation item;
  final TimelineToolItemRegistry? registry;
  final bool initiallyExpanded;
  final bool? staticObservation;
  final bool workGroupMember;

  /// An already-disclosed forwarding source has no independent title row.
  final bool detailsOnly;
  final DateTime Function()? now;
  final ValueChanged<bool>? onExpansionChanged;
  final TimelineToolMarkdownBuilder? markdownBuilder;
  final WidgetBuilder? additionalContentBuilder;
  final Object? declaredContentIdentity;
  final List<Widget> Function(
    ValueChanged<BodyWindow> onOutputRead,
    TimelineToolDataWindowRead onToolDataRead,
    ToolAcceptanceProjection? acceptance,
  )?
  declaredContentBuilder;

  @override
  State<TimelineToolItemView> createState() => _TimelineToolItemViewState();
}

class _TimelineToolItemViewState extends State<TimelineToolItemView> {
  late TimelineToolItemAdapter _adapter;
  late TimelineToolItemController _controller;
  TimelineExpansionIntent? _group;
  Object? _groupGeneration;

  TimelineToolItemRegistry get _registry =>
      widget.registry ?? timelineToolItemRegistry;

  bool get _isStaticObservation =>
      widget.staticObservation ?? widget.item.frozenObservation;

  @override
  void initState() {
    super.initState();
    _adapter = _registry.resolveForPresentation(widget.item);
    _controller = _adapter.createController(widget.item);
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    final group = TimelineGroupBodyIntent.of(context);
    if (!identical(group, _group)) {
      _group?.removeListener(_groupChanged);
      _group = group;
      _groupGeneration = group?.bodyGeneration;
      group?.addListener(_groupChanged);
      _controller.retireTransientState(notify: false);
    }
  }

  @override
  void didUpdateWidget(TimelineToolItemView oldWidget) {
    super.didUpdateWidget(oldWidget);
    final nextAdapter = _registry.resolveForPresentation(widget.item);
    if (nextAdapter.id != _adapter.id) {
      _controller.dispose();
      _adapter = nextAdapter;
      _controller = _adapter.createController(widget.item);
      return;
    }
    _controller.updateItem(widget.item);
    if (widget.item.id != oldWidget.item.id ||
        widget.item.toolCallId != oldWidget.item.toolCallId ||
        widget.item.presentationContract !=
            oldWidget.item.presentationContract ||
        widget.item.statusString != oldWidget.item.statusString ||
        widget.item.output != oldWidget.item.output ||
        widget.declaredContentIdentity != oldWidget.declaredContentIdentity ||
        (widget.declaredContentBuilder == null) !=
            (oldWidget.declaredContentBuilder == null)) {
      _controller.retireTransientState(notify: false);
    }
  }

  void _groupChanged() {
    if (identical(_groupGeneration, _group?.bodyGeneration) &&
        _group?.bodyActive == true) {
      return;
    }
    _groupGeneration = _group?.bodyGeneration;
    _controller.retireTransientState(notify: false);
    if (SchedulerBinding.instance.schedulerPhase ==
        SchedulerPhase.persistentCallbacks) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) setState(() {});
      });
    } else {
      setState(() {});
    }
  }

  @override
  void dispose() {
    _group?.removeListener(_groupChanged);
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final compactImageResult =
        _adapter.usesCompactImageResult &&
        widget.item.outcome == TimelineToolOutcome.succeeded;
    return TimelineToolItemScope(
      controller: _controller,
      compactImageResult: compactImageResult,
      child: AnimatedBuilder(
        animation: _controller,
        builder: (context, _) {
          final l10n = context.l10n;
          final item = widget.item;
          final epoch = _controller.callbackEpoch;
          final acceptance = _controller.acceptance;
          final toolContext = TimelineToolItemContext(
            buildContext: context,
            l10n: l10n,
            item: item,
            controller: _controller,
            markdownBuilder: widget.markdownBuilder,
            additionalContentBuilder: widget.additionalContentBuilder,
            staticObservation: _isStaticObservation,
          );
          final summary = _adapter.buildRowSummary(toolContext);
          final effectiveIcon = _controller.iconOverride ?? summary.icon;

          final declaredContents = widget.declaredContentBuilder?.call(
            (window) {
              if (!mounted) return;
              _controller.notifyOutputWindowRead(epoch, window, group: _group);
            },
            (bodyKey, byteLength, window) {
              if (!mounted) return;
              _controller.notifyToolDataArtifactWindowRead(
                epoch,
                bodyKey,
                byteLength,
                window,
                group: _group,
              );
            },
            acceptance,
          );

          final diagnostics = toolDiagnostics(
            context,
            item,
            includeAttachments: !compactImageResult,
          );
          final outputUnavailable =
              item.error?.trim().isNotEmpty == true &&
              item.error!.trim() == item.output.trim() &&
              _adapter.readsToolData &&
              _adapter
                  .decodeOutputData(l10n, item.output, _controller.toolData)
                  .any((value) => value is ToolDetailUnavailable);
          final artifactValues = [
            for (final artifact in item.outputArtifacts)
              ..._adapter.decodeArtifacts(l10n, artifact),
          ];
          final inlineBody = _adapter.buildInlineBody(
            toolContext,
            acceptance: acceptance,
          );
          final toolDataBody = _adapter.buildToolDataBody(
            toolContext,
            acceptance: acceptance,
          );

          final failure = switch (item.error) {
            final error?
                when error.trim().isNotEmpty &&
                    (error.trim() != item.output.trim() ||
                        outputUnavailable ||
                        _adapter.prioritizesError ||
                        !_adapter.readsOutput(
                          item.statusString,
                          output: item.output,
                          toolData: _controller.toolData,
                        )) =>
              Text(
                error,
                style: context.text.bodySmall?.copyWith(
                  color: toolDiagnosticColor(context, item),
                ),
              ),
            _ => null,
          };
          final panelChildren = <Widget>[
            if (_adapter.prioritizesError) ?failure,
            ?inlineBody,
            ?toolDataBody,
            ...?declaredContents,
            if (artifactValues.isNotEmpty)
              TimelineToolSemanticBody(values: artifactValues),
            if (diagnostics.isNotEmpty)
              Text(
                diagnostics.join('\n'),
                style: context.text.bodySmall?.copyWith(
                  color: context.colors.onSurfaceVariant,
                ),
              ),
            if (!_adapter.prioritizesError) ?failure,
            if (widget.additionalContentBuilder != null)
              Builder(builder: widget.additionalContentBuilder!),
          ];

          final standardPanel = panelChildren.isEmpty
              ? null
              : TimelineBodyReadQualification(
                  value: epoch,
                  child: compactImageResult
                      ? Padding(
                          padding: const EdgeInsets.only(top: 2),
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.stretch,
                            spacing: 8,
                            children: panelChildren,
                          ),
                        )
                      : TimelineToolDetailPanel(children: panelChildren),
                );

          final expandedChildren = <Widget>[
            ..._adapter.buildExpandedChildren(
              toolContext,
              TimelineToolExpandedSlots(
                declaredContents: declaredContents,
                standardPanel: standardPanel,
              ),
            ),
            if (item.execution?.cwd case final cwd?)
              SelectableText(cwd, style: context.text.bodySmall),
          ];
          if (widget.detailsOnly) {
            return Column(
              crossAxisAlignment: CrossAxisAlignment.stretch,
              children: expandedChildren,
            );
          }
          final expandable = expandedChildren.isNotEmpty;

          Widget body = TimelineActivityTileTheme(
            child: Theme(
              data: Theme.of(context)
                  .copyWith(dividerColor: Colors.transparent),
              child: TimelineActivityDisclosure(
                key: summary.disclosureKey,
                initiallyExpanded: widget.initiallyExpanded,
                onExpansionChanged: (expanded) {
                  if (!expanded) {
                    _controller.retireTransientState(notify: false);
                  } else {
                    // Rebind body callbacks to the epoch retired on collapse.
                    setState(() {});
                  }
                  widget.onExpansionChanged?.call(expanded);
                },
                enabled: expandable,
                titleBuilder: (context, expanded) => _buildRow(
                  context,
                  summary,
                  effectiveIcon,
                  expanded,
                  expandable: expandable,
                ),
                children: expandedChildren,
              ),
            ),
          );

          if (summary.cardKey case final key?) {
            body = KeyedSubtree(key: key, child: body);
          }

          if (summary.semanticsLabel case final semantics?) {
            body = Semantics(container: true, label: semantics, child: body);
          }

          return body;
        },
      ),
    );
  }

  Widget _buildRow(
    BuildContext context,
    TimelineToolRowSummary summary,
    TimelineToolIcon effectiveIcon,
    bool expanded, {
    required bool expandable,
  }) {
    final active = summary.active && !_isStaticObservation;
    final execution = widget.item.execution;
    final label = execution == null
        ? summary.label
        : [
            execution.domain,
            summary.label,
            if (!expanded && execution.cwd != null) execution.cwd!,
          ].join(' · ');
    Widget buildActivityRow(String? meta) {
      final essentialMeta = !expanded || summary.keepEssentialMetaExpanded
          ? summary.essentialMeta
          : null;
      final rowMeta = essentialMeta == null
          ? meta
          : [essentialMeta, ?meta].join(' · ');
      switch (effectiveIcon) {
        case TimelineToolIconWidget(:final builder, :final fallbackIcon):
          final iconState = TimelineToolRowIconState(
            active: active,
            expanded: expanded,
            isIssue: summary.isIssue,
            isStopped: summary.isStopped,
            staticObservation: _isStaticObservation,
            statusString: widget.item.statusString,
          );
          return TimelineActivityRow(
            icon: fallbackIcon,
            leading: Builder(builder: (ctx) => builder(ctx, iconState)),
            label: label,
            active: active,
            isIssue: summary.isIssue,
            expanded: expanded,
            expandable: expandable,
            meta: rowMeta,
            essentialMeta: essentialMeta,
          );
        case TimelineToolIconData(
          :final icon,
          :final color,
          :final activeIndicatorStyle,
          :final idleIndicatorStyle,
          :final preserveWhenStopped,
          :final preserveWhenIssue,
        ):
          final resolvedIcon = summary.isStopped && !preserveWhenStopped
              ? Icons.stop_circle_outlined
              : icon;
          final inWorkGroup =
              widget.workGroupMember ||
              _group?.current?.body is WorkDisplayBlock;
          final runningStyle =
              inWorkGroup &&
                  activeIndicatorStyle ==
                      TimelineActivityIndicatorStyle.restingCat
              ? TimelineActivityIndicatorStyle.circularProgress
              : activeIndicatorStyle;
          return TimelineActivityRow(
            icon: resolvedIcon,
            iconColor: color,
            label: label,
            active: active,
            indicatorStyle: active ? runningStyle : idleIndicatorStyle,
            isIssue: summary.isIssue,
            preserveIssueIcon: preserveWhenIssue,
            expanded: expanded,
            expandable: expandable,
            meta: rowMeta,
            essentialMeta: essentialMeta,
          );
      }
    }

    final showLiveClock =
        active &&
        summary.meta == null &&
        widget.item.createdAt != null &&
        (_adapter.showsElapsedDuration || widget.now != null);
    if (!showLiveClock) {
      return buildActivityRow(summary.meta);
    }
    return TimelineActivityClock(
      startedAtMillis: widget.item.createdAt!.millisecondsSinceEpoch,
      finishedAtMillis: widget.item.completedAt?.millisecondsSinceEpoch,
      running: true,
      now: widget.now,
      builder: (context, seconds) => buildActivityRow(
        seconds == null ? null : activityDurationLabel(context, seconds),
      ),
    );
  }
}
