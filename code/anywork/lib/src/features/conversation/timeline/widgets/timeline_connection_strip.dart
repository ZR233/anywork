import 'dart:async';

import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

import '../../../../app/theme/studio_tokens.dart';
import '../../../../l10n/studio_l10n.dart';
import '../state/chat_item_presentation.dart';
import '../state/timeline_connection_spec.dart';
import 'timeline_activity_row.dart';

class TimelineConnectionStrip extends StatefulWidget {
  const TimelineConnectionStrip({
    required this.item,
    this.resourceDiagnostic,
    super.key,
  });

  final ChatItemPresentation item;
  final Widget? resourceDiagnostic;

  @override
  State<TimelineConnectionStrip> createState() =>
      _TimelineConnectionStripState();
}

class _TimelineConnectionStripState extends State<TimelineConnectionStrip> {
  bool _expanded = false;

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final colors = context.colors;
    final textTheme = context.text;
    final statusColors = Theme.of(context).extension<StudioSemanticColors>();
    final successColor = statusColors?.success ?? colors.primary;
    final warningColor = statusColors?.warning ?? colors.tertiary;
    final warningContainer =
        statusColors?.warningContainer ?? colors.tertiaryContainer;
    final spec = TimelineConnectionSpec.fromData(l10n, widget.item.data);

    final (
      Color iconColor,
      IconData iconData,
      Color pillBg,
      Color pillBorder,
      Color pillFg,
    ) = switch (spec.outcome) {
      TimelineConnectionOutcome.recovered => (
        successColor,
        Icons.link_rounded,
        colors.surfaceContainerHigh.withValues(alpha: 0.72),
        colors.outlineVariant.withValues(alpha: 0.45),
        colors.onSurfaceVariant,
      ),
      TimelineConnectionOutcome.reconnecting => (
        warningColor,
        Icons.sync_rounded,
        warningContainer.withValues(alpha: 0.65),
        warningColor.withValues(alpha: 0.28),
        warningColor,
      ),
      TimelineConnectionOutcome.disconnected => (
        colors.error,
        Icons.link_off_rounded,
        colors.errorContainer.withValues(alpha: 0.72),
        colors.error.withValues(alpha: 0.28),
        colors.onErrorContainer,
      ),
    };

    final canExpand =
        spec.hasExpandableContent || widget.resourceDiagnostic != null;

    final header = InkWell(
      key: ValueKey('connection-strip-toggle-${widget.item.id}'),
      onTap: canExpand ? () => setState(() => _expanded = !_expanded) : null,
      borderRadius: BorderRadius.circular(StudioRadii.md),
      child: ConstrainedBox(
        constraints: const BoxConstraints(minHeight: 32),
        child: Padding(
          padding: EdgeInsets.symmetric(
            horizontal: spec.outcome == TimelineConnectionOutcome.disconnected
                ? 10
                : 0,
            vertical: 4,
          ),
          child: Row(
            crossAxisAlignment: CrossAxisAlignment.center,
            children: [
              SizedBox(
                width: TimelineActivityRow.iconColumnWidth,
                child: Align(
                  alignment: Alignment.center,
                  child: spec.outcome == TimelineConnectionOutcome.reconnecting
                      ? TimelineActivityIndicator(
                          icon: iconData,
                          color: iconColor,
                          active:
                              !(MediaQuery.maybeDisableAnimationsOf(context) ??
                                  false),
                          style:
                              TimelineActivityIndicatorStyle.circularProgress,
                          spinnerSize: TimelineActivityRow.memberSpinnerSize,
                        )
                      : Icon(iconData, size: 15, color: iconColor),
                ),
              ),
              const SizedBox(width: TimelineActivityRow.gap),
              Expanded(
                child: Wrap(
                  crossAxisAlignment: WrapCrossAlignment.center,
                  spacing: 6,
                  runSpacing: 4,
                  children: [
                    Text(
                      spec.title,
                      style: textTheme.bodyMedium?.copyWith(
                        fontSize: 13.5,
                        fontWeight: FontWeight.w500,
                        color:
                            spec.outcome ==
                                TimelineConnectionOutcome.disconnected
                            ? colors.onSurface
                            : colors.onSurface.withValues(alpha: 0.88),
                        height: 1.35,
                      ),
                    ),
                    for (final pill in spec.pills)
                      _ConnectionPill(
                        label: pill,
                        backgroundColor: pillBg,
                        borderColor: pillBorder,
                        foregroundColor: pillFg,
                      ),
                    if (canExpand)
                      Tooltip(
                        message: l10n.timelineConnectionDetailsToggle,
                        excludeFromSemantics: true,
                        child: Padding(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 2,
                            vertical: 1,
                          ),
                          child: Icon(
                            _expanded
                                ? Icons.expand_more_rounded
                                : Icons.chevron_right_rounded,
                            size: 16,
                            color: colors.onSurfaceVariant,
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ],
          ),
        ),
      ),
    );

    final body = Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      mainAxisSize: MainAxisSize.min,
      children: [
        if (canExpand)
          Semantics(button: true, expanded: _expanded, child: header)
        else
          header,
        if (_expanded && canExpand)
          Padding(
            padding: const EdgeInsets.only(top: 4, bottom: 4),
            child: TimelineConnectionDetailsPanel(
              key: ValueKey('connection-strip-details-${widget.item.id}'),
              details: spec.details,
              traceSteps: spec.traceSteps,
              rawDiagnostic: spec.rawDiagnostic,
              resourceDiagnostic: widget.resourceDiagnostic,
              accentColor: iconColor,
            ),
          ),
      ],
    );

    if (spec.outcome == TimelineConnectionOutcome.disconnected) {
      return Padding(
        padding: const EdgeInsets.symmetric(vertical: 4),
        child: DecoratedBox(
          decoration: BoxDecoration(
            borderRadius: BorderRadius.circular(StudioRadii.md),
            border: Border.all(color: colors.error.withValues(alpha: 0.2)),
          ),
          child: ClipRRect(
            borderRadius: BorderRadius.circular(StudioRadii.md),
            child: DecoratedBox(
              decoration: BoxDecoration(
                color: colors.errorContainer.withValues(alpha: 0.24),
                border: Border(left: BorderSide(color: colors.error, width: 3)),
              ),
              child: Padding(
                padding: const EdgeInsets.symmetric(vertical: 2),
                child: body,
              ),
            ),
          ),
        ),
      );
    }

    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 2),
      child: body,
    );
  }
}

class TimelineConnectionDetailsPanel extends StatefulWidget {
  const TimelineConnectionDetailsPanel({
    required this.details,
    this.traceSteps = const [],
    this.rawDiagnostic,
    this.resourceDiagnostic,
    this.showRail = true,
    this.accentColor,
    super.key,
  });

  final List<TimelineConnectionKv> details;
  final List<TimelineConnectionTraceStep> traceSteps;
  final String? rawDiagnostic;
  final Widget? resourceDiagnostic;
  final bool showRail;
  final Color? accentColor;

  @override
  State<TimelineConnectionDetailsPanel> createState() =>
      _TimelineConnectionDetailsPanelState();
}

class _TimelineConnectionDetailsPanelState
    extends State<TimelineConnectionDetailsPanel> {
  bool _copied = false;
  Timer? _copiedResetTimer;

  @override
  void dispose() {
    _copiedResetTimer?.cancel();
    super.dispose();
  }

  Future<void> _copyDiagnostic(String text) async {
    await Clipboard.setData(ClipboardData(text: text));
    _copiedResetTimer?.cancel();
    if (!mounted) return;
    setState(() => _copied = true);
    _copiedResetTimer = Timer(const Duration(seconds: 2), () {
      if (!mounted) return;
      setState(() => _copied = false);
    });
  }

  @override
  Widget build(BuildContext context) {
    final l10n = context.l10n;
    final colors = context.colors;
    final textTheme = context.text;
    final successColor =
        Theme.of(context).extension<StudioSemanticColors>()?.success ??
        colors.primary;

    final cardContent = DecoratedBox(
      decoration: BoxDecoration(
        color: colors.surfaceContainerLow,
        borderRadius: BorderRadius.circular(StudioRadii.md),
        border: Border.all(
          color: colors.outlineVariant.withValues(alpha: 0.45),
        ),
      ),
      child: Padding(
        padding: const EdgeInsets.all(12),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: [
            if (widget.details.isNotEmpty)
              LayoutBuilder(
                builder: (context, constraints) {
                  final useTwoColumns = constraints.maxWidth >= 440;
                  if (!useTwoColumns) {
                    return Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        for (var i = 0; i < widget.details.length; i++) ...[
                          _KvFieldItem(entry: widget.details[i]),
                          if (i + 1 < widget.details.length)
                            const SizedBox(height: 8),
                        ],
                      ],
                    );
                  }
                  final itemWidth = (constraints.maxWidth - 16) / 2;
                  return Wrap(
                    spacing: 16,
                    runSpacing: 10,
                    children: [
                      for (final entry in widget.details)
                        SizedBox(
                          width: itemWidth,
                          child: _KvFieldItem(entry: entry),
                        ),
                    ],
                  );
                },
              ),
            if (widget.traceSteps.length > 1) ...[
              if (widget.details.isNotEmpty) ...[
                const SizedBox(height: 10),
                Divider(
                  height: 1,
                  color: colors.outlineVariant.withValues(alpha: 0.35),
                ),
                const SizedBox(height: 10),
              ],
              Text(
                l10n.timelineConnectionTraceTitle,
                style: textTheme.labelSmall?.copyWith(
                  color: colors.onSurfaceVariant,
                  fontWeight: FontWeight.w600,
                ),
              ),
              const SizedBox(height: 6),
              for (var i = 0; i < widget.traceSteps.length; i++) ...[
                _TraceStepRow(
                  step: widget.traceSteps[i],
                  successColor: successColor,
                  disconnectColor:
                      widget.accentColor ?? colors.onSurfaceVariant,
                ),
                if (i + 1 < widget.traceSteps.length) const SizedBox(height: 4),
              ],
            ],
            if (widget.resourceDiagnostic case final diagnostic?) ...[
              if (widget.details.isNotEmpty || widget.traceSteps.length > 1)
                const SizedBox(height: 10),
              diagnostic,
            ] else if (widget.rawDiagnostic != null &&
                widget.rawDiagnostic!.isNotEmpty) ...[
              if (widget.details.isNotEmpty ||
                  widget.traceSteps.length > 1) ...[
                const SizedBox(height: 10),
                Divider(
                  height: 1,
                  color: colors.outlineVariant.withValues(alpha: 0.35),
                ),
                const SizedBox(height: 10),
              ],
              Row(
                children: [
                  Expanded(
                    child: Text(
                      l10n.timelineConnectionRawDiagnostic,
                      style: textTheme.labelSmall?.copyWith(
                        color: colors.onSurfaceVariant,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                  TextButton.icon(
                    onPressed: () => _copyDiagnostic(widget.rawDiagnostic!),
                    style: TextButton.styleFrom(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 8,
                        vertical: 4,
                      ),
                      minimumSize: Size.zero,
                      tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                    ),
                    icon: Icon(
                      _copied ? Icons.check_rounded : Icons.copy_rounded,
                      size: 13,
                      color: _copied ? successColor : colors.onSurfaceVariant,
                    ),
                    label: Text(
                      _copied
                          ? l10n.timelineOutcomeCopied
                          : l10n.timelineConnectionCopyDiagnostic,
                      style: textTheme.labelSmall?.copyWith(
                        color: _copied ? successColor : colors.onSurfaceVariant,
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 6),
              DecoratedBox(
                decoration: BoxDecoration(
                  color: colors.surface,
                  borderRadius: BorderRadius.circular(StudioRadii.sm),
                  border: Border.all(
                    color: colors.outlineVariant.withValues(alpha: 0.35),
                  ),
                ),
                child: Padding(
                  padding: const EdgeInsets.all(10),
                  child: SelectableText(
                    widget.rawDiagnostic!,
                    style: textTheme.bodySmall?.copyWith(
                      fontFamily: studioCodeFontFamily,
                      fontSize: 12,
                      height: 1.45,
                      color: colors.onSurfaceVariant,
                    ),
                  ),
                ),
              ),
            ],
          ],
        ),
      ),
    );

    if (!widget.showRail) return cardContent;
    return TimelineActivityRail(child: cardContent);
  }
}

class _ConnectionPill extends StatelessWidget {
  const _ConnectionPill({
    required this.label,
    required this.backgroundColor,
    required this.borderColor,
    required this.foregroundColor,
  });

  final String label;
  final Color? backgroundColor;
  final Color? borderColor;
  final Color? foregroundColor;

  @override
  Widget build(BuildContext context) {
    final textTheme = context.text;
    return DecoratedBox(
      decoration: BoxDecoration(
        color: backgroundColor,
        borderRadius: BorderRadius.circular(StudioRadii.pill),
        border: borderColor != null ? Border.all(color: borderColor!) : null,
      ),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 7, vertical: 1.5),
        child: Text(
          label,
          style: textTheme.labelSmall?.copyWith(
            fontSize: 11.5,
            fontWeight: FontWeight.w500,
            color: foregroundColor,
            height: 1.25,
          ),
        ),
      ),
    );
  }
}

class _KvFieldItem extends StatelessWidget {
  const _KvFieldItem({required this.entry});

  final TimelineConnectionKv entry;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final textTheme = context.text;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Text(
          entry.label,
          style: textTheme.labelSmall?.copyWith(
            fontSize: 11.5,
            color: colors.onSurfaceVariant,
          ),
        ),
        const SizedBox(height: 2),
        Text(
          entry.value,
          style: textTheme.bodySmall?.copyWith(
            fontSize: 12.5,
            fontFamily: entry.monospace ? studioCodeFontFamily : null,
            color: colors.onSurface,
            fontWeight: FontWeight.w500,
          ),
        ),
      ],
    );
  }
}

class _TraceStepRow extends StatelessWidget {
  const _TraceStepRow({
    required this.step,
    required this.successColor,
    required this.disconnectColor,
  });

  final TimelineConnectionTraceStep step;
  final Color successColor;
  final Color disconnectColor;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    final textTheme = context.text;
    final timestamp = _formatTimestamp(step.timestampMs);
    return Row(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Padding(
          padding: const EdgeInsets.only(top: 2),
          child: Icon(
            step.isReconnected ? Icons.link_rounded : Icons.link_off_rounded,
            size: 13,
            color: step.isReconnected ? successColor : disconnectColor,
          ),
        ),
        const SizedBox(width: 6),
        Expanded(
          child: Wrap(
            spacing: 6,
            runSpacing: 2,
            crossAxisAlignment: WrapCrossAlignment.center,
            children: [
              Text(
                step.title,
                style: textTheme.bodySmall?.copyWith(
                  fontSize: 12.5,
                  fontWeight: FontWeight.w500,
                  color: colors.onSurface,
                ),
              ),
              if (step.meta != null)
                Text(
                  step.meta!,
                  style: textTheme.bodySmall?.copyWith(
                    fontSize: 12,
                    color: colors.onSurfaceVariant,
                  ),
                ),
            ],
          ),
        ),
        if (timestamp != null) ...[
          const SizedBox(width: 8),
          Text(
            timestamp,
            style: textTheme.bodySmall?.copyWith(
              fontSize: 11.5,
              fontFamily: studioCodeFontFamily,
              color: colors.onSurfaceVariant,
            ),
          ),
        ],
      ],
    );
  }

  static String? _formatTimestamp(int? timestampMs) {
    if (timestampMs == null || timestampMs <= 0) return null;
    final dt = DateTime.fromMillisecondsSinceEpoch(timestampMs);
    String pad2(int v) => v < 10 ? '0$v' : '$v';
    return '${pad2(dt.hour)}:${pad2(dt.minute)}:${pad2(dt.second)}';
  }
}
